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
use crate::placements::{
    DerivedModel, FileFeatureSource, NamedFaceAnchor, current_files, is_step_path, split_code_key,
    tessellation_names_path, tessellation_path,
};
use crate::requirements::dispatch::ModelView;
use crate::requirements::ir::ModelRef;
use crate::{Core, Error, Result};
use std::collections::BTreeMap;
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

    /// Make sure every STEP file and code model in `entries` (placement
    /// paths: a file path, or `entry#builder` for a code model) has a
    /// tessellation, building and exporting the ones that have none. A code
    /// model is built from the sources on disk, like every requirement
    /// model, and tessellated again when those inputs changed since its last
    /// tessellation; its fingerprint is that of the new STL, so
    /// placements see a changed model exactly when its geometry changed.
    /// STL files and files that are not in the project are skipped. Returns
    /// why a model could not be tessellated, per entry; those models then
    /// have no geometry and the placement tools say so.
    pub(crate) async fn ensure_tessellations(
        &self,
        workspace: &str,
        actor: &str,
        entries: &[String],
    ) -> Result<Vec<(String, String)>> {
        self.ensure_tessellations_with(workspace, actor, entries, &BTreeMap::new())
            .await
    }

    /// [`Self::ensure_tessellations`], exporting from `built` views where
    /// one is given instead of building the model again. A view in `built`
    /// must be built from the project's sources on disk (no unsaved edits),
    /// at the current revision. Missing tessellations are made concurrently.
    pub(crate) async fn ensure_tessellations_with(
        &self,
        workspace: &str,
        actor: &str,
        entries: &[String],
        built: &BTreeMap<ModelRef, ModelView>,
    ) -> Result<Vec<(String, String)>> {
        let steps: Vec<&String> = entries.iter().filter(|e| is_step_path(e)).collect();
        let mut codes: Vec<&String> = entries
            .iter()
            .filter(|e| split_code_key(e).is_some())
            .collect();
        codes.sort();
        codes.dedup();
        if steps.is_empty() && codes.is_empty() {
            return Ok(Vec::new());
        }
        let project = self.requirement_owner(workspace).await?;
        let directory = self.project_directory(&project).await?;
        let target = self.tessellation_dir();
        let source = self.placement_source(&directory);
        // What is missing, and how its tessellation is keyed once made.
        let mut missing: Vec<(String, ModelRef, Keyed)> = Vec::new();
        if !steps.is_empty() {
            let dir = directory.clone();
            let files = tokio::task::spawn_blocking(move || current_files(&dir))
                .await
                .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))??;
            for entry in steps {
                let Some(fingerprint) = files.get(entry.as_str()) else {
                    continue;
                };
                let path = tessellation_path(&target, fingerprint);
                if tokio::fs::try_exists(&path).await.unwrap_or(false) {
                    continue;
                }
                let model = ModelRef {
                    entry: entry.to_string(),
                    builder: "$file".to_string(),
                };
                missing.push((entry.clone(), model, Keyed::File(fingerprint.clone())));
            }
        }
        if !codes.is_empty() {
            let dir = directory.clone();
            let sources = tokio::task::spawn_blocking(move || {
                crate::portable::read_project_metadata(&dir).map(|l| l.fingerprint)
            })
            .await
            .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))??;
            for key in codes {
                let (entry, builder) = split_code_key(key).expect("filtered above");
                if let Some(known) = source.derived(key)
                    && known.sources == sources
                    && tokio::fs::try_exists(tessellation_path(&target, &known.fingerprint))
                        .await
                        .unwrap_or(false)
                {
                    continue;
                }
                let model = ModelRef {
                    entry: entry.to_string(),
                    builder: builder.to_string(),
                };
                missing.push((key.clone(), model, Keyed::Sources(sources.clone())));
            }
        }
        let mut pending = tokio::task::JoinSet::new();
        for (key, model, keyed) in missing {
            let core = self.clone();
            let (project, actor) = (project.clone(), actor.to_owned());
            let view = built.get(&model).cloned();
            pending.spawn(async move {
                let want_names = matches!(keyed, Keyed::Sources(_));
                let out = match &view {
                    Some(view) => {
                        core.export_view_stl_with_names(&actor, view, &model.entry, want_names)
                            .await
                    }
                    None => {
                        core.tessellate_model(&project, &actor, &model, want_names)
                            .await
                    }
                };
                (key, keyed, out)
            });
        }
        let mut failures = Vec::new();
        while let Some(joined) = pending.join_next().await {
            let (key, keyed, out) =
                joined.map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))?;
            let (stl, anchors) = match out {
                Ok(pair) => pair,
                Err(e) => {
                    failures.push((key, e));
                    continue;
                }
            };
            match keyed {
                Keyed::File(fingerprint) => write_tessellation(&target, &fingerprint, &stl).await?,
                Keyed::Sources(sources) => {
                    let fingerprint = crate::portable::bytes_hash(&stl);
                    write_tessellation(&target, &fingerprint, &stl).await?;
                    if !anchors.is_empty() {
                        let _ = write_tessellation_names(&target, &fingerprint, &anchors).await;
                    }
                    let source = source.clone();
                    tokio::task::spawn_blocking(move || {
                        source.record_derived(
                            &key,
                            DerivedModel {
                                sources,
                                fingerprint,
                            },
                        )
                    })
                    .await
                    .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))??;
                }
            }
        }
        failures.sort();
        Ok(failures)
    }

    async fn current_revision(&self, project: &str) -> Result<String> {
        let all = self.workspace_metadata(project).await?;
        Ok(all[project].stored.current.clone())
    }

    /// Build `model` (a STEP file, or a code model's builder, of `project`)
    /// at the current revision in a private view and export it as binary
    /// STL with the export tool's fixed meshing settings.
    async fn tessellate_model(
        &self,
        project: &str,
        actor: &str,
        model: &ModelRef,
        want_names: bool,
    ) -> std::result::Result<(Vec<u8>, Vec<NamedFaceAnchor>), String> {
        let revision = self
            .current_revision(project)
            .await
            .map_err(|e| e.to_string())?;
        let entry = model.entry.as_str();
        let (view, job) = self
            .open_requirement_model(
                project,
                &revision,
                entry,
                &model.builder,
                actor,
                None,
                &Default::default(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let result = async {
            let (built, _) = self.read_built_view(&view, &job.id, model).await?;
            self.export_view_stl_with_names(actor, &built, entry, want_names)
                .await
        }
        .await;
        let _ = self.forget_workspace(&view).await;
        result
    }

    /// Export a built view as binary STL, and (for code models) collect
    /// explicit `features=` and non-positional `history_names.py` face anchors.
    async fn export_view_stl_with_names(
        &self,
        actor: &str,
        built: &ModelView,
        entry: &str,
        want_names: bool,
    ) -> std::result::Result<(Vec<u8>, Vec<NamedFaceAnchor>), String> {
        let stl = self.export_view_stl(actor, built, entry).await?;
        let anchors = if want_names {
            self.collect_code_face_anchors(actor, built).await
        } else {
            Vec::new()
        };
        Ok((stl, anchors))
    }

    /// Collect explicit (`features=`) and non-positional history names for
    /// faces of a built code-model view, measured from its display mesh.
    async fn collect_code_face_anchors(
        &self,
        actor: &str,
        built: &ModelView,
    ) -> Vec<NamedFaceAnchor> {
        let model = {
            let Ok(workspaces) = self.workspace(&built.workspace).await else {
                return Vec::new();
            };
            let Some(ws) = workspaces.get(&built.workspace) else {
                return Vec::new();
            };
            ws.stored.current_revision().model.clone()
        };
        let Some(parts) = model["parts"].as_array() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for part in parts {
            let Some(instance_id) = part["instance_id"].as_str() else {
                continue;
            };
            let mesh = &part["mesh"];
            let Some(face_ids) = mesh["face_ids"].as_array() else {
                continue;
            };
            let face_ids: Vec<String> = face_ids
                .iter()
                .map(|v| v.as_str().unwrap_or_default().to_owned())
                .collect();
            if face_ids.is_empty() {
                continue;
            }
            // 1. Explicit `features=` names published directly on the part.
            let mut names_by_face: BTreeMap<String, Vec<String>> = BTreeMap::new();
            if let Some(features) = part["features"].as_object() {
                for (feat_name, entities) in features {
                    let Some(list) = entities.as_array() else {
                        continue;
                    };
                    let tag = format!("explicit:{instance_id}:{feat_name}");
                    for e in list {
                        if let Some(eid) = e.as_str()
                            && eid.starts_with("face:")
                        {
                            let slot = names_by_face.entry(eid.to_owned()).or_default();
                            if !slot.contains(&tag) {
                                slot.push(tag.clone());
                            }
                        }
                    }
                }
            }
            // 2. Non-positional history names (from `history_names.py`) via inspect.
            if face_ids.len() <= 96 {
                let entities: Vec<serde_json::Value> = face_ids
                    .iter()
                    .map(|eid| {
                        serde_json::json!({
                            "revision": built.revision,
                            "instance_id": instance_id,
                            "entity_id": eid,
                        })
                    })
                    .collect();
                if let Ok(reply) = self
                    .query_as_actor(
                        actor,
                        &built.workspace,
                        &built.revision,
                        "inspect",
                        serde_json::json!({ "entities": entities, "history_names": true }),
                    )
                    .await
                    && let Some(inspected) = reply["entities"].as_array()
                {
                    for item in inspected {
                        let Some(eid) = item["entity_id"].as_str() else {
                            continue;
                        };
                        let Some(refs) = item["history_references"].as_array() else {
                            continue;
                        };
                        for hr in refs {
                            if hr["positional"].as_bool().unwrap_or(false) {
                                continue;
                            }
                            if let Some(name) = hr["name"].as_str() {
                                let tag = format!("history:{instance_id}:{name}");
                                let slot = names_by_face.entry(eid.to_owned()).or_default();
                                if !slot.contains(&tag) {
                                    slot.push(tag);
                                }
                            }
                        }
                    }
                }
            }
            if names_by_face.is_empty() {
                continue;
            }
            let handle = |name: &str| mesh["buffers"][name]["handle"].as_str();
            let read = |name: &'static str| async move {
                self.read_artifact(&built.workspace, &built.revision, handle(name)?)
                    .await
                    .ok()
            };
            let (vertices, triangles, per_face) = tokio::join!(
                read("vertices"),
                read("triangles"),
                read("triangles_per_face")
            );
            let (Some(v), Some(t), Some(c)) = (vertices, triangles, per_face) else {
                continue;
            };
            let at = part["position"].as_array();
            let coord = |i: usize| {
                at.and_then(|a| a.get(i))
                    .and_then(|val| val.as_f64())
                    .unwrap_or(0.0)
            };
            let offset = glam::DVec3::new(coord(0), coord(1), coord(2));
            for (eid, mut names) in names_by_face {
                names.sort();
                names.dedup();
                if let Ok(probe) =
                    crate::display_probe::probe_from_buffers(&v, &t, &c, &face_ids, &eid, offset)
                {
                    out.push(NamedFaceAnchor {
                        names,
                        point: probe.point.to_array(),
                        normal: probe.normal.map(|n| n.to_array()),
                        radius: probe.radius,
                        planar: probe.planar,
                    });
                }
            }
        }
        out
    }

    /// Export a built view as binary STL with the export tool's fixed
    /// meshing settings.
    async fn export_view_stl(
        &self,
        actor: &str,
        built: &ModelView,
        entry: &str,
    ) -> std::result::Result<Vec<u8>, String> {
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
}

/// How a new tessellation is recorded: under a model file's content
/// fingerprint, or as a code model's derived file for the project inputs it
/// was built from.
enum Keyed {
    File(String),
    Sources(String),
}

/// Write a tessellation under its fingerprint: write then rename, so a
/// reader never sees half a file.
async fn write_tessellation(target: &Path, fingerprint: &str, stl: &[u8]) -> Result<()> {
    tokio::fs::create_dir_all(target).await?;
    let partial = target.join(format!("{fingerprint}.{}.partial", crate::id()));
    tokio::fs::write(&partial, stl).await?;
    crate::platform::rename_async(&partial, tessellation_path(target, fingerprint)).await?;
    Ok(())
}

async fn write_tessellation_names(
    target: &Path,
    fingerprint: &str,
    anchors: &[NamedFaceAnchor],
) -> Result<()> {
    tokio::fs::create_dir_all(target).await?;
    let bytes = serde_json::to_vec(anchors)?;
    let partial = target.join(format!("{fingerprint}.{}.names.partial", crate::id()));
    tokio::fs::write(&partial, &bytes).await?;
    crate::platform::rename_async(&partial, tessellation_names_path(target, fingerprint)).await?;
    Ok(())
}
