//! Which model source an exported STL came from: `.cadpad/exports.json`.
//!
//! The Explorer nests an STL under its source file when a record exists.
//! A missing or corrupt record file means "no links", never an error.
use crate::{Result, portable};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

const FILE: &str = ".cadpad/exports.json";
/// Builder id recorded for a native `.cadpad` source.
pub(crate) const NATIVE_BUILDER: &str = "$native";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ExportRecord {
    /// Project-relative model source path.
    pub source: String,
    /// Builder id, or `$native` for a native model.
    pub builder: String,
    /// Workspace revision that was exported.
    pub revision: String,
    /// SHA-256 of the STL bytes written.
    pub sha256: String,
    /// STL length when written. With `mtime_ms` it avoids rehashing a file
    /// that has not been touched since the export.
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub mtime_ms: u64,
    /// SHA-256 of the source text at export time (lossy UTF-8, as the catalog reads it).
    #[serde(default)]
    pub source_sha256: String,
}

/// What the Explorer needs about one linked STL.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExportLink {
    pub source: String,
    pub builder: String,
    pub stale: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    #[serde(flatten)]
    files: BTreeMap<String, ExportRecord>,
}

fn load(root: &Path) -> BTreeMap<String, ExportRecord> {
    let Ok(path) = portable::checked_path(root, FILE) else {
        return BTreeMap::new();
    };
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Store>(&bytes).ok())
        .map(|store| store.files)
        .unwrap_or_default()
}

fn text_hash(bytes: &[u8]) -> String {
    portable::bytes_hash(String::from_utf8_lossy(bytes).as_bytes())
}

fn mtime_ms(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// The model source a workspace shows: `(project-relative source, builder)`.
/// A STL imported as a model file is not a source of STL exports.
pub(crate) fn model_source(inputs: &crate::Inputs) -> Option<(String, String)> {
    if let Some((entry, builder)) = crate::project_entry::inputs_model_entry(inputs) {
        return (builder != "$file").then_some((entry, builder));
    }
    if crate::native::is_native(inputs) {
        return Some((inputs.entry_point.clone(), NATIVE_BUILDER.to_owned()));
    }
    let source = inputs.files.get(&inputs.entry_point)?;
    (!portable::is_generated_entry(source) && inputs.entry_point.ends_with(".py"))
        .then(|| (inputs.entry_point.clone(), String::new()))
}

/// Record one saved STL. Best effort for callers: ignore the error.
pub(crate) fn record(
    directory: &Path,
    stl_path: &str,
    source: &str,
    builder: &str,
    revision: &str,
) -> Result<()> {
    let root = directory.canonicalize()?;
    let stl = portable::checked_path(&root, stl_path)?;
    let metadata = fs::metadata(&stl)?;
    let sha256 = portable::bytes_hash(&fs::read(&stl)?);
    let source_sha256 = fs::read(portable::checked_path(&root, source)?)
        .map(|bytes| text_hash(&bytes))
        .unwrap_or_default();
    let mut files = load(&root);
    files.insert(
        stl_path.replace('\\', "/"),
        ExportRecord {
            source: source.to_owned(),
            builder: builder.to_owned(),
            revision: revision.to_owned(),
            sha256,
            bytes: metadata.len(),
            mtime_ms: mtime_ms(&metadata),
            source_sha256,
        },
    );
    let bytes = serde_json::to_vec_pretty(&Store { files })?;
    portable::atomic_write(&root, FILE, &bytes)
}

/// Whether the file at `actual` still holds the export of `source` recorded for
/// `stl_path`. Anything the user made, edited or replaced is not.
pub(crate) fn is_own_export(root: &Path, stl_path: &str, actual: &str, source: &str) -> bool {
    let Some(record) = load(root).remove(&stl_path.replace('\\', "/")) else {
        return false;
    };
    record.source == source
        && portable::checked_path(root, actual)
            .ok()
            .and_then(|path| fs::read(path).ok())
            .is_some_and(|bytes| portable::bytes_hash(&bytes) == record.sha256)
}

/// Record every saved path that lies inside `directory` and is an exported
/// STEP or STL exchange file. Provenance links let Explorer group both under
/// their originating model.
pub(crate) fn record_saved(
    directory: &Path,
    saved: &[PathBuf],
    source: &str,
    builder: &str,
    revision: &str,
) {
    let Ok(root) = directory.canonicalize() else {
        return;
    };
    for path in saved {
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        let Ok(relative) = path.strip_prefix(&root) else {
            continue;
        };
        let Some(relative) = relative.to_str() else {
            continue;
        };
        let lower = relative.to_ascii_lowercase();
        if !(lower.ends_with(".stl") || lower.ends_with(".step") || lower.ends_with(".stp")) {
            continue;
        }
        let _ = record(&root, relative, source, builder, revision);
    }
}

impl crate::Core {
    /// Remember which model source `revision` of `workspace` was exported from
    /// for each saved STL inside the workspace's project folder. Never fails:
    /// exports outside the folder, unsaved workspaces, and write errors are ignored.
    pub async fn record_project_exports(
        &self,
        workspace: &str,
        revision: &str,
        saved: Vec<PathBuf>,
    ) {
        if saved.is_empty() {
            return;
        }
        let Ok(directory) = self.project_directory(workspace).await else {
            return;
        };
        let source = {
            let Ok(all) = self.workspace_metadata(workspace).await else {
                return;
            };
            let stored = &all[workspace].stored;
            match stored.revisions.load(revision).await {
                Ok(loaded) => model_source(&loaded.inputs),
                Err(_) => None,
            }
        };
        let Some((source, builder)) = source else {
            return;
        };
        let revision = revision.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            record_saved(&directory, &saved, &source, &builder, &revision)
        })
        .await;
    }
}

/// Links for the STL files in `models`. `sources` maps project path to the
/// source text the catalog just read; a record whose source is gone is dropped.
///
/// Stale means the source text hash differs from the one recorded at export,
/// or the STL no longer matches the recorded sha256. The STL is only rehashed
/// when its length or modification time changed since the export.
pub(crate) fn links(
    directory: &Path,
    models: &[String],
    sources: &BTreeMap<String, String>,
) -> BTreeMap<String, ExportLink> {
    let Ok(root) = directory.canonicalize() else {
        return BTreeMap::new();
    };
    let records = load(&root);
    let mut links = BTreeMap::new();
    for path in models {
        let Some(record) = records.get(path) else {
            continue;
        };
        let Some(text) = sources.get(&record.source) else {
            continue;
        };
        let source_changed = !record.source_sha256.is_empty()
            && portable::bytes_hash(text.as_bytes()) != record.source_sha256;
        let stl_changed = portable::checked_path(&root, path)
            .ok()
            .is_none_or(|stl| match fs::metadata(&stl) {
                Ok(metadata)
                    if metadata.len() == record.bytes && mtime_ms(&metadata) == record.mtime_ms =>
                {
                    false
                }
                Ok(_) => fs::read(&stl)
                    .map(|bytes| portable::bytes_hash(&bytes) != record.sha256)
                    .unwrap_or(true),
                Err(_) => true,
            });
        links.insert(
            path.clone(),
            ExportLink {
                source: record.source.clone(),
                builder: record.builder.clone(),
                stale: source_changed || stl_changed,
            },
        );
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_link_and_detects_staleness() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("model.py"), "show(1)\n").unwrap();
        fs::write(root.join("part.stl"), b"solid x\nendsolid x\n").unwrap();
        let sources = BTreeMap::from([("model.py".to_owned(), "show(1)\n".to_owned())]);
        let models = vec!["part.stl".to_owned(), "other.stl".to_owned()];
        assert!(links(root, &models, &sources).is_empty());

        record(root, "part.stl", "model.py", "body", "r1").unwrap();
        let found = links(root, &models, &sources);
        assert_eq!(found.len(), 1);
        let link = &found["part.stl"];
        assert_eq!((link.source.as_str(), link.builder.as_str()), ("model.py", "body"));
        assert!(!link.stale);

        // Source edited.
        let edited = BTreeMap::from([("model.py".to_owned(), "show(2)\n".to_owned())]);
        assert!(links(root, &models, &edited)["part.stl"].stale);
        // STL overwritten with other bytes of the same length.
        fs::write(root.join("part.stl"), b"solid y\nendsolid y\n").unwrap();
        // Both writes can fall into one millisecond, which looks unchanged.
        fs::File::options()
            .write(true)
            .open(root.join("part.stl"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(2))
            .unwrap();
        assert!(links(root, &models, &sources)["part.stl"].stale);
        // Source removed: no link.
        assert!(links(root, &models, &BTreeMap::new()).is_empty());
        // Corrupt record file: no links, no error.
        fs::write(root.join(".cadpad/exports.json"), b"{not json").unwrap();
        assert!(links(root, &models, &sources).is_empty());
        // Recording over a corrupt file recovers.
        record(root, "part.stl", "model.py", "$native", "r2").unwrap();
        assert!(!links(root, &models, &sources)["part.stl"].stale);
    }

    #[test]
    fn record_saved_ignores_outside_and_non_exchange_files() {
        let project = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        fs::write(project.path().join("m.cadpad"), "x").unwrap();
        fs::write(project.path().join("a.stl"), b"a").unwrap();
        fs::write(project.path().join("a.step"), b"a").unwrap();
        fs::write(project.path().join("notes.txt"), b"a").unwrap();
        fs::write(elsewhere.path().join("b.stl"), b"b").unwrap();
        record_saved(
            project.path(),
            &[
                project.path().join("a.stl"),
                project.path().join("a.step"),
                project.path().join("notes.txt"),
                elsewhere.path().join("b.stl"),
            ],
            "m.cadpad",
            NATIVE_BUILDER,
            "r",
        );
        let stored = load(&project.path().canonicalize().unwrap());
        assert_eq!(stored.keys().collect::<Vec<_>>(), ["a.step", "a.stl"]);
    }
}
