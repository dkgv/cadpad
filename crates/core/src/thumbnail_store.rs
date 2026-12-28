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

/// The stored preview, or one reduced from a stored size that is a multiple of
/// `size`.
pub(crate) fn load(
    directory: &Path,
    plan: &str,
    part: Option<&str>,
    size: u32,
) -> Option<Thumbnail> {
    let pixels = read(directory, plan, part, size).or_else(|| {
        let larger = SIZES
            .into_iter()
            .find(|&larger| size != 0 && larger > size && larger % size == 0)?;
        let pixels = read(directory, plan, part, larger)?;
        Some(reduce(&pixels, larger as usize, size as usize))
    })?;
    Some(Thumbnail { size, pixels })
}

/// Box-average square (shade, alpha) pixels. Shade is weighted by alpha so the
/// transparent surroundings do not darken edges.
fn reduce(pixels: &[u8], from: usize, to: usize) -> Vec<u8> {
    let step = from / to;
    let area = (step * step) as u32;
    let mut reduced = Vec::with_capacity(to * to * 2);
    for y in 0..to {
        for x in 0..to {
            let (mut shade, mut alpha) = (0u32, 0u32);
            for row in y * step..(y + 1) * step {
                let start = (row * from + x * step) * 2;
                for pixel in pixels[start..start + step * 2].chunks_exact(2) {
                    shade += u32::from(pixel[0]) * u32::from(pixel[1]);
                    alpha += u32::from(pixel[1]);
                }
            }
            reduced.push(((shade + alpha / 2).checked_div(alpha).unwrap_or(0)) as u8);
            reduced.push(((alpha + area / 2) / area) as u8);
        }
    }
    reduced
}

fn read(directory: &Path, plan: &str, part: Option<&str>, size: u32) -> Option<Vec<u8>> {
    let path = entry(directory, plan, part, size);
    let pixels = fs::read(&path).ok()?;
    if pixels.len() != size as usize * size as usize * 2 {
        return None;
    }
    // The least recently used entries are removed first.
    if let Ok(file) = fs::OpenOptions::new().write(true).open(&path) {
        let _ = file.set_modified(SystemTime::now());
    }
    Some(pixels)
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

    #[test]
    fn a_missing_size_is_reduced_from_an_integer_multiple() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("thumbnails");
        let mut pixels = vec![0; 256 * 256 * 2];
        // One 2x2 block: an opaque 200, a half covered 50 and two empty pixels.
        pixels[..4].copy_from_slice(&[200, 255, 50, 127]);
        store(&directory, "plan", None, &Thumbnail { size: 256, pixels });
        let reduced = load(&directory, "plan", None, 128).unwrap();
        assert_eq!((reduced.size, reduced.pixels.len()), (128, 128 * 128 * 2));
        assert_eq!(reduced.pixels[..4], [150, 96, 0, 0]);
        assert_eq!(load(&directory, "plan", None, 80), None);
        assert_eq!(load(&directory, "plan", None, 0), None);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
    }
}
