//! Folder project closure and portable `.cadpack` archive exchange (J01-J07).
//!
//! A closure resolves everything a chosen entry needs from project-relative
//! paths only: linked `.cadpad` models, generator project sources, managed
//! assets and any fonts or other files in the revision. Archives are
//! deterministic ZIP files with a versioned JSON manifest, deduplicated asset
//! blobs and fixed timestamps. Validation always happens before extraction;
//! nothing in an archive is ever executed.
use crate::portable;
use crate::{Error, Inputs, Result};
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Archive schema identifier written into `manifest.json`.
pub const SCHEMA: &str = "cadpack/1";
/// Current archive format version. Newer versions are rejected intact;
/// version 1 archives remain readable.
pub const VERSION: u32 = 2;
/// Manifest member name inside the ZIP container.
pub const MANIFEST_NAME: &str = "manifest.json";
/// Deduplicated asset blobs live under this member prefix.
pub const BLOBS_DIRECTORY: &str = "blobs";
/// Logical prefix for managed assets inside a closure or archive.
pub const ASSETS_PREFIX: &str = "assets/";
/// Fixed manifest timestamp so exports are byte-for-byte reproducible.
pub const FIXED_CREATED: &str = "1980-01-01T00:00:00Z";
/// Fixed DOS time/date stamped on every ZIP member (1980-01-01 00:00:00).
pub const FIXED_ZIP_TIME: u16 = 0;
pub const FIXED_ZIP_DATE: u16 = 0x0021;
/// Maximum number of logical files in one archive or closure.
pub const MAX_FILES: usize = 4096;
/// Maximum expanded (uncompressed) bytes in one archive.
pub const MAX_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;
/// Maximum uncompressed/compressed ratio accepted for a single member.
pub const MAX_COMPRESSION_RATIO: u64 = 100;
/// Upper bound on a whole archive read from disk before parsing.
pub const MAX_ARCHIVE_BYTES: u64 = 2 * MAX_EXPANDED_BYTES;
/// Path byte limit, matching project path rules.
pub const MAX_PATH_BYTES: usize = 240;
/// Reserved managed generator store prefix (`.cadpad/generators/<sha256>.js`).
pub const MANAGED_GENERATORS_PREFIX: &str = ".cadpad/generators/";
/// Folder-project metadata files carried with an archive when present.
pub const PROJECT_MANIFEST_PATH: &str = ".cadpad/project.json";
pub const PARAMETERS_PATH: &str = ".cadpad/parameters.json";
pub const ANNOTATIONS_PATH: &str = ".cadpad/annotations.json";
pub const MECHANISM_PATH: &str = ".cadpad/mechanism.json";
/// Explicit `.cadpad` metadata paths allowed outside hidden-file rejection.
const PROJECT_METADATA_PATHS: [&str; 4] = [
    PROJECT_MANIFEST_PATH,
    PARAMETERS_PATH,
    ANNOTATIONS_PATH,
    MECHANISM_PATH,
];
/// Mesh-edit retained/current STL blobs live here as `<sha256>.stl`.
pub const MESH_EDITS_PREFIX: &str = ".cadpad/mesh-edits/";
/// Step deltas live here as `<output-sha256>.delta`.
pub const MESH_DELTAS_PREFIX: &str = ".cadpad/mesh-edits/deltas/";
/// Largest source or native document included in a closure.
const SOURCE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// The digest-addressed managed generator store is the only hidden generator
/// path a document may reference.
pub(crate) fn managed_generator_digest(path: &str) -> Option<&str> {
    path.strip_prefix(MANAGED_GENERATORS_PREFIX)
        .and_then(|rest| rest.strip_suffix(".js"))
        .filter(|digest| portable::valid_hash(digest))
}

pub fn is_managed_generator_path(path: &str) -> bool {
    managed_generator_digest(path).is_some()
}

fn is_project_metadata_path(path: &str) -> bool {
    PROJECT_METADATA_PATHS.contains(&path)
}

fn mesh_edit_digest(path: &str) -> Option<&str> {
    path.strip_prefix(MESH_EDITS_PREFIX)
        .and_then(|rest| rest.strip_suffix(".stl"))
        .filter(|digest| portable::valid_hash(digest))
}

fn is_mesh_edit_stl_path(path: &str) -> bool {
    mesh_edit_digest(path).is_some()
}

fn mesh_delta_digest(path: &str) -> Option<&str> {
    path.strip_prefix(MESH_DELTAS_PREFIX)
        .and_then(|rest| rest.strip_suffix(".delta"))
        .filter(|digest| portable::valid_hash(digest))
}

fn is_mesh_delta_path(path: &str) -> bool {
    mesh_delta_digest(path).is_some()
}

/// Explicit `.cadpad` project metadata, mesh-edit blobs and deltas. Everything
/// else hidden, including approvals, trust, caches and arbitrary `.cadpad`
/// files, stays outside closures and archives.
fn is_cadpad_data_path(path: &str) -> bool {
    is_project_metadata_path(path) || is_mesh_edit_stl_path(path) || is_mesh_delta_path(path)
}

fn internal_path_role_error(path: &str, role: Role) -> Option<&'static str> {
    if is_project_metadata_path(path) {
        if role != Role::Metadata {
            return Some("Project metadata paths must use the metadata role");
        }
    } else if is_mesh_edit_stl_path(path) {
        if role != Role::MeshEdit {
            return Some("Mesh edit blobs must use the mesh_edit role");
        }
    } else if is_mesh_delta_path(path) {
        if role != Role::Delta {
            return Some("Mesh edit deltas must use the delta role");
        }
    } else if matches!(role, Role::Metadata | Role::MeshEdit | Role::Delta) {
        return Some("Project metadata roles require a reserved .cadpad path");
    }
    None
}

/// What a closure entry is used for.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Entry,
    Linked,
    Generator,
    Metadata,
    MeshEdit,
    Delta,
    Asset,
    Font,
    Source,
}

/// Why a closure is not clean.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    Missing,
    Circular,
    Changed,
    Invalid,
    Collision,
}

/// One problem found while resolving a closure.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct ClosureIssue {
    pub kind: IssueKind,
    pub path: String,
    pub message: String,
}

/// One file in a resolved closure with its computed and declared digests.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClosureEntry {
    pub path: String,
    pub role: Role,
    pub bytes: u64,
    /// SHA-256 of the bytes found while resolving.
    pub sha256: String,
    /// The declared/pinned digest when the project records one; otherwise
    /// equal to `sha256`.
    pub digest: String,
    /// True when a declared digest differed from the bytes found.
    #[serde(default)]
    pub changed: bool,
}

/// Result of resolving the transitive dependency closure of one entry.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Closure {
    pub entry: String,
    pub entries: Vec<ClosureEntry>,
    pub issues: Vec<ClosureIssue>,
    /// Direct project-relative references declared by each visited document.
    pub references: BTreeMap<String, Vec<String>>,
    #[serde(skip)]
    payloads: BTreeMap<String, Vec<u8>>,
}

impl Closure {
    /// A closure can be exported only when no missing, circular, changed or
    /// colliding input was reported.
    pub fn is_clean(&self) -> bool {
        self.issues.is_empty()
    }

    /// Bytes captured for an entry while resolving.
    pub fn payload(&self, path: &str) -> Option<&[u8]> {
        self.payloads.get(path).map(Vec::as_slice)
    }

    /// Included paths in sorted order.
    pub fn paths(&self) -> Vec<&str> {
        self.entries.iter().map(|entry| entry.path.as_str()).collect()
    }
}

/// One logical file stored in a `.cadpack` archive.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ArchiveEntry {
    pub path: String,
    pub role: Role,
    pub bytes: u64,
    pub sha256: String,
}

/// Tool metadata recorded in the archive manifest.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub name: String,
    pub version: String,
}

/// `manifest.json` inside a `.cadpack` archive.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: String,
    pub version: u32,
    pub root_entry: String,
    pub tool: Tool,
    pub created: String,
    pub entries: Vec<ArchiveEntry>,
    /// Asset digest -> byte length. The bytes live at `blobs/<digest>`.
    pub blobs: BTreeMap<String, u64>,
    /// Logical asset path -> blob digest, preserving deduplicated links.
    pub assets: BTreeMap<String, String>,
}

/// Export outcome returned by [`export_archive`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub path: PathBuf,
    pub format: String,
    pub version: u32,
    pub root_entry: String,
    pub bytes: u64,
    pub sha256: String,
    pub expanded_bytes: u64,
    /// The included-file list shown before sharing.
    pub entries: Vec<ArchiveEntry>,
    pub assets: BTreeMap<String, String>,
    pub blobs: BTreeMap<String, u64>,
    /// Direct project-relative references declared by each included document,
    /// grouped by owning model so managed dependencies can be summarized.
    #[serde(default)]
    pub references: BTreeMap<String, Vec<String>>,
}

/// Result of inspecting an archive without extracting it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Inspection {
    pub format: String,
    pub version: u32,
    pub root_entry: String,
    pub tool: Tool,
    pub created: String,
    pub entries: Vec<ArchiveEntry>,
    pub assets: BTreeMap<String, String>,
    pub blobs: BTreeMap<String, u64>,
    pub bytes: u64,
    pub sha256: String,
    pub expanded_bytes: u64,
}

/// What to do when the unpack destination already exists.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Collision {
    /// Refuse and leave the existing destination untouched.
    #[default]
    Fail,
    /// Replace the existing destination atomically after validation.
    Replace,
}

/// Options for [`unpack_archive`] and [`unpack_archive_bytes`].
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct UnpackOptions {
    pub collision: Collision,
    /// Optional stricter expanded-byte limit for this restore.
    pub max_expanded_bytes: Option<u64>,
}

impl UnpackOptions {
    pub fn fail() -> Self {
        Self {
            collision: Collision::Fail,
            max_expanded_bytes: None,
        }
    }
    pub fn replace() -> Self {
        Self {
            collision: Collision::Replace,
            max_expanded_bytes: None,
        }
    }
}

/// Result of unpacking a validated archive.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnpackReport {
    pub destination: PathBuf,
    pub format: String,
    pub version: u32,
    pub root_entry: String,
    pub files: Vec<String>,
    pub bytes: u64,
    pub archive_sha256: String,
}

// ---------------------------------------------------------------------------
// Path policy
// ---------------------------------------------------------------------------

fn relative_path_error(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("Paths must not be empty");
    }
    if path.len() > MAX_PATH_BYTES {
        return Some("Paths exceed the 240 byte portable limit");
    }
    if path.starts_with('/') || path.contains('\\') || path.contains(':') {
        return Some("Paths must be relative with forward slashes only");
    }
    if path.chars().any(char::is_control) {
        return Some("Paths must not contain control characters");
    }
    if is_managed_generator_path(path) || is_cadpad_data_path(path) {
        return None;
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Some("Paths must not contain empty, current or parent components");
        }
        if segment.starts_with('.') {
            return Some("Paths must not contain hidden components");
        }
        if segment.ends_with('.') || segment.ends_with(' ') {
            return Some("Path components must not end with a dot or space");
        }
        let lower = segment.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "node_modules"
                | "__pycache__"
                | "revisions"
                | "caches"
                | "cache"
                | "venv"
                | "approvals"
                | "trust"
        ) {
            return Some("Paths must not include caches, revisions or trust stores");
        }
        let stem = segment.split('.').next().unwrap_or("").to_uppercase();
        if matches!(
            stem.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        ) {
            return Some("Path components must not use reserved device names");
        }
    }
    None
}

/// Validate a project-relative logical path for closure entries and archives.
pub fn validate_project_path(path: &str) -> Result<()> {
    if let Some(message) = relative_path_error(path) {
        return Err(Error::domain("INVALID_REQUEST", message));
    }
    if path == MANIFEST_NAME || path == BLOBS_DIRECTORY || path.starts_with("blobs/") {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Paths must not collide with archive metadata or blobs",
        ));
    }
    Ok(())
}

fn validate_archive_path(path: &str) -> Result<()> {
    if let Some(message) = relative_path_error(path) {
        return Err(Error::domain("INVALID_ARCHIVE_PATH", message));
    }
    Ok(())
}

fn is_asset_path(path: &str) -> bool {
    path.starts_with(ASSETS_PREFIX)
}

fn is_font_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".ttf", ".otf", ".ttc", ".woff", ".woff2"]
        .iter()
        .any(|extension| lower.ends_with(extension))
}

fn role_rank(role: Role) -> u8 {
    match role {
        Role::Entry => 9,
        Role::Linked => 8,
        Role::Generator => 7,
        Role::Metadata => 6,
        Role::MeshEdit => 5,
        Role::Delta => 4,
        Role::Font => 3,
        Role::Asset => 2,
        Role::Source => 1,
    }
}

// ---------------------------------------------------------------------------
// Closure resolution (J01/J02)
// ---------------------------------------------------------------------------

struct DocumentAsset {
    key: String,
    path: String,
    sha256: Option<String>,
    kind: Option<String>,
}

struct GeneratorSource {
    path: String,
    sha256: Option<String>,
}

struct DocumentRefs {
    links: Vec<String>,
    generators: Vec<GeneratorSource>,
    assets: Vec<DocumentAsset>,
    feature_assets: Vec<String>,
}

fn invalid_document(message: impl Into<String>) -> Error {
    Error::domain("INVALID_DOCUMENT", message)
}

fn parse_document_refs(bytes: &[u8]) -> Result<DocumentRefs> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| invalid_document(format!("Native document is not valid JSON: {error}")))?;
    let object = value
        .as_object()
        .ok_or_else(|| invalid_document("Native document must be a JSON object"))?;
    if let Some(schema) = object.get("schema").and_then(Value::as_str)
        && schema != crate::native::doc::SCHEMA
    {
        return Err(Error::domain(
            "UNSUPPORTED_DOCUMENT_VERSION",
            format!("Unsupported native schema `{schema}`"),
        ));
    }
    if let Some(version) = object.get("version") {
        let version = version
            .as_u64()
            .ok_or_else(|| invalid_document("Native document version must be a number"))?;
        if version > crate::native::doc::VERSION as u64 {
            return Err(Error::domain(
                "UNSUPPORTED_DOCUMENT_VERSION",
                format!(
                    "Native document version {version} is newer than this app supports ({})",
                    crate::native::doc::VERSION
                ),
            ));
        }
    }

    let mut refs = DocumentRefs {
        links: Vec::new(),
        generators: Vec::new(),
        assets: Vec::new(),
        feature_assets: Vec::new(),
    };
    if let Some(parts) = object.get("parts") {
        let parts = parts
            .as_array()
            .ok_or_else(|| invalid_document("Native document parts must be an array"))?;
        for part in parts {
            let part = part
                .as_object()
                .ok_or_else(|| invalid_document("Native document part must be an object"))?;
            if let Some(link) = part.get("link") {
                let link = link
                    .as_object()
                    .ok_or_else(|| invalid_document("Native part link must be an object"))?;
                let path = link
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_document("Native part link needs a path"))?;
                refs.links.push(path.to_string());
            }
            if let Some(features) = part.get("features") {
                let features = features
                    .as_array()
                    .ok_or_else(|| invalid_document("Native features must be an array"))?;
                for feature in features {
                    let Some(feature) = feature.as_object() else {
                        continue;
                    };
                    if feature.get("kind").and_then(Value::as_str) != Some("step_import") {
                        continue;
                    }
                    if let Some(asset) = feature
                        .get("params")
                        .and_then(Value::as_object)
                        .and_then(|params| params.get("asset"))
                        .and_then(Value::as_str)
                    {
                        refs.feature_assets.push(asset.to_string());
                    }
                }
            }
        }
    }
    if let Some(assets) = object.get("assets") {
        let assets = assets
            .as_object()
            .ok_or_else(|| invalid_document("Native assets must be an object"))?;
        for (key, asset) in assets {
            let asset = asset
                .as_object()
                .ok_or_else(|| invalid_document("Native asset must be an object"))?;
            let path = asset
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid_document(format!("Asset `{key}` needs a path")))?;
            let sha256 = match asset.get("sha256") {
                None | Some(Value::Null) => None,
                Some(Value::String(hash)) => {
                    if !portable::valid_hash(hash) {
                        return Err(invalid_document(format!(
                            "Asset `{key}` has an invalid digest"
                        )));
                    }
                    Some(hash.clone())
                }
                Some(_) => {
                    return Err(invalid_document(format!(
                        "Asset `{key}` digest must be a string"
                    )));
                }
            };
            let kind = match asset.get("kind") {
                None | Some(Value::Null) => None,
                Some(Value::String(kind)) => Some(kind.clone()),
                Some(_) => {
                    return Err(invalid_document(format!(
                        "Asset `{key}` kind must be a string"
                    )));
                }
            };
            refs.assets.push(DocumentAsset {
                key: key.clone(),
                path: path.to_string(),
                sha256,
                kind,
            });
        }
    }
    if let Some(generators) = object.get("generators") {
        let generators = generators
            .as_object()
            .ok_or_else(|| invalid_document("Native generators must be an object"))?;
        for (id, generator) in generators {
            let generator = generator.as_object().ok_or_else(|| {
                invalid_document(format!("Generator `{id}` must be an object"))
            })?;
            let Some(source) = generator.get("source") else {
                continue;
            };
            let source = source
                .as_object()
                .ok_or_else(|| invalid_document(format!("Generator `{id}` source must be an object")))?;
            if source.get("kind").and_then(Value::as_str) != Some("project") {
                continue;
            }
            let path = source.get("path").and_then(Value::as_str).ok_or_else(|| {
                invalid_document(format!("Generator `{id}` project source needs a path"))
            })?;
            let declared = match source.get("sha256").or_else(|| source.get("digest")) {
                None | Some(Value::Null) => None,
                Some(Value::String(hash)) => {
                    if !portable::valid_hash(hash) {
                        return Err(invalid_document(format!(
                            "Generator `{id}` source has an invalid digest"
                        )));
                    }
                    Some(hash.clone())
                }
                Some(_) => {
                    return Err(invalid_document(format!(
                        "Generator `{id}` source digest must be a string"
                    )));
                }
            };
            // The managed store is digest addressed, so its filename is the
            // expected content digest. A document that names a different
            // digest would make the closure capture bytes under a misleading
            // address.
            let sha256 = match (managed_generator_digest(path), declared) {
                (Some(embedded), Some(declared)) if embedded != declared.as_str() => {
                    return Err(invalid_document(format!(
                        "Generator `{id}` source digest does not match its managed path"
                    )));
                }
                (Some(embedded), _) => Some(embedded.to_string()),
                (None, declared) => declared,
            };
            refs.generators.push(GeneratorSource {
                path: path.to_string(),
                sha256,
            });
        }
    }
    Ok(refs)
}

enum Store<'a> {
    Inputs {
        inputs: &'a Inputs,
        blobs: &'a BTreeMap<String, Vec<u8>>,
    },
    Folder {
        root: PathBuf,
    },
}

impl Store<'_> {
    fn read_source(&self, path: &str) -> Result<Option<Vec<u8>>> {
        match self {
            Store::Inputs { inputs, .. } => Ok(inputs.files.get(path).map(|text| text.as_bytes().to_vec())),
            Store::Folder { root } => read_folder_file(root, path, SOURCE_MAX_BYTES),
        }
    }
}

fn read_folder_file(root: &Path, relative: &str, limit: usize) -> Result<Option<Vec<u8>>> {
    let full = crate::portable::checked_path(root, relative)?;
    match fs::symlink_metadata(&full) {
        Ok(metadata) if metadata.is_file() => Ok(Some(portable::read_bounded(&full, limit)?)),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

struct EntryDraft {
    role: Role,
    bytes: u64,
    sha256: String,
}

struct Resolver {
    entries: BTreeMap<String, EntryDraft>,
    payloads: BTreeMap<String, Vec<u8>>,
    issues: Vec<ClosureIssue>,
    references: BTreeMap<String, Vec<String>>,
    declared: BTreeMap<String, Vec<String>>,
    visited_documents: BTreeSet<String>,
    active: Vec<String>,
    entry: String,
    mesh_edits: BTreeMap<String, portable::MeshEditRecord>,
    manifest_assets: BTreeSet<String>,
}

impl Resolver {
    fn new(entry: &str) -> Self {
        Self {
            entries: BTreeMap::new(),
            payloads: BTreeMap::new(),
            issues: Vec::new(),
            references: BTreeMap::new(),
            declared: BTreeMap::new(),
            visited_documents: BTreeSet::new(),
            active: Vec::new(),
            entry: entry.to_string(),
            mesh_edits: BTreeMap::new(),
            manifest_assets: BTreeSet::new(),
        }
    }

    fn issue(&mut self, kind: IssueKind, path: &str, message: impl Into<String>) {
        self.issues.push(ClosureIssue {
            kind,
            path: path.to_string(),
            message: message.into(),
        });
    }

    fn declare(&mut self, path: &str, digest: &str) {
        if !portable::valid_hash(digest) {
            self.issue(
                IssueKind::Invalid,
                path,
                format!("Declared digest `{digest}` is not a SHA-256 hex digest"),
            );
            return;
        }
        self.declared
            .entry(path.to_string())
            .or_default()
            .push(digest.to_string());
    }

    fn add_entry(&mut self, path: &str, role: Role, bytes: &[u8]) {
        if is_managed_generator_path(path) && role != Role::Generator {
            self.issue(
                IssueKind::Invalid,
                path,
                "Managed generator paths must use the generator role",
            );
        }
        let sha256 = portable::bytes_hash(bytes);
        let replace = match self.entries.get(path) {
            None => true,
            Some(existing) => role_rank(role) > role_rank(existing.role),
        };
        if replace {
            self.entries.insert(
                path.to_string(),
                EntryDraft {
                    role,
                    bytes: bytes.len() as u64,
                    sha256,
                },
            );
            self.payloads.insert(path.to_string(), bytes.to_vec());
        } else {
            self.payloads
                .entry(path.to_string())
                .or_insert_with(|| bytes.to_vec());
        }
    }

    fn visit_links(
        &mut self,
        store: &Store,
        links: &[String],
        referenced: &mut Vec<String>,
    ) -> Result<()> {
        for raw in links {
            referenced.push(raw.clone());
            if let Err(error) = validate_link_path(raw) {
                self.issue(IssueKind::Invalid, raw, error.to_string());
                continue;
            }
            if is_managed_generator_path(raw) {
                self.issue(
                    IssueKind::Invalid,
                    raw,
                    "Managed generator paths can only be referenced by generators",
                );
                continue;
            }
            if self.active.iter().any(|active| active == raw) {
                let cycle = cycle_message(&self.active, raw);
                self.issue(IssueKind::Circular, raw, cycle);
                continue;
            }
            if self.visited_documents.contains(raw) {
                continue;
            }
            match store.read_source(raw)? {
                None => self.issue(
                    IssueKind::Missing,
                    raw,
                    format!("Linked model `{raw}` is missing"),
                ),
                Some(bytes) => {
                    self.add_entry(raw, Role::Linked, &bytes);
                    self.visit_document(store, raw, &bytes, false)?;
                }
            }
        }
        Ok(())
    }

    fn visit_document(
        &mut self,
        store: &Store,
        document: &str,
        bytes: &[u8],
        is_root: bool,
    ) -> Result<()> {
        if self.visited_documents.contains(document) {
            return Ok(());
        }
        self.visited_documents.insert(document.to_string());
        let refs = match parse_document_refs(bytes) {
            Ok(refs) => refs,
            Err(error) if is_root => return Err(error),
            Err(error) => {
                self.issue(IssueKind::Invalid, document, error.to_string());
                return Ok(());
            }
        };
        let mut referenced = Vec::new();

        for source in &refs.generators {
            referenced.push(source.path.clone());
            if let Err(error) = validate_link_path(&source.path) {
                self.issue(IssueKind::Invalid, &source.path, error.to_string());
                continue;
            }
            let path = source.path.clone();
            if !self.entries.contains_key(&path) {
                match store.read_source(&path)? {
                    Some(bytes) => self.add_entry(&path, Role::Generator, &bytes),
                    None => {
                        self.issue(
                            IssueKind::Missing,
                            &path,
                            format!("Generator project source `{path}` is missing"),
                        );
                        continue;
                    }
                }
            }
            if let Some(sha256) = &source.sha256 {
                self.declare(&path, sha256);
            }
        }

        let declared_assets: BTreeSet<&str> = refs.assets.iter().map(|asset| asset.key.as_str()).collect();
        for asset in &refs.assets {
            let logical = format!("{ASSETS_PREFIX}{}", asset.path);
            referenced.push(logical.clone());
            if let Err(error) = validate_project_path(&logical) {
                self.issue(IssueKind::Invalid, &logical, error.to_string());
                continue;
            }
            let role = if asset.kind.as_deref() == Some("font") || is_font_path(&asset.path) {
                Role::Font
            } else {
                Role::Asset
            };
            let mut declarations = Vec::new();
            if let Some(sha256) = &asset.sha256 {
                declarations.push(sha256.clone());
            }
            let mesh_digest = self
                .mesh_edits
                .get(&asset.path)
                .or_else(|| self.mesh_edits.get(&asset.key))
                .map(|record| record.mesh_digest.clone());
            if let Some(digest) = &mesh_digest {
                declarations.push(digest.clone());
            }
            let bytes = match store {
                Store::Folder { root } => match mesh_digest.as_deref() {
                    Some(digest) if portable::valid_hash(digest) => read_folder_file(
                        root,
                        &portable::edited_mesh_path(digest),
                        portable::ASSET_LIMIT,
                    )?,
                    Some(_) => None,
                    None => read_folder_file(root, &logical, portable::ASSET_LIMIT)?,
                },
                Store::Inputs { inputs, blobs } => {
                    let (declared, mut bytes) =
                        lookup_input_asset(inputs, blobs, &asset.key, &asset.path);
                    if let Some(digest) = declared {
                        declarations.push(digest);
                    }
                    if bytes.is_none()
                        && let Some(digest) = mesh_digest.as_deref()
                        && let Some(found) = blobs.get(digest)
                    {
                        declarations.push(digest.to_string());
                        bytes = Some(found.clone());
                    }
                    bytes
                }
            };
            for digest in declarations {
                self.declare(&logical, &digest);
            }
            match bytes {
                Some(bytes) => self.add_entry(&logical, role, &bytes),
                None => self.issue(
                    IssueKind::Missing,
                    &logical,
                    format!("Asset `{}` is missing", asset.path),
                ),
            }
        }
        for asset in &refs.feature_assets {
            if !declared_assets.contains(asset.as_str()) {
                let logical = format!("{ASSETS_PREFIX}{asset}");
                referenced.push(logical.clone());
                self.issue(
                    IssueKind::Missing,
                    &logical,
                    format!("Feature imports undeclared asset `{asset}`"),
                );
            }
        }

        self.active.push(document.to_string());
        let result = self.visit_links(store, &refs.links, &mut referenced);
        self.active.pop();
        result?;

        referenced.sort();
        referenced.dedup();
        self.references.insert(document.to_string(), referenced);
        Ok(())
    }

    fn add_input_extras(
        &mut self,
        inputs: &Inputs,
        blobs: &BTreeMap<String, Vec<u8>>,
    ) -> Result<()> {
        for (key, digest) in &inputs.assets {
            let logical = format!("{ASSETS_PREFIX}{key}");
            if let Err(error) = validate_project_path(&logical) {
                self.issue(IssueKind::Invalid, &logical, error.to_string());
                continue;
            }
            self.declare(&logical, digest);
            if self.entries.contains_key(&logical) {
                continue;
            }
            match blobs.get(digest) {
                Some(bytes) => {
                    let role = if is_font_path(key) {
                        Role::Font
                    } else {
                        Role::Asset
                    };
                    self.add_entry(&logical, role, bytes);
                }
                None => self.issue(
                    IssueKind::Missing,
                    &logical,
                    format!("Asset `{key}` bytes are missing for digest `{digest}`"),
                ),
            }
        }
        let files: Vec<(String, Vec<u8>)> = inputs
            .files
            .iter()
            .map(|(path, source)| (path.clone(), source.as_bytes().to_vec()))
            .collect();
        for (path, bytes) in files {
            if self.entries.contains_key(&path) {
                continue;
            }
            if is_managed_generator_path(&path) {
                // Managed generator files enter a closure only through a
                // document generator reference; unreferenced ones are orphans.
                continue;
            }
            if is_cadpad_data_path(&path) {
                // Project metadata, mesh-edit blobs and deltas enter through
                // the folder manifest/project extras, never as loose sources.
                continue;
            }
            if is_asset_path(&path) {
                // Assets enter a closure only through declared asset
                // references, never as loose source files.
                continue;
            }
            if validate_project_path(&path).is_err() {
                // Excluded secrets, caches, hidden files and unsafe paths are
                // never part of a closure.
                continue;
            }
            let role = if is_font_path(&path) {
                Role::Font
            } else {
                Role::Source
            };
            self.add_entry(&path, role, &bytes);
        }
        Ok(())
    }

    fn validate_mesh_edit_record(&mut self, asset: &str, record: &portable::MeshEditRecord) {
        if crate::portable::model_file_format(asset) != Some("stl") {
            self.issue(
                IssueKind::Invalid,
                crate::cadpack::PROJECT_MANIFEST_PATH,
                format!("Mesh edit `{asset}` must name an STL asset"),
            );
        }
        if !self.manifest_assets.contains(asset) {
            self.issue(
                IssueKind::Invalid,
                crate::cadpack::PROJECT_MANIFEST_PATH,
                format!("Mesh edit `{asset}` is not listed in the project manifest assets"),
            );
        }
        if !portable::valid_hash(&record.source_digest)
            || !portable::valid_hash(&record.mesh_digest)
            || !record.operations.is_array()
            || record
                .builder_base
                .as_deref()
                .is_some_and(|digest| !portable::valid_hash(digest))
            || record.steps.len() > 256
            || !record.steps_chain()
        {
            self.issue(
                IssueKind::Invalid,
                crate::cadpack::PROJECT_MANIFEST_PATH,
                format!("Project mesh edit `{asset}` is invalid"),
            );
        }
    }

    fn load_folder_project(&mut self, root: &Path) -> Result<()> {
        for path in PROJECT_METADATA_PATHS {
            if let Some(bytes) = read_folder_file(root, path, SOURCE_MAX_BYTES)? {
                if path == PROJECT_MANIFEST_PATH {
                    self.parse_folder_manifest(&bytes);
                }
                self.add_entry(path, Role::Metadata, &bytes);
            }
        }
        Ok(())
    }

    fn parse_folder_manifest(&mut self, bytes: &[u8]) {
        let value: Value = match serde_json::from_slice(bytes) {
            Ok(value) => value,
            Err(error) => {
                self.issue(
                    IssueKind::Invalid,
                    PROJECT_MANIFEST_PATH,
                    format!("Project manifest is not valid JSON: {error}"),
                );
                return;
            }
        };
        let Some(object) = value.as_object() else {
            self.issue(
                IssueKind::Invalid,
                PROJECT_MANIFEST_PATH,
                "Project manifest must be a JSON object",
            );
            return;
        };
        if let Some(assets) = object.get("assets") {
            match assets.as_array() {
                Some(assets) => {
                    for asset in assets {
                        if let Some(asset) = asset.as_str() {
                            self.manifest_assets.insert(asset.to_string());
                        }
                    }
                }
                None => {
                    self.issue(
                        IssueKind::Invalid,
                        PROJECT_MANIFEST_PATH,
                        "Project manifest assets must be an array",
                    );
                }
            }
        }
        if let Some(edits) = object.get("mesh_edits") {
            match serde_json::from_value::<BTreeMap<String, portable::MeshEditRecord>>(
                edits.clone(),
            ) {
                Ok(edits) => {
                    for (asset, record) in &edits {
                        self.validate_mesh_edit_record(asset, record);
                    }
                    self.mesh_edits = edits;
                }
                Err(error) => {
                    self.issue(
                        IssueKind::Invalid,
                        PROJECT_MANIFEST_PATH,
                        format!("Project manifest mesh_edits is invalid: {error}"),
                    );
                }
            }
        }
    }

    fn add_folder_mesh_edit_files(&mut self, root: &Path) -> Result<()> {
        let edits: Vec<(String, portable::MeshEditRecord)> = self
            .mesh_edits
            .iter()
            .map(|(asset, record)| (asset.clone(), record.clone()))
            .collect();
        for (asset, record) in edits {
            if portable::valid_hash(&record.mesh_digest) {
                let path = portable::edited_mesh_path(&record.mesh_digest);
                if !self.entries.contains_key(&path) {
                    match read_folder_file(root, &path, portable::ASSET_LIMIT)? {
                        Some(bytes) => self.add_entry(&path, Role::MeshEdit, &bytes),
                        None => self.issue(
                            IssueKind::Missing,
                            &path,
                            format!("Edited mesh for `{asset}` is missing"),
                        ),
                    }
                }
            }
            for digest in record.retained_source_digests() {
                if !portable::valid_hash(digest) {
                    continue;
                }
                let path = portable::edited_mesh_path(digest);
                if self.entries.contains_key(&path) {
                    continue;
                }
                if let Some(bytes) = read_folder_file(root, &path, portable::ASSET_LIMIT)? {
                    self.add_entry(&path, Role::MeshEdit, &bytes);
                }
            }
            for step in &record.steps {
                let Some(delta) = &step.delta else {
                    continue;
                };
                if mesh_delta_digest(delta).is_none() {
                    self.issue(
                        IssueKind::Invalid,
                        delta,
                        "Mesh edit delta path must be .cadpad/mesh-edits/deltas/<digest>.delta",
                    );
                    continue;
                }
                if self.entries.contains_key(delta) {
                    continue;
                }
                match read_folder_file(root, delta, portable::ASSET_LIMIT)? {
                    Some(bytes) => self.add_entry(delta, Role::Delta, &bytes),
                    None => self.issue(
                        IssueKind::Missing,
                        delta,
                        "Mesh edit delta file is missing",
                    ),
                }
            }
        }
        Ok(())
    }

    fn add_folder_manifest_assets(&mut self, root: &Path) -> Result<()> {
        let assets: Vec<String> = self.manifest_assets.iter().cloned().collect();
        for asset in assets {
            if self.mesh_edits.contains_key(&asset) {
                // Edited STL bytes are restored from .cadpad/mesh-edits.
                continue;
            }
            let logical = format!("{ASSETS_PREFIX}{asset}");
            if self.entries.contains_key(&logical) || validate_project_path(&logical).is_err() {
                continue;
            }
            let role = if is_font_path(&asset) {
                Role::Font
            } else {
                Role::Asset
            };
            if let Some(bytes) = read_folder_file(root, &logical, portable::ASSET_LIMIT)? {
                self.add_entry(&logical, role, &bytes);
            }
        }
        Ok(())
    }

    fn add_input_project_metadata(&mut self, inputs: &Inputs) -> Result<()> {
        self.manifest_assets = inputs.assets.keys().cloned().collect();
        for (asset, record) in &inputs.mesh_edits {
            self.validate_mesh_edit_record(asset, record);
            if inputs.assets.get(asset) != Some(&record.mesh_digest) {
                self.issue(
                    IssueKind::Invalid,
                    PROJECT_MANIFEST_PATH,
                    format!("Mesh edit `{asset}` is not backed by its mesh asset digest"),
                );
            }
        }
        let mut manifest_edits = inputs.mesh_edits.clone();
        for record in manifest_edits.values_mut() {
            for step in &mut record.steps {
                // Inputs carry no delta bytes; the manifest written for a
                // folder restore must not point at files that are not there.
                step.delta = None;
            }
        }
        let source_files: Vec<String> = inputs
            .files
            .keys()
            .filter(|path| {
                validate_project_path(path).is_ok()
                    && !is_asset_path(path)
                    && !is_cadpad_data_path(path)
            })
            .cloned()
            .collect();
        let manifest = portable::Manifest {
            schema_version: 3,
            units: "mm".into(),
            entry_point: inputs.entry_point.clone(),
            dependencies: inputs.dependencies.clone(),
            source_files,
            assets: inputs.assets.keys().cloned().collect(),
            mesh_edits: manifest_edits,
            saved_revision: String::new(),
            retained_sources: BTreeMap::new(),
            retained_assets: BTreeMap::new(),
            recordings: None,
            requirements: None,
            legacy_motion_tests: None,
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        self.add_entry(PROJECT_MANIFEST_PATH, Role::Metadata, &manifest_bytes);
        for (path, value) in [
            (PARAMETERS_PATH, &inputs.parameters),
            (ANNOTATIONS_PATH, &inputs.annotations),
            (MECHANISM_PATH, &inputs.mechanism),
        ] {
            let bytes = serde_json::to_vec_pretty(value)?;
            self.add_entry(path, Role::Metadata, &bytes);
        }
        Ok(())
    }

    fn add_input_mesh_edit_files(
        &mut self,
        inputs: &Inputs,
        blobs: &BTreeMap<String, Vec<u8>>,
    ) -> Result<()> {
        for (asset, record) in &inputs.mesh_edits {
            if portable::valid_hash(&record.mesh_digest) {
                let path = portable::edited_mesh_path(&record.mesh_digest);
                if !self.entries.contains_key(&path) {
                    match blobs.get(&record.mesh_digest) {
                        Some(bytes) => self.add_entry(&path, Role::MeshEdit, bytes),
                        None => self.issue(
                            IssueKind::Missing,
                            &path,
                            format!("Edited mesh for `{asset}` is missing"),
                        ),
                    }
                }
            }
            for digest in record.retained_source_digests() {
                if !portable::valid_hash(digest) {
                    continue;
                }
                let path = portable::edited_mesh_path(digest);
                if self.entries.contains_key(&path) {
                    continue;
                }
                if let Some(bytes) = blobs.get(digest) {
                    self.add_entry(&path, Role::MeshEdit, bytes);
                }
            }
            for step in &record.steps {
                if let Some(delta) = &step.delta
                    && let Some(source) = inputs.files.get(delta)
                {
                    self.add_entry(delta, Role::Delta, source.as_bytes());
                }
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Closure> {
        let paths: Vec<String> = self.entries.keys().cloned().collect();
        let mut lowered: BTreeMap<String, String> = BTreeMap::new();
        for path in &paths {
            let key = path.to_lowercase();
            match lowered.get(&key) {
                Some(previous) => {
                    self.issue(
                        IssueKind::Collision,
                        path,
                        format!("Path collides case-insensitively with `{previous}`"),
                    );
                }
                None => {
                    lowered.insert(key, path.clone());
                }
            }
        }
        for path in &paths {
            for (index, ch) in path.char_indices() {
                if ch == '/' {
                    let prefix = &path[..index];
                    if self.entries.contains_key(prefix) {
                        self.issue(
                            IssueKind::Collision,
                            path,
                            format!("Path uses file `{prefix}` as a directory"),
                        );
                    }
                }
            }
        }

        let mut entries = Vec::with_capacity(paths.len());
        let mut changed_issues = Vec::new();
        for path in &paths {
            let role = self.entries[path].role;
            if is_managed_generator_path(path) && role != Role::Generator {
                self.issue(
                    IssueKind::Invalid,
                    path,
                    "Managed generator paths must use the generator role",
                );
            }
            if let Some(message) = internal_path_role_error(path, role) {
                self.issue(IssueKind::Invalid, path, message);
            }
            let draft = &self.entries[path];
            let bytes = draft.bytes;
            let sha256 = draft.sha256.clone();
            let mut declarations = self.declared.get(path).cloned().unwrap_or_default();
            declarations.sort();
            declarations.dedup();
            let digest = declarations
                .first()
                .cloned()
                .unwrap_or_else(|| sha256.clone());
            let mut changed = false;
            if let Some(expected) = managed_generator_digest(path)
                && expected != sha256.as_str()
            {
                changed = true;
                changed_issues.push(ClosureIssue {
                    kind: IssueKind::Changed,
                    path: path.clone(),
                    message: format!(
                        "Managed generator path expects digest `{expected}` but bytes hash to `{sha256}`"
                    ),
                });
            }
            if let Some(expected) = mesh_edit_digest(path)
                && expected != sha256.as_str()
            {
                changed = true;
                changed_issues.push(ClosureIssue {
                    kind: IssueKind::Changed,
                    path: path.clone(),
                    message: format!(
                        "Mesh edit blob path expects digest `{expected}` but bytes hash to `{sha256}`"
                    ),
                });
            }
            for declared in &declarations {
                if declared != &sha256 {
                    changed = true;
                    changed_issues.push(ClosureIssue {
                        kind: IssueKind::Changed,
                        path: path.clone(),
                        message: format!(
                            "Declared digest `{declared}` does not match content digest `{sha256}`"
                        ),
                    });
                }
            }
            entries.push(ClosureEntry {
                path: path.clone(),
                role,
                bytes,
                sha256,
                digest,
                changed,
            });
        }
        self.issues.extend(changed_issues);
        if entries.len() > MAX_FILES {
            return Err(Error::domain(
                "ARCHIVE_LIMIT",
                format!("Closure exceeds {MAX_FILES} files"),
            ));
        }
        self.issues.sort();
        self.issues.dedup();
        Ok(Closure {
            entry: self.entry.clone(),
            entries,
            issues: self.issues,
            references: self.references,
            payloads: self.payloads,
        })
    }
}

fn validate_link_path(path: &str) -> Result<()> {
    validate_project_path(path)?;
    if is_cadpad_data_path(path) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project metadata and mesh edit paths cannot be document links",
        ));
    }
    if is_asset_path(path) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "The assets prefix is reserved for managed asset references",
        ));
    }
    Ok(())
}

fn cycle_message(active: &[String], target: &str) -> String {
    let start = active
        .iter()
        .position(|path| path == target)
        .unwrap_or(0);
    let mut chain: Vec<&str> = active[start..].iter().map(String::as_str).collect();
    chain.push(target);
    format!("Circular project link: {}", chain.join(" -> "))
}

fn lookup_input_asset(
    inputs: &Inputs,
    blobs: &BTreeMap<String, Vec<u8>>,
    key: &str,
    path: &str,
) -> (Option<String>, Option<Vec<u8>>) {
    let mut candidates = vec![path.to_string()];
    if key != path {
        candidates.push(key.to_string());
    }
    for candidate in candidates {
        if let Some(digest) = inputs.assets.get(&candidate) {
            return (Some(digest.clone()), blobs.get(digest).cloned());
        }
    }
    (None, None)
}

fn resolve_entry(store: &Store, entry: &str) -> Result<Closure> {
    validate_project_path(entry)?;
    if is_managed_generator_path(entry) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "The entry must be a project source, not a managed generator file",
        ));
    }
    if is_cadpad_data_path(entry) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "The entry must be a project source, not .cadpad metadata or a mesh edit file",
        ));
    }
    if is_asset_path(entry) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "The entry must be a project source, not a managed asset",
        ));
    }
    let mut resolver = Resolver::new(entry);
    let bytes = store
        .read_source(entry)?
        .ok_or_else(|| Error::domain("MISSING_ENTRY", format!("Entry `{entry}` is missing")))?;
    resolver.add_entry(entry, Role::Entry, &bytes);
    match store {
        Store::Folder { root } => resolver.load_folder_project(root)?,
        Store::Inputs { inputs, .. } => {
            resolver.mesh_edits = inputs.mesh_edits.clone();
            resolver.add_input_project_metadata(inputs)?;
        }
    }
    if crate::native::project::is_native_path(entry) {
        resolver.visit_document(store, entry, &bytes, true)?;
    }
    match store {
        Store::Folder { root } => {
            resolver.add_folder_mesh_edit_files(root)?;
            resolver.add_folder_manifest_assets(root)?;
        }
        Store::Inputs { inputs, blobs } => {
            resolver.add_input_extras(inputs, blobs)?;
            resolver.add_input_mesh_edit_files(inputs, blobs)?;
        }
    }
    resolver.finish()
}

/// Resolve the closure of a native `.cadpad` (or other) entry in a project
/// folder. All paths are relative to `root`, so moved folders keep working.
pub fn resolve_closure_from_folder(root: &Path, entry: &str) -> Result<Closure> {
    let root = root.canonicalize()?;
    if !root.is_dir() {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project root must be a directory",
        ));
    }
    resolve_entry(&Store::Folder { root }, entry)
}

/// Resolve the closure of `inputs.entry_point` from revision inputs and their
/// managed asset blobs (digest -> bytes).
pub fn resolve_closure_from_inputs(
    inputs: &Inputs,
    blobs: &BTreeMap<String, Vec<u8>>,
) -> Result<Closure> {
    resolve_closure_for_entry(inputs, blobs, &inputs.entry_point)
}

/// Resolve the closure of an explicitly selected entry in revision inputs.
pub fn resolve_closure_for_entry(
    inputs: &Inputs,
    blobs: &BTreeMap<String, Vec<u8>>,
    entry: &str,
) -> Result<Closure> {
    resolve_entry(&Store::Inputs { inputs, blobs }, entry)
}

/// Rewrite project-relative links from `from` to `to` in every `.cadpad`
/// source in `inputs`, without absolute machine paths. Returns changes made.
pub fn relink_links(inputs: &mut Inputs, from: &str, to: &str) -> Result<usize> {
    validate_link_path(from)?;
    validate_link_path(to)?;
    if from == to {
        return Ok(0);
    }
    let mut changed = 0usize;
    let paths: Vec<String> = inputs
        .files
        .keys()
        .filter(|path| crate::native::project::is_native_path(path))
        .cloned()
        .collect();
    for path in paths {
        let Some(source) = inputs.files.get(&path).cloned() else {
            continue;
        };
        let Ok(mut value) = serde_json::from_str::<Value>(&source) else {
            continue;
        };
        let Some(object) = value.as_object_mut() else {
            continue;
        };
        let mut touched = false;
        if let Some(parts) = object.get_mut("parts").and_then(Value::as_array_mut) {
            for part in parts {
                if let Some(link) = part.get_mut("link").and_then(Value::as_object_mut)
                    && link.get("path").and_then(Value::as_str) == Some(from)
                {
                    link.insert("path".into(), json!(to));
                    changed += 1;
                    touched = true;
                }
            }
        }
        if let Some(generators) = object.get_mut("generators").and_then(Value::as_object_mut) {
            for generator in generators.values_mut() {
                let Some(source) = generator.get_mut("source").and_then(Value::as_object_mut)
                else {
                    continue;
                };
                if source.get("kind").and_then(Value::as_str) == Some("project")
                    && source.get("path").and_then(Value::as_str) == Some(from)
                {
                    source.insert("path".into(), json!(to));
                    changed += 1;
                    touched = true;
                }
            }
        }
        if touched {
            let mut bytes = serde_json::to_vec_pretty(&value)?;
            bytes.push(b'\n');
            let text = String::from_utf8(bytes)
                .map_err(|_| Error::domain("INVALID_DOCUMENT", "Document is not UTF-8"))?;
            inputs.files.insert(path, text);
        }
    }
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Deterministic ZIP container
// ---------------------------------------------------------------------------

const LOCAL_HEADER_SIGNATURE: u32 = 0x0403_4b50;
const CENTRAL_HEADER_SIGNATURE: u32 = 0x0201_4b50;
const EOCD_SIGNATURE: u32 = 0x0605_4b50;
const ZIP_UTF8_FLAG: u16 = 0x0800;

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn deflate_bytes(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(data)
        .map_err(|error| Error::domain("IO_ERROR", format!("Compression failed: {error}")))?;
    encoder
        .finish()
        .map_err(|error| Error::domain("IO_ERROR", format!("Compression failed: {error}")))
}

fn inflate_bytes(data: &[u8], limit: u64) -> Result<Vec<u8>> {
    let mut decoder = DeflateDecoder::new(data).take(limit.saturating_add(1));
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|_| Error::domain("ARCHIVE_CORRUPT", "Compressed member is corrupt"))?;
    if out.len() as u64 > limit {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            "Decompressed member exceeds its declared size",
        ));
    }
    Ok(out)
}

fn ratio_within_bound(uncompressed: u64, compressed: u64) -> bool {
    if uncompressed == 0 {
        return true;
    }
    if compressed == 0 {
        return false;
    }
    uncompressed <= compressed.saturating_mul(MAX_COMPRESSION_RATIO)
}

struct ZipMemberInput<'a> {
    name: String,
    data: &'a [u8],
    stored: bool,
}

fn encode_zip(members: Vec<ZipMemberInput<'_>>) -> Result<Vec<u8>> {
    if members.len() > u16::MAX as usize {
        return Err(Error::domain("ARCHIVE_LIMIT", "Too many ZIP members"));
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    let count = members.len() as u16;
    for member in members {
        let name = member.name.into_bytes();
        if name.len() > u16::MAX as usize {
            return Err(Error::domain(
                "ARCHIVE_LIMIT",
                "Archive member name is too long",
            ));
        }
        let raw_len = member.data.len();
        if raw_len > u32::MAX as usize {
            return Err(Error::domain("ARCHIVE_LIMIT", "Member exceeds 4 GiB"));
        }
        let crc = crc32fast::hash(member.data);
        let (method, payload): (u16, Cow<'_, [u8]>) = if member.stored {
            (0u16, Cow::Borrowed(member.data))
        } else {
            let compressed = deflate_bytes(member.data)?;
            if compressed.len() < member.data.len()
                && ratio_within_bound(member.data.len() as u64, compressed.len() as u64)
            {
                (8u16, Cow::Owned(compressed))
            } else {
                (0u16, Cow::Borrowed(member.data))
            }
        };
        let payload = payload.as_ref();
        if payload.len() > u32::MAX as usize || out.len() > u32::MAX as usize {
            return Err(Error::domain("ARCHIVE_LIMIT", "Archive exceeds 4 GiB"));
        }
        let offset = out.len() as u32;

        put_u32(&mut out, LOCAL_HEADER_SIGNATURE);
        put_u16(&mut out, 20);
        put_u16(&mut out, ZIP_UTF8_FLAG);
        put_u16(&mut out, method);
        put_u16(&mut out, FIXED_ZIP_TIME);
        put_u16(&mut out, FIXED_ZIP_DATE);
        put_u32(&mut out, crc);
        put_u32(&mut out, payload.len() as u32);
        put_u32(&mut out, raw_len as u32);
        put_u16(&mut out, name.len() as u16);
        put_u16(&mut out, 0);
        out.extend_from_slice(&name);
        out.extend_from_slice(payload);

        put_u32(&mut central, CENTRAL_HEADER_SIGNATURE);
        put_u16(&mut central, 20); // version made by (MS-DOS, zip 2.0)
        put_u16(&mut central, 20); // version needed
        put_u16(&mut central, ZIP_UTF8_FLAG);
        put_u16(&mut central, method);
        put_u16(&mut central, FIXED_ZIP_TIME);
        put_u16(&mut central, FIXED_ZIP_DATE);
        put_u32(&mut central, crc);
        put_u32(&mut central, payload.len() as u32);
        put_u32(&mut central, raw_len as u32);
        put_u16(&mut central, name.len() as u16);
        put_u16(&mut central, 0); // extra
        put_u16(&mut central, 0); // comment
        put_u16(&mut central, 0); // disk start
        put_u16(&mut central, 0); // internal attributes
        put_u32(&mut central, 0); // external attributes
        put_u32(&mut central, offset);
        central.extend_from_slice(&name);
    }
    if out.len() > u32::MAX as usize || central.len() > u32::MAX as usize {
        return Err(Error::domain("ARCHIVE_LIMIT", "Archive exceeds 4 GiB"));
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    put_u32(&mut out, EOCD_SIGNATURE);
    put_u16(&mut out, 0); // disk number
    put_u16(&mut out, 0); // central directory disk
    put_u16(&mut out, count);
    put_u16(&mut out, count);
    put_u32(&mut out, central_size);
    put_u32(&mut out, central_offset);
    put_u16(&mut out, 0); // comment length
    Ok(out)
}

struct ZipEntry {
    name: String,
    method: u16,
    crc32: u32,
    uncompressed_size: u64,
    data_start: usize,
    data_end: usize,
}

fn find_eocd(bytes: &[u8]) -> Result<usize> {
    if bytes.len() < 22 {
        return Err(Error::domain("INVALID_ARCHIVE", "Archive is truncated"));
    }
    let minimum = bytes.len().saturating_sub(22 + u16::MAX as usize);
    let mut position = bytes.len() - 22;
    loop {
        if read_u32(bytes, position) == Some(EOCD_SIGNATURE) {
            let comment_len = read_u16(bytes, position + 20).unwrap_or(0) as usize;
            if position + 22 + comment_len == bytes.len() {
                return Ok(position);
            }
        }
        if position == minimum {
            break;
        }
        position -= 1;
    }
    Err(Error::domain(
        "INVALID_ARCHIVE",
        "Archive is truncated or has no ZIP end record",
    ))
}

fn parse_zip(bytes: &[u8], expanded_limit: u64) -> Result<Vec<ZipEntry>> {
    let eocd = find_eocd(bytes)?;
    let disk = read_u16(bytes, eocd + 4).unwrap_or(1);
    let central_disk = read_u16(bytes, eocd + 6).unwrap_or(1);
    let entries_on_disk = read_u16(bytes, eocd + 8).unwrap_or(0);
    let total_entries = read_u16(bytes, eocd + 10).unwrap_or(0);
    let central_size = read_u32(bytes, eocd + 12).unwrap_or(0) as usize;
    let central_offset = read_u32(bytes, eocd + 16).unwrap_or(0) as usize;
    if disk != 0 || central_disk != 0 || entries_on_disk != total_entries {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "Multi-disk ZIP archives are not supported",
        ));
    }
    if total_entries == u16::MAX
        || central_size == u32::MAX as usize
        || central_offset == u32::MAX as usize
    {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "ZIP64 archives are not supported",
        ));
    }
    if total_entries as usize > MAX_FILES + 1 {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            format!("Archive has more than {MAX_FILES} files"),
        ));
    }
    if central_offset
        .checked_add(central_size)
        .is_none_or(|end| end != eocd)
    {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "ZIP central directory does not match the end record",
        ));
    }
    let mut cursor = central_offset;
    let mut entries = Vec::with_capacity(total_entries as usize);
    let mut names = BTreeSet::new();
    let mut header_expanded: u64 = 0;
    for _ in 0..total_entries {
        if bytes.get(cursor..cursor + 46).is_none()
            || read_u32(bytes, cursor) != Some(CENTRAL_HEADER_SIGNATURE)
        {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                "ZIP central directory is corrupt",
            ));
        }
        let flags = read_u16(bytes, cursor + 8).unwrap();
        let method = read_u16(bytes, cursor + 10).unwrap();
        let crc = read_u32(bytes, cursor + 16).unwrap();
        let compressed = read_u32(bytes, cursor + 20).unwrap() as u64;
        let uncompressed = read_u32(bytes, cursor + 24).unwrap() as u64;
        let name_len = read_u16(bytes, cursor + 28).unwrap() as usize;
        let extra_len = read_u16(bytes, cursor + 30).unwrap() as usize;
        let comment_len = read_u16(bytes, cursor + 32).unwrap() as usize;
        let disk_start = read_u16(bytes, cursor + 34).unwrap();
        let external = read_u32(bytes, cursor + 38).unwrap();
        let offset = read_u32(bytes, cursor + 42).unwrap() as usize;
        if !compressed_file_sizes(compressed) || !compressed_file_sizes(uncompressed) {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                "ZIP64 member sizes are not supported",
            ));
        }
        let name_start = cursor + 46;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| Error::domain("INVALID_ARCHIVE", "ZIP member name overflows"))?;
        let name = bytes
            .get(name_start..name_end)
            .ok_or_else(|| Error::domain("INVALID_ARCHIVE", "ZIP member name is truncated"))?
            .to_vec();
        let name = String::from_utf8(name).map_err(|_| {
            Error::domain("INVALID_ARCHIVE", "ZIP member names must be UTF-8")
        })?;
        if flags & !ZIP_UTF8_FLAG != 0 {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                "Encrypted or streamed ZIP members are not supported",
            ));
        }
        if disk_start != 0 {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                "Multi-disk ZIP members are not supported",
            ));
        }
        if method != 0 && method != 8 {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Unsupported ZIP compression method {method}"),
            ));
        }
        validate_archive_path(&name)?;
        if name.ends_with('/') {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                "Directory entries are not allowed in a cadpack archive",
            ));
        }
        if is_link_or_directory(external) {
            return Err(Error::domain(
                "ARCHIVE_LINK",
                format!("Archive member `{name}` is a link or directory"),
            ));
        }
        if method == 0 && compressed != uncompressed {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Stored member `{name}` has inconsistent sizes"),
            ));
        }
        if !ratio_within_bound(uncompressed, compressed) {
            return Err(Error::domain(
                "ARCHIVE_COMPRESSION_RATIO",
                format!("Member `{name}` exceeds the compression ratio limit"),
            ));
        }
        header_expanded = header_expanded
            .checked_add(uncompressed)
            .ok_or_else(|| Error::domain("ARCHIVE_LIMIT", "Archive size overflows"))?;
        if header_expanded > expanded_limit {
            return Err(Error::domain(
                "ARCHIVE_LIMIT",
                "Archive expands beyond the size limit",
            ));
        }
        if !names.insert(name.clone()) {
            return Err(Error::domain(
                "ARCHIVE_DUPLICATE",
                format!("Duplicate archive member `{name}`"),
            ));
        }
        cursor = name_end
            .checked_add(extra_len)
            .and_then(|value| value.checked_add(comment_len))
            .ok_or_else(|| Error::domain("INVALID_ARCHIVE", "ZIP central directory overflows"))?;
        if cursor > central_offset + central_size {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                "ZIP central directory is truncated",
            ));
        }

        let local = bytes.get(offset..offset + 30).ok_or_else(|| {
            Error::domain("INVALID_ARCHIVE", "ZIP local header is truncated")
        })?;
        if read_u32(local, 0) != Some(LOCAL_HEADER_SIGNATURE) {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                "ZIP local header signature is missing",
            ));
        }
        let local_flags = read_u16(local, 6).unwrap();
        let local_method = read_u16(local, 8).unwrap();
        let local_crc = read_u32(local, 14).unwrap();
        let local_compressed = read_u32(local, 18).unwrap() as u64;
        let local_uncompressed = read_u32(local, 22).unwrap() as u64;
        let local_name_len = read_u16(local, 26).unwrap() as usize;
        let local_extra_len = read_u16(local, 28).unwrap() as usize;
        if local_flags != flags
            || local_method != method
            || local_crc != crc
            || local_compressed != compressed
            || local_uncompressed != uncompressed
        {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("ZIP local header disagrees with central directory for `{name}`"),
            ));
        }
        let local_name = bytes
            .get(offset + 30..offset + 30 + local_name_len)
            .ok_or_else(|| Error::domain("INVALID_ARCHIVE", "ZIP local name is truncated"))?;
        if local_name != name.as_bytes() {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                "ZIP local and central member names differ",
            ));
        }
        let data_start = offset + 30 + local_name_len + local_extra_len;
        let data_end = data_start
            .checked_add(compressed as usize)
            .ok_or_else(|| Error::domain("INVALID_ARCHIVE", "ZIP member is truncated"))?;
        if data_end > central_offset {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                "ZIP member data overlaps the central directory",
            ));
        }
        entries.push(ZipEntry {
            name,
            method,
            crc32: crc,
            uncompressed_size: uncompressed,
            data_start,
            data_end,
        });
    }
    if cursor != central_offset + central_size {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "ZIP central directory has trailing bytes",
        ));
    }
    let _ = bytes;
    Ok(entries)
}

fn compressed_file_sizes(value: u64) -> bool {
    value != u32::MAX as u64
}

fn is_link_or_directory(external: u32) -> bool {
    if external & 0x10 != 0 {
        return true; // DOS directory attribute
    }
    let mode = (external >> 16) & 0xF000;
    matches!(mode, 0xA000 | 0x4000)
}

fn member_unchecked(bytes: &[u8], entry: &ZipEntry) -> Result<Vec<u8>> {
    let raw = bytes
        .get(entry.data_start..entry.data_end)
        .ok_or_else(|| Error::domain("INVALID_ARCHIVE", "ZIP member data is truncated"))?;
    let data = match entry.method {
        0 => raw.to_vec(),
        8 => inflate_bytes(raw, entry.uncompressed_size)?,
        _ => {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                "Unsupported ZIP compression method",
            ));
        }
    };
    if data.len() as u64 != entry.uncompressed_size {
        return Err(Error::domain(
            "ARCHIVE_CORRUPT",
            format!("Member `{}` does not match its declared size", entry.name),
        ));
    }
    Ok(data)
}

fn member_data(bytes: &[u8], entry: &ZipEntry) -> Result<Vec<u8>> {
    let data = member_unchecked(bytes, entry)?;
    if crc32fast::hash(&data) != entry.crc32 {
        return Err(Error::domain(
            "ARCHIVE_CORRUPT",
            format!("Member `{}` failed its checksum", entry.name),
        ));
    }
    Ok(data)
}

// ---------------------------------------------------------------------------
// Manifest validation and archive validation (J04/J05)
// ---------------------------------------------------------------------------

fn parse_manifest(bytes: &[u8]) -> Result<Manifest> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| Error::domain("INVALID_ARCHIVE", format!("manifest.json is not valid JSON: {error}")))?;
    let object = value
        .as_object()
        .ok_or_else(|| Error::domain("INVALID_ARCHIVE", "manifest.json must be an object"))?;
    let version = object
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| Error::domain("INVALID_ARCHIVE", "manifest.json needs a version"))?;
    if version > VERSION as u64 {
        return Err(Error::domain(
            "UNSUPPORTED_ARCHIVE_VERSION",
            format!("Archive version {version} is newer than this app supports ({VERSION})"),
        )
        .with_details(json!({"version": version, "supported": VERSION})));
    }
    if !(1..=VERSION as u64).contains(&version) {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            format!("Unsupported archive version {version}"),
        ));
    }
    let schema = object
        .get("schema")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if schema != SCHEMA {
        if schema.starts_with("cadpack/") {
            return Err(Error::domain(
                "UNSUPPORTED_ARCHIVE_VERSION",
                format!("Archive schema `{schema}` is not supported by this app ({SCHEMA})"),
            )
            .with_details(json!({"schema": schema, "supported": SCHEMA})));
        }
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "manifest.json has an unknown schema",
        ));
    }
    serde_json::from_value(value).map_err(|error| {
        Error::domain(
            "INVALID_ARCHIVE",
            format!("manifest.json does not match the schema: {error}"),
        )
    })
}

struct ValidatedArchive {
    manifest: Manifest,
    /// Logical path -> bytes. `Arc` lets deduplicated asset links share one
    /// buffer instead of cloning it per logical path.
    files: BTreeMap<String, Arc<Vec<u8>>>,
    expanded_bytes: u64,
}

fn validate_archive(
    bytes: &[u8],
    max_expanded: Option<u64>,
    retain_files: bool,
) -> Result<ValidatedArchive> {
    let limit = MAX_EXPANDED_BYTES.min(max_expanded.unwrap_or(MAX_EXPANDED_BYTES));
    let entries = parse_zip(bytes, limit)?;
    let mut by_name: BTreeMap<String, &ZipEntry> = BTreeMap::new();
    for entry in &entries {
        by_name.insert(entry.name.clone(), entry);
    }
    let manifest_entry = by_name
        .get(MANIFEST_NAME)
        .ok_or_else(|| Error::domain("INVALID_ARCHIVE", "Archive has no manifest.json"))?;
    let manifest_raw = member_unchecked(bytes, manifest_entry)?;
    let manifest = parse_manifest(&manifest_raw)?;
    validate_manifest(&manifest, limit)?;

    let mut expected: BTreeSet<String> = BTreeSet::new();
    expected.insert(MANIFEST_NAME.to_string());
    for entry in &manifest.entries {
        if !is_asset_path(&entry.path) {
            expected.insert(entry.path.clone());
        }
    }
    for digest in manifest.blobs.keys() {
        expected.insert(format!("{BLOBS_DIRECTORY}/{digest}"));
    }
    for name in by_name.keys() {
        if !expected.contains(name) {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Archive contains unexpected member `{name}`"),
            ));
        }
    }
    for name in &expected {
        if !by_name.contains_key(name) {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Archive is missing member `{name}`"),
            ));
        }
    }

    let mut files: BTreeMap<String, Arc<Vec<u8>>> = BTreeMap::new();
    let mut blobs: BTreeMap<String, Arc<Vec<u8>>> = BTreeMap::new();
    let mut physical_expanded: u64 = manifest_entry.uncompressed_size;
    for entry in &manifest.entries {
        if is_asset_path(&entry.path) {
            continue;
        }
        let member = by_name[&entry.path];
        let data = member_data(bytes, member)?;
        if data.len() as u64 != entry.bytes {
            return Err(Error::domain(
                "ARCHIVE_CORRUPT",
                format!("Member `{}` does not match its manifest length", entry.path),
            ));
        }
        if portable::bytes_hash(&data) != entry.sha256 {
            return Err(Error::domain(
                "ARCHIVE_DIGEST_MISMATCH",
                format!("Member `{}` does not match its manifest digest", entry.path),
            ));
        }
        physical_expanded = physical_expanded.saturating_add(member.uncompressed_size);
        if retain_files {
            files.insert(entry.path.clone(), Arc::new(data));
        }
    }
    for (digest, declared_size) in &manifest.blobs {
        let name = format!("{BLOBS_DIRECTORY}/{digest}");
        let member = by_name[&name];
        let data = member_data(bytes, member)?;
        if data.len() as u64 != *declared_size {
            return Err(Error::domain(
                "ARCHIVE_CORRUPT",
                format!("Blob `{digest}` does not match its manifest length"),
            ));
        }
        if portable::bytes_hash(&data) != *digest {
            return Err(Error::domain(
                "ARCHIVE_DIGEST_MISMATCH",
                format!("Blob `{digest}` does not match its content digest"),
            ));
        }
        physical_expanded = physical_expanded.saturating_add(member.uncompressed_size);
        if retain_files {
            blobs.insert(digest.clone(), Arc::new(data));
        }
    }
    if member_data(bytes, manifest_entry)? != manifest_raw {
        return Err(Error::domain(
            "ARCHIVE_CORRUPT",
            "manifest.json changed between reads",
        ));
    }
    if physical_expanded > limit {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            "Archive expands beyond the size limit",
        ));
    }
    if retain_files {
        for entry in &manifest.entries {
            if is_asset_path(&entry.path) {
                let digest = &manifest.assets[&entry.path];
                files.insert(entry.path.clone(), blobs[digest].clone());
            }
        }
    }
    Ok(ValidatedArchive {
        manifest,
        files,
        expanded_bytes: physical_expanded,
    })
}

fn validate_manifest(manifest: &Manifest, limit: u64) -> Result<()> {
    if manifest.tool.name.trim().is_empty() || manifest.tool.version.trim().is_empty() {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "manifest.json needs tool name and version",
        ));
    }
    if manifest.created.trim().is_empty() || manifest.created.len() > 64 {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "manifest.json needs a fixed creation marker",
        ));
    }
    if manifest.entries.len() > MAX_FILES {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            format!("Archive has more than {MAX_FILES} files"),
        ));
    }
    if manifest.entries.is_empty() {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "Archive lists no files",
        ));
    }
    validate_project_path(&manifest.root_entry)
        .map_err(|error| Error::domain("INVALID_ARCHIVE_PATH", error.to_string()))?;
    if is_managed_generator_path(&manifest.root_entry) {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "The root entry must not be a managed generator file",
        ));
    }
    if is_cadpad_data_path(&manifest.root_entry) {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "The root entry must not be .cadpad metadata or a mesh edit file",
        ));
    }
    let mut previous: Option<&str> = None;
    let mut lowered: BTreeMap<String, String> = BTreeMap::new();
    let mut paths: BTreeSet<String> = BTreeSet::new();
    let mut restored_total: u64 = 0;
    let mut entry_roles = 0usize;
    for entry in &manifest.entries {
        validate_project_path(&entry.path)
            .map_err(|error| Error::domain("INVALID_ARCHIVE_PATH", error.to_string()))?;
        if manifest.version < 2
            && (is_cadpad_data_path(&entry.path)
                || matches!(entry.role, Role::Metadata | Role::MeshEdit | Role::Delta))
        {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!(
                    "Archive version {} does not support project metadata entry `{}`",
                    manifest.version, entry.path
                ),
            ));
        }
        if is_managed_generator_path(&entry.path) && entry.role != Role::Generator {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!(
                    "Managed generator path `{}` must use the generator role",
                    entry.path
                ),
            ));
        }
        if let Some(message) = internal_path_role_error(&entry.path, entry.role) {
            return Err(Error::domain("INVALID_ARCHIVE", message));
        }
        if let Some(expected) = managed_generator_digest(&entry.path)
            && expected != entry.sha256.as_str()
        {
            return Err(Error::domain(
                "ARCHIVE_DIGEST_MISMATCH",
                format!(
                    "Managed generator entry `{}` does not match its content digest",
                    entry.path
                ),
            ));
        }
        if let Some(expected) = mesh_edit_digest(&entry.path)
            && expected != entry.sha256.as_str()
        {
            return Err(Error::domain(
                "ARCHIVE_DIGEST_MISMATCH",
                format!(
                    "Mesh edit entry `{}` does not match its content digest",
                    entry.path
                ),
            ));
        }
        if let Some(previous) = previous {
            if entry.path == previous {
                return Err(Error::domain(
                    "ARCHIVE_DUPLICATE",
                    format!("Duplicate manifest entry `{}`", entry.path),
                ));
            }
            if entry.path.as_str() < previous {
                return Err(Error::domain(
                    "INVALID_ARCHIVE",
                    "Manifest entries are not sorted by path",
                ));
            }
        }
        previous = Some(&entry.path);
        let key = entry.path.to_lowercase();
        if let Some(other) = lowered.get(&key) {
            return Err(Error::domain(
                "ARCHIVE_DUPLICATE",
                format!(
                    "Manifest entries `{other}` and `{}` collide case-insensitively",
                    entry.path
                ),
            ));
        }
        lowered.insert(key, entry.path.clone());
        for (index, ch) in entry.path.char_indices() {
            if ch == '/' && paths.contains(&entry.path[..index]) {
                return Err(Error::domain(
                    "ARCHIVE_DUPLICATE",
                    format!(
                        "Manifest entry `{}` uses a file as a directory",
                        entry.path
                    ),
                ));
            }
        }
        paths.insert(entry.path.clone());
        if !portable::valid_hash(&entry.sha256) {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Manifest entry `{}` has an invalid digest", entry.path),
            ));
        }
        if entry.bytes > MAX_EXPANDED_BYTES {
            return Err(Error::domain(
                "ARCHIVE_LIMIT",
                format!("Manifest entry `{}` is too large", entry.path),
            ));
        }
        restored_total = restored_total
            .checked_add(entry.bytes)
            .ok_or_else(|| Error::domain("ARCHIVE_LIMIT", "Archive size overflows"))?;
        if restored_total > limit {
            return Err(Error::domain(
                "ARCHIVE_LIMIT",
                "Archive entries exceed the size limit",
            ));
        }
        if entry.role == Role::Entry {
            entry_roles += 1;
            if entry.path != manifest.root_entry {
                return Err(Error::domain(
                    "INVALID_ARCHIVE",
                    "The entry role must belong to the root entry",
                ));
            }
        }
    }
    if entry_roles != 1 {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "Archive needs exactly one root entry",
        ));
    }
    if !paths.contains(&manifest.root_entry) {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "Archive root entry is not listed",
        ));
    }
    for digest in manifest.blobs.keys() {
        if !portable::valid_hash(digest) {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Blob key `{digest}` is not a SHA-256 digest"),
            ));
        }
    }
    let mut referenced_blobs: BTreeSet<&str> = BTreeSet::new();
    let mut asset_paths: BTreeSet<&str> = BTreeSet::new();
    for (path, digest) in &manifest.assets {
        validate_project_path(path)
            .map_err(|error| Error::domain("INVALID_ARCHIVE_PATH", error.to_string()))?;
        if !is_asset_path(path) {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Asset link `{path}` must live under assets/"),
            ));
        }
        if !portable::valid_hash(digest) {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Asset link `{path}` has an invalid digest"),
            ));
        }
        if !manifest.blobs.contains_key(digest) {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Asset link `{path}` points at a missing blob"),
            ));
        }
        referenced_blobs.insert(digest.as_str());
        let entry = manifest
            .entries
            .iter()
            .find(|entry| entry.path == *path)
            .ok_or_else(|| {
                Error::domain(
                    "INVALID_ARCHIVE",
                    format!("Asset link `{path}` has no manifest entry"),
                )
            })?;
        if entry.role != Role::Asset && entry.role != Role::Font {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Asset link `{path}` has a non-asset role"),
            ));
        }
        if entry.sha256 != *digest {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Asset link `{path}` digest disagrees with its entry"),
            ));
        }
        asset_paths.insert(path.as_str());
    }
    for entry in &manifest.entries {
        if is_asset_path(&entry.path) {
            if !asset_paths.contains(entry.path.as_str()) {
                return Err(Error::domain(
                    "INVALID_ARCHIVE",
                    format!("Asset entry `{}` has no logical asset link", entry.path),
                ));
            }
            let digest = &manifest.assets[&entry.path];
            if manifest.blobs.get(digest) != Some(&entry.bytes) {
                return Err(Error::domain(
                    "INVALID_ARCHIVE",
                    format!("Asset entry `{}` size disagrees with its blob", entry.path),
                ));
            }
        }
    }
    for digest in manifest.blobs.keys() {
        if !referenced_blobs.contains(digest.as_str()) {
            return Err(Error::domain(
                "INVALID_ARCHIVE",
                format!("Blob `{digest}` is not linked by any asset"),
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Export (J04/J06)
// ---------------------------------------------------------------------------

struct BuiltArchive {
    bytes: Vec<u8>,
    entries: Vec<ArchiveEntry>,
    assets: BTreeMap<String, String>,
    blobs: BTreeMap<String, u64>,
    expanded_bytes: u64,
    archive_sha256: String,
}

fn check_closure_entries(closure: &Closure, entry: &str) -> Result<()> {
    if closure.entry != entry {
        return Err(Error::domain(
            "ENTRY_MISMATCH",
            format!(
                "Closure was resolved for `{}`, not `{entry}`",
                closure.entry
            ),
        ));
    }
    if is_cadpad_data_path(entry) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "The entry must be a project source, not .cadpad metadata or a mesh edit file",
        ));
    }
    if !closure.issues.is_empty() {
        return Err(Error::domain(
            "INCOMPLETE_CLOSURE",
            "Fix missing, circular, changed or colliding inputs before export",
        )
        .with_details(json!({"issues": closure.issues})));
    }
    if closure.entries.is_empty() {
        return Err(Error::domain("INCOMPLETE_CLOSURE", "Closure is empty"));
    }
    if closure.entries.len() > MAX_FILES {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            format!("Closure exceeds {MAX_FILES} files"),
        ));
    }
    let mut previous: Option<&str> = None;
    let mut lowered: BTreeMap<String, String> = BTreeMap::new();
    let mut paths: BTreeSet<String> = BTreeSet::new();
    let mut roots = 0usize;
    for entry_item in &closure.entries {
        validate_project_path(&entry_item.path)?;
        if is_managed_generator_path(&entry_item.path) && entry_item.role != Role::Generator {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Managed generator paths must use the generator role",
            ));
        }
        if let Some(message) = internal_path_role_error(&entry_item.path, entry_item.role) {
            return Err(Error::domain("INVALID_REQUEST", message));
        }
        if let Some(expected) = managed_generator_digest(&entry_item.path)
            && expected != entry_item.sha256.as_str()
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                format!(
                    "Managed generator entry `{}` does not match its content digest",
                    entry_item.path
                ),
            ));
        }
        if let Some(expected) = mesh_edit_digest(&entry_item.path)
            && expected != entry_item.sha256.as_str()
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                format!(
                    "Mesh edit entry `{}` does not match its content digest",
                    entry_item.path
                ),
            ));
        }
        if let Some(previous) = previous
            && entry_item.path.as_str() <= previous
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Closure entries must be unique and sorted by path",
            ));
        }
        previous = Some(&entry_item.path);
        let key = entry_item.path.to_lowercase();
        if lowered.insert(key, entry_item.path.clone()).is_some() {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Closure paths collide case-insensitively",
            ));
        }
        for (index, ch) in entry_item.path.char_indices() {
            if ch == '/' && paths.contains(&entry_item.path[..index]) {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Closure paths use a file as a directory",
                ));
            }
        }
        paths.insert(entry_item.path.clone());
        if !portable::valid_hash(&entry_item.sha256) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                format!("Closure entry `{}` has an invalid digest", entry_item.path),
            ));
        }
        if entry_item.role == Role::Entry {
            roots += 1;
            if entry_item.path != entry {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "The entry role must belong to the exported entry",
                ));
            }
        }
    }
    if roots != 1 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Closure needs exactly one entry",
        ));
    }
    Ok(())
}

fn build_archive(
    inputs: Option<&Inputs>,
    entry: &str,
    closure: &Closure,
) -> Result<BuiltArchive> {
    validate_project_path(entry)?;
    check_closure_entries(closure, entry)?;

    let mut entries = Vec::with_capacity(closure.entries.len());
    let mut blobs: BTreeMap<String, u64> = BTreeMap::new();
    let mut assets: BTreeMap<String, String> = BTreeMap::new();
    let mut blob_payloads: BTreeMap<String, &[u8]> = BTreeMap::new();
    let mut non_asset_payloads: BTreeMap<String, &[u8]> = BTreeMap::new();
    let mut restored_total: u64 = 0;

    for item in &closure.entries {
        let payload = closure.payload(&item.path).ok_or_else(|| {
            Error::domain(
                "STALE_CLOSURE",
                format!("Closure payload for `{}` is unavailable", item.path),
            )
        })?;
        let sha256 = portable::bytes_hash(payload);
        if payload.len() as u64 != item.bytes || sha256 != item.sha256 {
            return Err(Error::domain(
                "STALE_CLOSURE",
                format!("Closure payload for `{}` changed after resolution", item.path),
            ));
        }
        if is_asset_path(&item.path) {
            let key = item.path.strip_prefix(ASSETS_PREFIX).unwrap_or(&item.path);
            if let Some(declared) = inputs.and_then(|inputs| inputs.assets.get(key))
                && declared != &sha256
            {
                return Err(Error::domain(
                    "STALE_CLOSURE",
                    format!("Asset `{key}` changed after resolution"),
                ));
            }
            if let Some(existing) = blob_payloads.get(&sha256)
                && *existing != payload
            {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Identical asset digest has different bytes",
                ));
            }
            blob_payloads.entry(sha256.clone()).or_insert(payload);
            blobs.insert(sha256.clone(), payload.len() as u64);
            assets.insert(item.path.clone(), sha256.clone());
        } else {
            if let Some(source) = inputs.and_then(|inputs| inputs.files.get(&item.path))
                && portable::bytes_hash(source.as_bytes()) != sha256
            {
                return Err(Error::domain(
                    "STALE_CLOSURE",
                    format!("Source `{}` changed after resolution", item.path),
                ));
            }
            non_asset_payloads.insert(item.path.clone(), payload);
        }
        restored_total = restored_total
            .checked_add(payload.len() as u64)
            .ok_or_else(|| Error::domain("ARCHIVE_LIMIT", "Archive size overflows"))?;
        entries.push(ArchiveEntry {
            path: item.path.clone(),
            role: item.role,
            bytes: payload.len() as u64,
            sha256,
        });
    }
    if restored_total > MAX_EXPANDED_BYTES {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            "Closure exceeds the expanded size limit",
        ));
    }

    let manifest = Manifest {
        schema: SCHEMA.to_string(),
        version: VERSION,
        root_entry: entry.to_string(),
        tool: Tool {
            name: "cadpad".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        created: FIXED_CREATED.to_string(),
        entries: entries.clone(),
        blobs: blobs.clone(),
        assets: assets.clone(),
    };
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    manifest_bytes.push(b'\n');

    let mut members: Vec<ZipMemberInput<'_>> = Vec::new();
    members.push(ZipMemberInput {
        name: MANIFEST_NAME.to_string(),
        data: &manifest_bytes,
        stored: true,
    });
    for (path, data) in &non_asset_payloads {
        members.push(ZipMemberInput {
            name: path.clone(),
            data,
            stored: false,
        });
    }
    for (digest, data) in &blob_payloads {
        members.push(ZipMemberInput {
            name: format!("{BLOBS_DIRECTORY}/{digest}"),
            data,
            stored: false,
        });
    }
    members.sort_by(|left, right| left.name.cmp(&right.name));
    if members.len() > MAX_FILES + 1 {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            format!("Archive has more than {MAX_FILES} files"),
        ));
    }
    let mut physical_total = manifest_bytes.len() as u64;
    for member in &members {
        if member.name != MANIFEST_NAME {
            physical_total = physical_total
                .checked_add(member.data.len() as u64)
                .ok_or_else(|| Error::domain("ARCHIVE_LIMIT", "Archive size overflows"))?;
        }
    }
    if physical_total > MAX_EXPANDED_BYTES {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            "Archive expands beyond the size limit",
        ));
    }
    let bytes = encode_zip(members)?;
    let archive_sha256 = portable::bytes_hash(&bytes);
    Ok(BuiltArchive {
        bytes,
        entries,
        assets,
        blobs,
        expanded_bytes: physical_total,
        archive_sha256,
    })
}

/// Deterministic `.cadpack` bytes for the resolved closure and entry.
pub fn archive_bytes(inputs: &Inputs, entry: &str, closure: &Closure) -> Result<Vec<u8>> {
    Ok(build_archive(Some(inputs), entry, closure)?.bytes)
}

struct RemoveOnDrop {
    path: Option<PathBuf>,
    directory: bool,
}

impl RemoveOnDrop {
    fn new(path: PathBuf, directory: bool) -> Self {
        Self {
            path: Some(path),
            directory,
        }
    }
    fn disarm(&mut self) -> PathBuf {
        self.path.take().expect("guard was not disarmed")
    }
}

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            if self.directory {
                let _ = fs::remove_dir_all(path);
            } else {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Write a deterministic `.cadpack` archive for the resolved closure.
///
/// The archive is written to a temporary sibling and atomically renamed, so an
/// interrupted export never leaves a partial destination.
pub fn export_archive(
    inputs: &Inputs,
    entry: &str,
    closure: &Closure,
    destination: &Path,
) -> Result<Report> {
    let built = build_archive(Some(inputs), entry, closure)?;
    write_built_archive(built, destination, entry, closure.references.clone())
}

/// Resolve and export one entry from a project folder as a deterministic
/// `.cadpack` archive. Folder-project metadata, mesh-edit blobs/deltas,
/// managed generator sidecars, linked models and managed assets are included.
pub fn export_folder_archive(
    directory: &Path,
    entry: &str,
    destination: &Path,
) -> Result<Report> {
    let closure = resolve_closure_from_folder(directory, entry)?;
    if !closure.is_clean() {
        return Err(Error::domain(
            "INCOMPLETE_CLOSURE",
            "Fix missing, circular, changed or colliding inputs before export",
        )
        .with_details(json!({"issues": closure.issues})));
    }
    let built = build_archive(None, entry, &closure)?;
    write_built_archive(built, destination, entry, closure.references.clone())
}

fn write_built_archive(
    built: BuiltArchive,
    destination: &Path,
    entry: &str,
    references: BTreeMap<String, Vec<String>>,
) -> Result<Report> {
    let parent = destination.parent().filter(|path| !path.as_os_str().is_empty());
    let parent = parent.unwrap_or_else(|| Path::new("."));
    let metadata = fs::metadata(parent).map_err(|error| {
        Error::domain(
            "INVALID_DESTINATION",
            format!("Destination folder is unavailable: {error}"),
        )
    })?;
    if !metadata.is_dir() {
        return Err(Error::domain(
            "INVALID_DESTINATION",
            "Destination folder is not a directory",
        ));
    }
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Error::domain("INVALID_DESTINATION", "Destination needs a file name"))?;
    let temporary = parent.join(format!(".{name}.{}.tmp", crate::id()));
    let mut guard = RemoveOnDrop::new(temporary.clone(), false);
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        let mut file = options.open(&temporary).map_err(|error| {
            Error::domain(
                "IO_ERROR",
                format!("Could not create the archive staging file: {error}"),
            )
        })?;
        file.write_all(&built.bytes).map_err(|error| {
            Error::domain(
                "IO_ERROR",
                format!("Could not write the archive: {error}"),
            )
        })?;
        file.sync_all().map_err(|error| {
            Error::domain(
                "IO_ERROR",
                format!("Could not finish writing the archive: {error}"),
            )
        })?;
    }
    let temporary = guard.disarm();
    if let Err(error) = crate::platform::rename(&temporary, destination) {
        let _ = fs::remove_file(&temporary);
        return Err(Error::domain(
            "IO_ERROR",
            format!("Could not move the archive into place: {error}"),
        ));
    }
    Ok(Report {
        path: destination.to_path_buf(),
        format: SCHEMA.to_string(),
        version: VERSION,
        root_entry: entry.to_string(),
        bytes: built.bytes.len() as u64,
        sha256: built.archive_sha256,
        expanded_bytes: built.expanded_bytes,
        entries: built.entries,
        assets: built.assets,
        blobs: built.blobs,
        references,
    })
}

// ---------------------------------------------------------------------------
// Inspect and unpack (J05/J06)
// ---------------------------------------------------------------------------

fn read_archive_file(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::metadata(path).map_err(|error| {
        Error::domain(
            "INVALID_ARCHIVE",
            format!("Could not read the archive: {error}"),
        )
    })?;
    if !metadata.is_file() {
        return Err(Error::domain(
            "INVALID_ARCHIVE",
            "Archive path is not a regular file",
        ));
    }
    if metadata.len() > MAX_ARCHIVE_BYTES {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            "Archive file exceeds the size limit",
        ));
    }
    Ok(fs::read(path)?)
}

fn inspection_of(bytes: &[u8], validated: ValidatedArchive) -> Inspection {
    let manifest = validated.manifest;
    Inspection {
        format: manifest.schema,
        version: manifest.version,
        root_entry: manifest.root_entry,
        tool: manifest.tool,
        created: manifest.created,
        entries: manifest.entries,
        assets: manifest.assets,
        blobs: manifest.blobs,
        bytes: bytes.len() as u64,
        sha256: portable::bytes_hash(bytes),
        expanded_bytes: validated.expanded_bytes,
    }
}

/// Inspect an archive file, fully validating paths, limits, links and digests.
pub fn inspect_archive(path: &Path) -> Result<Inspection> {
    let bytes = read_archive_file(path)?;
    inspect_archive_bytes(&bytes)
}

/// Inspect one `.cadpack` file without extracting it.
pub fn inspect_archive_file(path: &Path) -> Result<Inspection> {
    inspect_archive(path)
}

/// Inspect archive bytes, fully validating paths, limits, links and digests.
pub fn inspect_archive_bytes(bytes: &[u8]) -> Result<Inspection> {
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            "Archive exceeds the size limit",
        ));
    }
    let validated = validate_archive(bytes, None, false)?;
    Ok(inspection_of(bytes, validated))
}

fn unpack_validated(
    validated: ValidatedArchive,
    archive_sha256: String,
    destination: &Path,
    options: &UnpackOptions,
) -> Result<UnpackReport> {
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent_metadata = fs::metadata(parent).map_err(|error| {
        Error::domain(
            "INVALID_DESTINATION",
            format!("Destination folder is unavailable: {error}"),
        )
    })?;
    if !parent_metadata.is_dir() {
        return Err(Error::domain(
            "INVALID_DESTINATION",
            "Destination folder is not a directory",
        ));
    }
    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Error::domain("INVALID_DESTINATION", "Destination needs a name"))?;
    let existing = fs::symlink_metadata(destination).ok();
    if existing.is_some() && options.collision == Collision::Fail {
        return Err(Error::domain(
            "DESTINATION_EXISTS",
            "The destination already exists. Choose an empty folder or replace it.",
        ));
    }
    let staging = parent.join(format!(".{file_name}.cadpack-staging-{}", crate::id()));
    fs::create_dir(&staging).map_err(|error| {
        Error::domain(
            "IO_ERROR",
            format!("Could not create the restore staging folder: {error}"),
        )
    })?;
    let mut guard = RemoveOnDrop::new(staging.clone(), true);

    for (relative, data) in &validated.files {
        let data = data.as_slice();
        let mut target = staging.clone();
        let segments: Vec<&str> = relative.split('/').collect();
        for directory in &segments[..segments.len().saturating_sub(1)] {
            target.push(directory);
        }
        fs::create_dir_all(&target).map_err(|error| {
            Error::domain(
                "IO_ERROR",
                format!("Could not create restore folder for `{relative}`: {error}"),
            )
        })?;
        let file_path = target.join(segments.last().copied().unwrap_or(relative));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file_path)
            .map_err(|error| {
                Error::domain(
                    "IO_ERROR",
                    format!("Could not restore `{relative}`: {error}"),
                )
            })?;
        file.write_all(data).map_err(|error| {
            Error::domain(
                "IO_ERROR",
                format!("Could not write `{relative}`: {error}"),
            )
        })?;
    }

    let mut backup: Option<PathBuf> = None;
    if existing.is_some() {
        let backup_path = parent.join(format!(".{file_name}.cadpack-backup-{}", crate::id()));
        if let Err(error) = crate::platform::rename(destination, &backup_path) {
            return Err(Error::domain(
                "IO_ERROR",
                format!("Could not move the existing destination aside: {error}"),
            ));
        }
        backup = Some(backup_path);
    }
    let staged = guard.disarm();
    if let Err(error) = crate::platform::rename(&staged, destination) {
        let _ = fs::remove_dir_all(&staged);
        if let Some(backup_path) = &backup {
            let _ = crate::platform::rename(backup_path, destination);
        }
        return Err(Error::domain(
            "IO_ERROR",
            format!("Could not move the restored project into place: {error}"),
        ));
    }
    if let Some(backup_path) = backup {
        match fs::symlink_metadata(&backup_path) {
            Ok(metadata) if metadata.is_dir() => {
                let _ = fs::remove_dir_all(&backup_path);
            }
            Ok(_) => {
                let _ = fs::remove_file(&backup_path);
            }
            Err(_) => {}
        }
    }

    let restored_bytes: u64 = validated.files.values().map(|data| data.len() as u64).sum();
    Ok(UnpackReport {
        destination: destination.to_path_buf(),
        format: validated.manifest.schema,
        version: validated.manifest.version,
        root_entry: validated.manifest.root_entry,
        files: validated.files.keys().cloned().collect(),
        bytes: restored_bytes,
        archive_sha256,
    })
}

/// Validate and unpack an archive file into `destination`.
pub fn unpack_archive(
    path: &Path,
    destination: &Path,
    options: &UnpackOptions,
) -> Result<UnpackReport> {
    let bytes = read_archive_file(path)?;
    unpack_archive_bytes(&bytes, destination, options)
}

/// Validate and unpack one `.cadpack` file into `destination`.
pub fn unpack_archive_file(
    path: &Path,
    destination: &Path,
    options: UnpackOptions,
) -> Result<UnpackReport> {
    unpack_archive(path, destination, &options)
}

/// Validate and unpack archive bytes into `destination`.
pub fn unpack_archive_bytes(
    bytes: &[u8],
    destination: &Path,
    options: &UnpackOptions,
) -> Result<UnpackReport> {
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(Error::domain(
            "ARCHIVE_LIMIT",
            "Archive exceeds the size limit",
        ));
    }
    let validated = validate_archive(bytes, options.max_expanded_bytes, true)?;
    let archive_sha256 = portable::bytes_hash(bytes);
    unpack_validated(validated, archive_sha256, destination, options)
}
