//! Scoped project file operations on Linux.
//!
//! `openat2` resolves every directory from the project root without following
//! symbolic links, leaving the root or crossing to another filesystem. The last
//! name is then acted on relative to that open directory, so replacing a parent
//! during the operation cannot redirect it. No operation replaces a file.
use super::*;
use std::{
    ffi::{CStr, CString},
    fs::File,
    io::{self, Write},
    mem::{MaybeUninit, size_of},
    os::{
        fd::{AsRawFd, FromRawFd, RawFd},
        unix::ffi::OsStrExt,
    },
};

const MISSING_PARENT: &str = "Parent directory must already exist";

fn c_string(bytes: &[u8]) -> Result<CString> {
    CString::new(bytes).map_err(|_| Error::domain("INVALID_REQUEST", "Invalid project path"))
}

fn open_directory(base: RawFd, path: &CStr, resolve: u64) -> io::Result<File> {
    // SAFETY: open_how is plain integers; later kernels define zero as "unset".
    let mut how = unsafe { std::mem::zeroed::<libc::open_how>() };
    how.flags = (libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) as u64;
    how.resolve = resolve;
    // SAFETY: path and how are live, and the exact structure size is passed.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            base,
            path.as_ptr(),
            &how as *const libc::open_how,
            size_of::<libc::open_how>(),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat2 returned a new descriptor owned by this file.
    Ok(unsafe { File::from_raw_fd(fd as RawFd) })
}

fn open_root(root: &Path) -> Result<File> {
    let path = c_string(root.as_os_str().as_bytes())?;
    open_directory(libc::AT_FDCWD, &path, libc::RESOLVE_NO_SYMLINKS)
        .map_err(|error| path_error(error, "The project folder no longer exists"))
}

/// A validated project path as its open parent directory and final name.
struct Entry {
    parent: File,
    name: CString,
}
impl Entry {
    fn open(root: &File, path: &str, missing_path: &str) -> Result<Self> {
        let (parent, name) = path.rsplit_once('/').unwrap_or((".", path));
        let parent = open_directory(
            root.as_raw_fd(),
            &c_string(parent.as_bytes())?,
            libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV,
        )
        .map_err(|error| path_error(error, missing_path))?;
        Ok(Self {
            parent,
            name: c_string(name.as_bytes())?,
        })
    }
    fn unlink(&self) -> io::Result<()> {
        // SAFETY: the descriptor and name stay live during unlinkat, which
        // never follows a symbolic link.
        check(unsafe { libc::unlinkat(self.parent.as_raw_fd(), self.name.as_ptr(), 0) })
    }
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Move a file, failing if the destination exists. Some filesystems (NFS, some
/// FUSE mounts) reject the flag that guarantees this. A hard link also refuses
/// an existing name, so those link the new name first and then drop the old one.
fn rename_exclusive(source: &Entry, destination: &Entry) -> io::Result<()> {
    let (from, to) = (source.parent.as_raw_fd(), destination.parent.as_raw_fd());
    // SAFETY: both descriptors and names stay live.
    let error = match check(unsafe {
        libc::renameat2(
            from,
            source.name.as_ptr(),
            to,
            destination.name.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    }) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    if !matches!(
        error.raw_os_error(),
        Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)
    ) {
        return Err(error);
    }
    // SAFETY: as above. Without AT_SYMLINK_FOLLOW a link is never followed.
    check(unsafe {
        libc::linkat(
            from,
            source.name.as_ptr(),
            to,
            destination.name.as_ptr(),
            0,
        )
    })
    .map_err(|link| match link.raw_os_error() {
        Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS | libc::EMLINK) => io::Error::new(
            io::ErrorKind::Unsupported,
            "This filesystem cannot move a file without risking an overwrite",
        ),
        _ => link,
    })?;
    if let Err(error) = source.unlink() {
        // Keep the original name: the caller reports the move as failed.
        let _ = destination.unlink();
        return Err(error);
    }
    Ok(())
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
    let root = open_root(root)?;
    let destination = Entry::open(&root, path, missing_path)?;
    let temporary = Entry {
        parent: destination.parent.try_clone()?,
        name: c_string(format!("{prefix}{}.tmp", crate::id()).as_bytes())?,
    };
    // SAFETY: the parent descriptor and name stay live during openat.
    let fd = unsafe {
        libc::openat(
            temporary.parent.as_raw_fd(),
            temporary.name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o666 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: openat returned a new descriptor owned by this file.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let result = write(&mut file).and_then(|()| {
        rename_exclusive(&temporary, &destination).map_err(|error| path_error(error, missing_path))
    });
    if result.is_err() {
        let _ = temporary.unlink();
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
    let root = open_root(root)?;
    let destination = Entry::open(&root, path, MISSING_PARENT)?;
    // SAFETY: the descriptor and name stay live. mkdirat fails on any existing
    // name, including a symbolic link, and the parent is already pinned.
    check(unsafe {
        libc::mkdirat(
            destination.parent.as_raw_fd(),
            destination.name.as_ptr(),
            0o777,
        )
    })
    .map_err(|error| path_error(error, MISSING_PARENT))
}

pub(super) fn move_file(root: &Path, source: &str, destination: &str) -> Result<()> {
    const MISSING_PATH: &str = "Source file and destination directory must already exist";
    let root = open_root(root)?;
    let source = Entry::open(&root, source, MISSING_PATH)?;
    let destination = Entry::open(&root, destination, MISSING_PATH)?;
    let stat = |directory: &File, name: &CStr, flags| -> io::Result<libc::stat> {
        let mut metadata = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the descriptor and name stay live, and the buffer holds one
        // stat, which a successful call initializes.
        unsafe {
            check(libc::fstatat(
                directory.as_raw_fd(),
                name.as_ptr(),
                metadata.as_mut_ptr(),
                flags,
            ))?;
            Ok(metadata.assume_init())
        }
    };
    let metadata = stat(&source.parent, &source.name, libc::AT_SYMLINK_NOFOLLOW)
        .map_err(|error| path_error(error, MISSING_PATH))?;
    if metadata.st_mode & libc::S_IFMT == libc::S_IFLNK {
        return Err(path_error(
            io::Error::from_raw_os_error(libc::ELOOP),
            MISSING_PATH,
        ));
    }
    if metadata.st_mode & libc::S_IFMT != libc::S_IFREG
        || metadata.st_nlink != 1
        || metadata.st_dev != stat(&root, c"", libc::AT_EMPTY_PATH)?.st_dev
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Source must be a regular file without hard links on the project filesystem",
        ));
    }
    rename_exclusive(&source, &destination).map_err(|error| path_error(error, MISSING_PATH))
}

fn path_error(error: io::Error, missing_path: &str) -> Error {
    match error.raw_os_error() {
        Some(libc::ELOOP | libc::EXDEV) => Error::domain(
            "INVALID_REQUEST",
            "Use paths on the project filesystem without symbolic links",
        ),
        Some(libc::EEXIST) => Error::domain("INVALID_REQUEST", "Destination already exists"),
        Some(libc::ENOENT | libc::ENOTDIR) => Error::domain("INVALID_REQUEST", missing_path),
        Some(libc::ENOSYS) => Error::domain(
            "UNSUPPORTED_OPERATION",
            "Scoped project file operations need Linux 5.6 or later",
        ),
        _ if error.kind() == io::ErrorKind::Unsupported => {
            Error::domain("UNSUPPORTED_OPERATION", error.to_string())
        }
        _ => error.into(),
    }
}
