use super::*;
use crate::{Error, Inputs, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::Path,
};

pub fn is_starter_source(source: &str) -> bool {
    source.trim() == STARTER_SOURCE.trim()
}
/// Folder projects keep generated entry points under `.cadpad/entries/` so
/// they do not clutter the user's source tree. Revisions still key them by
/// their plain file name, so builds, fingerprints and history are unchanged.
pub(super) const ENTRIES_DIRECTORY: &str = "entries";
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

pub(super) const MODEL_FILE_COMMENT: &str = "# Project model file: ";

/// Project path named by a generated model-file entry, when that path is not
/// already a managed asset under `assets/`.
pub(super) fn imported_project_model(source: &str) -> Option<String> {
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

pub(super) fn original_import_is_present(root: &Path, inputs: &Inputs, asset: &str) -> bool {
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
    /// The native feature's regions: the picks the step acted on, under their
    /// `face:{index}` or `edge:{index}` aliases, each with the geometric
    /// signature measured when the step ran. Manifest-only, like `delta`:
    /// nothing reads it to apply an edit, so it never changes a fingerprint.
    /// Records written before it existed get it from `operations` on load.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<crate::mesh_ops::features::MeshRegionReference>,
}

pub(super) const MESH_STEP_LIMIT: usize = 256;
pub(super) const REPLACE_ORIGINAL: &str = "replace_original";
pub(crate) const BUILDER_MERGE: &str = "builder_merge";

pub(super) fn now_ms() -> u64 {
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
            regions: crate::mesh_ops::features::regions_of_operations(&self.operations),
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
        self.push_step_picked(kind, operations, input_digest, output_digest, &[]);
    }

    /// Append one edit together with the picks it was staged from. `picks` is
    /// aligned with the step's operations; the alias and signature of each pick
    /// are persisted on that operation's own region.
    pub(crate) fn push_step_picked(
        &mut self,
        kind: &str,
        operations: Value,
        input_digest: &str,
        output_digest: &str,
        picks: &[Option<crate::mesh_ops::features::MeshPick>],
    ) {
        self.ensure_steps();
        let regions = crate::mesh_ops::features::regions_with_picks(&operations, picks);
        self.steps.push(MeshEditStep {
            kind: kind.into(),
            operations: operations.clone(),
            input_digest: input_digest.to_owned(),
            output_digest: output_digest.to_owned(),
            at_ms: now_ms(),
            delta: None,
            regions,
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
            // Two edits merged into one: neither step's picks describe it, so
            // the merged step keeps no region to remap from.
            first.regions = Vec::new();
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
                && step.regions.len() <= 64
                && step.regions.iter().all(|region| {
                    region
                        .alias
                        .as_ref()
                        .is_none_or(|alias| crate::mesh_ops::features::valid_alias(alias))
                })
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
        let anchor = self.steps.iter().rposition(|step| {
            step.kind == REPLACE_ORIGINAL || Self::rebased_source(step).is_some()
        });
        match anchor {
            Some(index) => match Self::rebased_source(&self.steps[index]) {
                Some(source) => source == self.source_digest,
                None => self.steps[index].output_digest == self.source_digest,
            },
            None => self.steps[0].input_digest == self.source_digest,
        }
    }
}

/// Migrate records read from a manifest: strip manifest-only delta paths, give
/// any record with no log, or a log that does not chain, one `legacy` step, and
/// give every step the native feature regions its operations name. Migration
/// only reads: no step is added, removed or re-ordered, and neither digest nor
/// the mesh bytes change, so an edit is never applied twice by it.
pub(super) fn migrate_mesh_edits(
    edits: &BTreeMap<String, MeshEditRecord>,
) -> BTreeMap<String, MeshEditRecord> {
    edits
        .iter()
        .map(|(asset, record)| {
            let mut record = record.clone();
            for step in &mut record.steps {
                step.delta = None;
                // Records written before regions were persisted get them from
                // the operations they already hold. Aliases are not recoverable
                // from a legacy step, and are not invented here.
                if step.regions.is_empty() {
                    step.regions = crate::mesh_ops::features::regions_of_operations(&step.operations);
                }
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
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Invalid edited STL record",
        ));
    }
    let bytes = read_bounded(
        &checked_path(root, &edited_mesh_path(&record.mesh_digest))?,
        ASSET_LIMIT,
    )?;
    if bytes_hash(&bytes) != record.mesh_digest {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "Saved edited STL is missing or changed",
        ));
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
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Invalid retained STL digest",
        ));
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

