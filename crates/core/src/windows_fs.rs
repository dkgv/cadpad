//! Link-safe file access on Windows.
//!
//! Unix code opens each path component relative to an open directory. Here,
//! [`Pinned`] keeps every directory of a path open without allowing deletion:
//! Windows then refuses to rename, delete or replace any of them, so ordinary
//! paths below stay valid until the pin is dropped.
//!
//! Symbolic links and junctions are refused. Cloud placeholders (OneDrive and
//! similar) are ordinary files that download when read, and are accepted.
use std::{
    fs::{File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{FileExt, MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    sync::Arc,
};
use windows_sys::Win32::{
    Foundation::{ERROR_CANT_ACCESS_FILE, HANDLE},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileBasicInfo, FileIdInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    },
};

fn link_error() -> io::Error {
    io::Error::from_raw_os_error(ERROR_CANT_ACCESS_FILE as i32)
}
pub(crate) fn is_link_error(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_CANT_ACCESS_FILE as i32)
}
/// True for links and junctions, false for cloud placeholders.
fn is_link(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// Which file a handle refers to, independent of its path and contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FileId {
    volume: u64,
    file: u128,
}
impl FileId {
    pub fn of(file: &File) -> io::Result<Self> {
        // SAFETY: the handle is live and the buffer has the queried type.
        unsafe {
            let handle = file.as_raw_handle() as HANDLE;
            let mut info = std::mem::zeroed::<FILE_ID_INFO>();
            if GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                (&raw mut info).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            ) != 0
            {
                return Ok(Self {
                    volume: info.VolumeSerialNumber,
                    file: u128::from_le_bytes(info.FileId.Identifier),
                });
            }
        }
        // FAT volumes and some network shares only have the older, shorter ID.
        let info = basic_information(file)?;
        Ok(Self {
            volume: info.dwVolumeSerialNumber.into(),
            file: u128::from(info.nFileIndexHigh) << 32 | u128::from(info.nFileIndexLow),
        })
    }
}
fn basic_information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    // SAFETY: the handle is live and the structure is written on success.
    unsafe {
        let mut info = std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>();
        if GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }
}
pub(crate) fn hard_links(file: &File) -> io::Result<u32> {
    Ok(basic_information(file)?.nNumberOfLinks)
}
/// Time of the last change to contents or metadata, like the Unix change time.
/// Programs that restore a modification time do not restore this one.
pub(crate) fn change_time(file: &File) -> io::Result<i64> {
    // SAFETY: the handle is live and the buffer has the queried type.
    unsafe {
        let mut info = std::mem::zeroed::<FILE_BASIC_INFO>();
        if GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileBasicInfo,
            (&raw mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ChangeTime)
    }
}

/// A file with a position of its own.
///
/// Reading at an offset leaves the cursor alone on Unix but moves it on
/// Windows, for every clone of the handle. Code that reads or writes in order
/// while others read the same file at offsets has to go through this.
pub(crate) struct Positioned {
    file: Arc<File>,
    offset: u64,
}
impl Positioned {
    pub fn start(file: Arc<File>) -> Self {
        Self { file, offset: 0 }
    }
}
impl Read for Positioned {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.file.seek_read(buffer, self.offset)?;
        self.offset += count as u64;
        Ok(count)
    }
}
impl Write for Positioned {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.file.seek_write(bytes, self.offset)?;
        self.offset += count as u64;
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&*self.file).flush()
    }
}
impl Seek for Positioned {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let (base, change) = match position {
            SeekFrom::Start(offset) => (offset, 0),
            SeekFrom::Current(change) => (self.offset, change),
            SeekFrom::End(change) => (self.file.metadata()?.len(), change),
        };
        self.offset = base
            .checked_add_signed(change)
            .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.offset)
    }
}

/// Open an existing file without following a link in its last component.
pub(crate) fn open_no_follow(path: &Path, options: &OpenOptions) -> io::Result<File> {
    let file = options
        .clone()
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if is_link(&metadata) {
        return Err(link_error());
    }
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(file);
    }
    // A cloud placeholder: only an ordinary open downloads its contents. The
    // file ID proves that it is still the entry checked above.
    let contents = options.open(path)?;
    if FileId::of(&contents)? != FileId::of(&file)? {
        return Err(link_error());
    }
    Ok(contents)
}

/// An existing directory below a root, protected against replacement.
pub(crate) struct Pinned {
    path: PathBuf,
    _directories: Vec<File>,
}
impl Pinned {
    /// Pin `root` and each named directory below it.
    pub fn open<'a>(
        root: &Path,
        components: impl IntoIterator<Item = &'a str>,
    ) -> io::Result<Self> {
        let mut path = root.to_path_buf();
        let mut directories = vec![Self::pin(&path)?];
        for component in components {
            path.push(component);
            directories.push(Self::pin(&path)?);
        }
        Ok(Self {
            path,
            _directories: directories,
        })
    }
    fn pin(path: &Path) -> io::Result<File> {
        let directory = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = directory.metadata()?;
        if is_link(&metadata) {
            return Err(link_error());
        }
        if !metadata.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(directory)
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

/// Move a file or directory on one volume. An existing destination is an error.
pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    crate::platform::retry_locked(|| {
        // SAFETY: both strings are live and NUL-terminated. Without the replace
        // and copy flags the call neither overwrites nor crosses volumes.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })
}

/// Delete a leased cache directory. Windows cannot rename a directory while a
/// file in it is open, so the usual "rename, then delete" is not available. The
/// exclusively locked `.lease` goes last instead: until then every new user of
/// the directory finds it busy. A user that recreates the directory after that
/// owns a new one, which stays.
pub(crate) fn remove_leased_directory(path: &Path, lease: File) -> io::Result<()> {
    let pinned = Pinned::open(path, [])?;
    for entry in std::fs::read_dir(pinned.path())? {
        let entry = entry?;
        if entry.file_name() == ".lease" {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    drop(pinned);
    std::fs::remove_file(path.join(".lease"))?;
    drop(lease);
    match std::fs::remove_dir(path) {
        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_at_offsets_do_not_disturb_a_positioned_file() {
        let file = Arc::new(tempfile::tempfile().unwrap());
        let mut writer = Positioned::start(file.clone());
        writer.write_all(b"first").unwrap();
        let mut byte = [0];
        file.seek_read(&mut byte, 1).unwrap();
        writer.write_all(b" second").unwrap();
        let mut reader = Positioned::start(file.clone());
        reader.read_exact(&mut byte).unwrap();
        file.seek_read(&mut [0], 9).unwrap();
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        assert_eq!((byte[0], rest.as_str()), (b'f', "irst second"));
    }
}
