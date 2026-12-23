//! Save/Open and explicit filesystem reload, independent of window components.
use crate::{Core, Draft, Error, Inputs, Result, StoredWorkspace, Workspace, hash, id, portable};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpenedProject {
    pub workspace_id: String,
    pub base_revision: String,
    pub draft: Draft,
}

async fn blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| Error::domain("IO_ERROR", error.to_string()))?
}

/// Directory holding `.cadpad/generator-approvals.json`: the bound project
/// folder when saved, otherwise the persisted workspace storage directory.
pub(crate) fn approval_directory(
    root: &Path,
    project_directory: Option<&Path>,
    workspace_id: &str,
) -> PathBuf {
    project_directory
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.join("workspaces").join(workspace_id))
}

const GENERATOR_EFFECTS: &str =
    "Running this feature's internal logic regenerates its declared outputs.";
const GENERATOR_ORIGIN: &str =
    "This feature's procedural logic is managed by Cadpad for this project.";

/// Refuse a native build until every active generator feature has a local
/// approval matching its source digest, API and runtime pin.
pub(crate) fn require_native_generator_approval(inputs: &Inputs, directory: &Path) -> Result<()> {
    let Some(mut document) = crate::native::project::document_from_inputs(inputs)? else {
        return Ok(());
    };
    crate::native::project::apply_overrides(&mut document, &inputs.parameters)?;
    for part in &document.parts {
        for feature in &part.features {
            if feature.kind != "generator" || feature.suppressed {
                continue;
            }
            let Some(generator_id) = feature.params.get("generator").and_then(Value::as_str) else {
                continue;
            };
            let Some(generator) = document.generators.get(generator_id) else {
                continue;
            };
            if let Err(error) = crate::native::generator::require_approval(
                directory,
                generator_id,
                generator,
                &inputs.files,
            ) {
                let mut details = match &error {
                    Error::Domain { details, .. } if details.is_object() => details.clone(),
                    _ => json!({}),
                };
                if let Some(object) = details.as_object_mut() {
                    object
                        .entry("feature".to_string())
                        .or_insert_with(|| json!(feature.id));
                    object
                        .entry("part".to_string())
                        .or_insert_with(|| json!(part.id));
                    object
                        .entry("effects".to_string())
                        .or_insert_with(|| json!(GENERATOR_EFFECTS));
                    object
                        .entry("origin".to_string())
                        .or_insert_with(|| json!(GENERATOR_ORIGIN));
                }
                return Err(error.with_details(details));
            }
        }
    }
    Ok(())
}

/// Record in `directory` the approvals that `source` already holds for every
/// active generator in `inputs`. Fails, recording nothing, when `source` lacks
/// one, so this never grants an approval the project does not have.
pub(crate) fn copy_native_generator_approvals(
    inputs: &Inputs,
    source: &Path,
    directory: &Path,
) -> Result<()> {
    require_native_generator_approval(inputs, source)?;
    let Some(mut document) = crate::native::project::document_from_inputs(inputs)? else {
        return Ok(());
    };
    crate::native::project::apply_overrides(&mut document, &inputs.parameters)?;
    for feature in document.parts.iter().flat_map(|part| &part.features) {
        if feature.kind != "generator" || feature.suppressed {
            continue;
        }
        let Some(generator_id) = feature.params.get("generator").and_then(Value::as_str) else {
            continue;
        };
        if let Some(generator) = document.generators.get(generator_id) {
            crate::native::generator::approve_generator(
                directory,
                generator_id,
                generator,
                &inputs.files,
            )?;
        }
    }
    Ok(())
}

fn safe_import_name(name: &str, fallback: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(fallback);
    let cleaned: String = base
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').to_string();
    if cleaned.is_empty() || cleaned.starts_with('-') {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn import_digest_prefix(digest: &str) -> &str {
    &digest[..digest.len().min(12)]
}
impl Core {
    pub(crate) async fn load_portable(&self, directory: PathBuf) -> Result<portable::Loaded> {
        let mut loaded = blocking(move || portable::read_project(&directory)).await?;
        self.publish_portable_assets(&mut loaded).await?;
        Ok(loaded)
    }
    pub(crate) async fn publish_portable_assets(
        &self,
        loaded: &mut portable::Loaded,
    ) -> Result<()> {
        let blobs = std::mem::take(&mut loaded.blobs);
        let directory = self.root.join("blobs");
        blocking(move || portable::store_blobs(&directory, &blobs)).await
    }
    pub(crate) fn input_draft(inputs: Inputs, base: &str, actor: &str) -> Draft {
        Draft {
            id: id(),
            base_revision: base.into(),
            source_hashes: inputs
                .files
                .iter()
                .map(|(path, source)| (path.clone(), hash(source)))
                .collect(),
            inputs,
            actor: actor.into(),
            external_fingerprint: None,
            restore_revision: None,
            fresh_build: false,
            display_optional: false,
        }
    }
    /// Opening stages source; execution is an explicit subsequent build command.
    pub async fn open_project(&self, directory: PathBuf, actor: &str) -> Result<OpenedProject> {
        let _publication = self.blob_publication.read().await;
        let directory = tokio::fs::canonicalize(directory).await?;
        let manifest_directory = directory.clone();
        let manifest = blocking(move || portable::read_manifest(&manifest_directory)).await?;
        let metadata = portable::metadata_directory(&directory)?;
        let stored_manifest = manifest.clone();
        let requirements = blocking(move || {
            crate::requirements::catalog::load(
                &metadata,
                crate::requirements::catalog::Stored::of(&stored_manifest),
            )
        })
        .await?;
        let history_directory = directory.clone();
        let blob_directory = self.root.join("blobs");
        let history =
            blocking(move || portable::read_history(&history_directory, &blob_directory)).await?;
        let revisions = history;
        let recordings_directory = portable::metadata_directory(&directory)?;
        let recordings_manifest = manifest.clone();
        let (history, imported) = blocking(move || {
            let imported = crate::portable_recordings::load(
                &recordings_directory,
                &recordings_manifest,
                &revisions,
            )?;
            Ok((revisions, imported))
        })
        .await?;
        let mut revisions = history;
        revisions.append(imported.revisions.clone());
        let recording_fingerprint = crate::playback::metadata_fingerprint(&imported.recordings)?;
        let blob_directory = self.root.join("blobs");
        let recording_blobs = imported.blobs;
        blocking(move || portable::store_blobs(&blob_directory, &recording_blobs)).await?;
        let workspace_id = id();
        let (base_revision, inputs, disk_baseline, external_fingerprint) =
            if manifest.saved_revision.is_empty() {
                let loaded = self.load_portable(directory.clone()).await?;
                let base = revisions
                    .headers()
                    .find(|(_, summary)| summary.input_fingerprint == loaded.fingerprint)
                    .map(|(id, _)| id.clone())
                    .unwrap_or_else(id);
                let opened_inputs = loaded.inputs.clone();
                if !revisions.contains_key(&base) {
                    revisions.insert(
                        base.clone(),
                        crate::Revision {
                            id: base.clone(),
                            parent: None,
                            inputs: opened_inputs.clone(),
                            model: json!({"parts":[]}),
                            actor: actor.into(),
                            restored_from: None,
                        },
                    );
                }
                /* baseline source is loaded from the folder, not from project revisions */
                (
                    base,
                    opened_inputs,
                    loaded.fingerprint.clone(),
                    Some(loaded.fingerprint),
                )
            } else {
                let baseline = revisions.load(&manifest.saved_revision).await?;
                let fingerprint = portable::fingerprint(&baseline.inputs)?;
                // Editable root files may be half-written or invalid. They never
                // prevent reconstruction of the immutable successful checkpoint.
                // The independent external-change scan reports their diagnostics.
                (
                    baseline.id.clone(),
                    baseline.inputs.clone(),
                    fingerprint,
                    None,
                )
            };
        let mut draft = Self::input_draft(inputs, &base_revision, actor);
        draft.source_hashes = revisions
            .header(&base_revision)
            .unwrap()
            .source_hashes
            .iter()
            .map(|(name, hash)| (name.clone(), hash.clone()))
            .collect();
        draft.external_fingerprint = external_fingerprint;
        let stored = StoredWorkspace {
            ephemeral: false,
            model_parent: None,
            model_source_revision: None,
            native_entry: None,
            geometry_cache: Value::Null,
            requirements: requirements.clone(),
            job_snapshots: crate::Snapshots::default(),
            recordings: imported.recordings,
            recording_imports: imported.imports,
            schema_version: 1,
            id: workspace_id.clone(),
            current: base_revision.clone(),
            revisions: revisions.into(),
            drafts: BTreeMap::from([(draft.id.clone(), draft.clone())]).into(),
            jobs: BTreeMap::new(),
            title: directory
                .file_name()
                .map(|name| name.to_string_lossy().to_string()),
            project: Some(portable::Binding {
                directory,
                fingerprint: disk_baseline,
                saved_revision: base_revision.clone(),
                requirements: manifest.requirements_digest(),
                recordings: manifest.recordings,
                recording_fingerprint,
                requirements_fingerprint: crate::requirements::catalog::catalog_fingerprint(
                    &requirements,
                )?,
            }),
        };
        self.persist(&stored).await?;
        self.workspaces.lock().await.insert(
            workspace_id.clone(),
            Workspace {
                archived: None,
                memory: std::sync::Arc::new(()),
                saved_pose: None,
                display_epoch: std::sync::Arc::new(id()),
                recovery: std::sync::Arc::new(tokio::sync::Mutex::new(())),
                motion: None,
                stored,
                worker: None,
                worker_binary: None,
                worker_last_used: 0,
                cancellation: HashMap::new(),
                recovery_drifted: std::collections::HashSet::new(),
            },
        );
        Ok(OpenedProject {
            workspace_id,
            base_revision,
            draft,
        })
    }
    /// The destination comes from the local file dialog/transport authorization,
    /// never from generated modeling code. Existing unbound folders aren't overwritten.
    pub async fn save_project(
        &self,
        workspace_id: &str,
        expected: &str,
        destination: Option<PathBuf>,
    ) -> Result<portable::Binding> {
        self.save_project_layout(workspace_id, expected, destination, false)
            .await
    }
    /// Desktop saves use ordinary folders with .cadpad configuration. Existing
    /// legacy bindings keep their format until explicitly saved to a new folder.
    pub async fn save_project_folder(
        &self,
        workspace_id: &str,
        expected: &str,
        destination: Option<PathBuf>,
    ) -> Result<portable::Binding> {
        self.save_project_layout(workspace_id, expected, destination, true)
            .await
    }
    async fn save_project_layout(
        &self,
        workspace_id: &str,
        expected: &str,
        destination: Option<PathBuf>,
        folder: bool,
    ) -> Result<portable::Binding> {
        // A native model view saves only its own file. Writing the whole project
        // from a view would put back stale copies of files other views saved.
        if destination.is_none() && self.is_native_view(workspace_id).await? {
            {
                let all = self.workspace(workspace_id).await?;
                if all.get(workspace_id).map(|ws| ws.stored.current.as_str()) != Some(expected) {
                    return Err(Error::domain(
                        "REVISION_CONFLICT",
                        "Save revision is no longer current",
                    ));
                }
            }
            self.save_native_view(workspace_id).await?;
            let all = self.workspace(workspace_id).await?;
            return all
                .get(workspace_id)
                .and_then(|ws| ws.stored.project.clone())
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"));
        }
        let _save = self.project_saves.lock().await;
        let _memory = self.pin_workspace(workspace_id).await?;
        let project_tests = self.project_requirements(workspace_id).await?;
        let _publication = self.blob_publication.read().await;
        let (mut stored, directory, expected_disk) = {
            let workspaces = self.workspace(workspace_id).await?;
            let ws = workspaces
                .get(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != expected {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Save revision is no longer current",
                ));
            }
            let directory = destination
                .or_else(|| {
                    ws.stored
                        .project
                        .as_ref()
                        .map(|binding| binding.directory.clone())
                })
                .ok_or_else(|| {
                    Error::domain(
                        "INVALID_REQUEST",
                        "Choose a project folder for the first Save",
                    )
                })?;
            let absolute = if directory.is_absolute() {
                directory
            } else {
                std::env::current_dir()?.join(directory)
            };
            let resolved = if absolute.exists() {
                absolute.canonicalize()?
            } else {
                absolute
                    .parent()
                    .ok_or_else(|| Error::domain("INVALID_REQUEST", "Invalid project destination"))?
                    .canonicalize()?
                    .join(absolute.file_name().unwrap())
            };
            let expected_disk = ws
                .stored
                .project
                .as_ref()
                .filter(|binding| binding.directory == resolved)
                .map(|binding| binding.fingerprint.clone());
            (ws.stored.clone(), resolved, expected_disk)
        };
        // A model view writes the project's requirements, checked against the
        // project's record of the catalog on disk. Views keep no record of
        // their own: a copy goes stale as soon as another view or the project
        // saves, and would then refuse every save.
        if let Some((catalog, project)) = project_tests {
            stored.requirements = catalog;
            if let (Some(binding), Some(project)) = (stored.project.as_mut(), project)
                && binding.directory == project.directory
            {
                binding.requirements = project.requirements;
                binding.requirements_fingerprint = project.requirements_fingerprint;
            }
        }
        let revisions = stored.revisions.clone();
        let current = stored.current.clone();
        let blobs = self.root.join("blobs");
        let saved_stored = stored.clone();
        let binding = blocking(move || {
            portable::save_project(
                &directory,
                expected_disk.as_deref(),
                &revisions,
                &current,
                &blobs,
                &saved_stored,
                folder,
            )
        })
        .await?;
        let mut workspaces = self.workspace(workspace_id).await?;
        let ws = workspaces.get_mut(workspace_id).unwrap();
        // New commits may have arrived during I/O. Binding records the revision
        // actually saved, so the current newer revision correctly remains dirty.
        let mut next = ws.stored.clone();
        next.project = Some(binding.clone());
        self.persist(&next).await?;
        ws.stored = next;
        drop(workspaces);
        self.note_project_requirements_saved(workspace_id, &binding)
            .await?;
        Ok(binding)
    }
    pub async fn scan_external_changes(&self, workspace_id: &str) -> Result<Value> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let (binding, revision, inputs, model_view, native_entry, saved_inputs) = {
            let workspaces = self.workspace(workspace_id).await?;
            let ws = workspaces
                .get(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            let binding = ws.stored.project.clone().ok_or_else(|| {
                Error::domain("INVALID_REQUEST", "Workspace has no saved project folder")
            })?;
            let saved_inputs = if binding.saved_revision != ws.stored.current {
                ws.stored
                    .revisions
                    .load(&binding.saved_revision)
                    .await
                    .ok()
                    .map(|rev| rev.inputs.clone())
            } else {
                None
            };
            (
                binding,
                ws.stored.current.clone(),
                ws.stored.current_revision().inputs.clone(),
                ws.stored.model_parent.is_some(),
                ws.stored.native_entry.clone(),
                saved_inputs,
            )
        };
        let directory = binding.directory.clone();
        let model_file = if model_view {
            crate::project_entry::model_file_view_entry(&inputs)
        } else {
            None
        };
        let model_file_hash = if let Some((entry, _)) = &model_file {
            match crate::project_entry::read_project_model_file(directory.clone(), entry).await {
                Ok(bytes) => Some(portable::bytes_hash(&bytes)),
                Err(_) => None,
            }
        } else {
            None
        };
        let mut loaded = blocking(move || portable::read_project_metadata(&directory)).await?;
        if model_view {
            crate::project_entry::keep_model_view_entry(&inputs, &mut loaded.inputs);
        }
        let model_file_changed = model_file.as_ref().is_some_and(|(_, asset)| {
            let expected = inputs
                .mesh_edits
                .get(asset)
                .map(|record| record.source_digest.as_str())
                .or_else(|| inputs.assets.get(asset).map(String::as_str));
            model_file_hash.as_deref() != expected
        });
        let mut changes = BTreeMap::new();
        let mut conflicts = Vec::new();
        if let Some((entry, _)) = &model_file
            && model_file_changed
        {
            changes.insert(
                entry.clone(),
                if model_file_hash.is_some() {
                    "modified"
                } else {
                    "deleted"
                },
            );
        }
        let dirty = binding.saved_revision != revision;
        let baseline_files = saved_inputs
            .as_ref()
            .filter(|_| dirty)
            .map(|saved| &saved.files)
            .unwrap_or(&inputs.files);
        let relevant_files = native_entry.as_ref().map(|entry| {
            let mut set = crate::native::project::native_dependency_closure(entry, &inputs.files);
            set.extend(crate::native::project::native_dependency_closure(
                entry,
                &loaded.inputs.files,
            ));
            set
        });
        let candidate_paths: Vec<String> = match &relevant_files {
            Some(set) => set.iter().cloned().collect(),
            None => baseline_files
                .keys()
                .chain(loaded.inputs.files.keys())
                .cloned()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect(),
        };
        for path in candidate_paths {
            if baseline_files.get(&path) != loaded.inputs.files.get(&path) {
                changes.insert(
                    path.clone(),
                    if !baseline_files.contains_key(&path) {
                        "added"
                    } else if !loaded.inputs.files.contains_key(&path) {
                        "deleted"
                    } else {
                        "modified"
                    },
                );
                let locally_modified = dirty
                    && saved_inputs
                        .as_ref()
                        .map_or(native_entry.as_deref() == Some(path.as_str()), |saved| {
                            saved.files.get(&path) != inputs.files.get(&path)
                        });
                if locally_modified {
                    conflicts.push(path);
                }
            }
        }
        let baseline_meta = saved_inputs.as_ref().filter(|_| dirty).unwrap_or(&inputs);
        let meta_checks: Vec<(&str, &Value, &Value)> = if native_entry.is_some() {
            vec![
                (
                    "annotations.json",
                    &baseline_meta.annotations,
                    &loaded.inputs.annotations,
                ),
                (
                    "mechanism.json",
                    &baseline_meta.mechanism,
                    &loaded.inputs.mechanism,
                ),
            ]
        } else {
            vec![
                (
                    "parameters.json",
                    &baseline_meta.parameters,
                    &loaded.inputs.parameters,
                ),
                (
                    "annotations.json",
                    &baseline_meta.annotations,
                    &loaded.inputs.annotations,
                ),
                (
                    "mechanism.json",
                    &baseline_meta.mechanism,
                    &loaded.inputs.mechanism,
                ),
            ]
        };
        for (path, a, b) in meta_checks {
            if a != b {
                changes.insert(path.into(), "modified");
            }
        }
        if native_entry.is_none() && baseline_meta.assets != loaded.inputs.assets {
            changes.insert("assets/".into(), "modified");
        }
        if native_entry.is_none()
            && (baseline_meta.entry_point != loaded.inputs.entry_point
                || baseline_meta.dependencies != loaded.inputs.dependencies)
        {
            changes.insert("project.json".into(), "modified");
        }
        let changed = if native_entry.is_some() {
            !changes.is_empty() || model_file_changed
        } else {
            (loaded.fingerprint != binding.fingerprint && !changes.is_empty()) || model_file_changed
        };
        let fingerprint = if model_file.is_some() {
            format!(
                "{}:{}",
                loaded.fingerprint,
                model_file_hash.as_deref().unwrap_or("missing")
            )
        } else if changed {
            loaded.fingerprint.clone()
        } else {
            binding.fingerprint.clone()
        };
        // Keep assembly placements in step with the model files: renames are
        // relinked, edits re-solved, and anything that cannot carry over is
        // marked for review. A failure here must not hide the file changes.
        let placements = if changes.is_empty() {
            Value::Null
        } else {
            self.placements_synced(workspace_id)
                .await
                .unwrap_or_else(|e| json!({"error": e.to_string()}))
        };
        let model_entry = crate::project_entry::inputs_model_entry(&inputs)
            .map(|(entry, builder)| json!({"entry": entry, "builder": builder}));
        Ok(
            json!({"workspace_id":workspace_id,"revision":revision,"changed":changed,"fingerprint":fingerprint,"changes":changes,"conflicts":conflicts,"placements":placements,"model_entry":model_entry}),
        )
    }
    pub async fn stage_external_changes(
        &self,
        workspace_id: &str,
        base: &str,
        observed_fingerprint: &str,
        actor: &str,
    ) -> Result<Draft> {
        self.stage_external_changes_resolved(
            workspace_id,
            base,
            observed_fingerprint,
            actor,
            BTreeMap::new(),
        )
        .await
    }
    pub async fn stage_external_changes_resolved(
        &self,
        workspace_id: &str,
        base: &str,
        observed_fingerprint: &str,
        actor: &str,
        resolutions: BTreeMap<String, crate::origins::Resolution>,
    ) -> Result<Draft> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let _publication = self.blob_publication.read().await;
        self.ensure_actor_active(actor)?;
        let (directory, model_file, saved_inputs) = {
            let workspaces = self.workspace(workspace_id).await?;
            let ws = workspaces
                .get(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != base {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Reload base is no longer current",
                ));
            }
            let binding = ws.stored.project.as_ref().ok_or_else(|| {
                Error::domain("INVALID_REQUEST", "Workspace has no saved project folder")
            })?;
            let dir = binding.directory.clone();
            let saved_inputs = if binding.saved_revision != ws.stored.current {
                ws.stored
                    .revisions
                    .load(&binding.saved_revision)
                    .await
                    .ok()
                    .map(|rev| rev.inputs.clone())
            } else {
                None
            };
            let model_file = if ws.stored.model_parent.is_some() {
                crate::project_entry::model_file_view_entry(&ws.stored.current_revision().inputs)
            } else {
                None
            };
            (dir, model_file, saved_inputs)
        };
        let model_file_blob = if let Some((entry, _)) = &model_file {
            match crate::project_entry::read_project_model_file(directory.clone(), entry).await {
                Ok(bytes) => {
                    let digest = portable::bytes_hash(&bytes);
                    Some((digest, bytes))
                }
                Err(_) => None,
            }
        } else {
            None
        };
        let loaded = self.load_portable(directory.clone()).await?;
        let mut reconcile_disk_change = false;
        let effective_fingerprint = if model_file.is_some() {
            format!(
                "{}:{}",
                loaded.fingerprint,
                model_file_blob
                    .as_ref()
                    .map(|(digest, _)| digest.as_str())
                    .unwrap_or("missing")
            )
        } else {
            loaded.fingerprint.clone()
        };
        if effective_fingerprint != observed_fingerprint {
            return Err(Error::domain(
                "REVISION_CONFLICT",
                "Project files changed again; review the latest external changes",
            ));
        }
        if let Some((digest, bytes)) = &model_file_blob {
            let mut blobs = BTreeMap::new();
            blobs.insert(digest.clone(), bytes.clone());
            let blobs_dir = self.root.join("blobs");
            blocking(move || portable::store_blobs(&blobs_dir, &blobs)).await?;
        }
        let mut workspaces = self.workspace(workspace_id).await?;
        self.ensure_actor_active(actor)?;
        let ws = workspaces.get_mut(workspace_id).unwrap();
        if ws.stored.current != base {
            return Err(Error::domain(
                "REVISION_CONFLICT",
                "Reload base changed while reading files",
            ));
        }
        let mut inputs = loaded.inputs;
        let dirty = ws
            .stored
            .project
            .as_ref()
            .is_some_and(|binding| binding.saved_revision != ws.stored.current);
        if dirty {
            let current = &ws.stored.current_revision().inputs;
            for (path, local_source) in &current.files {
                let locally_modified = saved_inputs.as_ref().map_or(
                    ws.stored.native_entry.as_deref() == Some(path.as_str()),
                    |saved| saved.files.get(path) != Some(local_source),
                );
                match resolutions.get(path) {
                    Some(crate::origins::Resolution::KeepCadpad) => {
                        inputs.files.insert(path.clone(), local_source.clone());
                    }
                    Some(crate::origins::Resolution::UseExternal) => {}
                    None if locally_modified => {
                        let external_changed = saved_inputs
                            .as_ref()
                            .is_some_and(|saved| saved.files.get(path) != inputs.files.get(path));
                        if external_changed {
                            return Err(Error::domain(
                                "REVISION_CONFLICT",
                                format!(
                                    "Conflicting external and local changes in `{path}`; choose which version to keep"
                                ),
                            ));
                        }
                        inputs.files.insert(path.clone(), local_source.clone());
                    }
                    None => {}
                }
            }
        }
        if ws.stored.model_parent.is_some() {
            let current = &ws.stored.current_revision().inputs;
            crate::project_entry::keep_model_view_entry(current, &mut inputs);
            if let Some((_, asset)) = &model_file {
                if let Some(record) = current.mesh_edits.get(asset) {
                    if model_file_blob.as_ref().map(|(digest, _)| digest)
                        != Some(&record.source_digest)
                    {
                        // Cadpad exporting the part again over the file is not a
                        // conflict: the change is merged in the background. Any
                        // other change to the file stays one.
                        let reexport = crate::mesh_reconcile::accepts_disk_change(
                            &directory,
                            &model_file.as_ref().unwrap().0,
                            record,
                            model_file_blob.as_ref().map(|(digest, _)| digest.as_str()),
                        );
                        if !reexport {
                            return Err(Error::domain(
                                "REVISION_CONFLICT",
                                "The source STL changed on disk. Save the edited mesh separately before adopting a new source.",
                            ));
                        }
                        reconcile_disk_change = true;
                    }
                    // The open record wins when the disk has none, or when it
                    // continues the one on disk (later edits or a background
                    // builder merge made since the last save). Reloading the
                    // older saved record would undo that work.
                    let continues_disk = inputs.mesh_edits.get(asset).is_none_or(|saved| {
                        saved.mesh_digest == record.mesh_digest
                            || record.steps.iter().any(|step| {
                                step.input_digest == saved.mesh_digest
                                    || step.output_digest == saved.mesh_digest
                            })
                    });
                    if continues_disk {
                        inputs
                            .assets
                            .insert(asset.clone(), record.mesh_digest.clone());
                        inputs.mesh_edits.insert(asset.clone(), record.clone());
                    }
                } else if let Some((digest, _)) = &model_file_blob
                    && !inputs.mesh_edits.contains_key(asset)
                {
                    inputs.assets.insert(asset.clone(), digest.clone());
                } else if !inputs.mesh_edits.contains_key(asset) {
                    inputs.assets.remove(asset);
                }
            }
        }
        crate::project_entry::reset_missing_model_entry(&mut inputs);
        let mut draft = Self::input_draft(inputs, base, actor);
        draft.external_fingerprint = Some(loaded.fingerprint);
        draft.source_hashes = ws
            .stored
            .current_revision()
            .inputs
            .files
            .iter()
            .map(|(path, source)| (path.clone(), hash(source)))
            .collect();
        let mut next = ws.stored.clone();
        next.drafts.insert(draft.id.clone(), draft.clone());
        // Remember the disk observation only when the draft successfully commits.
        self.persist(&next).await?;
        ws.stored = next;
        // A re-export of the builder's part is merged after the reload builds,
        // so the merge never takes the revision the reload is based on. That
        // build commit schedules it (see run_build).
        let _ = reconcile_disk_change;
        Ok(draft)
    }
    pub async fn stage_asset(
        &self,
        workspace_id: &str,
        base: &str,
        draft_id: Option<&str>,
        name: &str,
        bytes: Vec<u8>,
        actor: &str,
    ) -> Result<Draft> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let _publication = self.blob_publication.read().await;
        portable::relative(name)?;
        if bytes.len() > portable::ASSET_LIMIT {
            return Err(Error::domain("INVALID_REQUEST", "Asset exceeds 256 MiB"));
        }
        let digest = self.store_asset_blob(bytes).await?;
        let mut workspaces = self.workspace(workspace_id).await?;
        let ws = workspaces
            .get_mut(workspace_id)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        if ws.stored.current != base {
            return Err(Error::domain(
                "REVISION_CONFLICT",
                "Asset base is no longer current",
            ));
        }
        let mut draft = if let Some(draft_id) = draft_id {
            let draft = ws.stored.drafts.load(draft_id).await?;
            if draft.actor != actor || draft.base_revision != base {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Draft ownership or base mismatch",
                ));
            }
            draft.as_ref().clone()
        } else {
            Self::input_draft(ws.stored.current_revision().inputs.clone(), base, actor)
        };
        draft.restore_revision = None;
        draft.inputs.assets.insert(name.into(), digest);
        self.validate_asset_budget(&draft.inputs).await?;
        portable::validate_inputs(&draft.inputs)?;
        let mut next = ws.stored.clone();
        next.drafts.insert(draft.id.clone(), draft.clone());
        self.persist(&next).await?;
        ws.stored = next;
        Ok(draft)
    }
    /// The caller retains the blob publication guard until the draft is durable.
    pub(crate) async fn store_asset_blob(&self, bytes: Vec<u8>) -> Result<String> {
        let (digest, bytes) = blocking(move || Ok((portable::bytes_hash(&bytes), bytes))).await?;
        self.publish_asset_blob(digest.clone(), bytes).await?;
        Ok(digest)
    }
    pub(crate) async fn publish_asset_blob(
        &self,
        digest: String,
        bytes: Vec<u8>,
    ) -> Result<Vec<u8>> {
        let blob_directory = self.root.join("blobs");
        blocking(move || {
            std::fs::create_dir_all(&blob_directory)?;
            portable::store_verified_blob(&blob_directory, &digest, &bytes)?;
            Ok(bytes)
        })
        .await
    }

    /// Validate and stage an STL import as a managed asset without spawning
    /// any Python worker. Returns the staged draft and its validation record.
    pub async fn import_native_stl_bytes(
        &self,
        workspace_id: &str,
        revision: &str,
        name: &str,
        bytes: Vec<u8>,
        actor: &str,
    ) -> Result<Value> {
        let record = crate::stl_model::import_stl_asset(
            &bytes,
            &crate::stl_model::StlImportOptions::default(),
        )?;
        let digest = record.digest.clone();
        let digest_prefix = import_digest_prefix(&digest).to_owned();
        let safe = safe_import_name(name, "import.stl");
        let asset = format!("imports/{digest_prefix}/{safe}");
        let validation = record.validation.clone();
        let scaled_size_mm = record.scaled_size_mm();
        let millimetres_per_coordinate = record.millimetres_per_coordinate();
        let draft = self
            .stage_asset(workspace_id, revision, None, &asset, bytes, actor)
            .await?;
        Ok(json!({
            "workspace_id": workspace_id,
            "revision": revision,
            "draft_id": draft.id,
            "asset": asset,
            "asset_path": asset,
            "digest": digest,
            "format": record.format,
            "units": record.units,
            "scale": record.scale,
            "translate_mm": record.translate_mm,
            "rotate_axis": record.rotate_axis,
            "rotate_angle_deg": record.rotate_angle_deg,
            "millimetres_per_unit": record.millimetres_per_unit,
            "millimetres_per_coordinate": millimetres_per_coordinate,
            "scaled_size_mm": scaled_size_mm,
            "validation": validation,
        }))
    }

    /// Stage STEP bytes as a managed import asset, declare the asset on the
    /// native document, add a new part holding a single `step_import`
    /// feature, validate, persist and start a build.
    pub async fn import_native_step_bytes(
        &self,
        workspace_id: &str,
        revision: &str,
        name: &str,
        bytes: Vec<u8>,
        actor: &str,
    ) -> Result<Value> {
        if bytes.is_empty() {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "STEP import needs file bytes",
            ));
        }
        let _memory = self.pin_workspace(workspace_id).await?;
        self.ensure_actor_active(actor)?;
        let digest = crate::portable::bytes_hash(&bytes);
        let digest_prefix = import_digest_prefix(&digest).to_owned();
        let safe = safe_import_name(name, "import.step");
        let asset_path = format!("imports/{digest_prefix}/{safe}");
        let staged = self
            .stage_asset(workspace_id, revision, None, &asset_path, bytes, actor)
            .await?;
        let (draft, feature) = {
            let mut workspaces = self.workspace(workspace_id).await?;
            self.ensure_actor_active(actor)?;
            let ws = workspaces
                .get_mut(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected revision is no longer current",
                ));
            }
            let staged_draft = ws.stored.drafts.load(&staged.id).await?.as_ref().clone();
            let mut inputs = staged_draft.inputs;
            let mut document =
                crate::native::project::document_from_inputs(&inputs)?.ok_or_else(|| {
                    Error::domain(
                        "UNSUPPORTED_OPERATION",
                        "This workspace is not a native model",
                    )
                })?;
            crate::native::project::apply_overrides(&mut document, &inputs.parameters)?;
            let stem: String = safe
                .chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || ch == '_' {
                        ch
                    } else {
                        '_'
                    }
                })
                .collect();
            let mut alias = format!("import_{digest_prefix}_{stem}");
            if alias.len() > 128 {
                alias.truncate(128);
            }
            let mut suffix = 1;
            while document.assets.get(&alias).is_some_and(|existing| {
                existing.path != asset_path || existing.sha256.as_deref() != Some(digest.as_str())
            }) {
                suffix += 1;
                let tail = format!("_{suffix}");
                let keep = 128usize.saturating_sub(tail.len());
                alias.truncate(keep);
                alias.push_str(&tail);
            }
            inputs.assets.insert(asset_path.clone(), digest.clone());
            inputs.assets.insert(alias.clone(), digest.clone());
            document.assets.insert(
                alias.clone(),
                crate::native::doc::Asset {
                    path: asset_path.clone(),
                    sha256: Some(digest.clone()),
                    kind: Some("step".into()),
                },
            );
            let mut edits = Vec::new();
            // An imported solid always gets its own part and occurrence. A
            // `step_import` must start from empty geometry, so appending it
            // to an existing part (e.g. the first part of an assembly) can
            // never build.
            let mut target_part = "part:imported".to_string();
            let mut index = 1;
            while document.parts.iter().any(|part| part.id == target_part) {
                index += 1;
                target_part = format!("part:imported-{index}");
            }
            let mut occurrence_id = "occ:imported".to_string();
            let mut index = 1;
            while document
                .occurrences
                .iter()
                .any(|item| item.id == occurrence_id)
            {
                index += 1;
                occurrence_id = format!("occ:imported-{index}");
            }
            let mut occurrence_name = "imported".to_string();
            let mut index = 1;
            while document
                .occurrences
                .iter()
                .any(|item| item.name == occurrence_name)
            {
                index += 1;
                occurrence_name = format!("imported-{index}");
            }
            let part = crate::native::doc::Part {
                link: None,
                id: target_part.clone(),
                name: occurrence_name.clone(),
                material: None,
                color: None,
                features: Vec::new(),
                references: Vec::new(),
                parameter_overrides: BTreeMap::new(),
            };
            let occurrence = crate::native::doc::Occurrence {
                placements: BTreeMap::new(),
                id: occurrence_id,
                name: occurrence_name,
                part: target_part.clone(),
                parent: None,
                frame: None,
                pattern: None,
                mirror: None,
                position: Vec::new(),
                rotation: Vec::new(),
                visible: true,
                color: None,
                fastener: None,
            };
            edits.push(crate::native::Edit::AddPart { part, occurrence });
            let feature_id = "feat:import".to_string();
            let feature = crate::native::doc::Feature {
                id: feature_id.clone(),
                kind: "step_import".into(),
                operation: Some("add".into()),
                suppressed: false,
                params: BTreeMap::from([("asset".into(), json!(alias))]),
            };
            edits.push(crate::native::Edit::AddFeature {
                part: target_part.clone(),
                feature,
                index: None,
            });
            let edit = if edits.len() == 1 {
                edits.pop().unwrap()
            } else {
                crate::native::Edit::Batch { edits }
            };
            let mut session =
                crate::native::Session::new_with_sources(document, (*inputs.files).clone())?;
            let mut preview = session.commit(0, edit)?;
            preview.compiled = crate::native::project::compile_entry(
                session.document(),
                &inputs.entry_point,
                &inputs,
            )?;
            let source = String::from_utf8(session.document().to_bytes()?)
                .expect("native document is UTF-8");
            inputs.files.insert(inputs.entry_point.clone(), source);
            inputs.parameters = serde_json::to_value(&preview.compiled.parameters)?;
            crate::portable::validate_inputs(&inputs)?;
            self.validate_asset_budget(&inputs).await?;
            let mut draft = Self::input_draft(inputs, revision, actor);
            draft.id = staged.id;
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            (
                draft,
                json!({
                    "id": feature_id,
                    "part": target_part,
                    "kind": "step_import",
                    "params": {"asset": alias},
                }),
            )
        };
        let job = self.build(workspace_id, revision, &draft.id, actor).await?;
        Ok(json!({
            "workspace_id": workspace_id,
            "revision": revision,
            "draft_id": draft.id,
            "asset": asset_path,
            "asset_path": asset_path,
            "asset_key": feature["params"]["asset"],
            "feature": feature,
            "job": job,
        }))
    }

    /// Effective native document, override-aware digest and compiled plan.
    async fn native_snapshot(
        &self,
        workspace_id: &str,
        revision: &str,
    ) -> Result<(
        crate::native::Document,
        crate::native::doc::Compiled,
        Vec<String>,
        Inputs,
    )> {
        let inputs = {
            let all = self.workspace(workspace_id).await?;
            let ws = all
                .get(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            ws.stored.revisions.load(revision).await?.inputs.clone()
        };
        let mut document =
            crate::native::project::document_from_inputs(&inputs)?.ok_or_else(|| {
                Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "This workspace is not a native model",
                )
            })?;
        crate::native::project::apply_overrides(&mut document, &inputs.parameters)?;
        let compiled =
            crate::native::project::compile_entry(&document, &inputs.entry_point, &inputs)?;
        let files = inputs
            .files
            .keys()
            .filter(|path| {
                **path != inputs.entry_point && crate::native::project::is_native_path(path)
            })
            .cloned()
            .collect();
        Ok((document, compiled, files, inputs))
    }

    async fn generator_approval_directory(&self, workspace_id: &str) -> Result<PathBuf> {
        let all = self.workspace(workspace_id).await?;
        let ws = all
            .get(workspace_id)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        Ok(approval_directory(
            &self.root,
            ws.stored.project_directory(),
            workspace_id,
        ))
    }

    pub async fn native_document(&self, workspace_id: &str, revision: &str) -> Result<Value> {
        self.native_document_targeted(workspace_id, revision, &NativeReadFilter::default())
            .await
    }

    /// Targeted native document read (K02). Without a filter this is the full
    /// effective document; with a filter it returns only the relevant
    /// parameters, parts, occurrences, generators, graph nodes and provenance
    /// instead of the whole document source.
    pub async fn native_document_targeted(
        &self,
        workspace_id: &str,
        revision: &str,
        filter: &NativeReadFilter,
    ) -> Result<Value> {
        let (document, compiled, files, inputs) =
            self.native_snapshot(workspace_id, revision).await?;
        let included = included_node_ids(&compiled, filter);
        let parts_list = self
            .native_parts_list(workspace_id, revision, &compiled, included.as_ref(), filter)
            .await;
        let approval_dir = self.generator_approval_directory(workspace_id).await?;
        let pending_approvals = crate::native::generator::pending_approvals(
            &document,
            &inputs.files,
            Some(&approval_dir),
        );
        let approval_state: serde_json::Map<String, Value> = document
            .generators
            .iter()
            .map(|(id, generator)| {
                let state = crate::native::generator::execution_state(
                    Some(&approval_dir),
                    id,
                    generator,
                    &inputs.files,
                );
                (id.clone(), json!(state.as_str()))
            })
            .collect();
        let assembly = native_assembly_summary(&document, &compiled);
        let diagnostics = if filter.diagnostics {
            Some(graph_diagnostics(&compiled, included.as_ref()))
        } else {
            None
        };
        if included.is_none() {
            let mut reply = serde_json::json!({
                "workspace_id": workspace_id,
                "revision": revision,
                "document": document,
                "linkable_files": files,
                "source_placements": compiled.source_placements,
                "document_digest": compiled.digest,
                "parameters": compiled.parameters,
                "plan": compiled.plan,
                "plan_version": crate::native::doc::PLAN_VERSION,
                "capabilities": crate::native::capabilities(),
                "parts_list": parts_list,
                "pending_approvals": pending_approvals,
                "approval_state": approval_state,
            });
            if let Some(assembly) = assembly {
                reply["assembly"] = assembly;
            }
            if let Some(diagnostics) = diagnostics {
                reply["diagnostics"] = json!(diagnostics);
            }
            let components = crate::native::component::component_sources(
                &document,
                &inputs.entry_point,
                &inputs,
                compiled.plan.parts.iter().map(|part| part.id.as_str()),
            );
            if !components.is_empty() {
                reply["component_sources"] = json!(components);
            }
            return Ok(reply);
        }
        let included = included.unwrap_or_default();
        let document_value = serde_json::to_value(&document)?;
        let plan_value = serde_json::to_value(&compiled.plan)?;
        let mut part_ids = std::collections::BTreeSet::new();
        let mut occurrence_ids = std::collections::BTreeSet::new();
        let mut generator_ids = std::collections::BTreeSet::new();
        for id in &included {
            if let Some(part) = id.strip_prefix("part:") {
                part_ids.insert(part.to_owned());
            }
            if let Some(occurrence) = id.strip_prefix("occurrence:") {
                occurrence_ids.insert(occurrence.to_owned());
            }
            if let Some(rest) = id.strip_prefix("feature:")
                && let Some((part, _)) = rest.split_once('/')
            {
                part_ids.insert(part.to_owned());
            }
        }
        let parameters: serde_json::Map<String, Value> = document_value["parameters"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(name, _)| included.contains(&format!("parameter:{name}")))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let plan_parts = plan_value["parts"].as_array().cloned().unwrap_or_default();
        let mut parts = Vec::new();
        for part in &plan_parts {
            let id = part["id"].as_str().unwrap_or("");
            let part_node = format!("part:{id}");
            let whole_part = included.contains(&part_node);
            let mut features = Vec::new();
            for feature in part["features"].as_array().into_iter().flatten() {
                let fid = feature["id"].as_str().unwrap_or("");
                let node = format!("feature:{id}/{fid}");
                let generated = feature["generated"].is_object()
                    && included
                        .iter()
                        .any(|item| item.starts_with(&format!("{node}__")));
                if whole_part || included.contains(&node) || generated {
                    features.push(feature.clone());
                    if feature["kind"] == "generator"
                        && let Some(generator) = feature["params"]["generator"].as_str()
                    {
                        generator_ids.insert(generator.to_owned());
                    }
                    if let Some(generator) = feature["generated"]["generator"].as_str() {
                        generator_ids.insert(generator.to_owned());
                    }
                }
            }
            if whole_part || !features.is_empty() {
                parts.push(json!({
                    "id": id,
                    "name": part["name"],
                    "density_kg_m3": part["density_kg_m3"],
                    "color": part["color"],
                    "features": features,
                    "references": if whole_part { part["references"].clone() } else { json!([]) },
                }));
            }
        }
        let occurrences: Vec<Value> = plan_value["occurrences"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|occurrence| {
                occurrence["id"].as_str().is_some_and(|id| {
                    occurrence_ids.contains(id)
                        || base_occurrence_id(id).is_some_and(|base| occurrence_ids.contains(base))
                })
            })
            .cloned()
            .collect();
        if occurrences.is_empty() && !part_ids.is_empty() {
            // A part without occurrences still identifies its definition.
        }
        let generators: serde_json::Map<String, Value> = document_value["generators"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(name, _)| generator_ids.contains(*name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let filtered_parts_list: Vec<Value> = parts_list
            .into_iter()
            .filter(|row| {
                row["part_id"]
                    .as_str()
                    .is_some_and(|part| part_ids.contains(part))
                    || row["occurrence_id"].as_str().is_some_and(|occ| {
                        occurrence_ids.contains(occ)
                            || base_occurrence_id(occ)
                                .is_some_and(|base| occurrence_ids.contains(base))
                    })
            })
            .collect();
        let nodes: Vec<Value> = compiled
            .nodes
            .iter()
            .filter(|node| included.contains(&node.id))
            .take(500)
            .map(|node| describe_node(&compiled, node))
            .collect();
        let mut reply = json!({
            "workspace_id": workspace_id,
            "revision": revision,
            "document_digest": compiled.digest,
            "linkable_files": files,
            "plan_version": crate::native::doc::PLAN_VERSION,
            "capabilities": crate::native::capabilities(),
            "parts_list": filtered_parts_list,
            "pending_approvals": pending_approvals
                .into_iter()
                .filter(|entry| {
                    entry["generator"]
                        .as_str()
                        .is_some_and(|name| generator_ids.contains(name))
                })
                .collect::<Vec<_>>(),
            "approval_state": approval_state
                .into_iter()
                .filter(|(name, _)| generator_ids.contains(name))
                .collect::<serde_json::Map<String, Value>>(),
            "filtered_by": filter.summary(),
            "targeted": {
                "filter": filter.summary(),
                "document": {
                    "schema": document_value["schema"],
                    "version": document_value["version"],
                    "name": document_value["name"],
                    "description": document_value["description"],
                    "units": document_value["units"],
                },
                "parameters": parameters,
                "parts": parts,
                "occurrences": occurrences,
                "generators": generators,
                "nodes": nodes,
                "node_count": included.len(),
            }
        });
        if let Some(assembly) = assembly {
            reply["assembly"] = assembly;
        }
        if let Some(diagnostics) = diagnostics {
            reply["diagnostics"] = json!(diagnostics);
        }
        // A whole-file link has no plan nodes of its own, so its parts are
        // found by the link's part ID or by an occurrence that places them.
        let relevant = compiled.plan.parts.iter().filter(|part| {
            part_ids.contains(&part.id)
                || part
                    .id
                    .split_once('/')
                    .is_some_and(|(alias, _)| part_ids.contains(alias))
                || compiled.plan.occurrences.iter().any(|occurrence| {
                    let root = occurrence.id.split(['/', '[']).next().unwrap_or_default();
                    occurrence.part == part.id
                        && (occurrence_ids.contains(root)
                            || filter.occurrence.as_ref() == Some(&occurrence.id)
                            || filter.selection.iter().any(|selected| {
                                *selected == occurrence.id || *selected == occurrence.name
                            }))
                })
        });
        let components = crate::native::component::component_sources(
            &document,
            &inputs.entry_point,
            &inputs,
            relevant.map(|part| part.id.as_str()),
        );
        if !components.is_empty() {
            reply["component_sources"] = json!(components);
        }
        Ok(reply)
    }

    /// Paginated native graph slice with stable node keys and dependencies.
    pub async fn native_graph(
        &self,
        workspace_id: &str,
        revision: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        self.native_graph_targeted(
            workspace_id,
            revision,
            offset,
            limit,
            &NativeReadFilter::default(),
        )
        .await
    }

    /// Targeted native graph read (K02): filters narrow the page to one
    /// parameter, feature, occurrence or selection plus its dependencies and
    /// dependents. `affected_instances` is reported per returned node.
    pub async fn native_graph_targeted(
        &self,
        workspace_id: &str,
        revision: &str,
        offset: usize,
        limit: usize,
        filter: &NativeReadFilter,
    ) -> Result<Value> {
        let (_, compiled, _, _) = self.native_snapshot(workspace_id, revision).await?;
        let included = included_node_ids(&compiled, filter);
        let mut face_roles = {
            let all = self.workspace(workspace_id).await?;
            let workspace = all
                .get(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            published_face_roles(
                &workspace.stored.revisions.read(revision)?.model,
                included.as_ref(),
            )
        };
        let truncated_face_roles = truncate_face_roles(&mut face_roles);
        let visible: Vec<&crate::native::doc::Node> = compiled
            .nodes
            .iter()
            .filter(|node| included.as_ref().is_none_or(|set| set.contains(&node.id)))
            .collect();
        let total = visible.len();
        let offset = offset.min(total);
        let limit = limit.clamp(1, 500);
        let end = offset.saturating_add(limit).min(total);
        let nodes = visible[offset..end]
            .iter()
            .map(|node| describe_node(&compiled, node))
            .collect::<Vec<_>>();
        let reverse_dependencies: std::collections::BTreeMap<String, Vec<String>> = match &included
        {
            None => compiled.reverse.clone(),
            Some(set) => compiled
                .reverse
                .iter()
                .filter(|(id, dependents)| {
                    set.contains(*id) && dependents.iter().any(|dependent| set.contains(dependent))
                })
                .map(|(id, dependents)| (id.clone(), dependents.clone()))
                .collect(),
        };
        let parameters: BTreeMap<String, crate::native::doc::ResolvedParameter> = match &included {
            None => compiled.parameters.clone(),
            Some(set) => compiled
                .parameters
                .iter()
                .filter(|(name, _)| set.contains(&format!("parameter:{name}")))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        };
        let mut reply = json!({
            "workspace_id": workspace_id,
            "revision": revision,
            "document_digest": compiled.digest,
            "total": total,
            "offset": offset,
            "limit": limit,
            "next_offset": if end < total { Some(end) } else { None },
            "nodes": nodes,
            "reverse_dependencies": reverse_dependencies,
            "parameters": parameters,
            "face_roles": face_roles,
            "plan_version": crate::native::doc::PLAN_VERSION,
            "capabilities": crate::native::capabilities(),
        });
        if !truncated_face_roles.is_empty() {
            reply["truncated_face_roles"] = json!(truncated_face_roles);
        }
        if included.is_some() {
            reply["filtered_by"] = filter.summary();
        }
        if filter.diagnostics {
            reply["diagnostics"] = json!(graph_diagnostics(&compiled, included.as_ref()));
        }
        Ok(reply)
    }

    async fn native_parts_list(
        &self,
        workspace_id: &str,
        revision: &str,
        compiled: &crate::native::doc::Compiled,
        included: Option<&std::collections::BTreeSet<String>>,
        filter: &NativeReadFilter,
    ) -> Vec<Value> {
        if !filter.is_targeted()
            && let Ok(project) = self.get_project(workspace_id).await
            && project["revision"] == revision
            && let Some(model) = project.get("model")
        {
            let rows = crate::native::publication::parts_list(model);
            if !rows.is_empty() {
                return rows;
            }
        }
        let mut counts = std::collections::BTreeMap::<String, usize>::new();
        for occurrence in &compiled.plan.occurrences {
            *counts.entry(occurrence.part.clone()).or_default() += 1;
        }
        let mut rows: Vec<Value> = compiled
            .plan
            .occurrences
            .iter()
            .map(|occurrence| {
                let count = counts.get(&occurrence.part).copied().unwrap_or(1);
                json!({
                    "instance_id": occurrence.name,
                    "occurrence_id": occurrence.id,
                    "definition_id": occurrence.part,
                    "part_id": occurrence.part,
                    "name": occurrence.name,
                    "shared_instances": count.max(1),
                    "kind": if count > 1 { "shared" } else { "independent" },
                    "accuracy": "exact",
                    "units": "mm",
                    "visible": occurrence.visible,
                    "position": occurrence.position,
                    "color": occurrence.color,
                })
            })
            .collect();
        rows.sort_by(|a, b| a["instance_id"].as_str().cmp(&b["instance_id"].as_str()));
        if let Some(set) = included {
            rows.retain(|row| {
                row["part_id"]
                    .as_str()
                    .is_some_and(|part| set.contains(&format!("part:{part}")))
                    || row["occurrence_id"]
                        .as_str()
                        .is_some_and(|id| set.contains(&format!("occurrence:{id}")))
            });
        }
        rows
    }

    /// Apply one typed native edit to a document source, then optionally build.
    /// The edit is revision-checked against the compiled digest and never falls
    /// back to Python.
    pub async fn edit_native(
        &self,
        workspace_id: &str,
        base: &str,
        document_digest: Option<&str>,
        edit: crate::native::Edit,
        build: bool,
        actor: &str,
    ) -> Result<(Draft, crate::native::Preview, Option<crate::Job>)> {
        self.edit_native_on(
            workspace_id,
            base,
            None,
            document_digest,
            edit,
            build,
            actor,
        )
        .await
    }
    /// Like [`Self::edit_native`], applied on top of an unbuilt draft from an
    /// earlier edit when `draft_id` is given, so several edits can be staged
    /// and built once.
    pub async fn edit_native_on(
        &self,
        workspace_id: &str,
        base: &str,
        draft_id: Option<&str>,
        document_digest: Option<&str>,
        edit: crate::native::Edit,
        build: bool,
        actor: &str,
    ) -> Result<(Draft, crate::native::Preview, Option<crate::Job>)> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let (draft, preview) = {
            let mut workspaces = self.workspace(workspace_id).await?;
            let ws = workspaces
                .get_mut(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != base {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected revision is no longer current",
                ));
            }
            let inputs = match draft_id {
                Some(id) => {
                    if !ws.stored.drafts.contains_key(id) {
                        return Err(Error::domain(
                            "INVALID_REQUEST",
                            format!("Unknown draft `{id}`"),
                        ));
                    }
                    let draft = ws.stored.drafts.load(id).await?;
                    if draft.base_revision != base {
                        return Err(Error::domain(
                            "REVISION_CONFLICT",
                            "That draft was staged on an older revision; edit the current revision instead",
                        ));
                    }
                    draft.inputs.clone()
                }
                None => ws.stored.current_revision().inputs.clone(),
            };
            let mut document =
                crate::native::project::document_from_inputs(&inputs)?.ok_or_else(|| {
                    Error::domain(
                        "UNSUPPORTED_OPERATION",
                        "This workspace is not a native model",
                    )
                })?;
            crate::native::project::apply_overrides(&mut document, &inputs.parameters)?;
            if let Some(expected) = document_digest
                && expected != document.digest()?
            {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "The native document changed since that digest. To stage several edits before one build, pass draft_id and document_digest from the previous edit_native reply; otherwise read get_native_document again",
                )
                .with_details(
                    serde_json::json!({"expected":expected,"current":document.digest()?}),
                ));
            }
            let mut session =
                crate::native::Session::new_with_sources(document, (*inputs.files).clone())?;
            let mut preview = session.commit(0, edit)?;
            preview.compiled = crate::native::project::compile_entry(
                session.document(),
                &inputs.entry_point,
                &inputs,
            )?;
            let mut inputs = inputs;
            let source = String::from_utf8(session.document().to_bytes()?)
                .expect("native document is UTF-8");
            inputs.files.insert(inputs.entry_point.clone(), source);
            inputs.parameters = serde_json::to_value(&preview.compiled.parameters)?;
            crate::portable::validate_inputs(&inputs)?;
            let draft = Self::input_draft(inputs, base, actor);
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            (draft, preview)
        };
        let job = if build {
            Some(self.build(workspace_id, base, &draft.id, actor).await?)
        } else {
            None
        };
        Ok((draft, preview, job))
    }

    /// Author or replace a managed procedural generator and optionally attach
    /// it as a feature on one local part. The source bytes are stored in the
    /// digest-addressed managed input map; generated geometry stays disposable.
    #[allow(clippy::too_many_arguments)]
    pub async fn author_generator(
        &self,
        workspace_id: &str,
        base: &str,
        draft_id: Option<&str>,
        document_digest: Option<&str>,
        name: &str,
        source: &str,
        bindings: BTreeMap<String, crate::native::generator::GeneratorBinding>,
        outputs: Vec<String>,
        description: Option<&str>,
        part: Option<&str>,
        feature_id: Option<&str>,
        attach: bool,
        build: bool,
        actor: &str,
    ) -> Result<(Value, Option<crate::Job>)> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let (draft, reply) = {
            let mut workspaces = self.workspace(workspace_id).await?;
            self.ensure_actor_active(actor)?;
            let ws = workspaces
                .get_mut(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != base {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected revision is no longer current",
                ));
            }
            let mut inputs = match draft_id {
                Some(id) => {
                    if !ws.stored.drafts.contains_key(id) {
                        return Err(Error::domain(
                            "INVALID_REQUEST",
                            format!("Unknown draft `{id}`"),
                        ));
                    }
                    let draft = ws.stored.drafts.load(id).await?;
                    if draft.base_revision != base {
                        return Err(Error::domain(
                            "REVISION_CONFLICT",
                            "That draft was staged on an older revision; edit the current revision instead",
                        ));
                    }
                    draft.inputs.clone()
                }
                None => ws.stored.current_revision().inputs.clone(),
            };
            let mut document =
                crate::native::project::document_from_inputs(&inputs)?.ok_or_else(|| {
                    Error::domain(
                        "UNSUPPORTED_OPERATION",
                        "This workspace is not a native model",
                    )
                })?;
            crate::native::project::apply_overrides(&mut document, &inputs.parameters)?;
            if let Some(expected) = document_digest
                && expected != document.digest()?
            {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "The native document changed since that digest. To stage several edits before one build, pass draft_id and document_digest from the previous edit_native reply; otherwise read get_native_document again",
                )
                .with_details(json!({"expected": expected, "current": document.digest()?})));
            }
            let digest = crate::portable::bytes_hash(source.as_bytes());
            let path = crate::native::generator::managed_path(&digest);
            inputs.files.insert(path, source.to_owned());
            let generator = crate::native::generator::Generator {
                api: crate::native::generator::GENERATOR_API_VERSION,
                source: crate::native::generator::GeneratorSource::managed(digest),
                inputs: bindings,
                outputs: outputs.clone(),
                description: description.map(str::to_owned),
            };
            let target_part = if attach || part.is_some() {
                match part {
                    Some(requested) => {
                        let found = document
                            .parts
                            .iter()
                            .find(|part| part.id == requested)
                            .ok_or_else(|| {
                                Error::domain(
                                    "UNKNOWN_REFERENCE",
                                    format!("Unknown part `{requested}`"),
                                )
                                .with_details(json!({"part": requested}))
                            })?;
                        if found.link.is_some() {
                            return Err(Error::domain(
                                "UNSUPPORTED_OPERATION",
                                format!("Part `{requested}` is linked; attach a generator to a local part"),
                            )
                            .with_details(json!({"part": requested})));
                        }
                        Some(requested.to_owned())
                    }
                    None => document
                        .parts
                        .iter()
                        .find(|part| part.link.is_none())
                        .map(|part| part.id.clone()),
                }
            } else {
                None
            };
            let mut attached_feature: Option<(String, String)> = None;
            if attach && let Some(part_id) = target_part.as_deref() {
                let part_ref = document
                    .parts
                    .iter()
                    .find(|part| part.id == part_id)
                    .expect("validated target part");
                let id = match feature_id {
                    Some(explicit) => {
                        if part_ref.features.iter().any(|item| item.id == explicit) {
                            return Err(Error::domain(
                                "DUPLICATE_ID",
                                format!("Feature `{explicit}` already exists"),
                            )
                            .with_details(json!({"part": part_id, "feature": explicit})));
                        }
                        explicit.to_owned()
                    }
                    None => {
                        let base_id = "feat:generator";
                        let mut candidate = base_id.to_owned();
                        let mut suffix = 1;
                        while part_ref.features.iter().any(|item| item.id == candidate) {
                            suffix += 1;
                            candidate = format!("{base_id}-{suffix}");
                        }
                        candidate
                    }
                };
                attached_feature = Some((part_id.to_owned(), id));
            } else if feature_id.is_some() {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "feature_id needs attach=true and a local part",
                ));
            }
            let set = crate::native::Edit::SetGenerator {
                name: name.to_owned(),
                generator,
            };
            let edit = if let Some((part_id, feature_id)) = &attached_feature {
                let feature = crate::native::doc::Feature {
                    id: feature_id.clone(),
                    kind: "generator".into(),
                    operation: None,
                    suppressed: false,
                    params: BTreeMap::from([("generator".into(), json!(name))]),
                };
                crate::native::Edit::Batch {
                    edits: vec![
                        set,
                        crate::native::Edit::AddFeature {
                            part: part_id.clone(),
                            feature,
                            index: None,
                        },
                    ],
                }
            } else {
                set
            };
            let mut session =
                crate::native::Session::new_with_sources(document, (*inputs.files).clone())?;
            let mut preview = session.commit(0, edit)?;
            preview.compiled = crate::native::project::compile_entry(
                session.document(),
                &inputs.entry_point,
                &inputs,
            )?;
            let source = String::from_utf8(session.document().to_bytes()?)
                .expect("native document is UTF-8");
            inputs.files.insert(inputs.entry_point.clone(), source);
            inputs.parameters = serde_json::to_value(&preview.compiled.parameters)?;
            crate::portable::validate_inputs(&inputs)?;
            self.validate_asset_budget(&inputs).await?;
            let draft = Self::input_draft(inputs, base, actor);
            let approval_dir =
                approval_directory(&self.root, ws.stored.project_directory(), workspace_id);
            let definition = session
                .document()
                .generators
                .get(name)
                .expect("generator was staged");
            let state = crate::native::generator::execution_state(
                Some(&approval_dir),
                name,
                definition,
                &draft.inputs.files,
            );
            let pending_entries = crate::native::generator::pending_approvals(
                session.document(),
                &draft.inputs.files,
                Some(&approval_dir),
            );
            let feature_id_value = attached_feature.as_ref().map(|(_, id)| id.clone());
            let part_id_value = attached_feature.as_ref().map(|(part, _)| part.clone());
            let pending_entry = pending_entries
                .iter()
                .find(|entry| {
                    entry["generator"] == json!(name)
                        && feature_id_value
                            .as_ref()
                            .is_none_or(|feature| entry["feature"] == json!(feature))
                })
                .cloned();
            let on_this_project = state == crate::native::generator::ExecutionState::Trusted;
            let approval = json!({
                "generator": name,
                "feature": feature_id_value,
                "part": part_id_value,
                "api": definition.api,
                "runtime": crate::native::generator::RUNTIME_ID,
                "outputs": definition.outputs,
                "state": state.as_str(),
                "approved": on_this_project,
                "effects": GENERATOR_EFFECTS,
                "origin": GENERATOR_ORIGIN,
            });
            let pending_approval = pending_entry.map(|entry| {
                json!({
                    "generator": entry["generator"],
                    "feature": entry["feature"],
                    "part": entry["part"],
                    "api": entry["api"],
                    "runtime": entry["runtime"],
                    "source_kind": entry["source_kind"],
                    "outputs": entry["outputs"],
                    "state": entry["state"],
                    "approved": entry["approved"],
                    "effects": entry["effects"],
                    "origin": entry["origin"],
                })
            });
            let generated_features: Vec<Value> = preview
                .compiled
                .plan
                .parts
                .iter()
                .flat_map(|part| part.features.iter())
                .filter_map(|feature| {
                    let generated = feature.generated.as_ref()?;
                    if generated.generator != name {
                        return None;
                    }
                    Some(json!({
                        "id": feature.id,
                        "kind": feature.kind,
                        "operation": feature.operation,
                        "params": feature.params,
                        "output": generated.output,
                        "owner_feature": generated.owner_feature,
                        "generator_key": generated.generator_key,
                        "key": generated.key,
                    }))
                })
                .collect();
            let feature_value = attached_feature.as_ref().map(|(part, id)| {
                json!({
                    "id": id,
                    "part": part,
                    "kind": "generator",
                    "params": {"generator": name},
                })
            });
            let reply = json!({
                "draft_id": draft.id,
                "revision": base,
                "document_digest": preview.digest,
                "generator": name,
                "feature": feature_value,
                "generated_features": generated_features,
                "outputs": outputs,
                "approval": approval,
                "pending_approval": pending_approval,
                "changes": preview.changes,
            });
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            (draft, reply)
        };
        let job = if build {
            match self.build(workspace_id, base, &draft.id, actor).await {
                Ok(job) => Some(job),
                Err(error) => {
                    let mut details = match &error {
                        Error::Domain { details, .. } if details.is_object() => details.clone(),
                        _ => json!({}),
                    };
                    if let Some(object) = details.as_object_mut() {
                        object
                            .entry("draft_id".to_string())
                            .or_insert_with(|| json!(draft.id));
                        object
                            .entry("revision".to_string())
                            .or_insert_with(|| json!(base));
                        object
                            .entry("generator".to_string())
                            .or_insert_with(|| json!(name));
                    }
                    return Err(error.with_details(details));
                }
            }
        } else {
            None
        };
        Ok((reply, job))
    }

    async fn native_generator_context(
        &self,
        workspace_id: &str,
        generator_id: &str,
    ) -> Result<(crate::native::Document, Inputs, PathBuf)> {
        let all = self.workspace(workspace_id).await?;
        let ws = all
            .get(workspace_id)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        let directory = approval_directory(&self.root, ws.stored.project_directory(), workspace_id);
        let current = ws.stored.current.clone();
        let mut candidates = vec![ws.stored.current_revision().inputs.clone()];
        let draft_ids: Vec<String> = ws
            .stored
            .drafts
            .headers()
            .map(|(id, _)| id.clone())
            .collect();
        for id in draft_ids {
            if let Ok(draft) = ws.stored.drafts.load(&id).await
                && draft.base_revision == current
            {
                candidates.push(draft.inputs.clone());
            }
        }
        let mut first_document = None;
        let mut current_candidate = None;
        let mut draft_candidates = Vec::new();
        for (index, inputs) in candidates.into_iter().enumerate() {
            let mut document =
                crate::native::project::document_from_inputs(&inputs)?.ok_or_else(|| {
                    Error::domain(
                        "UNSUPPORTED_OPERATION",
                        "This workspace is not a native model",
                    )
                })?;
            crate::native::project::apply_overrides(&mut document, &inputs.parameters)?;
            if let Some(generator) = document.generators.get(generator_id) {
                let approved = crate::native::generator::is_approved(
                    &directory,
                    generator_id,
                    generator,
                    &inputs.files,
                );
                if index == 0 {
                    current_candidate = Some((document, inputs, approved));
                } else {
                    draft_candidates.push((document, inputs, approved));
                }
            } else if first_document.is_none() {
                first_document = Some((document, inputs));
            }
        }
        if let Some((document, inputs, approved)) = current_candidate {
            if approved
                && let Some(index) = draft_candidates
                    .iter()
                    .position(|(_, _, approved)| !*approved)
            {
                let (pending, pending_inputs, _) = draft_candidates.remove(index);
                return Ok((pending, pending_inputs, directory));
            }
            return Ok((document, inputs, directory));
        }
        if !draft_candidates.is_empty() {
            let (document, inputs, _) = draft_candidates.remove(0);
            return Ok((document, inputs, directory));
        }
        // Fall back to the current native document so a missing generator is
        // reported against the effective model, not as an unsupported workspace.
        let (mut document, inputs) = first_document.ok_or_else(|| {
            Error::domain(
                "UNSUPPORTED_OPERATION",
                "This workspace is not a native model",
            )
        })?;
        crate::native::project::apply_overrides(&mut document, &inputs.parameters)?;
        Err(Error::domain(
            "UNKNOWN_REFERENCE",
            format!("Unknown generator `{generator_id}`"),
        )
        .with_details(json!({"generator": generator_id})))
    }

    /// Record the user's approval for one generator's current source digest.
    pub async fn approve_native_generator(
        &self,
        workspace_id: &str,
        generator_id: &str,
        actor: &str,
    ) -> Result<Value> {
        let _memory = self.pin_workspace(workspace_id).await?;
        self.ensure_actor_active(actor)?;
        let (document, inputs, directory) = self
            .native_generator_context(workspace_id, generator_id)
            .await?;
        let generator = document
            .generators
            .get(generator_id)
            .cloned()
            .ok_or_else(|| {
                Error::domain(
                    "UNKNOWN_REFERENCE",
                    format!("Unknown generator `{generator_id}`"),
                )
                .with_details(json!({"generator": generator_id}))
            })?;
        let approval = crate::native::generator::approve_generator(
            &directory,
            generator_id,
            &generator,
            &inputs.files,
        )?;
        let state = crate::native::generator::execution_state(
            Some(&directory),
            generator_id,
            &generator,
            &inputs.files,
        );
        let pending =
            crate::native::generator::pending_approvals(&document, &inputs.files, Some(&directory));
        Ok(json!({
            "workspace_id": workspace_id,
            "generator": generator_id,
            "state": state.as_str(),
            "approved": state == crate::native::generator::ExecutionState::Trusted,
            "effects": GENERATOR_EFFECTS,
            "origin": GENERATOR_ORIGIN,
            "approval": approval,
            "pending_approvals": pending,
        }))
    }

    /// Revoke any local approval for one generator, returning it to inspect-only.
    pub async fn revoke_native_generator(
        &self,
        workspace_id: &str,
        generator_id: &str,
        actor: &str,
    ) -> Result<Value> {
        let _memory = self.pin_workspace(workspace_id).await?;
        self.ensure_actor_active(actor)?;
        let (document, inputs, directory) = self
            .native_generator_context(workspace_id, generator_id)
            .await?;
        let generator = document
            .generators
            .get(generator_id)
            .cloned()
            .ok_or_else(|| {
                Error::domain(
                    "UNKNOWN_REFERENCE",
                    format!("Unknown generator `{generator_id}`"),
                )
                .with_details(json!({"generator": generator_id}))
            })?;
        crate::native::generator::revoke_generator(&directory, generator_id)?;
        let state = crate::native::generator::execution_state(
            Some(&directory),
            generator_id,
            &generator,
            &inputs.files,
        );
        let pending =
            crate::native::generator::pending_approvals(&document, &inputs.files, Some(&directory));
        Ok(json!({
            "workspace_id": workspace_id,
            "generator": generator_id,
            "state": state.as_str(),
            "approved": state == crate::native::generator::ExecutionState::Trusted,
            "effects": GENERATOR_EFFECTS,
            "origin": GENERATOR_ORIGIN,
            "approval": Value::Null,
            "pending_approvals": pending,
        }))
    }
    /// Create the default native scratchpad and build its starter solid.
    /// A failed build keeps the workspace for repair; it never falls back to
    /// a Python interpreter.
    pub async fn create_native_workspace(&self, actor: &str, name: &str) -> Result<String> {
        let inputs = crate::native::project::starter_inputs(name)?;
        let workspace_id = self.create_workspace(actor).await?;
        let project = self.get_project(&workspace_id).await?;
        let base_revision = project["revision"].as_str().unwrap().to_string();
        let draft = {
            let mut workspaces = self.workspace(&workspace_id).await?;
            let ws = workspaces.get_mut(&workspace_id).unwrap();
            let draft = Self::input_draft(inputs, &base_revision, actor);
            let mut next = ws.stored.clone();
            next.title = Some(name.to_string());
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            draft
        };
        let job = self
            .build(&workspace_id, &base_revision, &draft.id, actor)
            .await?;
        let job = self
            .wait_job(
                &workspace_id,
                &job.id,
                std::time::Duration::from_secs(60),
                actor,
            )
            .await?;
        if job.state != crate::JobState::Succeeded {
            return Err(Error::domain(
                "BUILD_FAILED",
                format!(
                    "The native starter did not build: {}",
                    job.diagnostics["message"]
                        .as_str()
                        .unwrap_or("unknown geometry failure")
                ),
            )
            .with_details(job.diagnostics));
        }
        Ok(workspace_id)
    }

    /// Open a native document as a staged revision. The document is validated
    /// and compiled before any OCCT worker starts.
    pub async fn open_native(&self, entry: &Path, actor: &str) -> Result<OpenedProject> {
        let entry = entry.canonicalize()?;
        let directory = entry.parent().unwrap().to_path_buf();
        if directory.join("project.json").exists() {
            return self.open_project(directory, actor).await;
        }
        let read = entry.clone();
        let (inputs, blobs) =
            blocking(move || crate::native::project::read_file_inputs_with_blobs(&read)).await?;
        if !blobs.is_empty() {
            let blob_directory = self.root.join("blobs");
            blocking(move || crate::portable::store_blobs(&blob_directory, &blobs)).await?;
        }
        let title = inputs
            .files
            .get(&inputs.entry_point)
            .and_then(|source| crate::native::Document::parse(source.as_bytes()).ok())
            .map(|document| document.name);
        let workspace_id = self.create_workspace(actor).await?;
        let project = self.get_project(&workspace_id).await?;
        let base_revision = project["revision"].as_str().unwrap().to_string();
        let mut workspaces = self.workspace(&workspace_id).await?;
        let ws = workspaces.get_mut(&workspace_id).unwrap();
        let draft = Self::input_draft(inputs, &base_revision, actor);
        let mut next = ws.stored.clone();
        next.title = title;
        next.drafts.insert(draft.id.clone(), draft.clone());
        self.persist(&next).await?;
        ws.stored = next;
        Ok(OpenedProject {
            workspace_id,
            base_revision,
            draft,
        })
    }
}

/// One history row of `revision`, labelled by what changed from its parent.
pub(crate) fn history_entry(
    stored: &StoredWorkspace,
    id: &str,
    revision: &crate::snapshots::Summary,
) -> Value {
    let job = stored
        .jobs
        .values()
        .find(|job| job.resulting_revision.as_deref() == Some(id));
    let label = if revision.restored_from.is_some() {
        "Restored earlier model".to_string()
    } else if let Some(parent) = revision
        .parent
        .as_ref()
        .and_then(|id| stored.revisions.header(id))
    {
        let added_assets = revision
            .assets
            .keys()
            .filter(|name| !parent.assets.contains_key(*name))
            .collect::<Vec<_>>();
        let parameters = revision
            .parameters
            .as_object()
            .map(|parameters| {
                parameters
                    .iter()
                    .filter(|(name, value)| parent.parameters.get(*name) != Some(*value))
                    .map(|(name, _)| name.replace('_', " "))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let changed_files = revision
            .source_hashes
            .iter()
            .filter(|(name, source)| parent.source_hashes.get(*name) != Some(*source))
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        let added = revision
            .part_names
            .iter()
            .filter(|name| !parent.part_names.contains(name))
            .cloned()
            .collect::<Vec<_>>();
        let removed = parent
            .part_names
            .iter()
            .filter(|name| !revision.part_names.contains(name))
            .cloned()
            .collect::<Vec<_>>();
        if let Some((label, _)) = revision
            .mesh_step
            .as_ref()
            .filter(|step| parent.mesh_step.as_ref() != Some(*step))
        {
            label.clone()
        } else if !added_assets.is_empty() {
            format!(
                "Imported {}",
                added_assets
                    .iter()
                    .map(|path| path.rsplit('/').next().unwrap_or(path))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else if !added.is_empty() {
            format!("Added {}", added.join(", ").replace('_', " "))
        } else if !removed.is_empty() {
            format!("Removed {}", removed.join(", ").replace('_', " "))
        } else if !parameters.is_empty() {
            format!("Adjusted {}", parameters.join(", "))
        } else if !changed_files.is_empty() {
            let names = &revision.part_names;
            if names.len() == 1 {
                format!("Updated {}", names[0].replace('_', " "))
            } else {
                format!("Edited {}", changed_files.join(", "))
            }
        } else {
            "Rebuilt model".into()
        }
    } else {
        "Initial model".into()
    };
    json!({"label":label,"revision":id,"restored":revision.restored_from.is_some(),"initial":revision.parent.is_none(),"actor":revision.actor,"parts":revision.part_count,"created_at":job.map(|job|job.created_at)})
}

impl Core {
    pub async fn model_history(&self, workspace: &str) -> Result<Value> {
        let all = self.workspace_metadata(workspace).await?;
        let ws = all
            .get(workspace)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        let mut entries = Vec::new();
        let mut cursor = Some(ws.stored.current.as_str());
        while let Some(id) = cursor {
            let Some(revision) = ws.stored.revisions.header(id) else {
                break;
            };
            entries.push(history_entry(&ws.stored, id, revision));
            cursor = revision.parent.as_deref();
            if entries.len() >= 100 {
                break;
            }
        }
        Ok(json!(entries))
    }
    pub async fn workspace_summaries(&self) -> Value {
        let workspaces = self.workspaces.lock().await;
        let mut candidates = workspaces.values().collect::<Vec<_>>();
        candidates.sort_by(|a, b| b.stored.id.cmp(&a.stored.id));
        let mut seen = std::collections::HashSet::new();
        let mut summaries=candidates.into_iter().filter(|ws| {
            if ws.stored.ephemeral { return false; }
            let has_content = ws.archived.as_ref().map_or_else(
                || {
                    ws.stored
                        .revisions
                        .header(&ws.stored.current)
                        .is_some_and(|header| header.has_content)
                        || !ws.stored.jobs.is_empty()
                        || !ws.stored.recordings.is_empty()
                        || !ws.stored.requirements.is_empty()
                },
                |catalog| catalog.has_content,
            );
            if !has_content { return false; }

            // Model-view tabs share the project folder with the root workspace. Keep every
            // view so dock restore can remount them; only collapse duplicate roots.
            if ws.stored.model_parent.is_some() {
                return true;
            }
            let Some(binding) = ws.stored.project.as_ref() else { return true; };
            let directory = binding.directory.canonicalize().unwrap_or_else(|_| binding.directory.clone());
            seen.insert(directory)
        }).map(|ws|json!({
            "workspace_id":ws.stored.id,
            "name":ws.stored.project.as_ref().and_then(|binding|binding.directory.file_name()).map(|name|name.to_string_lossy().to_string()).or_else(||ws.stored.title.clone()).unwrap_or_else(||"Untitled".into()),
            "project_directory":ws.stored.project_directory().map(|directory|directory.to_string_lossy()),
            "running":ws.stored.jobs.values().filter(|job|matches!(job.state,crate::JobState::Queued|crate::JobState::Running)).count()
        })).collect::<Vec<_>>();
        summaries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        json!(summaries)
    }
    /// Every visible workspace with its name, folder and model file, for agent listings.
    /// Unlike [`Self::workspace_summaries`] nothing is collapsed or hidden: an agent may
    /// need an empty or duplicate workspace it just created.
    pub(crate) async fn workspace_listing(&self) -> Vec<crate::project_result::WorkspaceSummary> {
        let focused = self.focused_workspace().await;
        let workspaces = self.workspaces.lock().await;
        let mut listing = workspaces
            .values()
            .filter(|ws| !ws.stored.ephemeral)
            .map(|ws| {
                let stored = &ws.stored;
                let directory = stored.project_directory();
                let name = stored
                    .project
                    .as_ref()
                    .and_then(|binding| binding.directory.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
                    .or_else(|| stored.title.clone())
                    .unwrap_or_else(|| "Untitled".into());
                let entry_point = stored
                    .model_parent
                    .as_ref()
                    .and_then(|_| stored.revisions.header(&stored.current))
                    .map(|header| header.entry_point.clone())
                    .filter(|entry| !entry.is_empty())
                    .or_else(|| stored.native_entry.clone());
                crate::project_result::WorkspaceSummary {
                    focused: focused.as_deref() == Some(stored.id.as_str()),
                    workspace_id: stored.id.clone(),
                    name,
                    project_directory: directory.map(|path| path.to_string_lossy().into_owned()),
                    model_parent: stored.model_parent.clone(),
                    entry_point,
                }
            })
            .collect::<Vec<_>>();
        listing.sort_by(|a, b| {
            b.focused
                .cmp(&a.focused)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.project_directory.cmp(&b.project_directory))
                .then_with(|| a.model_parent.is_some().cmp(&b.model_parent.is_some()))
                .then_with(|| a.entry_point.cmp(&b.entry_point))
                .then_with(|| a.workspace_id.cmp(&b.workspace_id))
        });
        listing
    }
    pub async fn focused_workspace(&self) -> Option<String> {
        let bytes = tokio::fs::read(self.root.join("ui.json")).await.ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        let workspace = value["workspace_id"].as_str()?;
        self.workspaces
            .lock()
            .await
            .contains_key(workspace)
            .then(|| workspace.to_string())
    }
    pub async fn focus_workspace(&self, workspace: &str) -> Result<()> {
        if !self.workspaces.lock().await.contains_key(workspace) {
            return Err(Error::domain("APP_UNAVAILABLE", "Unknown workspace"));
        }
        let temporary = self.root.join(format!(".ui-{}.tmp", id()));
        tokio::fs::write(
            &temporary,
            serde_json::to_vec(&json!({"workspace_id":workspace}))?,
        )
        .await?;
        crate::platform::rename_async(temporary, self.root.join("ui.json")).await?;
        Ok(())
    }
    /// Removes a workspace from Cadpad's recent list and deletes managed app data.
    /// Bound project folders on disk are left untouched.
    pub async fn forget_workspace(&self, workspace: &str) -> Result<()> {
        self.requirement_runs.forget(workspace);
        self.placement_searches.forget(workspace);
        self.clear_recovery_failure(workspace);
        self.forget_requirement_views(workspace).await;
        let ui_points_here = tokio::fs::read(self.root.join("ui.json"))
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| value["workspace_id"].as_str().map(|id| id == workspace))
            .unwrap_or(false);
        let (directory, remaining) = {
            let mut workspaces = self.workspaces.lock().await;
            let Some(mut ws) = workspaces.remove(workspace) else {
                return Err(Error::domain("APP_UNAVAILABLE", "Unknown workspace"));
            };
            for send in ws.cancellation.values() {
                let _ = send.send(true);
            }
            drop(ws.worker.take());
            ws.worker_binary = None;
            let directory = self.root.join("workspaces").join(workspace);
            let remaining = workspaces
                .values()
                .filter(|ws| !ws.stored.ephemeral)
                .map(|ws| ws.stored.id.clone())
                .collect::<Vec<_>>();
            (directory, remaining)
        };
        if tokio::fs::try_exists(&directory).await.unwrap_or(false) {
            tokio::fs::remove_dir_all(&directory).await?;
        }
        if ui_points_here {
            if let Some(next) = remaining.first() {
                self.focus_workspace(next).await?;
            } else {
                let _ = tokio::fs::remove_file(self.root.join("ui.json")).await;
            }
        }
        Ok(())
    }
    pub async fn forget_workspaces(&self) -> Result<usize> {
        let ids = self.list_workspaces().await;
        for id in &ids {
            self.forget_workspace(id).await?;
        }
        Ok(ids.len())
    }
}

impl Core {
    pub(crate) async fn validate_asset_budget(&self, inputs: &Inputs) -> Result<()> {
        let mut total = inputs
            .files
            .values()
            .map(|source| source.len() as u64)
            .sum::<u64>();
        for digest in inputs.assets.values() {
            if !portable::valid_hash(digest) {
                return Err(Error::domain("INVALID_REQUEST", "Invalid asset digest"));
            }
            let metadata = tokio::fs::metadata(self.root.join("blobs").join(digest)).await?;
            if !metadata.is_file() || metadata.len() > portable::ASSET_LIMIT as u64 {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Managed asset exceeds 256 MiB or is not a regular file",
                ));
            }
            total += metadata.len();
            if total > portable::TOTAL_LIMIT as u64 {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Project exceeds 1 GiB input limit",
                ));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// K02 targeted native reads
// ---------------------------------------------------------------------------

/// Filters shared by `get_native_document` and `native_graph` so a model can
/// read only the parameters, features, occurrences or diagnostics it needs
/// instead of the whole project source.
#[derive(Clone, Debug, Default)]
pub struct NativeReadFilter {
    pub parameter: Option<String>,
    pub feature: Option<String>,
    pub occurrence: Option<String>,
    pub selection: Vec<String>,
    pub diagnostics: bool,
}

impl NativeReadFilter {
    pub fn is_targeted(&self) -> bool {
        self.parameter.is_some()
            || self.feature.is_some()
            || self.occurrence.is_some()
            || !self.selection.is_empty()
    }

    pub fn summary(&self) -> Value {
        let mut summary = serde_json::Map::new();
        if let Some(parameter) = &self.parameter {
            summary.insert("parameter".into(), json!(parameter));
        }
        if let Some(feature) = &self.feature {
            summary.insert("feature".into(), json!(feature));
        }
        if let Some(occurrence) = &self.occurrence {
            summary.insert("occurrence".into(), json!(occurrence));
        }
        if !self.selection.is_empty() {
            summary.insert("selection".into(), json!(self.selection));
        }
        if self.diagnostics {
            summary.insert("diagnostics".into(), json!(true));
        }
        Value::Object(summary)
    }
}

/// Edge queries use role names, so a few ids per role are enough here; a dense
/// role can own tens of thousands of faces. `list_feature_faces` pages the rest.
const FACE_ROLE_IDS: usize = 16;

/// Cut long face lists short and return the full counts of those cut.
fn truncate_face_roles(
    roles: &mut BTreeMap<String, BTreeMap<String, Vec<String>>>,
) -> BTreeMap<String, BTreeMap<String, usize>> {
    let mut truncated: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for (part, part_roles) in roles {
        for (role, faces) in part_roles {
            if faces.len() > FACE_ROLE_IDS {
                truncated
                    .entry(part.clone())
                    .or_default()
                    .insert(role.clone(), faces.len());
                faces.truncate(FACE_ROLE_IDS);
            }
        }
    }
    truncated
}

/// Published queryable face roles from the built model's feature map, keyed
/// by part id then `<feature-id>/<role>`, keeping only `face:N` entities.
/// Unqualified `top`/`bottom` aliases are omitted because edge queries use
/// `<feature-id>/<role>`.
fn published_face_roles(
    model: &Value,
    included: Option<&std::collections::BTreeSet<String>>,
) -> BTreeMap<String, BTreeMap<String, Vec<String>>> {
    let mut roles: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for part in model["parts"].as_array().into_iter().flatten() {
        let part_id = part["native"]["part"]
            .as_str()
            .or_else(|| part["instance_id"].as_str())
            .unwrap_or("");
        if part_id.is_empty() {
            continue;
        }
        let part_included = included.is_none_or(|set| set.contains(&format!("part:{part_id}")));
        let Some(features) = part["features"].as_object() else {
            continue;
        };
        let mut part_roles = BTreeMap::new();
        for (role, ids) in features {
            let Some((feature_id, _)) = role.split_once('/') else {
                continue;
            };
            if let Some(set) = included
                && !part_included
                && !set.contains(&format!("feature:{part_id}/{feature_id}"))
            {
                continue;
            }
            let faces: Vec<String> = ids
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|id| id.starts_with("face:"))
                .map(str::to_owned)
                .collect();
            if !faces.is_empty() {
                part_roles.insert(role.clone(), faces);
            }
        }
        if !part_roles.is_empty() {
            roles
                .entry(part_id.to_owned())
                .or_default()
                .extend(part_roles);
        }
    }
    roles
}

fn describe_node(
    compiled: &crate::native::doc::Compiled,
    node: &crate::native::doc::Node,
) -> Value {
    let mut seen = std::collections::BTreeSet::new();
    let mut frontier = vec![node.id.clone()];
    let mut instances = Vec::new();
    while let Some(id) = frontier.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(instance) = id.strip_prefix("occurrence:") {
            instances.push(instance.to_owned());
        }
        if let Some(dependents) = compiled.reverse.get(&id) {
            frontier.extend(dependents.iter().cloned());
        }
    }
    instances.sort();
    instances.dedup();
    json!({
        "id": node.id,
        "kind": node.kind,
        "key": node.key,
        "dependencies": node.dependencies,
        "affected_instances": instances,
    })
}

/// Resolve the node IDs relevant to a filter: the matching seeds plus their
/// upstream dependencies and downstream dependents. `None` means unfiltered.
fn included_node_ids(
    compiled: &crate::native::doc::Compiled,
    filter: &NativeReadFilter,
) -> Option<std::collections::BTreeSet<String>> {
    if !filter.is_targeted() {
        return None;
    }
    let mut seeds = std::collections::BTreeSet::new();
    for node in &compiled.nodes {
        if let Some(parameter) = &filter.parameter
            && node.kind == "parameter"
            && node.id == format!("parameter:{parameter}")
        {
            seeds.insert(node.id.clone());
        }
        if let Some(feature) = &filter.feature
            && (node.kind == "feature" || node.kind == "generator")
            && let Some(rest) = node.id.strip_prefix("feature:")
            && let Some((_, id)) = rest.rsplit_once('/')
            && (id == feature
                || id.starts_with(&format!("{feature}__"))
                || id.starts_with(&format!("{feature}:")))
        {
            seeds.insert(node.id.clone());
        }
        if let Some(occurrence) = &filter.occurrence
            && node.kind == "occurrence"
            && node.id == format!("occurrence:{occurrence}")
        {
            seeds.insert(node.id.clone());
        }
        if let Some(occurrence) = &filter.occurrence
            && let Some(base) = base_occurrence_id(occurrence)
            && node.kind == "occurrence"
            && node.id == format!("occurrence:{base}")
        {
            seeds.insert(node.id.clone());
        }
    }
    for selected in &filter.selection {
        for node in &compiled.nodes {
            if node.kind == "occurrence" && node.id == format!("occurrence:{selected}") {
                seeds.insert(node.id.clone());
            }
        }
        for occurrence in &compiled.plan.occurrences {
            if occurrence.id == *selected || occurrence.name == *selected {
                let base = base_occurrence_id(&occurrence.id).unwrap_or(&occurrence.id);
                seeds.insert(format!("occurrence:{base}"));
            }
        }
    }
    let mut included = std::collections::BTreeSet::new();
    let mut stack: Vec<String> = seeds.into_iter().collect();
    while let Some(id) = stack.pop() {
        if !included.insert(id.clone()) {
            continue;
        }
        if let Some(node) = compiled.nodes.iter().find(|node| node.id == id) {
            stack.extend(node.dependencies.iter().cloned());
        }
        if let Some(dependents) = compiled.reverse.get(&id) {
            stack.extend(dependents.iter().cloned());
        }
    }
    Some(included)
}

/// Strip the `[index]` suffix that patterned occurrence instances carry to
/// recover the base occurrence ID stored on graph nodes.
fn base_occurrence_id(id: &str) -> Option<&str> {
    let open = id.rfind('[')?;
    if !id.ends_with(']') || open == 0 {
        return None;
    }
    id[open + 1..id.len() - 1]
        .chars()
        .all(|ch| ch.is_ascii_digit())
        .then_some(&id[..open])
}

fn native_assembly_summary(
    document: &crate::native::Document,
    compiled: &crate::native::doc::Compiled,
) -> Option<Value> {
    let has_records = !document.mates.is_empty()
        || !compiled.plan.joints.is_empty()
        || !compiled.plan.constraints.is_empty()
        || !compiled.plan.mounts.is_empty();
    if !has_records && compiled.plan.assembly.is_none() {
        return None;
    }
    let mut value = compiled.plan.assembly.clone().unwrap_or_else(|| json!({}));
    if let Some(object) = value.as_object_mut() {
        object
            .entry("mates".to_string())
            .or_insert_with(|| json!(document.mates));
        object
            .entry("joints".to_string())
            .or_insert_with(|| json!(compiled.plan.joints));
        object
            .entry("constraints".to_string())
            .or_insert_with(|| json!(compiled.plan.constraints));
        object
            .entry("mounts".to_string())
            .or_insert_with(|| json!(compiled.plan.mounts));
        object
            .entry("motion_gated".to_string())
            .or_insert_with(|| json!(true));
    }
    Some(value)
}

fn graph_diagnostics(
    compiled: &crate::native::doc::Compiled,
    included: Option<&std::collections::BTreeSet<String>>,
) -> Vec<Value> {
    let mut diagnostics = Vec::new();
    for part in &compiled.plan.parts {
        for feature in &part.features {
            let node = format!("feature:{}/{}", part.id, feature.id);
            let visible = |id: &str| included.is_none_or(|set| set.contains(id));
            if !visible(&node) && feature.generated.is_none() {
                continue;
            }
            if feature.suppressed {
                diagnostics.push(json!({
                    "severity": "info",
                    "code": "SUPPRESSED_FEATURE",
                    "part": part.id,
                    "feature": feature.id,
                    "kind": feature.kind,
                }));
            }
            if let Some(generated) = &feature.generated {
                diagnostics.push(json!({
                    "severity": "info",
                    "code": "GENERATED_FEATURE",
                    "part": part.id,
                    "feature": feature.id,
                    "owner_feature": generated.owner_feature,
                    "generator": generated.generator,
                    "generator_key": generated.generator_key,
                    "key": generated.key,
                    "line": generated.line,
                    "column": generated.column,
                    "source_kind": generated.source_kind,
                    "source_path": generated.source_path,
                    "source_digest": generated.source_digest,
                    "document_revision": generated.document_revision,
                    "output": generated.output,
                }));
            }
        }
        for reference in &part.references {
            let node = format!("reference:{}/{}", part.id, reference.id);
            if included.is_some() && !included.unwrap().contains(&node) {
                continue;
            }
            diagnostics.push(json!({
                "severity": "info",
                "code": "REFERENCE",
                "part": part.id,
                "reference": reference.id,
                "feature": reference.feature,
                "role": reference.role,
                "expected": reference.expected,
            }));
        }
    }
    diagnostics
}
