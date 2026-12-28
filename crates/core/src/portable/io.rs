use super::*;
use crate::{Error, Inputs, Result, validate_path};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub fn bytes_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
/// STL paths may live under `assets/`, which ordinary source paths reject.
pub fn mesh_path(path: &str) -> Result<()> {
    let portable = !path.is_empty()
        && path.len() <= 240
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.to_ascii_lowercase().ends_with(".stl")
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && !segment.starts_with('.')
                && !segment.eq_ignore_ascii_case("revisions")
                && !segment.eq_ignore_ascii_case("node_modules")
                && !segment.eq_ignore_ascii_case("__pycache__")
                && !segment.eq_ignore_ascii_case("venv")
                // Elsewhere these are ordinary names, and existing projects may
                // use them. Windows cannot create or open them.
                && !(cfg!(windows)
                    && (segment.ends_with(['.', ' ']) || crate::platform::reserved_name(segment)))
        });
    if portable {
        Ok(())
    } else {
        Err(Error::domain(
            "INVALID_REQUEST",
            "Choose an STL file inside this project",
        ))
    }
}
pub fn relative(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 240
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || path.split('/').any(|s| {
            s.is_empty()
                || s.starts_with('.')
                || s.ends_with(['.', ' '])
                || s.eq_ignore_ascii_case("revisions")
                || s.eq_ignore_ascii_case("assets")
                || crate::platform::reserved_name(s)
        })
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project paths must be portable relative paths without hidden, reserved or parent components",
        ));
    }
    Ok(())
}
pub fn fingerprint(inputs: &Inputs) -> Result<String> {
    Ok(bytes_hash(&serde_json::to_vec(inputs)?))
}
pub(crate) fn checked_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for component in Path::new(relative).components() {
        if !matches!(component, std::path::Component::Normal(_)) {
            return Err(Error::domain("INVALID_REQUEST", "Invalid project path"));
        }
        path.push(component);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Project symlinks are not followed",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(path)
}
pub(super) fn open_regular_project_file(path: &Path) -> Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(windows))]
    let file = options.open(path)?;
    #[cfg(windows)]
    let file = crate::windows_fs::open_no_follow(path, &options)?;
    if !file.metadata()?.is_file() {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Expected a regular project file",
        ));
    }
    Ok(file)
}
/// SHA-256 of a regular project file, streamed: same value as
/// `bytes_hash` of its bytes, at any size, in constant memory. For
/// fingerprints only; a file is still size-checked when its content is read.
pub fn file_hash(path: &Path) -> Result<String> {
    let mut file = open_regular_project_file(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}
/// [`file_hash`], remembered per path while the file's metadata identity is
/// unchanged. Placement lookups fingerprint every model file in the project on
/// each read; without this a large project re-hashes gigabytes every time.
pub fn file_hash_cached(path: &Path) -> Result<String> {
    use std::sync::{LazyLock, Mutex};
    static HASHES: LazyLock<Mutex<std::collections::HashMap<PathBuf, (String, String)>>> =
        LazyLock::new(Default::default);
    let mut file = open_regular_project_file(path)?;
    let identity = crate::artifacts::content_id(&file, &file.metadata()?);
    if let Some((known, hash)) = HASHES.lock().unwrap().get(path)
        && *known == identity
    {
        return Ok(hash.clone());
    }
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    let hash = format!("{:x}", hasher.finalize());
    // Written to while being read: do not remember a hash of mixed contents.
    if crate::artifacts::content_id(&file, &file.metadata()?) == identity {
        let mut hashes = HASHES.lock().unwrap();
        if hashes.len() >= 65_536 {
            hashes.clear();
        }
        hashes.insert(path.to_path_buf(), (identity, hash.clone()));
    }
    Ok(hash)
}
pub fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_regular_project_file(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    check_file_size(path, bytes.len(), limit)?;
    Ok(bytes)
}
pub(super) fn check_file_size(path: &Path, bytes: usize, limit: usize) -> Result<()> {
    if bytes > limit {
        return Err(Error::domain(
            "INVALID_REQUEST",
            format!("{} exceeds the {} byte limit", path.display(), limit),
        ));
    }
    Ok(())
}
pub(super) fn hash_bounded(path: &Path, limit: usize) -> Result<(String, usize)> {
    let mut reader = open_regular_project_file(path)?.take(limit as u64 + 1);
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    let mut size = 0;
    loop {
        let len = reader.read(&mut buffer)?;
        if len == 0 {
            break;
        }
        size += len;
        hasher.update(&buffer[..len]);
    }
    check_file_size(path, size, limit)?;
    Ok((format!("{:x}", hasher.finalize()), size))
}
pub(super) fn json_file<T: for<'de> Deserialize<'de>>(root: &Path, path: &str) -> Result<T> {
    Ok(serde_json::from_slice(&read_bounded(
        &checked_path(root, path)?,
        SOURCE_LIMIT,
    )?)?)
}
pub(super) fn file_gone(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
}

/// A project file removed outside Cadpad, including between a directory listing and the read.
pub(crate) fn is_missing(error: &Error) -> bool {
    match error {
        Error::Io(error) => file_gone(error),
        _ => false,
    }
}

/// `Ok(None)` when the file was deleted after it was discovered.
pub(crate) fn read_if_present(path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    match read_bounded(path, limit) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn hash_if_present(path: &Path, limit: usize) -> Result<Option<(String, usize)>> {
    match hash_bounded(path, limit) {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Read verified generator sidecars from the managed store under `root`.
///
/// Only `.cadpad/generators/<64-hex>.js` regular files are returned, keyed by
/// their project-relative managed path. Staging files left by an interrupted
/// publish are ignored. Symlinks and paths that escape the project are
/// rejected, and every file's bytes must match the digest in its name.
pub(crate) fn read_managed_generator_sources(
    root: &Path,
) -> Result<std::collections::BTreeMap<String, String>> {
    use crate::native::generator::{MANAGED_DIRECTORY, MAX_SOURCE_BYTES};
    let mut sources = std::collections::BTreeMap::new();
    let directory = checked_path(root, MANAGED_DIRECTORY)?;
    let metadata = match fs::symlink_metadata(&directory) {
        Ok(metadata) => metadata,
        Err(error) if file_gone(&error) => return Ok(sources),
        Err(error) => return Err(error.into()),
    };
    if metadata.file_type().is_symlink() {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project symlinks are not followed",
        ));
    }
    if !metadata.is_dir() {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Managed generator store must be a directory",
        ));
    }
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if file_gone(&error) => return Ok(sources),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(crate::native::store::STAGING_PREFIX) {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        if kind.is_symlink() {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project symlinks are not followed",
            ));
        }
        if !kind.is_file() {
            continue;
        }
        let Some(digest) = name.strip_suffix(".js") else {
            continue;
        };
        if !valid_hash(digest) {
            continue;
        }
        if sources.len() >= SOURCE_FILE_LIMIT {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project exceeds 4096 managed generator sources",
            ));
        }
        let relative = crate::native::generator::managed_path(digest);
        let path = checked_path(root, &relative)?;
        let bytes = read_bounded(&path, MAX_SOURCE_BYTES)?;
        let actual = bytes_hash(&bytes);
        if actual != digest {
            return Err(Error::domain(
                "SOURCE_DIGEST_MISMATCH",
                format!("Managed generator source `{relative}` does not match its digest"),
            )
            .with_details(serde_json::json!({
                "path": relative,
                "expected": digest,
                "actual": actual
            })));
        }
        let source = String::from_utf8(bytes).map_err(|_| {
            Error::domain(
                "INVALID_REQUEST",
                "Managed generator source must be UTF-8",
            )
        })?;
        sources.insert(relative, source);
    }
    Ok(sources)
}

pub(super) fn scan_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<String>,
    sources_only: bool,
    excluded: Option<&Path>,
) -> Result<()> {
    scan_files_at(root, directory, files, sources_only, excluded, false)
}

pub(super) fn scan_files_at(
    root: &Path,
    directory: &Path,
    files: &mut Vec<String>,
    sources_only: bool,
    excluded: Option<&Path>,
    nested: bool,
) -> Result<()> {
    if directory.strip_prefix(root).unwrap().components().count() > 16 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project directories exceed 16 nested levels",
        ));
    }
    // Finder deletes a file or folder out from under the listing. A nested
    // directory that is already gone contributes no files; the project root
    // disappearing is still a failure so an empty read cannot look like every
    // file was deleted.
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if nested && file_gone(&error) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.')
            || matches!(
                name.as_ref(),
                "assets" | "revisions" | "node_modules" | "__pycache__" | "venv"
            )
        {
            continue;
        }
        if excluded.is_some_and(|path| entry.path() == path) {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        // Unrelated links must not prevent loading regular project files.
        // Explicit reads and writes still reject links through checked_path.
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            scan_files_at(root, &entry.path(), files, sources_only, excluded, true)?;
        } else if kind.is_file()
            && (!sources_only
                || name.ends_with(".py")
                || crate::native::project::is_native_path(&name))
        {
            let relative = entry
                .path()
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if sources_only {
                validate_path(&relative)?;
            } else {
                self::relative(&relative)?;
            }
            files.push(relative);
            let limit = if sources_only { SOURCE_FILE_LIMIT } else { 256 };
            if files.len() > limit {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    if sources_only {
                        "Project exceeds 4096 Python source files"
                    } else {
                        "Project exceeds 256 managed assets"
                    },
                ));
            }
        }
    }
    Ok(())
}
/// STL files already in the project folder, including `assets/`. Symlinks are skipped.
pub fn list_mesh_files(directory: &Path) -> Result<Vec<String>> {
    let root = directory.canonicalize()?;
    let mut files = Vec::new();
    walk_model_files(
        &root,
        &root,
        &mut files,
        |path| mesh_path(path).is_ok(),
        256,
        None,
    )?;
    files.sort();
    Ok(files)
}
pub(crate) fn model_file_format(path: &str) -> Option<&'static str> {
    relative(path.strip_prefix("assets/").unwrap_or(path)).ok()?;
    match Path::new(path)
        .extension()?
        .to_str()?
        .to_ascii_lowercase()
        .as_str()
    {
        "step" | "stp" => Some("step"),
        "stl" => Some("stl"),
        _ => None,
    }
}
pub(crate) fn list_model_files(directory: &Path) -> Result<Vec<String>> {
    scan_model_files(directory, None)
}

/// Paths of the project's `.cadpad` models, without reading them.
pub(crate) fn list_native_files(directory: &Path) -> Result<Vec<String>> {
    let root = directory.canonicalize()?;
    let mut files = Vec::new();
    walk_model_files(
        &root,
        &root,
        &mut files,
        crate::native::project::is_native_path,
        SOURCE_FILE_LIMIT,
        None,
    )?;
    Ok(files)
}

pub(crate) fn list_project_model_tree(directory: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let mut directories = Vec::new();
    let models = scan_model_files(directory, Some(&mut directories))?;
    // `assets` was entered only to reach generated import copies.
    if !models.iter().any(|path| path.starts_with("assets/"))
        && !directories.iter().any(|path| path.starts_with("assets/"))
    {
        directories.retain(|path| path != "assets");
    }
    directories.sort();
    Ok((models, directories))
}

pub(super) fn scan_model_files(
    directory: &Path,
    directories: Option<&mut Vec<String>>,
) -> Result<Vec<String>> {
    let root = directory.canonicalize()?;
    let mut files = Vec::new();
    walk_model_files(
        &root,
        &root,
        &mut files,
        |path| model_file_format(path).is_some(),
        usize::MAX,
        directories,
    )?;
    files.sort();
    Ok(files)
}
pub(super) fn walk_model_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<String>,
    accepts: fn(&str) -> bool,
    limit: usize,
    mut directories: Option<&mut Vec<String>>,
) -> Result<()> {
    let relative_directory = directory.strip_prefix(root).unwrap();
    if files.len() >= limit || relative_directory.components().count() > 16 {
        return Ok(());
    }
    // Older saves left generated copies in assets/imports/project/. The original
    // file is already in the tree; a save deletes the copy while that file exists.
    let relative_path = relative_directory.to_string_lossy().replace('\\', "/");
    if relative_path == "assets/imports" || relative_path.starts_with("assets/imports/") {
        return Ok(());
    }
    if let Some(paths) = directories.as_deref_mut()
        && let Some(path) = relative_directory.to_str()
    {
        let path = path.replace(std::path::MAIN_SEPARATOR, "/");
        if path == "assets" || relative(path.strip_prefix("assets/").unwrap_or(&path)).is_ok() {
            paths.push(path);
        }
    }
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for entry in entries {
        if files.len() >= limit {
            break;
        }
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.')
            || matches!(
                name.as_ref(),
                "revisions" | "node_modules" | "__pycache__" | "venv"
            )
        {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            walk_model_files(
                root,
                &entry.path(),
                files,
                accepts,
                limit,
                directories.as_deref_mut(),
            )?;
        } else if kind.is_file() {
            let relative = entry
                .path()
                .strip_prefix(root)
                .unwrap_or(entry.path().as_path())
                .to_string_lossy()
                .replace('\\', "/");
            if accepts(&relative) {
                files.push(relative);
            }
        }
    }
    Ok(())
}
#[derive(Clone, Debug, PartialEq)]
pub struct StlSummary {
    pub format: &'static str,
    pub triangles: u64,
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub size: [f64; 3],
}
pub(super) fn stl_summary(format: &'static str, triangles: u64, min: [f64; 3], max: [f64; 3]) -> StlSummary {
    StlSummary {
        format,
        triangles,
        min,
        max,
        size: [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
    }
}
/// Bounds and triangle count only. The mesh is not stored or imported.
pub fn summarize_stl(bytes: &[u8]) -> Result<StlSummary> {
    visit_stl(bytes, |_| Ok(()))
}

pub(crate) fn visit_stl(
    bytes: &[u8],
    mut vertex: impl FnMut([f64; 3]) -> Result<()>,
) -> Result<StlSummary> {
    if bytes.len() >= 84 {
        let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as u64;
        let binary_len = 84u64.saturating_add(count.saturating_mul(50));
        if count > 0 && binary_len == bytes.len() as u64 {
            return summarize_binary_stl(bytes, count, vertex);
        }
    }
    let text = String::from_utf8_lossy(bytes);
    if text.to_ascii_lowercase().contains("facet") {
        return summarize_ascii_stl(&text, &mut vertex);
    }
    Err(Error::domain(
        "INVALID_GEOMETRY",
        "STL is neither a valid binary nor ASCII mesh",
    ))
}
pub(super) fn summarize_binary_stl(
    bytes: &[u8],
    count: u64,
    mut emit: impl FnMut([f64; 3]) -> Result<()>,
) -> Result<StlSummary> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for index in 0..count {
        let start = 84 + index as usize * 50;
        let record = &bytes[start..start + 50];
        for vertex in 0..3 {
            let offset = 12 + vertex * 12;
            let point = [
                f32::from_le_bytes(record[offset..offset + 4].try_into().unwrap()) as f64,
                f32::from_le_bytes(record[offset + 4..offset + 8].try_into().unwrap()) as f64,
                f32::from_le_bytes(record[offset + 8..offset + 12].try_into().unwrap()) as f64,
            ];
            if point.iter().any(|value| !value.is_finite()) {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "STL coordinates are not finite",
                ));
            }
            emit(point)?;
            for axis in 0..3 {
                min[axis] = min[axis].min(point[axis]);
                max[axis] = max[axis].max(point[axis]);
            }
        }
    }
    Ok(stl_summary("binary", count, min, max))
}
pub(super) fn summarize_ascii_stl(
    text: &str,
    mut emit: impl FnMut([f64; 3]) -> Result<()>,
) -> Result<StlSummary> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut vertices = 0u64;
    for line in text.lines() {
        let line = line.trim();
        if !line.to_ascii_lowercase().starts_with("vertex") {
            continue;
        }
        let mut values = line.split_whitespace().skip(1);
        let point = [
            values.next().and_then(|value| value.parse::<f64>().ok()),
            values.next().and_then(|value| value.parse::<f64>().ok()),
            values.next().and_then(|value| value.parse::<f64>().ok()),
        ];
        let Some(point) = point[0]
            .zip(point[1])
            .zip(point[2])
            .map(|((x, y), z)| [x, y, z])
        else {
            return Err(Error::domain(
                "INVALID_GEOMETRY",
                "ASCII STL vertex is malformed",
            ));
        };
        if point.iter().any(|value| !value.is_finite()) {
            return Err(Error::domain(
                "INVALID_GEOMETRY",
                "STL coordinates are not finite",
            ));
        }
        emit(point)?;
        vertices += 1;
        for axis in 0..3 {
            min[axis] = min[axis].min(point[axis]);
            max[axis] = max[axis].max(point[axis]);
        }
    }
    if vertices == 0 || vertices % 3 != 0 {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "ASCII STL has no usable triangles",
        ));
    }
    Ok(stl_summary("ascii", vertices / 3, min, max))
}

#[cfg(test)]
mod managed_generator_tests {
    use super::*;
    use crate::native::generator::{MANAGED_DIRECTORY, MAX_SOURCE_BYTES};
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const CODE: &str = "function generate(inputs) { return { outputs: {} }; }";

    fn write_sidecar(root: &Path, code: &str) -> (String, PathBuf) {
        let digest = bytes_hash(code.as_bytes());
        let path = root.join(crate::native::generator::managed_path(&digest));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, code).unwrap();
        (digest, path)
    }

    #[test]
    fn reads_verified_sidecars_and_ignores_staging_and_unrelated_entries() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (digest, _) = write_sidecar(root, CODE);
        let generators = root.join(MANAGED_DIRECTORY);
        fs::write(generators.join(".tmp-interrupted"), b"half written").unwrap();
        fs::write(generators.join("notes.txt"), b"not a sidecar").unwrap();
        fs::write(generators.join("not-a-digest.js"), b"ignored").unwrap();

        let sources = read_managed_generator_sources(root).unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(
            sources
                .get(&crate::native::generator::managed_path(&digest))
                .map(String::as_str),
            Some(CODE)
        );
    }

    #[test]
    fn missing_store_is_empty() {
        let temp = tempfile::tempdir().unwrap();
        assert!(
            read_managed_generator_sources(temp.path())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn changed_bytes_fail_verification() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (_, path) = write_sidecar(root, CODE);
        fs::write(&path, b"function generate(){return {outputs:{}};}").unwrap();
        let error = read_managed_generator_sources(root).unwrap_err();
        assert_eq!(error.code(), "SOURCE_DIGEST_MISMATCH");
    }

    #[test]
    fn oversized_sidecar_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let code = vec![b'a'; MAX_SOURCE_BYTES + 1];
        let digest = bytes_hash(&code);
        let path = root.join(crate::native::generator::managed_path(&digest));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &code).unwrap();
        let error = read_managed_generator_sources(root).unwrap_err();
        assert_eq!(error.code(), "INVALID_REQUEST");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_sidecars_and_store_directories_are_rejected() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let outside = tempfile::tempdir().unwrap();
        let digest = bytes_hash(CODE.as_bytes());
        let relative = crate::native::generator::managed_path(&digest);
        fs::create_dir_all(root.join(MANAGED_DIRECTORY)).unwrap();
        let outside_file = outside.path().join("source.js");
        fs::write(&outside_file, CODE).unwrap();
        symlink(&outside_file, root.join(&relative)).unwrap();
        let error = read_managed_generator_sources(root).unwrap_err();
        assert_eq!(error.code(), "INVALID_REQUEST");

        let root2 = temp.path().join("root2");
        fs::create_dir_all(root2.join(".cadpad")).unwrap();
        let outside_dir = outside.path().join("generators");
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(outside_dir.join(format!("{digest}.js")), CODE).unwrap();
        symlink(&outside_dir, root2.join(MANAGED_DIRECTORY)).unwrap();
        let error = read_managed_generator_sources(&root2).unwrap_err();
        assert_eq!(error.code(), "INVALID_REQUEST");
    }
}
