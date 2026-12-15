//! Portable source projects. Root files are editable; revisions are immutable
//! snapshots. Credentials, UI preferences, workers and derived meshes stay out.
use crate::Inputs;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
};

pub const SOURCE_FILE_LIMIT: usize = 4096;
pub const PROJECT_BROWSER_SOURCE: &str = "# Cadpad project browser. Select a part in Explorer.\n";
/// Empty model file written for File → New and Explorer → New Model.
pub const STARTER_SOURCE: &str = "# Describe a part to get started.\n";
pub const GENERATED_ENTRY_HEADER: &str = "# Generated Cadpad entry point.";

mod io;
mod mesh_history;
mod project;

pub use io::*;
pub use mesh_history::*;
pub use project::*;
pub(crate) use io::{
    checked_path, is_missing, list_model_files, list_project_model_tree, model_file_format,
    read_if_present, visit_stl,
};
pub(crate) use mesh_history::{
    MeshEditRecord, MeshEditStep, TOTAL_LIMIT, edited_mesh_path,
    is_generated_project_import, mesh_edit_key, original_model_for_import, project_import_key,
    read_edited_project_mesh, restore_mesh_source, retain_mesh_source,
};
pub(crate) use project::{
    atomic_write, atomic_write_display_buffer, initialize_folder_with, read_history,
    read_project_metadata, read_python_project_excluding, save_project, store_verified_blob,
    stored_asset_relative, unused_entry_name,
};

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

#[cfg(test)]
mod tests;
