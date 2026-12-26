//! Every version of one Explorer model, for the Model History viewer.
//!
//! A model has had one view workspace or several over time, so its history is
//! merged from all of them and from the project's own revisions. Reading it
//! never changes a model: a version whose display was collected is rebuilt in a
//! disposable workspace.
use crate::{Core, Error, Inputs, Result, project_entry};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::sync::RwLockReadGuard;

const TIMELINE_LIMIT: usize = 200;

/// A version ready to display. `temporary` marks a disposable workspace that
/// the viewer releases with `close_requirement_replay`.
#[derive(Debug, Serialize)]
pub struct ModelVersion {
    pub workspace: String,
    pub revision: String,
    pub model: Value,
    pub temporary: bool,
}

struct Version {
    time: u64,
    workspace: String,
    current: bool,
    fingerprint: String,
    row: Value,
}

/// STL, STEP and `.cadpad` models have one builder, spelled several ways.
fn builder_key(builder: &str) -> &str {
    match builder {
        "$file" | "$native" => "",
        other => other,
    }
}

impl Core {
    /// Versions of the model `entry`/`builder`, oldest first.
    pub async fn model_timeline(
        &self,
        workspace: &str,
        entry: &str,
        builder: &str,
    ) -> Result<Value> {
        let root = self
            .workspace_metadata(workspace)
            .await?
            .get(workspace)
            .and_then(|ws| ws.stored.model_parent.clone())
            .unwrap_or_else(|| workspace.to_owned());
        let directory = self.workspace_metadata(&root).await?[&root]
            .stored
            .project
            .as_ref()
            .map(|binding| binding.directory.clone());
        let native = crate::native::project::is_native_path(entry);
        let views = {
            let all = self.workspaces.lock().await;
            let mut views = all
                .iter()
                .filter(|(_, ws)| {
                    let stored = &ws.stored;
                    !stored.ephemeral
                        && stored.model_parent.as_deref() == Some(root.as_str())
                        && stored.native_entry.as_deref() == native.then_some(entry)
                        && stored.project.as_ref().map(|binding| &binding.directory)
                            == directory.as_ref()
                })
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            views.sort();
            views
        };
        let mut versions = Vec::new();
        // Adapter source hash to whether it wraps this model.
        let mut adapters = HashMap::<String, bool>::new();
        for id in std::iter::once(&root).chain(&views) {
            let _memory = self.pin_workspace(id).await;
            let loaded = self.workspace_metadata(id).await;
            // One unreadable view must not hide the rest of the history.
            let all = match loaded {
                Ok(all) => all,
                Err(error) if *id == root => return Err(error),
                Err(_) => continue,
            };
            let stored = &all[id].stored;
            let mut chain = Vec::new();
            let mut cursor = Some(stored.current.as_str());
            while let Some(revision) = cursor {
                let Some(header) = stored.revisions.header(revision) else {
                    break;
                };
                cursor = header.parent.as_deref();
                if header.part_count == 0 {
                    continue;
                }
                let mut matches =
                    header.entry_point == entry && header.source_hashes.contains_key(entry);
                if !matches
                    && !native
                    && header.generated
                    && let Some(hash) = header.source_hashes.get(&header.entry_point)
                {
                    matches = match adapters.get(hash) {
                        Some(known) => *known,
                        None => {
                            let loaded = stored.revisions.load(revision).await?;
                            let wraps = project_entry::inputs_model_entry(&loaded.inputs)
                                .is_some_and(|(path, found)| {
                                    path == entry && builder_key(&found) == builder_key(builder)
                                });
                            adapters.insert(hash.clone(), wraps);
                            wraps
                        }
                    };
                }
                if !matches {
                    continue;
                }
                let current = revision == stored.current;
                let mut row = crate::projects::history_entry(stored, revision, header);
                row["workspace"] = json!(id);
                row["current"] = json!(current);
                chain.push(Version {
                    time: row["created_at"].as_u64().unwrap_or(0),
                    workspace: id.clone(),
                    current,
                    fingerprint: header.input_fingerprint.clone(),
                    row,
                });
            }
            chain.reverse();
            // A revision without a timestamp stays beside its neighbours, and
            // times never run backwards along one workspace's own history.
            let mut time = chain
                .iter()
                .map(|version| version.time)
                .find(|time| *time > 0)
                .unwrap_or(0);
            for version in &mut chain {
                time = time.max(version.time);
                version.time = time;
            }
            versions.append(&mut chain);
        }
        // Stable, so each workspace keeps its parent order.
        versions.sort_by_key(|version| version.time);
        let mut merged: Vec<Version> = Vec::new();
        for version in versions {
            match merged.last_mut() {
                Some(previous) if previous.fingerprint == version.fingerprint => {
                    // Keep when the model first looked like this, but point at
                    // the current revision, or else at the latest view.
                    if version.current
                        || (!previous.current && previous.workspace != version.workspace)
                    {
                        for key in ["revision", "workspace", "current"] {
                            previous.row[key] = version.row[key].clone();
                        }
                        previous.workspace = version.workspace;
                        previous.current = version.current;
                    }
                }
                _ => merged.push(version),
            }
        }
        let excess = merged.len().saturating_sub(TIMELINE_LIMIT);
        let entries = merged
            .into_iter()
            .skip(excess)
            .map(|version| version.row)
            .collect::<Vec<_>>();
        Ok(json!({"entries": entries, "truncated": excess > 0}))
    }

    /// The display of one retained version, or of a fresh rebuild of its inputs
    /// when its meshes are gone (or `rebuild` asks for one).
    pub async fn open_model_version(
        &self,
        workspace: &str,
        revision: &str,
        rebuild: bool,
        actor: &str,
    ) -> Result<ModelVersion> {
        self.ensure_actor_active(actor)?;
        let _memory = self.pin_workspace(workspace).await?;
        let assets = self.blob_publication.read().await;
        let snapshot = self.workspace(workspace).await?[workspace]
            .stored
            .revisions
            .load(revision)
            .await?;
        if !rebuild
            && self
                .mesh_buffers_valid(workspace, revision, &snapshot.model)
                .await?
        {
            return Ok(ModelVersion {
                workspace: workspace.to_owned(),
                revision: revision.to_owned(),
                model: snapshot.model.clone(),
                temporary: false,
            });
        }
        self.build_model_version(actor, snapshot.inputs.clone(), assets)
            .await
    }

    /// Build `inputs` in a disposable workspace for display.
    pub(crate) async fn build_model_version(
        &self,
        actor: &str,
        inputs: Inputs,
        assets: RwLockReadGuard<'_, ()>,
    ) -> Result<ModelVersion> {
        let view = self.build_isolated_view(actor, inputs, assets).await?;
        let model = async {
            let all = self.workspace(&view.workspace).await?;
            let built = all
                .get(&view.workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Preview workspace closed"))?
                .stored
                .revisions
                .load(&view.revision)
                .await?;
            Ok::<_, Error>(built.model.clone())
        }
        .await;
        match model {
            Ok(model) => Ok(ModelVersion {
                workspace: view.workspace,
                revision: view.revision,
                model,
                temporary: true,
            }),
            Err(error) => {
                let _ = self.forget_workspace(&view.workspace).await;
                Err(error)
            }
        }
    }

    /// One display buffer of any retained revision, not only the current one.
    pub async fn model_version_artifact(
        &self,
        workspace: &str,
        revision: &str,
        handle: &str,
    ) -> Result<Vec<u8>> {
        let _memory = self.pin_workspace(workspace).await?;
        self.read_revision_artifact(workspace, revision, handle)
            .await
    }
}

#[cfg(test)]
mod tests {
    use crate::native_views::tests::{GENERATOR_SOURCE, generator_document};
    use crate::{Core, Inputs, Job, JobKind, JobState, Revision, portable, worker::WorkerConfig};
    use serde_json::{Value, json};
    use std::path::Path;

    async fn project(temp: &Path) -> (Core, String, Inputs) {
        let root = temp.join("project");
        std::fs::create_dir_all(&root).unwrap();
        let starter = crate::native::project::starter("Model");
        crate::native::project::save(&root.join("model.cadpad"), &starter).unwrap();
        portable::initialize_folder(&root, "model.cadpad").unwrap();
        let core = Core::open(temp.join("app"), WorkerConfig::bundled("unused".into()))
            .await
            .unwrap();
        let opened = core.open_project(root, "test").await.unwrap();
        (core, opened.workspace_id, opened.draft.inputs)
    }

    /// A model view of `model.cadpad` whose revisions are `(id, content, time)`.
    async fn view(
        core: &Core,
        parent: &str,
        base: &Inputs,
        revisions: &[(&str, &str, u64)],
    ) -> String {
        let id = core.create_workspace("test").await.unwrap();
        let binding = core.workspace(parent).await.unwrap()[parent]
            .stored
            .project
            .clone();
        let mut all = core.workspace(&id).await.unwrap();
        let ws = all.get_mut(&id).unwrap();
        ws.stored.model_parent = Some(parent.into());
        ws.stored.native_entry = Some("model.cadpad".into());
        ws.stored.project = binding;
        for (revision, content, time) in revisions {
            let mut inputs = base.clone();
            inputs.entry_point = "model.cadpad".into();
            // An empty content stands for a revision without the model file.
            if content.is_empty() {
                inputs.files.remove("model.cadpad");
            } else {
                inputs
                    .files
                    .insert("model.cadpad".into(), (*content).into());
            }
            let previous = ws.stored.current.clone();
            ws.stored.revisions.insert(
                (*revision).into(),
                Revision {
                    id: (*revision).into(),
                    parent: Some(previous),
                    inputs,
                    model: json!({"parts": [{"name": "body"}]}),
                    actor: "test".into(),
                    restored_from: None,
                },
            );
            ws.stored.current = (*revision).into();
            ws.stored.jobs.insert(
                (*revision).into(),
                Job {
                    id: (*revision).into(),
                    correlation_id: (*revision).into(),
                    kind: JobKind::Build,
                    state: JobState::Succeeded,
                    actor: "test".into(),
                    draft_id: "draft".into(),
                    snapshot_id: None,
                    resulting_revision: Some((*revision).into()),
                    diagnostics: Value::Null,
                    created_at: *time,
                },
            );
        }
        core.persist(&ws.stored).await.unwrap();
        id
    }

    #[tokio::test]
    async fn timeline_merges_views_and_collapses_repeats() {
        let temp = tempfile::tempdir().unwrap();
        let (core, parent, base) = project(temp.path()).await;
        let first = view(
            &core,
            &parent,
            &base,
            &[("a1", "one", 10), ("a2", "two", 30), ("gone", "", 35)],
        )
        .await;
        let second = view(
            &core,
            &parent,
            &base,
            &[("b1", "one-and-a-half", 20), ("b2", "two", 40), ("b3", "three", 50)],
        )
        .await;

        let timeline = core
            .model_timeline(&second, "model.cadpad", "$native")
            .await
            .unwrap();
        let entries = timeline["entries"].as_array().unwrap();
        let revisions: Vec<_> = entries
            .iter()
            .map(|entry| entry["revision"].as_str().unwrap())
            .collect();
        // a2 and b2 are the same model, shown once at the current revision's
        // identity; neither view's revision without the file appears.
        assert_eq!(revisions, ["a1", "b1", "b2", "b3"]);
        assert_eq!(entries[0]["workspace"], first);
        assert_eq!(entries[2]["workspace"], second);
        assert_eq!(entries[2]["created_at"], 30);
        assert_eq!(entries[3]["current"], true);
        assert_eq!(timeline["truncated"], false);
    }

    #[tokio::test]
    async fn rebuilding_runs_a_generator_without_approval() {
        let temp = tempfile::tempdir().unwrap();
        let (core, parent, base) = project(temp.path()).await;
        let digest = portable::bytes_hash(GENERATOR_SOURCE.as_bytes());
        let source =
            String::from_utf8(generator_document(&digest).to_bytes().unwrap()).unwrap();
        let mut inputs = base;
        inputs.files.insert(
            crate::native::generator::managed_path(&digest),
            GENERATOR_SOURCE.into(),
        );
        let id = view(&core, &parent, &inputs, &[("g1", &source, 10)]).await;

        // This test core has no geometry worker, so the build may still fail,
        // but never because the generator needs permission.
        if let Err(error) = core.open_model_version(&id, "g1", true, "test").await {
            assert!(!error.to_string().contains("allow regeneration"), "{error:?}");
            assert_ne!(error.code(), "GENERATOR_APPROVAL_REQUIRED");
        }
    }
}
