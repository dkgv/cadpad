//! Digest-addressed managed generator store (B06, S01-S05).
//!
//! Persistent JavaScript lives only in `.cadpad/generators/<sha256>.js` inside
//! the project folder. Files are immutable: the name is the SHA-256 of the
//! bytes, so a write is a publish of new content and a reference change is a
//! new digest in the model JSON. Bytes are verified before use, links that
//! escape the store are rejected, sidecars are published before the JSON that
//! references them, and unreachable files are reclaimed only after every model,
//! draft, undo entry, snapshot and recovery record has been consulted.
use super::doc::Document;
use super::generator::{self, MANAGED_DIRECTORY, MAX_SOURCE_BYTES};
use crate::{Error, Inputs, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Prefix of a staging file left behind by an interrupted publish.
pub(crate) const STAGING_PREFIX: &str = ".tmp-";

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The managed store of one project folder.
#[derive(Clone, Debug)]
pub struct ManagedStore {
    root: PathBuf,
}

/// One owning feature and the revision that references a digest. Ownership is
/// derived from the document graph, never stored separately.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct ManagedOwner {
    pub digest: String,
    pub model: String,
    pub revision: String,
    pub part: String,
    pub feature: String,
    pub generator: String,
}

/// Whether a referenced sidecar matches its digest.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ManagedState {
    Ok,
    Missing,
    Modified,
    Conflicting,
}

/// One problem surfaced against the owning model and feature. Safe actions are
/// the only recovery wording offered to users; they never name a JS file.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManagedDiagnostic {
    pub digest: String,
    pub path: String,
    pub model: String,
    pub part: String,
    pub feature: String,
    pub generator: String,
    pub state: ManagedState,
    pub safe_action: String,
    pub message: String,
}

/// One file skipped by reclamation, with the reason it was kept.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReclaimSkip {
    pub digest: String,
    pub reason: String,
}

/// Outcome of reclaiming unreachable managed files.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReclaimReport {
    pub removed: Vec<String>,
    pub kept: Vec<String>,
    pub skipped: Vec<ReclaimSkip>,
}

impl ManagedStore {
    /// Open the store rooted at a project folder.
    pub fn open(root: &Path) -> Result<Self> {
        let root = root.canonicalize().map_err(|error| {
            Error::domain(
                "INVALID_REQUEST",
                format!("Project folder is unavailable: {error}"),
            )
        })?;
        if !root.is_dir() {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project root must be a directory",
            ));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn directory(&self) -> PathBuf {
        self.root.join(MANAGED_DIRECTORY)
    }

    /// Path of one digest entry. Rejects digests that are not 64 lowercase hex
    /// characters and links that escape the store.
    pub fn location(&self, digest: &str) -> Result<PathBuf> {
        if !crate::portable::valid_hash(digest) {
            return Err(Error::domain(
                "INVALID_GENERATOR",
                "Managed source digests are 64 lowercase hex characters",
            ));
        }
        let relative = generator::managed_path(digest);
        // `checked_path` refuses parent components and every symlink along the
        // chain, so a link inside the store cannot point outside the project.
        crate::portable::checked_path(&self.root, &relative)
    }

    /// Publish source bytes under their digest and return that digest.
    ///
    /// Writing an existing digest verifies the stored bytes and leaves the file
    /// untouched, so duplicate models share unchanged bytes. An interrupted
    /// publish leaves either the previous complete file or the new complete
    /// file plus a staging file that readers ignore.
    pub fn write(&self, code: &str) -> Result<String> {
        if code.trim().is_empty() {
            return Err(Error::domain(
                "INVALID_GENERATOR",
                "Managed generator source is empty",
            ));
        }
        if code.len() > MAX_SOURCE_BYTES {
            return Err(Error::domain(
                "GENERATOR_LIMIT",
                format!("Generator source exceeds {MAX_SOURCE_BYTES} bytes"),
            ));
        }
        let digest = sha256_hex(code.as_bytes());
        let path = self.location(&digest)?;
        if path.exists() {
            let stored = std::fs::read(&path)?;
            if sha256_hex(&stored) != digest {
                return Err(Error::domain(
                    "GENERATOR_STORE_CONFLICT",
                    format!("Managed source `{digest}` does not match its digest"),
                )
                .with_details(serde_json::json!({"digest": digest})));
            }
            return Ok(digest);
        }
        let directory = path
            .parent()
            .ok_or_else(|| Error::domain("INVALID_REQUEST", "Managed source has no folder"))?;
        std::fs::create_dir_all(directory)?;
        // Re-check the whole chain after creating it: a link planted while the
        // folder was being created must not redirect the write.
        let path = self.location(&digest)?;
        let temporary = directory.join(format!("{STAGING_PREFIX}{}", crate::id()));
        let result = (|| -> Result<()> {
            {
                use std::io::Write;
                let mut file = std::fs::File::create(&temporary)?;
                file.write_all(code.as_bytes())?;
                file.sync_all()?;
            }
            crate::platform::rename(&temporary, &path)?;
            #[cfg(unix)]
            if let Ok(folder) = std::fs::File::open(directory) {
                let _ = folder.sync_all();
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
            result?;
        }
        let stored = std::fs::read(&path)?;
        if sha256_hex(&stored) != digest {
            return Err(Error::domain(
                "GENERATOR_STORE_CONFLICT",
                format!("Managed source `{digest}` changed while it was published"),
            )
            .with_details(serde_json::json!({"digest": digest})));
        }
        Ok(digest)
    }

    /// Read one digest after verifying the bytes against the name.
    pub fn read(&self, digest: &str) -> Result<String> {
        let path = self.location(digest)?;
        let metadata = std::fs::symlink_metadata(&path).map_err(|_| {
            Error::domain(
                "GENERATOR_SOURCE_MISSING",
                "The managed source for this feature is missing from the project",
            )
            .with_details(serde_json::json!({
                "digest": digest,
                "path": generator::managed_path(digest),
                "safe_action": "restore_managed_source"
            }))
        })?;
        if !metadata.file_type().is_file() {
            return Err(Error::domain(
                "GENERATOR_STORE_CONFLICT",
                "Managed sources must be regular files",
            )
            .with_details(serde_json::json!({"digest": digest})));
        }
        if metadata.len() > MAX_SOURCE_BYTES as u64 {
            return Err(Error::domain(
                "GENERATOR_LIMIT",
                format!("Generator source exceeds {MAX_SOURCE_BYTES} bytes"),
            ));
        }
        let bytes = std::fs::read(&path)?;
        let actual = sha256_hex(&bytes);
        if actual != digest {
            return Err(Error::domain(
                "SOURCE_DIGEST_MISMATCH",
                "The managed source changed since it was approved",
            )
            .with_details(serde_json::json!({
                "digest": digest,
                "expected": digest,
                "actual": actual,
                "path": generator::managed_path(digest),
                "safe_action": "restore_or_retry"
            })));
        }
        String::from_utf8(bytes).map_err(|_| {
            Error::domain(
                "GENERATOR_SYNTAX",
                "Managed generator source must be UTF-8 text",
            )
        })
    }

    pub fn contains(&self, digest: &str) -> bool {
        self.location(digest).is_ok_and(|path| path.is_file())
    }

    /// Remove one digest entry. Immutable bytes are only removed when
    /// unreachable; callers go through [`reclaim`].
    pub fn remove(&self, digest: &str) -> Result<bool> {
        let path = self.location(digest)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Listing of the store directory with any uncertainty reported instead of
    /// hidden, so reclamation can skip cleanup rather than guess.
    pub fn inspect_listing(&self) -> Result<StoreListing> {
        let mut listing = StoreListing::default();
        let directory_checked = match crate::portable::checked_path(&self.root, ".cadpad") {
            Ok(path) => path,
            Err(error) => {
                listing.uncertain = true;
                listing.notice = Some(error.to_string());
                return Ok(listing);
            }
        };
        if !directory_checked.exists() {
            return Ok(listing);
        }
        let generators = match crate::portable::checked_path(&self.root, MANAGED_DIRECTORY) {
            Ok(path) => path,
            Err(error) => {
                listing.uncertain = true;
                listing.notice = Some(error.to_string());
                return Ok(listing);
            }
        };
        if !generators.exists() {
            return Ok(listing);
        }
        if !generators.is_dir() {
            listing.uncertain = true;
            listing.notice = Some("The managed source folder is not a directory".into());
            return Ok(listing);
        }
        for entry in std::fs::read_dir(&generators)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                listing.uncertain = true;
                listing.unexpected.push(name);
                continue;
            }
            if !kind.is_file() {
                listing.uncertain = true;
                listing.unexpected.push(name);
                continue;
            }
            if name.starts_with(STAGING_PREFIX) {
                // Staging file from an interrupted publish; readers ignore it.
                listing.staging.push(name);
                continue;
            }
            let Some(digest) = name.strip_suffix(".js") else {
                listing.unexpected.push(name);
                continue;
            };
            if !crate::portable::valid_hash(digest) {
                listing.unexpected.push(name);
                continue;
            }
            listing.entries.insert(
                digest.to_owned(),
                generator::managed_path(digest),
            );
        }
        Ok(listing)
    }

    /// Managed files present in the store as project-relative paths, in digest
    /// order. Git tracks these alongside the model change they belong to.
    pub fn files(&self) -> Result<Vec<String>> {
        Ok(self
            .inspect_listing()?
            .entries
            .values()
            .cloned()
            .collect())
    }

    /// Verified source bytes for every digest referenced by `documents`, keyed
    /// by managed path. Missing or changed bytes are reported, not guessed.
    pub fn source_map(&self, documents: &[Document]) -> Result<BTreeMap<String, String>> {
        let mut map = BTreeMap::new();
        for digest in referenced_digests(documents) {
            let code = self.read(&digest)?;
            map.insert(generator::managed_path(&digest), code);
        }
        Ok(map)
    }
}

/// Result of listing the managed store. `uncertain` means the folder could not
/// be trusted (a link, a non-file entry or an unreadable path), so cleanup must
/// be skipped.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoreListing {
    pub entries: BTreeMap<String, String>,
    pub staging: Vec<String>,
    pub unexpected: Vec<String>,
    pub uncertain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// Publish every generator sidecar a document references, before the model
/// JSON that references it is written. Returns the digests published.
pub fn publish(
    store: &ManagedStore,
    document: &Document,
    sources: &BTreeMap<String, String>,
) -> Result<Vec<String>> {
    let mut published = BTreeSet::new();
    for (id, generator) in &document.generators {
        let expected = generator.source.digest();
        let path = generator.source.path();
        let code = sources.get(path).ok_or_else(|| {
            Error::domain(
                "GENERATOR_SOURCE_MISSING",
                format!("Generator `{id}` source bytes are not in this revision"),
            )
            .with_details(serde_json::json!({
                "generator": id,
                "digest": expected,
                "path": path,
                "safe_action": "restore_managed_source"
            }))
        })?;
        let actual = store.write(code)?;
        if actual != expected {
            return Err(Error::domain(
                "SOURCE_DIGEST_MISMATCH",
                format!("Generator `{id}` source bytes do not match its digest"),
            )
            .with_details(serde_json::json!({
                "generator": id,
                "expected": expected,
                "actual": actual
            })));
        }
        published.insert(actual);
    }
    Ok(published.into_iter().collect())
}

/// Publish every managed sidecar carried by revision sources, verifying each
/// path's digest against its bytes. Returns the published digests.
pub(crate) fn publish_managed_sources(
    store: &ManagedStore,
    sources: &BTreeMap<String, String>,
) -> Result<Vec<String>> {
    let mut published = BTreeSet::new();
    for (path, code) in sources {
        let Some(expected) = generator::managed_digest(path) else {
            continue;
        };
        let actual = store.write(code)?;
        if actual != expected {
            return Err(Error::domain(
                "SOURCE_DIGEST_MISMATCH",
                format!("Managed generator source `{path}` does not match its digest"),
            )
            .with_details(serde_json::json!({
                "path": path,
                "expected": expected,
                "actual": actual
            })));
        }
        published.insert(actual);
    }
    Ok(published.into_iter().collect())
}

/// Publish sidecars, then save the model JSON. Publishing dependencies first
/// means an interruption leaves a complete old revision or a complete new one:
/// a sidecar without a reference is an orphan to reclaim, never a broken model.
///
/// `root` is the project folder and `entry` the model's path inside it, so a
/// nested model shares the project's store instead of creating its own.
pub fn save_with_generators(
    root: &Path,
    entry: &str,
    document: &Document,
    sources: &BTreeMap<String, String>,
) -> Result<Vec<String>> {
    let store = ManagedStore::open(root)?;
    let published = publish(&store, document, sources)?;
    super::project::save(&root.join(entry), document)?;
    Ok(published)
}

/// Every digest referenced by a document's generator definitions.
pub fn referenced_digests(documents: &[Document]) -> BTreeSet<String> {
    let mut digests = BTreeSet::new();
    for document in documents {
        for generator in document.generators.values() {
            digests.insert(generator.source.digest().to_owned());
        }
    }
    digests
}

/// Owners of every referenced digest: model, revision, part, feature and
/// generator. Renaming or moving a model changes the owner record only; the
/// digest and bytes stay identical.
pub fn owners(model: &str, document: &Document) -> Vec<ManagedOwner> {
    let revision = document.digest().unwrap_or_default();
    let mut owners = Vec::new();
    for part in &document.parts {
        for feature in &part.features {
            if feature.kind != "generator" {
                continue;
            }
            let Some(id) = feature.params.get("generator").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(generator) = document.generators.get(id) else {
                continue;
            };
            owners.push(ManagedOwner {
                digest: generator.source.digest().to_owned(),
                model: model.to_owned(),
                revision: revision.clone(),
                part: part.id.clone(),
                feature: feature.id.clone(),
                generator: id.to_owned(),
            });
        }
    }
    owners
}

/// Owners across several models, keyed by digest. Used to share unchanged bytes
/// between duplicates and to report which models a missing or changed sidecar
/// affects.
pub fn owners_by_digest(models: &BTreeMap<String, Document>) -> BTreeMap<String, Vec<ManagedOwner>> {
    let mut grouped: BTreeMap<String, Vec<ManagedOwner>> = BTreeMap::new();
    for (model, document) in models {
        for owner in owners(model, document) {
            grouped.entry(owner.digest.clone()).or_default().push(owner);
        }
    }
    grouped
}

/// Union of every digest still reachable from models, drafts, undo history,
/// snapshots and recovery records. Reclamation never removes anything in this
/// set, and callers must include every source of retained documents.
pub fn reachable<'a>(documents: impl IntoIterator<Item = &'a Document>) -> BTreeSet<String> {
    let mut digests = BTreeSet::new();
    for document in documents {
        for generator in document.generators.values() {
            digests.insert(generator.source.digest().to_owned());
        }
    }
    digests
}

/// Reclaim managed files that no model, draft, undo entry, snapshot or recovery
/// record reaches. Cleanup is skipped on any uncertainty: an unexpected entry,
/// a link, a changed byte or a digest that still matches a kept reference.
pub fn reclaim(store: &ManagedStore, reachable: &BTreeSet<String>) -> Result<ReclaimReport> {
    let listing = store.inspect_listing()?;
    let mut report = ReclaimReport {
        removed: Vec::new(),
        kept: Vec::new(),
        skipped: Vec::new(),
    };
    if listing.uncertain || !listing.unexpected.is_empty() {
        for digest in listing.entries.keys() {
            report.kept.push(digest.clone());
        }
        report.skipped.push(ReclaimSkip {
            digest: "*".into(),
            reason: listing
                .notice
                .clone()
                .unwrap_or_else(|| "the managed store contains unexpected entries".into()),
        });
        return Ok(report);
    }
    for digest in listing.entries.keys() {
        if reachable.contains(digest) {
            report.kept.push(digest.clone());
            continue;
        }
        // Verify the bytes still hash to the name before removing; a mismatch
        // means a concurrent write or external edit, so cleanup stops for it.
        match store.read(digest) {
            Ok(_) => {}
            Err(error) => {
                report.kept.push(digest.clone());
                report.skipped.push(ReclaimSkip {
                    digest: digest.clone(),
                    reason: error.to_string(),
                });
                continue;
            }
        }
        match store.remove(digest) {
            Ok(true) => report.removed.push(digest.clone()),
            Ok(false) => report.kept.push(digest.clone()),
            Err(error) => {
                report.kept.push(digest.clone());
                report.skipped.push(ReclaimSkip {
                    digest: digest.clone(),
                    reason: error.to_string(),
                });
            }
        }
    }
    Ok(report)
}

/// Diagnose missing, changed or conflicting sidecars against the affected
/// model, part and feature. Only problems are returned; a clean store yields an
/// empty list and is safe to build.
pub fn diagnose(
    store: &ManagedStore,
    models: &BTreeMap<String, Document>,
) -> Vec<ManagedDiagnostic> {
    let mut diagnostics = Vec::new();
    for (digest, owners) in owners_by_digest(models) {
        let state = match store.read(&digest) {
            Ok(_) => ManagedState::Ok,
            Err(error) => match error.code() {
                "GENERATOR_SOURCE_MISSING" => ManagedState::Missing,
                "SOURCE_DIGEST_MISMATCH" => ManagedState::Modified,
                _ => ManagedState::Conflicting,
            },
        };
        if state == ManagedState::Ok {
            continue;
        }
        let (safe_action, message) = match state {
            ManagedState::Missing => (
                "restore_managed_source",
                "The logic for this feature is missing from this project.",
            ),
            ManagedState::Modified => (
                "restore_or_retry",
                "The logic for this feature changed after it was approved.",
            ),
            _ => (
                "restore_or_retry",
                "The logic for this feature could not be verified in this project.",
            ),
        };
        for owner in owners {
            diagnostics.push(ManagedDiagnostic {
                digest: digest.clone(),
                path: generator::managed_path(&digest),
                model: owner.model.clone(),
                part: owner.part.clone(),
                feature: owner.feature.clone(),
                generator: owner.generator.clone(),
                state,
                safe_action: safe_action.to_owned(),
                message: message.to_owned(),
            });
        }
    }
    diagnostics
}

/// Verify every managed file in a folder against its name. Restored archives
/// are checked before any model is opened or approved.
pub fn verify_managed_directory(root: &Path) -> Result<Vec<String>> {
    let store = ManagedStore::open(root)?;
    let listing = store.inspect_listing()?;
    if listing.uncertain || !listing.unexpected.is_empty() {
        return Err(Error::domain(
            "GENERATOR_STORE_CONFLICT",
            "The managed source folder contains unexpected entries",
        )
        .with_details(serde_json::json!({
            "unexpected": listing.unexpected,
            "notice": listing.notice
        })));
    }
    for digest in listing.entries.keys() {
        store.read(digest)?;
    }
    Ok(listing.entries.keys().cloned().collect())
}

/// Restored model entries of an unpacked project, with every referenced digest
/// verified. Returns the digests included once, in digest order.
pub fn verify_restored(root: &Path, models: &[&str]) -> Result<Vec<String>> {
    verify_managed_directory(root)?;
    let store = ManagedStore::open(root)?;
    let mut written = BTreeMap::new();
    for model in models {
        let path = root.join(model);
        let document = super::project::read(&path)?;
        written.insert((*model).to_owned(), document);
    }
    let diagnostics = diagnose(&store, &written);
    if let Some(first) = diagnostics.first() {
        let code = match first.state {
            ManagedState::Missing => "GENERATOR_SOURCE_MISSING",
            _ => "SOURCE_DIGEST_MISMATCH",
        };
        return Err(Error::domain(
            code,
            format!("Managed source could not be verified for `{}`", first.model),
        )
        .with_details(serde_json::json!({"diagnostics": diagnostics})));
    }
    let documents: Vec<Document> = written.into_values().collect();
    Ok(referenced_digests(&documents).into_iter().collect())
}

/// Export the closure of one entry through the `.cadpack` writer. Sidecars are
/// included once per digest and orphans are never in the closure.
pub fn export_archive(
    root: &Path,
    entry: &str,
    destination: &Path,
) -> Result<crate::cadpack::Report> {
    let path = root.join(entry);
    let (inputs, blobs) = super::project::read_file_inputs_with_blobs(&path)?;
    export_inputs_archive(&inputs, &blobs, destination)
}

/// Export revision inputs (which already carry managed sidecars in `files`)
/// through the `.cadpack` writer.
pub fn export_inputs_archive(
    inputs: &Inputs,
    blobs: &BTreeMap<String, Vec<u8>>,
    destination: &Path,
) -> Result<crate::cadpack::Report> {
    let closure = crate::cadpack::resolve_closure_from_inputs(inputs, blobs)?;
    if !closure.is_clean() {
        return Err(Error::domain(
            "INCOMPLETE_CLOSURE",
            "Fix missing, circular, changed or colliding inputs before sharing",
        )
        .with_details(serde_json::json!({"issues": closure.issues})));
    }
    crate::cadpack::export_archive(inputs, &inputs.entry_point, &closure, destination)
}

/// Unpack an archive into a fresh folder and verify every restored sidecar
/// against its digest before the project is used.
pub fn unpack_archive(archive: &Path, destination: &Path) -> Result<crate::cadpack::UnpackReport> {
    let report = crate::cadpack::unpack_archive(
        archive,
        destination,
        &crate::cadpack::UnpackOptions::fail(),
    )?;
    verify_managed_directory(&report.destination)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::doc::{Document, SCHEMA};
    use crate::native::generator::{
        GENERATOR_API_VERSION, Generator, GeneratorSource, GeneratorBinding,
    };
    use serde_json::json;

    const BLADE_SOURCE: &str =
        "function generate(inputs) { const b = cad.box(\"base\", { size: [inputs.w, 4, 2] }); return { outputs: { base: b } }; }";

    fn digests(code: &str) -> String {
        sha256_hex(code.as_bytes())
    }

    fn model_json(name: &str, digest: &str, feature: &str) -> serde_json::Value {
        json!({
            "schema": SCHEMA, "version": 1, "name": name, "units": "mm",
            "parameters": {"w": {"value": 12.0, "unit": "mm"}},
            "generators": {"gen:blade": {
                "api": GENERATOR_API_VERSION,
                "source": {
                    "kind": "project",
                    "path": generator::managed_path(digest),
                    "digest": digest
                },
                "inputs": {"w": {"kind": "parameter", "parameter": "w"}},
                "outputs": ["base"]
            }},
            "parts": [{
                "id": "part:body", "name": "body",
                "features": [{"id": feature, "kind": "generator", "params": {"generator": "gen:blade"}}],
                "references": [{"id": "ref:base", "feature": feature, "role": "base", "expected": "one"}]
            }],
            "occurrences": [{"id": "occ:body", "name": "body", "part": "part:body"}],
            "outputs": [{"id": "out:main", "occurrences": ["occ:body"], "formats": ["step"]}]
        })
    }

    fn write_model(root: &Path, file: &str, name: &str, digest: &str, feature: &str) -> Document {
        let document = Document::from_value(model_json(name, digest, feature)).unwrap();
        let path = root.join(file);
        super::super::project::save(&path, &document).unwrap();
        document
    }

    #[test]
    fn publishes_immutable_digest_addressed_files_and_shares_unchanged_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let store = ManagedStore::open(temp.path()).unwrap();
        let digest = store.write(BLADE_SOURCE).unwrap();
        assert_eq!(digest, digests(BLADE_SOURCE));
        assert_eq!(
            std::fs::read_to_string(temp.path().join(generator::managed_path(&digest))).unwrap(),
            BLADE_SOURCE
        );
        // Publishing the same bytes again is idempotent and keeps one file.
        assert_eq!(store.write(BLADE_SOURCE).unwrap(), digest);
        assert_eq!(store.files().unwrap().len(), 1);
        assert_eq!(store.read(&digest).unwrap(), BLADE_SOURCE);
        // A duplicate model shares the same sidecar bytes without a new file.
        let first = write_model(temp.path(), "first.cadpad", "First", &digest, "feat:a");
        let second = write_model(temp.path(), "second.cadpad", "Second", &digest, "feat:b");
        let models = BTreeMap::from([
            ("first.cadpad".to_owned(), first),
            ("second.cadpad".to_owned(), second),
        ]);
        let owners = owners_by_digest(&models);
        assert_eq!(owners[&digest].len(), 2);
        assert_eq!(store.files().unwrap().len(), 1);
    }

    #[test]
    fn rejects_changed_bytes_escaped_links_and_content_written_under_a_digest() {
        let temp = tempfile::tempdir().unwrap();
        let store = ManagedStore::open(temp.path()).unwrap();
        let digest = store.write(BLADE_SOURCE).unwrap();
        let path = temp.path().join(generator::managed_path(&digest));
        // Changing the bytes fails verification instead of running new code.
        std::fs::write(&path, format!("{BLADE_SOURCE}\n// external edit")).unwrap();
        let error = store.read(&digest).unwrap_err();
        assert_eq!(error.code(), "SOURCE_DIGEST_MISMATCH");
        // Publishing different bytes at an occupied digest address conflicts.
        assert_eq!(
            store.write("function generate(inputs) { return { outputs: {} }; }").unwrap(),
            digests("function generate(inputs) { return { outputs: {} }; }")
        );
        let occupied = store.location(&digest).unwrap();
        std::fs::write(&occupied, b"different bytes").unwrap();
        assert_eq!(
            store.write(BLADE_SOURCE).unwrap_err().code(),
            "GENERATOR_STORE_CONFLICT"
        );
        // A link escaping the store is rejected on read and on write.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = temp.path().join("outside.js");
            std::fs::write(&outside, BLADE_SOURCE).unwrap();
            std::fs::remove_file(&occupied).unwrap();
            symlink(&outside, &occupied).unwrap();
            assert_eq!(
                store.read(&digest).unwrap_err().code(),
                "INVALID_REQUEST",
                "a symlinked sidecar must never be followed"
            );
            let listing = store.inspect_listing().unwrap();
            assert!(listing.uncertain);
            std::fs::remove_file(&occupied).unwrap();
        }
        // Missing bytes are reported with a safe action, never as a code path.
        let _ = std::fs::remove_file(&occupied);
        let error = store.read(&digest).unwrap_err();
        assert_eq!(error.code(), "GENERATOR_SOURCE_MISSING");
    }

    #[test]
    fn interrupted_publish_leaves_a_complete_revision_and_ignores_staging() {
        let temp = tempfile::tempdir().unwrap();
        let store = ManagedStore::open(temp.path()).unwrap();
        let old = store.write(BLADE_SOURCE).unwrap();
        write_model(temp.path(), "model.cadpad", "Model", &old, "feat:a");
        // Interruption after publishing the new sidecar but before the JSON
        // update leaves an unreferenced sidecar and the old revision complete.
        let changed = BLADE_SOURCE.replace("[inputs.w, 4, 2]", "[inputs.w, 5, 2]");
        let new = store.write(&changed).unwrap();
        let old_document = super::super::project::read(&temp.path().join("model.cadpad")).unwrap();
        let sources = store.source_map(&[old_document.clone()]).unwrap();
        assert!(old_document.compile_with_sources(&sources).is_ok());
        // Interruption while writing the sidecar leaves a staging file that
        // readers and listings ignore.
        let staging = store
            .directory()
            .join(format!("{STAGING_PREFIX}interrupted"));
        std::fs::write(&staging, b"half written").unwrap();
        let listing = store.inspect_listing().unwrap();
        assert!(!listing.uncertain);
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.staging.len(), 1);
        assert_eq!(store.read(&new).unwrap(), changed);
        // Publishing dependencies before saving JSON makes the new revision work.
        let new_document = Document::from_value(model_json("Model", &new, "feat:a")).unwrap();
        let mut sources = store.source_map(&[new_document.clone()]).unwrap();
        sources.insert(generator::managed_path(&new), changed.clone());
        assert!(new_document.compile_with_sources(&sources).is_ok());
    }

    #[test]
    fn reclaims_only_unreachable_files_and_skips_on_uncertainty() {
        let temp = tempfile::tempdir().unwrap();
        let store = ManagedStore::open(temp.path()).unwrap();
        let kept = store.write(BLADE_SOURCE).unwrap();
        let orphan = store
            .write("function generate(inputs) { const b = cad.box(\"a\", { size: [1,1,1] }); return { outputs: { base: b } }; }")
            .unwrap();
        let model = write_model(temp.path(), "model.cadpad", "Model", &kept, "feat:a");
        // The orphan stays while a draft, undo entry, snapshot or recovery
        // record could still reach it.
        let reachable = reachable([&model]);
        assert!(reachable.contains(&kept));
        let report = reclaim(&store, &reachable).unwrap();
        assert_eq!(report.removed, vec![orphan.clone()]);
        assert_eq!(report.kept, vec![kept.clone()]);
        // Restoring the same bytes later is a normal publish.
        assert_eq!(store.write("function generate(inputs) { const b = cad.box(\"a\", { size: [1,1,1] }); return { outputs: { base: b } }; }").unwrap(), orphan);
        // An unexpected entry makes cleanup skip everything.
        std::fs::write(store.directory().join("notes.txt"), b"hello").unwrap();
        let report = reclaim(&store, &reachable).unwrap();
        assert!(report.removed.is_empty());
        assert_eq!(report.skipped.len(), 1);
        assert!(report.kept.contains(&kept));
    }

    #[test]
    fn reports_missing_and_changed_sidecars_against_the_owning_model() {
        let temp = tempfile::tempdir().unwrap();
        let store = ManagedStore::open(temp.path()).unwrap();
        let digest = store.write(BLADE_SOURCE).unwrap();
        let model = write_model(temp.path(), "rotor.cadpad", "Rotor", &digest, "feat:blade");
        let models = BTreeMap::from([("rotor.cadpad".to_owned(), model.clone())]);
        assert!(diagnose(&store, &models).is_empty());
        let path = temp.path().join(generator::managed_path(&digest));
        std::fs::write(&path, "function generate(inputs) { return { outputs: {} }; }").unwrap();
        let diagnostics = diagnose(&store, &models);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].state, ManagedState::Modified);
        assert_eq!(diagnostics[0].model, "rotor.cadpad");
        assert_eq!(diagnostics[0].part, "part:body");
        assert_eq!(diagnostics[0].feature, "feat:blade");
        assert_eq!(diagnostics[0].safe_action, "restore_or_retry");
        std::fs::remove_file(&path).unwrap();
        let diagnostics = diagnose(&store, &models);
        assert_eq!(diagnostics[0].state, ManagedState::Missing);
        assert_eq!(diagnostics[0].safe_action, "restore_managed_source");
        // A fresh clone rebuilds after local approval once bytes are restored.
        store.write(BLADE_SOURCE).unwrap();
        let sources = store.source_map(&[model.clone()]).unwrap();
        let clone = tempfile::tempdir().unwrap();
        let clone_store = ManagedStore::open(clone.path()).unwrap();
        clone_store.write(BLADE_SOURCE).unwrap();
        let clone_sources = clone_store.source_map(&[model.clone()]).unwrap();
        assert_eq!(clone_sources.len(), 1);
        assert!(model.compile_with_sources(&sources).is_ok());
        let approval = generator::approve_generator(clone.path(), "gen:blade", &generator_for(&digest), &clone_sources).unwrap();
        assert_eq!(approval.source_digest, digest);
        assert!(generator::is_approved(clone.path(), "gen:blade", &generator_for(&digest), &clone_sources));
        assert!(!generator::is_approved(temp.path(), "gen:blade", &generator_for(&digest), &clone_sources));
    }

    fn generator_for(digest: &str) -> Generator {
        Generator {
            api: GENERATOR_API_VERSION,
            source: GeneratorSource::managed(digest),
            inputs: BTreeMap::from([(
                "w".to_owned(),
                GeneratorBinding::Parameter {
                    parameter: "w".to_owned(),
                },
            )]),
            outputs: vec!["base".to_owned()],
            description: None,
        }
    }

    // S05: the archive lane allows the reserved `.cadpad/generators/<64-hex>.js`
    // prefix for generator entries, so this round trip is enabled.
    #[test]
    fn archive_closure_includes_each_required_sidecar_once_and_excludes_orphans() {
        let temp = tempfile::tempdir().unwrap();
        let store = ManagedStore::open(temp.path()).unwrap();
        let digest = store.write(BLADE_SOURCE).unwrap();
        write_model(temp.path(), "first.cadpad", "First", &digest, "feat:a");
        write_model(temp.path(), "second.cadpad", "Second", &digest, "feat:b");
        // An orphan sidecar in the store is never part of a closure.
        let orphan = store
            .write("function generate(inputs) { const b = cad.box(\"orphan\", { size: [1,1,1] }); return { outputs: { base: b } }; }")
            .unwrap();
        let closure = crate::cadpack::resolve_closure_from_folder(temp.path(), "first.cadpad").unwrap();
        let managed: Vec<&str> = closure
            .paths()
            .into_iter()
            .filter(|path| path.starts_with(MANAGED_DIRECTORY))
            .collect();
        assert_eq!(managed, vec![generator::managed_path(&digest).as_str()]);
        assert!(!managed.contains(&generator::managed_path(&orphan).as_str()));
        // Export, inspect and unpack the archive, verifying restored hashes.
        let archives = tempfile::tempdir().unwrap();
        let destination = archives.path().join("rotor.cadpack");
        let report = export_archive(temp.path(), "first.cadpad", &destination).unwrap();
        assert!(
            report
                .entries
                .iter()
                .filter(|entry| entry.path.starts_with(MANAGED_DIRECTORY))
                .count()
                == 1
        );
        let restored = tempfile::tempdir().unwrap();
        let unpacked = unpack_archive(&destination, &restored.path().join("project")).unwrap();
        assert!(unpacked.files.iter().any(|path| path.starts_with(MANAGED_DIRECTORY)));
        let restored_digests = verify_restored(&result_root(&unpacked), &["first.cadpad"]).unwrap();
        assert_eq!(restored_digests, vec![digest.clone()]);
        // Trust never transfers: the restored project needs its own approval.
        let restored_store = ManagedStore::open(&result_root(&unpacked)).unwrap();
        let sources = restored_store
            .source_map(&[super::super::project::read(&result_root(&unpacked).join("first.cadpad")).unwrap()])
            .unwrap();
        assert!(!generator::is_approved(
            &result_root(&unpacked),
            "gen:blade",
            &generator_for(&digest),
            &sources
        ));
        // Changed or missing bytes after unpacking are rejected.
        let restored_path = result_root(&unpacked).join(generator::managed_path(&digest));
        std::fs::write(&restored_path, b"tampered").unwrap();
        assert_eq!(
            verify_managed_directory(&result_root(&unpacked)).unwrap_err().code(),
            "SOURCE_DIGEST_MISMATCH"
        );
        std::fs::remove_file(&restored_path).unwrap();
        let error = verify_restored(&result_root(&unpacked), &["first.cadpad"]).unwrap_err();
        assert_eq!(error.code(), "GENERATOR_SOURCE_MISSING");
    }

    fn result_root(report: &crate::cadpack::UnpackReport) -> PathBuf {
        report.destination.clone()
    }

    #[test]
    fn moves_sharing_and_concurrent_writes_keep_one_immutable_sidecar() {
        let temp = tempfile::tempdir().unwrap();
        let digest = digests(BLADE_SOURCE);
        // Concurrent publishes of identical bytes converge on one file.
        let root = temp.path().to_path_buf();
        let writers: Vec<_> = (0..4)
            .map(|_| {
                let root = root.clone();
                std::thread::spawn(move || {
                    ManagedStore::open(&root).unwrap().write(BLADE_SOURCE).unwrap()
                })
            })
            .collect();
        for writer in writers {
            assert_eq!(writer.join().unwrap(), digest);
        }
        let store = ManagedStore::open(temp.path()).unwrap();
        assert_eq!(store.files().unwrap().len(), 1);
        // Moving the project folder keeps the digest and the verified bytes.
        let moved = tempfile::tempdir().unwrap();
        let destination = moved.path().join("renamed");
        std::fs::create_dir_all(destination.join(MANAGED_DIRECTORY)).unwrap();
        std::fs::copy(
            temp.path().join(generator::managed_path(&digest)),
            destination.join(generator::managed_path(&digest)),
        )
        .unwrap();
        let moved_store = ManagedStore::open(&destination).unwrap();
        assert_eq!(moved_store.read(&digest).unwrap(), BLADE_SOURCE);
        // Editing an independent copy writes a new digest for that copy only.
        let edited = BLADE_SOURCE.replace("[inputs.w, 4, 2]", "[inputs.w, 5, 2]");
        let new_digest = moved_store.write(&edited).unwrap();
        assert_ne!(new_digest, digest);
        assert_eq!(moved_store.files().unwrap().len(), 2);
        assert_eq!(moved_store.read(&digest).unwrap(), BLADE_SOURCE);
        assert_eq!(moved_store.read(&new_digest).unwrap(), edited);
    }
}
