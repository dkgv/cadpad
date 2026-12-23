//! Reading and writing placement files: `.cadpad/placements/<id>.json`, one
//! per placement. The file name is the placement id and never changes.
use super::geometry::FeatureSource;
use super::reconcile::{CurrentFiles, Reconciled, reconcile};
use super::types::{Placement, valid_instance_id, valid_placement_id, validate};
use crate::{Error, Result, portable};
use std::fs;
use std::path::{Path, PathBuf};

const DIRECTORY: &str = "placements";
/// A placement record is small; anything larger is not one.
const MAX_RECORD_BYTES: usize = 1024 * 1024;
pub const MAX_PLACEMENTS: usize = 4096;

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_REQUEST", message)
}

fn file_of(id: &str) -> String {
    format!("{DIRECTORY}/{id}.json")
}

fn encode(placement: &Placement) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(placement)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// `.cadpad`, creating nothing. Placement records live here even when the
/// manifest is still beside the source. A `placements/` folder left in the
/// project itself is moved in so it drops out of the file tree.
fn config_directory(directory: &Path) -> Result<PathBuf> {
    let root = directory.canonicalize()?;
    let config = portable::checked_path(&root, ".cadpad")?;
    let legacy = root.join(DIRECTORY);
    let hidden = config.join(DIRECTORY);
    let legacy_meta = fs::symlink_metadata(&legacy);
    if let Ok(meta) = legacy_meta
        && meta.is_dir()
        && !meta.file_type().is_symlink()
        && legacy != hidden
    {
        fs::create_dir_all(&config)?;
        if !hidden.exists() {
            crate::platform::rename(&legacy, &hidden)?;
        } else {
            for entry in fs::read_dir(&legacy)? {
                let entry = entry?;
                let dest = hidden.join(entry.file_name());
                if !dest.exists() {
                    crate::platform::rename(entry.path(), dest)?;
                }
            }
            let _ = fs::remove_dir(&legacy);
        }
    }
    Ok(config)
}

/// Every placement of the project in `directory`, sorted by id. Files that
/// are not `pl_<12 hex>.json` are ignored; a record whose id differs from
/// its file name is an error.
pub fn load_all(directory: &Path) -> Result<Vec<Placement>> {
    let root = config_directory(directory)?;
    let folder = portable::checked_path(&root, DIRECTORY)?;
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if let Some(id) = name.strip_suffix(".json")
            && valid_placement_id(id)
        {
            ids.push(id.to_string());
        }
    }
    ids.sort();
    if ids.len() > MAX_PLACEMENTS {
        return Err(invalid("Too many placements"));
    }
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let path = portable::checked_path(&root, &file_of(&id))?;
        let record: Placement =
            serde_json::from_slice(&portable::read_bounded(&path, MAX_RECORD_BYTES)?)?;
        if record.id != id {
            return Err(invalid(format!(
                "Placement file {id}.json holds the record of {}",
                record.id
            )));
        }
        record.validate()?;
        out.push(record);
    }
    Ok(out)
}

fn write_record(root: &Path, placement: &Placement) -> Result<bool> {
    let bytes = encode(placement)?;
    let path = portable::checked_path(root, &file_of(&placement.id))?;
    if let Ok(existing) = portable::read_bounded(&path, MAX_RECORD_BYTES)
        && existing == bytes
    {
        return Ok(false);
    }
    portable::atomic_write(root, &file_of(&placement.id), &bytes)?;
    Ok(true)
}

/// Create or replace one placement, keeping the set valid: every partner
/// exists and the partner references form a forest (no cycles), else an
/// error and nothing is written. Returns whether the file changed.
pub fn save(directory: &Path, placement: &Placement) -> Result<bool> {
    let root = config_directory(directory)?;
    fs::create_dir_all(&root)?;
    let mut all = load_all(directory)?;
    match all.iter_mut().find(|p| p.id == placement.id) {
        Some(slot) => *slot = placement.clone(),
        None => all.push(placement.clone()),
    }
    validate(&all)?;
    write_record(&root, placement)
}

/// Delete one placement, only when no other placement is mated to its
/// instance (removing it would leave them dangling).
pub fn remove(directory: &Path, id: &str) -> Result<()> {
    if !valid_placement_id(id) {
        return Err(invalid("Invalid placement id"));
    }
    let root = config_directory(directory)?;
    let all = load_all(directory)?;
    let Some(target) = all.iter().find(|p| p.id == id) else {
        return Err(invalid(format!("Unknown placement {id}")));
    };
    debug_assert!(valid_instance_id(&target.instance));
    if let Some(dependent) = all
        .iter()
        .find(|p| p.partners().iter().any(|q| q.instance == target.instance))
    {
        return Err(invalid(format!(
            "Instance {} is still a partner of {}",
            target.instance, dependent.instance
        )));
    }
    let path = portable::checked_path(&root, &file_of(id))?;
    fs::remove_file(path)?;
    Ok(())
}

/// The project's model files with their fingerprints (hash of the bytes).
pub fn current_files(directory: &Path) -> Result<CurrentFiles> {
    let mut files = CurrentFiles::new();
    for path in portable::list_model_files(directory)? {
        let file = portable::checked_path(directory, &path)?;
        // Streamed: one oversized model (a full-machine STEP) must not
        // fail every placement and face lookup in the project. A file removed
        // in Finder between the listing and the hash is simply gone.
        match portable::file_hash_cached(&file) {
            Ok(hash) => {
                files.insert(path, hash);
            }
            Err(error) if portable::is_missing(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(files)
}

/// Read the project's model files, reconcile every placement and write the
/// records whose content changed (and only those). Returns the result,
/// including the changes for the UI and logs.
pub fn reconcile_project(directory: &Path, source: &dyn FeatureSource) -> Result<Reconciled> {
    let root = config_directory(directory)?;
    let before = load_all(directory)?;
    if before.is_empty() {
        return Ok(Reconciled {
            placements: Vec::new(),
            changes: Vec::new(),
            poses: Default::default(),
        });
    }
    let mut files = current_files(directory)?;
    files.extend(source.derived_files());
    let result = reconcile(&before, &files, source);
    for (old, new) in before.iter().zip(&result.placements) {
        if old != new {
            write_record(&root, new)?;
        }
    }
    Ok(result)
}
