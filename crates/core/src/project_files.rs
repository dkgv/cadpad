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
    workspace_id: String,
    /// Path of the new directory, relative to the project folder.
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
        if !cfg!(target_os = "macos") {
            return Err(unsupported());
        }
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
            if !destinations.insert(output.path.to_lowercase()) {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "STL destinations must be distinct",
                ));
            }
        }

        let _memory = self.pin_workspace(&workspace_id).await?;
        let directory = self.saved_project_directory(&workspace_id).await?;
        let mut pose = json!({"pose_version":pose_version});
        let pose_version = self
            .query_pose(&workspace_id, &revision, &mut pose)
            .await?
            .unwrap();
        // Generate and retain every artifact before publishing any file.
        let mut exports = Vec::with_capacity(outputs.len());
        for output in outputs {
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
            exports.push((output, frozen, reply.sha256));
        }
        self.edit_project_folder(&workspace_id, actor, move |root| {
            if root != directory {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "The project folder changed during export",
                ));
            }
            let files = exports
                .into_iter()
                .map(|(output, mut frozen, sha256)| {
                    let result = match native::save_stl(root, &output.path, &mut frozen) {
                        Ok(()) => StlFileResult::Saved {
                            bytes: frozen.bytes(),
                            sha256,
                        },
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
        .await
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
        self.edit_project_folder(&workspace, actor, move |root| {
            native::move_file(root, &args.source, &args.destination)?;
            Ok(args)
        })
        .await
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

fn unsupported() -> Error {
    Error::domain(
        "UNSUPPORTED_OPERATION",
        "Scoped project file operations require macOS",
    )
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use std::{
        ffi::{CStr, CString},
        fs::{File, OpenOptions},
        io,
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

    pub(super) fn save_stl(root: &Path, path: &str, export: &mut FrozenExport) -> Result<()> {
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
        let result = export.copy_to(&mut file).and_then(|()| {
            rename_exclusive(&root, &temporary, &destination)
                .map_err(|error| path_error(error, "Destination directory must already exist"))
        });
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

#[cfg(not(target_os = "macos"))]
mod native {
    use super::*;

    pub(super) fn move_file(_root: &Path, _source: &str, _destination: &str) -> Result<()> {
        Err(unsupported())
    }

    pub(super) fn create_directory(_root: &Path, _path: &str) -> Result<()> {
        Err(unsupported())
    }

    pub(super) fn save_stl(_root: &Path, _path: &str, _export: &mut FrozenExport) -> Result<()> {
        Err(unsupported())
    }
}
