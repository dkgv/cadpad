//! On-disk file operations scoped to one saved project.
use crate::{
    Core, Error, Result,
    artifacts::{ExportReply, FrozenExport},
    portable,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveFile {
    workspace_id: String,
    /// Existing file's path relative to the project folder.
    source: String,
    /// New file path relative to the same folder, including its filename.
    destination: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateDirectory {
    pub(crate) workspace_id: String,
    /// Path of the new directory, relative to the project folder.
    pub(crate) path: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateModel {
    workspace_id: String,
    /// Path of the new Python model, relative to the project folder.
    path: String,
}

/// Deleted project files wait here so a deletion can be undone.
const TRASH: &str = ".cadpad/trash";
/// How long a deletion can be undone, and how many a project keeps. The
/// desktop's undo list (`deleted-models.ts`) uses the same limits.
const TRASH_DAYS: u64 = 30;
const TRASH_FILES: usize = 50;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// When a trashed file was deleted, from its `{milliseconds}-{uuid}.{extension}`
/// name: moving a file keeps its old modification time. `None` for any other file.
fn deleted_at(name: &str) -> Option<u64> {
    let (time, rest) = name.split_once('-')?;
    let (id, extension) = rest.rsplit_once('.')?;
    uuid::Uuid::parse_str(id).ok()?;
    matches!(extension, "cadpad" | "py").then(|| time.parse().ok())?
}

/// Deleted models in the trash with their deletion times, newest first. Files
/// Cadpad did not put there are left out, so nothing here ever removes them.
fn trashed_files(root: &Path) -> Result<Vec<(u64, PathBuf)>> {
    let directory = portable::checked_path(root, TRASH)?;
    let mut files = Vec::new();
    if !directory.is_dir() {
        return Ok(files);
    }
    for entry in std::fs::read_dir(&directory)? {
        let entry = entry?;
        if let Some(time) = deleted_at(&entry.file_name().to_string_lossy())
            && entry.file_type()?.is_file()
        {
            files.push((time, entry.path()));
        }
    }
    files.sort_by(|a, b| b.cmp(a));
    Ok(files)
}

/// Remove deleted models that are past the limits.
fn prune_trash(root: &Path, now: u64) -> Result<()> {
    let oldest = now.saturating_sub(TRASH_DAYS * 24 * 60 * 60 * 1000);
    for (index, (time, path)) in trashed_files(root)?.into_iter().enumerate() {
        if index >= TRASH_FILES || time < oldest {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// A deleted model, with what `restore_model` needs to bring it back.
#[derive(Serialize)]
pub struct TrashedModel {
    /// File name inside the trash folder.
    pub trash: String,
    /// Where the model was, relative to the project folder.
    pub path: String,
    /// Models that link to it and cannot build without it.
    pub used_by: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportStl {
    workspace_id: String,
    /// Current committed revision to export.
    revision: String,
    /// Required for mechanisms. Use the current pose_version from get_motion.
    pose_version: Option<u64>,
    /// Optional common destination directory, relative to the project folder.
    directory: Option<String>,
    /// Paths are relative to directory when supplied, otherwise to the project root.
    /// Each destination parent must already exist.
    #[schemars(length(min = 1, max = 64))]
    outputs: Vec<StlOutput>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StlOutput {
    /// Relative output path ending in .stl. Results report the full project-relative path.
    path: String,
    /// Published instance_id from get_project. Omit for the entire posed assembly.
    instance_id: Option<String>,
    /// Uniform scale applied to every coordinate before the file is written.
    /// Omit to write the mesh at its stored size. Must be a positive finite
    /// number; a scale that would push a coordinate out of float32 is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scale: Option<f64>,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct ExportStlReply {
    revision: String,
    pose_version: u64,
    files: Vec<StlFile>,
}

#[derive(Serialize, JsonSchema)]
struct StlFile {
    #[serde(flatten)]
    output: StlOutput,
    result: StlFileResult,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
enum StlFileResult {
    Saved { bytes: u64, sha256: String },
    Failed { code: String, message: String },
}

/// Scale every coordinate of an STL by `scale` for an export copy (plan I08).
/// The mesh is read as a triangle soup, scaled and written back as a binary STL
/// in canonical order with normals recomputed from the scaled vertices. Nothing
/// is written and no source byte is touched; a scale that would push a
/// coordinate out of float32 is refused.
fn scale_stl_bytes(bytes: &[u8], scale: f64) -> Result<Vec<u8>> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "STL export scale must be a positive finite number",
        ));
    }
    let triangles = crate::mesh_ops::read_triangles(bytes)?;
    let scaled: Vec<[[f64; 3]; 3]> = triangles
        .into_iter()
        .map(|triangle| {
            triangle.map(|point| point.map(|coordinate| coordinate * scale))
        })
        .collect();
    let overflows = scaled
        .iter()
        .flatten()
        .flatten()
        .any(|coordinate| !(*coordinate as f32).is_finite());
    if overflows {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "The export scale pushes STL coordinates beyond the float32 range",
        ));
    }
    crate::mesh_ops::write_stl_binary(&scaled)
}

/// Run `save`, which only creates files, over an earlier export of the same
/// model. The old file is moved aside first, and put back unless it is an
/// unchanged export and the new one was saved.
fn replacing_own_export(
    root: &Path,
    path: &str,
    source: Option<&str>,
    save: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let Some(source) =
        source.filter(|source| crate::exports::is_own_export(root, path, path, source))
    else {
        return save();
    };
    let aside = format!(".cadpad-replaced-{}.tmp", crate::id());
    native::move_file(root, path, &aside)?;
    // Check the moved file, which nothing else is writing to by name.
    let result = if crate::exports::is_own_export(root, path, &aside, source) {
        save()
    } else {
        Err(Error::domain(
            "INVALID_REQUEST",
            "Destination already exists",
        ))
    };
    match result {
        Ok(()) => {
            let _ = std::fs::remove_file(root.join(&aside));
            Ok(())
        }
        Err(error) => {
            native::move_file(root, &aside, path)?;
            Err(error)
        }
    }
}

fn validate_project_path(path: &str) -> Result<()> {
    let first = path.split('/').next().unwrap_or_default();
    let relative = match path.split_once('/') {
        Some((directory, tail)) if directory.eq_ignore_ascii_case("assets") => tail,
        _ => path,
    };
    portable::relative(relative)?;
    // Older projects store these beside the user files, outside .cadpad.
    // macOS can match Unicode case variants such as long s to these names.
    if matches!(
        first.to_lowercase().to_uppercase().as_str(),
        "PROJECT.JSON"
            | "PARAMETERS.JSON"
            | "ANNOTATIONS.JSON"
            | "MECHANISM.JSON"
            | "REQUIREMENTS.JSON"
            | "MOTION-TESTS"
            | "REVISIONS"
    ) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Cadpad metadata paths are reserved",
        ));
    }
    Ok(())
}

impl Core {
    pub(crate) async fn export_stl_files(
        &self,
        args: ExportStl,
        actor: &str,
    ) -> Result<ExportStlReply> {
        let ExportStl {
            workspace_id,
            revision,
            pose_version,
            directory,
            mut outputs,
        } = args;
        if !(1..=64).contains(&outputs.len()) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Specify 1 to 64 STL outputs",
            ));
        }
        let mut destinations = HashSet::new();
        for output in &mut outputs {
            if let Some(directory) = &directory {
                output.path = format!("{directory}/{}", output.path);
            }
            validate_project_path(&output.path)?;
            portable::mesh_path(&output.path)?;
            if output
                .scale
                .is_some_and(|scale| !scale.is_finite() || scale <= 0.0)
            {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "STL export scale must be a positive finite number",
                ));
            }
            if !destinations.insert(output.path.to_lowercase()) {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "STL destinations must be distinct",
                ));
            }
        }

        let _memory = self.pin_workspace(&workspace_id).await?;
        let directory = self.saved_project_directory(&workspace_id).await?;
        let project_root = directory.clone();
        let mut pose =json!({"pose_version":pose_version});
        let pose_version = self
            .query_pose(&workspace_id, &revision, &mut pose)
            .await?
            .unwrap();
        // Generate and retain every artifact before publishing any file.
        // Only the revision that is current can be the one the user built.
        // A producer is a project Python show(), never a generated STL view.
        let model_source = {
            let workspaces = self.workspace(&workspace_id).await?;
            let stored = &workspaces[&workspace_id].stored;
            crate::exports::model_source(&stored.revisions.load(&revision).await?.inputs)
                .map(|(source, _)| source)
        };
        let (producers, source_texts) = {
            let workspaces = self.workspace(&workspace_id).await?;
            let stored = &workspaces[&workspace_id].stored;
            if stored.current == revision {
                let current = stored.current_revision();
                let parts = current.model["parts"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let producers = outputs
                    .iter()
                    .map(|output| {
                        crate::mesh_source::producer_for_export(
                            &parts,
                            output.instance_id.as_deref(),
                        )
                        .map(|mut producer| {
                            producer.entry_point = Some(current.inputs.entry_point.clone());
                            producer
                        })
                    })
                    .collect::<Vec<_>>();
                let texts =
                    crate::mesh_source::dependency_texts(&current.inputs.files, &current.model);
                (producers, texts)
            } else {
                (vec![None; outputs.len()], Default::default())
            }
        };
        let mut exports = Vec::with_capacity(outputs.len());
        for (output, producer) in outputs.into_iter().zip(producers) {
            let reply: ExportReply = serde_json::from_value(self.query_as_actor(
                actor,
                &workspace_id,
                &revision,
                "export",
                json!({"format":"STL","pose_version":pose_version,"instance_id":output.instance_id}),
            ).await?)?;
            let frozen = self
                .freeze_export(&workspace_id, &revision, &reply.handle)
                .await?;
            exports.push((output, frozen, reply.sha256, producer));
        }
        let reply = self.edit_project_folder(&workspace_id, actor, move |root| {
            if root != directory {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "The project folder changed during export",
                ));
            }
            let files = exports
                .into_iter()
                .map(|(output, mut frozen, sha256, producer)| {
                    // An explicit scale rewrites the coordinates of the copy
                    // being written; the exported artifact and the source mesh
                    // stay as they were.
                    let scaled = match output.scale {
                        Some(scale) => match frozen
                            .read_bytes()
                            .and_then(|bytes| scale_stl_bytes(&bytes, scale))
                        {
                            Ok(bytes) => Some(bytes),
                            Err(error) => {
                                return StlFile {
                                    output,
                                    result: StlFileResult::Failed {
                                        code: error.code().to_owned(),
                                        message: error.to_string(),
                                    },
                                };
                            }
                        },
                        None => None,
                    };
                    let written = scaled
                        .as_ref()
                        .map_or(frozen.bytes(), |bytes| bytes.len() as u64);
                    let digest = scaled
                        .as_ref()
                        .map_or(sha256, |bytes| portable::bytes_hash(bytes));
                    let result = match replacing_own_export(
                        root,
                        &output.path,
                        model_source.as_deref(),
                        || native::save_stl(root, &output.path, &mut frozen, scaled.as_deref()),
                    ) {
                        Ok(()) => {
                            if let Some(producer) = &producer {
                                // Best effort: a failed record never fails the export.
                                let _ = crate::mesh_source::record_export(
                                    root,
                                    &output.path,
                                    producer,
                                    &source_texts,
                                );
                            }
                            StlFileResult::Saved {
                                bytes: written,
                                sha256: digest,
                            }
                        }
                        Err(error) => StlFileResult::Failed {
                            code: error.code().to_owned(),
                            message: error.to_string(),
                        },
                    };
                    StlFile { output, result }
                })
                .collect();
            Ok(ExportStlReply {
                revision,
                pose_version,
                files,
            })
        })
        .await?;
        // Best effort: remember which model source each saved STL came from.
        let saved = reply
            .files
            .iter()
            .filter(|file| matches!(file.result, StlFileResult::Saved { .. }))
            .map(|file| project_root.join(&file.output.path))
            .collect();
        self.record_project_exports(&workspace_id, &reply.revision, saved)
            .await;
        Ok(reply)
    }

    pub(crate) async fn move_project_file(&self, args: MoveFile, actor: &str) -> Result<MoveFile> {
        validate_project_path(&args.source)?;
        validate_project_path(&args.destination)?;
        if args.source == args.destination {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Source and destination must be different paths",
            ));
        }

        let workspace = args.workspace_id.clone();
        let moved = self
            .edit_project_folder(&workspace, actor, move |root| {
                native::move_file(root, &args.source, &args.destination)?;
                Ok(args)
            })
            .await?;
        // The file is already at its new path. A model tab that has it open
        // follows that path in memory so the next disk scan is not a deletion.
        let directory = self.saved_project_directory(&moved.workspace_id).await?;
        self.follow_moved_file(&directory, &moved.source, &moved.destination)
            .await?;
        Ok(moved)
    }

    /// Retarget open model views of this folder. The parent project's committed
    /// revision and on-disk project metadata stay as they were.
    async fn follow_moved_file(
        &self,
        directory: &Path,
        source: &str,
        destination: &str,
    ) -> Result<()> {
        let disk = {
            let directory = directory.to_path_buf();
            tokio::task::spawn_blocking(move || portable::read_project_metadata(&directory))
                .await
                .ok()
                .and_then(Result::ok)
        };
        for id in self.list_workspaces().await {
            let _pin = match self.pin_workspace(&id).await {
                Ok(pin) => pin,
                Err(_) => continue,
            };
            let selected = {
                let all = match self.workspace_metadata(&id).await {
                    Ok(all) => all,
                    Err(_) => continue,
                };
                let stored = &all[&id].stored;
                stored.model_parent.is_some()
                    && stored
                        .project
                        .as_ref()
                        .is_some_and(|binding| binding.directory == directory)
            };
            if !selected {
                continue;
            }
            let mut all = self.workspace(&id).await?;
            let mut next = all
                .get(&id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?
                .stored
                .clone();
            let mut retargeted = false;
            let mut revisions = Vec::new();
            for rev_id in next.revisions.keys().cloned().collect::<Vec<_>>() {
                let Ok(loaded) = next.revisions.load(&rev_id).await else {
                    continue;
                };
                let mut revision = (*loaded).clone();
                let did = crate::project_entry::retarget_moved_entry(
                    &mut revision.inputs,
                    source,
                    destination,
                )?;
                retargeted |= did;
                revisions.push((rev_id, revision, did));
            }
            let mut drafts = Vec::new();
            for draft_id in next.drafts.keys().cloned().collect::<Vec<_>>() {
                let Ok(loaded) = next.drafts.load(&draft_id).await else {
                    continue;
                };
                let mut draft = (*loaded).clone();
                let did = crate::project_entry::retarget_moved_entry(
                    &mut draft.inputs,
                    source,
                    destination,
                )?;
                retargeted |= did;
                drafts.push((draft_id, draft, did));
            }
            if !retargeted {
                continue;
            }
            for (rev_id, mut revision, did) in revisions {
                if !did
                    && !crate::project_entry::relocate_moved_path(
                        &mut revision.inputs,
                        source,
                        destination,
                    )
                {
                    continue;
                }
                next.revisions.insert(rev_id, revision);
            }
            for (draft_id, mut draft, did) in drafts {
                if !did
                    && !crate::project_entry::relocate_moved_path(
                        &mut draft.inputs,
                        source,
                        destination,
                    )
                {
                    continue;
                }
                // The adapter text changed with the path. Leave its recorded
                // hash stale so a later build treats that generated file as edited.
                if let Some(hash) = draft.source_hashes.remove(source) {
                    draft
                        .source_hashes
                        .entry(destination.to_owned())
                        .or_insert(hash);
                }
                next.drafts.insert(draft_id, draft);
            }
            let matches_disk = disk.as_ref().is_some_and(|loaded| {
                next.revisions
                    .resident(&next.current)
                    .is_some_and(|current| {
                        crate::project_entry::sources_match_disk(&current.inputs, &loaded.inputs)
                    })
            });
            if matches_disk {
                let fingerprint = disk.as_ref().unwrap().fingerprint.clone();
                if let Some(binding) = next.project.as_mut() {
                    binding.fingerprint = fingerprint;
                }
            }
            self.persist(&next).await?;
            all.get_mut(&id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?
                .stored = next;
        }
        Ok(())
    }

    pub(crate) async fn create_project_directory(
        &self,
        args: CreateDirectory,
        actor: &str,
    ) -> Result<CreateDirectory> {
        // The managed assets directory itself is a valid directory to create.
        if !args.path.eq_ignore_ascii_case("assets") {
            validate_project_path(&args.path)?;
        }
        let workspace = args.workspace_id.clone();
        self.edit_project_folder(&workspace, actor, move |root| {
            native::create_directory(root, &args.path)?;
            Ok(args)
        })
        .await
    }

    /// User-facing create from the Explorer. Uses the same scoped mkdir as the
    /// agent `create_directory` tool.
    pub async fn create_directory(&self, workspace_id: String, path: String) -> Result<String> {
        let created = self
            .create_project_directory(CreateDirectory { workspace_id, path }, "local-user")
            .await?;
        Ok(created.path)
    }

    /// Create an empty starter model file in a saved project for Explorer → New Model.
    /// Without a `name` the model is named after its file.
    pub async fn create_model(
        &self,
        workspace_id: String,
        path: String,
        name: Option<String>,
    ) -> Result<String> {
        let created = self
            .create_project_model(CreateModel { workspace_id, path }, name, "local-user")
            .await?;
        Ok(created.path)
    }

    /// Change a model's name inside its file. The file name stays, so links to
    /// the model keep working. Open views pick the change up from disk.
    pub async fn rename_model(&self, workspace_id: &str, path: String, name: &str) -> Result<()> {
        validate_project_path(&path)?;
        let name = name.trim().to_owned();
        if !crate::native::project::is_native_path(&path) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Only Cadpad models can be renamed here",
            ));
        }
        if name.is_empty() || name.chars().count() > 120 || name.chars().any(char::is_control) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Enter a model name of up to 120 characters",
            ));
        }
        self.edit_project_folder(workspace_id, "local-user", move |root| {
            let file = portable::checked_path(root, &path)?;
            let mut document = crate::native::project::read(&file)?;
            if document.name == name {
                return Ok(());
            }
            document.name = name;
            crate::native::project::save(&file, &document)
        })
        .await
    }

    /// Delete a model by moving its file to the project's hidden trash folder.
    pub async fn trash_model(&self, workspace_id: &str, path: String) -> Result<TrashedModel> {
        validate_project_path(&path)?;
        let extension = path
            .rsplit_once('.')
            .map(|(_, extension)| extension.to_ascii_lowercase())
            .filter(|extension| matches!(extension.as_str(), "cadpad" | "py"))
            .ok_or_else(|| Error::domain("INVALID_REQUEST", "Only models can be deleted here"))?;
        self.edit_project_folder(workspace_id, "local-user", move |root| {
            // Read before the move, while links to the file still resolve.
            let used_by = crate::native::component::native_files(root)
                .map(|files| {
                    crate::native::component::used_by(&path, &files)
                        .into_iter()
                        .map(|user| user.path)
                        .collect()
                })
                .unwrap_or_default();
            for directory in [".cadpad", TRASH] {
                if !portable::checked_path(root, directory)?.exists() {
                    native::create_directory(root, directory)?;
                }
            }
            // Deleted files stay on this computer and out of version control.
            let ignore = format!("{TRASH}/.gitignore");
            if !portable::checked_path(root, &ignore)?.exists() {
                native::create_file(root, &ignore, b"*\n")?;
            }
            let now = now_ms();
            let trash = format!("{now}-{}.{extension}", crate::id());
            native::move_file(root, &path, &format!("{TRASH}/{trash}"))?;
            // The deletion is done; leftovers are tried again next time.
            let _ = prune_trash(root, now);
            Ok(TrashedModel {
                trash,
                path,
                used_by,
            })
        })
        .await
    }

    /// Remove deleted models that can no longer be undone. Run when a project opens.
    pub async fn clean_trash(&self, workspace_id: &str) -> Result<()> {
        self.edit_project_folder(workspace_id, "local-user", |root| {
            prune_trash(root, now_ms())
        })
        .await
    }

    /// How many deleted models the project's trash holds.
    pub async fn trash_count(&self, workspace_id: &str) -> Result<usize> {
        self.edit_project_folder(workspace_id, "local-user", |root| {
            Ok(trashed_files(root)?.len())
        })
        .await
    }

    /// Permanently remove every deleted model and return how many there were.
    pub async fn empty_trash(&self, workspace_id: &str) -> Result<usize> {
        self.edit_project_folder(workspace_id, "local-user", |root| {
            let files = trashed_files(root)?;
            for (_, path) in &files {
                std::fs::remove_file(path)?;
            }
            Ok(files.len())
        })
        .await
    }

    /// Put a deleted model back and return its path. Missing folders are made
    /// again, and a file that took the old path since is kept: the restored
    /// model then gets a numbered name.
    pub async fn restore_model(
        &self,
        workspace_id: &str,
        trash: String,
        path: String,
    ) -> Result<String> {
        validate_project_path(&path)?;
        if trash.contains("..")
            || trash.starts_with('.')
            || !trash
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        {
            return Err(Error::domain("INVALID_REQUEST", "Invalid deleted file"));
        }
        self.edit_project_folder(workspace_id, "local-user", move |root| {
            let source = format!("{TRASH}/{trash}");
            if !portable::checked_path(root, &source)?.is_file() {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "The deleted model is no longer in the project's trash",
                ));
            }
            for (index, _) in path.match_indices('/') {
                let directory = &path[..index];
                if !portable::checked_path(root, directory)?.exists() {
                    native::create_directory(root, directory)?;
                }
            }
            let (stem, extension) = path.rsplit_once('.').unwrap_or((&path, "cadpad"));
            let mut destination = path.clone();
            let mut number = 2;
            while portable::checked_path(root, &destination)?.exists() {
                destination = format!("{stem}_{number}.{extension}");
                number += 1;
            }
            native::move_file(root, &source, &destination)?;
            Ok(destination)
        })
        .await
    }

    /// Which of `paths` are gone from the project folder. Fails when the folder
    /// itself is unavailable, so an unplugged drive does not look like deletions.
    pub async fn missing_files(
        &self,
        workspace_id: &str,
        paths: Vec<String>,
    ) -> Result<Vec<String>> {
        let root = self.project_directory(workspace_id).await?;
        tokio::task::spawn_blocking(move || {
            std::fs::read_dir(&root)?;
            Ok(paths
                .into_iter()
                .filter(|path| {
                    portable::checked_path(&root, path).is_ok_and(|file| {
                        std::fs::symlink_metadata(file)
                            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                    })
                })
                .collect())
        })
        .await
        .map_err(|error| Error::domain("IO_ERROR", error.to_string()))?
    }

    /// When the change that `undo` would reverse in this model was made, in
    /// milliseconds. `None` when there is nothing to undo. Rebuilds and
    /// revisions that only followed other files on disk are passed over.
    pub async fn undo_time(&self, workspace_id: &str) -> Result<Option<u64>> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let workspaces = self.workspace(workspace_id).await?;
        let stored = &workspaces
            .get(workspace_id)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?
            .stored;
        let mut id = stored.current.as_str();
        while let Some(header) = stored.revisions.header(id) {
            if let Some(origin) = header.restored_from.as_deref() {
                id = origin;
                continue;
            }
            let Some(parent) = header
                .parent
                .as_deref()
                .and_then(|parent| stored.revisions.header(parent))
            else {
                break;
            };
            let entry = &header.entry_point;
            if *entry == parent.entry_point
                && header.source_hashes.get(entry) == parent.source_hashes.get(entry)
                && header.parameters == parent.parameters
                && header.assets == parent.assets
                && header.mesh_step == parent.mesh_step
            {
                id = &parent.id;
                continue;
            }
            return Ok(stored
                .jobs
                .values()
                .find(|job| job.resulting_revision.as_deref() == Some(id))
                .map(|job| job.created_at));
        }
        Ok(None)
    }

    /// Add a file from outside the project, such as one dropped on the Explorer.
    /// Returns its path. Existing files are never replaced: a taken name gets a
    /// number, unless that file already holds the same bytes.
    pub async fn add_model_file(
        &self,
        workspace_id: &str,
        folder: &str,
        name: &str,
        bytes: Vec<u8>,
    ) -> Result<String> {
        let path = if folder.is_empty() {
            name.to_owned()
        } else {
            format!("{folder}/{name}")
        };
        if name.contains('/') {
            return Err(Error::domain("INVALID_REQUEST", "Invalid file name"));
        }
        validate_project_path(&path)?;
        let native = crate::native::project::is_native_path(&path);
        let format = portable::model_file_format(&path);
        if !native && format.is_none() {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Only Cadpad, STEP and STL files can be added",
            ));
        }
        let limit = if native {
            crate::native::doc::MAX_DOCUMENT_BYTES
        } else {
            portable::ASSET_LIMIT
        };
        if bytes.len() > limit {
            return Err(Error::domain(
                "RESOURCE_LIMIT",
                format!("{name} is larger than {} MB", limit / (1024 * 1024)),
            ));
        }
        self.edit_project_folder(workspace_id, "local-user", move |root| {
            if format == Some("stl") {
                crate::stl_model::validate_stl(&bytes)?;
            }
            let (stem, extension) = path.rsplit_once('.').unwrap_or((&path, ""));
            let mut destination = path.clone();
            let mut number = 2;
            loop {
                let existing = portable::checked_path(root, &destination)?;
                if !existing.exists() {
                    break;
                }
                let same_size = existing
                    .metadata()
                    .is_ok_and(|file| file.is_file() && file.len() == bytes.len() as u64);
                if same_size && portable::read_bounded(&existing, limit)? == bytes {
                    return Ok(destination);
                }
                destination = format!("{stem}_{number}.{extension}");
                number += 1;
            }
            validate_project_path(&destination)?;
            native::create_file(root, &destination, &bytes)?;
            Ok(destination)
        })
        .await
    }

    /// Write an STL into a saved project as a new model file. Existing files are never replaced.
    pub async fn create_mesh_model(
        &self,
        workspace_id: String,
        path: String,
        bytes: Vec<u8>,
    ) -> Result<String> {
        validate_project_path(&path)?;
        if portable::model_file_format(&path) != Some("stl") {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "New mesh models must end in .stl",
            ));
        }
        self.edit_project_folder(&workspace_id, "local-user", move |root| {
            crate::stl_model::validate_stl(&bytes)?;
            native::create_file(root, &path, &bytes)?;
            Ok(path)
        })
        .await
    }

    pub(crate) async fn create_project_model(
        &self,
        args: CreateModel,
        name: Option<String>,
        actor: &str,
    ) -> Result<CreateModel> {
        validate_project_path(&args.path)?;
        if !(args.path.ends_with(".py") || crate::native::project::is_native_path(&args.path)) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "New models must end in .py or .cadpad",
            ));
        }
        if crate::native::project::is_native_path(&args.path) {
            self.create_native_file(&args.workspace_id, &args.path, name, None, None, actor)
                .await?;
            return Ok(args);
        }
        let workspace = args.workspace_id.clone();
        self.edit_project_folder(&workspace, actor, move |root| {
            native::create_file(root, &args.path, portable::STARTER_SOURCE.as_bytes())?;
            Ok(args)
        })
        .await
    }

    /// Write a starter `.cadpad` with its title and description already set, so callers
    /// never have to rewrite a native document as raw source after creating it.
    pub(crate) async fn create_native_file(
        &self,
        workspace: &str,
        path: &str,
        name: Option<String>,
        description: Option<String>,
        based_on: Option<String>,
        actor: &str,
    ) -> Result<()> {
        validate_project_path(path)?;
        let stem = path
            .rsplit('/')
            .next()
            .unwrap_or("model.cadpad")
            .trim_end_matches(".cadpad");
        let mut document =
            crate::native::project::starter(&crate::project_entry::native_catalog_label(stem));
        if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
            document.name = name;
        }
        if let Some(description) = description {
            document.description = description;
        }
        if based_on.is_some() {
            document.based_on = based_on;
            document.validate()?;
        }
        let bytes = document.to_bytes()?;
        let path = path.to_owned();
        self.edit_project_folder(workspace, actor, move |root| {
            native::create_file(root, &path, &bytes)?;
            Ok(())
        })
        .await
    }

    async fn edit_project_folder<T: Send + 'static>(
        &self,
        workspace: &str,
        actor: &str,
        edit: impl FnOnce(&Path) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let save = self.project_saves.clone().lock_owned().await;
        let root = self.saved_project_directory(workspace).await?;
        let actor = actor.to_owned();
        let core = self.clone();
        tokio::task::spawn_blocking(move || {
            // Hold the save lock even if the request disconnects during filesystem I/O.
            let _save = save;
            core.ensure_actor_active(&actor)?;
            edit(&root)
        })
        .await
        .map_err(|error| {
            Error::domain(
                "IO_ERROR",
                format!("Could not edit project folder: {error}"),
            )
        })?
    }

    async fn saved_project_directory(&self, workspace: &str) -> Result<PathBuf> {
        Ok(self
            .workspaces
            .lock()
            .await
            .get(workspace)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?
            .stored
            .project
            .as_ref()
            .ok_or_else(|| {
                Error::domain(
                    "INVALID_REQUEST",
                    "Save this model to a project folder first",
                )
            })?
            .directory
            .clone())
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use std::{
        ffi::{CStr, CString},
        fs::{File, OpenOptions},
        io::{self, Write},
        mem::MaybeUninit,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::{MetadataExt, OpenOptionsExt},
        },
    };
    // Darwin <sys/fcntl.h> and <sys/stdio.h> flags not exported by libc.
    const AT_SYMLINK_NOFOLLOW_ANY: libc::c_int = 0x0800;
    const RENAME_NOFOLLOW_ANY: libc::c_uint = 0x0000_0010;

    fn open_root(root: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
            .open(root)
    }

    fn path_string(path: &str) -> Result<CString> {
        CString::new(path).map_err(|_| Error::domain("INVALID_REQUEST", "Invalid project path"))
    }

    /// Write the frozen export to `path`. `scaled` replaces its bytes when the
    /// export asked for a scale: the artifact itself is left untouched.
    pub(super) fn save_stl(
        root: &Path,
        path: &str,
        export: &mut FrozenExport,
        scaled: Option<&[u8]>,
    ) -> Result<()> {
        let root = open_root(root)?;
        let destination = path_string(path)?;
        let temporary = path_string(&format!(".cadpad-export-{}.tmp", crate::id()))?;
        // SAFETY: the root descriptor and C string stay live during openat.
        let fd = unsafe {
            libc::openat(
                root.as_raw_fd(),
                temporary.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC,
                0o666 as libc::c_int,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: openat returned a new descriptor owned by this file.
        let mut file = unsafe { File::from_raw_fd(fd) };
        let result: Result<()> = (|| {
            match scaled {
                Some(bytes) => {
                    file.write_all(bytes)?;
                    file.sync_all()?;
                }
                None => export.copy_to(&mut file)?,
            }
            rename_exclusive(&root, &temporary, &destination)
                .map_err(|error| path_error(error, "Destination directory must already exist"))
        })();
        if result.is_err() {
            // SAFETY: the descriptor and C string stay live during unlinkat.
            unsafe { libc::unlinkat(root.as_raw_fd(), temporary.as_ptr(), 0) };
        }
        result
    }

    pub(super) fn move_file(root: &Path, source: &str, destination: &str) -> Result<()> {
        const MISSING_PATH: &str = "Source file and destination directory must already exist";
        let root = open_root(root)?;
        let source = path_string(source)?;
        let destination = path_string(destination)?;
        let mut metadata = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: fd and source stay live and the output buffer holds one stat.
        let result = unsafe {
            libc::fstatat(
                root.as_raw_fd(),
                source.as_ptr(),
                metadata.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW | AT_SYMLINK_NOFOLLOW_ANY,
            )
        };
        if result != 0 {
            return Err(path_error(io::Error::last_os_error(), MISSING_PATH));
        }
        // SAFETY: successful fstatat initialized the buffer.
        let metadata = unsafe { metadata.assume_init() };
        if metadata.st_mode & libc::S_IFMT != libc::S_IFREG
            || metadata.st_nlink != 1
            || metadata.st_dev as u64 != root.metadata()?.dev()
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Source must be a regular file without hard links on the project filesystem",
            ));
        }

        rename_exclusive(&root, &source, &destination)
            .map_err(|error| path_error(error, MISSING_PATH))
    }

    pub(super) fn create_directory(root: &Path, path: &str) -> Result<()> {
        let root = open_root(root)?;
        let destination = path_string(path)?;
        let temporary = path_string(&format!(".cadpad-mkdir-{}", crate::id()))?;
        // mkdirat can follow links in parent components. Create a single
        // temporary name at the root, then install it with the scoped rename.
        // SAFETY: the root descriptor and C string stay live.
        let result = unsafe { libc::mkdirat(root.as_raw_fd(), temporary.as_ptr(), 0o777) };
        if result != 0 {
            return Err(io::Error::last_os_error().into());
        }
        if let Err(error) = rename_exclusive(&root, &temporary, &destination) {
            // SAFETY: the descriptor and C string remain live. AT_REMOVEDIR
            // removes only the empty staging directory, without following links.
            if unsafe { libc::unlinkat(root.as_raw_fd(), temporary.as_ptr(), libc::AT_REMOVEDIR) }
                != 0
            {
                let cleanup = io::Error::last_os_error();
                if cleanup.kind() != io::ErrorKind::NotFound {
                    return Err(Error::domain(
                        "IO_ERROR",
                        format!(
                            "Could not create project directory ({error}) or remove its staging directory ({cleanup})"
                        ),
                    ));
                }
            }
            return Err(path_error(error, "Parent directory must already exist"));
        }
        Ok(())
    }

    pub(super) fn create_file(root: &Path, path: &str, bytes: &[u8]) -> Result<()> {
        let root = open_root(root)?;
        let destination = path_string(path)?;
        let temporary = path_string(&format!(".cadpad-new-{}", crate::id()))?;
        // SAFETY: the root descriptor and C string stay live during openat.
        let fd = unsafe {
            libc::openat(
                root.as_raw_fd(),
                temporary.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC,
                0o666 as libc::c_int,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: openat returned a new descriptor owned by this file.
        let mut file = unsafe { File::from_raw_fd(fd) };
        let result = (|| -> Result<()> {
            file.write_all(bytes)?;
            rename_exclusive(&root, &temporary, &destination)
                .map_err(|error| path_error(error, "Parent directory must already exist"))
        })();
        if result.is_err() {
            // SAFETY: the descriptor and C string stay live during unlinkat.
            unsafe { libc::unlinkat(root.as_raw_fd(), temporary.as_ptr(), 0) };
        }
        result
    }

    fn rename_exclusive(root: &File, source: &CStr, destination: &CStr) -> io::Result<()> {
        // Both complete paths are resolved from the root during the operation.
        let fd = root.as_raw_fd();
        // SAFETY: the directory descriptor and both C strings remain live.
        let result = unsafe {
            libc::renameatx_np(
                fd,
                source.as_ptr(),
                fd,
                destination.as_ptr(),
                libc::RENAME_EXCL | RENAME_NOFOLLOW_ANY,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn path_error(error: io::Error, missing_path: &str) -> Error {
        match error.raw_os_error() {
            Some(libc::ELOOP | libc::EXDEV) => Error::domain(
                "INVALID_REQUEST",
                "Use paths on the project filesystem without symbolic links",
            ),
            Some(libc::EEXIST) => Error::domain("INVALID_REQUEST", "Destination already exists"),
            Some(libc::ENOENT | libc::ENOTDIR) => Error::domain("INVALID_REQUEST", missing_path),
            _ => error.into(),
        }
    }
}

#[cfg(target_os = "linux")]
#[path = "project_files/linux.rs"]
mod native;

#[cfg(windows)]
#[path = "project_files/windows.rs"]
mod native;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod native {
    use super::*;

    fn unsupported() -> Error {
        Error::domain(
            "UNSUPPORTED_OPERATION",
            "Scoped project file operations are not supported on this operating system",
        )
    }

    pub(super) fn move_file(_root: &Path, _source: &str, _destination: &str) -> Result<()> {
        Err(unsupported())
    }

    pub(super) fn create_directory(_root: &Path, _path: &str) -> Result<()> {
        Err(unsupported())
    }

    pub(super) fn create_file(_root: &Path, _path: &str, _bytes: &[u8]) -> Result<()> {
        Err(unsupported())
    }

    pub(super) fn save_stl(
        _root: &Path,
        _path: &str,
        _export: &mut FrozenExport,
        _scaled: Option<&[u8]>,
    ) -> Result<()> {
        Err(unsupported())
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux", windows)))]
mod replace_export_tests {
    use super::*;

    #[test]
    fn only_an_unchanged_export_of_the_same_model_is_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        let stl = root.join("box.stl");
        std::fs::create_dir(root.join(".cadpad")).unwrap();
        std::fs::write(root.join("box.cadpad"), "{}").unwrap();
        // Saving never overwrites, as in the real exporter.
        let save = |source: Option<&str>, bytes: &str| {
            replacing_own_export(&root, "box.stl", source, || {
                let mut file = std::fs::File::create_new(&stl)?;
                std::io::Write::write_all(&mut file, bytes.as_bytes())?;
                Ok(())
            })
        };
        let text = || std::fs::read_to_string(&stl).unwrap();
        let own = Some("box.cadpad");

        std::fs::write(&stl, "mine").unwrap();
        assert!(save(own, "v1").is_err(), "a file without a record is kept");
        assert_eq!(text(), "mine");
        std::fs::remove_file(&stl).unwrap();

        save(own, "v1").unwrap();
        crate::exports::record(&root, "box.stl", "box.cadpad", "$native", "r1").unwrap();
        assert!(save(Some("lid.cadpad"), "v2").is_err());
        assert!(save(None, "v2").is_err());
        assert_eq!(text(), "v1");
        save(own, "v2").unwrap();
        assert_eq!(text(), "v2");

        crate::exports::record(&root, "box.stl", "box.cadpad", "$native", "r2").unwrap();
        let failed = replacing_own_export(&root, "box.stl", own, || {
            Err(Error::domain("IO_ERROR", "disk full"))
        });
        assert!(failed.is_err());
        assert_eq!(text(), "v2", "a failed save puts the old export back");
        std::fs::write(&stl, "edited").unwrap();
        assert!(save(own, "v3").is_err(), "an edited export is kept");
        assert_eq!(text(), "edited");
        let left: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

#[cfg(test)]
mod trash_tests {
    use super::*;

    #[test]
    fn trash_drops_old_and_surplus_models_but_not_other_files() {
        let root = tempfile::tempdir().unwrap();
        let trash = root.path().canonicalize().unwrap().join(TRASH);
        std::fs::create_dir_all(&trash).unwrap();
        let day = 24 * 60 * 60 * 1000;
        let now = 100 * day;
        let add = |time: u64| {
            let path = trash.join(format!("{time}-{}.cadpad", crate::id()));
            std::fs::write(&path, "x").unwrap();
            path
        };
        let expired = add(now - 31 * day);
        let kept = add(now - 29 * day);
        std::fs::write(trash.join(".gitignore"), "*").unwrap();
        std::fs::write(trash.join("1-notes.cadpad"), "mine").unwrap();
        let root = root.path().canonicalize().unwrap();
        prune_trash(&root, now).unwrap();
        assert!(!expired.exists());
        assert!(kept.exists());

        let recent: Vec<_> = (0..TRASH_FILES as u64).map(|n| add(now - n)).collect();
        prune_trash(&root, now).unwrap();
        assert!(!kept.exists(), "the oldest goes when there are too many");
        assert!(recent.iter().all(|path| path.exists()));
        assert!(trash.join(".gitignore").exists());
        assert!(trash.join("1-notes.cadpad").exists());
    }
}
