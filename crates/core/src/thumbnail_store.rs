//! Rendered model previews kept between app runs.
//!
//! Drawing a preview takes milliseconds, but the exact build before it can take
//! many seconds. A key covers the compiled geometry and the worker executable,
//! so edits elsewhere in the project keep an entry and a kernel change does not.
use crate::{mesh_thumbnail::Thumbnail, native::doc::{Plan, PlanOccurrence}, part_cache, portable};
use serde_json::json;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// List rows and the large export preview. One build stores both.
pub(crate) const SIZES: [u32; 2] = [80, 256];
/// About 70 MB when every model has both sizes.
const MAX_ENTRIES: usize = 1_000;

/// Identifies the geometry of a plan, or of one placed part in it, so that
/// editing a part keeps the previews of the others. `None` when the worker
/// cannot be read.
pub(crate) fn plan_key(plan: &Plan, part: Option<&str>, worker: &Path) -> Option<String> {
    let occurrences = part
        .and_then(|name| placed(plan, name))
        .unwrap_or_else(|| plan.occurrences.iter().collect());
    let parts: Vec<_> = plan
        .parts
        .iter()
        .filter(|item| match part {
            Some(_) => occurrences.iter().any(|placed| placed.part == item.id),
            None => true,
        })
        // `key` also covers the bytes of imported STEP assets.
        .map(|part| json!([part.id, part.key, part.features]))
        .collect();
    let key = json!([
        "cadpad-thumbnail-v1",
        part_cache::worker_digest(worker)?,
        parts,
        occurrences
    ]);
    Some(portable::bytes_hash(key.to_string().as_bytes()))
}

/// The occurrence called `name` and the parents that place it, or `None` when
/// that is not certain.
fn placed<'a>(plan: &'a Plan, name: &str) -> Option<Vec<&'a PlanOccurrence>> {
    let mut named = plan.occurrences.iter().filter(|item| item.name == name);
    let mut chain = vec![named.next()?];
    if named.next().is_some() {
        return None;
    }
    while let Some(parent) = &chain.last()?.parent {
        if chain.len() > plan.occurrences.len() {
            return None;
        }
        chain.push(plan.occurrences.iter().find(|item| &item.id == parent)?);
    }
    Some(chain)
}

fn entry(directory: &Path, plan: &str, part: Option<&str>, size: u32) -> PathBuf {
    let key = portable::bytes_hash(json!([plan, part, size]).to_string().as_bytes());
    directory.join(format!("{key}.thumb"))
}

pub(crate) fn load(
    directory: &Path,
    plan: &str,
    part: Option<&str>,
    size: u32,
) -> Option<Thumbnail> {
    let path = entry(directory, plan, part, size);
    let pixels = fs::read(&path).ok()?;
    if pixels.len() != size as usize * size as usize * 2 {
        return None;
    }
    // The least recently used entries are removed first.
    if let Ok(file) = fs::OpenOptions::new().write(true).open(&path) {
        let _ = file.set_modified(SystemTime::now());
    }
    Some(Thumbnail { size, pixels })
}

/// Keep a preview. A failure only means it is built again.
pub(crate) fn store(directory: &Path, plan: &str, part: Option<&str>, thumbnail: &Thumbnail) {
    let write = || -> io::Result<()> {
        fs::create_dir_all(directory)?;
        let temporary = directory.join(format!(".{}.tmp", crate::id()));
        let written = fs::write(&temporary, &thumbnail.pixels).and_then(|()| {
            crate::platform::rename(&temporary, &entry(directory, plan, part, thumbnail.size))
        });
        if written.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        written?;
        prune(directory, MAX_ENTRIES)
    };
    let _ = write();
}

fn prune(directory: &Path, limit: usize) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(directory)?
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "thumb"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    if entries.len() > limit {
        entries.sort();
        for (_, path) in &entries[..entries.len() - limit] {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_are_kept_per_target_and_size_and_stay_bounded() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("thumbnails");
        let thumbnail = Thumbnail {
            size: 8,
            pixels: vec![7; 128],
        };
        store(&directory, "plan", None, &thumbnail);
        assert_eq!(load(&directory, "plan", None, 8), Some(thumbnail.clone()));
        assert_eq!(load(&directory, "plan", Some("a"), 8), None);
        assert_eq!(load(&directory, "plan", None, 16), None);
        assert_eq!(load(&directory, "other", None, 8), None);

        fs::write(entry(&directory, "plan", None, 8), [1; 5]).unwrap();
        assert_eq!(load(&directory, "plan", None, 8), None);

        // Both writes can fall into one timestamp tick, which leaves the order open.
        fs::File::options()
            .write(true)
            .open(entry(&directory, "plan", None, 8))
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        store(&directory, "plan", Some("a"), &thumbnail);
        prune(&directory, 1).unwrap();
        assert_eq!(load(&directory, "plan", Some("a"), 8), Some(thumbnail));
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
    }
}
