//! STEP files in placements: a STEP file is placed like an STL, through a
//! tessellation of the whole file in its own frame (millimetres).
//!
//! The mate solver works on meshes, and the geometry source is synchronous,
//! so the tessellation is made ahead of use, here, by building the file in a
//! private model view and exporting it as STL with the export tool's fixed
//! meshing settings. It is kept in the app's data folder (never in the
//! project) as `<fingerprint>.stl`, keyed by the STEP file's content, so it
//! is made once per file version and never goes stale.
use super::world::shared_source;
use crate::placements::{FileFeatureSource, current_files, is_step_path, tessellation_path};
use crate::{Core, Error, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl Core {
    /// Where STEP tessellations are kept.
    pub(crate) fn tessellation_dir(&self) -> PathBuf {
        self.root.join("tessellations")
    }

    /// The project folder's shared geometry source, able to read STEP files
    /// through their tessellations.
    pub(crate) fn placement_source(&self, directory: &Path) -> Arc<FileFeatureSource> {
        let source = shared_source(directory);
        source.use_tessellations(self.tessellation_dir());
        source
    }

    /// Make sure every STEP file in `entries` has a tessellation, building
    /// and exporting the ones that have none. STL files and files that are
    /// not in the project are skipped. Returns why a STEP file could not be
    /// tessellated, per file; those files then have no geometry and the
    /// placement tools say so.
    pub(crate) async fn ensure_step_tessellations(
        &self,
        workspace: &str,
        actor: &str,
        entries: &[String],
    ) -> Result<Vec<(String, String)>> {
        let steps: Vec<&String> = entries.iter().filter(|e| is_step_path(e)).collect();
        if steps.is_empty() {
            return Ok(Vec::new());
        }
        let project = self.requirement_owner(workspace).await?;
        let directory = self.project_directory(&project).await?;
        let dir = directory.clone();
        let files = tokio::task::spawn_blocking(move || current_files(&dir))
            .await
            .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))??;
        let target = self.tessellation_dir();
        let mut failures = Vec::new();
        for entry in steps {
            let Some(fingerprint) = files.get(entry.as_str()) else {
                continue;
            };
            let path = tessellation_path(&target, fingerprint);
            if tokio::fs::try_exists(&path).await.unwrap_or(false) {
                continue;
            }
            match self.tessellate_step(&project, actor, entry).await {
                Ok(stl) => {
                    tokio::fs::create_dir_all(&target).await?;
                    // Write then rename, so a reader never sees half a file.
                    let partial = target.join(format!("{fingerprint}.{}.partial", crate::id()));
                    tokio::fs::write(&partial, &stl).await?;
                    tokio::fs::rename(&partial, &path).await?;
                }
                Err(e) => failures.push((entry.clone(), e)),
            }
        }
        Ok(failures)
    }

    /// Build `entry` (a STEP file of `project`) in a private view and export
    /// it as binary STL.
    async fn tessellate_step(
        &self,
        project: &str,
        actor: &str,
        entry: &str,
    ) -> std::result::Result<Vec<u8>, String> {
        let revision = {
            let all = self
                .workspace_metadata(project)
                .await
                .map_err(|e| e.to_string())?;
            all[project].stored.current.clone()
        };
        let model = crate::requirements::ir::ModelRef {
            entry: entry.to_string(),
            builder: "$file".to_string(),
        };
        let (view, job) = self
            .open_requirement_model(
                project,
                &revision,
                entry,
                "$file",
                actor,
                None,
                &Default::default(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let result = async {
            let (built, _) = self.read_built_view(&view, &job.id, &model).await?;
            let reply = self
                .query_as_actor(
                    actor,
                    &built.workspace,
                    &built.revision,
                    "export",
                    serde_json::json!({
                        "workspace_id": built.workspace,
                        "revision": built.revision,
                        "format": "stl",
                    }),
                )
                .await
                .map_err(|e| format!("exporting {entry} as STL failed: {e}"))?;
            let reply: crate::artifacts::ExportReply =
                serde_json::from_value(reply).map_err(|e| e.to_string())?;
            self.read_artifact(&built.workspace, &built.revision, &reply.handle)
                .await
                .map_err(|e| e.to_string())
        }
        .await;
        let _ = self.forget_workspace(&view).await;
        result
    }
}
