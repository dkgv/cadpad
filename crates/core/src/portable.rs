//! Portable source projects. Root files are editable; revisions are immutable
//! snapshots. Credentials, UI preferences, workers and derived meshes stay out.
use crate::{Error, Inputs, Result, Revision, id, validate_path};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const SOURCE_FILE_LIMIT: usize = 4096;
pub const PROJECT_BROWSER_SOURCE: &str = "# Cadpad project browser. Select a part in Explorer.\n";
/// Empty model file written for File → New and Explorer → New Model.
pub const STARTER_SOURCE: &str = "# Describe a part to get started.\n";
pub const GENERATED_ENTRY_HEADER: &str = "# Generated Cadpad entry point.";
pub fn is_starter_source(source: &str) -> bool {
    source.trim() == STARTER_SOURCE.trim()
}
/// Folder projects keep generated entry points under `.cadpad/entries/` so
/// they do not clutter the user's source tree. Revisions still key them by
/// their plain file name, so builds, fingerprints and history are unchanged.
const ENTRIES_DIRECTORY: &str = "entries";
/// Logical asset key for a project STL/STEP opened outside `assets/`. A worker
/// run still materializes `imports/project/<sha256 of the path>.<ext>` under
/// its private `assets/` directory. The project folder does not keep that copy:
/// the original file is the source, and the blob store holds the bytes for the
/// current session.
pub(crate) fn is_generated_project_import(name: &str) -> bool {
    let Some(file) = name.strip_prefix("imports/project/") else {
        return false;
    };
    !file.is_empty() && !file.contains('/') && relative(name).is_ok()
}

const MODEL_FILE_COMMENT: &str = "# Project model file: ";

/// Project path named by a generated model-file entry, when that path is not
/// already a managed asset under `assets/`.
fn imported_project_model(source: &str) -> Option<String> {
    if !source.starts_with(GENERATED_ENTRY_HEADER) {
        return None;
    }
    let encoded = source.lines().nth(1)?.strip_prefix(MODEL_FILE_COMMENT)?;
    let entry: String = serde_json::from_str(encoded).ok()?;
    if entry.starts_with("assets/") || model_file_format(&entry).is_none() {
        return None;
    }
    Some(entry)
}

pub(crate) fn project_import_key(entry: &str) -> Option<String> {
    let extension = model_file_format(entry)?;
    let name = format!("imports/project/{}.{extension}", crate::hash(entry));
    is_generated_project_import(&name).then_some(name)
}

pub(crate) fn mesh_edit_key(entry: &str) -> Option<String> {
    if model_file_format(entry) != Some("stl") {
        return None;
    }
    match entry.strip_prefix("assets/") {
        Some(asset) => relative(asset).ok().map(|()| asset.to_owned()),
        None => project_import_key(entry),
    }
}

/// Entry path whose generated adapter imports `asset`, when `asset` is a
/// project-file copy key.
pub(crate) fn original_model_for_import(
    files: &BTreeMap<String, String>,
    asset: &str,
) -> Option<String> {
    files.values().find_map(|source| {
        let entry = imported_project_model(source)?;
        let key = project_import_key(&entry)?;
        (key == asset).then_some(entry)
    })
}

fn original_import_is_present(root: &Path, inputs: &Inputs, asset: &str) -> bool {
    original_model_for_import(&inputs.files, asset)
        .and_then(|entry| checked_path(root, &entry).ok())
        .is_some_and(|path| path.is_file())
}

/// Entry points Cadpad wrote itself: build adapters and the project browser.
pub fn is_generated_entry(source: &str) -> bool {
    source.starts_with(GENERATED_ENTRY_HEADER) || source == PROJECT_BROWSER_SOURCE
}
pub const SOURCE_LIMIT: usize = 1024 * 1024;
/// One managed mesh. Printed hardware STLs routinely sit above 64 MiB.
pub const ASSET_LIMIT: usize = 256 * 1024 * 1024;
/// Every managed mesh in one project, together.
pub(crate) const TOTAL_LIMIT: usize = 1024 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MeshEditRecord {
    pub source_digest: String,
    pub mesh_digest: String,
    /// The latest step's operations, kept for readers that predate `steps`.
    pub operations: Value,
    /// Append-only history, oldest first. Empty on records written before it
    /// existed; loading migrates those to one `legacy` step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<MeshEditStep>,
    /// Digest of the builder export this mesh is reconciled against. Absent
    /// means `source_digest`: the mesh was edited from the builder's first
    /// export. Every later builder change is merged against this digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder_base: Option<String>,
    /// The last builder change that was not merged on its own: the worker's
    /// report with `theirs_digest`, and the `sources` of that builder export.
    /// `status` is `conflict` (waiting for `resolve_builder_change`) or `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_builder_change: Option<Value>,
    /// Project path to content hash of the builder sources `builder_base` was
    /// exported from. A builder change is whatever differs from these. Empty
    /// until the first reconciliation; then the producer's `sources` apply.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub builder_sources: BTreeMap<String, String>,
}

/// One mesh edit: the digest it started from and the one it produced.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MeshEditStep {
    /// `mesh_edit`, `transform_mesh`, `replace_original` or `legacy`.
    pub kind: String,
    pub operations: Value,
    pub input_digest: String,
    pub output_digest: String,
    pub at_ms: u64,
    /// Project-relative delta file that rebuilds `input_digest` from
    /// `output_digest`. Written into the saved manifest only; never held in
    /// memory, so it cannot change a workspace fingerprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<String>,
}

const MESH_STEP_LIMIT: usize = 256;
const REPLACE_ORIGINAL: &str = "replace_original";
pub(crate) const BUILDER_MERGE: &str = "builder_merge";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

impl MeshEditRecord {
    /// A record for a mesh that has not been edited yet.
    pub(crate) fn untouched(digest: &str) -> Self {
        Self {
            source_digest: digest.to_owned(),
            mesh_digest: digest.to_owned(),
            operations: Value::Array(Vec::new()),
            steps: Vec::new(),
            builder_base: None,
            pending_builder_change: None,
            builder_sources: BTreeMap::new(),
        }
    }

    /// The `builder_merge` operation of a step that made a re-export of the
    /// builder the record's source file (`new_source_digest`).
    fn rebased_source(step: &MeshEditStep) -> Option<&str> {
        if step.kind != BUILDER_MERGE {
            return None;
        }
        step.operations.as_array()?.first()?["new_source_digest"].as_str()
    }

    /// The digest builder changes are merged against.
    pub(crate) fn builder_base_digest(&self) -> &str {
        self.builder_base.as_deref().unwrap_or(&self.source_digest)
    }

    /// Digest of the builder export held by the pending change, if any.
    pub(crate) fn pending_theirs_digest(&self) -> Option<&str> {
        self.pending_builder_change
            .as_ref()?
            .get("theirs_digest")?
            .as_str()
    }

    fn legacy_step(&self) -> MeshEditStep {
        MeshEditStep {
            kind: "legacy".into(),
            operations: self.operations.clone(),
            input_digest: self.source_digest.clone(),
            output_digest: self.mesh_digest.clone(),
            at_ms: 0,
            delta: None,
        }
    }

    /// Give a record without history its one `legacy` step. An untouched
    /// record has nothing to migrate.
    fn ensure_steps(&mut self) {
        let untouched = self.source_digest == self.mesh_digest
            && self.operations.as_array().is_some_and(Vec::is_empty);
        if self.steps.is_empty() && !untouched {
            self.steps.push(self.legacy_step());
        }
    }

    /// Append one edit that turned `input_digest` into `output_digest`, and
    /// make `operations` and `mesh_digest` follow it.
    pub(crate) fn push_step(
        &mut self,
        kind: &str,
        operations: Value,
        input_digest: &str,
        output_digest: &str,
    ) {
        self.ensure_steps();
        self.steps.push(MeshEditStep {
            kind: kind.into(),
            operations: operations.clone(),
            input_digest: input_digest.to_owned(),
            output_digest: output_digest.to_owned(),
            at_ms: now_ms(),
            delta: None,
        });
        self.operations = operations;
        self.mesh_digest = output_digest.to_owned();
        self.squash_oldest_steps();
    }

    /// The edited mesh was written over the source file: the mesh becomes the
    /// new source. The bytes do not change, so the step's input is its output.
    pub(crate) fn push_replace_original(&mut self, operations: Value) {
        let digest = self.mesh_digest.clone();
        self.push_step(REPLACE_ORIGINAL, operations, &digest, &digest);
        self.source_digest = digest;
    }

    /// Keep the log bounded: merge the oldest adjacent pair of ordinary steps
    /// into one `legacy` step. Replace-original steps are never merged away.
    fn squash_oldest_steps(&mut self) {
        while self.steps.len() > MESH_STEP_LIMIT {
            let Some(index) = (0..self.steps.len() - 1).find(|&i| {
                self.steps[i].kind != REPLACE_ORIGINAL
                    && self.steps[i + 1].kind != REPLACE_ORIGINAL
                    && Self::rebased_source(&self.steps[i]).is_none()
                    && Self::rebased_source(&self.steps[i + 1]).is_none()
            }) else {
                break;
            };
            let second = self.steps.remove(index + 1);
            let first = &mut self.steps[index];
            first.kind = "legacy".into();
            first.operations = Value::Array(Vec::new());
            first.output_digest = second.output_digest;
            first.at_ms = second.at_ms;
            first.delta = None;
        }
    }

    /// Previous source digest recorded by a replace-original step.
    fn previous_source(step: &MeshEditStep) -> Option<&str> {
        step.operations
            .as_array()?
            .iter()
            .find(|operation| operation["kind"] == REPLACE_ORIGINAL)?["previous_source_digest"]
            .as_str()
    }

    /// Digests that `restore_mesh_source` may be asked for after an undo past a
    /// replace-original: the record's own source and each replaced source.
    pub(crate) fn retained_source_digests(&self) -> Vec<&str> {
        let mut digests = vec![self.source_digest.as_str()];
        // The builder export a merge is based on, and the one waiting for a choice.
        digests.extend(self.builder_base.as_deref());
        digests.extend(self.pending_theirs_digest());
        digests.extend(
            self.steps
                .iter()
                .filter(|step| step.kind == REPLACE_ORIGINAL)
                .filter_map(Self::previous_source),
        );
        // A re-export became the source: the file it replaced stays for undo.
        digests.extend(self.steps.iter().filter_map(|step| {
            Self::rebased_source(step)?;
            step.operations.as_array()?.first()?["previous_source_digest"].as_str()
        }));
        digests
    }

    /// Whether `steps` chain: each input is the previous output, the last
    /// output is `mesh_digest`, and the first input is `source_digest`. After a
    /// replace-original the source is that step's output instead, because the
    /// steps before it began from the replaced source. An empty log is valid.
    pub(crate) fn steps_chain(&self) -> bool {
        let Some(last) = self.steps.last() else {
            return true;
        };
        let valid = |step: &MeshEditStep| {
            valid_hash(&step.input_digest)
                && valid_hash(&step.output_digest)
                && !step.kind.is_empty()
                && step.kind.len() <= 64
                && step.operations.is_array()
                && (step.kind != REPLACE_ORIGINAL || step.input_digest == step.output_digest)
                && step
                    .delta
                    .as_ref()
                    .is_none_or(|path| *path == crate::mesh_delta::delta_path(&step.output_digest))
        };
        if !self.steps.iter().all(valid)
            || self
                .steps
                .windows(2)
                .any(|pair| pair[0].output_digest != pair[1].input_digest)
            || last.output_digest != self.mesh_digest
        {
            return false;
        }
        let anchor = self
            .steps
            .iter()
            .rposition(|step| step.kind == REPLACE_ORIGINAL || Self::rebased_source(step).is_some());
        match anchor {
            Some(index) => match Self::rebased_source(&self.steps[index]) {
                Some(source) => source == self.source_digest,
                None => self.steps[index].output_digest == self.source_digest,
            },
            None => self.steps[0].input_digest == self.source_digest,
        }
    }
}

/// Migrate records read from a manifest: strip manifest-only delta paths, and
/// give any record with no log, or a log that does not chain, one `legacy` step.
fn migrate_mesh_edits(
    edits: &BTreeMap<String, MeshEditRecord>,
) -> BTreeMap<String, MeshEditRecord> {
    edits
        .iter()
        .map(|(asset, record)| {
            let mut record = record.clone();
            for step in &mut record.steps {
                step.delta = None;
            }
            if record.steps.is_empty() || !record.steps_chain() {
                record.steps = vec![record.legacy_step()];
            }
            (asset.clone(), record)
        })
        .collect()
}

pub(crate) fn edited_mesh_path(digest: &str) -> String {
    format!(".cadpad/mesh-edits/{digest}.stl")
}

pub(crate) fn read_edited_project_mesh(root: &Path, entry: &str) -> Result<Option<Vec<u8>>> {
    let Some(key) = mesh_edit_key(entry) else {
        return Ok(None);
    };
    if metadata_directory(root)? == root {
        return Ok(None);
    }
    let manifest = read_manifest(root)?;
    let Some(record) = manifest.mesh_edits.get(&key) else {
        return Ok(None);
    };
    if !valid_hash(&record.mesh_digest) || !manifest.assets.contains(&key) {
        return Err(Error::domain("INVALID_REQUEST", "Invalid edited STL record"));
    }
    let bytes = read_bounded(&checked_path(root, &edited_mesh_path(&record.mesh_digest))?, ASSET_LIMIT)?;
    if bytes_hash(&bytes) != record.mesh_digest {
        return Err(Error::domain("INVALID_GEOMETRY", "Saved edited STL is missing or changed"));
    }
    Ok(Some(bytes))
}

/// Keep the pre-replace source STL under `.cadpad/mesh-edits/` for undo/recovery.
pub(crate) fn retain_mesh_source(root: &Path, source_digest: &str, bytes: &[u8]) -> Result<()> {
    if !valid_hash(source_digest) || bytes_hash(bytes) != source_digest {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "Retained STL digest mismatch",
        ));
    }
    if metadata_directory(root)? == root {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Save this model to a project folder first",
        ));
    }
    let path = edited_mesh_path(source_digest);
    if checked_path(root, &path)?.is_file() {
        let existing = read_bounded(&checked_path(root, &path)?, ASSET_LIMIT)?;
        if bytes_hash(&existing) == source_digest {
            return Ok(());
        }
    }
    atomic_write(root, &path, bytes)
}

/// When undoing past Replace Original, put the retained prior source back on disk.
pub(crate) fn restore_mesh_source(root: &Path, entry: &str, source_digest: &str) -> Result<()> {
    if !valid_hash(source_digest) {
        return Err(Error::domain("INVALID_REQUEST", "Invalid retained STL digest"));
    }
    if metadata_directory(root)? == root {
        return Ok(());
    }
    let current = read_bounded(&checked_path(root, entry)?, ASSET_LIMIT)?;
    if bytes_hash(&current) == source_digest {
        return Ok(());
    }
    let retained = read_bounded(
        &checked_path(root, &edited_mesh_path(source_digest))?,
        ASSET_LIMIT,
    )?;
    if bytes_hash(&retained) != source_digest {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "Retained prior STL is missing or changed",
        ));
    }
    atomic_write(root, entry, &retained)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub units: String,
    pub entry_point: String,
    pub dependencies: BTreeMap<String, String>,
    pub source_files: Vec<String>,
    pub assets: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) mesh_edits: BTreeMap<String, MeshEditRecord>,
    pub saved_revision: String,
    #[serde(default)]
    pub retained_sources: BTreeMap<String, String>,
    #[serde(default)]
    pub retained_assets: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recordings: Option<String>,
    /// Digest of the project requirement catalog, `requirements.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirements: Option<String>,
    /// Projects saved before the catalog moved to `requirements.json` kept it
    /// as `motion-tests/{digest}.json` under this key. Read, never written.
    #[serde(default, rename = "motion_tests", skip_serializing)]
    pub legacy_motion_tests: Option<String>,
}
impl Manifest {
    /// Digest of the requirement catalog this manifest points to, either form.
    pub fn requirements_digest(&self) -> Option<String> {
        self.requirements
            .clone()
            .or_else(|| self.legacy_motion_tests.clone())
    }
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Binding {
    pub directory: PathBuf,
    pub fingerprint: String,
    pub saved_revision: String,
    #[serde(default)]
    pub recordings: Option<String>,
    #[serde(default)]
    pub recording_fingerprint: Option<String>,
    /// Digest of the requirement catalog last written to `directory`. Model
    /// views check the project workspace's record, never a copy of their own.
    #[serde(default, alias = "motion_tests")]
    pub requirements: Option<String>,
    #[serde(default, alias = "motion_test_fingerprint")]
    pub requirements_fingerprint: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Loaded {
    pub inputs: Inputs,
    pub blobs: BTreeMap<String, Vec<u8>>,
    pub fingerprint: String,
    pub manifest: Manifest,
}
#[derive(Serialize, Deserialize)]
struct Snapshot {
    schema_version: u32,
    id: String,
    parent: Option<String>,
    actor: String,
    input_fingerprint: String,
    #[serde(default)]
    restored_from: Option<String>,
}
pub fn bytes_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
/// STL paths may live under `assets/`, which ordinary source paths reject.
pub fn mesh_path(path: &str) -> Result<()> {
    let portable = !path.is_empty()
        && path.len() <= 240
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.to_ascii_lowercase().ends_with(".stl")
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && !segment.starts_with('.')
                && !segment.eq_ignore_ascii_case("revisions")
                && !segment.eq_ignore_ascii_case("node_modules")
                && !segment.eq_ignore_ascii_case("__pycache__")
                && !segment.eq_ignore_ascii_case("venv")
        });
    if portable {
        Ok(())
    } else {
        Err(Error::domain(
            "INVALID_REQUEST",
            "Choose an STL file inside this project",
        ))
    }
}
pub fn relative(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 240
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || path.split('/').any(|s| {
            s.is_empty()
                || s.starts_with('.')
                || s.ends_with(['.', ' '])
                || s.eq_ignore_ascii_case("revisions")
                || s.eq_ignore_ascii_case("assets")
                || [
                    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6",
                    "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7",
                    "LPT8", "LPT9",
                ]
                .contains(&s.split('.').next().unwrap_or("").to_uppercase().as_str())
        })
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project paths must be portable relative paths without hidden, reserved or parent components",
        ));
    }
    Ok(())
}
pub fn fingerprint(inputs: &Inputs) -> Result<String> {
    Ok(bytes_hash(&serde_json::to_vec(inputs)?))
}
pub(crate) fn checked_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for component in Path::new(relative).components() {
        if !matches!(component, std::path::Component::Normal(_)) {
            return Err(Error::domain("INVALID_REQUEST", "Invalid project path"));
        }
        path.push(component);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Project symlinks are not followed",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(path)
}
fn open_regular_project_file(path: &Path) -> Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Expected a regular project file",
        ));
    }
    Ok(file)
}
/// SHA-256 of a regular project file, streamed: same value as
/// `bytes_hash` of its bytes, at any size, in constant memory. For
/// fingerprints only; a file is still size-checked when its content is read.
pub fn file_hash(path: &Path) -> Result<String> {
    let mut file = open_regular_project_file(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}
/// [`file_hash`], remembered per path while the file's metadata identity is
/// unchanged. Placement lookups fingerprint every model file in the project on
/// each read; without this a large project re-hashes gigabytes every time.
pub fn file_hash_cached(path: &Path) -> Result<String> {
    use std::sync::{LazyLock, Mutex};
    static HASHES: LazyLock<Mutex<std::collections::HashMap<PathBuf, (String, String)>>> =
        LazyLock::new(Default::default);
    let mut file = open_regular_project_file(path)?;
    let identity = crate::artifacts::content_id(&file.metadata()?);
    if let Some((known, hash)) = HASHES.lock().unwrap().get(path)
        && *known == identity
    {
        return Ok(hash.clone());
    }
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    let hash = format!("{:x}", hasher.finalize());
    // Written to while being read: do not remember a hash of mixed contents.
    if crate::artifacts::content_id(&file.metadata()?) == identity {
        let mut hashes = HASHES.lock().unwrap();
        if hashes.len() >= 65_536 {
            hashes.clear();
        }
        hashes.insert(path.to_path_buf(), (identity, hash.clone()));
    }
    Ok(hash)
}
pub fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_regular_project_file(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    check_file_size(path, bytes.len(), limit)?;
    Ok(bytes)
}
fn check_file_size(path: &Path, bytes: usize, limit: usize) -> Result<()> {
    if bytes > limit {
        return Err(Error::domain(
            "INVALID_REQUEST",
            format!("{} exceeds the {} byte limit", path.display(), limit),
        ));
    }
    Ok(())
}
fn hash_bounded(path: &Path, limit: usize) -> Result<(String, usize)> {
    let mut reader = open_regular_project_file(path)?.take(limit as u64 + 1);
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    let mut size = 0;
    loop {
        let len = reader.read(&mut buffer)?;
        if len == 0 {
            break;
        }
        size += len;
        hasher.update(&buffer[..len]);
    }
    check_file_size(path, size, limit)?;
    Ok((format!("{:x}", hasher.finalize()), size))
}
fn json_file<T: for<'de> Deserialize<'de>>(root: &Path, path: &str) -> Result<T> {
    Ok(serde_json::from_slice(&read_bounded(
        &checked_path(root, path)?,
        SOURCE_LIMIT,
    )?)?)
}
fn file_gone(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
}

/// A project file removed outside Cadpad, including between a directory listing and the read.
pub(crate) fn is_missing(error: &Error) -> bool {
    match error {
        Error::Io(error) => file_gone(error),
        _ => false,
    }
}

/// `Ok(None)` when the file was deleted after it was discovered.
pub(crate) fn read_if_present(path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    match read_bounded(path, limit) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn hash_if_present(path: &Path, limit: usize) -> Result<Option<(String, usize)>> {
    match hash_bounded(path, limit) {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn scan_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<String>,
    sources_only: bool,
    excluded: Option<&Path>,
) -> Result<()> {
    scan_files_at(root, directory, files, sources_only, excluded, false)
}

fn scan_files_at(
    root: &Path,
    directory: &Path,
    files: &mut Vec<String>,
    sources_only: bool,
    excluded: Option<&Path>,
    nested: bool,
) -> Result<()> {
    if directory.strip_prefix(root).unwrap().components().count() > 16 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project directories exceed 16 nested levels",
        ));
    }
    // Finder deletes a file or folder out from under the listing. A nested
    // directory that is already gone contributes no files; the project root
    // disappearing is still a failure so an empty read cannot look like every
    // file was deleted.
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if nested && file_gone(&error) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.')
            || matches!(
                name.as_ref(),
                "assets" | "revisions" | "node_modules" | "__pycache__" | "venv"
            )
        {
            continue;
        }
        if excluded.is_some_and(|path| entry.path() == path) {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        // Unrelated links must not prevent loading regular project files.
        // Explicit reads and writes still reject links through checked_path.
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            scan_files_at(root, &entry.path(), files, sources_only, excluded, true)?;
        } else if kind.is_file() && (!sources_only || name.ends_with(".py")) {
            let relative = entry
                .path()
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if sources_only {
                validate_path(&relative)?;
            } else {
                self::relative(&relative)?;
            }
            files.push(relative);
            let limit = if sources_only { SOURCE_FILE_LIMIT } else { 256 };
            if files.len() > limit {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    if sources_only {
                        "Project exceeds 4096 Python source files"
                    } else {
                        "Project exceeds 256 managed assets"
                    },
                ));
            }
        }
    }
    Ok(())
}
/// STL files already in the project folder, including `assets/`. Symlinks are skipped.
pub fn list_mesh_files(directory: &Path) -> Result<Vec<String>> {
    let root = directory.canonicalize()?;
    let mut files = Vec::new();
    walk_model_files(
        &root,
        &root,
        &mut files,
        |path| mesh_path(path).is_ok(),
        256,
        None,
    )?;
    files.sort();
    Ok(files)
}
pub(crate) fn model_file_format(path: &str) -> Option<&'static str> {
    relative(path.strip_prefix("assets/").unwrap_or(path)).ok()?;
    match Path::new(path)
        .extension()?
        .to_str()?
        .to_ascii_lowercase()
        .as_str()
    {
        "step" | "stp" => Some("step"),
        "stl" => Some("stl"),
        _ => None,
    }
}
pub(crate) fn list_model_files(directory: &Path) -> Result<Vec<String>> {
    scan_model_files(directory, None)
}

pub(crate) fn list_project_model_tree(directory: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let mut directories = Vec::new();
    let models = scan_model_files(directory, Some(&mut directories))?;
    // `assets` was entered only to reach generated import copies.
    if !models.iter().any(|path| path.starts_with("assets/"))
        && !directories.iter().any(|path| path.starts_with("assets/"))
    {
        directories.retain(|path| path != "assets");
    }
    directories.sort();
    Ok((models, directories))
}

fn scan_model_files(
    directory: &Path,
    directories: Option<&mut Vec<String>>,
) -> Result<Vec<String>> {
    let root = directory.canonicalize()?;
    let mut files = Vec::new();
    walk_model_files(
        &root,
        &root,
        &mut files,
        |path| model_file_format(path).is_some(),
        usize::MAX,
        directories,
    )?;
    files.sort();
    Ok(files)
}
fn walk_model_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<String>,
    accepts: fn(&str) -> bool,
    limit: usize,
    mut directories: Option<&mut Vec<String>>,
) -> Result<()> {
    let relative_directory = directory.strip_prefix(root).unwrap();
    if files.len() >= limit || relative_directory.components().count() > 16 {
        return Ok(());
    }
    // Older saves left generated copies in assets/imports/project/. The original
    // file is already in the tree; a save deletes the copy while that file exists.
    let relative_path = relative_directory.to_string_lossy().replace('\\', "/");
    if relative_path == "assets/imports" || relative_path.starts_with("assets/imports/") {
        return Ok(());
    }
    if let Some(paths) = directories.as_deref_mut()
        && let Some(path) = relative_directory.to_str()
    {
        let path = path.replace(std::path::MAIN_SEPARATOR, "/");
        if path == "assets" || relative(path.strip_prefix("assets/").unwrap_or(&path)).is_ok() {
            paths.push(path);
        }
    }
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for entry in entries {
        if files.len() >= limit {
            break;
        }
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.')
            || matches!(
                name.as_ref(),
                "revisions" | "node_modules" | "__pycache__" | "venv"
            )
        {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            walk_model_files(
                root,
                &entry.path(),
                files,
                accepts,
                limit,
                directories.as_deref_mut(),
            )?;
        } else if kind.is_file() {
            let relative = entry
                .path()
                .strip_prefix(root)
                .unwrap_or(entry.path().as_path())
                .to_string_lossy()
                .replace('\\', "/");
            if accepts(&relative) {
                files.push(relative);
            }
        }
    }
    Ok(())
}
#[derive(Clone, Debug, PartialEq)]
pub struct StlSummary {
    pub format: &'static str,
    pub triangles: u64,
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub size: [f64; 3],
}
fn stl_summary(format: &'static str, triangles: u64, min: [f64; 3], max: [f64; 3]) -> StlSummary {
    StlSummary {
        format,
        triangles,
        min,
        max,
        size: [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
    }
}
/// Bounds and triangle count only. The mesh is not stored or imported.
pub fn summarize_stl(bytes: &[u8]) -> Result<StlSummary> {
    visit_stl(bytes, |_| Ok(()))
}

pub(crate) fn visit_stl(
    bytes: &[u8],
    mut vertex: impl FnMut([f64; 3]) -> Result<()>,
) -> Result<StlSummary> {
    if bytes.len() >= 84 {
        let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as u64;
        let binary_len = 84u64.saturating_add(count.saturating_mul(50));
        if count > 0 && binary_len == bytes.len() as u64 {
            return summarize_binary_stl(bytes, count, vertex);
        }
    }
    let text = String::from_utf8_lossy(bytes);
    if text.to_ascii_lowercase().contains("facet") {
        return summarize_ascii_stl(&text, &mut vertex);
    }
    Err(Error::domain(
        "INVALID_GEOMETRY",
        "STL is neither a valid binary nor ASCII mesh",
    ))
}
fn summarize_binary_stl(
    bytes: &[u8],
    count: u64,
    mut emit: impl FnMut([f64; 3]) -> Result<()>,
) -> Result<StlSummary> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for index in 0..count {
        let start = 84 + index as usize * 50;
        let record = &bytes[start..start + 50];
        for vertex in 0..3 {
            let offset = 12 + vertex * 12;
            let point = [
                f32::from_le_bytes(record[offset..offset + 4].try_into().unwrap()) as f64,
                f32::from_le_bytes(record[offset + 4..offset + 8].try_into().unwrap()) as f64,
                f32::from_le_bytes(record[offset + 8..offset + 12].try_into().unwrap()) as f64,
            ];
            if point.iter().any(|value| !value.is_finite()) {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "STL coordinates are not finite",
                ));
            }
            emit(point)?;
            for axis in 0..3 {
                min[axis] = min[axis].min(point[axis]);
                max[axis] = max[axis].max(point[axis]);
            }
        }
    }
    Ok(stl_summary("binary", count, min, max))
}
fn summarize_ascii_stl(
    text: &str,
    mut emit: impl FnMut([f64; 3]) -> Result<()>,
) -> Result<StlSummary> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut vertices = 0u64;
    for line in text.lines() {
        let line = line.trim();
        if !line.to_ascii_lowercase().starts_with("vertex") {
            continue;
        }
        let mut values = line.split_whitespace().skip(1);
        let point = [
            values.next().and_then(|value| value.parse::<f64>().ok()),
            values.next().and_then(|value| value.parse::<f64>().ok()),
            values.next().and_then(|value| value.parse::<f64>().ok()),
        ];
        let Some(point) = point[0]
            .zip(point[1])
            .zip(point[2])
            .map(|((x, y), z)| [x, y, z])
        else {
            return Err(Error::domain(
                "INVALID_GEOMETRY",
                "ASCII STL vertex is malformed",
            ));
        };
        if point.iter().any(|value| !value.is_finite()) {
            return Err(Error::domain(
                "INVALID_GEOMETRY",
                "STL coordinates are not finite",
            ));
        }
        emit(point)?;
        vertices += 1;
        for axis in 0..3 {
            min[axis] = min[axis].min(point[axis]);
            max[axis] = max[axis].max(point[axis]);
        }
    }
    if vertices == 0 || vertices % 3 != 0 {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "ASCII STL has no usable triangles",
        ));
    }
    Ok(stl_summary("ascii", vertices / 3, min, max))
}
/// Manifest directory. Folder projects keep it in `.cadpad` once `project.json`
/// is there. A `.cadpad` that only holds requirements, placements, or mesh
/// notes is not the manifest: those files must not hide a `project.json` that
/// still sits beside the source.
pub fn metadata_directory(directory: &Path) -> Result<PathBuf> {
    let config = checked_path(directory, ".cadpad")?;
    if config.join("project.json").is_file() {
        Ok(config)
    } else {
        Ok(directory.to_path_buf())
    }
}
pub fn python_entry_points(directory: &Path) -> Result<Vec<String>> {
    let root = directory.canonicalize()?;
    let mut paths = Vec::new();
    scan_files(&root, &root, &mut paths, true, None)?;
    paths.sort();
    Ok(paths)
}
/// A generated entry name that collides with no project source file:
/// `cadpad_entry.py`, `cadpad_entry_1.py`, … or `cadpad_view_0.py`, ….
pub(crate) fn unused_entry_name(root: &Path, prefix: &str) -> Result<String> {
    let taken = python_entry_points(root)?;
    let entries = checked_path(root, ".cadpad")?.join(ENTRIES_DIRECTORY);
    let bare = prefix == "cadpad_entry";
    (0..SOURCE_FILE_LIMIT)
        .map(|index| {
            if bare && index == 0 {
                format!("{prefix}.py")
            } else {
                format!("{prefix}_{index}.py")
            }
        })
        .find(|name| !taken.contains(name) && !entries.join(name).exists())
        .ok_or_else(|| Error::domain("INVALID_REQUEST", "Project has too many source files"))
}

/// Add only Cadpad configuration; existing source and unrelated files stay in place.
pub fn initialize_project_browser(directory: &Path) -> Result<()> {
    let root = directory.canonicalize()?;
    let name = unused_entry_name(&root, "cadpad_view")?;
    initialize_folder_with(&root, &name, Some(PROJECT_BROWSER_SOURCE))
}

pub fn initialize_folder(directory: &Path, entry: &str) -> Result<()> {
    initialize_folder_with(&directory.canonicalize()?, entry, None)
}

/// Creates `.cadpad`. A `generated` entry source is stored under
/// `.cadpad/entries/` instead of the project root.
pub(crate) fn initialize_folder_with(
    root: &Path,
    entry: &str,
    generated: Option<&str>,
) -> Result<()> {
    let root = root.canonicalize()?;
    validate_path(entry)?;
    let mut paths = python_entry_points(&root)?;
    match generated {
        Some(source) if is_generated_entry(source) && !paths.contains(&entry.to_string()) => {
            paths.push(entry.into());
            paths.sort();
        }
        Some(_) => {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Generated entry points need an unused name and generated content",
            ));
        }
        None if !paths.contains(&entry.to_string()) => {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Choose a Python entry file inside the project folder",
            ));
        }
        None => {}
    }
    let config = checked_path(&root, ".cadpad")?;
    if config.exists() {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "This folder already contains .cadpad configuration",
        ));
    }
    let staging = root.join(format!(".cadpad-{}.tmp", id()));
    let result = (|| -> Result<()> {
        fs::create_dir(&staging)?;
        if let Some(source) = generated {
            atomic_write(
                &staging,
                &format!("{ENTRIES_DIRECTORY}/{entry}"),
                source.as_bytes(),
            )?;
        }
        let defaults = Inputs::default();
        for (name, value) in [
            ("parameters.json", &defaults.parameters),
            ("annotations.json", &defaults.annotations),
            ("mechanism.json", &defaults.mechanism),
        ] {
            atomic_write(&staging, name, &serde_json::to_vec_pretty(value)?)?;
        }
        let manifest = Manifest {
            schema_version: 3,
            units: "mm".into(),
            entry_point: entry.into(),
            dependencies: BTreeMap::new(),
            source_files: paths,
            assets: vec![],
            mesh_edits: BTreeMap::new(),
            saved_revision: String::new(),
            retained_sources: BTreeMap::new(),
            retained_assets: BTreeMap::new(),
            recordings: None,
            requirements: None,
            legacy_motion_tests: None,
        };
        atomic_write(
            &staging,
            "project.json",
            &serde_json::to_vec_pretty(&manifest)?,
        )?;
        fs::rename(&staging, &config)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}
pub fn read_manifest(directory: &Path) -> Result<Manifest> {
    let root = directory.canonicalize()?;
    let metadata = metadata_directory(&root)?;
    let manifest: Manifest = json_file(&metadata, "project.json")?;
    if !matches!(manifest.schema_version, 1 | 2 | 3) || manifest.units != "mm" {
        return Err(Error::domain(
            "UNSUPPORTED_OPERATION",
            "Project requires schema 1, 2 or 3 and millimetre CAD units",
        ));
    }
    // The requirement catalog is not checked here: Save writes
    // requirements.json before project.json, so a build reading the folder
    // in between would see a stale digest. Opening a project checks it.
    Ok(manifest)
}
pub fn read_project(directory: &Path) -> Result<Loaded> {
    read_project_with_assets(directory, true)
}

/// Compare disk inputs without retaining all managed asset bodies at once.
pub(crate) fn read_project_metadata(directory: &Path) -> Result<Loaded> {
    read_project_with_assets(directory, false)
}

fn read_project_with_assets(directory: &Path, retain_blobs: bool) -> Result<Loaded> {
    let root = directory.canonicalize()?;
    let metadata = metadata_directory(&root)?;
    let manifest: Manifest = json_file(&metadata, "project.json")?;
    if !matches!(manifest.schema_version, 1 | 2 | 3) || manifest.units != "mm" {
        return Err(Error::domain(
            "UNSUPPORTED_OPERATION",
            "Project requires schema 1, 2 or 3 and millimetre CAD units",
        ));
    }
    validate_path(&manifest.entry_point)?;
    if !manifest.saved_revision.is_empty()
        && uuid::Uuid::parse_str(&manifest.saved_revision).is_err()
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Invalid saved revision ID",
        ));
    }
    if manifest.source_files.len() > SOURCE_FILE_LIMIT || manifest.assets.len() > 256 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project manifest has too many files",
        ));
    }
    let mut paths = Vec::new();
    scan_files(&root, &root, &mut paths, true, None)?;
    for path in &manifest.source_files {
        validate_path(path)?;
    }
    // Newly created Python modules are candidates too. Deleted files are reported
    // by fingerprint comparison rather than being silently restored from a cache.
    let mut inputs = Inputs {
        entry_point: manifest.entry_point.clone(),
        dependencies: manifest.dependencies.clone(),
        parameters: json_file(&metadata, "parameters.json")?,
        annotations: json_file(&metadata, "annotations.json")?,
        mechanism: json_file(&metadata, "mechanism.json")?,
        mesh_edits: migrate_mesh_edits(&manifest.mesh_edits),
        ..Inputs::default()
    };
    inputs.files.clear();
    let mut total = 0;
    for path in paths {
        let Some(bytes) = read_if_present(&checked_path(&root, &path)?, SOURCE_LIMIT)? else {
            continue;
        };
        if !manifest.source_files.contains(&path)
            && manifest.retained_sources.get(&path) == Some(&bytes_hash(&bytes))
        {
            continue;
        }
        total += bytes.len();
        let source = String::from_utf8(bytes)
            .map_err(|_| Error::domain("INVALID_REQUEST", "Python source must be UTF-8"))?;
        inputs.files.insert(path, source);
    }
    // Root copies of generated entries predate `.cadpad/entries/`; the
    // relocated copy wins and the next save removes the root one.
    if metadata != root {
        for (path, source) in read_generated_entries(&metadata)? {
            total += source.len();
            inputs.files.insert(path, source);
        }
    }
    let mut blobs = BTreeMap::new();
    let mut asset_paths = Vec::new();
    let assets_root = checked_path(&root, "assets")?;
    if assets_root.exists() {
        scan_files(&assets_root, &assets_root, &mut asset_paths, false, None)?;
    }
    for asset in &manifest.assets {
        relative(asset)?;
    }
    for (path, hash) in manifest
        .retained_sources
        .iter()
        .chain(manifest.retained_assets.iter())
    {
        relative(path)?;
        if !valid_hash(hash) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Invalid retained file digest",
            ));
        }
    }
    let mut staged = Vec::new();
    for (asset, record) in &manifest.mesh_edits {
        if model_file_format(asset) != Some("stl")
            || !manifest.assets.contains(asset)
            || !valid_hash(&record.source_digest)
            || !valid_hash(&record.mesh_digest)
        {
            return Err(Error::domain("INVALID_REQUEST", "Invalid edited STL record"));
        }
        if metadata != root {
            staged.push((asset.clone(), checked_path(&root, &edited_mesh_path(&record.mesh_digest))?));
        }
    }
    // A leftover hash copy is read only when the project file it duplicates is
    // gone. While that file is present, its bytes are adopted below.
    if metadata != root {
        let imports = checked_path(&metadata, "imports")?;
        if imports.is_dir() {
            let mut nested = Vec::new();
            scan_files(&imports, &imports, &mut nested, false, None)?;
            for relative_path in nested {
                let asset = format!("imports/{relative_path}");
                if is_generated_project_import(&asset)
                    && manifest.assets.iter().any(|name| name == &asset)
                    && !manifest.mesh_edits.contains_key(&asset)
                    && !original_import_is_present(&root, &inputs, &asset)
                {
                    staged.push((
                        asset,
                        checked_path(&metadata, &format!("imports/{relative_path}"))?,
                    ));
                }
            }
        }
    }
    for asset in &asset_paths {
        if metadata != root && manifest.mesh_edits.contains_key(asset) {
            continue;
        }
        if metadata != root && is_generated_project_import(asset) {
            if original_import_is_present(&root, &inputs, asset)
                || !manifest.assets.iter().any(|name| name == asset)
            {
                continue;
            }
            if checked_path(&metadata, asset)?.is_file() {
                continue;
            }
        }
        staged.push((
            asset.clone(),
            checked_path(&root, &format!("assets/{asset}"))?,
        ));
    }
    for (asset, path) in staged {
        relative(&asset)?;
        if inputs.assets.contains_key(&asset) {
            return Err(Error::domain("INVALID_REQUEST", "Duplicate managed asset"));
        }
        let (hash, size, bytes) = if retain_blobs {
            let Some(bytes) = read_if_present(&path, ASSET_LIMIT)? else {
                continue;
            };
            (bytes_hash(&bytes), bytes.len(), Some(bytes))
        } else {
            let Some((hash, size)) = hash_if_present(&path, ASSET_LIMIT)? else {
                continue;
            };
            (hash, size, None)
        };
        if !manifest.assets.contains(&asset) && manifest.retained_assets.get(&asset) == Some(&hash)
        {
            continue;
        }
        total += size;
        if total > TOTAL_LIMIT {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project exceeds 1 GiB input limit",
            ));
        }
        if let Some(bytes) = bytes {
            blobs.insert(hash.clone(), bytes);
        }
        inputs.assets.insert(asset, hash);
    }
    if metadata != root {
        adopt_original_model_files(&root, &mut inputs, &mut blobs, &mut total, retain_blobs)?;
    }
    for (asset, record) in &inputs.mesh_edits {
        if inputs.assets.get(asset) != Some(&record.mesh_digest) {
            return Err(Error::domain("INVALID_GEOMETRY", "Saved edited STL is missing or changed"));
        }
    }
    // A file deleted in Finder is an external change. A symlink standing in for
    // the entry is still rejected so its target is never read.
    let require_entry = entry_must_be_present(&root, &inputs.entry_point)?;
    validate_project_inputs(&inputs, require_entry)?;
    Ok(Loaded {
        fingerprint: fingerprint(&inputs)?,
        inputs,
        blobs,
        manifest,
    })
}
fn read_generated_entries(metadata: &Path) -> Result<BTreeMap<String, String>> {
    let directory = checked_path(metadata, ENTRIES_DIRECTORY)?;
    let mut entries = BTreeMap::new();
    if !directory.is_dir() {
        return Ok(entries);
    }
    let listed = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if file_gone(&error) => return Ok(entries),
        Err(error) => return Err(error.into()),
    };
    for entry in listed {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        if !kind.is_file() || !name.ends_with(".py") || name.starts_with('.') {
            continue;
        }
        validate_path(&name)?;
        let Some(bytes) = read_if_present(&checked_path(&directory, &name)?, SOURCE_LIMIT)? else {
            continue;
        };
        let source = String::from_utf8(bytes)
            .map_err(|_| Error::domain("INVALID_REQUEST", "Python source must be UTF-8"))?;
        // Anything else in this directory was not written by Cadpad.
        if is_generated_entry(&source) {
            entries.insert(name, source);
        }
    }
    Ok(entries)
}

/// Writes generated root-level entries under `.cadpad/entries/`, removes
/// relocated or stale ones, and deletes root copies only while they still hold
/// generated content.
fn write_generated_entries(root: &Path, metadata: &Path, inputs: &Inputs) -> Result<()> {
    let generated = inputs
        .files
        .iter()
        .filter(|(path, source)| !path.contains('/') && is_generated_entry(source))
        .collect::<BTreeMap<_, _>>();
    for (path, source) in &generated {
        atomic_write(
            metadata,
            &format!("{ENTRIES_DIRECTORY}/{path}"),
            source.as_bytes(),
        )?;
        let legacy = checked_path(root, path)?;
        if legacy.is_file()
            && String::from_utf8(read_bounded(&legacy, SOURCE_LIMIT)?)
                .is_ok_and(|text| is_generated_entry(&text))
        {
            fs::remove_file(legacy)?;
        }
    }
    for (name, _) in read_generated_entries(metadata)? {
        if !generated.contains_key(&name) {
            fs::remove_file(checked_path(
                metadata,
                &format!("{ENTRIES_DIRECTORY}/{name}"),
            )?)?;
        }
    }
    Ok(())
}

pub fn validate_inputs(inputs: &Inputs) -> Result<()> {
    validate_project_inputs(inputs, true)
}

/// `require_entry` is false when the entry file was removed on disk. Builds
/// still require it; observing the folder reports the deletion instead.
fn validate_project_inputs(inputs: &Inputs, require_entry: bool) -> Result<()> {
    crate::annotations::decode(&inputs.annotations)?;
    crate::kinematics::decode(&inputs.mechanism)?;
    validate_path(&inputs.entry_point)?;
    if inputs.files.len() > SOURCE_FILE_LIMIT
        || (require_entry && !inputs.files.contains_key(&inputs.entry_point))
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project needs a present entry point and at most 4096 source files",
        ));
    }
    let mut total = 0;
    for (path, source) in &inputs.files {
        validate_path(path)?;
        if source.len() > SOURCE_LIMIT {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Source file exceeds 1 MiB",
            ));
        }
        total += source.len();
    }
    if total > 8 * SOURCE_LIMIT {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Source files exceed 8 MiB",
        ));
    }
    if !inputs.parameters.is_object()
        || !inputs.annotations.is_array()
        || !inputs.mechanism.is_object()
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Parameters and mechanism must be objects; annotations must be an array",
        ));
    }
    for data in [&inputs.parameters, &inputs.annotations, &inputs.mechanism] {
        if serde_json::to_vec(data)?.len() > SOURCE_LIMIT {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project metadata exceeds 1 MiB",
            ));
        }
    }
    if inputs.assets.len() > 256 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project exceeds 256 managed assets",
        ));
    }
    for paths in [
        inputs.files.keys().collect::<Vec<_>>(),
        inputs.assets.keys().collect::<Vec<_>>(),
    ] {
        let mut normalized = std::collections::HashSet::new();
        for path in paths {
            if !normalized.insert(path.to_lowercase()) {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Project paths collide on a case-insensitive filesystem",
                ));
            }
        }
    }
    for (asset, hash) in &inputs.assets {
        relative(asset)?;
        if !valid_hash(hash) {
            return Err(Error::domain("INVALID_REQUEST", "Invalid asset digest"));
        }
    }
    if serde_json::to_vec(&inputs.mesh_edits)?.len() > SOURCE_LIMIT {
        return Err(Error::domain("INVALID_REQUEST", "Mesh edit metadata exceeds 1 MiB"));
    }
    for (asset, record) in &inputs.mesh_edits {
        if model_file_format(asset) != Some("stl")
            || inputs.assets.get(asset) != Some(&record.mesh_digest)
            || !valid_hash(&record.source_digest)
            || !record.operations.is_array()
            || record.builder_base.as_deref().is_some_and(|digest| !valid_hash(digest))
            || record
                .builder_sources
                .iter()
                .any(|(path, hash)| relative(path).is_err() || !valid_hash(hash))
            || record.pending_builder_change.as_ref().is_some_and(|pending| {
                !pending.is_object()
                    || record
                        .pending_theirs_digest()
                        .is_some_and(|digest| !valid_hash(digest))
            })
            || record.steps.len() > MESH_STEP_LIMIT
            || !record.steps_chain()
        {
            return Err(Error::domain("INVALID_REQUEST", "Invalid edited STL record"));
        }
    }
    Ok(())
}

/// True when the entry file is a regular file that a load must include.
/// Absence is a deletion. A symlink is rejected so its target is never read.
fn entry_must_be_present(root: &Path, entry: &str) -> Result<bool> {
    let path = checked_path(root, entry)?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Error::domain(
            "INVALID_REQUEST",
            "Project symlinks are not followed",
        )),
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(Error::domain(
            "INVALID_REQUEST",
            "Expected a regular project file",
        )),
        Err(error) if file_gone(&error) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
pub(crate) fn atomic_write(root: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    atomic_write_inner(root, path, bytes, true)
}

/// Regenerable display data only. Readers validate checksums and can repair
/// lost buffers after a crash, so these writes need no forced disk flush.
pub(crate) fn atomic_write_display_buffer(root: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    atomic_write_inner(root, path, bytes, false)
}

fn atomic_write_inner(root: &Path, path: &str, bytes: &[u8], durable: bool) -> Result<()> {
    let target = checked_path(root, path)?;
    fs::create_dir_all(target.parent().unwrap())?;
    let temporary = target
        .parent()
        .unwrap()
        .join(format!(".cadpad-{}.tmp", id()));
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        if durable {
            file.sync_all()?;
        }
        drop(file);
        // Validate again before replacing a user-editable path.
        checked_path(root, path)?;
        fs::rename(&temporary, &target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
fn write_inputs(
    root: &Path,
    inputs: &Inputs,
    revision: &str,
    blobs: &Path,
    recordings: Option<String>,
    requirements: Option<String>,
    folder: bool,
) -> Result<()> {
    validate_inputs(inputs)?;
    fs::create_dir_all(root)?;
    let mut retained_sources = BTreeMap::new();
    let mut existing = Vec::new();
    scan_files(root, root, &mut existing, true, None)?;
    for path in existing {
        if !inputs.files.contains_key(&path) {
            retained_sources.insert(
                path.clone(),
                bytes_hash(&read_bounded(&checked_path(root, &path)?, SOURCE_LIMIT)?),
            );
        }
    }
    let mut retained_assets = BTreeMap::new();
    let assets_root = checked_path(root, "assets")?;
    if assets_root.exists() {
        let mut existing = Vec::new();
        scan_files(&assets_root, &assets_root, &mut existing, false, None)?;
        for path in existing {
            if is_generated_project_import(&path) || inputs.assets.contains_key(&path) {
                continue;
            }
            retained_assets.insert(
                path.clone(),
                bytes_hash(&read_bounded(
                    &checked_path(&assets_root, &path)?,
                    ASSET_LIMIT,
                )?),
            );
        }
    }
    let metadata = if folder {
        checked_path(root, ".cadpad")?
    } else {
        root.to_path_buf()
    };
    fs::create_dir_all(&metadata)?;
    for (path, source) in &inputs.files {
        if folder && !path.contains('/') && is_generated_entry(source) {
            continue;
        }
        atomic_write(root, path, source.as_bytes())?;
    }
    if folder {
        write_generated_entries(root, &metadata, inputs)?;
    }
    for (name, hash) in &inputs.assets {
        let bytes = read_bounded(&blobs.join(hash), ASSET_LIMIT)?;
        if bytes_hash(&bytes) != *hash {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Managed asset digest mismatch",
            ));
        }
        if folder && inputs.mesh_edits.contains_key(name) {
            atomic_write(root, &edited_mesh_path(hash), &bytes)?;
            continue;
        }
        // The project file is the source. Writing the hash copy would put a
        // second STL next to it. An orphan copy, whose original is gone, is
        // still stored so the mesh can be reopened.
        if folder
            && is_generated_project_import(name)
            && original_import_is_present(root, inputs, name)
        {
            continue;
        }
        let disk = if folder && is_generated_project_import(name) {
            format!(".cadpad/{name}")
        } else {
            format!("assets/{name}")
        };
        atomic_write(root, &disk, &bytes)?;
    }
    if folder {
        remove_replaced_import_copies(root, inputs)?;
    }
    // Deltas are best effort: a failure to write one never blocks a save.
    let mut mesh_edits = inputs.mesh_edits.clone();
    if folder {
        crate::mesh_edit_store::write_deltas(root, blobs, &mut mesh_edits);
        crate::mesh_edit_store::retain_python_scripts(root, &mesh_edits);
    }
    for (name, value) in [
        ("parameters.json", &inputs.parameters),
        ("annotations.json", &inputs.annotations),
        ("mechanism.json", &inputs.mechanism),
    ] {
        atomic_write(&metadata, name, &serde_json::to_vec_pretty(value)?)?;
    }
    let manifest = Manifest {
        schema_version: if folder {
            3
        } else if recordings.is_some() || requirements.is_some() {
            2
        } else {
            1
        },
        units: "mm".into(),
        entry_point: inputs.entry_point.clone(),
        dependencies: inputs.dependencies.clone(),
        source_files: inputs.files.keys().cloned().collect(),
        assets: inputs.assets.keys().cloned().collect(),
        mesh_edits,
        saved_revision: if folder {
            String::new()
        } else {
            revision.into()
        },
        retained_sources,
        retained_assets,
        recordings,
        requirements,
        legacy_motion_tests: None,
    };
    atomic_write(
        &metadata,
        "project.json",
        &serde_json::to_vec_pretty(&manifest)?,
    )?;
    if folder {
        // After the manifest, so a crash never leaves it naming a pruned file.
        crate::mesh_edit_store::prune(root, blobs, &manifest.mesh_edits);
    }
    Ok(())
}

/// Project-relative path of a managed asset file that is actually stored.
/// Generated import copies are not written while the original model exists;
/// callers should read that model via `original_model_for_import` first.
pub(crate) fn stored_asset_relative(directory: &Path, name: &str) -> Result<String> {
    let root = directory.canonicalize()?;
    if metadata_directory(&root)? != root && is_generated_project_import(name) {
        let relocated = format!(".cadpad/{name}");
        if checked_path(&root, &relocated)?.is_file() {
            return Ok(relocated);
        }
    }
    Ok(format!("assets/{name}"))
}

fn adopt_original_model_files(
    root: &Path,
    inputs: &mut Inputs,
    blobs: &mut BTreeMap<String, Vec<u8>>,
    total: &mut usize,
    retain_blobs: bool,
) -> Result<()> {
    let entries: Vec<String> = inputs
        .files
        .values()
        .filter_map(|source| imported_project_model(source))
        .collect();
    for entry in entries {
        let Some(asset) = project_import_key(&entry) else {
            continue;
        };
        if inputs.assets.contains_key(&asset) {
            continue;
        }
        let path = checked_path(root, &entry)?;
        if !path.is_file() {
            continue;
        }
        let (hash, size, bytes) = if retain_blobs {
            let Some(bytes) = read_if_present(&path, ASSET_LIMIT)? else {
                continue;
            };
            (bytes_hash(&bytes), bytes.len(), Some(bytes))
        } else {
            let Some((hash, size)) = hash_if_present(&path, ASSET_LIMIT)? else {
                continue;
            };
            (hash, size, None)
        };
        *total += size;
        if *total > TOTAL_LIMIT {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project exceeds 1 GiB input limit",
            ));
        }
        if let Some(bytes) = bytes {
            blobs.insert(hash.clone(), bytes);
        }
        inputs.assets.insert(asset, hash);
    }
    Ok(())
}

/// Deletes hash copies whose original project file is still present.
fn remove_replaced_import_copies(root: &Path, inputs: &Inputs) -> Result<()> {
    for relative_dir in ["assets/imports/project", ".cadpad/imports/project"] {
        let directory = checked_path(root, relative_dir)?;
        if !directory.is_dir() {
            continue;
        }
        let listed = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in listed {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if file_gone(&error) => continue,
                Err(error) => return Err(error.into()),
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) if file_gone(&error) => continue,
                Err(error) => return Err(error.into()),
            };
            if !kind.is_file() {
                continue;
            }
            let name = entry.file_name();
            let key = format!("imports/project/{}", name.to_string_lossy());
            if original_import_is_present(root, inputs, &key) {
                fs::remove_file(entry.path())?;
            }
        }
        let _ = fs::remove_dir(&directory);
        if let Some(imports) = directory.parent() {
            let _ = fs::remove_dir(imports);
        }
    }
    Ok(())
}
/// Saves only into a new directory or a previously bound directory whose inputs
/// still match the last observation. External edits must be reloaded first.
pub(crate) fn save_project(
    directory: &Path,
    expected_disk: Option<&str>,
    revisions: &crate::Snapshots<Revision>,
    current: &str,
    blobs: &Path,
    stored: &crate::StoredWorkspace,
    prefer_folder: bool,
) -> Result<Binding> {
    let exists = directory.exists();
    let folder = if exists {
        metadata_directory(directory)? != directory
    } else {
        prefer_folder
    };
    if exists {
        if fs::symlink_metadata(directory)?.file_type().is_symlink() {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project destination cannot be a symlink",
            ));
        }
        match expected_disk {
            Some(expected)
                if {
                    let loaded = read_project(directory)?;
                    // Requirements are not compared: the app's catalog is the
                    // only copy it can edit (reloading never reads them back),
                    // so a different file on disk could never be resolved and
                    // would block every save. Saves overwrite it.
                    loaded.fingerprint == expected
                        && loaded.manifest.recordings
                            == stored.project.as_ref().and_then(|b| b.recordings.clone())
                } => {}
            _ => {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Destination exists or contains external edits; open/reload it or choose a new project folder",
                ));
            }
        }
    } else if expected_disk.is_some() {
        return Err(Error::domain(
            "REVISION_CONFLICT",
            "Saved project folder disappeared",
        ));
    }
    let current_revision = revisions.read(current)?;
    // Every snapshot is assembled in a sibling staging directory then published
    // with one rename. Existing revision directories are never modified.
    fs::create_dir_all(directory)?;
    let root = directory.canonicalize()?;
    if !folder {
        let history = checked_path(&root, "revisions")?;
        fs::create_dir_all(&history)?;
        for id in revisions.keys() {
            let revision = revisions.read(id)?;
            if uuid::Uuid::parse_str(&revision.id).is_err() {
                return Err(Error::domain("INVALID_REQUEST", "Invalid revision ID"));
            }
            let final_path = checked_path(&root, &format!("revisions/{}", revision.id))?;
            let fingerprint = fingerprint(&revision.inputs)?;
            if final_path.exists() {
                let snapshot: Snapshot = json_file(&final_path, "transaction.json")?;
                if snapshot.schema_version != 1
                    || snapshot.parent != revision.parent
                    || snapshot.restored_from != revision.restored_from
                    || snapshot.actor != revision.actor
                    || snapshot.id != revision.id
                    || snapshot.input_fingerprint != fingerprint
                    || read_project(&final_path)?.fingerprint != fingerprint
                {
                    return Err(Error::domain(
                        "REVISION_CONFLICT",
                        "Immutable revision snapshot was modified",
                    ));
                }
                continue;
            }
            let staging = history.join(format!(".{}.tmp", crate::id()));
            let result = (|| -> Result<()> {
                write_inputs(
                    &staging,
                    &revision.inputs,
                    &revision.id,
                    blobs,
                    None,
                    None,
                    false,
                )?;
                atomic_write(
                    &staging,
                    "transaction.json",
                    &serde_json::to_vec_pretty(&Snapshot {
                        schema_version: 1,
                        id: revision.id.clone(),
                        parent: revision.parent.clone(),
                        actor: revision.actor.clone(),
                        input_fingerprint: fingerprint,
                        restored_from: revision.restored_from.clone(),
                    })?,
                )?;
                fs::rename(&staging, &final_path)?;
                Ok(())
            })();
            if result.is_err() {
                let _ = fs::remove_dir_all(&staging);
            }
            result?;
        }
    }
    // Root files are convenience source files. The manifest is written last;
    // immutable revisions above retain a recoverable successful source snapshot.
    if let Some(expected) = expected_disk
        && {
            let loaded = read_project(&root)?;
            loaded.fingerprint != expected
                || loaded.manifest.recordings
                    != stored.project.as_ref().and_then(|b| b.recordings.clone())
        }
    {
        return Err(Error::domain(
            "REVISION_CONFLICT",
            "Project files changed while saving snapshots; root files were preserved",
        ));
    }
    let metadata = if folder {
        checked_path(&root, ".cadpad")?
    } else {
        root.clone()
    };
    fs::create_dir_all(&metadata)?;
    let recordings = crate::portable_recordings::save(
        &metadata,
        blobs,
        &stored.recordings,
        &stored.recording_imports,
        &stored.revisions,
    )?;
    let requirements = crate::requirements::catalog::catalog_fingerprint(&stored.requirements)?;
    // The catalog is Cadpad state. Keep it in `.cadpad` even for projects whose
    // manifest still sits beside the source, so it does not show up as a user file.
    let requirements_home = checked_path(&root, ".cadpad")?;
    let requirements_file = checked_path(&requirements_home, crate::requirements::catalog::FILE)?;
    if requirements.is_some() {
        fs::create_dir_all(&requirements_home)?;
        atomic_write(
            &requirements_home,
            crate::requirements::catalog::FILE,
            &crate::requirements::catalog::encode(&stored.requirements)?,
        )?;
    }
    write_inputs(
        &root,
        &current_revision.inputs,
        current,
        blobs,
        recordings.clone(),
        requirements.clone(),
        folder,
    )?;
    // The manifest above no longer points at these: an emptied catalog, and
    // the one-snapshot-per-change folder older versions kept the catalog in.
    if requirements.is_none() && requirements_file.exists() {
        fs::remove_file(&requirements_file)?;
    }
    let stranded = checked_path(&root, crate::requirements::catalog::FILE)?;
    if stranded != requirements_file && stranded.is_file() {
        fs::remove_file(&stranded)?;
    }
    let legacy = checked_path(&metadata, "motion-tests")?;
    if legacy.is_dir() {
        fs::remove_dir_all(&legacy)?;
    }
    Ok(Binding {
        directory: root,
        fingerprint: fingerprint(&current_revision.inputs)?,
        saved_revision: current.into(),
        recordings,
        recording_fingerprint: crate::playback::metadata_fingerprint(&stored.recordings)?,
        requirements_fingerprint: requirements.clone(),
        requirements,
    })
}

pub fn store_blobs(directory: &Path, blobs: &BTreeMap<String, Vec<u8>>) -> Result<()> {
    fs::create_dir_all(directory)?;
    for (hash, bytes) in blobs {
        if !valid_hash(hash) || bytes_hash(bytes) != *hash {
            return Err(Error::domain("INVALID_REQUEST", "Asset digest mismatch"));
        }
        store_verified_blob(directory, hash, bytes)?;
    }
    Ok(())
}

pub(crate) fn store_verified_blob(directory: &Path, hash: &str, bytes: &[u8]) -> Result<()> {
    let path = directory.join(hash);
    if path.exists() {
        if read_bounded(&path, ASSET_LIMIT)? != bytes {
            return Err(Error::domain("INVALID_REQUEST", "Corrupt managed asset"));
        }
    } else {
        atomic_write(directory, hash, bytes)?;
    }
    Ok(())
}

/// Portable history contains source only. Display data is reconstructed after
/// opening, never mistaken for geometry belonging to another running workspace.
pub(crate) fn read_history(
    directory: &Path,
    blob_directory: &Path,
) -> Result<crate::Snapshots<Revision>> {
    if metadata_directory(directory)? != directory {
        return Ok(crate::Snapshots::default());
    }
    let root = directory.canonicalize()?;
    let history = checked_path(&root, "revisions")?;
    if !history.exists() {
        return Ok(crate::Snapshots::default());
    }
    let mut revisions = crate::Snapshots::default();
    for entry in fs::read_dir(history)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if uuid::Uuid::parse_str(&name).is_err() || !entry.file_type()?.is_dir() {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Unexpected immutable revision entry",
            ));
        }
        let path = checked_path(&root, &format!("revisions/{name}"))?;
        let snapshot: Snapshot = json_file(&path, "transaction.json")?;
        let loaded = read_project(&path)?;
        if snapshot.schema_version != 1
            || snapshot.id != name
            || snapshot.input_fingerprint != loaded.fingerprint
            || loaded.manifest.saved_revision != name
        {
            return Err(Error::domain(
                "REVISION_CONFLICT",
                "Immutable revision snapshot was modified",
            ));
        }
        store_blobs(blob_directory, &loaded.blobs)?;
        revisions.park(
            snapshot.id.clone(),
            Revision {
                id: snapshot.id,
                parent: snapshot.parent,
                inputs: loaded.inputs,
                model: serde_json::json!({"parts":[],"rebuild_required":true}),
                actor: snapshot.actor,
                restored_from: snapshot.restored_from,
            },
        )?;
        if revisions.len() > 10000 {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project history exceeds 10,000 revisions",
            ));
        }
    }
    for (id, summary) in revisions.headers() {
        if let Some(target) = &summary.restored_from {
            let restored = revisions.read(target)?;
            let revision = revisions.read(id)?;
            let mut expected = restored.inputs.clone();
            if expected.dependencies.is_empty() {
                expected.dependencies = revision.inputs.dependencies.clone();
            }
            if target == id || fingerprint(&expected)? != summary.input_fingerprint {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Undo restoration does not match its source snapshot",
                ));
            }
        }
    }
    let parents: std::collections::HashMap<_, _> = revisions
        .headers()
        .map(|(id, h)| (id.as_str(), h.parent.as_deref()))
        .collect();
    let mut complete = std::collections::HashSet::new();
    for (id, _) in revisions.headers() {
        let mut seen = std::collections::HashSet::new();
        let mut next = Some(id.as_str());
        while let Some(id) = next {
            if complete.contains(id) {
                break;
            }
            if !seen.insert(id) {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Project history contains a cycle",
                ));
            }
            next = *parents.get(id).ok_or_else(|| {
                Error::domain("INVALID_REQUEST", "Project history has a missing parent")
            })?;
        }
        complete.extend(seen);
    }
    Ok(revisions)
}

pub fn read_python_project(entry: &Path) -> Result<(Inputs, BTreeMap<String, Vec<u8>>)> {
    read_python_project_excluding(entry, None)
}
pub(crate) fn read_python_project_excluding(
    entry: &Path,
    excluded: Option<&Path>,
) -> Result<(Inputs, BTreeMap<String, Vec<u8>>)> {
    let (root, name) = match entry.canonicalize() {
        Ok(path) => {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Entry name must be UTF-8"))?
                .to_string();
            (path.parent().unwrap().to_path_buf(), name)
        }
        // Deleted in Finder: keep reading the folder so the missing file is a change.
        Err(error) if file_gone(&error) => {
            let root = entry
                .parent()
                .ok_or_else(|| {
                    Error::domain("INVALID_REQUEST", "Python origin has no parent directory")
                })?
                .canonicalize()?;
            let name = entry
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Entry name must be UTF-8"))?
                .to_string();
            (root, name)
        }
        Err(error) => return Err(error.into()),
    };
    validate_path(&name)?;
    let mut inputs = Inputs {
        entry_point: name,
        ..Inputs::default()
    };
    inputs.files.clear();
    let mut paths = Vec::new();
    scan_files(&root, &root, &mut paths, true, excluded)?;
    for path in paths {
        let Some(bytes) = read_if_present(&checked_path(&root, &path)?, SOURCE_LIMIT)? else {
            continue;
        };
        inputs.files.insert(
            path,
            String::from_utf8(bytes)
                .map_err(|_| Error::domain("INVALID_REQUEST", "Python source must be UTF-8"))?,
        );
    }
    for (name, target) in [
        ("parameters.json", &mut inputs.parameters),
        ("annotations.json", &mut inputs.annotations),
        ("mechanism.json", &mut inputs.mechanism),
    ] {
        let path = checked_path(&root, name)?;
        if !path.exists() {
            continue;
        }
        let Some(bytes) = read_if_present(&path, SOURCE_LIMIT)? else {
            continue;
        };
        *target = serde_json::from_slice(&bytes)?;
    }
    let mut blobs = BTreeMap::new();
    let assets = checked_path(&root, "assets")?;
    if assets.exists() {
        let mut paths = Vec::new();
        scan_files(&assets, &assets, &mut paths, false, excluded)?;
        let mut total = 0;
        for path in paths {
            let Some(bytes) = read_if_present(&checked_path(&assets, &path)?, ASSET_LIMIT)? else {
                continue;
            };
            total += bytes.len();
            if total > TOTAL_LIMIT {
                return Err(Error::domain("INVALID_REQUEST", "Assets exceed 1 GiB"));
            }
            let digest = bytes_hash(&bytes);
            inputs.assets.insert(path, digest.clone());
            blobs.insert(digest, bytes);
        }
    }
    let require_entry = entry_must_be_present(&root, &inputs.entry_point)?;
    validate_project_inputs(&inputs, require_entry)?;
    Ok((inputs, blobs))
}

#[cfg(test)]
mod mesh_tests {
    use super::{list_mesh_files, list_project_model_tree, mesh_path, summarize_stl};
    use std::fs;
    use std::io::Write;

    fn put_f32(bytes: &mut [u8], offset: usize, value: f32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn stl_summary_reads_binary_and_ascii_without_keeping_the_mesh() {
        let mut binary = vec![0u8; 84 + 50];
        binary[80..84].copy_from_slice(&1u32.to_le_bytes());
        put_f32(&mut binary, 96, 0.0);
        put_f32(&mut binary, 100, 0.0);
        put_f32(&mut binary, 104, 0.0);
        put_f32(&mut binary, 108, 10.0);
        put_f32(&mut binary, 124, 20.0);
        put_f32(&mut binary, 128, 5.0);
        let summary = summarize_stl(&binary).unwrap();
        assert_eq!(summary.format, "binary");
        assert_eq!(summary.triangles, 1);
        assert_eq!(summary.min, [0.0, 0.0, 0.0]);
        assert_eq!(summary.max, [10.0, 20.0, 5.0]);
        assert_eq!(summary.size, [10.0, 20.0, 5.0]);

        let ascii = b"solid part\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 4 0 0\nvertex 0 3 1\nendloop\nendfacet\nendsolid\n";
        let summary = summarize_stl(ascii).unwrap();
        assert_eq!(summary.format, "ascii");
        assert_eq!(summary.triangles, 1);
        assert_eq!(summary.size, [4.0, 3.0, 1.0]);
        assert!(summarize_stl(b"not a mesh").is_err());
        assert!(mesh_path("../part.stl").is_err());
        assert!(mesh_path("model.py").is_err());
        assert!(mesh_path("assets/part.stl").is_ok());
    }

    #[test]
    fn project_metadata_hashes_assets_without_retaining_bodies() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("model.py"), b"# source\n").unwrap();
        super::initialize_folder(root.path(), "model.py").unwrap();
        fs::create_dir_all(root.path().join("assets")).unwrap();
        fs::write(root.path().join("assets/mesh.stl"), vec![7; 128 * 1024 + 1]).unwrap();

        let full = super::read_project(root.path()).unwrap();
        let metadata = super::read_project_metadata(root.path()).unwrap();
        assert_eq!(metadata.fingerprint, full.fingerprint);
        assert_eq!(metadata.inputs.assets, full.inputs.assets);
        assert_eq!(full.blobs.len(), 1);
        assert!(metadata.blobs.is_empty());
    }

    #[test]
    fn project_mesh_list_includes_assets_and_skips_sources_and_revisions() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("refs")).unwrap();
        fs::create_dir_all(root.path().join("assets")).unwrap();
        fs::create_dir_all(root.path().join("revisions")).unwrap();
        fs::write(root.path().join("refs/part.stl"), b"solid\n").unwrap();
        fs::write(root.path().join("assets/mesh.stl"), b"solid\n").unwrap();
        fs::write(root.path().join("model.py"), b"print(1)\n").unwrap();
        fs::write(root.path().join("revisions/old.stl"), b"solid\n").unwrap();
        let mut hidden = fs::File::create(root.path().join(".secret.stl")).unwrap();
        hidden.write_all(b"solid\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            root.path().join("refs/part.stl"),
            root.path().join("linked.stl"),
        )
        .unwrap();

        let files = list_mesh_files(root.path()).unwrap();
        assert_eq!(
            files,
            vec!["assets/mesh.stl".to_string(), "refs/part.stl".to_string()]
        );
    }

    #[test]
    fn project_model_tree_hides_generated_import_copies() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("assets/imports/project")).unwrap();
        fs::create_dir_all(root.path().join("parts")).unwrap();
        fs::write(
            root.path().join("assets/imports/project").join("abc.stl"),
            b"solid\n",
        )
        .unwrap();
        fs::write(root.path().join("assets/named.stl"), b"solid\n").unwrap();
        fs::write(root.path().join("parts/bracket.stl"), b"solid\n").unwrap();

        let (files, directories) = list_project_model_tree(root.path()).unwrap();
        assert_eq!(
            files,
            vec![
                "assets/named.stl".to_string(),
                "parts/bracket.stl".to_string()
            ]
        );
        assert!(directories.iter().any(|path| path == "assets"));
        assert!(directories.iter().any(|path| path == "parts"));
        assert!(
            directories
                .iter()
                .all(|path| !path.starts_with("assets/imports"))
        );
    }

    #[test]
    fn project_model_tree_omits_assets_that_only_hold_generated_imports() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("assets/imports/project")).unwrap();
        fs::create_dir_all(root.path().join("parts")).unwrap();
        fs::write(
            root.path().join("assets/imports/project").join("abc.stl"),
            b"solid\n",
        )
        .unwrap();
        fs::write(root.path().join("parts/bracket.stl"), b"solid\n").unwrap();

        let (files, directories) = list_project_model_tree(root.path()).unwrap();
        assert_eq!(files, vec!["parts/bracket.stl".to_string()]);
        assert!(
            directories
                .iter()
                .all(|path| path != "assets" && !path.starts_with("assets/"))
        );
    }

    #[test]
    fn folder_projects_do_not_store_generated_import_copies() {
        let root = tempfile::tempdir().unwrap();
        let blobs = tempfile::tempdir().unwrap();
        let bytes = b"solid mesh\n";
        let hash = super::bytes_hash(bytes);
        std::fs::write(blobs.path().join(&hash), bytes).unwrap();
        let entry = "parts/bracket.stl";
        let copy = super::project_import_key(entry).unwrap();
        std::fs::create_dir_all(root.path().join("parts")).unwrap();
        std::fs::write(root.path().join(entry), bytes).unwrap();
        std::fs::create_dir_all(root.path().join("assets/imports/project")).unwrap();
        std::fs::write(
            root.path()
                .join("assets/imports/project")
                .join(format!("{}.stl", crate::hash(entry))),
            b"stale copy\n",
        )
        .unwrap();

        let mut inputs = crate::Inputs::default();
        inputs.files.insert(
            "cadpad_view_0.py".into(),
            "# Generated Cadpad entry point.\n# Project model file: \"parts/bracket.stl\"\nshow(import_stl(\"imports/project/ignored.stl\"), name=\"model\", kind=\"surface\")\n".into(),
        );
        inputs.entry_point = "cadpad_view_0.py".into();
        inputs.assets.insert(copy.clone(), hash.clone());
        inputs.assets.insert("named.stl".into(), hash.clone());
        super::write_inputs(root.path(), &inputs, "rev", blobs.path(), None, None, true).unwrap();

        assert!(root.path().join("assets/named.stl").is_file());
        assert!(!root.path().join("assets/imports").exists());
        assert!(!root.path().join(".cadpad/imports").exists());
        assert!(root.path().join(entry).is_file());

        let loaded = super::read_project(root.path()).unwrap();
        assert_eq!(loaded.inputs.assets.get(&copy), Some(&hash));
        assert_eq!(loaded.inputs.assets.get("named.stl"), Some(&hash));
        assert_eq!(
            loaded.blobs.get(&hash).map(Vec::as_slice),
            Some(bytes.as_slice())
        );

        std::fs::create_dir_all(root.path().join(".cadpad/imports/project")).unwrap();
        let stale = root
            .path()
            .join(".cadpad/imports/project")
            .join(format!("{}.stl", crate::hash(entry)));
        std::fs::write(&stale, b"stale copy\n").unwrap();
        let reread = super::read_project(root.path()).unwrap();
        assert_eq!(reread.inputs.assets.get(&copy), Some(&hash));
        super::write_inputs(
            root.path(),
            &reread.inputs,
            "rev",
            blobs.path(),
            None,
            None,
            true,
        )
        .unwrap();
        assert!(!root.path().join(".cadpad/imports").exists());

        std::fs::write(root.path().join(entry), b"solid edited\n").unwrap();
        let edited = super::bytes_hash(b"solid edited\n");
        let changed = super::read_project(root.path()).unwrap();
        assert_eq!(changed.inputs.assets.get(&copy), Some(&edited));
    }
}

#[cfg(test)]
mod hash_tests {
    use super::{ASSET_LIMIT, file_hash};

    #[test]
    fn streamed_file_hash_matches_bytes_hash_past_the_asset_limit() {
        use sha2::{Digest, Sha256};
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.step");
        let mut file = std::fs::File::create(&path).unwrap();
        let mut hasher = Sha256::new();
        let mut chunk = vec![0u8; 1024 * 1024];
        let total = ASSET_LIMIT + 4096;
        let mut offset = 0usize;
        while offset < total {
            let count = (total - offset).min(chunk.len());
            for (index, byte) in chunk[..count].iter_mut().enumerate() {
                *byte = ((offset + index) % 251) as u8;
            }
            file.write_all(&chunk[..count]).unwrap();
            hasher.update(&chunk[..count]);
            offset += count;
        }
        drop(file);
        assert_eq!(
            file_hash(&path).unwrap(),
            format!("{:x}", hasher.finalize())
        );
    }
}
