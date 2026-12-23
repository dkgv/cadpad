//! `PATH` lookup extended with the folders that installers use. Apps started
//! from a desktop do not see what a shell profile adds to `PATH`.
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

pub async fn find(
    name: &str,
    suffixes: &'static [&'static str],
    extra: Vec<PathBuf>,
    usable: impl Fn(&Path) -> bool + Send + 'static,
) -> Option<PathBuf> {
    let name = name.to_owned();
    // A folder on a network drive can be slow.
    tokio::task::spawn_blocking(move || {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .chain(extra)
            // Never a program from the current directory.
            .filter(|folder| folder.is_absolute())
            .flat_map(|folder| {
                suffixes
                    .iter()
                    .map(|suffix| folder.join(format!("{name}{suffix}")))
                    .collect::<Vec<_>>()
            })
            .find(|path| usable(path))
    })
    .await
    .ok()?
}

/// `<root>/<version>/<folder>` for each version, newest first.
pub fn versions(root: &Path, folder: &str) -> Vec<PathBuf> {
    let key = |path: &PathBuf| -> Vec<u64> {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse().ok())
            .collect()
    };
    let mut found: Vec<_> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    found.sort_by_key(|path| std::cmp::Reverse(key(path)));
    found.into_iter().map(|path| path.join(folder)).collect()
}

/// `PATH` with the program's own folder added last, or `None` if it is there.
pub fn path_with(program: &Path) -> Option<OsString> {
    let folder = program.parent()?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<_> = std::env::split_paths(&path).collect();
    if folders.iter().any(|known| known == folder) {
        return None;
    }
    folders.push(folder.into());
    std::env::join_paths(folders).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_version_comes_first() {
        let root = tempfile::tempdir().unwrap();
        for version in ["v9.1.0", "v22.3.0", "v22.12.1"] {
            std::fs::create_dir(root.path().join(version)).unwrap();
        }
        let found = versions(root.path(), "bin");
        let names: Vec<_> = found
            .iter()
            .map(|path| path.parent().unwrap().file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["v22.12.1", "v22.3.0", "v9.1.0"]);
    }
}
