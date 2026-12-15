//! Disk store of edited meshes under `.cadpad/mesh-edits/`: step deltas and
//! pruning of full copies that a verified delta can replace.
//!
//! Everything here is best effort. A failure never blocks a save, and a file is
//! only deleted after its geometry was rebuilt from a delta and checked.
use crate::mesh_canonical;
use crate::mesh_delta;
use crate::portable::{
    ASSET_LIMIT, MeshEditRecord, atomic_write, bytes_hash, checked_path, edited_mesh_path,
    read_bounded, valid_hash,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

fn read_verified(path: &Path, digest: &str) -> Option<Vec<u8>> {
    let bytes = read_bounded(path, ASSET_LIMIT).ok()?;
    (bytes_hash(&bytes) == digest).then_some(bytes)
}

/// Bytes of the mesh with `digest`, from the blob store, the mesh edit store,
/// or the managed asset file.
pub(crate) fn find_bytes(root: &Path, blobs: &Path, digest: &str, asset: &str) -> Option<Vec<u8>> {
    if !valid_hash(digest) {
        return None;
    }
    read_verified(&blobs.join(digest), digest)
        .or_else(|| {
            let path = checked_path(root, &edited_mesh_path(digest)).ok()?;
            read_verified(&path, digest)
        })
        .or_else(|| {
            let path = checked_path(root, &format!("assets/{asset}")).ok()?;
            read_verified(&path, digest)
        })
}

/// Write the delta of every step that lacks one and whose input and output
/// bytes can be found, and record the delta path on each step that has one.
pub(crate) fn write_deltas(
    root: &Path,
    blobs: &Path,
    edits: &mut BTreeMap<String, MeshEditRecord>,
) {
    for (asset, record) in edits.iter_mut() {
        for step in &mut record.steps {
            // A replace-original, or an edit that changed nothing, has no diff.
            if step.input_digest == step.output_digest {
                continue;
            }
            let relative = mesh_delta::delta_path(&step.output_digest);
            let Ok(path) = checked_path(root, &relative) else {
                continue;
            };
            if let Some(existing) = read_bounded(&path, ASSET_LIMIT)
                .ok()
                .and_then(|bytes| mesh_delta::parse(&bytes).ok())
            {
                if existing.input_digest == step.input_digest
                    && existing.output_digest == step.output_digest
                {
                    step.delta = Some(relative);
                }
                continue;
            }
            let (Some(input), Some(output)) = (
                find_bytes(root, blobs, &step.input_digest, asset),
                find_bytes(root, blobs, &step.output_digest, asset),
            ) else {
                continue;
            };
            let Ok(delta) = mesh_delta::build(&input, &output) else {
                continue;
            };
            if atomic_write(root, &relative, &delta).is_ok() {
                step.delta = Some(relative);
            }
        }
    }
}

/// Retain the script of every `python_step` content-addressed under
/// `.cadpad/sources/<script_hash>`. The step keeps its script text in memory
/// (a project that was never saved has no folder yet), so this runs on save.
pub(crate) fn retain_python_scripts(root: &Path, edits: &BTreeMap<String, MeshEditRecord>) {
    let texts: BTreeMap<String, String> = edits
        .values()
        .flat_map(|record| &record.steps)
        .filter(|step| step.kind == "python_step")
        .filter_map(|step| step.operations.as_array()?.first())
        .filter_map(|operation| {
            let text = operation["script"].as_str()?;
            Some((
                operation["script_hash"].as_str()?.to_owned(),
                text.to_owned(),
            ))
        })
        .collect();
    // A text that does not match its hash is skipped by the content check.
    for (hash, text) in texts {
        if bytes_hash(text.as_bytes()) == hash {
            let _ = crate::mesh_source::retain_texts(root, &BTreeMap::from([(hash, text)]));
        }
    }
}

/// Digests whose geometry a saved step delta rebuilds from the current mesh,
/// each with the digest of the canonical form it rebuilds to.
fn recoverable_by_steps(
    root: &Path,
    blobs: &Path,
    edits: &BTreeMap<String, MeshEditRecord>,
) -> BTreeMap<String, String> {
    let mut recoverable = BTreeMap::new();
    for (asset, record) in edits {
        let mut current = find_bytes(root, blobs, &record.mesh_digest, asset);
        for step in record.steps.iter().rev() {
            if step.input_digest == step.output_digest {
                continue;
            }
            let Some(output) = current.take() else {
                break;
            };
            let Some(delta) = checked_path(root, &mesh_delta::delta_path(&step.output_digest))
                .ok()
                .and_then(|path| read_bounded(&path, ASSET_LIMIT).ok())
            else {
                break;
            };
            let Ok(parsed) = mesh_delta::parse(&delta) else {
                break;
            };
            if parsed.input_digest != step.input_digest {
                break;
            }
            let Ok(rebuilt) = mesh_delta::reconstruct_input(&output, &delta) else {
                break;
            };
            recoverable.insert(step.input_digest.clone(), parsed.input_canonical_digest);
            current = Some(rebuilt);
        }
    }
    recoverable
}

/// Remove full copies in `.cadpad/mesh-edits/` that are neither a record's
/// current mesh nor a retained source, once their geometry is recoverable:
/// through the delta of the step that consumed them, or through a snapshot
/// delta against a current mesh (`deltas/legacy-<digest>.delta`) that was
/// written, read back and used to rebuild the file before it is deleted.
pub(crate) fn prune(root: &Path, blobs: &Path, edits: &BTreeMap<String, MeshEditRecord>) {
    let Ok(directory) = checked_path(root, ".cadpad/mesh-edits") else {
        return;
    };
    let Ok(entries) = fs::read_dir(&directory) else {
        return;
    };
    let mut protected = BTreeSet::new();
    for record in edits.values() {
        protected.insert(record.mesh_digest.clone());
        protected.extend(
            record
                .retained_source_digests()
                .into_iter()
                .map(str::to_owned),
        );
    }
    let candidates: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let digest = name.strip_suffix(".stl")?;
            (valid_hash(digest) && !protected.contains(digest)).then(|| digest.to_owned())
        })
        .collect();
    if candidates.is_empty() {
        return;
    }
    let recoverable = recoverable_by_steps(root, blobs, edits);
    let currents: Vec<Vec<u8>> = edits
        .iter()
        .filter_map(|(asset, record)| find_bytes(root, blobs, &record.mesh_digest, asset))
        .collect();
    for digest in candidates {
        let relative = edited_mesh_path(&digest);
        let Ok(path) = checked_path(root, &relative) else {
            continue;
        };
        let Some(bytes) = read_verified(&path, &digest) else {
            continue;
        };
        let canonical = mesh_canonical::canonicalize(&bytes)
            .ok()
            .map(|canonical| bytes_hash(&canonical));
        let by_step = recoverable
            .get(&digest)
            .is_some_and(|expected| canonical.as_ref() == Some(expected));
        if by_step || snapshot_verified(root, &digest, &bytes, canonical.as_deref(), &currents) {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Write a snapshot delta of `bytes` against the closest current mesh, read it
/// back, and rebuild `bytes` from it. False, with the delta removed, on any
/// failure or when the delta would not be smaller than the file.
fn snapshot_verified(
    root: &Path,
    digest: &str,
    bytes: &[u8],
    canonical: Option<&str>,
    currents: &[Vec<u8>],
) -> bool {
    let Some(canonical) = canonical else {
        return false;
    };
    let best = currents
        .iter()
        .filter_map(|current| mesh_delta::build(bytes, current).ok())
        .min_by_key(Vec::len);
    let Some(delta) = best.filter(|delta| delta.len() < bytes.len()) else {
        return false;
    };
    let relative = mesh_delta::legacy_delta_path(digest);
    if atomic_write(root, &relative, &delta).is_err() {
        return false;
    }
    let verified = checked_path(root, &relative)
        .ok()
        .and_then(|path| read_bounded(&path, ASSET_LIMIT).ok())
        .is_some_and(|stored| {
            mesh_delta::parse(&stored).is_ok_and(|parsed| {
                parsed.input_digest == digest && parsed.input_canonical_digest == canonical
            }) && currents.iter().any(|current| {
                mesh_delta::reconstruct_input(current, &stored)
                    .is_ok_and(|rebuilt| bytes_hash(&rebuilt) == canonical)
            })
        });
    if !verified && let Ok(path) = checked_path(root, &relative) {
        let _ = fs::remove_file(path);
    }
    verified
}
