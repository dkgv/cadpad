//! Model views of project `.cadpad` files.
//!
//! A native file opened from a project is a model view of that project: it
//! carries the folder binding and every project file, with its own `.cadpad`
//! as the entry point. These helpers find the existing view of a file again
//! and save a view back to its one file.
//!
//! Saving writes only the view's own file, guarded by compare-and-swap against
//! the bytes Cadpad last saved there. A whole-project save would also write the
//! view's copies of every other file, which go stale as soon as another view
//! of the same project saves; per-file saves let many native files of one
//! project be edited side by side.
use crate::{Error, Job, JobKind, JobState, Result, portable};
use std::{collections::BTreeMap, path::PathBuf};

async fn blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| Error::domain("IO_ERROR", error.to_string()))?
}

fn read_text(directory: PathBuf, entry: String) -> Result<Option<String>> {
    let root = directory.canonicalize()?;
    let path = portable::checked_path(&root, &entry)?;
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl crate::Core {
    /// Whether this workspace is a model view of a project `.cadpad` file.
    pub(crate) async fn is_native_view(&self, workspace_id: &str) -> Result<bool> {
        let all = self.workspace(workspace_id).await?;
        let stored = &all
            .get(workspace_id)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?
            .stored;
        Ok(stored.native_entry.is_some() && stored.model_parent.is_some() && stored.project.is_some())
    }

    /// The existing view of `entry` in `workspace`'s project, with the job that
    /// built (or is building) its current revision. A view is reused while its
    /// copy of the file matches disk, or while it holds edits not yet saved.
    pub(crate) async fn reusable_native_view(
        &self,
        workspace: &str,
        entry: &str,
        actor: &str,
    ) -> Result<Option<(String, Job)>> {
        let (parent, directory) = {
            let all = self.workspace(workspace).await?;
            let stored = &all
                .get(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?
                .stored;
            (
                stored.model_parent.clone().unwrap_or_else(|| workspace.to_owned()),
                stored.project.as_ref().map(|binding| binding.directory.clone()),
            )
        };
        let Some(directory) = directory else {
            return Ok(None);
        };
        // Loaded views first: they need no rehydration.
        let candidates = {
            let all = self.workspaces.lock().await;
            let mut candidates = all
                .iter()
                .filter(|(_, ws)| {
                    let stored = &ws.stored;
                    !stored.ephemeral
                        && stored.model_parent.as_deref() == Some(parent.as_str())
                        && stored.native_entry.as_deref() == Some(entry)
                        && stored
                            .project
                            .as_ref()
                            .is_some_and(|binding| binding.directory == directory)
                })
                .map(|(id, ws)| (ws.archived.is_some(), id.clone()))
                .collect::<Vec<_>>();
            candidates.sort();
            candidates.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
        };
        if candidates.is_empty() {
            return Ok(None);
        }
        let mut disk_cache: BTreeMap<String, Option<String>> = BTreeMap::new();
        for id in candidates {
            let (current_entry, closure_expected, dirty, job) = {
                let all = self.workspace(&id).await?;
                let Some(ws) = all.get(&id) else { continue };
                let stored = &ws.stored;
                let current = stored.current_revision();
                if current.inputs.entry_point != entry {
                    continue;
                }
                let dirty = stored
                    .project
                    .as_ref()
                    .is_some_and(|binding| binding.saved_revision != stored.current);
                let closure = crate::native::project::native_dependency_closure(
                    entry,
                    &current.inputs.files,
                );
                let expected = closure
                    .into_iter()
                    .map(|path| {
                        let content = current.inputs.files.get(&path).cloned();
                        (path, content)
                    })
                    .collect::<Vec<_>>();
                let job = stored
                    .jobs
                    .values()
                    .filter(|job| matches!(job.kind, JobKind::Build))
                    .filter(|job| {
                        matches!(job.state, JobState::Queued | JobState::Running)
                            || (job.state == JobState::Succeeded
                                && job.resulting_revision.as_deref()
                                    == Some(stored.current.as_str()))
                    })
                    .max_by_key(|job| job.created_at)
                    .cloned();
                (current.inputs.entry_point.clone(), expected, dirty, job)
            };
            if current_entry != entry {
                continue;
            }
            let Some(job) = job else {
                continue;
            };
            let in_sync = if dirty {
                false
            } else {
                let missing = closure_expected
                    .iter()
                    .filter(|(path, _)| !disk_cache.contains_key(path))
                    .map(|(path, _)| path.clone())
                    .collect::<Vec<_>>();
                if !missing.is_empty() {
                    let directory = directory.clone();
                    let read = blocking(move || {
                        missing
                            .into_iter()
                            .map(|path| {
                                let content = read_text(directory.clone(), path.clone())?;
                                Ok((path, content))
                            })
                            .collect::<Result<Vec<_>>>()
                    })
                    .await?;
                    for (path, content) in read {
                        disk_cache.insert(path, content);
                    }
                }
                closure_expected.iter().all(|(path, expected)| {
                    expected.is_some()
                        && disk_cache.get(path).and_then(|v| v.as_ref()) == expected.as_ref()
                })
            };
            if !(dirty || in_sync) {
                continue;
            }
            self.ensure_actor_active(actor)?;
            return Ok(Some((id, job)));
        }
        Ok(None)
    }

    /// Save a native model view's current revision to its own file. Returns
    /// whether the view had anything to save. Fails with REVISION_CONFLICT,
    /// writing nothing, when the file changed on disk since Cadpad last saved it.
    pub(crate) async fn save_native_view(&self, workspace_id: &str) -> Result<bool> {
        let _save = self.project_saves.lock().await;
        let _memory = self.pin_workspace(workspace_id).await?;
        let (directory, entry, current, content, saved, fingerprint, managed_sources) = {
            let all = self.workspace(workspace_id).await?;
            let stored = &all
                .get(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?
                .stored;
            let (Some(entry), Some(_), Some(binding)) = (
                stored.native_entry.clone(),
                stored.model_parent.as_ref(),
                stored.project.as_ref(),
            ) else {
                return Ok(false);
            };
            if binding.saved_revision == stored.current {
                return Ok(false);
            }
            let revision = stored.current_revision();
            if revision.inputs.entry_point != entry {
                return Ok(false);
            }
            let Some(content) = revision.inputs.files.get(&entry).cloned() else {
                return Ok(false);
            };
            let managed_sources: BTreeMap<String, String> = revision
                .inputs
                .files
                .iter()
                .filter(|(path, _)| crate::cadpack::is_managed_generator_path(path))
                .map(|(path, source)| (path.clone(), source.clone()))
                .collect();
            let saved = if stored.revisions.contains_key(&binding.saved_revision) {
                stored
                    .revisions
                    .load(&binding.saved_revision)
                    .await?
                    .inputs
                    .files
                    .get(&entry)
                    .cloned()
            } else {
                None
            };
            (
                binding.directory.clone(),
                entry,
                stored.current.clone(),
                content,
                saved,
                binding.fingerprint.clone(),
                managed_sources,
            )
        };
        let written = blocking(move || -> Result<Option<String>> {
            let root = directory.canonicalize()?;
            let before = portable::read_project(&root)?.fingerprint;
            let disk = read_text(root.clone(), entry.clone())?;
            if disk.as_ref() != Some(&content) {
                match &disk {
                    None => {
                        return Err(Error::domain(
                            "REVISION_CONFLICT",
                            format!("{entry} was removed from the project folder; reopen it or create it again"),
                        ));
                    }
                    Some(_) if disk != saved => {
                        return Err(Error::domain(
                            "REVISION_CONFLICT",
                            format!("{entry} changed on disk since Cadpad last saved it; reload it before saving"),
                        ));
                    }
                    Some(_) => {}
                }
            }
            // Publish this revision's managed generator sidecars through the
            // verified store before the model JSON that references them.
            let document = crate::native::Document::parse(content.as_bytes())?;
            let has_generators = !document.generators.is_empty();
            if has_generators || !managed_sources.is_empty() {
                let store = crate::native::store::ManagedStore::open(&root)?;
                crate::native::store::publish_managed_sources(&store, &managed_sources)?;
                if has_generators {
                    crate::native::store::publish(&store, &document, &managed_sources)?;
                }
            }
            if disk.as_ref() != Some(&content) {
                let canonical = document.to_bytes()?;
                if has_generators && canonical.as_slice() == content.as_bytes() {
                    crate::native::store::save_with_generators(
                        &root,
                        &entry,
                        &document,
                        &managed_sources,
                    )?;
                } else {
                    portable::atomic_write(&root, &entry, content.as_bytes())?;
                }
            }
            // The view's other files reflect the folder only if nothing else
            // changed before this write; otherwise keep the old fingerprint so
            // the change is still reported and reloaded.
            Ok((before == fingerprint).then(|| portable::read_project(&root).map(|l| l.fingerprint)).transpose()?)
        })
        .await?;
        let mut all = self.workspace(workspace_id).await?;
        let ws = all
            .get_mut(workspace_id)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        let mut next = ws.stored.clone();
        if let Some(binding) = next.project.as_mut() {
            binding.saved_revision = current;
            if let Some(fingerprint) = written {
                binding.fingerprint = fingerprint;
            }
        }
        self.persist(&next).await?;
        ws.stored = next;
        Ok(true)
    }

    /// After a committed build: save a native view, and record a save failure
    /// on the job so the agent and the app can see why the file did not change.
    pub(crate) async fn save_native_view_after_build(&self, workspace_id: &str, job_id: &str) {
        let Err(error) = self.save_native_view(workspace_id).await else {
            return;
        };
        let Ok(mut all) = self.workspace(workspace_id).await else {
            return;
        };
        let Some(ws) = all.get_mut(workspace_id) else {
            return;
        };
        let mut next = ws.stored.clone();
        let Some(job) = next.jobs.get_mut(job_id) else {
            return;
        };
        let mut diagnostics = if job.diagnostics.is_object() {
            job.diagnostics.clone()
        } else {
            serde_json::json!({})
        };
        diagnostics["save"] = serde_json::json!({
            "code": error.code(),
            "message": match &error {
                Error::Domain { message, .. } => message.clone(),
                other => other.to_string(),
            },
        });
        job.diagnostics = diagnostics;
        if self.persist(&next).await.is_ok() {
            ws.stored = next;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::native::doc::{Document, SCHEMA};
    use crate::native::generator::GENERATOR_API_VERSION;
    use crate::native::store::{ManagedStore, verify_managed_directory};
    use crate::{Core, Revision, portable, worker::WorkerConfig};
    use serde_json::json;

    pub(crate) const GENERATOR_SOURCE: &str =
        "function generate(inputs) { const b = cad.box(\"base\", { size: [inputs.w, 4, 2] }); return { outputs: { base: b } }; }";

    pub(crate) fn generator_document(digest: &str) -> Document {
        Document::from_value(json!({
            "schema": SCHEMA, "version": 1, "name": "Model", "units": "mm",
            "parameters": {"w": {"value": 12.0, "unit": "mm"}},
            "generators": {"gen:blade": {
                "api": GENERATOR_API_VERSION,
                "source": {
                    "kind": "project",
                    "path": crate::native::generator::managed_path(digest),
                    "digest": digest
                },
                "inputs": {"w": {"kind": "parameter", "parameter": "w"}},
                "outputs": ["base"]
            }},
            "parts": [{
                "id": "part:body", "name": "body",
                "features": [{"id": "feat:blade", "kind": "generator", "params": {"generator": "gen:blade"}}],
                "references": [{"id": "ref:base", "feature": "feat:blade", "role": "base", "expected": "one"}]
            }],
            "occurrences": [{"id": "occ:body", "name": "body", "part": "part:body"}],
            "outputs": [{"id": "out:main", "occurrences": ["occ:body"], "formats": ["step"]}]
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn save_native_view_publishes_managed_generator_sidecars() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let starter = crate::native::project::starter("Model");
        crate::native::project::save(&root.join("model.cadpad"), &starter).unwrap();
        portable::initialize_folder(&root, "model.cadpad").unwrap();

        let core = Core::open(
            temp.path().join("app"),
            WorkerConfig::bundled("unused".into()),
        )
        .await
        .unwrap();
        let opened = core.open_project(root.clone(), "test").await.unwrap();
        let base = opened.base_revision.clone();
        let base_inputs = opened.draft.inputs.clone();

        let digest = portable::bytes_hash(GENERATOR_SOURCE.as_bytes());
        let managed = crate::native::generator::managed_path(&digest);
        let document = generator_document(&digest);
        let source = String::from_utf8(document.to_bytes().unwrap()).unwrap();
        let mut next_inputs = base_inputs;
        next_inputs
            .files
            .insert("model.cadpad".into(), source.clone());
        next_inputs
            .files
            .insert(managed.clone(), GENERATOR_SOURCE.into());
        let next_id = crate::id();
        let disk_fingerprint = portable::read_project(&root).unwrap().fingerprint;

        let stored = {
            let mut all = core.workspace(&opened.workspace_id).await.unwrap();
            let ws = all.get_mut(&opened.workspace_id).unwrap();
            ws.stored.native_entry = Some("model.cadpad".into());
            ws.stored.model_parent = Some("parent".into());
            if let Some(binding) = ws.stored.project.as_mut() {
                binding.saved_revision = base.clone();
                binding.fingerprint = disk_fingerprint;
            }
            ws.stored.revisions.insert(
                next_id.clone(),
                Revision {
                    id: next_id.clone(),
                    parent: Some(base),
                    inputs: next_inputs.clone(),
                    model: json!({"parts": []}),
                    actor: "test".into(),
                    restored_from: None,
                },
            );
            ws.stored.current = next_id.clone();
            ws.stored.clone()
        };
        core.persist(&stored).await.unwrap();

        assert!(core.save_native_view(&opened.workspace_id).await.unwrap());
        assert_eq!(
            std::fs::read_to_string(root.join("model.cadpad")).unwrap(),
            source
        );
        assert_eq!(
            std::fs::read_to_string(root.join(&managed)).unwrap(),
            GENERATOR_SOURCE
        );
        let store = ManagedStore::open(&root).unwrap();
        assert_eq!(store.read(&digest).unwrap(), GENERATOR_SOURCE);
        assert_eq!(
            verify_managed_directory(&root).unwrap(),
            vec![digest.clone()]
        );
        let reopened = portable::read_project(&root).unwrap();
        assert_eq!(reopened.inputs.files.get("model.cadpad"), Some(&source));
        assert_eq!(
            reopened.inputs.files.get(&managed).map(String::as_str),
            Some(GENERATOR_SOURCE)
        );
        assert_eq!(
            reopened.fingerprint,
            portable::fingerprint(&next_inputs).unwrap()
        );
        let all = core.workspace(&opened.workspace_id).await.unwrap();
        let binding = all[&opened.workspace_id]
            .stored
            .project
            .as_ref()
            .unwrap();
        assert_eq!(binding.saved_revision, next_id);
        assert_eq!(binding.fingerprint, reopened.fingerprint);
        drop(all);
        // Nothing is left to save once the view matches the folder.
        assert!(!core.save_native_view(&opened.workspace_id).await.unwrap());
    }

    #[tokio::test]
    async fn nested_generator_model_uses_the_project_store_and_lists_as_available() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let entry = "tensioner/model.cadpad";
        std::fs::create_dir_all(root.join("tensioner")).unwrap();
        let starter = crate::native::project::starter("Model");
        crate::native::project::save(&root.join(entry), &starter).unwrap();
        portable::initialize_folder(&root, entry).unwrap();
        let digest = portable::bytes_hash(GENERATOR_SOURCE.as_bytes());
        let managed = crate::native::generator::managed_path(&digest);
        let sources = std::collections::BTreeMap::from([(
            managed.clone(),
            GENERATOR_SOURCE.to_owned(),
        )]);
        crate::native::store::save_with_generators(
            &root,
            entry,
            &generator_document(&digest),
            &sources,
        )
        .unwrap();
        assert!(root.join(&managed).is_file());
        assert!(!root.join("tensioner/.cadpad").exists());

        // Opening the nested file directly still finds the project's store.
        let inputs = crate::native::project::read_file_inputs(&root.join(entry)).unwrap();
        assert!(inputs.files.contains_key(&managed));

        let core = Core::open(
            temp.path().join("app"),
            WorkerConfig::bundled("unused".into()),
        )
        .await
        .unwrap();
        let index = core.index_project_folder(root.clone()).await.unwrap();
        let files = index["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "generator sources are not listed: {files:?}");
        assert_eq!(files[0]["path"], entry);
        assert_eq!(files[0]["diagnostic"], json!(null));
        assert_eq!(files[0]["native"]["available"], true);
        core.analyze_project_entry(root.clone(), entry.into())
            .await
            .unwrap();

        // A source that really is missing is still reported.
        std::fs::remove_file(root.join(&managed)).unwrap();
        let index = core.index_project_folder(root.clone()).await.unwrap();
        assert_eq!(index["files"][0]["native"]["available"], false);
        assert!(
            index["files"][0]["diagnostic"]
                .as_str()
                .unwrap()
                .contains("is missing from this project")
        );
    }

    #[tokio::test]
    async fn native_disk_sync_tracks_nested_links_conflicts_and_ignores_unrelated_models() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();

        let leaf_d = crate::native::project::starter("Leaf");
        let leaf_doc = String::from_utf8(leaf_d.to_bytes().unwrap()).unwrap();
        let mut sub_v = serde_json::to_value(crate::native::doc::Document::blank("Sub")).unwrap();
        sub_v["parts"] = json!([{"id": "part:sub", "name": "Sub", "link": {"path": "leaf.cadpad", "part": "part:body"}}]);
        sub_v["occurrences"] = json!([{"id": "occ:sub", "name": "Sub", "part": "part:sub"}]);
        let sub_doc = sub_v.to_string();
        let mut top_v = serde_json::to_value(crate::native::doc::Document::blank("Top")).unwrap();
        top_v["parts"] = json!([{"id": "part:top", "name": "Top", "link": {"path": "sub.cadpad", "part": "part:sub"}}]);
        top_v["occurrences"] = json!([{"id": "occ:top", "name": "Top", "part": "part:top"}]);
        let top_doc = top_v.to_string();
        let unrelated_d = crate::native::project::starter("Other");
        let unrelated_doc = String::from_utf8(unrelated_d.to_bytes().unwrap()).unwrap();

        std::fs::write(root.join("leaf.cadpad"), &leaf_doc).unwrap();
        std::fs::write(root.join("sub.cadpad"), sub_doc).unwrap();
        std::fs::write(root.join("top.cadpad"), top_doc).unwrap();
        std::fs::write(root.join("unrelated.cadpad"), &unrelated_doc).unwrap();
        portable::initialize_folder(&root, "top.cadpad").unwrap();

        let core = Core::open(
            temp.path().join("app"),
            WorkerConfig::bundled("unused".into()),
        )
        .await
        .unwrap();
        let opened = core.open_project(root.clone(), "test").await.unwrap();
        let parent_id = opened.workspace_id.clone();

        // Check native_dependency_closure includes nested links and excludes unrelated files.
        let closure = crate::native::project::native_dependency_closure(
            "top.cadpad",
            &opened.draft.inputs.files,
        );
        assert!(closure.contains("top.cadpad"));
        assert!(closure.contains("sub.cadpad"));
        assert!(closure.contains("leaf.cadpad"));
        assert!(!closure.contains("unrelated.cadpad"));

        // Create a native model view workspace for top.cadpad with a succeeded job.
        let view_opened = core.open_project(root.clone(), "test").await.unwrap();
        let view_id = view_opened.workspace_id;
        let view_rev = crate::id();
        let job_id = crate::id();
        let disk_fp = portable::read_project(&root).unwrap().fingerprint;
        {
            let all = core.workspace(&parent_id).await.unwrap();
            let mut view_stored = all[&parent_id].stored.clone();
            view_stored.id = view_id.clone();
            view_stored.model_parent = Some(parent_id.clone());
            view_stored.native_entry = Some("top.cadpad".into());
            let mut inputs = opened.draft.inputs.clone();
            inputs.entry_point = "top.cadpad".into();
            view_stored.current = view_rev.clone();
            view_stored.revisions.insert(
                view_rev.clone(),
                Revision {
                    id: view_rev.clone(),
                    parent: None,
                    inputs,
                    model: json!({"parts": []}),
                    actor: "test".into(),
                    restored_from: None,
                },
            );
            if let Some(binding) = view_stored.project.as_mut() {
                binding.saved_revision = view_rev.clone();
                binding.fingerprint = disk_fp.clone();
            }
            view_stored.jobs.insert(
                job_id.clone(),
                crate::Job {
                    id: job_id.clone(),
                    correlation_id: job_id.clone(),
                    kind: crate::JobKind::Build,
                    state: crate::JobState::Succeeded,
                    actor: "test".into(),
                    draft_id: "draft".into(),
                    snapshot_id: None,
                    resulting_revision: Some(view_rev.clone()),
                    diagnostics: serde_json::Value::Null,
                    created_at: 1,
                },
            );
            core.persist(&view_stored).await.unwrap();
            drop(all);
            let mut all = core.workspace(&view_id).await.unwrap();
            all.get_mut(&view_id).unwrap().stored = view_stored;
        }

        // 1. Editing an unrelated model does not invalidate reusable_native_view or scan_external_changes.
        std::fs::write(
            root.join("unrelated.cadpad"),
            unrelated_doc.replace("Other", "OtherEdited"),
        )
        .unwrap();
        assert!(
            core.reusable_native_view(&parent_id, "top.cadpad", "test")
                .await
                .unwrap()
                .is_some()
        );
        let scan = core.scan_external_changes(&view_id).await.unwrap();
        assert_eq!(scan["changed"], false);
        assert_eq!(scan["changes"], json!({}));

        // A model created after the view opened, with its own new dependency,
        // can be listed and linked without reopening the view.
        std::fs::write(root.join("new_leaf.cadpad"), &leaf_doc).unwrap();
        std::fs::write(
            root.join("new_sub.cadpad"),
            sub_v.to_string().replace("leaf.cadpad", "new_leaf.cadpad"),
        )
        .unwrap();
        let listed = core.native_document(&view_id, &view_rev).await.unwrap();
        assert!(
            listed["linkable_files"]
                .as_array()
                .unwrap()
                .contains(&json!("new_sub.cadpad"))
        );
        let edit = serde_json::from_value(json!({
            "kind": "add_part",
            "part": {"id": "part:new", "name": "New", "link": {"path": "new_sub.cadpad", "part": "part:sub"}},
            "occurrence": {"id": "occ:new", "name": "New", "part": "part:new"},
        }))
        .unwrap();
        let (draft, _, _) = core
            .edit_native_on(&view_id, &view_rev, None, None, edit, false, "test")
            .await
            .unwrap();
        assert_eq!(draft.inputs.files["new_leaf.cadpad"], leaf_doc);
        // Files the view already has keep its copy, even when the disk differs.
        assert_eq!(draft.inputs.files["unrelated.cadpad"], unrelated_doc);

        // 2. Editing a nested linked component invalidates reusable_native_view and triggers scan_external_changes.
        std::fs::write(
            root.join("leaf.cadpad"),
            leaf_doc.replace("60.0", "120.0"),
        )
        .unwrap();
        assert!(
            core.reusable_native_view(&parent_id, "top.cadpad", "test")
                .await
                .unwrap()
                .is_none()
        );
        let scan = core.scan_external_changes(&view_id).await.unwrap();
        assert_eq!(scan["changed"], true);
        assert_eq!(scan["changes"]["leaf.cadpad"], "modified");
        assert_eq!(scan["conflicts"], json!([]));

        // 3. Unsaved local edits + external edit on same file surface a conflict, and resolutions work.
        let dirty_rev = crate::id();
        {
            let mut all = core.workspace(&view_id).await.unwrap();
            let ws = all.get_mut(&view_id).unwrap();
            let mut dirty_inputs = ws.stored.current_revision().inputs.clone();
            dirty_inputs.files.insert(
                "leaf.cadpad".into(),
                leaf_doc.replace("60.0", "200.0"),
            );
            ws.stored.revisions.insert(
                dirty_rev.clone(),
                Revision {
                    id: dirty_rev.clone(),
                    parent: Some(view_rev.clone()),
                    inputs: dirty_inputs,
                    model: json!({"parts": []}),
                    actor: "test".into(),
                    restored_from: None,
                },
            );
            ws.stored.current = dirty_rev.clone();
            core.persist(&ws.stored).await.unwrap();
        }
        let scan = core.scan_external_changes(&view_id).await.unwrap();
        assert_eq!(scan["changed"], true);
        assert_eq!(scan["conflicts"], json!(["leaf.cadpad"]));

        // Resolving with KeepCadpad preserves local edits; UseExternal adopts disk edits.
        let fp = scan["fingerprint"].as_str().unwrap().to_owned();
        let mut keep = std::collections::BTreeMap::new();
        keep.insert("leaf.cadpad".into(), crate::origins::Resolution::KeepCadpad);
        let draft_keep = core
            .stage_external_changes_resolved(&view_id, &dirty_rev, &fp, "test", keep)
            .await
            .unwrap();
        assert!(draft_keep.inputs.files["leaf.cadpad"].contains("200.0"));

        let mut use_ext = std::collections::BTreeMap::new();
        use_ext.insert("leaf.cadpad".into(), crate::origins::Resolution::UseExternal);
        let draft_ext = core
            .stage_external_changes_resolved(&view_id, &dirty_rev, &fp, "test", use_ext)
            .await
            .unwrap();
        assert!(draft_ext.inputs.files["leaf.cadpad"].contains("120.0"));
    }

    /// A saved view of `top.cadpad`, which links one part of `lib.cadpad`.
    struct LinkedView {
        core: Core,
        id: String,
        rev: String,
        root: std::path::PathBuf,
        lib: String,
        _temp: tempfile::TempDir,
    }

    fn linking_document(path: &str) -> String {
        let mut value =
            serde_json::to_value(crate::native::doc::Document::blank("Top")).unwrap();
        value["parts"] = json!([{"id": "part:top", "name": "Top", "link": {"path": path, "part": "part:body"}}]);
        value["occurrences"] = json!([{"id": "occ:top", "name": "Top", "part": "part:top"}]);
        value.to_string()
    }

    fn rename() -> crate::native::Edit {
        serde_json::from_value(json!({"kind": "rename_part", "part": "part:top", "name": "Renamed"}))
            .unwrap()
    }

    impl LinkedView {
        async fn open() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("project");
            std::fs::create_dir_all(&root).unwrap();
            let lib = String::from_utf8(
                crate::native::project::starter("Lib").to_bytes().unwrap(),
            )
            .unwrap();
            std::fs::write(root.join("lib.cadpad"), &lib).unwrap();
            std::fs::write(root.join("top.cadpad"), linking_document("lib.cadpad")).unwrap();
            portable::initialize_folder(&root, "top.cadpad").unwrap();
            let core = Core::open(
                temp.path().join("app"),
                WorkerConfig::bundled("unused".into()),
            )
            .await
            .unwrap();
            let opened = core.open_project(root.clone(), "test").await.unwrap();
            let mut view = Self {
                core,
                id: opened.workspace_id,
                rev: String::new(),
                root,
                lib,
                _temp: temp,
            };
            view.commit(opened.draft.inputs, true).await;
            view
        }

        /// Make `inputs` the current revision, saved or not.
        async fn commit(&mut self, inputs: crate::Inputs, saved: bool) {
            let id = crate::id();
            let mut all = self.core.workspace(&self.id).await.unwrap();
            let ws = all.get_mut(&self.id).unwrap();
            ws.stored.native_entry = Some("top.cadpad".into());
            ws.stored.model_parent = Some("parent".into());
            ws.stored.revisions.insert(
                id.clone(),
                Revision {
                    id: id.clone(),
                    parent: None,
                    inputs,
                    model: json!({"parts": []}),
                    actor: "test".into(),
                    restored_from: None,
                },
            );
            ws.stored.current = id.clone();
            if saved && let Some(binding) = ws.stored.project.as_mut() {
                binding.saved_revision = id.clone();
            }
            self.core.persist(&ws.stored).await.unwrap();
            self.rev = id;
        }

        async fn current(&self) -> crate::Inputs {
            let all = self.core.workspace(&self.id).await.unwrap();
            all[&self.id].stored.current_revision().inputs.clone()
        }

        fn write(&self, path: &str, text: &str) {
            std::fs::write(self.root.join(path), text).unwrap();
        }

        async fn edit(
            &self,
            draft: Option<&str>,
            edit: crate::native::Edit,
        ) -> (crate::Draft, crate::native::Preview) {
            let (draft, preview, _) = self
                .core
                .edit_native_on(&self.id, &self.rev, draft, None, edit, false, "test")
                .await
                .unwrap();
            (draft, preview)
        }
    }

    #[tokio::test]
    async fn edit_links_a_part_added_to_an_already_linked_file() {
        let view = LinkedView::open().await;
        let mut lib: serde_json::Value = serde_json::from_str(&view.lib).unwrap();
        lib["parts"].as_array_mut().unwrap().push(
            json!({"id": "part:extra", "name": "Extra", "link": {"path": "more.cadpad", "part": "part:body"}}),
        );
        view.write("more.cadpad", &view.lib);
        view.write("lib.cadpad", &lib.to_string());
        let edit = serde_json::from_value(json!({
            "kind": "add_part",
            "part": {"id": "part:new", "name": "New", "link": {"path": "lib.cadpad", "part": "part:extra"}},
            "occurrence": {"id": "occ:new", "name": "New", "part": "part:new"},
        }))
        .unwrap();
        let (draft, preview) = view.edit(None, edit).await;
        assert_eq!(draft.inputs.files["lib.cadpad"], lib.to_string());
        assert_eq!(draft.inputs.files["more.cadpad"], view.lib);
        assert_eq!(preview.linked_files.unwrap().updated, ["lib.cadpad"]);
    }

    #[tokio::test]
    async fn edit_keeps_a_linked_file_with_unsaved_changes() {
        let mut view = LinkedView::open().await;
        let local = view.lib.replace("60.0", "200.0");
        let mut inputs = view.current().await;
        inputs.files.insert("lib.cadpad".into(), local.clone());
        view.commit(inputs, false).await;
        view.write("lib.cadpad", &view.lib.replace("60.0", "120.0"));

        let (draft, preview) = view.edit(None, rename()).await;
        assert_eq!(draft.inputs.files["lib.cadpad"], local);
        let linked = preview.linked_files.unwrap();
        assert!(linked.updated.is_empty());
        assert_eq!(linked.kept[0].path, "lib.cadpad");
        assert!(linked.kept[0].reason.contains("unsaved changes"));
    }

    #[tokio::test]
    async fn edit_falls_back_when_the_new_linked_file_breaks_the_model() {
        let view = LinkedView::open().await;
        let no_part = serde_json::to_value(crate::native::doc::Document::blank("Lib"))
            .unwrap()
            .to_string();
        for broken in [no_part.as_str(), "{ not json"] {
            view.write("lib.cadpad", broken);
            let (draft, preview) = view.edit(None, rename()).await;
            assert_eq!(draft.inputs.files["lib.cadpad"], view.lib);
            let linked = preview.linked_files.unwrap();
            assert!(linked.updated.is_empty());
            assert_eq!(linked.kept[0].path, "lib.cadpad");
            assert!(linked.kept[0].reason.contains("could not be used"));
        }
    }

    #[tokio::test]
    async fn edit_never_takes_the_entry_file_from_disk() {
        let view = LinkedView::open().await;
        view.write(
            "top.cadpad",
            &linking_document("lib.cadpad").replace("\"Top\"", "\"FromDisk\""),
        );
        let (draft, preview) = view.edit(None, rename()).await;
        assert!(!draft.inputs.files["top.cadpad"].contains("FromDisk"));
        assert!(preview.linked_files.is_none());
    }

    #[tokio::test]
    async fn staged_edits_do_not_update_linked_files_between_steps() {
        let view = LinkedView::open().await;
        let (first, _) = view.edit(None, rename()).await;
        view.write("lib.cadpad", &view.lib.replace("60.0", "120.0"));
        let (second, preview) = view.edit(Some(&first.id), rename()).await;
        assert_eq!(second.inputs.files["lib.cadpad"], view.lib);
        assert!(preview.linked_files.is_none());
    }

    #[tokio::test]
    async fn text_taken_from_disk_is_not_an_unsaved_change() {
        let mut view = LinkedView::open().await;
        view.write("lib.cadpad", &view.lib.replace("60.0", "120.0"));
        let (draft, _) = view.edit(None, rename()).await;
        view.commit(draft.inputs, false).await;

        let newer = view.lib.replace("60.0", "150.0");
        view.write("lib.cadpad", &newer);
        let scan = view.core.scan_external_changes(&view.id).await.unwrap();
        assert_eq!(scan["changes"]["lib.cadpad"], "modified");
        assert_eq!(scan["conflicts"], json!([]));
        let fingerprint = scan["fingerprint"].as_str().unwrap();
        let staged = view
            .core
            .stage_external_changes_resolved(
                &view.id,
                &view.rev,
                fingerprint,
                "test",
                Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(staged.inputs.files["lib.cadpad"], newer);

        let mut inputs = view.current().await;
        inputs
            .files
            .insert("lib.cadpad".into(), view.lib.replace("60.0", "200.0"));
        view.commit(inputs, false).await;
        let scan = view.core.scan_external_changes(&view.id).await.unwrap();
        assert_eq!(scan["conflicts"], json!(["lib.cadpad"]));
        assert!(
            view.core
                .stage_external_changes_resolved(
                    &view.id,
                    &view.rev,
                    scan["fingerprint"].as_str().unwrap(),
                    "test",
                    Default::default(),
                )
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn author_generator_uses_the_changed_linked_file() {
        let view = LinkedView::open().await;
        let newer = view.lib.replace("60.0", "120.0");
        view.write("lib.cadpad", &newer);
        let bindings = std::collections::BTreeMap::from([(
            "w".to_owned(),
            crate::native::generator::GeneratorBinding::Value { value: json!(12.0) },
        )]);
        let (reply, _) = view
            .core
            .author_generator(
                &view.id,
                &view.rev,
                None,
                None,
                "gen:blade",
                GENERATOR_SOURCE,
                bindings,
                vec!["base".into()],
                None,
                None,
                None,
                false,
                false,
                "test",
            )
            .await
            .unwrap();
        assert_eq!(reply["linked_files"]["updated"], json!(["lib.cadpad"]));
        let all = view.core.workspace(&view.id).await.unwrap();
        let stored = &all[&view.id].stored;
        let draft = stored
            .drafts
            .load(reply["draft_id"].as_str().unwrap())
            .await
            .unwrap();
        assert_eq!(draft.inputs.files["lib.cadpad"], newer);
    }
}
