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
                    let result = match native::save_stl(root, &output.path, &mut frozen, scaled.as_deref()) {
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
    pub async fn create_model(&self, workspace_id: String, path: String) -> Result<String> {
        let created = self
            .create_project_model(CreateModel { workspace_id, path }, "local-user")
            .await?;
        Ok(created.path)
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
            self.create_native_file(&args.workspace_id, &args.path, None, None, actor)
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
        actor: &str,
    ) -> Result<()> {
        validate_project_path(path)?;
        let stem = path
            .rsplit('/')
            .next()
            .unwrap_or("model.cadpad")
            .trim_end_matches(".cadpad");
        let mut document = crate::native::project::starter(stem);
        if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
            document.name = name;
        }
        if let Some(description) = description {
            document.description = description;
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
