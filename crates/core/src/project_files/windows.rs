//! Scoped project file operations on Windows.
//!
//! The project root and every directory down to the destination are pinned (see
//! `windows_fs`), so none can become a link or junction during the operation.
//! No operation replaces a file.
use super::*;
use crate::windows_fs::{self, Pinned};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
};
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_DIRECTORY, ERROR_FILE_EXISTS, ERROR_NOT_SAME_DEVICE,
};

const MISSING_PARENT: &str = "Parent directory must already exist";

/// The pinned parent of a validated project path, and the full path.
fn entry(root: &Path, path: &str, missing_path: &str) -> Result<(Pinned, PathBuf)> {
    let mut names: Vec<&str> = path.split('/').collect();
    let name = names
        .pop()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| Error::domain("INVALID_REQUEST", "Invalid project path"))?;
    let parent = Pinned::open(root, names).map_err(|error| path_error(error, missing_path))?;
    let full = parent.join(name);
    Ok((parent, full))
}

/// Write a new file under a temporary name in the destination's own directory
/// and give it its final name once `write` has completed.
fn publish(
    root: &Path,
    path: &str,
    prefix: &str,
    missing_path: &str,
    write: impl FnOnce(&mut File) -> Result<()>,
) -> Result<()> {
    let (parent, destination) = entry(root, path, missing_path)?;
    let temporary = parent.join(&format!("{prefix}{}.tmp", crate::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = write(&mut file).and_then(|()| {
        drop(file);
        windows_fs::rename_exclusive(&temporary, &destination)
            .map_err(|error| path_error(error, missing_path))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// Write the frozen export to `path`. `scaled` replaces its bytes when the
/// export asked for a scale: the artifact itself is left untouched.
pub(super) fn save_stl(
    root: &Path,
    path: &str,
    export: &mut FrozenExport,
    scaled: Option<&[u8]>,
) -> Result<()> {
    publish(
        root,
        path,
        ".cadpad-export-",
        "Destination directory must already exist",
        |file| match scaled {
            Some(bytes) => {
                file.write_all(bytes)?;
                Ok(file.sync_all()?)
            }
            None => export.copy_to(file),
        },
    )
}

pub(super) fn create_file(root: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    publish(root, path, ".cadpad-new-", MISSING_PARENT, |file| {
        Ok(file.write_all(bytes)?)
    })
}

pub(super) fn create_directory(root: &Path, path: &str) -> Result<()> {
    let (_parent, destination) = entry(root, path, MISSING_PARENT)?;
    std::fs::create_dir(destination).map_err(|error| path_error(error, MISSING_PARENT))
}

pub(super) fn move_file(root: &Path, source: &str, destination: &str) -> Result<()> {
    const MISSING_PATH: &str = "Source file and destination directory must already exist";
    let (_source_parent, source) = entry(root, source, MISSING_PATH)?;
    let (_destination_parent, destination) = entry(root, destination, MISSING_PATH)?;
    if std::fs::symlink_metadata(&source).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(not_a_plain_file());
    }
    let file = windows_fs::open_no_follow(&source, OpenOptions::new().read(true))
        .map_err(|error| path_error(error, MISSING_PATH))?;
    if !file.metadata()?.is_file() || windows_fs::hard_links(&file)? != 1 {
        return Err(not_a_plain_file());
    }
    drop(file);
    windows_fs::rename_exclusive(&source, &destination)
        .map_err(|error| path_error(error, MISSING_PATH))
}

fn not_a_plain_file() -> Error {
    Error::domain(
        "INVALID_REQUEST",
        "Source must be a regular file without hard links on the project filesystem",
    )
}

fn path_error(error: io::Error, missing_path: &str) -> Error {
    if windows_fs::is_link_error(&error) {
        return Error::domain(
            "INVALID_REQUEST",
            "Use paths on the project filesystem without symbolic links",
        );
    }
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_NOT_SAME_DEVICE) => Error::domain(
            "INVALID_REQUEST",
            "Use paths on the project filesystem without symbolic links",
        ),
        Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) => {
            Error::domain("INVALID_REQUEST", "Destination already exists")
        }
        Some(ERROR_DIRECTORY) => Error::domain("INVALID_REQUEST", missing_path),
        _ if matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        ) =>
        {
            Error::domain("INVALID_REQUEST", missing_path)
        }
        _ => error.into(),
    }
}
