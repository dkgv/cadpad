//! Automatic "builder -> edited STL" reconciliation.
//!
//! An STL that Cadpad exported from a Python builder (a `MeshProducer` link)
//! and that was then mesh-edited carries `builder_base`: the digest of the
//! builder export its edits are based on. When the builder changes later,
//! Cadpad merges the change into the edited STL in the background:
//!
//! * T1: the builder's sources changed since the export the edits are based on.
//!   Theirs is a fresh export of the same part, built from the current project
//!   sources by the worker's own `build` and `export` (STL) methods, the code
//!   path `export_stl` uses. Unchanged regions therefore tessellate exactly as
//!   they did in the base.
//! * T2: Cadpad exported the part again over the edited file, so the file on
//!   disk is the new export (its digest is the producer's `stl_digest`).
//!
//! The geometry merge is the worker's `reconcile_mesh`. This module decides
//! when to run it, tells it where each edit step acted, and commits the result
//! as a `builder_merge` step of the open STL, like any other mesh edit.
use crate::{
    Core, Error, Inputs, Result,
    mesh_canonical::{self, Triangle},
    mesh_delta, mesh_edit_store, mesh_ops,
    mesh_source::{self, MeshProducer},
    portable::{self, MeshEditRecord, MeshEditStep, bytes_hash},
};
use glam::{DMat4, DVec3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Actor of background reconciliation commits.
pub(crate) const ACTOR: &str = "builder-reconcile";
const TOLERANCE_MM: f64 = 0.05;
const MARGIN_MM: f64 = 1.0;
/// How far a step's region is grown around the triangles it changed.
const GROW_MM: f64 = 0.3;
const MAX_BOXES: usize = 256;
const REPORT_CLUSTERS: usize = 64;
const KIND: &str = "builder_merge";
const COMMIT_WAIT: std::time::Duration = std::time::Duration::from_secs(300);

pub(crate) type Aabb = [[f64; 3]; 2];

// ---------------------------------------------------------------------------
// Step regions

/// Where one edit step acted, in the current mesh's coordinates.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StepRegion {
    pub index: usize,
    /// Coarse boxes around the changed triangles: used when the paths are
    /// absent, and as the whole-mesh fallback.
    pub boxes: Vec<Aabb>,
    /// Binary STL of the triangles only the step's input has, in current
    /// coordinates. With `added_path` it lets the worker find where the
    /// surface actually moved, instead of where triangles were re-cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_path: Option<PathBuf>,
    /// Binary STL of the triangles only the step's output has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_path: Option<PathBuf>,
}

fn grow(b: &Aabb, by: f64) -> Aabb {
    [b[0].map(|v| v - by), b[1].map(|v| v + by)]
}

fn overlaps(a: &Aabb, b: &Aabb) -> bool {
    (0..3).all(|axis| a[0][axis] <= b[1][axis] && b[0][axis] <= a[1][axis])
}

fn union(a: &Aabb, b: &Aabb) -> Aabb {
    [
        std::array::from_fn(|axis| a[0][axis].min(b[0][axis])),
        std::array::from_fn(|axis| a[1][axis].max(b[1][axis])),
    ]
}

fn decode(triangle: &Triangle) -> [[f64; 3]; 3] {
    std::array::from_fn(|vertex| {
        std::array::from_fn(|axis| {
            let at = (vertex * 3 + axis) * 4;
            f32::from_le_bytes(triangle[at..at + 4].try_into().unwrap()) as f64
        })
    })
}

/// Axis-aligned bounds of every vertex of a binary STL.
pub(crate) fn mesh_bounds(bytes: &[u8]) -> Option<Aabb> {
    let triangles = mesh_canonical::triangles(bytes).ok()?;
    let mut bounds: Option<Aabb> = None;
    for triangle in &triangles {
        for vertex in decode(triangle) {
            let point = [vertex, vertex];
            bounds = Some(match bounds {
                Some(bounds) => union(&bounds, &point),
                None => point,
            });
        }
    }
    bounds
}

// ---------------------------------------------------------------------------
// Replacement and relinking (plan I07)

/// Extents of a replacement source may differ by this much, in mm, before it
/// counts as a different shape.
const REPLACEMENT_TOLERANCE_MM: f64 = 1e-2;
/// Fraction by which the surface area and the signed volume of a retessellated
/// source may differ from the base before it counts as unrelated.
const RETESSELLATE_FRACTION: f64 = 0.01;

/// How a replacement or relinked source relates to the mesh the edits were
/// made on.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceRelation {
    /// The same triangles, in the same or in another order.
    Same,
    /// The same triangles moved by `offset_mm`.
    Shifted { offset_mm: [f64; 3] },
    /// The same surface cut into different triangles: the extents, the surface
    /// area and the signed volume agree within tolerance, the triangles do not.
    Retessellated,
    /// Different geometry: no recorded step region can be trusted.
    Unrelated,
}

/// What replacing or relinking an edited STL's source would do to its steps.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplacementPlan {
    pub relation: SourceRelation,
    /// Steps whose region covers the source change: none for an identical or a
    /// rigidly shifted source, every step for a retessellated one.
    pub affected_steps: Vec<usize>,
    /// True when the replacement can be recorded without asking the user to
    /// confirm a step. A retessellated source re-cuts every region, so it is
    /// not ready: each affected step has to be checked or picked again.
    pub ready: bool,
}

fn bounds_of_triangles(triangles: &[Triangle]) -> Option<Aabb> {
    let mut bounds: Option<Aabb> = None;
    for triangle in triangles {
        for vertex in decode(triangle) {
            let point = [vertex, vertex];
            bounds = Some(match bounds {
                Some(bounds) => union(&bounds, &point),
                None => point,
            });
        }
    }
    bounds
}

/// Total surface area of a triangle set, in mm2.
fn surface_area(triangles: &[Triangle]) -> f64 {
    triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = decode(triangle).map(DVec3::from_array);
            (b - a).cross(c - a).length() / 2.0
        })
        .sum()
}

/// Signed volume of a triangle set about the origin, in mm3.
fn signed_volume(triangles: &[Triangle]) -> f64 {
    triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = decode(triangle).map(DVec3::from_array);
            a.dot(b.cross(c)) / 6.0
        })
        .sum()
}

/// Every vertex of a triangle set, moved by `offset` and rounded to a
/// micrometre, sorted: the multiset a rigid move of the same surface keeps.
fn vertices_key(triangles: &[Triangle], offset: [f64; 3]) -> Vec<[i64; 3]> {
    let mut vertices: Vec<[i64; 3]> = triangles
        .iter()
        .flat_map(decode)
        .map(|vertex| {
            std::array::from_fn(|axis| ((vertex[axis] + offset[axis]) * 1e3).round() as i64)
        })
        .collect();
    vertices.sort_unstable();
    vertices
}

/// Classify a replacement or relinked source against the mesh the edits were
/// made on. Shifted and retessellated sources still describe the same part;
/// anything else is unrelated and cannot carry the recorded edits.
pub fn classify_source(base: &[u8], candidate: &[u8]) -> Result<SourceRelation> {
    if bytes_hash(base) == bytes_hash(candidate) {
        return Ok(SourceRelation::Same);
    }
    let base_triangles = mesh_canonical::triangles(base)?;
    let mut base_sorted = base_triangles.clone();
    let mut candidate_sorted = mesh_canonical::triangles(candidate)?;
    base_sorted.sort_unstable();
    candidate_sorted.sort_unstable();
    if base_sorted == candidate_sorted {
        return Ok(SourceRelation::Same);
    }
    let (Some(base_bounds), Some(candidate_bounds)) = (
        bounds_of_triangles(&base_triangles),
        bounds_of_triangles(&candidate_sorted),
    ) else {
        return Ok(SourceRelation::Unrelated);
    };
    let size = |bounds: Aabb| -> [f64; 3] {
        std::array::from_fn(|axis| bounds[1][axis] - bounds[0][axis])
    };
    let (base_size, candidate_size) = (size(base_bounds), size(candidate_bounds));
    if (0..3).any(|axis| {
        (base_size[axis] - candidate_size[axis]).abs() > REPLACEMENT_TOLERANCE_MM
    }) {
        return Ok(SourceRelation::Unrelated);
    }
    let offset: [f64; 3] =
        std::array::from_fn(|axis| candidate_bounds[0][axis] - base_bounds[0][axis]);
    if vertices_key(&base_triangles, offset) == vertices_key(&candidate_sorted, [0.0; 3]) {
        return Ok(if offset
            .iter()
            .all(|value| value.abs() <= REPLACEMENT_TOLERANCE_MM)
        {
            SourceRelation::Same
        } else {
            SourceRelation::Shifted { offset_mm: offset }
        });
    }
    let (base_area, candidate_area) = (
        surface_area(&base_triangles),
        surface_area(&candidate_sorted),
    );
    let (base_volume, candidate_volume) = (
        signed_volume(&base_triangles),
        signed_volume(&candidate_sorted),
    );
    let area_scale = base_area.abs().max(candidate_area.abs()).max(1e-9);
    let volume_scale = base_volume.abs().max(candidate_volume.abs()).max(1e-9);
    let same_area = (base_area - candidate_area).abs() <= RETESSELLATE_FRACTION * area_scale;
    let same_volume =
        (base_volume - candidate_volume).abs() <= RETESSELLATE_FRACTION * volume_scale;
    Ok(if same_area && same_volume {
        SourceRelation::Retessellated
    } else {
        SourceRelation::Unrelated
    })
}

/// Plan a replacement or relinked source for an edited STL (plan I07).
///
/// `regions` are the step regions from [`step_regions`], in the coordinates of
/// the mesh the edits produced. An identical or rigidly shifted source affects
/// no step: every region moves with the mesh, and the caller applies the
/// offset to them. A retessellated source re-cuts every region, so every step
/// is reported as affected and the plan is not ready. An unrelated source is
/// refused with nothing recorded: the caller keeps the original revision and
/// the original source bytes in place.
pub fn plan_replacement(
    base: &[u8],
    candidate: &[u8],
    regions: &[StepRegion],
) -> Result<ReplacementPlan> {
    let relation = classify_source(base, candidate)?;
    match &relation {
        SourceRelation::Same | SourceRelation::Shifted { .. } => Ok(ReplacementPlan {
            relation,
            affected_steps: Vec::new(),
            ready: true,
        }),
        SourceRelation::Retessellated => Ok(ReplacementPlan {
            relation,
            affected_steps: regions.iter().map(|region| region.index).collect(),
            ready: regions.is_empty(),
        }),
        SourceRelation::Unrelated => Err(Error::domain(
            "INVALID_REQUEST",
            format!(
                "The replacement source ({}) is not the mesh these edits were made on ({}); the original revision and source stay in place",
                bytes_hash(candidate),
                bytes_hash(base)
            ),
        )),
    }
}

/// Steps whose persisted region no longer maps to exactly one face of the
/// changed source (plan I04, I07): each one has to be picked again.
///
/// `steps` is a mesh edit record's `steps` array, `faces` are the samples of
/// the changed source from `inspect`.
pub fn steps_needing_reselection(
    steps: &Value,
    faces: &[crate::mesh_ops::features::MeshFaceSample],
) -> Vec<usize> {
    use crate::mesh_ops::features;
    features::features_of_steps(steps)
        .into_iter()
        .filter(|feature| {
            !feature.regions.is_empty()
                && features::requires_reselection(&features::remap_feature(feature, faces))
        })
        .map(|feature| feature.index)
        .collect()
}

fn find_root(parent: &mut [usize], mut index: usize) -> usize {
    while parent[index] != index {
        parent[index] = parent[parent[index]];
        index = parent[index];
    }
    index
}

/// Boxes around groups of triangles. Triangles that share a vertex form one
/// group; boxes grown by `GROW_MM` that touch are merged. More than
/// `MAX_BOXES` groups collapse into one box, which is the conservative reading.
pub(crate) fn cluster_boxes(triangles: &[Triangle]) -> Vec<Aabb> {
    if triangles.is_empty() {
        return Vec::new();
    }
    let mut parent: Vec<usize> = (0..triangles.len()).collect();
    let mut seen: HashMap<[u8; 12], usize> = HashMap::new();
    for (index, triangle) in triangles.iter().enumerate() {
        for vertex in 0..3 {
            let key: [u8; 12] = triangle[vertex * 12..vertex * 12 + 12].try_into().unwrap();
            if let Some(&other) = seen.get(&key) {
                let (a, b) = (find_root(&mut parent, index), find_root(&mut parent, other));
                if a != b {
                    parent[a] = b;
                }
            } else {
                seen.insert(key, index);
            }
        }
    }
    let mut groups: HashMap<usize, Aabb> = HashMap::new();
    for (index, triangle) in triangles.iter().enumerate() {
        let root = find_root(&mut parent, index);
        for vertex in decode(triangle) {
            let point = [vertex, vertex];
            groups
                .entry(root)
                .and_modify(|bounds| *bounds = union(bounds, &point))
                .or_insert(point);
        }
    }
    let mut boxes: Vec<Aabb> = groups
        .values()
        .map(|bounds| grow(bounds, GROW_MM))
        .collect();
    if boxes.len() > MAX_BOXES {
        let all = boxes.iter().skip(1).fold(boxes[0], |all, b| union(&all, b));
        return vec![all];
    }
    loop {
        let mut merged = false;
        'search: for i in 0..boxes.len() {
            for j in i + 1..boxes.len() {
                if overlaps(&boxes[i], &boxes[j]) {
                    boxes[i] = union(&boxes[i], &boxes[j]);
                    boxes.swap_remove(j);
                    merged = true;
                    break 'search;
                }
            }
        }
        if !merged {
            break;
        }
    }
    boxes.sort_by(|a, b| a[0].partial_cmp(&b[0]).unwrap_or(std::cmp::Ordering::Equal));
    boxes
}

fn transform_box(matrix: &DMat4, bounds: &Aabb) -> Aabb {
    let mut out: Option<Aabb> = None;
    for corner in 0..8 {
        let point = DVec3::new(
            bounds[corner & 1][0],
            bounds[(corner >> 1) & 1][1],
            bounds[(corner >> 2) & 1][2],
        );
        let moved = matrix.transform_point3(point).to_array();
        let moved = [moved, moved];
        out = Some(match out {
            Some(out) => union(&out, &moved),
            None => moved,
        });
    }
    out.unwrap()
}

fn transform_triangles(matrix: &DMat4, triangles: Vec<Triangle>) -> Vec<Triangle> {
    triangles
        .into_iter()
        .map(|triangle| {
            let mut out = [0u8; 36];
            for (vertex, point) in decode(&triangle).into_iter().enumerate() {
                let moved = matrix.transform_point3(DVec3::from_array(point)).to_array();
                for (axis, value) in moved.into_iter().enumerate() {
                    let at = (vertex * 3 + axis) * 4;
                    out[at..at + 4].copy_from_slice(&(value as f32).to_le_bytes());
                }
            }
            out
        })
        .collect()
}

/// Write a triangle set as a binary STL; `None` when it is empty or unwritable.
fn write_triangles(path: PathBuf, triangles: &[Triangle]) -> Option<PathBuf> {
    if triangles.is_empty() {
        return None;
    }
    let bytes = mesh_canonical::from_triangles(triangles.to_vec()).ok()?;
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

/// The matrix a recorded `transform_mesh` step applied, from its operations.
pub(crate) fn transform_matrix(operations: &Value) -> Option<DMat4> {
    let operation = operations
        .as_array()?
        .iter()
        .find(|operation| operation["kind"] == "transform_mesh")?;
    let args = mesh_ops::TransformMesh {
        workspace_id: String::new(),
        expected_base_revision: String::new(),
        draft_id: None,
        asset: String::new(),
        translate: serde_json::from_value(operation["translate"].clone()).ok()?,
        rotate: serde_json::from_value(operation["rotate"].clone()).ok()?,
        scale: serde_json::from_value(operation["scale"].clone()).ok()?,
        mirror_axis: serde_json::from_value(operation["mirror_axis"].clone()).ok()?,
    };
    mesh_ops::compose(&args).ok().map(|(matrix, _)| matrix)
}

fn read_delta(root: &Path, step: &MeshEditStep) -> Option<(Vec<u8>, mesh_delta::Delta)> {
    let path = portable::checked_path(root, &mesh_delta::delta_path(&step.output_digest)).ok()?;
    let bytes = portable::read_bounded(&path, portable::ASSET_LIMIT).ok()?;
    let delta = mesh_delta::parse(&bytes).ok()?;
    (delta.input_digest == step.input_digest && delta.output_digest == step.output_digest)
        .then_some((bytes, delta))
}

/// The delta of a step: the saved file, or one computed from both meshes.
fn step_delta(
    root: &Path,
    blobs: &Path,
    asset: &str,
    step: &MeshEditStep,
) -> Option<mesh_delta::Delta> {
    if let Some((_, delta)) = read_delta(root, step) {
        return Some(delta);
    }
    let input = mesh_edit_store::find_bytes(root, blobs, &step.input_digest, asset)?;
    let output = mesh_edit_store::find_bytes(root, blobs, &step.output_digest, asset)?;
    mesh_delta::parse(&mesh_delta::build(&input, &output).ok()?).ok()
}

/// Where each user edit acted. `whole` is the current mesh's bounds, used for
/// a step whose triangles are unknown and when a later transform cannot be
/// replayed. Transforms and earlier builder merges are not edits of their own.
/// The removed and added triangles of each step are written under `scratch`.
pub(crate) fn step_regions(
    root: &Path,
    blobs: &Path,
    asset: &str,
    record: &MeshEditRecord,
    whole: &Aabb,
    scratch: &Path,
) -> Vec<StepRegion> {
    let whole = grow(whole, GROW_MM);
    let mut regions = Vec::new();
    for (index, step) in record.steps.iter().enumerate() {
        if step.input_digest == step.output_digest
            || step.kind == "transform_mesh"
            || step.kind == KIND
        {
            continue;
        }
        let mut sets: Option<(Vec<Triangle>, Vec<Triangle>)> = None;
        let mut boxes = match step_delta(root, blobs, asset, step) {
            Some(delta) => {
                let mut triangles = delta.remove.clone();
                triangles.extend(delta.add.iter().copied());
                sets = Some((delta.remove, delta.add));
                cluster_boxes(&triangles)
            }
            None => vec![whole],
        };
        for later in &record.steps[index + 1..] {
            if later.kind != "transform_mesh" || later.input_digest == later.output_digest {
                continue;
            }
            match transform_matrix(&later.operations) {
                Some(matrix) => {
                    boxes = boxes.iter().map(|b| transform_box(&matrix, b)).collect();
                    sets = sets.map(|(removed, added)| {
                        (
                            transform_triangles(&matrix, removed),
                            transform_triangles(&matrix, added),
                        )
                    });
                }
                None => {
                    boxes = vec![whole];
                    sets = None;
                    break;
                }
            }
        }
        let (mut removed_path, mut added_path) = (None, None);
        if let Some((removed, added)) = &sets
            && std::fs::create_dir_all(scratch).is_ok()
        {
            removed_path =
                write_triangles(scratch.join(format!("step-{index}-removed.stl")), removed);
            added_path = write_triangles(scratch.join(format!("step-{index}-added.stl")), added);
        }
        regions.push(StepRegion {
            index,
            boxes,
            removed_path,
            added_path,
        });
    }
    regions
}

// ---------------------------------------------------------------------------
// Base bytes

/// The bytes of the builder export the edits are based on: a stored copy, the
/// project file while it still is that export, or the source rebuilt from the
/// saved step deltas.
pub(crate) fn find_base_bytes(
    root: &Path,
    blobs: &Path,
    asset: &str,
    entry: &str,
    record: &MeshEditRecord,
) -> Option<Vec<u8>> {
    let digest = record.builder_base_digest();
    if let Some(bytes) = mesh_edit_store::find_bytes(root, blobs, digest, asset) {
        return Some(bytes);
    }
    if let Some(bytes) = portable::checked_path(root, entry)
        .ok()
        .and_then(|path| portable::read_bounded(&path, portable::ASSET_LIMIT).ok())
        && bytes_hash(&bytes) == digest
    {
        return Some(bytes);
    }
    let mut current = mesh_edit_store::find_bytes(root, blobs, &record.mesh_digest, asset)?;
    if let Some(stored) = portable::checked_path(root, &mesh_delta::legacy_delta_path(digest))
        .ok()
        .and_then(|path| portable::read_bounded(&path, portable::ASSET_LIMIT).ok())
        && let Ok(parsed) = mesh_delta::parse(&stored)
        && let Ok(rebuilt) = mesh_delta::reconstruct_input(&current, &stored)
        && bytes_hash(&rebuilt) == parsed.input_canonical_digest
    {
        return Some(rebuilt);
    }
    for step in record.steps.iter().rev() {
        if step.input_digest == step.output_digest {
            continue;
        }
        let (bytes, parsed) = read_delta(root, step)?;
        let rebuilt = mesh_delta::reconstruct_input(&current, &bytes).ok()?;
        if bytes_hash(&rebuilt) != parsed.input_canonical_digest {
            return None;
        }
        if step.input_digest == digest {
            return Some(rebuilt);
        }
        current = rebuilt;
    }
    None
}

// ---------------------------------------------------------------------------
// Detection

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Detection {
    /// No Cadpad export is linked to this STL.
    NoProducer,
    /// The edits are based on the builder's latest export and its sources
    /// have not changed since.
    InSync,
    /// The builder's sources changed after the export the edits are based on.
    BuilderChanged {
        producer: MeshProducer,
        changed: Vec<String>,
    },
    /// Cadpad exported over the edited file: the disk file is the new export.
    ReExported {
        producer: MeshProducer,
        theirs_digest: String,
    },
    /// The link exists but does not describe the export the edits are based on.
    BaseUnknown { reason: String },
}

/// Changed source paths, without the generated entry adapter of the export:
/// it lives in the workspace, not on disk, so it would always read as changed.
pub(crate) fn builder_changed_sources(directory: &Path, producer: &MeshProducer) -> Vec<String> {
    let Ok(changed) = mesh_source::changed_sources(directory, producer) else {
        return Vec::new();
    };
    let Ok(root) = directory.canonicalize() else {
        return changed;
    };
    changed
        .into_iter()
        .filter(|path| {
            let generated = producer
                .sources
                .get(path)
                .and_then(|hash| {
                    portable::checked_path(&root, &format!(".cadpad/sources/{hash}")).ok()
                })
                .and_then(|file| std::fs::read_to_string(file).ok())
                .is_some_and(|text| portable::is_generated_entry(&text));
            !generated
        })
        .collect()
}

/// Whether the file on disk is a Cadpad re-export the edited STL reconciles
/// with, rather than a foreign change: the existing source conflict applies to
/// everything else.
pub(crate) fn accepts_disk_change(
    directory: &Path,
    entry: &str,
    record: &MeshEditRecord,
    disk_digest: Option<&str>,
) -> bool {
    let Some(disk) = disk_digest else {
        return false;
    };
    if record.builder_base.as_deref() == Some(disk) {
        return true;
    }
    mesh_source::lookup(directory, entry)
        .and_then(|producer| producer.stl_digest)
        .is_some_and(|digest| digest == disk)
}

/// What reconciliation owes this edited STL, from the project folder alone.
pub(crate) fn detect(directory: &Path, entry: &str, record: &MeshEditRecord) -> Detection {
    let Some(producer) = mesh_source::lookup(directory, entry) else {
        return Detection::NoProducer;
    };
    let Some(stl_digest) = producer.stl_digest.clone() else {
        return Detection::NoProducer;
    };
    // The file is only read when the producer's export is not the file the
    // edits started from: a re-export is the one case where it is newer.
    if stl_digest != record.source_digest {
        let disk = portable::checked_path(directory, entry)
            .ok()
            .and_then(|path| portable::read_bounded(&path, portable::ASSET_LIMIT).ok())
            .map(|bytes| bytes_hash(&bytes));
        if let Some(disk) = disk
            && disk != record.source_digest
            && disk == stl_digest
        {
            return Detection::ReExported {
                producer,
                theirs_digest: disk,
            };
        }
    }
    // The record is authoritative once it holds a builder base: it travels with
    // the revision, while the producer link only describes the latest export.
    // On the first run the edits must have started from that export.
    if record.builder_base.is_none() && stl_digest != record.source_digest {
        return Detection::BaseUnknown {
            reason:
                "The recorded export of this STL's builder is not the one its edits are based on"
                    .into(),
        };
    }
    let mut producer = producer;
    if !record.builder_sources.is_empty() {
        producer.sources = record.builder_sources.clone();
    }
    let changed = builder_changed_sources(directory, &producer);
    if changed.is_empty() {
        Detection::InSync
    } else {
        Detection::BuilderChanged { producer, changed }
    }
}

// ---------------------------------------------------------------------------
// Status

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BuilderState {
    /// No Cadpad-exported builder is linked to this STL.
    None,
    InSync,
    Merged,
    Absorbed,
    PendingConflict,
    Failed,
    BaseUnknown,
}

/// How the open STL stands with the builder it was exported from.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct BuilderStatus {
    pub status: BuilderState,
    /// Why the status is `failed` or `base_unknown`, or what a conflict is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Builder part that produced the STL: `file:line name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder: Option<String>,
    /// A reconciliation is waiting to run or running.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reconciling: bool,
    /// Regions of the builder change that could not be merged, with the edit
    /// steps that act there. Present for `pending_conflict`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clusters: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<Value>>,
    /// Choices for `resolve_builder_change`, present for `pending_conflict`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl BuilderStatus {
    fn of(status: BuilderState) -> Self {
        Self {
            status,
            reason: None,
            builder: None,
            reconciling: false,
            clusters: None,
            steps: None,
            choices: None,
        }
    }
}

/// Reconciliation state held in memory: what a run found that is not (or not
/// yet) written to the record.
#[derive(Clone, Debug)]
struct Note {
    state: BuilderState,
    reason: String,
}

#[derive(Default)]
struct Inner {
    running: HashSet<String>,
    again: HashSet<String>,
    /// Run key of the last completed run, per workspace.
    done: HashMap<String, String>,
    notes: HashMap<String, Note>,
    outcomes: HashMap<String, Value>,
}

/// Idempotence and status memory of background reconciliation.
#[derive(Default)]
pub(crate) struct Book(std::sync::Mutex<Inner>);

impl Book {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
    /// Claim the workspace. False, with a rerun requested, when it is running.
    fn begin(&self, workspace: &str) -> bool {
        let mut inner = self.inner();
        if inner.running.contains(workspace) {
            inner.again.insert(workspace.to_owned());
            return false;
        }
        inner.running.insert(workspace.to_owned());
        true
    }
    /// Release the claim. True when another run was requested meanwhile.
    fn end(&self, workspace: &str) -> bool {
        let mut inner = self.inner();
        inner.running.remove(workspace);
        inner.again.remove(workspace)
    }
    fn is_running(&self, workspace: &str) -> bool {
        self.inner().running.contains(workspace)
    }
    fn is_done(&self, workspace: &str, key: &str) -> bool {
        self.inner()
            .done
            .get(workspace)
            .is_some_and(|done| done == key)
    }
    fn mark_done(&self, workspace: &str, key: &str) {
        self.inner()
            .done
            .insert(workspace.to_owned(), key.to_owned());
    }
    fn note(&self, workspace: &str, note: Option<Note>) {
        let mut inner = self.inner();
        match note {
            Some(note) => inner.notes.insert(workspace.to_owned(), note),
            None => inner.notes.remove(workspace),
        };
    }
    fn outcome(&self, workspace: &str, outcome: Value) {
        self.inner().outcomes.insert(workspace.to_owned(), outcome);
    }
    pub(crate) fn outcome_of(&self, workspace: &str) -> Option<Value> {
        self.inner().outcomes.get(workspace).cloned()
    }
}

fn describe(producer: &MeshProducer) -> String {
    format!("{}:{} {}", producer.file, producer.line, producer.builder)
}

fn last_merge(record: &MeshEditRecord) -> Option<BuilderState> {
    let step = record.steps.last().filter(|step| step.kind == KIND)?;
    match step.operations[0]["status"].as_str()? {
        "absorbed" => Some(BuilderState::Absorbed),
        "merged" => Some(BuilderState::Merged),
        _ => None,
    }
}

impl Core {
    /// The builder status of an open model: `None` unless it is a standalone STL.
    pub(crate) fn builder_status_of(
        &self,
        workspace_id: &str,
        inputs: &Inputs,
        directory: Option<&Path>,
    ) -> Option<BuilderStatus> {
        let (entry, _) = crate::project_entry::stl_model_asset(inputs)?;
        let none = BuilderStatus::of(BuilderState::None);
        let (Some(directory), Some(asset)) = (directory, portable::mesh_edit_key(&entry)) else {
            return Some(none);
        };
        let Some(record) = inputs.mesh_edits.get(&asset) else {
            return Some(none);
        };
        let producer = mesh_source::lookup(directory, &entry);
        let builder = producer.as_ref().map(describe);
        let with = |mut status: BuilderStatus| {
            status.builder = builder.clone();
            status
        };
        if let Some(pending) = &record.pending_builder_change {
            let failed = pending["status"] == "failed";
            let mut status = BuilderStatus::of(if failed {
                BuilderState::Failed
            } else {
                BuilderState::PendingConflict
            });
            status.reason = pending["reason"].as_str().map(str::to_owned);
            if !failed {
                status.clusters = pending["clusters"].as_array().cloned();
                status.steps = pending["steps"].as_array().cloned();
                status.choices = Some(vec!["use_builder".into(), "keep_edits".into()]);
            }
            // A failed change is retried when the builder changes again.
            return Some(with(status));
        }
        let reconciling = self.builder_reconcile.is_running(workspace_id);
        let note = self
            .builder_reconcile
            .inner()
            .notes
            .get(workspace_id)
            .cloned();
        let mut status = match detect(directory, &entry, record) {
            Detection::NoProducer => BuilderStatus::of(BuilderState::None),
            Detection::BaseUnknown { reason } => {
                let mut status = BuilderStatus::of(BuilderState::BaseUnknown);
                status.reason = Some(reason);
                status
            }
            Detection::BuilderChanged { .. } | Detection::ReExported { .. } => match note.clone() {
                Some(note) => {
                    let mut status = BuilderStatus::of(note.state);
                    status.reason = Some(note.reason);
                    status
                }
                None => {
                    let mut status =
                        BuilderStatus::of(last_merge(record).unwrap_or(BuilderState::InSync));
                    status.reconciling = true;
                    status
                }
            },
            Detection::InSync => {
                BuilderStatus::of(last_merge(record).unwrap_or(BuilderState::InSync))
            }
        };
        if status.status == BuilderState::BaseUnknown && status.reason.is_none() {
            status.reason = note.map(|note| note.reason);
        }
        status.reconciling |= reconciling;
        Some(with(status))
    }
}

// ---------------------------------------------------------------------------
// Running

async fn blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| Error::domain("IO_ERROR", error.to_string()))?
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// The open STL of a workspace and what reconciliation needs of it.
#[derive(Clone)]
struct Snapshot {
    revision: String,
    entry: String,
    asset: String,
    record: MeshEditRecord,
    directory: PathBuf,
}

enum Theirs {
    /// A fresh export of the builder.
    Build,
    /// The file on disk.
    Disk,
}

enum Outcome {
    Skipped,
    Done,
    /// The workspace moved on during the run; the result was discarded.
    Superseded,
}

/// Run key: the mesh being reconciled and the builder change reconciled into it.
fn run_key(record: &MeshEditRecord, change: &str) -> String {
    bytes_hash(format!("{}:{change}", record.mesh_digest).as_bytes())
}

fn sources_key(directory: &Path, producer: &MeshProducer, changed: &[String]) -> String {
    let mut text = String::new();
    for path in changed {
        let hash = portable::checked_path(directory, path)
            .ok()
            .and_then(|file| std::fs::read(file).ok())
            .map_or_else(|| "missing".to_owned(), |bytes| bytes_hash(&bytes));
        text.push_str(&format!("{path}={hash}\n"));
    }
    text.push_str(&producer.builder);
    bytes_hash(text.as_bytes())
}

/// Bound a worker report for storage in the record.
fn stored_report(report: &Value) -> Value {
    let mut stored = report.clone();
    if let Some(clusters) = stored["clusters"].as_array_mut()
        && clusters.len() > REPORT_CLUSTERS
    {
        clusters.truncate(REPORT_CLUSTERS);
        stored["clusters_truncated"] = json!(true);
    }
    if let Some(steps) = stored["steps"].as_array_mut() {
        steps.truncate(256);
    }
    if let Some(object) = stored.as_object_mut() {
        object.remove("timings_ms");
    }
    stored
}

fn tmp_name() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

struct Scratch {
    worker: crate::worker::Worker,
    source: PathBuf,
    cache: PathBuf,
    _slot: tokio::sync::OwnedSemaphorePermit,
}

/// What a finished worker run reports.
struct Merged {
    report: Value,
    output: Option<Vec<u8>>,
    theirs: Vec<u8>,
    texts: BTreeMap<String, String>,
}

impl Core {
    /// Reconcile every workspace of this workspace's project that shows an
    /// edited STL. Never fails and never delays the caller.
    pub(crate) fn schedule_project_reconcile(&self, workspace_id: &str) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let core = self.clone();
        let workspace = workspace_id.to_owned();
        tokio::spawn(async move {
            for target in core.reconcile_targets(&workspace).await {
                core.reconcile_workspace(&target).await;
            }
        });
    }

    async fn reconcile_targets(&self, workspace_id: &str) -> Vec<String> {
        let candidates: Vec<String> = {
            let all = self.workspaces.lock().await;
            let Some(directory) = all
                .get(workspace_id)
                .and_then(|ws| ws.stored.project.as_ref())
                .map(|binding| binding.directory.clone())
            else {
                return Vec::new();
            };
            // Archived workspaces are not shown; they are not loaded for this.
            all.iter()
                .filter(|(_, ws)| {
                    ws.archived.is_none()
                        && ws
                            .stored
                            .project
                            .as_ref()
                            .is_some_and(|binding| binding.directory == directory)
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        let mut targets = Vec::new();
        for id in candidates {
            if matches!(self.reconcile_snapshot(&id).await, Ok(Some(_))) {
                targets.push(id);
            }
        }
        targets
    }

    /// The edited STL a workspace currently shows, in a saved project.
    async fn reconcile_snapshot(&self, workspace_id: &str) -> Result<Option<Snapshot>> {
        let workspaces = self.workspace(workspace_id).await?;
        let stored = &workspaces[workspace_id].stored;
        let Some(directory) = stored.project.as_ref().map(|b| b.directory.clone()) else {
            return Ok(None);
        };
        let current = stored.current_revision();
        let Some((entry, _)) = crate::project_entry::stl_model_asset(&current.inputs) else {
            return Ok(None);
        };
        if !crate::stl_model::is_mesh(&current.model) {
            return Ok(None);
        }
        let Some(asset) = portable::mesh_edit_key(&entry) else {
            return Ok(None);
        };
        let Some(record) = current.inputs.mesh_edits.get(&asset) else {
            return Ok(None);
        };
        if current.inputs.assets.get(&asset) != Some(&record.mesh_digest) {
            return Ok(None);
        }
        Ok(Some(Snapshot {
            revision: current.id.clone(),
            entry,
            asset,
            record: record.clone(),
            directory,
        }))
    }

    pub(crate) async fn reconcile_workspace(&self, workspace_id: &str) {
        if !self.builder_reconcile.begin(workspace_id) {
            return;
        }
        let mut runs = 0;
        loop {
            runs += 1;
            let outcome = self.reconcile_once(workspace_id).await;
            let again = self.builder_reconcile.end(workspace_id);
            let superseded = matches!(outcome, Ok(Outcome::Superseded));
            if !(again || superseded) || runs >= 3 || !self.builder_reconcile.begin(workspace_id) {
                break;
            }
        }
    }

    async fn reconcile_once(&self, workspace_id: &str) -> Result<Outcome> {
        let Some(snapshot) = self.reconcile_snapshot(workspace_id).await? else {
            return Ok(Outcome::Skipped);
        };
        let directory = snapshot.directory.clone();
        let (producer, kind, change) = match detect(&directory, &snapshot.entry, &snapshot.record) {
            Detection::BuilderChanged { producer, changed } => {
                let key = sources_key(&directory, &producer, &changed);
                (producer, Theirs::Build, key)
            }
            Detection::ReExported {
                producer,
                theirs_digest,
            } => (producer, Theirs::Disk, theirs_digest),
            Detection::BaseUnknown { reason } => {
                self.builder_reconcile.note(
                    workspace_id,
                    Some(Note {
                        state: BuilderState::BaseUnknown,
                        reason,
                    }),
                );
                return Ok(Outcome::Skipped);
            }
            Detection::NoProducer | Detection::InSync => {
                self.builder_reconcile.note(workspace_id, None);
                return Ok(Outcome::Skipped);
            }
        };
        let key = run_key(&snapshot.record, &change);
        if self.builder_reconcile.is_done(workspace_id, &key)
            || snapshot
                .record
                .pending_builder_change
                .as_ref()
                .is_some_and(|pending| pending["key"] == change.as_str())
        {
            return Ok(Outcome::Skipped);
        }
        let result = self
            .reconcile_run(workspace_id, &snapshot, &producer, &kind, &change)
            .await;
        match result {
            Ok(Outcome::Superseded) => Ok(Outcome::Superseded),
            Ok(outcome) => {
                self.builder_reconcile.mark_done(workspace_id, &key);
                Ok(outcome)
            }
            Err(error) if error.code() == "CANCELLED" => Err(error),
            Err(error) => {
                // Not written to the record: a builder that does not build right
                // now is retried when it changes, without a revision per attempt.
                self.builder_reconcile.mark_done(workspace_id, &key);
                self.builder_reconcile.note(
                    workspace_id,
                    Some(Note {
                        state: BuilderState::Failed,
                        reason: error.to_string(),
                    }),
                );
                Ok(Outcome::Done)
            }
        }
    }

    async fn reconcile_run(
        &self,
        workspace_id: &str,
        snapshot: &Snapshot,
        producer: &MeshProducer,
        kind: &Theirs,
        change: &str,
    ) -> Result<Outcome> {
        let cancel = self.actor_signal(ACTOR);
        let root = snapshot.directory.canonicalize()?;
        let blobs = self.root.join("blobs");
        let (record, asset, entry) = (
            snapshot.record.clone(),
            snapshot.asset.clone(),
            snapshot.entry.clone(),
        );
        let region_dir = self
            .root
            .join("artifacts")
            .join(workspace_id)
            .join(format!("reconcile-regions-{}", tmp_name()));
        let loaded = {
            let (root, blobs, record, asset, entry, region_dir) = (
                root.clone(),
                blobs.clone(),
                record.clone(),
                asset.clone(),
                entry.clone(),
                region_dir.clone(),
            );
            blocking(move || {
                let base = find_base_bytes(&root, &blobs, &asset, &entry, &record);
                let ours = mesh_edit_store::find_bytes(&root, &blobs, &record.mesh_digest, &asset);
                let whole = ours.as_deref().and_then(mesh_bounds);
                let regions = whole
                    .as_ref()
                    .map(|whole| step_regions(&root, &blobs, &asset, &record, whole, &region_dir));
                // The file a re-export will replace as the source, for undo.
                let old_source = if record.builder_base.is_none() {
                    base.clone()
                } else {
                    mesh_edit_store::find_bytes(&root, &blobs, &record.source_digest, &asset)
                };
                Ok((base, ours, regions, old_source))
            })
            .await?
        };
        let (Some(base), Some(ours), Some(regions), old_source) = loaded else {
            let _ = tokio::fs::remove_dir_all(&region_dir).await;
            self.builder_reconcile.note(
                workspace_id,
                Some(Note {
                    state: BuilderState::BaseUnknown,
                    reason: "The builder export these edits are based on is no longer stored"
                        .into(),
                }),
            );
            return Ok(Outcome::Done);
        };
        let merged = self
            .merge_with_worker(
                workspace_id,
                &root,
                &entry,
                producer,
                kind,
                &base,
                &ours,
                &regions,
                cancel,
            )
            .await;
        let _ = tokio::fs::remove_dir_all(&region_dir).await;
        let merged = merged?;
        let status = merged.report["status"]
            .as_str()
            .unwrap_or("failed")
            .to_owned();
        let theirs_digest = bytes_hash(&merged.theirs);
        let base_digest = record.builder_base_digest().to_owned();
        let report = stored_report(&merged.report);
        let sources = {
            let (root, texts) = (root.clone(), merged.texts.clone());
            blocking(move || mesh_source::retain_texts(&root, &texts)).await?
        };
        self.builder_reconcile.note(workspace_id, None);
        let outcome = json!({"stl": entry, "status": status, "at_ms": now_ms(),
            "clusters_held": report["clusters"].as_array().map_or(0, |clusters| {
                clusters.iter().filter(|c| c["applied"] == false).count()}),
            "revision": Value::Null});
        let trigger = match kind {
            Theirs::Build => "builder_changed",
            Theirs::Disk => "re_exported",
        };
        let change_key = change.to_owned();
        let mut pending = json!({
            "status": "conflict",
            "reason": report["reason"],
            "clusters": report["clusters"],
            "steps": report["steps"],
            "transform": report["transform"],
            "theirs_digest": theirs_digest,
            "base_digest": base_digest,
            "sources": sources,
            "key": change_key,
            "trigger": trigger,
            "at_ms": now_ms(),
        });
        let retain = |bytes: Vec<u8>, digest: String| {
            let root = root.clone();
            async move {
                let _ =
                    blocking(move || portable::retain_mesh_source(&root, &digest, &bytes)).await;
            }
        };
        let finish = |revision: Option<String>| {
            let mut outcome = outcome.clone();
            outcome["revision"] = json!(revision);
            self.builder_reconcile.outcome(workspace_id, outcome);
        };
        // Everything reconciliation learns is written to the record, which
        // travels with the revision and is saved with the project. The producer
        // link in `.cadpad/mesh-sources.json` is only ever written by exports.
        let disk = matches!(kind, Theirs::Disk);
        let (mesh, advance, failed) = match status.as_str() {
            "unchanged" => (None, true, false),
            "absorbed" => (Some(merged.theirs.clone()), true, false),
            "merged" => match merged.output.clone() {
                Some(output) => (Some(output), true, false),
                None => {
                    return Err(Error::domain(
                        "INVALID_GEOMETRY",
                        "The merge reported a result but wrote no mesh",
                    ));
                }
            },
            "conflict" => (merged.output.clone(), merged.output.is_some(), false),
            _ => (None, false, true),
        };
        if status != "unchanged" || disk {
            // A re-export becomes the source file, so it is kept like one.
            retain(merged.theirs.clone(), theirs_digest.clone()).await;
        }
        if disk && let Some(previous) = old_source {
            retain(previous, record.source_digest.clone()).await;
        }
        let mesh = match mesh {
            Some(bytes) => Some(blocking(move || mesh_canonical::canonicalize(&bytes)).await?),
            None => None,
        };
        let mut operation = report.clone();
        operation["kind"] = json!(KIND);
        operation["trigger"] = json!(trigger);
        operation["theirs_digest"] = json!(theirs_digest);
        if disk {
            operation["new_source_digest"] = json!(theirs_digest);
            operation["previous_source_digest"] = json!(record.source_digest);
        }
        let operations = json!([operation]);
        let conflict = status == "conflict";
        if failed {
            pending["status"] = json!("failed");
            pending["reason"] = report["reason"].clone();
        }
        let advance_to = if status == "unchanged" {
            base_digest.clone()
        } else {
            theirs_digest.clone()
        };
        let rebased = theirs_digest.clone();
        let committed = self
            .commit_record_update(
                workspace_id,
                &snapshot.revision,
                &asset,
                mesh,
                move |record, new_digest| {
                    let input = record.mesh_digest.clone();
                    if disk && record.builder_base.is_none() {
                        // Keep the export the edits began from as the base.
                        record.builder_base = Some(record.source_digest.clone());
                    }
                    if new_digest.is_some() || disk {
                        let output = new_digest.unwrap_or(&input).to_owned();
                        record.push_step(KIND, operations, &input, &output);
                    }
                    if disk {
                        record.source_digest = rebased;
                    }
                    if advance {
                        record.builder_base = Some(advance_to);
                        record.builder_sources = sources;
                    }
                    record.pending_builder_change = (conflict || failed).then_some(pending);
                },
            )
            .await?;
        let Some(revision) = committed else {
            return Ok(Outcome::Superseded);
        };
        finish(Some(revision));
        Ok(Outcome::Done)
    }

    /// Spawn a scratch worker that holds `inputs` as its sources.
    async fn open_scratch(
        &self,
        workspace_id: &str,
        inputs: &Inputs,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Scratch> {
        let (admission, slot) = self.native_construction(cancel.clone()).await?;
        let run = self.materialize(workspace_id, &crate::id(), inputs).await?;
        let source = run.source.clone();
        let cache = self
            .root
            .join("artifacts")
            .join(workspace_id)
            .join(format!("reconcile-{}", tmp_name()));
        let worker = self
            .spawn_managed_worker(cache.clone(), run, admission, cancel)
            .await?;
        Ok(Scratch {
            worker,
            source,
            cache,
            _slot: slot,
        })
    }

    /// The project sources as the builder sees them now, with the export's
    /// generated entry adapter put back when it is not on disk.
    async fn theirs_inputs(&self, directory: &Path, producer: &MeshProducer) -> Result<Inputs> {
        let loaded = self.load_portable(directory.to_path_buf()).await?;
        let mut inputs = loaded.inputs;
        for key in inputs.mesh_edits.keys().cloned().collect::<Vec<_>>() {
            inputs.assets.remove(&key);
        }
        inputs.mesh_edits.clear();
        let texts = mesh_source::snapshot_sources(directory, producer).unwrap_or_default();
        let generated = |path: &String| {
            texts
                .get(path)
                .is_some_and(|text| portable::is_generated_entry(text))
        };
        let entry = producer
            .entry_point
            .clone()
            .filter(|path| inputs.files.contains_key(path) || generated(path))
            .or_else(|| {
                producer
                    .sources
                    .keys()
                    .find(|path| generated(path))
                    .cloned()
            })
            .or_else(|| {
                producer
                    .sources
                    .contains_key(&inputs.entry_point)
                    .then(|| inputs.entry_point.clone())
            })
            .ok_or_else(|| {
                Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "The entry point of this STL's builder is unknown; export it again",
                )
            })?;
        if generated(&entry)
            && let Some(text) = texts.get(&entry)
        {
            inputs.files.insert(entry.clone(), text.clone());
        }
        inputs.entry_point = entry;
        Ok(inputs)
    }

    /// Run one worker method that needs no loaded model in a scratch worker
    /// that holds no sources: write `files` into a scratch folder, call
    /// `method` with the params `params` builds from that folder, and return the
    /// worker's data with the bytes of the `outputs` it wrote there. The worker
    /// and its folder are removed afterwards.
    pub(crate) async fn scratch_call(
        &self,
        actor: &str,
        workspace_id: &str,
        method: &str,
        files: &[(&str, &[u8])],
        params: impl FnOnce(&Path) -> Value,
        outputs: &[&str],
    ) -> Result<(Value, Vec<Vec<u8>>)> {
        let cancel = self.actor_signal(actor);
        let mut scratch = self
            .open_scratch(workspace_id, &Inputs::default(), cancel.clone())
            .await?;
        let revision = format!("{method}-{}", tmp_name());
        let result = async {
            let folder = scratch.cache.join(method);
            tokio::fs::create_dir_all(&folder).await?;
            for (name, bytes) in files {
                tokio::fs::write(folder.join(name), bytes).await?;
            }
            let reply = scratch
                .worker
                .request(&revision, method, params(&folder), cancel)
                .await?;
            let mut written = Vec::new();
            for name in outputs {
                written.push(tokio::fs::read(folder.join(name)).await?);
            }
            Ok::<_, Error>((reply["data"].clone(), written))
        }
        .await;
        let cache = scratch.cache.clone();
        let _ = scratch.worker.stop().await;
        drop(scratch);
        let _ = tokio::fs::remove_dir_all(&cache).await;
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn merge_with_worker(
        &self,
        workspace_id: &str,
        root: &Path,
        entry: &str,
        producer: &MeshProducer,
        kind: &Theirs,
        base: &[u8],
        ours: &[u8],
        regions: &[StepRegion],
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Merged> {
        let inputs = match kind {
            Theirs::Build => self.theirs_inputs(root, producer).await?,
            Theirs::Disk => Inputs::default(),
        };
        let mut scratch = self
            .open_scratch(workspace_id, &inputs, cancel.clone())
            .await?;
        let revision = format!("reconcile-{}", tmp_name());
        let result = async {
            let (theirs, texts) = match kind {
                Theirs::Build => {
                    self.export_theirs(&mut scratch, &revision, &inputs, producer, cancel.clone())
                        .await?
                }
                Theirs::Disk => {
                    let bytes = tokio::fs::read(portable::checked_path(root, entry)?).await?;
                    let texts = mesh_source::snapshot_sources(root, producer).unwrap_or_default();
                    (bytes, texts)
                }
            };
            let (report, output) = native_reconcile_mesh(
                base,
                &theirs,
                ours,
                &regions,
                TOLERANCE_MM,
                MARGIN_MM,
            )?;
            Ok::<_, Error>(Merged {
                report,
                output,
                theirs,
                texts,
            })
        }
        .await;
        let cache = scratch.cache.clone();
        let _ = scratch.worker.stop().await;
        drop(scratch);
        let _ = tokio::fs::remove_dir_all(&cache).await;
        result
    }

    /// A fresh export of the producer's part from the current sources, through
    /// the worker's `build` and `export` (STL): what `export_stl` runs.
    async fn export_theirs(
        &self,
        scratch: &mut Scratch,
        revision: &str,
        inputs: &Inputs,
        producer: &MeshProducer,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<(Vec<u8>, BTreeMap<String, String>)> {
        let built = scratch
            .worker
            .request(
                revision,
                "build",
                json!({"source_root": scratch.source, "entry_point": inputs.entry_point,
                    "parameters": inputs.parameters, "annotations": inputs.annotations,
                    "expected_dependencies": inputs.dependencies, "generate_mesh": false}),
                cancel.clone(),
            )
            .await?;
        let model = &built["data"];
        let instance = pick_part(model, producer)?;
        let exported = scratch
            .worker
            .request(
                revision,
                "export",
                json!({"format": "STL", "pose_version": 0, "instance_id": instance}),
                cancel,
            )
            .await?;
        let handle = exported["data"]["handle"]
            .as_str()
            .filter(|handle| !handle.contains(['/', '\\']))
            .ok_or_else(|| Error::domain("INVALID_GEOMETRY", "The builder export has no file"))?;
        let bytes = tokio::fs::read(scratch.cache.join(handle)).await?;
        if exported["data"]["sha256"].as_str() != Some(bytes_hash(&bytes).as_str()) {
            return Err(Error::domain(
                "INVALID_GEOMETRY",
                "The builder export does not match its digest",
            ));
        }
        let texts = mesh_source::dependency_texts(&inputs.files, model);
        Ok((bytes, texts))
    }
}

/// Native 3-way regional STL merge (`base` -> `theirs` vs `ours`) without Python.
/// Non-overlapping edit steps are spliced into `theirs`; overlapping changes
/// return `pending_conflict` with cluster bounding boxes and conflicting step indices.
pub(crate) fn native_reconcile_mesh(
    base: &[u8],
    theirs: &[u8],
    ours: &[u8],
    regions: &[StepRegion],
    tolerance_mm: f64,
    margin_mm: f64,
) -> Result<(Value, Option<Vec<u8>>)> {
    let base_tris = mesh_canonical::triangles(base)?;
    let theirs_tris = mesh_canonical::triangles(theirs)?;
    let ours_tris = mesh_canonical::triangles(ours)?;
    let base_set: HashSet<Triangle> = base_tris.iter().copied().collect();
    let theirs_set: HashSet<Triangle> = theirs_tris.iter().copied().collect();

    let changed_theirs: Vec<Triangle> = base_tris
        .iter()
        .filter(|t| !theirs_set.contains(*t))
        .chain(theirs_tris.iter().filter(|t| !base_set.contains(*t)))
        .copied()
        .collect();

    let their_clusters: Vec<Aabb> = cluster_boxes(&changed_theirs)
        .into_iter()
        .map(|b| grow(&b, margin_mm))
        .collect();

    let centroid = |t: &Triangle| -> [f64; 3] {
        let f = |i: usize| f32::from_le_bytes(t[i * 4..i * 4 + 4].try_into().unwrap()) as f64;
        [
            (f(0) + f(3) + f(6)) / 3.0,
            (f(1) + f(4) + f(7)) / 3.0,
            (f(2) + f(5) + f(8)) / 3.0,
        ]
    };
    let in_boxes = |p: [f64; 3], boxes: &[Aabb], tol: f64| -> bool {
        boxes.iter().any(|b| {
            (0..3).all(|axis| p[axis] >= b[0][axis] - tol && p[axis] <= b[1][axis] + tol)
        })
    };

    let mut conflicts: Vec<usize> = Vec::new();
    let mut clusters_json = Vec::new();
    let mut non_conflicting_boxes: Vec<Aabb> = Vec::new();
    for region in regions {
        let hit = region
            .boxes
            .iter()
            .any(|rb| their_clusters.iter().any(|tb| overlaps(rb, tb)));
        if hit {
            conflicts.push(region.index);
        } else {
            non_conflicting_boxes.extend(region.boxes.iter().copied());
        }
        if let Some(first) = region.boxes.first() {
            let merged_box = region.boxes.iter().fold(*first, |acc, b| union(&acc, b));
            clusters_json.push(json!({
                "bounds": merged_box,
                "applied": !hit,
                "steps": [region.index],
            }));
        }
    }

    if !conflicts.is_empty() {
        return Ok((
            json!({
                "output_written": false,
                "status": "pending_conflict",
                "reason": "Builder changes overlap edited mesh regions",
                "clusters": clusters_json,
                "steps": conflicts,
                "transform": null,
            }),
            None,
        ));
    }

    let mut merged: Vec<Triangle> = theirs_tris
        .into_iter()
        .filter(|t| !(base_set.contains(t) && in_boxes(centroid(t), &non_conflicting_boxes, tolerance_mm)))
        .collect();
    for t in &ours_tris {
        if !base_set.contains(t) && in_boxes(centroid(t), &non_conflicting_boxes, tolerance_mm) {
            merged.push(*t);
        }
    }
    let out_bytes = mesh_canonical::from_triangles(merged)?;
    let status = if bytes_hash(&out_bytes) == bytes_hash(theirs) {
        "absorbed"
    } else {
        "merged"
    };
    Ok((
        json!({
            "output_written": true,
            "status": status,
            "reason": null,
            "clusters": clusters_json,
            "steps": [],
            "transform": null,
        }),
        Some(out_bytes),
    ))
}

/// The instance of the producer's part in a fresh build.
fn pick_part(model: &Value, producer: &MeshProducer) -> Result<String> {
    let parts = model["parts"].as_array().cloned().unwrap_or_default();
    let named: Vec<&Value> = parts
        .iter()
        .filter(|part| part["name"].as_str() == Some(producer.builder.as_str()))
        .collect();
    let chosen = match named.as_slice() {
        [one] => Some(*one),
        [] if parts.len() == 1 => parts.first(),
        [] => None,
        many => many
            .iter()
            .find(|part| {
                part["source"]["file"].as_str() == Some(producer.file.as_str())
                    && part["source"]["line"].as_u64() == Some(producer.line)
            })
            .copied(),
    };
    chosen
        .and_then(|part| part["instance_id"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| {
            Error::domain(
                "NOT_FOUND",
                format!(
                    "The builder no longer publishes the part {}",
                    producer.builder
                ),
            )
        })
}

// ---------------------------------------------------------------------------
// Commit

impl Core {
    /// Commit a revision of the open STL with an updated edit record, through
    /// the draft and build path every mesh edit uses. `mesh` replaces the STL
    /// bytes; `update` receives the record and the new mesh digest. `None` when
    /// the workspace is no longer at `expected` (nothing is committed).
    pub(crate) async fn commit_record_update(
        &self,
        workspace_id: &str,
        expected: &str,
        asset: &str,
        mesh: Option<Vec<u8>>,
        update: impl FnOnce(&mut MeshEditRecord, Option<&str>) + Send,
    ) -> Result<Option<String>> {
        let _memory = self.pin_workspace(workspace_id).await?;
        // Held only while the blob is stored and the draft persisted: the build
        // takes this lock itself, and a waiting writer would block it behind us.
        let publication = self.blob_publication.read().await;
        self.ensure_actor_active(ACTOR)?;
        let digest = match mesh {
            Some(bytes) => Some(self.store_asset_blob(bytes).await?),
            None => None,
        };
        let draft = {
            let mut workspaces = self.workspace(workspace_id).await?;
            let stored = &mut workspaces
                .get_mut(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?
                .stored;
            if stored.current != expected {
                return Ok(None);
            }
            let mut draft = Self::input_draft(
                stored.current_revision().inputs.clone(),
                &stored.current,
                ACTOR,
            );
            let mut record = draft.inputs.mesh_edits.remove(asset).ok_or_else(|| {
                Error::domain("UNSUPPORTED_OPERATION", "The open STL has no edit record")
            })?;
            update(&mut record, digest.as_deref());
            if let Some(digest) = &digest {
                draft.inputs.assets.insert(asset.to_owned(), digest.clone());
            }
            draft.inputs.mesh_edits.insert(asset.to_owned(), record);
            self.validate_asset_budget(&draft.inputs).await?;
            portable::validate_inputs(&draft.inputs)?;
            let mut next = stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            *stored = next;
            draft
        };
        drop(publication);
        let job = self.build(workspace_id, expected, &draft.id, ACTOR).await?;
        let job = self
            .wait_job(workspace_id, &job.id, COMMIT_WAIT, ACTOR)
            .await?;
        if job.state != crate::JobState::Succeeded {
            return Err(Error::domain(
                "BUILD_FAILED",
                format!(
                    "The merged mesh did not build (job {} ended {:?}): {}",
                    job.id, job.state, job.diagnostics
                ),
            ));
        }
        Ok(job.resulting_revision)
    }
}

// ---------------------------------------------------------------------------
// Resolution

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BuilderChoice {
    /// Replace the edited mesh with the builder's new export.
    UseBuilder,
    /// Keep the edited mesh as it is and stop asking about this builder change.
    KeepEdits,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResolveBuilderChange {
    pub workspace_id: String,
    pub choice: BuilderChoice,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct ResolvedBuilderChange {
    pub workspace_id: String,
    pub choice: BuilderChoice,
    /// The revision that holds the resolution.
    pub revision: String,
    pub builder_status: BuilderStatus,
}

impl Core {
    pub(crate) async fn resolve_builder_change(
        &self,
        actor: &str,
        args: ResolveBuilderChange,
    ) -> Result<ResolvedBuilderChange> {
        self.ensure_actor_active(actor)?;
        let workspace_id = args.workspace_id.clone();
        let snapshot = self
            .reconcile_snapshot(&workspace_id)
            .await?
            .ok_or_else(|| {
                Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "Open a standalone STL in a saved project to resolve a builder change",
                )
            })?;
        let pending = snapshot
            .record
            .pending_builder_change
            .clone()
            .filter(|pending| pending["status"] == "conflict")
            .ok_or_else(|| {
                Error::domain(
                    "INVALID_REQUEST",
                    "No builder change is waiting for a choice on this STL",
                )
            })?;
        let theirs_digest = pending["theirs_digest"]
            .as_str()
            .filter(|digest| portable::valid_hash(digest))
            .ok_or_else(|| Error::domain("INVALID_REQUEST", "The pending change has no export"))?
            .to_owned();
        let root = snapshot.directory.canonicalize()?;
        let blobs = self.root.join("blobs");
        let mesh = match args.choice {
            BuilderChoice::UseBuilder => {
                let (root, blobs, asset, digest) = (
                    root.clone(),
                    blobs.clone(),
                    snapshot.asset.clone(),
                    theirs_digest.clone(),
                );
                let bytes = blocking(move || {
                    let bytes = mesh_edit_store::find_bytes(&root, &blobs, &digest, &asset)
                        .ok_or_else(|| {
                            Error::domain(
                                "NOT_FOUND",
                                "The builder's export is no longer stored; wait for the next builder change",
                            )
                        })?;
                    mesh_canonical::canonicalize(&bytes)
                })
                .await?;
                Some(bytes)
            }
            BuilderChoice::KeepEdits => None,
        };
        let choice = args.choice;
        let resolution = match choice {
            BuilderChoice::UseBuilder => "use_builder",
            BuilderChoice::KeepEdits => "keep_edits",
        };
        let operations = json!([{
            "kind": KIND, "status": "resolved", "resolution": resolution,
            "theirs_digest": theirs_digest, "report": pending,
        }]);
        let update_digest = theirs_digest.clone();
        // The sources of the builder export that was decided on become the
        // record's, so the same change is not asked about again. Nothing is
        // written to the producer link; the record is the authority.
        let sources: BTreeMap<String, String> = pending["sources"]
            .as_object()
            .map(|sources| {
                sources
                    .iter()
                    .filter_map(|(path, hash)| Some((path.clone(), hash.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        let revision = self
            .commit_record_update(
                &workspace_id,
                &snapshot.revision,
                &snapshot.asset,
                mesh,
                move |record, new_digest| {
                    if let Some(new_digest) = new_digest {
                        let input = record.mesh_digest.clone();
                        record.push_step(KIND, operations, &input, new_digest);
                    }
                    record.builder_base = Some(update_digest);
                    record.builder_sources = sources;
                    record.pending_builder_change = None;
                },
            )
            .await?
            .ok_or_else(|| Error::domain("REVISION_CONFLICT", "The open STL changed; try again"))?;
        self.builder_reconcile.mark_done(&workspace_id, "resolved");
        self.builder_reconcile.note(&workspace_id, None);
        let status = {
            let workspaces = self.workspace(&workspace_id).await?;
            let stored = &workspaces[&workspace_id].stored;
            self.builder_status_of(
                &workspace_id,
                &stored.current_revision().inputs,
                stored.project_directory(),
            )
        };
        Ok(ResolvedBuilderChange {
            workspace_id,
            choice,
            revision,
            builder_status: status.unwrap_or_else(|| BuilderStatus::of(BuilderState::None)),
        })
    }

    /// Fields of a build reply about edited STLs of the same project that the
    /// build triggered reconciliation for.
    pub(crate) async fn reconcile_reply(
        &self,
        workspace_id: &str,
        built_after_ms: u64,
    ) -> Option<Value> {
        let candidates: Vec<String> = {
            let all = self.workspaces.lock().await;
            let directory = all
                .get(workspace_id)?
                .stored
                .project
                .as_ref()?
                .directory
                .clone();
            all.iter()
                .filter(|(_, ws)| {
                    ws.archived.is_none()
                        && ws
                            .stored
                            .project
                            .as_ref()
                            .is_some_and(|binding| binding.directory == directory)
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        let mut merged = Vec::new();
        let mut pending = false;
        for id in candidates {
            let Ok(Some(snapshot)) = self.reconcile_snapshot(&id).await else {
                continue;
            };
            if let Some(outcome) = self.builder_reconcile.outcome_of(&id)
                && outcome["at_ms"].as_u64().unwrap_or(0) >= built_after_ms
                && matches!(
                    outcome["status"].as_str(),
                    Some("merged" | "absorbed" | "conflict" | "failed")
                )
            {
                merged.push(json!({
                    "stl": outcome["stl"], "status": outcome["status"],
                    "revision": outcome["revision"], "clusters_held": outcome["clusters_held"],
                }));
                continue;
            }
            let waiting = matches!(
                detect(&snapshot.directory, &snapshot.entry, &snapshot.record),
                Detection::BuilderChanged { .. } | Detection::ReExported { .. }
            );
            pending |= waiting || self.builder_reconcile.is_running(&id);
        }
        if merged.is_empty() && !pending {
            return None;
        }
        Some(json!({"merged_into": merged, "reconcile_pending": pending}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh_source::record;

    fn tri(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> Triangle {
        let mut out = [0u8; 36];
        for (i, value) in a.iter().chain(&b).chain(&c).enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        out
    }

    /// A small flat patch of triangles around `at`.
    fn patch(at: [f32; 3]) -> Vec<Triangle> {
        let [x, y, z] = at;
        vec![
            tri([x, y, z], [x + 1.0, y, z], [x, y + 1.0, z]),
            tri([x + 1.0, y, z], [x + 1.0, y + 1.0, z], [x, y + 1.0, z]),
        ]
    }

    fn stl(triangles: Vec<Triangle>) -> Vec<u8> {
        mesh_canonical::from_triangles(triangles).unwrap()
    }

    fn base() -> Vec<Triangle> {
        let mut all = Vec::new();
        for i in 0..6 {
            all.extend(patch([i as f32 * 10.0, 0.0, 0.0]));
        }
        all
    }

    fn step(kind: &str, operations: Value, input: &[u8], output: &[u8]) -> MeshEditStep {
        let regions = crate::mesh_ops::features::regions_of_operations(&operations);
        MeshEditStep {
            kind: kind.into(),
            operations,
            input_digest: bytes_hash(input),
            output_digest: bytes_hash(output),
            at_ms: 1,
            delta: None,
            regions,
        }
    }

    #[test]
    fn two_separate_edits_give_two_boxes_and_a_transform_moves_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let blobs = root.join("blobs");
        std::fs::create_dir_all(root.join(".cadpad/mesh-edits")).unwrap();
        std::fs::create_dir_all(&blobs).unwrap();
        // Two edits far apart in one step: move one vertex of patch 0 and of patch 5.
        let before = stl(base());
        let mut edited = base();
        edited[0] = tri([0.0, 0.0, 0.5], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        edited[10] = tri([50.0, 0.0, 0.5], [51.0, 0.0, 0.0], [50.0, 1.0, 0.0]);
        let after = stl(edited);
        for bytes in [&before, &after] {
            std::fs::write(blobs.join(bytes_hash(bytes)), bytes).unwrap();
        }
        let first = step("mesh_edit", json!([{"kind": "x"}]), &before, &after);
        let mut record = MeshEditRecord::untouched(&bytes_hash(&before));
        record.steps.push(first.clone());
        record.mesh_digest = bytes_hash(&after);
        let whole = mesh_bounds(&after).unwrap();
        let scratch = root.join("regions");
        let regions = step_regions(root, &blobs, "part.stl", &record, &whole, &scratch);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].index, 0);
        let removed = regions[0].removed_path.as_ref().unwrap();
        let added = regions[0].added_path.as_ref().unwrap();
        assert_eq!(
            mesh_canonical::triangles(&std::fs::read(removed).unwrap())
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            mesh_canonical::triangles(&std::fs::read(added).unwrap())
                .unwrap()
                .len(),
            2
        );
        assert_eq!(regions[0].boxes.len(), 2, "{:?}", regions[0].boxes);
        let near_origin = regions[0].boxes.iter().find(|b| b[0][0] < 5.0).unwrap();
        assert!(near_origin[0][0] <= -0.2 && near_origin[1][0] >= 1.2);

        // A later transform moves the boxes by its recorded translation; the
        // transform itself is not an edit.
        let moved_bytes = {
            let mut moved = mesh_canonical::triangles(&after).unwrap();
            for triangle in &mut moved {
                for axis in [0usize, 3, 6] {
                    let at = axis * 4;
                    let x = f32::from_le_bytes(triangle[at..at + 4].try_into().unwrap()) + 100.0;
                    triangle[at..at + 4].copy_from_slice(&x.to_le_bytes());
                }
            }
            stl(moved)
        };
        record.steps.push(step(
            "transform_mesh",
            json!([{"kind": "transform_mesh", "translate": [100.0, 0.0, 0.0]}]),
            &after,
            &moved_bytes,
        ));
        record.mesh_digest = bytes_hash(&moved_bytes);
        let whole = mesh_bounds(&moved_bytes).unwrap();
        let regions = step_regions(root, &blobs, "part.stl", &record, &whole, &scratch);
        assert_eq!(regions.len(), 1);
        let shifted = regions[0].boxes.iter().find(|b| b[0][0] < 105.0).unwrap();
        assert!(shifted[0][0] > 99.0 && shifted[1][0] < 103.0, "{shifted:?}");
        // The written triangles are in the moved coordinates too.
        let removed = std::fs::read(regions[0].removed_path.as_ref().unwrap()).unwrap();
        assert!(mesh_bounds(&removed).unwrap()[0][0] > 99.0);

        // A transform whose parameters were not recorded falls back to the
        // whole mesh, which is the conservative reading.
        record.steps[1].operations = json!([{"kind": "transform_mesh"}]);
        let regions = step_regions(root, &blobs, "part.stl", &record, &whole, &scratch);
        assert!(regions[0].removed_path.is_none() && regions[0].added_path.is_none());
        assert_eq!(regions[0].boxes.len(), 1);
        assert!(regions[0].boxes[0][0][0] <= whole[0][0] - 0.2);
    }

    #[test]
    fn a_step_without_delta_or_bytes_covers_the_whole_mesh() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = dir.path().join("blobs");
        std::fs::create_dir_all(&blobs).unwrap();
        let a = stl(base());
        let mut record = MeshEditRecord::untouched(&bytes_hash(&a));
        record.steps.push(MeshEditStep {
            kind: "legacy".into(),
            operations: json!([]),
            input_digest: "a".repeat(64),
            output_digest: "b".repeat(64),
            at_ms: 0,
            delta: None,
            regions: Vec::new(),
        });
        let whole = mesh_bounds(&a).unwrap();
        let scratch = dir.path().join("regions");
        let regions = step_regions(dir.path(), &blobs, "part.stl", &record, &whole, &scratch);
        assert!(regions[0].removed_path.is_none() && regions[0].added_path.is_none());
        assert_eq!(regions[0].boxes, vec![grow(&whole, GROW_MM)]);
    }

    fn producer(dir: &Path, entry: &str, source: &str, digest: Option<&str>) -> MeshProducer {
        std::fs::write(dir.join("builder.py"), source).unwrap();
        let hash = bytes_hash(b"BUILT = 1\n");
        let producer = MeshProducer {
            file: "builder.py".into(),
            line: 3,
            builder: "part".into(),
            sources: BTreeMap::from([("builder.py".into(), hash)]),
            stl_digest: digest.map(str::to_owned),
            exported_at_ms: Some(1),
            entry_point: None,
        };
        record(dir, entry, &producer).unwrap();
        producer
    }

    fn edited_record(source: &[u8]) -> MeshEditRecord {
        let mut record = MeshEditRecord::untouched(&bytes_hash(source));
        record.mesh_digest = "c".repeat(64);
        record
    }

    #[test]
    fn t1_needs_changed_sources_and_a_matching_base() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let exported = stl(base());
        std::fs::write(root.join("part.stl"), &exported).unwrap();
        let digest = bytes_hash(&exported);
        let record = edited_record(&exported);

        // Sources unchanged: nothing to do.
        producer(root, "part.stl", "BUILT = 1\n", Some(&digest));
        assert_eq!(detect(root, "part.stl", &record), Detection::InSync);
        // Sources changed and the base matches: T1.
        producer(root, "part.stl", "BUILT = 2\n", Some(&digest));
        assert!(matches!(
            detect(root, "part.stl", &record),
            Detection::BuilderChanged { changed, .. } if changed == ["builder.py"]
        ));
        // Sources changed but the producer records another export: base unknown.
        producer(root, "part.stl", "BUILT = 2\n", Some(&"d".repeat(64)));
        assert!(matches!(
            detect(root, "part.stl", &record),
            Detection::BaseUnknown { .. }
        ));
        // A builder base that the producer matches makes T1 fire against it.
        let mut moved = record.clone();
        moved.builder_base = Some("d".repeat(64));
        assert!(matches!(
            detect(root, "part.stl", &moved),
            Detection::BuilderChanged { .. }
        ));
        // No digest recorded (an export from before stage 2): no link.
        producer(root, "part.stl", "BUILT = 2\n", None);
        assert_eq!(detect(root, "part.stl", &record), Detection::NoProducer);
        assert_eq!(detect(root, "other.stl", &record), Detection::NoProducer);
    }

    #[test]
    fn t2_needs_the_disk_digest_to_be_the_producers_export() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let exported = stl(base());
        let record = edited_record(&exported);
        let mut again = base();
        again.extend(patch([90.0, 0.0, 0.0]));
        let reexport = stl(again);
        let reexport_digest = bytes_hash(&reexport);

        // The file changed to the producer's new export: T2.
        std::fs::write(root.join("part.stl"), &reexport).unwrap();
        producer(root, "part.stl", "BUILT = 1\n", Some(&reexport_digest));
        assert!(matches!(
            detect(root, "part.stl", &record),
            Detection::ReExported { theirs_digest, .. } if theirs_digest == reexport_digest
        ));
        assert!(accepts_disk_change(
            root,
            "part.stl",
            &record,
            Some(&reexport_digest)
        ));
        // The file changed to something Cadpad did not export: no T2, and the
        // existing source conflict applies.
        let foreign = bytes_hash(b"someone else");
        std::fs::write(root.join("part.stl"), b"someone else").unwrap();
        assert!(!accepts_disk_change(
            root,
            "part.stl",
            &record,
            Some(&foreign)
        ));
        assert!(!matches!(
            detect(root, "part.stl", &record),
            Detection::ReExported { .. }
        ));
        assert!(!accepts_disk_change(root, "part.stl", &record, None));
    }

    #[test]
    fn the_record_decides_after_a_merge_even_when_the_producer_link_is_old() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let exported = stl(base());
        std::fs::write(root.join("part.stl"), &exported).unwrap();
        let digest = bytes_hash(&exported);
        // The link still describes the first export (BUILT = 1) while the
        // builder is at BUILT = 2, which an earlier merge already took in.
        producer(root, "part.stl", "BUILT = 2\n", Some(&digest));
        let mut record = edited_record(&exported);
        assert!(matches!(
            detect(root, "part.stl", &record),
            Detection::BuilderChanged { .. }
        ));
        record.builder_base = Some("d".repeat(64));
        record.builder_sources =
            BTreeMap::from([("builder.py".to_owned(), bytes_hash(b"BUILT = 2\n"))]);
        assert_eq!(detect(root, "part.stl", &record), Detection::InSync);
        // A later builder change is measured against the record's sources.
        std::fs::write(root.join("builder.py"), "BUILT = 3\n").unwrap();
        assert!(matches!(
            detect(root, "part.stl", &record),
            Detection::BuilderChanged { producer, .. }
                if producer.sources == record.builder_sources
        ));
    }

    #[test]
    fn a_rebased_source_chains_and_keeps_the_source_it_replaced() {
        let hex = |c: &str| c.repeat(64);
        let step = |kind: &str, operations: Value, input: &str, output: &str| {
            let regions = crate::mesh_ops::features::regions_of_operations(&operations);
            MeshEditStep {
                kind: kind.into(),
                operations,
                input_digest: input.into(),
                output_digest: output.into(),
                at_ms: 1,
                delta: None,
                regions,
            }
        };
        let mut record = MeshEditRecord::untouched(&hex("a"));
        record.mesh_digest = hex("b");
        record.steps = vec![
            step("mesh_edit", json!([]), &hex("a"), &hex("b")),
            step(
                KIND,
                json!([{"kind": KIND, "new_source_digest": hex("c"),
                    "previous_source_digest": hex("a")}]),
                &hex("b"),
                &hex("b"),
            ),
        ];
        assert!(!record.steps_chain(), "the source was not rebased yet");
        record.source_digest = hex("c");
        assert!(record.steps_chain());
        assert!(
            record
                .retained_source_digests()
                .contains(&hex("a").as_str())
        );
    }

    #[test]
    fn pruning_keeps_the_builder_base_and_a_pending_export() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let blobs = root.join("blobs");
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::create_dir_all(root.join(".cadpad/mesh-edits")).unwrap();
        let nudged = {
            let mut triangles = base();
            triangles[0] = tri([0.0, 0.0, 3.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
            stl(triangles)
        };
        let (mesh, base, theirs, stray) = (
            stl(base()),
            stl(patch([0.0, 0.0, 1.0])),
            stl(patch([0.0, 0.0, 2.0])),
            nudged,
        );
        for bytes in [&mesh, &base, &theirs, &stray] {
            std::fs::write(
                root.join(portable::edited_mesh_path(&bytes_hash(bytes))),
                bytes,
            )
            .unwrap();
            std::fs::write(blobs.join(bytes_hash(bytes)), bytes).unwrap();
        }
        let mut record = MeshEditRecord::untouched(&bytes_hash(&mesh));
        record.builder_base = Some(bytes_hash(&base));
        record.pending_builder_change = Some(json!({
            "status": "conflict", "theirs_digest": bytes_hash(&theirs)}));
        let edits = BTreeMap::from([("part.stl".to_owned(), record.clone())]);
        assert!(
            record
                .retained_source_digests()
                .contains(&bytes_hash(&base).as_str())
        );
        crate::mesh_edit_store::prune(root, &blobs, &edits);
        let kept = |bytes: &Vec<u8>| {
            root.join(portable::edited_mesh_path(&bytes_hash(bytes)))
                .is_file()
        };
        assert!(kept(&mesh) && kept(&base) && kept(&theirs));
        assert!(!kept(&stray), "an unreferenced copy is still pruned");
    }

    #[test]
    fn a_record_with_builder_fields_round_trips_and_validates() {
        let digest = "e".repeat(64);
        let mut record = MeshEditRecord::untouched(&digest);
        record.builder_base = Some("f".repeat(64));
        record.pending_builder_change = Some(json!({"status": "failed", "reason": "x"}));
        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(value["builder_base"], "f".repeat(64));
        let back: MeshEditRecord = serde_json::from_value(value).unwrap();
        assert_eq!(back, record);
        // Older records have neither field.
        let plain = serde_json::to_value(MeshEditRecord::untouched(&digest)).unwrap();
        assert!(plain.get("builder_base").is_none());
        assert!(plain.get("pending_builder_change").is_none());
    }

    #[test]
    fn clusters_merge_by_shared_vertices_and_proximity() {
        let mut triangles = patch([0.0, 0.0, 0.0]);
        triangles.extend(patch([1.1, 0.0, 0.0]));
        // Two patches 0.1 mm apart: grown by 0.3 each they overlap.
        assert_eq!(cluster_boxes(&triangles).len(), 1);
        triangles.extend(patch([40.0, 0.0, 0.0]));
        assert_eq!(cluster_boxes(&triangles).len(), 2);
        assert!(cluster_boxes(&[]).is_empty());
    }

    #[test]
    fn native_reconcile_merges_disjoint_regions_and_flags_conflicts() {
        let base_tris = patch([0.0, 0.0, 0.0]);
        let mut theirs_tris = base_tris.clone();
        theirs_tris.extend(patch([50.0, 0.0, 0.0]));
        let mut ours_tris = base_tris.clone();
        ours_tris.extend(patch([0.0, 50.0, 0.0]));

        let base = mesh_canonical::from_triangles(base_tris).unwrap();
        let theirs = mesh_canonical::from_triangles(theirs_tris).unwrap();
        let ours = mesh_canonical::from_triangles(ours_tris).unwrap();

        let regions = vec![StepRegion {
            index: 0,
            boxes: cluster_boxes(&patch([0.0, 50.0, 0.0])),
            removed_path: None,
            added_path: None,
        }];
        let (report, out) =
            native_reconcile_mesh(&base, &theirs, &ours, &regions, TOLERANCE_MM, MARGIN_MM)
                .unwrap();
        assert_eq!(report["output_written"], true);
        assert_eq!(report["status"], "merged");
        let merged_tris = mesh_canonical::triangles(&out.unwrap()).unwrap();
        // Both the builder's [50,0,0] patch and our [0,50,0] patch are preserved.
        assert_eq!(merged_tris.len(), 6);

        // Overlapping change at [50,0,0] triggers pending_conflict.
        let conflict_regions = vec![StepRegion {
            index: 0,
            boxes: cluster_boxes(&patch([50.0, 0.0, 0.0])),
            removed_path: None,
            added_path: None,
        }];
        let (conflict_report, conflict_out) = native_reconcile_mesh(
            &base,
            &theirs,
            &ours,
            &conflict_regions,
            TOLERANCE_MM,
            MARGIN_MM,
        )
        .unwrap();
        assert_eq!(conflict_report["output_written"], false);
        assert_eq!(conflict_report["status"], "pending_conflict");
        assert!(conflict_out.is_none());
    }
}
