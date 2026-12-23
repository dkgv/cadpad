//! WebAssembly stand-in for `windows_fs`. The sandbox's in-memory filesystem has
//! no links and no other process, so paths need no pinning.
use std::{
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

pub(crate) struct Pinned(PathBuf);

impl Pinned {
    pub fn open<'a>(root: &Path, names: impl IntoIterator<Item = &'a str>) -> io::Result<Self> {
        let mut path = root.to_path_buf();
        path.extend(names);
        Ok(Self(path))
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

pub(crate) fn open_no_follow(path: &Path, options: &OpenOptions) -> io::Result<File> {
    options.open(path)
}
