use super::*;
use super::io::{
    file_gone, hash_if_present, json_file, read_managed_generator_sources, scan_files,
};
use super::mesh_history::{migrate_mesh_edits, original_import_is_present};
use crate::{Error, Inputs, Result, Revision, id, validate_path};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// Manifest directory. Folder projects keep it in `.cadpad` once `project.json`
/// is there. A `.cadpad` that only holds requirements, placements, or mesh
/// notes is not the manifest: those files must not hide a `project.json` that
/// still sits beside the source.
pub fn metadata_directory(directory: &Path) -> Result<PathBuf> {
    let config = checked_path(directory, ".cadpad")?;
    if config.join("project.json").is_file() {
        Ok(config)
    } else {
        Ok(directory.to_path_buf())
    }
}
/// Project-relative source entries: `.cadpad` native models and `.py` files.
pub fn python_entry_points(directory: &Path) -> Result<Vec<String>> {
    model_entry_points(directory)
}

pub fn model_entry_points(directory: &Path) -> Result<Vec<String>> {
    let root = directory.canonicalize()?;
    let mut paths = Vec::new();
    scan_files(&root, &root, &mut paths, true, None)?;
    paths.sort();
    Ok(paths)
}
/// A generated entry name that collides with no project source file:
/// `cadpad_entry.py`, `cadpad_entry_1.py`, … or `cadpad_view_0.py`, ….
pub(crate) fn unused_entry_name(root: &Path, prefix: &str) -> Result<String> {
    let taken = python_entry_points(root)?;
    let entries = checked_path(root, ".cadpad")?.join(ENTRIES_DIRECTORY);
    let bare = prefix == "cadpad_entry";
    (0..SOURCE_FILE_LIMIT)
        .map(|index| {
            if bare && index == 0 {
                format!("{prefix}.py")
            } else {
                format!("{prefix}_{index}.py")
            }
        })
        .find(|name| !taken.contains(name) && !entries.join(name).exists())
        .ok_or_else(|| Error::domain("INVALID_REQUEST", "Project has too many source files"))
}

/// Add only Cadpad configuration; existing source and unrelated files stay in place.
pub fn initialize_project_browser(directory: &Path) -> Result<()> {
    let root = directory.canonicalize()?;
    let name = unused_entry_name(&root, "cadpad_view")?;
    initialize_folder_with(&root, &name, Some(PROJECT_BROWSER_SOURCE))
}

pub fn initialize_folder(directory: &Path, entry: &str) -> Result<()> {
    initialize_folder_with(&directory.canonicalize()?, entry, None)
}

/// Creates `.cadpad`. A `generated` entry source is stored under
/// `.cadpad/entries/` instead of the project root.
pub(crate) fn initialize_folder_with(
    root: &Path,
    entry: &str,
    generated: Option<&str>,
) -> Result<()> {
    let root = root.canonicalize()?;
    validate_path(entry)?;
    let mut paths = python_entry_points(&root)?;
    match generated {
        Some(source) if is_generated_entry(source) && !paths.contains(&entry.to_string()) => {
            paths.push(entry.into());
            paths.sort();
        }
        Some(_) => {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Generated entry points need an unused name and generated content",
            ));
        }
        None if !paths.contains(&entry.to_string()) => {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Choose a Python entry file inside the project folder",
            ));
        }
        None => {}
    }
    let config = checked_path(&root, ".cadpad")?;
    if config.exists() {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "This folder already contains .cadpad configuration",
        ));
    }
    let staging = root.join(format!(".cadpad-{}.tmp", id()));
    let result = (|| -> Result<()> {
        fs::create_dir(&staging)?;
        if let Some(source) = generated {
            atomic_write(
                &staging,
                &format!("{ENTRIES_DIRECTORY}/{entry}"),
                source.as_bytes(),
            )?;
        }
        let defaults = Inputs::default();
        for (name, value) in [
            ("parameters.json", &defaults.parameters),
            ("annotations.json", &defaults.annotations),
            ("mechanism.json", &defaults.mechanism),
        ] {
            atomic_write(&staging, name, &serde_json::to_vec_pretty(value)?)?;
        }
        let manifest = Manifest {
            schema_version: 3,
            units: "mm".into(),
            entry_point: entry.into(),
            dependencies: BTreeMap::new(),
            source_files: paths,
            assets: vec![],
            mesh_edits: BTreeMap::new(),
            saved_revision: String::new(),
            retained_sources: BTreeMap::new(),
            retained_assets: BTreeMap::new(),
            recordings: None,
            requirements: None,
            legacy_motion_tests: None,
        };
        atomic_write(
            &staging,
            "project.json",
            &serde_json::to_vec_pretty(&manifest)?,
        )?;
        fs::rename(&staging, &config)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}
pub fn read_manifest(directory: &Path) -> Result<Manifest> {
    let root = directory.canonicalize()?;
    let metadata = metadata_directory(&root)?;
    let manifest: Manifest = json_file(&metadata, "project.json")?;
    if !matches!(manifest.schema_version, 1 | 2 | 3) || manifest.units != "mm" {
        return Err(Error::domain(
            "UNSUPPORTED_OPERATION",
            "Project requires schema 1, 2 or 3 and millimetre CAD units",
        ));
    }
    // The requirement catalog is not checked here: Save writes
    // requirements.json before project.json, so a build reading the folder
    // in between would see a stale digest. Opening a project checks it.
    Ok(manifest)
}
pub fn read_project(directory: &Path) -> Result<Loaded> {
    read_project_with_assets(directory, true)
}

/// Compare disk inputs without retaining all managed asset bodies at once.
pub(crate) fn read_project_metadata(directory: &Path) -> Result<Loaded> {
    read_project_with_assets(directory, false)
}

pub(super) fn read_project_with_assets(directory: &Path, retain_blobs: bool) -> Result<Loaded> {
    let root = directory.canonicalize()?;
    let metadata = metadata_directory(&root)?;
    let manifest: Manifest = json_file(&metadata, "project.json")?;
    if !matches!(manifest.schema_version, 1 | 2 | 3) || manifest.units != "mm" {
        return Err(Error::domain(
            "UNSUPPORTED_OPERATION",
            "Project requires schema 1, 2 or 3 and millimetre CAD units",
        ));
    }
    validate_path(&manifest.entry_point)?;
    if !manifest.saved_revision.is_empty()
        && uuid::Uuid::parse_str(&manifest.saved_revision).is_err()
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Invalid saved revision ID",
        ));
    }
    if manifest.source_files.len() > SOURCE_FILE_LIMIT || manifest.assets.len() > 256 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project manifest has too many files",
        ));
    }
    let mut paths = Vec::new();
    scan_files(&root, &root, &mut paths, true, None)?;
    for path in &manifest.source_files {
        // Native revisions carry their digest-addressed generator sidecars as
        // project sources; every other hidden path stays rejected.
        if !crate::cadpack::is_managed_generator_path(path) {
            validate_path(path)?;
        }
    }
    // Newly created Python modules are candidates too. Deleted files are reported
    // by fingerprint comparison rather than being silently restored from a cache.
    let mut inputs = Inputs {
        entry_point: manifest.entry_point.clone(),
        dependencies: manifest.dependencies.clone(),
        parameters: json_file(&metadata, "parameters.json")?,
        annotations: json_file(&metadata, "annotations.json")?,
        mechanism: json_file(&metadata, "mechanism.json")?,
        mesh_edits: migrate_mesh_edits(&manifest.mesh_edits),
        ..Inputs::default()
    };
    inputs.files.clear();
    let mut total = 0;
    for path in paths {
        let Some(bytes) = read_if_present(&checked_path(&root, &path)?, SOURCE_LIMIT)? else {
            continue;
        };
        if !manifest.source_files.contains(&path)
            && manifest.retained_sources.get(&path) == Some(&bytes_hash(&bytes))
        {
            continue;
        }
        total += bytes.len();
        let source = String::from_utf8(bytes)
            .map_err(|_| Error::domain("INVALID_REQUEST", "Python source must be UTF-8"))?;
        inputs.files.insert(path, source);
    }
    // Root copies of generated entries predate `.cadpad/entries/`; the
    // relocated copy wins and the next save removes the root one.
    if metadata != root {
        for (path, source) in read_generated_entries(&metadata)? {
            total += source.len();
            inputs.files.insert(path, source);
        }
    }
    // Managed generator sidecars live in the hidden digest-addressed store.
    // Revisions and folder projects both carry them as project sources so a
    // reopened revision can compile and archive its generators.
    for (path, source) in read_managed_generator_sources(&root)? {
        total += source.len();
        inputs.files.insert(path, source);
    }
    let mut blobs = BTreeMap::new();
    let mut asset_paths = Vec::new();
    let assets_root = checked_path(&root, "assets")?;
    if assets_root.exists() {
        scan_files(&assets_root, &assets_root, &mut asset_paths, false, None)?;
    }
    for asset in &manifest.assets {
        relative(asset)?;
    }
    for (path, hash) in manifest
        .retained_sources
        .iter()
        .chain(manifest.retained_assets.iter())
    {
        relative(path)?;
        if !valid_hash(hash) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Invalid retained file digest",
            ));
        }
    }
    let mut staged = Vec::new();
    for (asset, record) in &manifest.mesh_edits {
        if model_file_format(asset) != Some("stl")
            || !manifest.assets.contains(asset)
            || !valid_hash(&record.source_digest)
            || !valid_hash(&record.mesh_digest)
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Invalid edited STL record",
            ));
        }
        if metadata != root {
            staged.push((
                asset.clone(),
                checked_path(&root, &edited_mesh_path(&record.mesh_digest))?,
            ));
        }
    }
    // A leftover hash copy is read only when the project file it duplicates is
    // gone. While that file is present, its bytes are adopted below.
    if metadata != root {
        let imports = checked_path(&metadata, "imports")?;
        if imports.is_dir() {
            let mut nested = Vec::new();
            scan_files(&imports, &imports, &mut nested, false, None)?;
            for relative_path in nested {
                let asset = format!("imports/{relative_path}");
                if is_generated_project_import(&asset)
                    && manifest.assets.iter().any(|name| name == &asset)
                    && !manifest.mesh_edits.contains_key(&asset)
                    && !original_import_is_present(&root, &inputs, &asset)
                {
                    staged.push((
                        asset,
                        checked_path(&metadata, &format!("imports/{relative_path}"))?,
                    ));
                }
            }
        }
    }
    for asset in &asset_paths {
        if metadata != root && manifest.mesh_edits.contains_key(asset) {
            continue;
        }
        if metadata != root && is_generated_project_import(asset) {
            if original_import_is_present(&root, &inputs, asset)
                || !manifest.assets.iter().any(|name| name == asset)
            {
                continue;
            }
            if checked_path(&metadata, asset)?.is_file() {
                continue;
            }
        }
        staged.push((
            asset.clone(),
            checked_path(&root, &format!("assets/{asset}"))?,
        ));
    }
    for (asset, path) in staged {
        relative(&asset)?;
        if inputs.assets.contains_key(&asset) {
            return Err(Error::domain("INVALID_REQUEST", "Duplicate managed asset"));
        }
        let (hash, size, bytes) = if retain_blobs {
            let Some(bytes) = read_if_present(&path, ASSET_LIMIT)? else {
                continue;
            };
            (bytes_hash(&bytes), bytes.len(), Some(bytes))
        } else {
            let Some((hash, size)) = hash_if_present(&path, ASSET_LIMIT)? else {
                continue;
            };
            (hash, size, None)
        };
        if !manifest.assets.contains(&asset) && manifest.retained_assets.get(&asset) == Some(&hash)
        {
            continue;
        }
        total += size;
        if total > TOTAL_LIMIT {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project exceeds 1 GiB input limit",
            ));
        }
        if let Some(bytes) = bytes {
            blobs.insert(hash.clone(), bytes);
        }
        inputs.assets.insert(asset, hash);
    }
    if metadata != root {
        adopt_original_model_files(&root, &mut inputs, &mut blobs, &mut total, retain_blobs)?;
    }
    for (asset, record) in &inputs.mesh_edits {
        if inputs.assets.get(asset) != Some(&record.mesh_digest) {
            return Err(Error::domain(
                "INVALID_GEOMETRY",
                "Saved edited STL is missing or changed",
            ));
        }
    }
    // A file deleted in Finder is an external change. A symlink standing in for
    // the entry is still rejected so its target is never read.
    let require_entry = entry_must_be_present(&root, &inputs.entry_point)?;
    validate_project_inputs(&inputs, require_entry)?;
    Ok(Loaded {
        fingerprint: fingerprint(&inputs)?,
        inputs,
        blobs,
        manifest,
    })
}
pub(super) fn read_generated_entries(metadata: &Path) -> Result<BTreeMap<String, String>> {
    let directory = checked_path(metadata, ENTRIES_DIRECTORY)?;
    let mut entries = BTreeMap::new();
    if !directory.is_dir() {
        return Ok(entries);
    }
    let listed = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if file_gone(&error) => return Ok(entries),
        Err(error) => return Err(error.into()),
    };
    for entry in listed {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        if !kind.is_file() || !name.ends_with(".py") || name.starts_with('.') {
            continue;
        }
        validate_path(&name)?;
        let Some(bytes) = read_if_present(&checked_path(&directory, &name)?, SOURCE_LIMIT)? else {
            continue;
        };
        let source = String::from_utf8(bytes)
            .map_err(|_| Error::domain("INVALID_REQUEST", "Python source must be UTF-8"))?;
        // Anything else in this directory was not written by Cadpad.
        if is_generated_entry(&source) {
            entries.insert(name, source);
        }
    }
    Ok(entries)
}

/// Writes generated root-level entries under `.cadpad/entries/`, removes
/// relocated or stale ones, and deletes root copies only while they still hold
/// generated content.
pub(super) fn write_generated_entries(root: &Path, metadata: &Path, inputs: &Inputs) -> Result<()> {
    let generated = inputs
        .files
        .iter()
        .filter(|(path, source)| !path.contains('/') && is_generated_entry(source))
        .collect::<BTreeMap<_, _>>();
    for (path, source) in &generated {
        atomic_write(
            metadata,
            &format!("{ENTRIES_DIRECTORY}/{path}"),
            source.as_bytes(),
        )?;
        let legacy = checked_path(root, path)?;
        if legacy.is_file()
            && String::from_utf8(read_bounded(&legacy, SOURCE_LIMIT)?)
                .is_ok_and(|text| is_generated_entry(&text))
        {
            fs::remove_file(legacy)?;
        }
    }
    for (name, _) in read_generated_entries(metadata)? {
        if !generated.contains_key(&name) {
            fs::remove_file(checked_path(
                metadata,
                &format!("{ENTRIES_DIRECTORY}/{name}"),
            )?)?;
        }
    }
    Ok(())
}

pub fn validate_inputs(inputs: &Inputs) -> Result<()> {
    validate_project_inputs(inputs, true)
}

/// `require_entry` is false when the entry file was removed on disk. Builds
/// still require it; observing the folder reports the deletion instead.
pub(super) fn validate_project_inputs(inputs: &Inputs, require_entry: bool) -> Result<()> {
    crate::annotations::decode(&inputs.annotations)?;
    crate::kinematics::decode(&inputs.mechanism)?;
    validate_path(&inputs.entry_point)?;
    if inputs.files.len() > SOURCE_FILE_LIMIT
        || (require_entry && !inputs.files.contains_key(&inputs.entry_point))
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project needs a present entry point and at most 4096 source files",
        ));
    }
    let mut total = 0;
    for (path, source) in &inputs.files {
        if let Some(digest) = crate::cadpack::managed_generator_digest(path) {
            // The reserved managed store is the only hidden project source.
            // Its path is its content digest, so changed bytes never validate.
            if bytes_hash(source.as_bytes()) != digest {
                return Err(Error::domain(
                    "SOURCE_DIGEST_MISMATCH",
                    format!("Managed generator source `{path}` does not match its digest"),
                ));
            }
        } else {
            validate_path(path)?;
        }
        if source.len() > SOURCE_LIMIT {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Source file exceeds 1 MiB",
            ));
        }
        total += source.len();
    }
    if total > 8 * SOURCE_LIMIT {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Source files exceed 8 MiB",
        ));
    }
    if !inputs.parameters.is_object()
        || !inputs.annotations.is_array()
        || !inputs.mechanism.is_object()
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Parameters and mechanism must be objects; annotations must be an array",
        ));
    }
    for data in [&inputs.parameters, &inputs.annotations, &inputs.mechanism] {
        if serde_json::to_vec(data)?.len() > SOURCE_LIMIT {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project metadata exceeds 1 MiB",
            ));
        }
    }
    if inputs.assets.len() > 256 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Project exceeds 256 managed assets",
        ));
    }
    for paths in [
        inputs.files.keys().collect::<Vec<_>>(),
        inputs.assets.keys().collect::<Vec<_>>(),
    ] {
        let mut normalized = std::collections::HashSet::new();
        for path in paths {
            if !normalized.insert(path.to_lowercase()) {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Project paths collide on a case-insensitive filesystem",
                ));
            }
        }
    }
    for (asset, hash) in &inputs.assets {
        relative(asset)?;
        if !valid_hash(hash) {
            return Err(Error::domain("INVALID_REQUEST", "Invalid asset digest"));
        }
    }
    if serde_json::to_vec(&inputs.mesh_edits)?.len() > SOURCE_LIMIT {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Mesh edit metadata exceeds 1 MiB",
        ));
    }
    for (asset, record) in &inputs.mesh_edits {
        if model_file_format(asset) != Some("stl")
            || inputs.assets.get(asset) != Some(&record.mesh_digest)
            || !valid_hash(&record.source_digest)
            || !record.operations.is_array()
            || record
                .builder_base
                .as_deref()
                .is_some_and(|digest| !valid_hash(digest))
            || record
                .builder_sources
                .iter()
                .any(|(path, hash)| relative(path).is_err() || !valid_hash(hash))
            || record
                .pending_builder_change
                .as_ref()
                .is_some_and(|pending| {
                    !pending.is_object()
                        || record
                            .pending_theirs_digest()
                            .is_some_and(|digest| !valid_hash(digest))
                })
            || record.steps.len() > MESH_STEP_LIMIT
            || !record.steps_chain()
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Invalid edited STL record",
            ));
        }
    }
    Ok(())
}

/// True when the entry file is a regular file that a load must include.
/// Absence is a deletion. A symlink is rejected so its target is never read.
pub(super) fn entry_must_be_present(root: &Path, entry: &str) -> Result<bool> {
    let path = checked_path(root, entry)?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Error::domain(
            "INVALID_REQUEST",
            "Project symlinks are not followed",
        )),
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(Error::domain(
            "INVALID_REQUEST",
            "Expected a regular project file",
        )),
        Err(error) if file_gone(&error) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
pub(crate) fn atomic_write(root: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    atomic_write_inner(root, path, bytes, true)
}

/// Regenerable display data only. Readers validate checksums and can repair
/// lost buffers after a crash, so these writes need no forced disk flush.
pub(crate) fn atomic_write_display_buffer(root: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    atomic_write_inner(root, path, bytes, false)
}

pub(super) fn atomic_write_inner(root: &Path, path: &str, bytes: &[u8], durable: bool) -> Result<()> {
    let target = checked_path(root, path)?;
    fs::create_dir_all(target.parent().unwrap())?;
    let temporary = target
        .parent()
        .unwrap()
        .join(format!(".cadpad-{}.tmp", id()));
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        if durable {
            file.sync_all()?;
        }
        drop(file);
        // Validate again before replacing a user-editable path.
        checked_path(root, path)?;
        fs::rename(&temporary, &target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
/// Publish the revision's managed generator sidecars and any generator-bearing
/// native document before the model JSON and `.cadpad` manifest are written.
/// Returns the model paths already written through `save_with_generators`.
fn publish_generator_sidecars(root: &Path, inputs: &Inputs) -> Result<BTreeSet<String>> {
    let mut documents = Vec::new();
    let mut has_managed = false;
    for (path, source) in &inputs.files {
        if crate::cadpack::is_managed_generator_path(path) {
            has_managed = true;
            continue;
        }
        if !crate::native::project::is_native_path(path) {
            continue;
        }
        if let Ok(document) = crate::native::Document::parse(source.as_bytes())
            && !document.generators.is_empty()
        {
            documents.push((path.clone(), document));
        }
    }
    if !has_managed && documents.is_empty() {
        return Ok(BTreeSet::new());
    }
    // Open only once the revision actually carries managed sources, so saves
    // without generators do not touch the hidden store.
    let store = crate::native::store::ManagedStore::open(root)?;
    crate::native::store::publish_managed_sources(&store, &inputs.files)?;
    let mut saved = BTreeSet::new();
    for (path, document) in documents {
        let source = &inputs.files[&path];
        let canonical = document.to_bytes()?;
        if path == inputs.entry_point && canonical.as_slice() == source.as_bytes() {
            crate::native::store::save_with_generators(
                &root.join(&path),
                &document,
                &inputs.files,
            )?;
            saved.insert(path);
        } else {
            crate::native::store::publish(&store, &document, &inputs.files)?;
        }
    }
    Ok(saved)
}

pub(super) fn write_inputs(
    root: &Path,
    inputs: &Inputs,
    revision: &str,
    blobs: &Path,
    recordings: Option<String>,
    requirements: Option<String>,
    folder: bool,
) -> Result<()> {
    validate_inputs(inputs)?;
    fs::create_dir_all(root)?;
    let mut retained_sources = BTreeMap::new();
    let mut existing = Vec::new();
    scan_files(root, root, &mut existing, true, None)?;
    for path in existing {
        // Managed sidecars are verified project sources, never retained
        // external orphans.
        if crate::cadpack::is_managed_generator_path(&path)
            || inputs.files.contains_key(&path)
        {
            continue;
        }
        retained_sources.insert(
            path.clone(),
            bytes_hash(&read_bounded(&checked_path(root, &path)?, SOURCE_LIMIT)?),
        );
    }
    let mut retained_assets = BTreeMap::new();
    let assets_root = checked_path(root, "assets")?;
    if assets_root.exists() {
        let mut existing = Vec::new();
        scan_files(&assets_root, &assets_root, &mut existing, false, None)?;
        for path in existing {
            if is_generated_project_import(&path) || inputs.assets.contains_key(&path) {
                continue;
            }
            retained_assets.insert(
                path.clone(),
                bytes_hash(&read_bounded(
                    &checked_path(&assets_root, &path)?,
                    ASSET_LIMIT,
                )?),
            );
        }
    }
    let metadata = if folder {
        checked_path(root, ".cadpad")?
    } else {
        root.to_path_buf()
    };
    fs::create_dir_all(&metadata)?;
    let published_documents = publish_generator_sidecars(root, inputs)?;
    for (path, source) in &inputs.files {
        if crate::cadpack::is_managed_generator_path(path) {
            continue;
        }
        if folder && !path.contains('/') && is_generated_entry(source) {
            continue;
        }
        if published_documents.contains(path) {
            continue;
        }
        atomic_write(root, path, source.as_bytes())?;
    }
    if folder {
        write_generated_entries(root, &metadata, inputs)?;
    }
    for (name, hash) in &inputs.assets {
        let bytes = read_bounded(&blobs.join(hash), ASSET_LIMIT)?;
        if bytes_hash(&bytes) != *hash {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Managed asset digest mismatch",
            ));
        }
        if folder && inputs.mesh_edits.contains_key(name) {
            atomic_write(root, &edited_mesh_path(hash), &bytes)?;
            continue;
        }
        // The project file is the source. Writing the hash copy would put a
        // second STL next to it. An orphan copy, whose original is gone, is
        // still stored so the mesh can be reopened.
        if folder
            && is_generated_project_import(name)
            && original_import_is_present(root, inputs, name)
        {
            continue;
        }
        let disk = if folder && is_generated_project_import(name) {
            format!(".cadpad/{name}")
        } else {
            format!("assets/{name}")
        };
        atomic_write(root, &disk, &bytes)?;
    }
    if folder {
        remove_replaced_import_copies(root, inputs)?;
    }
    // Deltas are best effort: a failure to write one never blocks a save.
    let mut mesh_edits = inputs.mesh_edits.clone();
    if folder {
        crate::mesh_edit_store::write_deltas(root, blobs, &mut mesh_edits);
        crate::mesh_edit_store::retain_python_scripts(root, &mesh_edits);
    }
    for (name, value) in [
        ("parameters.json", &inputs.parameters),
        ("annotations.json", &inputs.annotations),
        ("mechanism.json", &inputs.mechanism),
    ] {
        atomic_write(&metadata, name, &serde_json::to_vec_pretty(value)?)?;
    }
    let manifest = Manifest {
        schema_version: if folder {
            3
        } else if recordings.is_some() || requirements.is_some() {
            2
        } else {
            1
        },
        units: "mm".into(),
        entry_point: inputs.entry_point.clone(),
        dependencies: inputs.dependencies.clone(),
        source_files: inputs.files.keys().cloned().collect(),
        assets: inputs.assets.keys().cloned().collect(),
        mesh_edits,
        saved_revision: if folder {
            String::new()
        } else {
            revision.into()
        },
        retained_sources,
        retained_assets,
        recordings,
        requirements,
        legacy_motion_tests: None,
    };
    atomic_write(
        &metadata,
        "project.json",
        &serde_json::to_vec_pretty(&manifest)?,
    )?;
    if folder {
        // After the manifest, so a crash never leaves it naming a pruned file.
        crate::mesh_edit_store::prune(root, blobs, &manifest.mesh_edits);
    }
    Ok(())
}

/// Project-relative path of a managed asset file that is actually stored.
/// Generated import copies are not written while the original model exists;
/// callers should read that model via `original_model_for_import` first.
pub(crate) fn stored_asset_relative(directory: &Path, name: &str) -> Result<String> {
    let root = directory.canonicalize()?;
    if metadata_directory(&root)? != root && is_generated_project_import(name) {
        let relocated = format!(".cadpad/{name}");
        if checked_path(&root, &relocated)?.is_file() {
            return Ok(relocated);
        }
    }
    Ok(format!("assets/{name}"))
}

pub(super) fn adopt_original_model_files(
    root: &Path,
    inputs: &mut Inputs,
    blobs: &mut BTreeMap<String, Vec<u8>>,
    total: &mut usize,
    retain_blobs: bool,
) -> Result<()> {
    let entries: Vec<String> = inputs
        .files
        .values()
        .filter_map(|source| imported_project_model(source))
        .collect();
    for entry in entries {
        let Some(asset) = project_import_key(&entry) else {
            continue;
        };
        if inputs.assets.contains_key(&asset) {
            continue;
        }
        let path = checked_path(root, &entry)?;
        if !path.is_file() {
            continue;
        }
        let (hash, size, bytes) = if retain_blobs {
            let Some(bytes) = read_if_present(&path, ASSET_LIMIT)? else {
                continue;
            };
            (bytes_hash(&bytes), bytes.len(), Some(bytes))
        } else {
            let Some((hash, size)) = hash_if_present(&path, ASSET_LIMIT)? else {
                continue;
            };
            (hash, size, None)
        };
        *total += size;
        if *total > TOTAL_LIMIT {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project exceeds 1 GiB input limit",
            ));
        }
        if let Some(bytes) = bytes {
            blobs.insert(hash.clone(), bytes);
        }
        inputs.assets.insert(asset, hash);
    }
    Ok(())
}

/// Deletes hash copies whose original project file is still present.
pub(super) fn remove_replaced_import_copies(root: &Path, inputs: &Inputs) -> Result<()> {
    for relative_dir in ["assets/imports/project", ".cadpad/imports/project"] {
        let directory = checked_path(root, relative_dir)?;
        if !directory.is_dir() {
            continue;
        }
        let listed = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if file_gone(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in listed {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if file_gone(&error) => continue,
                Err(error) => return Err(error.into()),
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) if file_gone(&error) => continue,
                Err(error) => return Err(error.into()),
            };
            if !kind.is_file() {
                continue;
            }
            let name = entry.file_name();
            let key = format!("imports/project/{}", name.to_string_lossy());
            if original_import_is_present(root, inputs, &key) {
                fs::remove_file(entry.path())?;
            }
        }
        let _ = fs::remove_dir(&directory);
        if let Some(imports) = directory.parent() {
            let _ = fs::remove_dir(imports);
        }
    }
    Ok(())
}
/// Saves only into a new directory or a previously bound directory whose inputs
/// still match the last observation. External edits must be reloaded first.
pub(crate) fn save_project(
    directory: &Path,
    expected_disk: Option<&str>,
    revisions: &crate::Snapshots<Revision>,
    current: &str,
    blobs: &Path,
    stored: &crate::StoredWorkspace,
    prefer_folder: bool,
) -> Result<Binding> {
    let exists = directory.exists();
    let folder = if exists {
        metadata_directory(directory)? != directory
    } else {
        prefer_folder
    };
    if exists {
        if fs::symlink_metadata(directory)?.file_type().is_symlink() {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project destination cannot be a symlink",
            ));
        }
        match expected_disk {
            Some(expected)
                if {
                    let loaded = read_project(directory)?;
                    // Requirements are not compared: the app's catalog is the
                    // only copy it can edit (reloading never reads them back),
                    // so a different file on disk could never be resolved and
                    // would block every save. Saves overwrite it.
                    loaded.fingerprint == expected
                        && loaded.manifest.recordings
                            == stored.project.as_ref().and_then(|b| b.recordings.clone())
                } => {}
            _ => {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Destination exists or contains external edits; open/reload it or choose a new project folder",
                ));
            }
        }
    } else if expected_disk.is_some() {
        return Err(Error::domain(
            "REVISION_CONFLICT",
            "Saved project folder disappeared",
        ));
    }
    let current_revision = revisions.read(current)?;
    // Every snapshot is assembled in a sibling staging directory then published
    // with one rename. Existing revision directories are never modified.
    fs::create_dir_all(directory)?;
    let root = directory.canonicalize()?;
    if !folder {
        let history = checked_path(&root, "revisions")?;
        fs::create_dir_all(&history)?;
        for id in revisions.keys() {
            let revision = revisions.read(id)?;
            if uuid::Uuid::parse_str(&revision.id).is_err() {
                return Err(Error::domain("INVALID_REQUEST", "Invalid revision ID"));
            }
            let final_path = checked_path(&root, &format!("revisions/{}", revision.id))?;
            let fingerprint = fingerprint(&revision.inputs)?;
            if final_path.exists() {
                let snapshot: Snapshot = json_file(&final_path, "transaction.json")?;
                if snapshot.schema_version != 1
                    || snapshot.parent != revision.parent
                    || snapshot.restored_from != revision.restored_from
                    || snapshot.actor != revision.actor
                    || snapshot.id != revision.id
                    || snapshot.input_fingerprint != fingerprint
                    || read_project(&final_path)?.fingerprint != fingerprint
                {
                    return Err(Error::domain(
                        "REVISION_CONFLICT",
                        "Immutable revision snapshot was modified",
                    ));
                }
                continue;
            }
            let staging = history.join(format!(".{}.tmp", crate::id()));
            let result = (|| -> Result<()> {
                write_inputs(
                    &staging,
                    &revision.inputs,
                    &revision.id,
                    blobs,
                    None,
                    None,
                    false,
                )?;
                atomic_write(
                    &staging,
                    "transaction.json",
                    &serde_json::to_vec_pretty(&Snapshot {
                        schema_version: 1,
                        id: revision.id.clone(),
                        parent: revision.parent.clone(),
                        actor: revision.actor.clone(),
                        input_fingerprint: fingerprint,
                        restored_from: revision.restored_from.clone(),
                    })?,
                )?;
                fs::rename(&staging, &final_path)?;
                Ok(())
            })();
            if result.is_err() {
                let _ = fs::remove_dir_all(&staging);
            }
            result?;
        }
    }
    // Root files are convenience source files. The manifest is written last;
    // immutable revisions above retain a recoverable successful source snapshot.
    if let Some(expected) = expected_disk
        && {
            let loaded = read_project(&root)?;
            loaded.fingerprint != expected
                || loaded.manifest.recordings
                    != stored.project.as_ref().and_then(|b| b.recordings.clone())
        }
    {
        return Err(Error::domain(
            "REVISION_CONFLICT",
            "Project files changed while saving snapshots; root files were preserved",
        ));
    }
    let metadata = if folder {
        checked_path(&root, ".cadpad")?
    } else {
        root.clone()
    };
    fs::create_dir_all(&metadata)?;
    let recordings = crate::portable_recordings::save(
        &metadata,
        blobs,
        &stored.recordings,
        &stored.recording_imports,
        &stored.revisions,
    )?;
    let requirements = crate::requirements::catalog::catalog_fingerprint(&stored.requirements)?;
    // The catalog is Cadpad state. Keep it in `.cadpad` even for projects whose
    // manifest still sits beside the source, so it does not show up as a user file.
    let requirements_home = checked_path(&root, ".cadpad")?;
    let requirements_file = checked_path(&requirements_home, crate::requirements::catalog::FILE)?;
    if requirements.is_some() {
        fs::create_dir_all(&requirements_home)?;
        atomic_write(
            &requirements_home,
            crate::requirements::catalog::FILE,
            &crate::requirements::catalog::encode(&stored.requirements)?,
        )?;
    }
    write_inputs(
        &root,
        &current_revision.inputs,
        current,
        blobs,
        recordings.clone(),
        requirements.clone(),
        folder,
    )?;
    // The manifest above no longer points at these: an emptied catalog, and
    // the one-snapshot-per-change folder older versions kept the catalog in.
    if requirements.is_none() && requirements_file.exists() {
        fs::remove_file(&requirements_file)?;
    }
    let stranded = checked_path(&root, crate::requirements::catalog::FILE)?;
    if stranded != requirements_file && stranded.is_file() {
        fs::remove_file(&stranded)?;
    }
    let legacy = checked_path(&metadata, "motion-tests")?;
    if legacy.is_dir() {
        fs::remove_dir_all(&legacy)?;
    }
    Ok(Binding {
        directory: root,
        fingerprint: fingerprint(&current_revision.inputs)?,
        saved_revision: current.into(),
        recordings,
        recording_fingerprint: crate::playback::metadata_fingerprint(&stored.recordings)?,
        requirements_fingerprint: requirements.clone(),
        requirements,
    })
}

pub fn store_blobs(directory: &Path, blobs: &BTreeMap<String, Vec<u8>>) -> Result<()> {
    fs::create_dir_all(directory)?;
    for (hash, bytes) in blobs {
        if !valid_hash(hash) || bytes_hash(bytes) != *hash {
            return Err(Error::domain("INVALID_REQUEST", "Asset digest mismatch"));
        }
        store_verified_blob(directory, hash, bytes)?;
    }
    Ok(())
}

pub(crate) fn store_verified_blob(directory: &Path, hash: &str, bytes: &[u8]) -> Result<()> {
    let path = directory.join(hash);
    if path.exists() {
        if read_bounded(&path, ASSET_LIMIT)? != bytes {
            return Err(Error::domain("INVALID_REQUEST", "Corrupt managed asset"));
        }
    } else {
        atomic_write(directory, hash, bytes)?;
    }
    Ok(())
}

/// Portable history contains source only. Display data is reconstructed after
/// opening, never mistaken for geometry belonging to another running workspace.
pub(crate) fn read_history(
    directory: &Path,
    blob_directory: &Path,
) -> Result<crate::Snapshots<Revision>> {
    if metadata_directory(directory)? != directory {
        return Ok(crate::Snapshots::default());
    }
    let root = directory.canonicalize()?;
    let history = checked_path(&root, "revisions")?;
    if !history.exists() {
        return Ok(crate::Snapshots::default());
    }
    let mut revisions = crate::Snapshots::default();
    for entry in fs::read_dir(history)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if uuid::Uuid::parse_str(&name).is_err() || !entry.file_type()?.is_dir() {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Unexpected immutable revision entry",
            ));
        }
        let path = checked_path(&root, &format!("revisions/{name}"))?;
        let snapshot: Snapshot = json_file(&path, "transaction.json")?;
        let loaded = read_project(&path)?;
        if snapshot.schema_version != 1
            || snapshot.id != name
            || snapshot.input_fingerprint != loaded.fingerprint
            || loaded.manifest.saved_revision != name
        {
            return Err(Error::domain(
                "REVISION_CONFLICT",
                "Immutable revision snapshot was modified",
            ));
        }
        store_blobs(blob_directory, &loaded.blobs)?;
        revisions.park(
            snapshot.id.clone(),
            Revision {
                id: snapshot.id,
                parent: snapshot.parent,
                inputs: loaded.inputs,
                model: serde_json::json!({"parts":[],"rebuild_required":true}),
                actor: snapshot.actor,
                restored_from: snapshot.restored_from,
            },
        )?;
        if revisions.len() > 10000 {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Project history exceeds 10,000 revisions",
            ));
        }
    }
    for (id, summary) in revisions.headers() {
        if let Some(target) = &summary.restored_from {
            let restored = revisions.read(target)?;
            let revision = revisions.read(id)?;
            let mut expected = restored.inputs.clone();
            if expected.dependencies.is_empty() {
                expected.dependencies = revision.inputs.dependencies.clone();
            }
            if target == id || fingerprint(&expected)? != summary.input_fingerprint {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Undo restoration does not match its source snapshot",
                ));
            }
        }
    }
    let parents: std::collections::HashMap<_, _> = revisions
        .headers()
        .map(|(id, h)| (id.as_str(), h.parent.as_deref()))
        .collect();
    let mut complete = std::collections::HashSet::new();
    for (id, _) in revisions.headers() {
        let mut seen = std::collections::HashSet::new();
        let mut next = Some(id.as_str());
        while let Some(id) = next {
            if complete.contains(id) {
                break;
            }
            if !seen.insert(id) {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Project history contains a cycle",
                ));
            }
            next = *parents.get(id).ok_or_else(|| {
                Error::domain("INVALID_REQUEST", "Project history has a missing parent")
            })?;
        }
        complete.extend(seen);
    }
    Ok(revisions)
}

pub fn read_python_project(entry: &Path) -> Result<(Inputs, BTreeMap<String, Vec<u8>>)> {
    read_python_project_excluding(entry, None)
}
pub(crate) fn read_python_project_excluding(
    entry: &Path,
    excluded: Option<&Path>,
) -> Result<(Inputs, BTreeMap<String, Vec<u8>>)> {
    let (root, name) = match entry.canonicalize() {
        Ok(path) => {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Entry name must be UTF-8"))?
                .to_string();
            (path.parent().unwrap().to_path_buf(), name)
        }
        // Deleted in Finder: keep reading the folder so the missing file is a change.
        Err(error) if file_gone(&error) => {
            let root = entry
                .parent()
                .ok_or_else(|| {
                    Error::domain("INVALID_REQUEST", "Python origin has no parent directory")
                })?
                .canonicalize()?;
            let name = entry
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Entry name must be UTF-8"))?
                .to_string();
            (root, name)
        }
        Err(error) => return Err(error.into()),
    };
    validate_path(&name)?;
    let mut inputs = Inputs {
        entry_point: name,
        ..Inputs::default()
    };
    inputs.files.clear();
    let mut paths = Vec::new();
    scan_files(&root, &root, &mut paths, true, excluded)?;
    for path in paths {
        let Some(bytes) = read_if_present(&checked_path(&root, &path)?, SOURCE_LIMIT)? else {
            continue;
        };
        inputs.files.insert(
            path,
            String::from_utf8(bytes)
                .map_err(|_| Error::domain("INVALID_REQUEST", "Python source must be UTF-8"))?,
        );
    }
    for (name, target) in [
        ("parameters.json", &mut inputs.parameters),
        ("annotations.json", &mut inputs.annotations),
        ("mechanism.json", &mut inputs.mechanism),
    ] {
        let path = checked_path(&root, name)?;
        if !path.exists() {
            continue;
        }
        let Some(bytes) = read_if_present(&path, SOURCE_LIMIT)? else {
            continue;
        };
        *target = serde_json::from_slice(&bytes)?;
    }
    let mut blobs = BTreeMap::new();
    let assets = checked_path(&root, "assets")?;
    if assets.exists() {
        let mut paths = Vec::new();
        scan_files(&assets, &assets, &mut paths, false, excluded)?;
        let mut total = 0;
        for path in paths {
            let Some(bytes) = read_if_present(&checked_path(&assets, &path)?, ASSET_LIMIT)? else {
                continue;
            };
            total += bytes.len();
            if total > TOTAL_LIMIT {
                return Err(Error::domain("INVALID_REQUEST", "Assets exceed 1 GiB"));
            }
            let digest = bytes_hash(&bytes);
            inputs.assets.insert(path, digest.clone());
            blobs.insert(digest, bytes);
        }
    }
    let require_entry = entry_must_be_present(&root, &inputs.entry_point)?;
    validate_project_inputs(&inputs, require_entry)?;
    Ok((inputs, blobs))
}


#[cfg(test)]
mod managed_generator_tests {
    use super::*;
    use crate::native::doc::{Document, SCHEMA};
    use crate::native::generator::{GENERATOR_API_VERSION, managed_path};
    use crate::native::store::{ManagedStore, verify_managed_directory};
    use serde_json::json;

    const GENERATOR_SOURCE: &str =
        "function generate(inputs) { const b = cad.box(\"base\", { size: [inputs.w, 4, 2] }); return { outputs: { base: b } }; }";

    fn generator_document(digest: &str) -> Document {
        Document::from_value(json!({
            "schema": SCHEMA, "version": 1, "name": "Model", "units": "mm",
            "parameters": {"w": {"value": 12.0, "unit": "mm"}},
            "generators": {"gen:blade": {
                "api": GENERATOR_API_VERSION,
                "source": {
                    "kind": "project",
                    "path": managed_path(digest),
                    "digest": digest
                },
                "inputs": {"w": {"kind": "parameter", "parameter": "w"}},
                "outputs": ["base"]
            }},
            "parts": [{
                "id": "part:body", "name": "body",
                "features": [{"id": "feat:blade", "kind": "generator", "params": {"generator": "gen:blade"}}],
                "references": [{"id": "ref:base", "feature": "feat:blade", "role": "base", "expected": "one"}]
            }],
            "occurrences": [{"id": "occ:body", "name": "body", "part": "part:body"}],
            "outputs": [{"id": "out:main", "occurrences": ["occ:body"], "formats": ["step"]}]
        }))
        .unwrap()
    }

    fn generator_inputs() -> (Inputs, String) {
        let digest = bytes_hash(GENERATOR_SOURCE.as_bytes());
        let managed = managed_path(&digest);
        let document = generator_document(&digest);
        let source = String::from_utf8(document.to_bytes().unwrap()).unwrap();
        let mut inputs = Inputs {
            entry_point: "model.cadpad".into(),
            ..Inputs::default()
        };
        inputs.files.clear();
        inputs.files.insert("model.cadpad".into(), source);
        inputs.files.insert(managed, GENERATOR_SOURCE.into());
        (inputs, digest)
    }

    #[test]
    fn folder_save_publishes_sidecars_and_reopen_loads_them() {
        let temp = tempfile::tempdir().unwrap();
        let blobs = tempfile::tempdir().unwrap();
        let root = temp.path().join("design");
        let (inputs, digest) = generator_inputs();
        let managed = managed_path(&digest);
        // Pre-existing hidden store entries are ignored by the save and never
        // recorded as retained external orphans.
        let orphan_source = "function generate(inputs) { return { outputs: {} }; }";
        let orphan_digest = bytes_hash(orphan_source.as_bytes());
        let orphan = managed_path(&orphan_digest);
        let orphan_path = root.join(&orphan);
        fs::create_dir_all(orphan_path.parent().unwrap()).unwrap();
        fs::write(&orphan_path, orphan_source).unwrap();
        let staging = root.join(".cadpad/generators/.tmp-interrupted");
        fs::write(&staging, b"half written").unwrap();

        write_inputs(&root, &inputs, "rev", blobs.path(), None, None, true).unwrap();

        let store = ManagedStore::open(&root).unwrap();
        assert_eq!(store.read(&digest).unwrap(), GENERATOR_SOURCE);
        let verified = verify_managed_directory(&root).unwrap();
        assert!(verified.contains(&digest));
        assert!(verified.contains(&orphan_digest));
        assert_eq!(fs::read_to_string(&orphan_path).unwrap(), orphan_source);
        assert!(staging.exists(), "staging files are ignored, not deleted");
        let manifest = read_manifest(&root).unwrap();
        assert!(manifest.source_files.contains(&managed));
        assert!(!manifest.retained_sources.contains_key(&managed));
        assert!(!manifest.retained_sources.contains_key(&orphan));

        let loaded = read_project(&root).unwrap();
        assert_eq!(
            loaded.inputs.files.get(&managed).map(String::as_str),
            Some(GENERATOR_SOURCE)
        );
        let document = Document::parse(loaded.inputs.files["model.cadpad"].as_bytes()).unwrap();
        assert!(document.compile_with_sources(&loaded.inputs.files).is_ok());
        assert!(loaded.inputs.files.contains_key(&orphan));
        validate_inputs(&loaded.inputs).unwrap();
    }

    #[test]
    fn revision_inputs_retain_managed_generator_sources() {
        let temp = tempfile::tempdir().unwrap();
        let blobs = tempfile::tempdir().unwrap();
        let root = temp.path().join("revision");
        let (inputs, digest) = generator_inputs();
        let managed = managed_path(&digest);
        let revision = uuid::Uuid::new_v4().to_string();
        write_inputs(&root, &inputs, &revision, blobs.path(), None, None, false).unwrap();
        let loaded = read_project(&root).unwrap();
        assert_eq!(
            loaded.inputs.files.get(&managed).map(String::as_str),
            Some(GENERATOR_SOURCE)
        );
        assert!(loaded.manifest.source_files.contains(&managed));
        assert_eq!(loaded.fingerprint, fingerprint(&inputs).unwrap());
    }

    #[test]
    fn validate_inputs_accepts_only_reserved_managed_generator_paths() {
        let (inputs, _) = generator_inputs();
        validate_inputs(&inputs).unwrap();

        let (mut bad_hidden, _) = generator_inputs();
        bad_hidden
            .files
            .insert(".cadpad/generators/not-a-digest.js".into(), "x".into());
        assert_eq!(
            validate_inputs(&bad_hidden).unwrap_err().code(),
            "INVALID_REQUEST"
        );

        let (mut hidden, _) = generator_inputs();
        hidden
            .files
            .insert(".secret.py".into(), "# hidden\n".into());
        assert_eq!(
            validate_inputs(&hidden).unwrap_err().code(),
            "INVALID_REQUEST"
        );

        let (mut changed, _) = generator_inputs();
        let managed = changed
            .files
            .keys()
            .find(|path| crate::cadpack::is_managed_generator_path(path))
            .unwrap()
            .clone();
        changed.files.insert(
            managed,
            "function generate(inputs) { return { outputs: {} }; }".into(),
        );
        assert_eq!(
            validate_inputs(&changed).unwrap_err().code(),
            "SOURCE_DIGEST_MISMATCH"
        );
    }
}
