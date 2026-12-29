//! Plan evaluation, publication, inspection, reference resolution and export
//! for the Stage 1 box vertical slice.
use crate::part_cache::PartCache;
use crate::booleans::BooleanBoxShape;
use crate::features::{FeatureBoxKind, FeatureBoxShape};
use crate::geometry::{
    Axis, Bounds, BoxShape, ConeShape, CylinderShape, CylinderWithHoleShape, HoleSpec,
    HoledBoxShape, Mat3, Pose, Shape, SphereShape, TOL_MM, add, build_mesh_data,
    display_policy_for, distance, dot, normalize, scale, segment_plane_intersection, sha256_hex,
    export_triangles, sha256_hex_str, stl_binary, sub, validate_deflection, world_triangles,
};
use crate::mesh::{LocalMesh, build_local_mesh, edge_polyline, place_mesh};
use crate::profile::{ExtrudeShape, Profile, ProfileSegment, RevolveShape};
use crate::shell::{ShellBoxShape, ShellPrismBaseKind, ShellPrismShape};
use crate::sweep_loft::{
    HelixSweepShape, LoftProfileSection, LoftShape, SweepCylinder, SweepPiece, SweepShape,
    TorusArc,
};
use crate::thread::{HelixGroove, ThreadedCylinderShape};
use crate::{FINGERPRINT_FORMAT, MESH_FORMAT, PRODUCER, WorkerError};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

const MAX_CACHED_SOLIDS: usize = 64;
const MAX_MESH_BUFFER_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
struct CachedSolid {
    shape: Shape,
    last_used: u64,
}

/// True when the open interiors of two bounding boxes intersect; faces that
/// merely touch do not count.
fn bounds_interiors_overlap(a: &crate::geometry::Bounds, b: &crate::geometry::Bounds) -> bool {
    (0..3).all(|axis| a.min[axis] < b.max[axis] - 1.0e-9 && b.min[axis] < a.max[axis] - 1.0e-9)
}

/// Add `added` to `existing`. A compound of separate solids is only correct
/// while its solids do not overlap (its volume, area and mass are sums over
/// children), so an added solid whose bounds reach into any existing solid is
/// fused exactly by the B-rep kernel. Disjoint or face-touching solids, and
/// any fuse the kernel cannot perform, accumulate as before.
fn add_or_fuse(existing: &Shape, added: Shape, feature_id: &str) -> Shape {
    let added_bounds = added.bounds();
    let overlaps = match existing {
        Shape::Compound(compound) => compound
            .shapes
            .iter()
            .any(|child| bounds_interiors_overlap(&child.bounds(), &added_bounds)),
        other => bounds_interiors_overlap(&other.bounds(), &added_bounds),
    };
    if overlaps
        && let Ok(fused) = crate::brep::brep_boolean(
            existing,
            &added,
            cadpad_kernel::boolean::BooleanOp::Fuse,
            feature_id,
        )
    {
        return fused;
    }
    crate::compound::CompoundShape::accumulate_add(existing.clone(), added)
}

fn shape_metadata_matches(fresh: &Shape, cached: &Shape) -> bool {
    fresh.kind() == cached.kind()
        && fresh.feature_id() == cached.feature_id()
        && fresh.face_count() == cached.face_count()
        && fresh.edge_count() == cached.edge_count()
        && fresh.solid_count() == cached.solid_count()
        && fresh.feature_roles() == cached.feature_roles()
        && format!("{fresh:?}") == format!("{cached:?}")
}

fn looks_like_uuid(value: &str) -> bool {
    if value.len() != 36 {
        return false;
    }
    value.bytes().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

fn solid_cache_directory(params: &Value) -> Option<PathBuf> {
    let path = params.get("solid_cache").and_then(Value::as_str)?;
    if path.is_empty() {
        return None;
    }
    let path = PathBuf::from(path);
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(looks_like_uuid)
        && path
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|name| name.to_str())
            == Some("shape-cache")
        && let Some(parent) = path.parent()
    {
        return Some(parent.to_path_buf());
    }
    Some(path)
}

fn valid_fingerprint_key(fingerprint: &str) -> bool {
    fingerprint.len() == 64
        && fingerprint
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
}

fn disk_solid_path(directory: &Path, fingerprint: &str) -> Option<PathBuf> {
    valid_fingerprint_key(fingerprint).then(|| directory.join(format!("{fingerprint}.json")))
}
fn disk_solid_blob_path(directory: &Path, fingerprint: &str) -> Option<PathBuf> {
    valid_fingerprint_key(fingerprint).then(|| directory.join(format!("{fingerprint}.brep")))
}

fn disk_solid_cached(directory: &Path, fingerprint: &str) -> bool {
    let Some(path) = disk_solid_path(directory, fingerprint) else {
        return false;
    };
    let Some(blob) = disk_solid_blob_path(directory, fingerprint) else {
        return false;
    };
    let Ok(blob_bytes) = std::fs::read(&blob) else {
        return false;
    };
    if blob_bytes.starts_with(&cadpad_kernel::save_format::MAGIC) {
        let Ok(save) = cadpad_kernel::save_format::decode(&blob_bytes) else {
            return false;
        };
        if save.producer_id != PRODUCER {
            return false;
        }
    } else if blob_bytes != b"cadpad-candidate-shape\n" {
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let Ok(meta) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    meta.get("fingerprint").and_then(Value::as_str) == Some(fingerprint)
        && meta.get("producer").and_then(Value::as_str) == Some(PRODUCER)
        && meta.get("format").and_then(Value::as_str) == Some(FINGERPRINT_FORMAT)
}

/// True when converting the shape to a B-rep runs helical booleans.
fn has_analytic_thread(shape: &Shape) -> bool {
    match shape {
        Shape::ThreadedCylinder(_) => true,
        Shape::Transformed(transform) => has_analytic_thread(&transform.inner),
        Shape::Compound(compound) => compound.shapes.iter().any(has_analytic_thread),
        _ => false,
    }
}

fn write_disk_solid(directory: &Path, fingerprint: &str, shape: &Shape) {
    let Some(path) = disk_solid_path(directory, fingerprint) else {
        return;
    };
    let Some(blob) = disk_solid_blob_path(directory, fingerprint) else {
        return;
    };
    if std::fs::create_dir_all(directory).is_err() {
        return;
    }
    // The stored B-rep is optional; converting a thread for it alone would
    // cost far more than building the part.
    let cpdb_bytes = (!has_analytic_thread(shape))
        .then(|| crate::cpdb::encode_shape_cpdb(shape))
        .flatten();
    let meta = json!({
        "fingerprint": fingerprint,
        "producer": PRODUCER,
        "format": FINGERPRINT_FORMAT,
        "cpdb": cpdb_bytes.is_some(),
    });
    let temporary = directory.join(format!(
        ".candidate-solid-{}.{}.{}.tmp",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed),
        fingerprint
    ));
    if std::fs::write(&temporary, meta.to_string())
        .and_then(|()| cadpad_core::platform::rename(&temporary, &path))
        .is_err()
    {
        let _ = std::fs::remove_file(&temporary);
        return;
    }
    let blob_temporary = directory.join(format!(
        ".candidate-solid-{}.{}.{}.brep.tmp",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed),
        fingerprint
    ));
    let payload: &[u8] = cpdb_bytes
        .as_deref()
        .unwrap_or(b"cadpad-candidate-shape\n");
    if std::fs::write(&blob_temporary, payload)
        .and_then(|()| cadpad_core::platform::rename(&blob_temporary, &blob))
        .is_err()
    {
        let _ = std::fs::remove_file(&blob_temporary);
    }
}

fn matrix3_json(matrix: Mat3) -> Value {
    let m = matrix.0;
    json!([
        m[0][0], m[0][1], m[0][2], m[1][0], m[1][1], m[1][2], m[2][0], m[2][1],
        m[2][2]
    ])
}

fn parse_matrix3(value: &Value) -> Option<Mat3> {
    let items = value.as_array()?;
    if items.len() != 9 {
        return None;
    }
    let mut values = [0.0; 9];
    for (index, item) in items.iter().enumerate() {
        values[index] = item.as_f64().filter(|number| number.is_finite())?;
    }
    Some(Mat3([
        [values[0], values[1], values[2]],
        [values[3], values[4], values[5]],
        [values[6], values[7], values[8]],
    ]))
}

fn near_identity_matrix3(matrix: Mat3) -> bool {
    matrix.0.iter().enumerate().all(|(row, values)| {
        values.iter().enumerate().all(|(column, value)| {
            let expected = if row == column { 1.0 } else { 0.0 };
            (value - expected).abs() <= 1.0e-9
        })
    })
}

fn read_checked_buffer(cache: &Path, descriptor: &Value) -> Option<Vec<u8>> {
    let object = descriptor.as_object()?;
    let handle = object.get("handle")?.as_str()?;
    let sha = object.get("sha256")?.as_str()?;
    let bytes = object.get("bytes")?.as_u64()?;
    if handle != format!("{sha}.bin")
        || handle.contains('/')
        || handle.contains("..")
        || bytes > MAX_MESH_BUFFER_BYTES
    {
        return None;
    }
    let data = std::fs::read(cache.join(handle)).ok()?;
    if data.len() as u64 != bytes || sha256_hex(&data) != sha {
        return None;
    }
    Some(data)
}

fn transform_vec3_buffer(
    cache: &Path,
    descriptor: &Value,
    delta: Mat3,
    normals: bool,
) -> Option<Value> {
    let data = read_checked_buffer(cache, descriptor)?;
    if data.len() % 12 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(12) {
        let point = [
            f32::from_le_bytes(chunk[0..4].try_into().ok()?) as f64,
            f32::from_le_bytes(chunk[4..8].try_into().ok()?) as f64,
            f32::from_le_bytes(chunk[8..12].try_into().ok()?) as f64,
        ];
        let mut moved = delta.mul_vec(point);
        if normals {
            let length =
                (moved[0] * moved[0] + moved[1] * moved[1] + moved[2] * moved[2]).sqrt();
            if length > 0.0 && length.is_finite() {
                moved = [moved[0] / length, moved[1] / length, moved[2] / length];
            } else {
                moved = [0.0, 0.0, 1.0];
            }
        }
        for value in moved {
            out.extend_from_slice(&(value as f32).to_le_bytes());
        }
    }
    write_buffer(cache, &out).ok()
}

fn flip_triangles_buffer(cache: &Path, descriptor: &Value) -> Option<Value> {
    let mut data = read_checked_buffer(cache, descriptor)?;
    if data.len() % 12 != 0 {
        return None;
    }
    for triangle in data.chunks_exact_mut(12) {
        let mut second = [0u8; 4];
        let mut third = [0u8; 4];
        second.copy_from_slice(&triangle[4..8]);
        third.copy_from_slice(&triangle[8..12]);
        triangle[4..8].copy_from_slice(&third);
        triangle[8..12].copy_from_slice(&second);
    }
    write_buffer(cache, &data).ok()
}

fn transform_mesh_for_pose(
    cache: &Path,
    mesh: &Value,
    delta: Mat3,
    target_frame: &Value,
    deflection: f64,
) -> Option<Value> {
    let buffers = mesh.get("buffers")?.as_object()?;
    if buffers.is_empty() {
        return None;
    }
    let flip = delta.det() < 0.0;
    let mut next_buffers = Map::new();
    for (key, descriptor) in buffers {
        let next = match key.as_str() {
            "vertices" | "edges" | "obj_vertices" => {
                transform_vec3_buffer(cache, descriptor, delta, false)?
            }
            "normals" => transform_vec3_buffer(cache, descriptor, delta, true)?,
            "triangles" => {
                if flip {
                    flip_triangles_buffer(cache, descriptor)?
                } else {
                    descriptor.clone()
                }
            }
            "triangles_per_face" | "segments_per_edge" | "face_types" | "edge_types" => {
                descriptor.clone()
            }
            _ => return None,
        };
        next_buffers.insert(key.clone(), next);
    }
    for required in ["vertices", "normals", "triangles", "triangles_per_face"] {
        if !next_buffers.contains_key(required) {
            return None;
        }
    }
    let mut out = mesh.clone();
    out["buffers"] = Value::Object(next_buffers);
    out["format"] = json!(MESH_FORMAT);
    out["cache_policy"] = json!(display_policy_for(deflection));
    out["tolerance_mm"] = json!(deflection);
    out["mesh_frame"] = target_frame.clone();
    Some(out)
}

pub struct Outcome {
    pub result: Value,
    pub logs: String,
    pub display_cache_policy: Option<String>,
}

impl Outcome {
    pub fn plain(result: Value) -> Self {
        Self {
            result,
            logs: String::new(),
            display_cache_policy: None,
        }
    }
}

#[derive(Clone, Debug)]
struct PartDef {
    id: String,
    name: String,
    plan_part: Value,
    shape: Shape,
    step_imports: Value,
}

/// The occurrence called `instance_id`. Its own name wins over IDs and over
/// the name of a part that other occurrences share.
fn find_instance<'a>(
    model: &'a BuiltModel,
    instance_id: &str,
) -> Result<&'a BuiltOccurrence, WorkerError> {
    model
        .occurrences
        .iter()
        .find(|occurrence| occurrence.name == instance_id)
        .or_else(|| {
            model.occurrences.iter().find(|occurrence| {
                occurrence.occurrence_id == instance_id
                    || occurrence.plan_part_id == instance_id
                    || occurrence.plan_part_name == instance_id
            })
        })
        .ok_or_else(|| WorkerError::simple(format!("Unknown instance {instance_id}")))
}

fn measure_parts(
    a: &BuiltOccurrence,
    b: &BuiltOccurrence,
    poses: Option<&Value>,
) -> Result<crate::clearance::PairMeasure, WorkerError> {
    use crate::clearance::{Placed, measure_pair, requested_pose};
    measure_pair(
        &Placed::new(a, requested_pose(a, poses)?)?,
        &Placed::new(b, requested_pose(b, poses)?)?,
    )
}

/// Distance and shared volume of each named instance pair at one pose.
fn inspect_pairs(
    model: &BuiltModel,
    pairs: &Value,
    poses: Option<&Value>,
    revision: &str,
    pose_version: u64,
) -> Result<Value, WorkerError> {
    use crate::clearance::{DISTANCE_TOLERANCE_MM, Placed, measure_pair, requested_pose};
    let pairs: Vec<[String; 2]> = serde_json::from_value(pairs.clone())
        .map_err(|_| WorkerError::simple("Interference pairs must be [name, name] arrays"))?;
    // Prepare each instance once: one part is often checked against several.
    let mut placed = BTreeMap::new();
    for name in pairs.iter().flatten() {
        if !placed.contains_key(name) {
            let occurrence = find_instance(model, name)?;
            let pose = requested_pose(occurrence, poses)?;
            placed.insert(name.clone(), Placed::new(occurrence, pose)?);
        }
    }
    let mut results = Vec::with_capacity(pairs.len());
    for [a, b] in &pairs {
        let measured = measure_pair(&placed[a], &placed[b])?;
        results.push(json!({
            "instances": [a, b],
            "distance_mm": measured.distance,
            "intersection_volume_mm3": measured.volume,
            "interfering": measured.interfering,
        }));
    }
    Ok(json!({
        "pairs": results,
        "kernel_tolerance_mm": TOL_MM,
        "distance_tolerance_mm": DISTANCE_TOLERANCE_MM,
        "revision": revision,
        "pose_version": pose_version,
        "accuracy": "exact",
        "units": "mm",
    }))
}

#[derive(Clone, Debug)]
pub struct BuiltOccurrence {
    pub occurrence_id: String,
    pub name: String,
    pub plan_part_id: String,
    pub plan_part_name: String,
    pub parent: Option<String>,
    pub shape: Shape,
    pub rotation: Mat3,
    pub pose: Pose,
    pub visible: bool,
    pub part: Value,
}

pub struct BuiltModel {
    pub revision: String,
    pub result: Value,
    pub occurrences: Vec<BuiltOccurrence>,
}

struct BooleanValidationGuard(bool);

impl Drop for BooleanValidationGuard {
    fn drop(&mut self) {
        cadpad_kernel::boolean::set_boolean_validation_enabled(self.0);
    }
}

fn validate_brep(brep: &crate::brep::BrepShape) -> Result<(), WorkerError> {
    cadpad_kernel::boolean::validate_boolean_result(&brep.topology, brep.root)
        .map_err(|error| {
            WorkerError::new(
                "BUILD_FAILED",
                format!(
                    "Feature `{}` final B-rep validation failed: {error}",
                    brep.feature_id
                ),
            )
            .feature(&brep.feature_id)
        })
}

fn validate_published_shape(shape: &Shape) -> Result<(), WorkerError> {
    match shape {
        Shape::Brep(brep) => validate_brep(brep),
        Shape::Compound(compound) => {
            for child in &compound.shapes {
                validate_published_shape(child)?;
            }
            Ok(())
        }
        Shape::Transformed(transformed) => validate_published_shape(&transformed.inner),
        _ => Ok(()),
    }
}

#[derive(Default)]
struct BuildProfile {
    feature_ns: u128,
    conversion_ns: u128,
    final_validation_ns: u128,
    fingerprint_ns: u128,
    mass_properties_ns: u128,
    tessellation_ns: u128,
    publication_ns: u128,
}

impl BuildProfile {
    fn add(&mut self, other: &Self) {
        self.feature_ns += other.feature_ns;
        self.conversion_ns += other.conversion_ns;
        self.final_validation_ns += other.final_validation_ns;
        self.fingerprint_ns += other.fingerprint_ns;
        self.mass_properties_ns += other.mass_properties_ns;
        self.tessellation_ns += other.tessellation_ns;
        self.publication_ns += other.publication_ns;
    }
}

pub struct WorkerState {
    pub cache: PathBuf,
    pub generation: String,
    pub model: Option<BuiltModel>,
    export_sequence: u64,
    solid_cache: BTreeMap<String, CachedSolid>,
    solid_cache_sequence: u64,
}

impl WorkerState {
    pub fn new(cache: PathBuf, generation: String) -> Self {
        Self {
            cache,
            generation,
            model: None,
            export_sequence: 0,
            solid_cache: BTreeMap::new(),
            solid_cache_sequence: 0,
        }
    }

    fn remember_solid(&mut self, fingerprint: String, shape: Shape) {
        self.solid_cache_sequence += 1;
        if !self.solid_cache.contains_key(&fingerprint)
            && self.solid_cache.len() >= MAX_CACHED_SOLIDS
            && let Some(oldest) = self
                .solid_cache
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
        {
            self.solid_cache.remove(&oldest);
        }
        self.solid_cache.insert(
            fingerprint,
            CachedSolid {
                shape,
                last_used: self.solid_cache_sequence,
            },
        );
    }

    pub fn dispatch(
        &mut self,
        method: &str,
        params: &Value,
        revision: &str,
    ) -> Result<Outcome, WorkerError> {
        match method {
            "build" => self.build(params, revision),
            "remesh" => self.remesh(params),
            "inspect" => self.inspect(params, revision).map(Outcome::plain),
            "resolve_features" => self.resolve_features(params).map(Outcome::plain),
            "validate" => self.validate(revision).map(Outcome::plain),
            "export" => self.export(params, revision).map(Outcome::plain),
            "thumbnail" => self.thumbnail(params).map(Outcome::plain),
            "evaluate_plan_chunk" => self
                .evaluate_plan_chunk(params, revision)
                .map(Outcome::plain),
            _ => Err(WorkerError::simple(format!("Unknown method {method}"))),
        }
    }

    fn require_model(&self) -> Result<&BuiltModel, WorkerError> {
        self.model
            .as_ref()
            .ok_or_else(|| WorkerError::simple("No built revision in this worker"))
    }

    pub fn validate(&self, revision: &str) -> Result<Value, WorkerError> {
        self.require_model()?;
        Ok(json!({"valid": true, "revision": revision}))
    }

    pub fn thumbnail(&self, params: &Value) -> Result<Value, WorkerError> {
        let model = self.require_model()?;
        let only = params
            .get("instance_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let occurrences: Vec<_> = model
            .occurrences
            .iter()
            .filter(|item| only.is_empty() || item.name == only || item.occurrence_id == only)
            .collect();
        let encoded = try_map_parallel(&occurrences, |occurrence| {
            let triangles = world_triangles(&occurrence.shape, occurrence.pose);
            Ok(json!(base64_encode(&stl_binary(&triangles))))
        })?;
        let parts: Map<_, _> = occurrences
            .iter()
            .map(|occurrence| occurrence.name.clone())
            .zip(encoded)
            .collect();
        Ok(json!({"parts": Value::Object(parts)}))
    }

    pub fn evaluate_plan_chunk(
        &self,
        params: &Value,
        revision: &str,
    ) -> Result<Value, WorkerError> {
        let model = self.require_model()?;
        crate::plan::evaluate_plan_chunk(model, params, revision)
    }

    pub fn build(&mut self, params: &Value, revision: &str) -> Result<Outcome, WorkerError> {
        let plan = params
            .get("plan")
            .filter(|value| value.is_object())
            .ok_or_else(|| WorkerError::simple("Native build requires a compiled plan"))?;
        if !number_equals_one(plan.get("plan_version")) {
            return Err(WorkerError::simple("Unsupported native plan version"));
        }
        if plan.get("units").and_then(Value::as_str) != Some("mm") {
            return Err(WorkerError::simple("Native plans use millimetres"));
        }
        let deflection = validate_deflection(params.get("deflection"))?;
        let generate_mesh = params
            .get("generate_mesh")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let plan_parts = plan
            .get("parts")
            .and_then(Value::as_array)
            .ok_or_else(|| WorkerError::simple("Native build plan has no parts array"))?;
        let plan_occurrences = plan
            .get("occurrences")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let source_root = params
            .get("source_root")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let build_started = Instant::now();
        crate::brep::reset_boolean_profile();
        let _validation_guard = BooleanValidationGuard(
            cadpad_kernel::boolean::set_boolean_validation_enabled(false),
        );
        let mut build_profile = BuildProfile::default();
        let mut logs = String::new();
        let mut definitions = BTreeMap::<String, PartDef>::new();
        let solid_cache_directory = solid_cache_directory(params);
        let mut solid_hits = 0usize;
        let mut solid_misses = 0usize;
        let preview_directory = params
            .get("preview_directory")
            .and_then(Value::as_str)
            .map(Path::new);
        for (part, prepared) in plan_parts.iter().zip(prepare_parts(
            plan_parts,
            &source_root,
            PartCache::from_params(params).as_ref(),
            preview_directory.map(|directory| (directory, plan_occurrences.as_slice())),
        )?) {
            let PreparedPart {
                id: part_id,
                name: part_name,
                shape,
                fingerprint,
                step_imports,
                logs: part_logs,
                profile,
                reused,
            } = prepared;
            logs.push_str(&part_logs);
            build_profile.add(&profile);
            let prior = self.solid_cache.remove(&fingerprint);
            let disk_hit = prior.is_none()
                && !reused
                && solid_cache_directory
                    .as_deref()
                    .is_some_and(|directory| disk_solid_cached(directory, &fingerprint));
            let (shape, hit) = if reused || prior.is_some() || disk_hit {
                solid_hits += 1;
                let shape = match prior {
                    Some(entry) if shape_metadata_matches(&shape, &entry.shape) => entry.shape,
                    _ => shape,
                };
                (shape, true)
            } else {
                solid_misses += 1;
                (shape, false)
            };
            self.remember_solid(fingerprint.clone(), shape.clone());
            if let Some(directory) = solid_cache_directory.as_deref() {
                if reused || hit && disk_hit {
                    // The verified on-disk entry is already present.
                } else if hit {
                    let path = disk_solid_path(directory, &fingerprint);
                    if path.is_some_and(|path| !path.is_file()) {
                        write_disk_solid(directory, &fingerprint, &shape);
                    }
                } else {
                    write_disk_solid(directory, &fingerprint, &shape);
                }
            }
            definitions.insert(
                part_id.clone(),
                PartDef {
                    id: part_id,
                    name: part_name,
                    plan_part: part.clone(),
                    shape,
                    step_imports: Value::Object(step_imports),
                },
            );
        }

        let published = try_map_parallel(&plan_occurrences, |occurrence| {
            let mut profile = BuildProfile::default();
            let occurrence_object = occurrence
                .as_object()
                .ok_or_else(|| WorkerError::simple("Plan occurrence must be an object"))?;
            let part_id = occurrence_object
                .get("part")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let definition = definitions
                .get(&part_id)
                .ok_or_else(|| WorkerError::simple("Occurrence references a missing built part"))?;
            let mut stack = Vec::new();
            let pose = world_pose(occurrence, &plan_occurrences, &mut stack)?;
            let publication = publish_part(
                definition,
                occurrence,
                pose,
                &mut profile,
            )?;
            let occurrence_id = occurrence_object
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let name = occurrence_object
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&definition.name)
                .to_owned();
            let visible = occurrence_object
                .get("visible")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let parent = occurrence_object
                .get("parent")
                .and_then(Value::as_str)
                .filter(|parent| !parent.is_empty())
                .map(str::to_owned);
            let built = BuiltOccurrence {
                occurrence_id,
                name,
                plan_part_id: definition.id.clone(),
                plan_part_name: definition.name.clone(),
                parent,
                shape: definition.shape.clone(),
                rotation: pose.rotation,
                pose,
                visible,
                part: publication,
            };
            Ok((built, profile))
        })?;
        let mut occurrences = Vec::with_capacity(published.len());
        for (occurrence, profile) in published {
            build_profile.add(&profile);
            occurrences.push(occurrence);
        }
        if generate_mesh {
            let started = Instant::now();
            let targets = occurrences.iter().collect::<Vec<_>>();
            let meshes = occurrence_meshes(&self.cache, &targets, deflection)?;
            for (occurrence, mesh) in occurrences.iter_mut().zip(meshes) {
                occurrence.part["mesh"] = mesh;
            }
            build_profile.tessellation_ns += started.elapsed().as_nanos();
        }
        let parts = occurrences
            .iter()
            .map(|occurrence| occurrence.part.clone())
            .collect::<Vec<_>>();

        let parameters = plan
            .get("parameters")
            .filter(|value| value.is_object())
            .or_else(|| params.get("parameters").filter(|value| value.is_object()))
            .cloned()
            .unwrap_or_else(|| json!({}));
        let kernel = plan
            .get("kernel")
            .and_then(Value::as_str)
            .filter(|kernel| !kernel.is_empty())
            .unwrap_or(PRODUCER);
        let boolean_profile = crate::brep::take_boolean_profile();
        let (cache_mass_ns, cache_mesh_ns, cache_faces_ns, cache_other_ns) =
            crate::brep::take_brep_cache_timings();
        let total_ns = build_started.elapsed().as_nanos();
        logs.push_str(&format!(
            "profile build total_ms={:.1} feature_ms={:.1} conversion_ms={:.1} fingerprint_ms={:.1} boolean_ms={:.1} extract_ms={:.1} extract_fit_ms={:.1} extract_fit_count={} extract_aabb_ms={:.1} extract_bounds_ms={:.1} intersection_ms={:.1} roots_ms={:.1} pairs_ms={:.1} canon_ms={:.1} split_ms={:.1} classification_ms={:.1} stitching_ms={:.1} stitch_assembly_ms={:.1} stitch_orient_ms={:.1} stitch_plan_ms={:.1} stitch_commit_ms={:.1} validation_ms={:.1} frontier_ms={:.1} mass_properties_ms={:.1} cache_mass_ms={:.1} tessellation_ms={:.1} cache_mesh_ms={:.1} cache_faces_ms={:.1} cache_other_ms={:.1} publication_ms={:.1} solid_hits={solid_hits} solid_misses={solid_misses}\n",
            total_ns as f64 / 1.0e6,
            build_profile.feature_ns as f64 / 1.0e6,
            build_profile.conversion_ns as f64 / 1.0e6,
            build_profile.fingerprint_ns as f64 / 1.0e6,
            boolean_profile.total_ns as f64 / 1.0e6,
            boolean_profile.extract_ns as f64 / 1.0e6,
            boolean_profile.extract_fit_ns as f64 / 1.0e6,
            boolean_profile.extract_fit_count,
            boolean_profile.extract_aabb_ns as f64 / 1.0e6,
            boolean_profile.extract_bounds_ns as f64 / 1.0e6,
            boolean_profile.intersection_ns as f64 / 1.0e6,
            boolean_profile.roots_ns as f64 / 1.0e6,
            boolean_profile.pairs_ns as f64 / 1.0e6,
            boolean_profile.canon_ns as f64 / 1.0e6,
            boolean_profile.split_ns as f64 / 1.0e6,
            boolean_profile.classification_ns as f64 / 1.0e6,
            boolean_profile.stitching_ns as f64 / 1.0e6,
            boolean_profile.stitch_assembly_ns as f64 / 1.0e6,
            boolean_profile.stitch_orient_ns as f64 / 1.0e6,
            boolean_profile.stitch_plan_ns as f64 / 1.0e6,
            boolean_profile.stitch_commit_ns as f64 / 1.0e6,
            (boolean_profile.validation_ns + build_profile.final_validation_ns) as f64 / 1.0e6,
            boolean_profile.frontier_intersection_ns() as f64 / 1.0e6,
            build_profile.mass_properties_ns as f64 / 1.0e6,
            cache_mass_ns as f64 / 1.0e6,
            build_profile.tessellation_ns as f64 / 1.0e6,
            cache_mesh_ns as f64 / 1.0e6,
            cache_faces_ns as f64 / 1.0e6,
            cache_other_ns as f64 / 1.0e6,
            build_profile.publication_ns as f64 / 1.0e6,
        ));
        let result = json!({
            "parts": parts,
            "parameters": parameters,
            "annotations": [],
            "units": "mm",
            "revision": revision,
            "dependencies": {"cadpad-native": "1", "cadpad-kernel": "0.1"},
            "source_dependencies": [],
            "native": {"plan_version": 1, "kernel": kernel},
            "cache": {"solid_hits": solid_hits, "solid_misses": solid_misses},
        });
        self.model = Some(BuiltModel {
            revision: revision.to_owned(),
            result: result.clone(),
            occurrences,
        });
        Ok(Outcome {
            result,
            logs,
            display_cache_policy: Some(display_policy_for(deflection)),
        })
    }

    pub fn remesh(&mut self, params: &Value) -> Result<Outcome, WorkerError> {
        let deflection = validate_deflection(params.get("deflection"))?;
        let cache = self.cache.clone();
        let policy = display_policy_for(deflection);
        let reuse = params.get("reuse_meshes").and_then(Value::as_object);
        let model = self
            .model
            .as_mut()
            .ok_or_else(|| WorkerError::simple("No built revision in this worker"))?;
        let mut result = model.result.clone();
        let parts = result["parts"]
            .as_array_mut()
            .ok_or_else(|| WorkerError::simple("Built model has no parts array"))?;
        let mut hits = 0usize;
        let mut misses = 0usize;
        let mut transforms = 0usize;
        let mut pending = Vec::new();
        for (index, (part, occurrence)) in
            parts.iter_mut().zip(model.occurrences.iter()).enumerate()
        {
            let fingerprint = part["geometry_fingerprint"]
                .get("sha256")
                .and_then(Value::as_str)
                .unwrap_or("");
            let target_frame = matrix3_json(occurrence.rotation);
            let mut reused = false;
            if let Some(offered) = reuse
                .and_then(|offers| offers.get(fingerprint))
                .filter(|value| value.is_object())
            {
                let compatible = offered.get("format").and_then(Value::as_str)
                    == Some(MESH_FORMAT)
                    && offered.get("cache_policy").and_then(Value::as_str)
                        == Some(policy.as_str())
                    && offered
                        .get("tolerance_mm")
                        .and_then(Value::as_f64)
                        .is_some_and(|tolerance| (tolerance - deflection).abs() <= 1.0e-12)
                    && offered.get("buffers").and_then(Value::as_object).is_some_and(
                        |buffers| {
                            ["vertices", "normals", "triangles", "triangles_per_face"]
                                .iter()
                                .all(|key| buffers.contains_key(*key))
                        },
                    );
                let parsed_frame = match offered.get("mesh_frame") {
                    None | Some(Value::Null) => Some(None),
                    Some(value) => parse_matrix3(value).map(Some),
                };
                if compatible && let Some(parsed_frame) = parsed_frame {
                    let (has_frame, old_frame) = match parsed_frame {
                        Some(matrix) => (true, matrix),
                        None => (false, Mat3::IDENTITY),
                    };
                    let delta = occurrence.rotation.mul(old_frame.transpose());
                    if !has_frame && !near_identity_matrix3(occurrence.rotation) {
                        // A legacy mesh without placement metadata cannot be re-posed safely.
                    } else if near_identity_matrix3(delta) {
                        let mut next = offered.clone();
                        next["mesh_frame"] = target_frame.clone();
                        next["format"] = json!(MESH_FORMAT);
                        next["cache_policy"] = json!(policy);
                        next["tolerance_mm"] = json!(deflection);
                        part["mesh"] = next;
                        hits += 1;
                        reused = true;
                    } else if let Some(transformed) = transform_mesh_for_pose(
                        &cache,
                        offered,
                        delta,
                        &target_frame,
                        deflection,
                    ) {
                        part["mesh"] = transformed;
                        hits += 1;
                        transforms += 1;
                        reused = true;
                    }
                }
            }
            if !reused {
                pending.push(index);
                misses += 1;
            }
        }
        let targets = pending
            .iter()
            .map(|&index| &model.occurrences[index])
            .collect::<Vec<_>>();
        for (index, mesh) in pending
            .iter()
            .zip(occurrence_meshes(&cache, &targets, deflection)?)
        {
            parts[*index]["mesh"] = mesh;
        }
        model.result = result.clone();
        Ok(Outcome {
            result,
            logs: format!(
                "mesh_hits={hits} mesh_misses={misses} mesh_transforms={transforms}\n"
            ),
            display_cache_policy: Some(policy),
        })
    }

    pub fn inspect(&self, params: &Value, revision: &str) -> Result<Value, WorkerError> {
        let model = self.require_model()?;
        let query = params.get("query").and_then(Value::as_str).unwrap_or("");
        let pose_version = params
            .get("pose_version")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if query == "interference"
            && let Some(pairs) = params.get("pairs")
        {
            return inspect_pairs(model, pairs, params.get("poses"), revision, pose_version);
        }
        let refs = params
            .get("entities")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut entities = Vec::with_capacity(refs.len());
        let mut measured = Vec::with_capacity(refs.len());
        for reference in &refs {
            let reference_object = reference
                .as_object()
                .ok_or_else(|| WorkerError::simple("Inspect entity must be an object"))?;
            let instance_id = reference_object
                .get("instance_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let entity_id = reference_object
                .get("entity_id")
                .and_then(Value::as_str)
                .unwrap_or("part:0");
            let occurrence = find_instance(model, instance_id)?;
            let labels = semantic_labels(occurrence, entity_id);
            let position = occurrence.pose.translation;
            if entity_id.starts_with("part:")
                || entity_id == occurrence.name
                || entity_id == occurrence.occurrence_id
                || entity_id == occurrence.plan_part_id
                || entity_id == occurrence.plan_part_name
            {
                let bounds = occurrence.shape.rotated_bounds(occurrence.rotation);
                let mut item =
                    base_inspect_item(reference, bounds, [0.0, 0.0, 0.0], labels, "part", position);
                item["volume"] = occurrence.part["volume"].clone();
                item["area"] = occurrence.part["area"].clone();
                item["face_count"] = occurrence.part["face_count"].clone();
                item["edge_count"] = occurrence.part["edge_count"].clone();
                item["shape_kind"] = occurrence.part["shape_kind"].clone();
                if let Some(centroid) = occurrence.part.get("centroid") {
                    item["centroid"] = centroid.clone();
                }
                if let Some(inertia) = occurrence.part.get("inertia") {
                    item["inertia"] = inertia.clone();
                }
                entities.push(item);
                measured.push(Measured::Part(occurrence));
            } else if let Some(rest) = entity_id.strip_prefix("face:") {
                let index = rest
                    .parse::<usize>()
                    .ok()
                    .filter(|index| *index < occurrence.shape.face_count())
                    .ok_or_else(|| WorkerError::simple("Face index is out of range"))?;
                let info = occurrence.shape.face_info(index);
                let bounds = occurrence
                    .shape
                    .face_rotated_bounds(index, occurrence.rotation);
                let center = occurrence.rotation.mul_vec(info.center);
                let mut item = base_inspect_item(reference, bounds, center, labels, "face", position);
                item["surface_type"] = json!(info.surface_type);
                item["area"] = json!(info.area);
                if let Some(normal) = info.normal {
                    let normal = normalize(occurrence.rotation.mul_vec(normal));
                    item["normal"] = json!(normal);
                    item["world_normal"] = json!(normal);
                }
                if let Some(radius) = info.radius {
                    item["radius"] = json!(radius);
                }
                if let Some(radius) = info.bottom_radius {
                    item["bottom_radius"] = json!(radius);
                }
                if let Some(radius) = info.top_radius {
                    item["top_radius"] = json!(radius);
                }
                entities.push(item);
                measured.push(Measured::Face(occurrence, index));
            } else if let Some(rest) = entity_id.strip_prefix("edge:") {
                let index = rest
                    .parse::<usize>()
                    .ok()
                    .filter(|index| *index < occurrence.shape.edge_count())
                    .ok_or_else(|| WorkerError::simple("Edge index is out of range"))?;
                let info = occurrence.shape.edge_info(index);
                let bounds = occurrence
                    .shape
                    .edge_rotated_bounds(index, occurrence.rotation);
                let center = occurrence.rotation.mul_vec(info.center);
                let mut item = base_inspect_item(reference, bounds, center, labels, "edge", position);
                item["curve_type"] = json!(info.curve_type);
                item["length"] = json!(info.length);
                if let Some(radius) = info.radius {
                    item["radius"] = json!(radius);
                }
                entities.push(item);
                measured.push(Measured::Edge(occurrence, index));
            } else {
                let shown = entity_id.chars().take(80).collect::<String>();
                return Err(WorkerError::simple(format!(
                    "Unknown entity `{shown}`. entity_id must be part:0, face:<index> or edge:<index>; use list_feature_faces to find the faces of a feature"
                )));
            }
        }

        if query == "distance" {
            if measured.len() != 2 {
                return Err(WorkerError::simple("Distance needs two entities"));
            }
            let (distance, pair) = match (&measured[0], &measured[1]) {
                (Measured::Part(a), Measured::Part(b)) => {
                    let measured = measure_parts(a, b, params.get("poses"))?;
                    (measured.distance, measured.points)
                }
                (a, b) => {
                    let (distance, point_a, point_b) =
                        bounds_distance_points(measured_world_bounds(a), measured_world_bounds(b));
                    (distance, Some((point_a, point_b)))
                }
            };
            let points = match pair {
                Some((point_a, point_b)) => json!([point_a, point_b]),
                None => json!([]),
            };
            return Ok(json!({
                "distance": distance,
                "points": points,
                "entities": entities,
                "revision": revision,
                "pose_version": pose_version,
                "accuracy": "exact",
                "units": "mm",
            }));
        }
        if query == "interference" {
            if measured.len() != 2 {
                return Err(WorkerError::simple("Interference needs two entities"));
            }
            let (Measured::Part(a), Measured::Part(b)) = (&measured[0], &measured[1]) else {
                return Err(WorkerError::simple(
                    "Interference compares whole parts; use entity_id part:0 for both entities",
                ));
            };
            let measured = measure_parts(a, b, params.get("poses"))?;
            return Ok(json!({
                "interferes": measured.interfering,
                "overlap_volume": measured.volume,
                "entities": entities,
                "revision": revision,
                "pose_version": pose_version,
                "accuracy": "exact",
                "units": "mm",
            }));
        }

        match query {
            "" => Ok(json!({
                "entities": entities,
                "revision": revision,
                "pose_version": pose_version,
                "accuracy": "exact",
                "units": "mm",
                "history_names": {"status": "unavailable", "reason": "native_roles_only"},
            })),
            "section" => self.section(params, revision, pose_version, entities, &measured),
            other => Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!("inspect query `{other}` is not supported by the candidate kernel"),
            )),
        }
    }

    fn section(
        &self,
        params: &Value,
        revision: &str,
        pose_version: u64,
        entities: Vec<Value>,
        measured: &[Measured<'_>],
    ) -> Result<Value, WorkerError> {
        if measured.is_empty() {
            return Err(WorkerError::simple("Section needs at least one entity"));
        }
        let axis_name = params.get("axis").and_then(Value::as_str).unwrap_or("x");
        let radial_name = params
            .get("radial_axis")
            .and_then(Value::as_str)
            .unwrap_or("z");
        let axis = match axis_name {
            "x" => 0usize,
            "y" => 1,
            "z" => 2,
            _ => return Err(WorkerError::simple("Section plane axis must be x, y or z")),
        };
        let radial_axis = match radial_name {
            "x" => 0usize,
            "y" => 1,
            "z" => 2,
            _ => {
                return Err(WorkerError::simple("Section radial_axis must be x, y or z"));
            }
        };
        let angle_deg = match params.get("angle_deg") {
            None | Some(Value::Null) => None,
            Some(Value::Number(number)) => {
                let deg = number.as_f64().unwrap_or(f64::NAN);
                if !deg.is_finite() {
                    return Err(WorkerError::simple("Section angle_deg must be finite"));
                }
                Some(deg)
            }
            Some(_) => return Err(WorkerError::simple("Section angle_deg must be finite")),
        };
        let normal = if let Some(normal_val) = params.get("normal") {
            let arr = normal_val
                .as_array()
                .filter(|a| a.len() == 3)
                .ok_or_else(|| WorkerError::simple("Section normal must be [nx, ny, nz]"))?;
            let raw = [
                arr[0].as_f64().unwrap_or(f64::NAN),
                arr[1].as_f64().unwrap_or(f64::NAN),
                arr[2].as_f64().unwrap_or(f64::NAN),
            ];
            let norm_sq = dot(raw, raw);
            if !raw.iter().all(|v| v.is_finite()) || norm_sq <= 1.0e-18 {
                return Err(WorkerError::simple("Section normal must be non-zero and finite"));
            }
            scale(raw, 1.0 / norm_sq.sqrt())
        } else if let Some(deg) = angle_deg {
            let theta = deg.to_radians();
            let mut e_axis = [0.0; 3];
            e_axis[axis] = 1.0;
            let tilt_axis = match params.get("tilt_axis").and_then(Value::as_str) {
                Some("x") => 0usize,
                Some("y") => 1,
                Some("z") => 2,
                Some(_) => {
                    return Err(WorkerError::simple("Section tilt_axis must be x, y or z"));
                }
                None => {
                    if axis == 0 { 1 } else { 0 }
                }
            };
            let mut e_perp = [0.0; 3];
            e_perp[tilt_axis] = 1.0;
            let raw = [
                e_axis[0] * theta.cos() + e_perp[0] * theta.sin(),
                e_axis[1] * theta.cos() + e_perp[1] * theta.sin(),
                e_axis[2] * theta.cos() + e_perp[2] * theta.sin(),
            ];
            let norm_sq = dot(raw, raw);
            scale(raw, 1.0 / norm_sq.sqrt())
        } else {
            let mut n = [0.0; 3];
            n[axis] = 1.0;
            n
        };
        let offset = if let Some(origin_val) = params.get("origin").or_else(|| params.get("point")) {
            let arr = origin_val
                .as_array()
                .filter(|a| a.len() == 3)
                .ok_or_else(|| WorkerError::simple("Section origin must be [x, y, z]"))?;
            let origin = [
                arr[0].as_f64().unwrap_or(f64::NAN),
                arr[1].as_f64().unwrap_or(f64::NAN),
                arr[2].as_f64().unwrap_or(f64::NAN),
            ];
            if !origin.iter().all(|v| v.is_finite()) {
                return Err(WorkerError::simple("Section origin must be finite"));
            }
            dot(normal, origin)
        } else {
            match params.get("offset") {
                None | Some(Value::Null) => 0.0,
                Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
                Some(_) => return Err(WorkerError::simple("Section offset must be finite")),
            }
        };
        if !offset.is_finite() {
            return Err(WorkerError::simple("Section offset must be finite"));
        }
        let (u_axis, v_axis) = crate::booleans::plane_basis(normal);
        let mut sections = Vec::with_capacity(measured.len());
        for target in measured {
            let (mut points, area) = match target {
                Measured::Part(occurrence) => match occurrence.shape.as_box() {
                    Some(box_shape) => {
                        let mut points = Vec::new();
                        for index in 0..12 {
                            let (a, b) = box_shape.edge_endpoints(index);
                            let a = occurrence.rotation.mul_vec(a);
                            let b = occurrence.rotation.mul_vec(b);
                            collect_segment_plane_points_normal(a, b, normal, offset, &mut points);
                        }
                        let mut deduped = dedup_points(points);
                        if deduped.len() >= 3 {
                            sort_planar_polygon_basis(&mut deduped, u_axis, v_axis);
                        }
                        let area = planar_polygon_area(&deduped, u_axis, v_axis);
                        (deduped, area)
                    }
                    None => {
                        let (points, mesh_area) = section_mesh_points_and_area(
                            &occurrence.shape,
                            occurrence.rotation,
                            None,
                            normal,
                            offset,
                            u_axis,
                            v_axis,
                        );
                        let exact_area = if let Shape::Cylinder(cyl) = &occurrence.shape {
                            let u_cyl = normalize(occurrence.rotation.mul_vec(cyl.axis.direction()));
                            let p0 = occurrence.rotation.mul_vec(cyl.base);
                            let cos_theta = dot(normal, u_cyl).abs();
                            if cos_theta > 1.0e-9 {
                                let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
                                let t_center = (offset - dot(normal, p0)) / dot(normal, u_cyl);
                                let t_half = cyl.radius * sin_theta / cos_theta;
                                let t_min = t_center - t_half;
                                let t_max = t_center + t_half;
                                if t_min >= -1.0e-7 && t_max <= cyl.height + 1.0e-7 {
                                    std::f64::consts::PI * cyl.radius * cyl.radius / cos_theta
                                } else if t_max < -1.0e-7 || t_min > cyl.height + 1.0e-7 {
                                    0.0
                                } else {
                                    mesh_area
                                }
                            } else {
                                mesh_area
                            }
                        } else {
                            mesh_area
                        };
                        (points, exact_area)
                    }
                },
                Measured::Face(occurrence, face_index) => match occurrence.shape.as_box() {
                    Some(box_shape) => {
                        let corners = box_shape.face_corners(*face_index);
                        let points: [[f64; 3]; 4] =
                            std::array::from_fn(|i| occurrence.rotation.mul_vec(corners[i]));
                        let mut out = Vec::new();
                        for index in 0..4 {
                            collect_segment_plane_points_normal(
                                points[index],
                                points[(index + 1) % 4],
                                normal,
                                offset,
                                &mut out,
                            );
                        }
                        (dedup_points(out), 0.0)
                    }
                    None => {
                        let (points, _) = section_mesh_points_and_area(
                            &occurrence.shape,
                            occurrence.rotation,
                            Some(*face_index),
                            normal,
                            offset,
                            u_axis,
                            v_axis,
                        );
                        (points, 0.0)
                    }
                },
                Measured::Edge(occurrence, edge_index) => {
                    if let Some(box_shape) = occurrence.shape.as_box() {
                        let (a, b) = box_shape.edge_endpoints(*edge_index);
                        let a = occurrence.rotation.mul_vec(a);
                        let b = occurrence.rotation.mul_vec(b);
                        let mut out = Vec::new();
                        collect_segment_plane_points_normal(a, b, normal, offset, &mut out);
                        (dedup_points(out), 0.0)
                    } else {
                        let polyline = edge_polyline(
                            &occurrence.shape,
                            *edge_index,
                            occurrence.rotation,
                            crate::DEFAULT_DEFLECTION,
                        );
                        let mut out = Vec::new();
                        for segment in polyline.windows(2) {
                            collect_segment_plane_points_normal(
                                segment[0], segment[1], normal, offset, &mut out,
                            );
                        }
                        (dedup_points(out), 0.0)
                    }
                }
            };
            if points.len() >= 3 {
                sort_planar_polygon_basis(&mut points, u_axis, v_axis);
            }
            let edges = if points.len() >= 3 {
                points.len()
            } else if points.len() == 2 {
                1
            } else {
                0
            };
            let length = if points.len() >= 3 {
                (0..points.len())
                    .map(|i| distance(points[i], points[(i + 1) % points.len()]))
                    .sum()
            } else if points.len() == 2 {
                distance(points[0], points[1])
            } else {
                0.0
            };
            let mut entry = Map::new();
            entry.insert("edges".to_owned(), json!(edges));
            entry.insert("length".to_owned(), json!(length));
            entry.insert("area".to_owned(), json!(area));
            if points.is_empty() {
                entry.insert("bounds".to_owned(), Value::Null);
            } else {
                entry.insert(
                    "bounds".to_owned(),
                    Bounds::from_points(points.clone()).json(),
                );
            }
            if points.len() >= 2 {
                let axial_of = |point: &[f64; 3]| match radial_axis {
                    0 => point[0],
                    1 => point[1],
                    _ => point[2],
                };
                let mut axial_min = f64::INFINITY;
                let mut axial_max = f64::NEG_INFINITY;
                for point in &points {
                    let axial = axial_of(point);
                    axial_min = axial_min.min(axial);
                    axial_max = axial_max.max(axial);
                }
                let axial_span = axial_max - axial_min;
                let end_tolerance = 1.0e-5_f64.min((axial_span * 1.0e-6).max(0.0));
                let mut radial_min = f64::INFINITY;
                let mut radial_max = f64::NEG_INFINITY;
                for point in &points {
                    let axial = axial_of(point);
                    if axial_span > 1.0e-6
                        && ((axial - axial_min).abs() <= end_tolerance
                            || (axial - axial_max).abs() <= end_tolerance)
                    {
                        continue;
                    }
                    let (a, b) = match radial_axis {
                        0 => (point[1], point[2]),
                        1 => (point[0], point[2]),
                        _ => (point[0], point[1]),
                    };
                    let radial = (a * a + b * b).sqrt();
                    radial_min = radial_min.min(radial);
                    radial_max = radial_max.max(radial);
                }
                if radial_min.is_finite() && radial_max.is_finite() {
                    entry.insert(
                        "radial".to_owned(),
                        json!({"min": radial_min, "max": radial_max}),
                    );
                }
            }
            sections.push(Value::Object(entry));
        }
        let mut response = json!({
            "query": "section",
            "axis": axis_name,
            "offset": offset,
            "normal": normal,
            "radial_axis": radial_name,
            "sections": sections,
            "entities": entities,
            "revision": revision,
            "pose_version": pose_version,
            "accuracy": "exact",
            "units": "mm",
        });
        if let Some(deg) = angle_deg {
            response["angle_deg"] = json!(deg);
        }
        Ok(response)
    }

    pub fn resolve_features(&self, params: &Value) -> Result<Value, WorkerError> {
        let model = self.require_model()?;
        let refs = match params.get("references") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(refs)) if refs.len() <= 64 => refs.clone(),
            Some(_) => {
                return Err(WorkerError::simple(
                    "references must be an array of at most 64 items",
                ));
            }
        };
        let mut resolved = Vec::with_capacity(refs.len());
        for reference in &refs {
            let reference_object = reference
                .as_object()
                .ok_or_else(|| WorkerError::simple("Each feature reference must be an object"))?;
            let part_name = reference_object
                .get("part")
                .and_then(Value::as_str)
                .unwrap_or("");
            let occurrence = model.occurrences.iter().find(|occurrence| {
                occurrence.name == part_name
                    || occurrence.occurrence_id == part_name
                    || occurrence.plan_part_id == part_name
                    || occurrence.plan_part_name == part_name
            });
            let Some(occurrence) = occurrence else {
                resolved.push(json!({
                    "status": "missing_part",
                    "reference": reference,
                }));
                continue;
            };
            let kind = reference_object
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("role");
            if kind == "geometric" {
                resolved.push(json!({
                    "status": "unavailable",
                    "reason": "native_roles_only",
                    "reference": reference,
                }));
                continue;
            }
            if kind != "role" && kind != "history" {
                return Err(WorkerError::simple(
                    "Feature reference kind must be role, history or geometric",
                ));
            }
            let feature = reference_object
                .get("feature")
                .or_else(|| reference_object.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let role = reference_object
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("");
            let key = if role.is_empty() {
                feature.to_owned()
            } else {
                format!("{feature}/{role}")
            };
            let ids = occurrence
                .part
                .get("features")
                .and_then(Value::as_object)
                .and_then(|features| features.get(&key))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if ids.is_empty() {
                resolved.push(json!({
                    "status": "missing",
                    "key": key,
                    "count": 0,
                    "reference": reference,
                }));
                continue;
            }
            let expected = reference_object
                .get("expected")
                .and_then(Value::as_str)
                .unwrap_or("one");
            if expected == "one" && ids.len() != 1 {
                resolved.push(json!({
                    "status": "ambiguous",
                    "key": key,
                    "count": ids.len(),
                    "entities": ids,
                    "reference": reference,
                }));
                continue;
            }
            resolved.push(json!({
                "status": "resolved",
                "key": key,
                "count": ids.len(),
                "entities": ids,
                "positional": false,
                "reference": reference,
            }));
        }
        Ok(json!({
            "references": resolved,
            "revision": model.revision,
            "producer": PRODUCER,
        }))
    }

    pub fn export(&mut self, params: &Value, revision: &str) -> Result<Value, WorkerError> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| WorkerError::simple("No built revision in this worker"))?;
        let format = params
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("STEP");
        let step = format.eq_ignore_ascii_case("step");
        let stl = format.eq_ignore_ascii_case("stl");
        if !step && !stl {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                "Unsupported export format",
            ));
        }
        let single_instance = params
            .get("instance_id")
            .filter(|value| !value.is_null())
            .is_some();
        let selected: Vec<&BuiltOccurrence> = if let Some(instance) =
            params.get("instance_id").filter(|value| !value.is_null())
        {
            let name = instance.as_str().ok_or_else(|| {
                WorkerError::invalid_parameter("instance_id", "`instance_id` must be a string")
            })?;
            let occurrence = model
                .occurrences
                .iter()
                .find(|occurrence| occurrence.name == name || occurrence.occurrence_id == name)
                .ok_or_else(|| WorkerError::simple(format!("Unknown part instance: {name}")))?;
            vec![occurrence]
        } else if let Some(Value::Array(names)) =
            params.get("occurrences").filter(|value| value.is_array())
        {
            let mut selected = Vec::with_capacity(names.len());
            for name in names {
                let name = name.as_str().unwrap_or("");
                let occurrence = model
                    .occurrences
                    .iter()
                    .find(|occurrence| occurrence.name == name || occurrence.occurrence_id == name)
                    .ok_or_else(|| WorkerError::simple(format!("Unknown instance {name}")))?;
                selected.push(occurrence);
            }
            selected
        } else {
            model
                .occurrences
                .iter()
                .filter(|occurrence| occurrence.visible)
                .collect()
        };
        if selected.is_empty() {
            return Err(WorkerError::simple("Export has no occurrences"));
        }
        let mut triangles = Vec::new();
        let mut step_parts = Vec::with_capacity(selected.len());
        let mut exported = Vec::with_capacity(selected.len());
        let mut corners = Vec::with_capacity(selected.len() * 8);
        for occurrence in &selected {
            let export_pose = if stl && single_instance {
                Pose {
                    rotation: occurrence.rotation,
                    translation: [0.0, 0.0, 0.0],
                }
            } else {
                occurrence.pose
            };
            if step {
                let color = occurrence
                    .part
                    .get("color")
                    .filter(|value| !value.is_null())
                    .cloned();
                step_parts.push(crate::step::StepOccurrence {
                    name: occurrence.name.as_str(),
                    occurrence_id: occurrence.occurrence_id.as_str(),
                    parent: occurrence.parent.as_deref(),
                    shape: &occurrence.shape,
                    pose: occurrence.pose,
                    color,
                });
            } else {
                triangles.extend(export_triangles(&occurrence.shape, export_pose));
            }
            let bounds = occurrence
                .shape
                .rotated_bounds(occurrence.rotation)
                .translated(export_pose.translation);
            for point in [
                [bounds.min[0], bounds.min[1], bounds.min[2]],
                [bounds.max[0], bounds.min[1], bounds.min[2]],
                [bounds.min[0], bounds.max[1], bounds.min[2]],
                [bounds.max[0], bounds.max[1], bounds.min[2]],
                [bounds.min[0], bounds.min[1], bounds.max[2]],
                [bounds.max[0], bounds.min[1], bounds.max[2]],
                [bounds.min[0], bounds.max[1], bounds.max[2]],
                [bounds.max[0], bounds.max[1], bounds.max[2]],
            ] {
                corners.push(point);
            }
            let mut item = json!({
                "id": occurrence.occurrence_id,
                "name": occurrence.name,
                "part": occurrence.plan_part_id,
            });
            if let Some(parent) = &occurrence.parent {
                item["parent"] = json!(parent);
            }
            exported.push(item);
        }
        let bytes = if step {
            crate::step::write_step(&step_parts)
        } else {
            stl_binary(&triangles)
        };
        let digest = sha256_hex(&bytes);
        self.export_sequence += 1;
        let kind = if step { "step" } else { "stl" };
        let seed = format!("{}:{}:{kind}", self.generation, self.export_sequence);
        let handle = format!("{}.{kind}", &sha256_hex_str(&seed)[..32]);
        let target = self.cache.join(&handle);
        let temporary = self.cache.join(format!(
            ".{}.{}.tmp",
            handle,
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&temporary, &bytes)
            .and_then(|()| cadpad_core::platform::rename(&temporary, &target))
            .map_err(|error| {
                let _ = std::fs::remove_file(&temporary);
                WorkerError::simple(format!("Could not publish export artifact: {error}"))
            })?;
        Ok(json!({
            "handle": handle,
            "bytes": bytes.len(),
            "sha256": digest,
            "format": if step { "STEP" } else { "STL" },
            "units": "mm",
            "revision": revision,
            "pose_version": params.get("pose_version").and_then(Value::as_u64).unwrap_or(0),
            "bounds": Bounds::from_points(corners).json(),
            "occurrences": exported,
        }))
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity((bytes.len() + 2) / 3 * 4);
    let mut chunks = bytes.chunks_exact(3);
    for chunk in &mut chunks {
        let value =
            (chunk[0] as u32) << 16 | (chunk[1] as u32) << 8 | chunk[2] as u32;
        encoded.push(ALPHABET[((value >> 18) & 63) as usize] as char);
        encoded.push(ALPHABET[((value >> 12) & 63) as usize] as char);
        encoded.push(ALPHABET[((value >> 6) & 63) as usize] as char);
        encoded.push(ALPHABET[(value & 63) as usize] as char);
    }
    let remainder = chunks.remainder();
    if !remainder.is_empty() {
        let value = (remainder[0] as u32) << 16
            | (remainder.get(1).copied().unwrap_or(0) as u32) << 8;
        encoded.push(ALPHABET[((value >> 18) & 63) as usize] as char);
        encoded.push(ALPHABET[((value >> 12) & 63) as usize] as char);
        encoded.push(if remainder.len() == 2 {
            ALPHABET[((value >> 6) & 63) as usize] as char
        } else {
            '='
        });
        encoded.push('=');
    }
    encoded
}

fn number_equals_one(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Number(number)) => {
            number.as_i64() == Some(1) || number.as_u64() == Some(1) || number.as_f64() == Some(1.0)
        }
        _ => false,
    }
}

/// A part's finished shape, before it is matched against the solid caches.
struct PreparedPart {
    id: String,
    name: String,
    shape: Shape,
    fingerprint: String,
    step_imports: Map<String, Value>,
    logs: String,
    profile: BuildProfile,
    /// Taken from an earlier build instead of being built.
    reused: bool,
}

/// Most parts built at once. Each holds its own geometry in memory.
const MAX_PARALLEL_PARTS: usize = 8;

/// Stack of a part-building thread; deep recursion that fits the main thread
/// must fit here too.
const PART_THREAD_STACK_BYTES: usize = 16 * 1024 * 1024;

/// Build every plan part, several at a time, in plan order. Parts do not
/// depend on each other. With `previews`, a folder and the plan's occurrences,
/// each part is drawn as soon as it is done, also when another part fails.
fn prepare_parts(
    parts: &[Value],
    source_root: &str,
    cache: Option<&PartCache>,
    previews: Option<(&Path, &[Value])>,
) -> Result<Vec<PreparedPart>, WorkerError> {
    let Some((directory, occurrences)) = previews else {
        return try_map_parallel(parts, |part| prepare_part(part, source_root, cache));
    };
    // The inner result keeps one failed part from stopping the others.
    try_map_parallel(parts, |part| {
        Ok(prepare_part(part, source_root, cache).inspect(|prepared| {
            write_previews(directory, occurrences, &prepared.id, &prepared.shape);
        }))
    })?
    .into_iter()
    .collect()
}

/// Save each occurrence of a finished part as `<plan index>.stl`, so the host
/// can draw it while other parts still build. Optional: failures are ignored.
fn write_previews(directory: &Path, occurrences: &[Value], part_id: &str, shape: &Shape) {
    for (index, occurrence) in occurrences.iter().enumerate() {
        if occurrence.get("part").and_then(Value::as_str) != Some(part_id) {
            continue;
        }
        let Ok(pose) = world_pose(occurrence, occurrences, &mut Vec::new()) else {
            continue;
        };
        let bytes = stl_binary(&world_triangles(shape, pose));
        let temporary = directory.join(format!(
            ".{index}.{}.tmp",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let path = directory.join(format!("{index}.stl"));
        if std::fs::write(&temporary, bytes)
            .and_then(|()| cadpad_core::platform::rename(&temporary, &path))
            .is_err()
        {
            let _ = std::fs::remove_file(&temporary);
        } else {
            // Announce only the index, and only after the atomic rename.
            let _ = writeln!(
                std::io::stderr(),
                "CADPAD_PROGRESS {{\"stage\":\"preview\",\"index\":{index}}}"
            );
        }
    }
}

/// Apply `work` to every item, several at a time, keeping item order. One core
/// is left for the application. On failure the error is that of the first
/// failing item in order, as if they had been handled one by one.
fn try_map_parallel<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> Result<R, WorkerError> + Sync,
) -> Result<Vec<R>, WorkerError> {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = cores.saturating_sub(1).clamp(1, MAX_PARALLEL_PARTS).min(items.len());
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    // Items are claimed in order, so every item before a failed one has been
    // claimed and is finished before the threads stop.
    let run = || {
        let mut done = Vec::new();
        while !failed.load(Ordering::Relaxed) {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else { break };
            let result = work(item);
            if result.is_err() {
                failed.store(true, Ordering::Relaxed);
            }
            done.push((index, result));
        }
        done
    };
    let mut results = std::thread::scope(|scope| {
        let handles = (0..threads)
            .map(|_| {
                std::thread::Builder::new()
                    .stack_size(PART_THREAD_STACK_BYTES)
                    .spawn_scoped(scope, run)
                    .map_err(|error| {
                        failed.store(true, Ordering::Relaxed);
                        WorkerError::simple(format!("Could not start a part build thread: {error}"))
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut all = Vec::with_capacity(items.len());
        for handle in handles {
            match handle.join() {
                Ok(done) => all.extend(done),
                Err(panic) => {
                    failed.store(true, Ordering::Relaxed);
                    std::panic::resume_unwind(panic)
                }
            }
        }
        Ok::<_, WorkerError>(all)
    })?;
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

/// Display meshes of the given occurrences, in order. Each distinct part is
/// tessellated once, however many occurrences place it.
fn occurrence_meshes(
    cache: &Path,
    occurrences: &[&BuiltOccurrence],
    deflection: f64,
) -> Result<Vec<Value>, WorkerError> {
    let shapes = occurrences
        .iter()
        .map(|occurrence| (occurrence.plan_part_id.as_str(), &occurrence.shape))
        .collect::<BTreeMap<_, _>>();
    // Largest first, so the longest tessellation does not start last.
    let mut shapes = shapes.into_iter().collect::<Vec<_>>();
    shapes.sort_by_key(|(_, shape)| std::cmp::Reverse(shape.face_count()));
    let meshes = try_map_parallel(&shapes, |(_, shape)| Ok(build_local_mesh(shape, deflection)))?;
    let meshes = shapes
        .iter()
        .map(|(part, _)| *part)
        .zip(&meshes)
        .collect::<BTreeMap<_, _>>();
    try_map_parallel(occurrences, |occurrence| {
        mesh_json(
            cache,
            &occurrence.shape,
            meshes[occurrence.plan_part_id.as_str()],
            occurrence.rotation,
            deflection,
        )
    })
}

/// Run one plan part's features and validate and fingerprint the result.
fn prepare_part(
    part: &Value,
    source_root: &str,
    cache: Option<&PartCache>,
) -> Result<PreparedPart, WorkerError> {
    let mut logs = String::new();
    let mut build_profile = BuildProfile::default();
    let part_object = part
        .as_object()
        .ok_or_else(|| WorkerError::simple("Plan part must be an object"))?;
    let part_id = part_object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| WorkerError::simple("Plan part is missing an id"))?
        .to_owned();
    let part_name = part_object
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&part_id)
        .to_owned();
    let features = part_object
        .get("features")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            WorkerError::simple(format!("Part `{part_name}` has no features array"))
        })?;
    if let Some(shape) = cache.and_then(|cache| cache.load(&part_id)) {
        return Ok(PreparedPart {
            fingerprint: shape.fingerprint(),
            logs: format!("part {part_name} reused from an earlier build\n"),
            id: part_id,
            name: part_name,
            shape,
            step_imports: Map::new(),
            profile: build_profile,
            reused: true,
        });
    }
    let mut shape: Option<Shape> = None;
    let mut step_imports = Map::new();
    let features = heal_profile_corners(features);
    for feature in &features {
        let feature_object = feature
            .as_object()
            .ok_or_else(|| WorkerError::simple("Plan feature must be an object"))?;
        if feature_object
            .get("suppressed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let feature_id = feature_object
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_owned();
        let kind = feature_object
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let started = Instant::now();
        emit_progress(&part_name, &part_id, &feature_id, &kind, "start", None);
        let processed = if kind == "step_import" {
            let imported = crate::step_import::import_feature(
                feature,
                &feature_id,
                source_root,
            )
            .and_then(|(imported, metadata)| {
                if shape.is_some() {
                    Err(WorkerError::new(
                        "UNSUPPORTED_OPERATION",
                        format!(
                            "Feature `{feature_id}` step_import needs an empty part; imports cannot be added to existing geometry"
                        ),
                    )
                    .feature(&feature_id))
                } else {
                    step_imports.insert(feature_id.clone(), metadata);
                    Ok(Some(imported))
                }
            });
            imported
        } else {
            process_feature(feature, &shape)
        };
        build_profile.feature_ns = build_profile
            .feature_ns
            .saturating_add(started.elapsed().as_nanos());
        let milliseconds = started.elapsed().as_secs_f64() * 1000.0;
        emit_progress(
            &part_name,
            &part_id,
            &feature_id,
            &kind,
            "done",
            Some(milliseconds),
        );
        logs.push_str(&format!(
            "feature {part_name}/{feature_id} {kind} {milliseconds:.1} ms\n"
        ));
        let next = processed?;
        if next.is_some() {
            shape = next;
        }
    }
    let shape = shape.ok_or_else(|| {
        WorkerError::simple(format!(
            "Part `{part_name}` failed: Part has no active features"
        ))
    })?;
    // Deferred compound cuts must become exact B-rep subtraction before
    // publication so display meshes and STEP/STL exports agree with the
    // reported volume and topology. Conversion covers the whole
    // compound, applying each overlapping cut to every additive child.
    let conversion_started = Instant::now();
    let shape = match &shape {
        Shape::Compound(compound) if !compound.cuts.is_empty() => {
            match crate::brep_build::to_brep(&shape) {
                Some(brep) => Shape::Brep(Box::new(brep)),
                // Publishing the compound as is would show and export
                // the part without its cuts. Cut the children each
                // tool overlaps instead, or fail with the reason.
                None => crate::brep_build::apply_compound_cuts_per_child(compound)?,
            }
        }
        _ => shape,
    };
    build_profile.conversion_ns += conversion_started.elapsed().as_nanos();
    if let Shape::CircularBlades(blades) = &shape {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Part `{part_name}` has a circular blade pattern without a coaxial hub cylinder; the candidate kernel requires the hub and bore features"
            ),
        )
        .feature(&blades.pattern_feature_id));
    }
    // The immutable topology can be checked while its derived cache
    // is built. Neither the cache nor the fingerprint may be published
    // until validation succeeds.
    let validate = || {
        let started = Instant::now();
        (validate_published_shape(&shape), started.elapsed().as_nanos())
    };
    // The first fingerprint of a deferred B-rep materializes its cache
    // (mass properties, tessellation); report a failure there as a
    // build error rather than panicking the worker.
    let fingerprint = || {
        let started = Instant::now();
        let fingerprint = match &shape {
            Shape::Brep(brep) => brep.try_fingerprint(),
            other => Ok(other.fingerprint()),
        };
        (fingerprint, started.elapsed().as_nanos())
    };
    let (fingerprint, fingerprint_ns) = if matches!(&shape, Shape::Brep(b) if b.faces.len() >= 64)
        && !cfg!(target_family = "wasm")
    {
        std::thread::scope(|scope| {
            let pending = scope.spawn(fingerprint);
            let (valid, elapsed) = validate();
            build_profile.final_validation_ns += elapsed;
            let result = pending.join();
            valid?;
            Ok::<_, WorkerError>(result.unwrap())
        })?
    } else {
        let (valid, elapsed) = validate();
        build_profile.final_validation_ns += elapsed;
        valid?;
        fingerprint()
    };
    let fingerprint = fingerprint?;
    build_profile.fingerprint_ns += fingerprint_ns;
    if let Some(cache) = cache {
        cache.store(&part_id, &shape);
    }
    Ok(PreparedPart {
        id: part_id,
        name: part_name,
        shape,
        fingerprint,
        step_imports,
        logs,
        profile: build_profile,
        reused: false,
    })
}

fn emit_progress(
    part_name: &str,
    part_id: &str,
    feature: &str,
    kind: &str,
    stage: &str,
    milliseconds: Option<f64>,
) {
    let value = match milliseconds {
        Some(ms) => json!({
            "part": part_name,
            "part_id": part_id,
            "feature": feature,
            "kind": kind,
            "stage": stage,
            "ms": (ms * 10.0).round() / 10.0,
        }),
        None => json!({
            "part": part_name,
            "part_id": part_id,
            "feature": feature,
            "kind": kind,
            "stage": stage,
        }),
    };
    let _ = writeln!(std::io::stderr(), "CADPAD_PROGRESS {value}");
    let _ = std::io::stderr().flush();
}

fn box_overlaps_positive(a_min: [f64; 3], a_max: [f64; 3], b_min: [f64; 3], b_max: [f64; 3]) -> bool {
    (0..3).all(|axis| a_min[axis] < b_max[axis] - 1.0e-9 && b_min[axis] < a_max[axis] - 1.0e-9)
}

fn apply_box_cut_to_holed_box(
    holed: &HoledBoxShape,
    tool: &BoxShape,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let base = &holed.base;
    let hole = &holed.hole;
    let eps = 1.0e-9;
    if !box_overlaps_positive(tool.min, tool.max, base.min, base.max) {
        return Ok(Shape::BoxWithHoles(holed.clone()));
    }
    let axis = hole.axis_index();
    let (ui, vi) = hole.uv_indices();
    let center_u = hole.at[ui];
    let center_v = hole.at[vi];
    let gap = |center: f64, low: f64, high: f64| -> f64 {
        if center < low {
            low - center
        } else if center > high {
            center - high
        } else {
            0.0
        }
    };
    let du = gap(center_u, tool.min[ui], tool.max[ui]);
    let dv = gap(center_v, tool.min[vi], tool.max[vi]);
    let distance = (du * du + dv * dv).sqrt();
    let axial_contains =
        tool.min[axis] <= base.min[axis] + eps && tool.max[axis] >= base.max[axis] - eps;
    let radial_contains =
        tool.min[ui] <= center_u - hole.radius + eps
            && tool.max[ui] >= center_u + hole.radius - eps
            && tool.min[vi] <= center_v - hole.radius + eps
            && tool.max[vi] >= center_v + hole.radius - eps;
    if axial_contains && radial_contains {
        let boolean = BooleanBoxShape::from_box(base);
        let result = boolean.apply(tool, "cut", feature_id)?;
        return Ok(Shape::BooleanBox(result));
    }
    // The analytic profiled-box result only covers a through cut that stays
    // clear of the hole. Partial overlaps, tangency and partial-depth cuts
    // are exact B-rep subtractions.
    if distance < hole.radius + 1.0e-7 || !axial_contains {
        return crate::brep::brep_boolean(
            &Shape::BoxWithHoles(holed.clone()),
            &Shape::Box(tool.clone()),
            cadpad_kernel::boolean::BooleanOp::Cut,
            feature_id,
        );
    }
    crate::finish::ProfiledBoxShape::box_cut(base, hole, tool, feature_id)
        .map(Shape::ProfiledBox)
}

fn parse_pattern_positions(
    value: &Value,
    count: usize,
    feature_id: &str,
) -> Result<Vec<[f64; 3]>, WorkerError> {
    let obj = value.as_object().ok_or_else(|| {
        WorkerError::invalid_parameter(
            "path",
            format!("Feature `{feature_id}` pattern path must be a tagged object"),
        )
        .feature(feature_id)
    })?;
    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "line" => {
            let start = parse_vec3_value(
                obj.get("start").ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "path",
                        format!("Feature `{feature_id}` pattern line path needs start"),
                    )
                    .feature(feature_id)
                })?,
                "path",
                feature_id,
            )?;
            let end = parse_vec3_value(
                obj.get("end").ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "path",
                        format!("Feature `{feature_id}` pattern line path needs end"),
                    )
                    .feature(feature_id)
                })?,
                "path",
                feature_id,
            )?;
            let span = sub(end, start);
            if (span[0] * span[0] + span[1] * span[1] + span[2] * span[2]).sqrt() <= 1.0e-9 {
                return Err(WorkerError::invalid_parameter(
                    "path",
                    format!("Feature `{feature_id}` pattern line path has zero length"),
                )
                .feature(feature_id));
            }
            let mut offsets = Vec::with_capacity(count);
            for index in 0..count {
                let t = index as f64 / (count - 1).max(1) as f64;
                offsets.push(scale(span, t));
            }
            Ok(offsets)
        }
        "polyline" => {
            let items = obj
                .get("points")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "path",
                        format!("Feature `{feature_id}` pattern polyline path needs points"),
                    )
                    .feature(feature_id)
                })?;
            if items.len() < 2 {
                return Err(WorkerError::invalid_parameter(
                    "path",
                    format!("Feature `{feature_id}` pattern polyline path needs at least two points"),
                )
                .feature(feature_id));
            }
            let mut points = Vec::with_capacity(items.len());
            for item in items {
                points.push(parse_vec3_value(item, "path", feature_id)?);
            }
            let lengths: Vec<f64> = points
                .windows(2)
                .map(|pair| distance(pair[0], pair[1]))
                .collect();
            let total: f64 = lengths.iter().sum();
            if total <= 1.0e-9 {
                return Err(WorkerError::invalid_parameter(
                    "path",
                    format!("Feature `{feature_id}` pattern polyline path has zero length"),
                )
                .feature(feature_id));
            }
            let origin = points[0];
            let mut offsets = Vec::with_capacity(count);
            for index in 0..count {
                let fraction = index as f64 / (count - 1).max(1) as f64;
                let target = fraction * total;
                let mut cumulative = 0.0;
                let mut position = origin;
                for (segment, length) in lengths.iter().enumerate() {
                    if target <= cumulative + *length || segment + 1 == lengths.len() {
                        let t = if *length > 0.0 {
                            ((target - cumulative) / *length).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let a = points[segment];
                        let b = points[segment + 1];
                        position = [
                            a[0] + (b[0] - a[0]) * t,
                            a[1] + (b[1] - a[1]) * t,
                            a[2] + (b[2] - a[2]) * t,
                        ];
                        break;
                    }
                    cumulative += *length;
                }
                offsets.push(sub(position, origin));
            }
            Ok(offsets)
        }
        other => Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` pattern path kind `{other}` is not supported by the candidate kernel"
            ),
        )
        .feature(feature_id)),
    }
}

fn boxes_separated(boxes: &[BoxShape]) -> bool {
    for (index, a) in boxes.iter().enumerate() {
        for b in boxes.iter().skip(index + 1) {
            let separated = (0..3).any(|axis| {
                a.max[axis] < b.min[axis] - 1.0e-9 || b.max[axis] < a.min[axis] - 1.0e-9
            });
            if !separated {
                return false;
            }
        }
    }
    true
}

fn apply_box_pattern(
    base: &BoxShape,
    offsets: &[[f64; 3]],
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let mut boxes = Vec::with_capacity(offsets.len() + 1);
    boxes.push(base.clone());
    for offset in offsets {
        boxes.push(BoxShape {
            min: add(base.min, *offset),
            max: add(base.max, *offset),
            feature_id: base.feature_id.clone(),
        });
    }
    if boxes_separated(&boxes) {
        let shapes = boxes.into_iter().map(Shape::Box).collect();
        return Ok(Shape::Compound(crate::compound::CompoundShape::new(shapes)));
    }
    let mut boolean = BooleanBoxShape::from_box(base);
    for offset in offsets {
        let tool = BoxShape {
            min: add(base.min, *offset),
            max: add(base.max, *offset),
            feature_id: feature_id.to_owned(),
        };
        boolean = boolean.apply(&tool, "fuse", feature_id)?;
    }
    Ok(Shape::BooleanBox(boolean))
}

fn apply_pattern(
    existing: &Shape,
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let kind = params
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("");
    let count = params
        .get("count")
        .and_then(Value::as_u64)
        .filter(|count| (2..=64).contains(count))
        .ok_or_else(|| {
            WorkerError::invalid_parameter(
                "count",
                format!("Feature `{feature_id}` pattern count must be an integer from 2 to 64"),
            )
            .feature(feature_id)
        })? as usize;
    let offsets: Vec<[f64; 3]> = match kind {
        "linear" => {
            let step = parse_vec3_optional(params, "step", feature_id)?;
            if (step[0] * step[0] + step[1] * step[1] + step[2] * step[2]).sqrt() <= 1.0e-9 {
                return Err(WorkerError::invalid_parameter(
                    "step",
                    format!("Feature `{feature_id}` linear pattern step must be non-zero"),
                )
                .feature(feature_id));
            }
            (1..count).map(|index| scale(step, index as f64)).collect()
        }
        "path" => {
            let path = params.get("path").filter(|value| !value.is_null()).ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "path",
                    format!("Feature `{feature_id}` path pattern needs a path"),
                )
                .feature(feature_id)
            })?;
            let positions = parse_pattern_positions(path, count, feature_id)?;
            positions.into_iter().skip(1).collect()
        }
        "circular" => {
            let center = parse_vec3_optional(params, "center", feature_id)?;
            if center[0].abs() > TOL_MM || center[1].abs() > TOL_MM {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` circular pattern requires an axis-z pattern centred at the origin"
                    ),
                )
                .feature(feature_id));
            }
            let axis = match params.get("axis") {
                None | Some(Value::Null) => "z",
                Some(Value::String(axis)) => axis.as_str(),
                Some(_) => {
                    return Err(WorkerError::invalid_parameter(
                        "axis",
                        format!("Feature `{feature_id}` parameter `axis` must be a string"),
                    )
                    .feature(feature_id));
                }
            };
            if axis != "z" {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` circular pattern only supports the z axis by the candidate kernel"
                    ),
                )
                .feature(feature_id));
            }
            let angle = match params.get("angle") {
                None | Some(Value::Null) => 360.0 / count as f64,
                Some(value) => value
                    .as_f64()
                    .filter(|value| value.is_finite() && *value > 0.0)
                    .ok_or_else(|| {
                        WorkerError::invalid_parameter(
                            "angle",
                            format!(
                                "Feature `{feature_id}` circular pattern angle must be a positive finite number"
                            ),
                        )
                        .feature(feature_id)
                    })?,
            };
            if ((angle * count as f64) - 360.0).abs() > 1.0e-6 * 360.0
                || angle <= 1.0e-9
            {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` circular pattern must distribute its count evenly over a full turn by the candidate kernel"
                    ),
                )
                .feature(feature_id));
            }
            return match existing {
                Shape::Extrude(seed) => {
                    crate::rotor::CircularBladesShape::new(seed.clone(), count, feature_id)
                        .map(Shape::CircularBlades)
                }
                Shape::Box(_) => Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` circular pattern is not supported on box primitives by the candidate kernel"
                    ),
                )
                .feature(feature_id)),
                other => Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` circular pattern is only supported on axis-z rectangular blade extrusions by the candidate kernel, not {}",
                        other.kind()
                    ),
                )
                .feature(feature_id)),
            };
        }
        other => {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` pattern kind `{other}` is not supported by the candidate kernel"
                ),
            )
            .feature(feature_id));
        }
    };
    if let Shape::Box(base) = existing {
        return apply_box_pattern(base, &offsets, feature_id);
    }
    // Generic shapes keep separate copies in a compound when their bounds are
    // disjoint; overlapping non-box patterns are not supported.
    let existing_bounds = existing.bounds();
    let mut bounds = vec![existing_bounds];
    for offset in &offsets {
        let translated = existing_bounds.translated(*offset);
        for other in &bounds {
            let separated = (0..3).any(|axis| {
                translated.max[axis] < other.min[axis] - 1.0e-9
                    || other.max[axis] < translated.min[axis] - 1.0e-9
            });
            if !separated {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` pattern overlaps existing {} geometry; overlapping patterns are only supported on box primitives by the candidate kernel",
                        existing.kind()
                    ),
                )
                .feature(feature_id));
            }
        }
        bounds.push(translated);
    }
    let mut shapes = vec![existing.clone()];
    for offset in offsets {
        shapes.push(Shape::Transformed(Box::new(
            crate::transform::TransformedShape::wrap(existing.clone(), Mat3::IDENTITY, offset),
        )));
    }
    Ok(Shape::Compound(crate::compound::CompoundShape::new(shapes)))
}

fn process_feature(
    feature: &Value,
    existing: &Option<Shape>,
) -> Result<Option<Shape>, WorkerError> {
    let object = feature
        .as_object()
        .ok_or_else(|| WorkerError::simple("Plan feature must be an object"))?;
    let feature_id = object
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_owned();
    let kind = object.get("kind").and_then(Value::as_str).unwrap_or("");
    if !matches!(
        kind,
        "box"
            | "cylinder"
            | "sphere"
            | "cone"
            | "hole"
            | "hole_pattern"
            | "counterbore"
            | "countersink"
            | "pocket"
            | "offset"
            | "extrude"
            | "revolve"
            | "sweep"
            | "loft"
            | "chamfer"
            | "fillet"
            | "shell"
            | "transform"
            | "pattern"
            | "thread"
            | "split"
            | "plane"
    ) {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` kind `{kind}` is not supported by the candidate kernel"
            ),
        )
        .feature(&feature_id));
    }
    let is_cut = matches!(
        kind,
        "hole" | "hole_pattern" | "counterbore" | "countersink" | "pocket"
    );
    let default_operation = if is_cut || kind == "thread" {
        "cut"
    } else if kind == "split" {
        "split"
    } else {
        "add"
    };
    let operation = object
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or(default_operation);
    if kind == "box" {
        if !matches!(operation, "add" | "fuse" | "cut" | "intersect" | "split") {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` is not supported for box"
                ),
            )
            .feature(&feature_id));
        }
    } else if kind == "split" || kind == "plane" {
        if !matches!(operation, "split" | "add") {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` is not supported for {kind}"
                ),
            )
            .feature(&feature_id));
        }
    } else if is_cut {
        if operation != "cut" {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` is not supported for {kind}"
                ),
            )
            .feature(&feature_id));
        }
    } else if kind == "transform" {
        if operation != "add" {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` is not supported for transform"
                ),
            )
            .feature(&feature_id));
        }
    } else if kind == "extrude" {
        if !matches!(operation, "add" | "fuse" | "cut" | "intersect" | "split") {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` is not supported for extrude"
                ),
            )
            .feature(&feature_id));
        }
    } else if kind == "sweep" {
        if !matches!(operation, "add" | "fuse" | "cut" | "intersect" | "split") {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` is not supported for sweep"
                ),
            )
            .feature(&feature_id));
        }
    } else if kind == "cylinder" {
        if !matches!(operation, "add" | "fuse" | "cut" | "intersect" | "split") {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` is not supported for cylinder"
                ),
            )
            .feature(&feature_id));
        }
    } else if kind == "sphere" {
        if !matches!(operation, "add" | "fuse" | "cut" | "intersect" | "split") {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` is not supported for sphere"
                ),
            )
            .feature(&feature_id));
        }
    } else if matches!(kind, "cone" | "revolve" | "loft") {
        if !matches!(operation, "add" | "fuse" | "cut" | "intersect" | "split") {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` is not supported for {kind}"
                ),
            )
            .feature(&feature_id));
        }
    } else if kind == "thread" {
        if !matches!(operation, "add" | "cut") {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` is not supported for thread"
                ),
            )
            .feature(&feature_id));
        }
    } else if operation != "add" {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` operation `{operation}` is not supported by the candidate kernel"
            ),
        )
        .feature(&feature_id));
    }
    let params = object
        .get("params")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            WorkerError::invalid_parameter(
                "params",
                format!("Feature `{feature_id}` params must be an object"),
            )
            .feature(&feature_id)
        })?;
    if kind == "sweep" && operation == "cut" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` cuts existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        return match apply_sweep_cut(existing, params, &feature_id) {
            Ok(shape) => Ok(Some(shape)),
            Err(err) if err.code == "UNSUPPORTED_OPERATION" => {
                let tool = parse_sweep(params, &feature_id)?;
                crate::brep::brep_boolean(
                    existing,
                    &tool,
                    cadpad_kernel::boolean::BooleanOp::Cut,
                    &feature_id,
                )
                .map(Some)
            }
            Err(err) => Err(err),
        };
    }
    if kind == "cylinder" && operation == "cut" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` cuts existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        let tool = parse_cylinder(params, &feature_id)?;
        if matches!(existing, Shape::Brep(_)) {
            return crate::brep::brep_boolean(
                existing,
                &Shape::Cylinder(tool),
                cadpad_kernel::boolean::BooleanOp::Cut,
                &feature_id,
            )
            .map(Some);
        }
        return match apply_cylinder_cut(existing, &tool, &feature_id) {
            Ok(shape) => Ok(Some(shape)),
            Err(err) if err.code == "UNSUPPORTED_OPERATION" => crate::brep::brep_boolean(
                existing,
                &Shape::Cylinder(tool),
                cadpad_kernel::boolean::BooleanOp::Cut,
                &feature_id,
            )
            .map(Some),
            Err(err) => Err(err),
        };
    }
    if kind == "thread" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` cuts existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        return apply_thread(existing, params, &feature_id, operation).map(Some);
    }
    if kind == "sphere" && operation == "intersect" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` sphere intersection cuts existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        let sphere = parse_sphere(params, &feature_id)?;
        return match existing {
            Shape::Box(base) => crate::intersections::BoxSphereIntersectionShape::new(
                base,
                &sphere,
                &feature_id,
            )
            .map(Shape::BoxSphereIntersection)
            .map(Some),
            _ => crate::brep::brep_boolean(
                existing,
                &Shape::Sphere(sphere),
                cadpad_kernel::boolean::BooleanOp::Common,
                &feature_id,
            )
            .map(Some),
        };
    }
    if kind == "cylinder" && operation == "intersect" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` cylinder intersection cuts existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        let tool = parse_cylinder(params, &feature_id)?;
        return match existing {
            Shape::Cylinder(base) => match crate::intersections::PerpendicularCylindersShape::new(
                base,
                &tool,
                &feature_id,
            ) {
                Ok(shape) => Ok(Some(Shape::CylinderIntersection(shape))),
                Err(err) if err.code == "UNSUPPORTED_OPERATION" => crate::brep::brep_boolean(
                    existing,
                    &Shape::Cylinder(tool),
                    cadpad_kernel::boolean::BooleanOp::Common,
                    &feature_id,
                )
                .map(Some),
                Err(err) => Err(err),
            },
            _ => crate::brep::brep_boolean(
                existing,
                &Shape::Cylinder(tool),
                cadpad_kernel::boolean::BooleanOp::Common,
                &feature_id,
            )
            .map(Some),
        };
    }
    if kind == "transform" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` transform needs existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        let (rotation, translation) = parse_transform(params, &feature_id)?;
        if rotation == Mat3::IDENTITY && translation == [0.0, 0.0, 0.0] {
            return Ok(Some(existing.clone()));
        }
        return Ok(Some(Shape::Transformed(Box::new(
            crate::transform::TransformedShape::wrap(existing.clone(), rotation, translation),
        ))));
    }
    if kind == "cylinder" {
        let cylinder = parse_cylinder(params, &feature_id)?;
        if let Some(Shape::CircularBlades(blades)) = existing {
            return crate::rotor::RotorShape::from_blades_and_hub(
                blades,
                cylinder,
                &feature_id,
            )
            .map(Shape::Rotor)
            .map(Some);
        }
        if let Some(existing) = existing {
            if matches!(existing, Shape::Brep(_)) || operation == "fuse" {
                return crate::brep::brep_boolean(
                    existing,
                    &Shape::Cylinder(cylinder),
                    cadpad_kernel::boolean::BooleanOp::Fuse,
                    &feature_id,
                )
                .map(Some);
            }
            if operation == "add" {
                return Ok(Some(add_or_fuse(existing, Shape::Cylinder(cylinder), &feature_id)));
            }
        }
    }
    if kind == "pattern" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` pattern repeats existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        return apply_pattern(existing, params, &feature_id).map(Some);
    }
    if kind == "extrude" && operation == "cut" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` cuts existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        let profile = parse_profile(params, &feature_id)?;
        let at = parse_at(params, &feature_id)?;
        let axis = parse_axis(params, &feature_id)?;
        let symmetric = parse_symmetric(params, &feature_id)?;
        let through = parse_bool_param(params, "through", &feature_id)?;
        let until = parse_optional_until(params, &feature_id)?;
        let height = match params.get("height") {
            None | Some(Value::Null) => None,
            Some(_) => Some(parse_length(params, "height", &feature_id, false)?),
        };
        return match crate::extrude_cut::apply_extrude_cut(
            existing,
            &profile,
            at,
            axis,
            through,
            until.as_deref(),
            height,
            symmetric,
            &feature_id,
        ) {
            Ok(shape) => Ok(Some(shape)),
            Err(err) if err.code == "UNSUPPORTED_OPERATION" && until.is_none() => {
                let tool = if through {
                    let bounds = existing.bounds();
                    let axis_idx = axis.index();
                    let span = (bounds.max[axis_idx] - bounds.min[axis_idx]).abs().max(1.0) + 2.0;
                    let mut start = at;
                    start[axis_idx] = bounds.min[axis_idx] - 1.0;
                    let pos_axis = match axis {
                        Axis::X | Axis::NegX => Axis::X,
                        Axis::Y | Axis::NegY => Axis::Y,
                        Axis::Z | Axis::NegZ => Axis::Z,
                    };
                    ExtrudeShape::new(profile, start, pos_axis, span, false, &feature_id)
                } else if let Some(h) = height {
                    ExtrudeShape::new(profile, at, axis, h, symmetric, &feature_id)
                } else {
                    return Err(err);
                };
                crate::brep::brep_boolean(
                    existing,
                    &Shape::Extrude(tool),
                    cadpad_kernel::boolean::BooleanOp::Cut,
                    &feature_id,
                )
                .map(Some)
            }
            Err(err) => Err(err),
        };
    }
    if kind == "extrude" && operation == "intersect" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` intersects existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        let tool = Shape::Extrude(parse_extrude(params, &feature_id)?);
        return crate::brep::brep_boolean(
            existing,
            &tool,
            cadpad_kernel::boolean::BooleanOp::Common,
            &feature_id,
        )
        .map(Some);
    }
    if kind == "extrude" && matches!(operation, "add" | "fuse") {
        let added = Shape::Extrude(parse_extrude(params, &feature_id)?);
        let Some(existing) = existing else {
            return Ok(Some(added));
        };
        // A B-rep bounds query populates its entire display and mass cache.
        // Defer it until overlap actually decides whether to fuse.
        // An accumulated compound is tested child by child: its overall
        // bounds span gaps between disjoint solids.
        let overlaps = || {
            let added_bounds = added.bounds();
            match existing {
                Shape::Compound(compound) => compound
                    .shapes
                    .iter()
                    .any(|child| bounds_interiors_overlap(&child.bounds(), &added_bounds)),
                other => bounds_interiors_overlap(&other.bounds(), &added_bounds),
            }
        };
        if matches!(existing, Shape::Brep(_)) || operation == "fuse" || overlaps() {
            match crate::brep::brep_boolean(
                existing,
                &added,
                cadpad_kernel::boolean::BooleanOp::Fuse,
                &feature_id,
            ) {
                Ok(shape) => return Ok(Some(shape)),
                Err(err)
                    if operation == "add"
                        && !matches!(
                            existing,
                            Shape::Brep(_)
                                | Shape::Box(_)
                                | Shape::BoxWithHoles(_)
                                | Shape::ProfiledBox(_)
                                | Shape::BooleanBox(_)
                        ) =>
                {
                    let _ = err;
                }
                Err(err) => return Err(err),
            }
        }
        if !matches!(
            existing,
            Shape::Box(_)
                | Shape::BoxWithHoles(_)
                | Shape::ProfiledBox(_)
                | Shape::BooleanBox(_)
        ) {
            return Ok(Some(crate::compound::CompoundShape::accumulate_add(
                existing.clone(),
                added,
            )));
        }
        let compound = match existing {
            Shape::Compound(compound) => {
                let mut shapes = compound.shapes.clone();
                shapes.push(added);
                crate::compound::CompoundShape::new(shapes)
            }
            other => crate::compound::CompoundShape::new(vec![other.clone(), added]),
        };
        return Ok(Some(Shape::Compound(compound)));
    }
    if operation == "split" || kind == "split" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `split` needs existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        if kind == "box" && params.contains_key("size") {
            let tool = parse_box(params, &feature_id)?;
            return match crate::booleans::split_shape_by_box_tool(existing, &tool, &feature_id) {
                Ok(shape) => Ok(Some(shape)),
                Err(err) if err.code == "UNSUPPORTED_OPERATION" => {
                    crate::brep::brep_split_by_tool(existing, &Shape::Box(tool), &feature_id)
                        .map(Some)
                }
                Err(err) => Err(err),
            };
        }
        if let Some(tool_obj) = params.get("tool").and_then(Value::as_object)
            && tool_obj.contains_key("size")
        {
            let tool = parse_box(tool_obj, &feature_id)?;
            return match crate::booleans::split_shape_by_box_tool(existing, &tool, &feature_id) {
                Ok(shape) => Ok(Some(shape)),
                Err(err) if err.code == "UNSUPPORTED_OPERATION" => {
                    crate::brep::brep_split_by_tool(existing, &Shape::Box(tool), &feature_id)
                        .map(Some)
                }
                Err(err) => Err(err),
            };
        }
        let plane = parse_split_plane(params, &feature_id)?;
        return match crate::booleans::split_shape_by_plane(existing, plane, &feature_id) {
            Ok(shape) => Ok(Some(shape)),
            Err(err) if err.code == "UNSUPPORTED_OPERATION" => {
                let origin = [
                    plane.normal[0] * plane.offset,
                    plane.normal[1] * plane.offset,
                    plane.normal[2] * plane.offset,
                ];
                crate::brep::brep_split_by_plane(existing, origin, plane.normal, &feature_id)
                    .map(Some)
            }
            Err(err) => Err(err),
        };
    }
    if kind == "box" {
        let tool = parse_box(params, &feature_id)?;
        let Some(existing) = existing else {
            if matches!(operation, "add" | "fuse") {
                return Ok(Some(Shape::Box(tool)));
            }
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` needs existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        if let Shape::BoxWithHoles(holed) = existing
            && operation == "cut"
        {
            return apply_box_cut_to_holed_box(holed, &tool, &feature_id).map(Some);
        }
        if matches!(existing, Shape::Brep(_)) {
            let op = match operation {
                "add" | "fuse" => cadpad_kernel::boolean::BooleanOp::Fuse,
                "cut" => cadpad_kernel::boolean::BooleanOp::Cut,
                "intersect" => cadpad_kernel::boolean::BooleanOp::Common,
                _ => {
                    return Err(WorkerError::new(
                        "UNSUPPORTED_OPERATION",
                        format!(
                            "Feature `{feature_id}` operation `{operation}` is not supported for box"
                        ),
                    )
                    .feature(&feature_id));
                }
            };
            return crate::brep::brep_boolean(existing, &Shape::Box(tool), op, &feature_id)
                .map(Some);
        }
        if !matches!(existing, Shape::Box(_) | Shape::BooleanBox(_))
            && matches!(operation, "add" | "fuse")
        {
            return Ok(Some(add_or_fuse(existing, Shape::Box(tool), &feature_id)));
        }
        let boolean = match existing {
            Shape::Box(base) => BooleanBoxShape::from_box(base),
            Shape::BooleanBox(shape) => shape.clone(),
            _ => {
                let op = match operation {
                    "add" | "fuse" => cadpad_kernel::boolean::BooleanOp::Fuse,
                    "cut" => cadpad_kernel::boolean::BooleanOp::Cut,
                    "intersect" => cadpad_kernel::boolean::BooleanOp::Common,
                    _ => {
                        return Err(WorkerError::new(
                            "UNSUPPORTED_OPERATION",
                            format!(
                                "Feature `{feature_id}` operation `{operation}` is not supported for box"
                            ),
                        )
                        .feature(&feature_id));
                    }
                };
                return crate::brep::brep_boolean(existing, &Shape::Box(tool), op, &feature_id)
                    .map(Some);
            }
        };
        let result = boolean.apply(&tool, operation, &feature_id)?;
        return Ok(Some(Shape::BooleanBox(result)));
    }
    if kind == "chamfer" || kind == "fillet" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` ({kind}) needs existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        return crate::finish::apply_finish(existing, kind, &feature_id, params).map(Some);
    }
    if kind == "shell" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` (shell) needs existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        let thickness = params
            .get("thickness")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "thickness",
                    format!(
                        "Feature `{feature_id}` (shell) failed: parameter `thickness` must be a finite number"
                    ),
                )
                .feature(&feature_id)
            })?;
        let faces = match params.get("faces") {
            None | Some(Value::Null) => "top",
            Some(Value::String(value)) => value.as_str(),
            Some(_) => {
                return Err(WorkerError::invalid_parameter(
                    "faces",
                    format!(
                        "Feature `{feature_id}` (shell) failed: parameter `faces` must be a selector string"
                    ),
                )
                .feature(&feature_id));
            }
        };
        match existing {
            Shape::Box(base) => {
                return ShellBoxShape::new(base, thickness, faces, &feature_id)
                    .map(Shape::ShellBox)
                    .map(Some);
            }
            Shape::Cylinder(cylinder) => {
                return ShellPrismShape::from_cylinder(
                    cylinder,
                    thickness,
                    faces,
                    &feature_id,
                )
                .map(Shape::ShellPrism)
                .map(Some);
            }
            Shape::Extrude(extrude) => {
                return ShellPrismShape::from_extrude(
                    extrude,
                    thickness,
                    faces,
                    &feature_id,
                    ShellPrismBaseKind::Extrude,
                    None,
                )
                .map(Shape::ShellPrism)
                .map(Some);
            }
            Shape::ProfiledBox(profiled) => {
                let crate::finish::ProfiledBoxKind::Rounded {
                    finish_id,
                    hole_feature_id,
                    hole_centers,
                    ..
                } = &profiled.kind
                else {
                    return Err(WorkerError::new(
                        "UNSUPPORTED_OPERATION",
                        format!(
                            "Feature `{feature_id}` (shell) cannot finish a profiled box variant; shell on profiled boxes requires filleted vertical outer edges"
                        ),
                    )
                    .feature(&feature_id));
                };
                if !hole_centers.is_empty() || hole_feature_id.is_some() {
                    return Err(WorkerError::new(
                        "UNSUPPORTED_OPERATION",
                        format!(
                            "Feature `{feature_id}` (shell) cannot finish a holed rounded box by the candidate kernel"
                        ),
                    )
                    .feature(&feature_id));
                }
                if profiled.extrude.axis != Axis::Z {
                    return Err(WorkerError::new(
                        "UNSUPPORTED_OPERATION",
                        format!(
                            "Feature `{feature_id}` (shell) currently supports only z-axis extrusions by the candidate kernel"
                        ),
                    )
                    .feature(&feature_id));
                }
                let origin = [
                    profiled.extrude.at[0],
                    profiled.extrude.at[1],
                    profiled.extrude.at[2] + profiled.extrude.start_offset,
                ];
                return ShellPrismShape::new(
                    profiled.extrude.profile.clone(),
                    origin,
                    profiled.extrude.height,
                    thickness,
                    faces,
                    &profiled.base.feature_id,
                    &feature_id,
                    ShellPrismBaseKind::Box,
                    Some(finish_id.clone()),
                )
                .map(Shape::ShellPrism)
                .map(Some);
            }
            Shape::Sphere(sphere) => {
                if faces != "top" {
                    return Err(WorkerError::new(
                        "SHELL_FAILED",
                        format!(
                            "Feature `{feature_id}` (shell) could not be built for thickness={thickness} mm on a sphere with faces={faces:?}"
                        ),
                    )
                    .feature(&feature_id)
                    .with_param("thickness"));
                }
                let radius = sphere.radius - thickness;
                if !(radius.is_finite() && radius > TOL_MM) {
                    return Err(WorkerError::new(
                        "SHELL_THICKNESS_COLLAPSES",
                        format!(
                            "Feature `{feature_id}` (shell) could not be built: thickness={thickness} mm collapses sphere radius={} mm",
                            sphere.radius
                        ),
                    )
                    .feature(&feature_id)
                    .with_param("thickness"));
                }
                return Ok(Some(Shape::Sphere(SphereShape {
                    center: sphere.center,
                    radius,
                    feature_id: sphere.feature_id.clone(),
                })));
            }
            _ => {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` (shell) cannot finish {}; shell supports box, z-axis cylinder, z-axis extrusion/profile or sphere primitives by the candidate kernel",
                        existing.kind()
                    ),
                )
                .feature(&feature_id));
            }
        }
    }
    if is_cut {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` cuts existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        if kind == "hole_pattern" {
            return match existing {
                Shape::Box(base) if parse_blind_depth(params, &feature_id)?.is_none() => {
                    parse_hole_pattern(base, params, &feature_id)
                        .map(Shape::ProfiledBox)
                        .map(Some)
                }
                _ => apply_hole_pattern_brep(existing, params, &feature_id).map(Some),
            };
        }
        if kind == "hole" {
            let hole = parse_hole(params, &feature_id)?;
            return match existing {
                // The analytic holed shapes below are all through-cut.
                _ if !hole.through => cut_hole_brep(existing, &hole).map(Some),
                Shape::Box(base) => {
                    validate_outer_circle(base, &hole, hole.radius, &feature_id)?;
                    Ok(Some(Shape::BoxWithHoles(HoledBoxShape {
                        base: base.clone(),
                        hole,
                    })))
                }
                Shape::Cylinder(cylinder) => {
                    validate_cylinder_hole(cylinder, &hole, &feature_id)?;
                    Ok(Some(Shape::CylinderWithHole(CylinderWithHoleShape::new(
                        cylinder.clone(),
                        hole,
                    ))))
                }
                Shape::Rotor(rotor) => {
                    let updated = rotor.with_bore(hole, &feature_id)?;
                    Ok(Some(Shape::Rotor(updated)))
                }
                Shape::BoxWithHoles(holed)
                    if holed.hole.positive_axis() == Axis::Z && hole.positive_axis() == Axis::Z =>
                {
                    let holes = vec![
                        crate::finish::ProfiledHole {
                            feature_id: holed.hole.feature_id.clone(),
                            center: [holed.hole.at[0], holed.hole.at[1]],
                            radius: holed.hole.radius,
                        },
                        crate::finish::ProfiledHole {
                            feature_id: hole.feature_id.clone(),
                            center: [hole.at[0], hole.at[1]],
                            radius: hole.radius,
                        },
                    ];
                    crate::finish::ProfiledBoxShape::multi_hole(&holed.base, holes)
                        .map(Shape::ProfiledBox)
                        .map(Some)
                }
                Shape::ProfiledBox(profiled)
                    if hole.positive_axis() == Axis::Z
                        && matches!(
                            profiled.kind,
                            crate::finish::ProfiledBoxKind::MultiHole { .. }
                        ) =>
                {
                    let crate::finish::ProfiledBoxKind::MultiHole { holes } = &profiled.kind else {
                        unreachable!("guarded by the match arm")
                    };
                    let mut holes = holes.clone();
                    holes.push(crate::finish::ProfiledHole {
                        feature_id: hole.feature_id.clone(),
                        center: [hole.at[0], hole.at[1]],
                        radius: hole.radius,
                    });
                    crate::finish::ProfiledBoxShape::multi_hole(&profiled.base, holes)
                        .map(Shape::ProfiledBox)
                        .map(Some)
                }
                _ => cut_hole_brep(existing, &hole).map(Some),
            };
        }
        let base = match existing {
            Shape::Box(base) => base.clone(),
            _ => {
                return apply_machined_cut_brep(existing, kind, params, &feature_id).map(Some);
            }
        };
        let shape = match kind {
            "counterbore" => parse_counterbore(params, &feature_id, &base)?,
            "countersink" => parse_countersink(params, &feature_id, &base)?,
            _ => parse_pocket(params, &feature_id, &base)?,
        };
        return Ok(Some(Shape::FeatureBox(shape)));
    }
    if kind == "offset" {
        let Some(existing) = existing else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` offsets existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        return apply_offset(params, &feature_id, existing).map(Some);
    }
    if matches!(kind, "sphere" | "cone" | "revolve" | "loft" | "sweep")
        && matches!(operation, "add" | "fuse" | "cut" | "intersect")
    {
        let tool = match kind {
            "sphere" => Shape::Sphere(parse_sphere(params, &feature_id)?),
            "cone" => Shape::Cone(parse_cone(params, &feature_id)?),
            "revolve" => Shape::Revolve(parse_revolve(params, &feature_id)?),
            "loft" => Shape::Loft(parse_loft(params, &feature_id)?),
            "sweep" => parse_sweep(params, &feature_id)?,
            _ => unreachable!(),
        };
        if kind == "sweep"
            && matches!(operation, "add" | "fuse")
            && let Some(existing) = existing
            && matches!(&tool, Shape::HelixSweep(helix) if helix.polygon_profile().is_some())
        {
            match apply_sweep_add(existing, params, &feature_id) {
                Ok(shape) => return Ok(Some(shape)),
                Err(err) if err.code == "UNSUPPORTED_OPERATION" => {}
                Err(err) => return Err(err),
            }
        }
        let Some(existing) = existing else {
            if matches!(operation, "add" | "fuse") {
                return Ok(Some(tool));
            }
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operation `{operation}` needs existing geometry; the first feature must add material"
                ),
            )
            .feature(&feature_id));
        };
        let bop = match operation {
            "add" | "fuse" => cadpad_kernel::boolean::BooleanOp::Fuse,
            "cut" => cadpad_kernel::boolean::BooleanOp::Cut,
            "intersect" => cadpad_kernel::boolean::BooleanOp::Common,
            _ => unreachable!(),
        };
        return crate::brep::brep_boolean(existing, &tool, bop, &feature_id).map(Some);
    }
    if existing.is_some() {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` adds to existing geometry; multiple additive features are not supported by the candidate kernel"
            ),
        )
        .feature(&feature_id));
    }
    let shape = match kind {
        "box" => Shape::Box(parse_box(params, &feature_id)?),
        "cylinder" => Shape::Cylinder(parse_cylinder(params, &feature_id)?),
        "sphere" => Shape::Sphere(parse_sphere(params, &feature_id)?),
        "cone" => Shape::Cone(parse_cone(params, &feature_id)?),
        "extrude" => Shape::Extrude(parse_extrude(params, &feature_id)?),
        "sweep" => parse_sweep(params, &feature_id)?,
        "loft" => Shape::Loft(parse_loft(params, &feature_id)?),
        _ => Shape::Revolve(parse_revolve(params, &feature_id)?),
    };
    Ok(Some(shape))
}

fn thread_base_cylinder(
    existing: &Shape,
    feature_id: &str,
) -> Result<(CylinderShape, Option<f64>), WorkerError> {
    match existing {
        Shape::Cylinder(cylinder) => Ok((cylinder.clone(), None)),
        Shape::CylinderWithHole(holed) => {
            let cylinder = &holed.cylinder;
            let d = cylinder.axis.direction();
            let delta = sub(holed.hole_base(), cylinder.base);
            let axial = dot(delta, d);
            let lateral = sub(delta, scale(d, axial));
            let parallel = dot(d, holed.hole.axis.direction()).abs();
            if dot(lateral, lateral).sqrt() > 1.0e-6 || (parallel - 1.0).abs() > 1.0e-6 {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` thread requires a coaxial through bore by the candidate kernel"
                    ),
                )
                .feature(feature_id));
            }
            Ok((cylinder.clone(), Some(holed.hole.radius)))
        }
        other => Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` thread cuts a {}; threads are only supported on cylinders by the candidate kernel",
                other.kind()
            ),
        )
        .feature(feature_id)),
    }
}

fn apply_sweep_cut(
    existing: &Shape,
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let (cylinder, bore) = thread_base_cylinder(existing, feature_id)?;
    let parsed = parse_sweep(params, feature_id)?;
    let Shape::HelixSweep(helix) = parsed else {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` sweep cut requires a helix path by the candidate kernel"
            ),
        )
        .feature(feature_id));
    };
    let cylinder_dir = cylinder.axis.direction();
    if dot(helix.normal, cylinder_dir) < 1.0 - 1.0e-9 {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` helix sweep cut axis must match the cylinder axis by the candidate kernel"
            ),
        )
        .feature(feature_id));
    }
    let profile = helix.polygon_profile().map(<[[f64; 2]]>::to_vec);
    // A polygon groove that opens into the bore wall cuts the inner surface.
    let outer = profile.is_none()
        || bore.is_none_or(|radius| helix.radius + helix.x_min > radius + 1.0e-9);
    let groove = HelixGroove {
        feature_id: feature_id.to_owned(),
        center: helix.center,
        axis: cylinder.axis,
        path_radius: helix.radius,
        lead: helix.lead,
        height: helix.height,
        handedness: helix.handed,
        start_angle: helix.start_angle,
        x_min: helix.x_min,
        x_max: helix.x_max,
        y_min: helix.y_min,
        y_max: helix.y_max,
        outer,
        profile,
    };
    ThreadedCylinderShape::new(cylinder, bore, vec![groove], feature_id, "surface")
        .map(Shape::ThreadedCylinder)
}

/// Add a polygon-profile helical ridge onto a coaxial cylinder as an external
/// thread. Other profiles and bases report `UNSUPPORTED_OPERATION` so the
/// caller can fall back to the general boolean path.
fn apply_sweep_add(
    existing: &Shape,
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let unsupported = |message: String| {
        WorkerError::new("UNSUPPORTED_OPERATION", message).feature(feature_id)
    };
    let parsed = parse_sweep(params, feature_id)?;
    let Shape::HelixSweep(helix) = parsed else {
        return Err(unsupported(format!(
            "Feature `{feature_id}` sweep add requires a helix path by the candidate kernel"
        )));
    };
    let Some(profile) = helix.polygon_profile().map(<[[f64; 2]]>::to_vec) else {
        return Err(unsupported(format!(
            "Feature `{feature_id}` helix sweep add onto a cylinder requires a polygon profile by the candidate kernel"
        )));
    };
    if let Shape::Compound(compound) = existing {
        let mut selected = None;
        for (index, child) in compound.shapes.iter().enumerate() {
            let Shape::Cylinder(cylinder) = child else {
                continue;
            };
            let direction = cylinder.axis.direction();
            let axial_direction = dot(direction, helix.normal);
            if axial_direction.abs() < 1.0 - 1.0e-9 {
                continue;
            }
            let delta = sub(helix.center, cylinder.base);
            let axial = dot(delta, direction);
            let lateral = sub(delta, scale(direction, axial));
            if dot(lateral, lateral).sqrt() > 1.0e-6 {
                continue;
            }
            let end = axial + axial_direction * helix.height;
            let (low, high) = (axial.min(end), axial.max(end));
            if low < -1.0e-6 || high > cylinder.height + 1.0e-6 {
                continue;
            }
            selected = Some(index);
            break;
        }
        if let Some(index) = selected {
            let tool = Shape::HelixSweep(helix.clone());
            let fused = crate::brep::brep_boolean(
                &compound.shapes[index],
                &tool,
                cadpad_kernel::boolean::BooleanOp::Fuse,
                feature_id,
            )?;
            let mut updated = compound.clone();
            updated.shapes[index] = fused;
            return Ok(Shape::Compound(updated));
        }
    }
    let (cylinder, bore) = thread_base_cylinder(existing, feature_id)?;
    let cylinder_dir = cylinder.axis.direction();
    if dot(helix.normal, cylinder_dir) < 1.0 - 1.0e-9 {
        return Err(unsupported(format!(
            "Feature `{feature_id}` helix sweep add axis must match the cylinder axis by the candidate kernel"
        )));
    }
    let groove = HelixGroove {
        feature_id: feature_id.to_owned(),
        center: helix.center,
        axis: cylinder.axis,
        path_radius: helix.radius,
        lead: helix.lead,
        height: helix.height,
        handedness: helix.handed,
        start_angle: helix.start_angle,
        x_min: helix.x_min,
        x_max: helix.x_max,
        y_min: helix.y_min,
        y_max: helix.y_max,
        outer: true,
        profile: Some(profile),
    };
    ThreadedCylinderShape::new_additive(cylinder, bore, vec![groove], feature_id, "side")
        .map(Shape::ThreadedCylinder)
}

struct ThreadSpec {
    diameter: f64,
    pitch: f64,
    length: f64,
    depth: f64,
    starts: usize,
    handedness: f64,
    internal: bool,
    at: [f64; 3],
    axis: Axis,
}

fn parse_thread_spec(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<ThreadSpec, WorkerError> {
    let invalid = |param: &str, message: String| {
        WorkerError::invalid_parameter(param, message).feature(feature_id)
    };
    let positive = |name: &str| -> Result<f64, WorkerError> {
        let value = params
            .get(name)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0)
            .ok_or_else(|| {
                invalid(
                    name,
                    format!(
                        "Feature `{feature_id}` thread parameter `{name}` must be a positive finite number"
                    ),
                )
            })?;
        Ok(value)
    };
    let diameter = positive("diameter")?;
    let pitch = positive("pitch")?;
    let length = positive("length")?;
    let depth = positive("depth")?;
    if depth >= diameter * 0.5 {
        return Err(invalid(
            "depth",
            format!(
                "Feature `{feature_id}` thread depth must be less than half the major diameter"
            ),
        ));
    }
    let starts = match params.get("starts") {
        None | Some(Value::Null) => 1usize,
        Some(Value::Number(number)) => {
            let value = number.as_u64().or_else(|| {
                number
                    .as_f64()
                    .filter(|value| value.is_finite() && value.fract() == 0.0 && *value >= 0.0)
                    .map(|value| value as u64)
            });
            match value {
                Some(value) if (1..=8).contains(&value) => value as usize,
                _ => {
                    return Err(invalid(
                        "starts",
                        format!("Feature `{feature_id}` thread starts must be between 1 and 8"),
                    ));
                }
            }
        }
        Some(_) => {
            return Err(invalid(
                "starts",
                format!("Feature `{feature_id}` thread starts must be an integer"),
            ));
        }
    };
    let handedness = match params.get("handedness") {
        None | Some(Value::Null) => 1.0,
        Some(Value::String(text)) if text == "right" => 1.0,
        Some(Value::String(text)) if text == "left" => -1.0,
        Some(_) => {
            return Err(invalid(
                "handedness",
                format!("Feature `{feature_id}` thread handedness must be right or left"),
            ));
        }
    };
    let internal = match params.get("internal") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(invalid(
                "internal",
                format!("Feature `{feature_id}` thread parameter `internal` must be a boolean"),
            ));
        }
    };
    Ok(ThreadSpec {
        diameter,
        pitch,
        length,
        depth,
        starts,
        handedness,
        internal,
        at: parse_at(params, feature_id)?,
        axis: parse_axis(params, feature_id)?,
    })
}

fn positive_axis(axis: Axis) -> Axis {
    match axis {
        Axis::X | Axis::NegX => Axis::X,
        Axis::Y | Axis::NegY => Axis::Y,
        Axis::Z | Axis::NegZ => Axis::Z,
    }
}

fn apply_cylinder_cut(
    existing: &Shape,
    tool: &CylinderShape,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let tool_positive = positive_axis(tool.axis);
    let tool_dir = tool.axis.direction();
    let fallback = || {
        crate::compound::CompoundShape::add_cut(existing, Shape::Cylinder(tool.clone()))
    };
    match existing {
        Shape::Cylinder(base) => {
            if base.axis.index() != tool.axis.index()
                || dot(base.axis.direction(), tool_dir).abs() < 1.0 - 1.0e-9
            {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` cylinder cut axis `{}` is not parallel to the cylinder axis `{}`",
                        tool.axis.as_str(),
                        base.axis.as_str()
                    ),
                )
                .feature(feature_id));
            }
            let d = base.axis.direction();
            let tool_a = dot(sub(tool.base, base.base), d);
            let tool_b = tool_a + dot(tool_dir, d) * tool.height;
            let (low, high) = (tool_a.min(tool_b), tool_a.max(tool_b));
            if low > 1.0e-6 || high < base.height - 1.0e-6 || tool.radius >= base.radius - 1.0e-9
            {
                return Ok(fallback());
            }
            let hole = HoleSpec {
                feature_id: feature_id.to_owned(),
                at: tool.base,
                radius: tool.radius,
                axis: tool_positive,
                through: true,
                depth: None,
            };
            // The analytic holed cylinder needs the hole inside the cross-section.
            // A cut that breaks through the rim (a scallop) is still a valid cut;
            // it goes to the general boolean like any other non-hole cut.
            if validate_cylinder_hole(base, &hole, feature_id).is_err() {
                return Ok(fallback());
            }
            Ok(Shape::CylinderWithHole(CylinderWithHoleShape::new(
                base.clone(),
                hole,
            )))
        }
        Shape::Box(base) => {
            let ai = tool.axis.index();
            let a = tool.base[ai];
            let b = a + tool_dir[ai] * tool.height;
            let (low, high) = (a.min(b), a.max(b));
            if low > base.min[ai] + 1.0e-6 || high < base.max[ai] - 1.0e-6 {
                return Ok(fallback());
            }
            let hole = HoleSpec {
                feature_id: feature_id.to_owned(),
                at: tool.base,
                radius: tool.radius,
                axis: tool_positive,
                through: true,
                depth: None,
            };
            // Likewise a cut that breaks through a box side (a notch) is a
            // general boolean, not an analytic hole.
            if validate_outer_circle(base, &hole, hole.radius, feature_id).is_err() {
                return Ok(fallback());
            }
            Ok(Shape::BoxWithHoles(HoledBoxShape {
                base: base.clone(),
                hole,
            }))
        }
        _ => Ok(fallback()),
    }
}

fn threaded_cylinder_grooves(
    spec: &ThreadSpec,
    axis: Axis,
    radial_lo: f64,
    radial_hi: f64,
    axial_width: f64,
    outer: bool,
    feature_id: &str,
) -> Vec<HelixGroove> {
    let path_radius = 0.5 * (radial_lo + radial_hi);
    let half_width = 0.5 * (radial_hi - radial_lo);
    let lead = spec.pitch * spec.starts as f64;
    (0..spec.starts)
        .map(|index| HelixGroove {
            feature_id: feature_id.to_owned(),
            center: spec.at,
            axis,
            path_radius,
            lead,
            height: spec.length,
            handedness: spec.handedness,
            start_angle: std::f64::consts::TAU * index as f64 / spec.starts as f64,
            x_min: -half_width,
            x_max: half_width,
            y_min: -axial_width * 0.5,
            y_max: axial_width * 0.5,
            outer,
            profile: None,
        })
        .collect()
}

fn build_thread_cut_on_cylinder(
    cylinder: CylinderShape,
    bore_in: Option<f64>,
    spec: &ThreadSpec,
    feature_id: &str,
) -> Result<ThreadedCylinderShape, WorkerError> {
    let invalid = |param: &str, message: String| {
        WorkerError::invalid_parameter(param, message).feature(feature_id)
    };
    if cylinder.axis != spec.axis {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` thread axis must match the cylinder axis by the candidate kernel"
            ),
        )
        .feature(feature_id));
    }
    let major = spec.diameter * 0.5;
    let mut bore = bore_in;
    let (radial_lo, radial_hi, outer) = if spec.internal {
        let bore_radius = match bore {
            Some(radius) => radius,
            None => {
                let radius = (major - spec.depth).clamp(1.0e-6, cylinder.radius - 1.0e-6);
                bore = Some(radius);
                radius
            }
        };
        let outer = major.min(cylinder.radius);
        if outer <= bore_radius + 1.0e-9 {
            return Err(invalid(
                "diameter",
                format!(
                    "Feature `{feature_id}` internal thread major diameter must exceed the bore diameter"
                ),
            ));
        }
        (bore_radius, outer, false)
    } else {
        let minor = (major - spec.depth).max(0.0).min(cylinder.radius - 1.0e-9);
        if minor >= cylinder.radius - 1.0e-9 {
            return Err(invalid(
                "depth",
                format!(
                    "Feature `{feature_id}` thread depth leaves no material to cut on the cylinder"
                ),
            ));
        }
        (minor, cylinder.radius, true)
    };
    let grooves = threaded_cylinder_grooves(
        spec,
        cylinder.axis,
        radial_lo,
        radial_hi,
        spec.pitch * 0.5,
        outer,
        feature_id,
    );
    ThreadedCylinderShape::new(cylinder, bore, grooves, feature_id, "side")
}

fn add_thread_to_cylinder(
    cylinder: CylinderShape,
    spec: &ThreadSpec,
    feature_id: &str,
) -> Result<ThreadedCylinderShape, WorkerError> {
    let invalid = |param: &str, message: String| {
        WorkerError::invalid_parameter(param, message).feature(feature_id)
    };
    if cylinder.axis != spec.axis {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` thread axis must match the cylinder axis by the candidate kernel"
            ),
        )
        .feature(feature_id));
    }
    let d = cylinder.axis.direction();
    let delta = sub(spec.at, cylinder.base);
    let axial = dot(delta, d);
    let lateral = sub(delta, scale(d, axial));
    if dot(lateral, lateral).sqrt() > 1.0e-6 {
        return Err(invalid(
            "at",
            format!("Feature `{feature_id}` thread helix must be coaxial with the cylinder"),
        ));
    }
    let major = spec.diameter * 0.5;
    let minor = (major - spec.depth).max(0.0);
    if major <= cylinder.radius + 1.0e-9 {
        return Err(invalid(
            "depth",
            format!(
                "Feature `{feature_id}` thread depth leaves no material to add on the cylinder"
            ),
        ));
    }
    let radial_lo = cylinder.radius.max(minor);
    if major <= radial_lo + 1.0e-9 {
        return Err(invalid(
            "depth",
            format!(
                "Feature `{feature_id}` thread depth leaves no material to add on the cylinder"
            ),
        ));
    }
    let grooves = threaded_cylinder_grooves(
        spec,
        cylinder.axis,
        radial_lo,
        major,
        spec.pitch * 0.72,
        true,
        feature_id,
    );
    ThreadedCylinderShape::new_additive(cylinder, None, grooves, feature_id, "side")
}

fn build_internal_thread_tool(
    spec: &ThreadSpec,
    feature_id: &str,
) -> Result<ThreadedCylinderShape, WorkerError> {
    let major = spec.diameter * 0.5;
    let minor = (major - spec.depth).clamp(1.0e-6, major - 1.0e-6);
    let cylinder = CylinderShape::new(
        spec.at,
        major,
        spec.length,
        spec.axis,
        &format!("{feature_id}:base"),
    );
    let grooves = threaded_cylinder_grooves(
        spec,
        spec.axis,
        minor,
        major,
        spec.pitch * 0.5,
        false,
        feature_id,
    );
    ThreadedCylinderShape::new(cylinder, Some(minor), grooves, feature_id, "side")
}

fn coaxial_cylinder_cut_radius(compound: &crate::compound::CompoundShape, axis: Axis) -> Option<f64> {
    compound.cuts.iter().find_map(|cut| match cut {
        Shape::Cylinder(cylinder)
            if cylinder.axis.index() == axis.index()
                && dot(cylinder.axis.direction(), axis.direction()).abs() >= 1.0 - 1.0e-9 =>
        {
            Some(cylinder.radius)
        }
        _ => None,
    })
}

fn add_internal_thread_cut(
    existing: &Shape,
    spec: &ThreadSpec,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let major = spec.diameter * 0.5;
    let Shape::Compound(compound) = existing else {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` internal thread tool requires a compound base by the candidate kernel"
            ),
        )
        .feature(feature_id));
    };
    let mut updated = Shape::Compound(compound.clone());
    let bore_radius = match coaxial_cylinder_cut_radius(compound, spec.axis) {
        Some(radius) => radius,
        None => {
            let radial = (major - spec.depth).clamp(1.0e-6, major - 1.0e-6);
            let bounds = existing.bounds();
            let ai = spec.axis.index();
            let span = (bounds.max[ai] - bounds.min[ai]).abs().max(1.0) + 2.0;
            let mut base = spec.at;
            base[ai] = bounds.min[ai] - 1.0;
            let tool = CylinderShape::new(base, radial, span, positive_axis(spec.axis), feature_id);
            updated = crate::compound::CompoundShape::add_cut(&updated, Shape::Cylinder(tool));
            radial
        }
    };
    if major <= bore_radius + 1.0e-9 {
        return Err(WorkerError::invalid_parameter(
            "diameter",
            format!(
                "Feature `{feature_id}` internal thread major diameter must exceed the bore diameter"
            ),
        )
        .feature(feature_id));
    }
    // Extend the cut slightly into the already-empty bore so its inner wall is
    // not coincident with the existing bore cylinder; the swept solid inside
    // the bore changes nothing while giving the boolean a transverse helix
    // intersection instead of an overlapping coincident face pair.
    let margin = (bore_radius * 0.02).clamp(1.0e-3, 0.05);
    let radial_lo = (bore_radius - margin).max(1.0e-6);
    let radial_hi = major;
    let path_radius = 0.5 * (radial_lo + radial_hi);
    let half_width = 0.5 * (radial_hi - radial_lo);
    let lead = spec.pitch * spec.starts as f64;
    let axial_width = spec.pitch * 0.5;
    for index in 0..spec.starts {
        let start_angle = std::f64::consts::TAU * index as f64 / spec.starts as f64;
        let helix = HelixSweepShape::new_polygon(
            spec.at,
            spec.axis,
            path_radius,
            lead,
            spec.length,
            spec.handedness,
            start_angle,
            vec![
                [-half_width, -axial_width * 0.5],
                [half_width, -axial_width * 0.5],
                [half_width, axial_width * 0.5],
                [-half_width, axial_width * 0.5],
            ],
            feature_id,
        )?;
        updated = crate::compound::CompoundShape::add_cut(&updated, Shape::HelixSweep(helix));
    }
    Ok(updated)
}

fn apply_thread(
    existing: &Shape,
    params: &Map<String, Value>,
    feature_id: &str,
    operation: &str,
) -> Result<Shape, WorkerError> {
    let spec = parse_thread_spec(params, feature_id)?;
    if operation == "add" {
        if spec.internal {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` internal thread add is not supported by the candidate kernel"
                ),
            )
            .feature(feature_id));
        }
        return match existing {
            Shape::Cylinder(cylinder) => {
                add_thread_to_cylinder(cylinder.clone(), &spec, feature_id)
                    .map(Shape::ThreadedCylinder)
            }
            Shape::Compound(compound) => {
                let mut selected: Option<usize> = None;
                for (index, child) in compound.shapes.iter().enumerate() {
                    let Shape::Cylinder(cylinder) = child else {
                        continue;
                    };
                    if cylinder.axis != spec.axis {
                        continue;
                    }
                    let d = cylinder.axis.direction();
                    let delta = sub(spec.at, cylinder.base);
                    let axial = dot(delta, d);
                    let lateral = sub(delta, scale(d, axial));
                    if dot(lateral, lateral).sqrt() > 1.0e-6 {
                        continue;
                    }
                    if axial < -1.0e-6 || axial + spec.length > cylinder.height + 1.0e-6 {
                        continue;
                    }
                    selected = Some(index);
                    break;
                }
                let Some(index) = selected else {
                    return Err(WorkerError::new(
                        "UNSUPPORTED_OPERATION",
                        format!(
                            "Feature `{feature_id}` additive thread needs a coaxial core cylinder by the candidate kernel"
                        ),
                    )
                    .feature(feature_id));
                };
                let Shape::Cylinder(cylinder) = &compound.shapes[index] else {
                    unreachable!();
                };
                let threaded = add_thread_to_cylinder(cylinder.clone(), &spec, feature_id)?;
                let mut updated = compound.clone();
                updated.shapes[index] = Shape::ThreadedCylinder(threaded);
                Ok(Shape::Compound(updated))
            }
            other => Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` adds a thread to a {}; threads are only supported on cylinders and compounds by the candidate kernel",
                    other.kind()
                ),
            )
            .feature(feature_id)),
        };
    }
    match existing {
        Shape::Cylinder(cylinder) => build_thread_cut_on_cylinder(
            cylinder.clone(),
            None,
            &spec,
            feature_id,
        )
        .map(Shape::ThreadedCylinder),
        Shape::CylinderWithHole(_) => {
            let (cylinder, bore) = thread_base_cylinder(existing, feature_id)?;
            build_thread_cut_on_cylinder(cylinder, bore, &spec, feature_id)
                .map(Shape::ThreadedCylinder)
        }
        Shape::Compound(compound) => {
            if spec.internal {
                add_internal_thread_cut(existing, &spec, feature_id)
            } else {
                let mut selected: Option<usize> = None;
                for (index, child) in compound.shapes.iter().enumerate() {
                    let Shape::Cylinder(cylinder) = child else {
                        continue;
                    };
                    if cylinder.axis != spec.axis {
                        continue;
                    }
                    let d = cylinder.axis.direction();
                    let delta = sub(spec.at, cylinder.base);
                    let axial = dot(delta, d);
                    let lateral = sub(delta, scale(d, axial));
                    if dot(lateral, lateral).sqrt() > 1.0e-6 {
                        continue;
                    }
                    if axial < -1.0e-6 || axial + spec.length > cylinder.height + 1.0e-6 {
                        continue;
                    }
                    selected = Some(index);
                    break;
                }
                let Some(index) = selected else {
                    return Err(WorkerError::new(
                        "UNSUPPORTED_OPERATION",
                        format!(
                            "Feature `{feature_id}` thread cut needs a coaxial cylinder by the candidate kernel"
                        ),
                    )
                    .feature(feature_id));
                };
                let Shape::Cylinder(cylinder) = &compound.shapes[index] else {
                    unreachable!();
                };
                let threaded =
                    build_thread_cut_on_cylinder(cylinder.clone(), None, &spec, feature_id)?;
                let mut updated = compound.clone();
                updated.shapes[index] = Shape::ThreadedCylinder(threaded);
                Ok(Shape::Compound(updated))
            }
        }
        other => {
            if spec.internal {
                let tool = build_internal_thread_tool(&spec, feature_id)?;
                Ok(crate::compound::CompoundShape::add_cut(
                    existing,
                    Shape::ThreadedCylinder(tool),
                ))
            } else {
                Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` thread cuts a {}; threads are only supported on cylinders by the candidate kernel",
                        other.kind()
                    ),
                )
                .feature(feature_id))
            }
        }
    }
}

fn validate_outer_circle(
    base: &BoxShape,
    hole: &HoleSpec,
    outer_radius: f64,
    feature_id: &str,
) -> Result<(), WorkerError> {
    let (ui, vi) = hole.uv_indices();
    for index in [ui, vi] {
        let center = hole.at[index];
        if center - outer_radius < base.min[index] - 1.0e-9
            || center + outer_radius > base.max[index] + 1.0e-9
        {
            return Err(WorkerError::invalid_parameter(
                "at",
                format!("Feature `{feature_id}` hole must lie inside the box cross-section"),
            )
            .feature(feature_id));
        }
    }
    Ok(())
}

fn validate_cylinder_hole(
    cylinder: &CylinderShape,
    hole: &HoleSpec,
    feature_id: &str,
) -> Result<(), WorkerError> {
    if hole.positive_axis().index() != cylinder.axis.index() {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` hole axis `{}` is not parallel to the cylinder axis `{}`",
                hole.axis.as_str(),
                cylinder.axis.as_str()
            ),
        )
        .feature(feature_id));
    }
    let (ui, vi) = hole.uv_indices();
    let du = hole.at[ui] - cylinder.base[ui];
    let dv = hole.at[vi] - cylinder.base[vi];
    let offset = (du * du + dv * dv).sqrt();
    if offset + hole.radius >= cylinder.radius - 1.0e-9 {
        return Err(WorkerError::invalid_parameter(
            "at",
            format!(
                "Feature `{feature_id}` hole must lie fully inside the cylinder cross-section"
            ),
        )
        .feature(feature_id));
    }
    Ok(())
}

fn parse_hole_common(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<(HoleSpec, bool), WorkerError> {
    let diameter = parse_length(params, "diameter", feature_id, false)?;
    let at = parse_at(params, feature_id)?;
    let axis = parse_axis(params, feature_id)?;
    let through = match params.get("through") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(WorkerError::invalid_parameter(
                "through",
                format!("Feature `{feature_id}` parameter `through` must be a boolean"),
            )
            .feature(feature_id));
        }
    };
    if !through {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` is a blind hole; the candidate kernel supports through holes on boxes and cylinders"
            ),
        )
        .feature(feature_id));
    }
    Ok((
        HoleSpec {
            feature_id: feature_id.to_owned(),
            at,
            radius: diameter * 0.5,
            axis,
            through,
            depth: None,
        },
        through,
    ))
}

fn parse_counterbore(
    params: &Map<String, Value>,
    feature_id: &str,
    base: &BoxShape,
) -> Result<FeatureBoxShape, WorkerError> {
    let (hole, _) = parse_hole_common(params, feature_id)?;
    let counterbore_diameter = parse_length(params, "counterbore_diameter", feature_id, false)?;
    let depth = parse_length(params, "counterbore_depth", feature_id, false)?;
    let radius = counterbore_diameter * 0.5;
    if radius <= hole.radius {
        return Err(WorkerError::invalid_parameter(
            "counterbore_diameter",
            format!(
                "Feature `{feature_id}` counterbore diameter must exceed the through-hole diameter"
            ),
        )
        .feature(feature_id));
    }
    validate_outer_circle(base, &hole, radius, feature_id)?;
    let span = hole.span(base);
    if depth >= span - 1.0e-9 {
        return Err(WorkerError::invalid_parameter(
            "counterbore_depth",
            format!(
                "Feature `{feature_id}` counterbore depth must be smaller than the box thickness"
            ),
        )
        .feature(feature_id));
    }
    Ok(FeatureBoxShape {
        base: base.clone(),
        feature_id: feature_id.to_owned(),
        hole: Some(hole),
        kind: FeatureBoxKind::Counterbore { radius, depth },
    })
}

fn parse_countersink(
    params: &Map<String, Value>,
    feature_id: &str,
    base: &BoxShape,
) -> Result<FeatureBoxShape, WorkerError> {
    let (hole, _) = parse_hole_common(params, feature_id)?;
    let countersink_diameter = parse_length(params, "countersink_diameter", feature_id, false)?;
    let angle = match params.get("angle") {
        None | Some(Value::Null) => 90.0,
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite() && *number > 0.0 && *number < 180.0)
            .ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "angle",
                    format!("Feature `{feature_id}` parameter `angle` must be in (0, 180)"),
                )
                .feature(feature_id)
            })?,
    };
    let radius = countersink_diameter * 0.5;
    if radius <= hole.radius {
        return Err(WorkerError::invalid_parameter(
            "countersink_diameter",
            format!(
                "Feature `{feature_id}` countersink diameter must exceed the through-hole diameter"
            ),
        )
        .feature(feature_id));
    }
    validate_outer_circle(base, &hole, radius, feature_id)?;
    let half_angle = (angle * 0.5).to_radians();
    let depth = (radius - hole.radius) / half_angle.tan();
    if !depth.is_finite() || depth <= 0.0 {
        return Err(WorkerError::invalid_parameter(
            "angle",
            format!("Feature `{feature_id}` countersink angle does not produce a valid cone"),
        )
        .feature(feature_id));
    }
    let span = hole.span(base);
    if depth > span + 1.0e-9 {
        return Err(WorkerError::invalid_parameter(
            "angle",
            format!("Feature `{feature_id}` countersink depth exceeds the box thickness"),
        )
        .feature(feature_id));
    }
    Ok(FeatureBoxShape {
        base: base.clone(),
        feature_id: feature_id.to_owned(),
        hole: Some(hole),
        kind: FeatureBoxKind::Countersink {
            radius,
            angle_degrees: angle,
            depth,
        },
    })
}

fn parse_pocket(
    params: &Map<String, Value>,
    feature_id: &str,
    base: &BoxShape,
) -> Result<FeatureBoxShape, WorkerError> {
    let size_value = params.get("size").ok_or_else(|| {
        WorkerError::invalid_parameter(
            "size",
            format!("Feature `{feature_id}` parameter `size` must be [x, y]"),
        )
        .feature(feature_id)
    })?;
    let size_array = size_value.as_array().ok_or_else(|| {
        WorkerError::invalid_parameter(
            "size",
            format!("Feature `{feature_id}` parameter `size` must be [x, y]"),
        )
        .feature(feature_id)
    })?;
    if size_array.len() < 2 {
        return Err(WorkerError::invalid_parameter(
            "size",
            format!("Feature `{feature_id}` parameter `size` must be [x, y]"),
        )
        .feature(feature_id));
    }
    let size_numbers = parse_numbers(&size_array[..2], "size", feature_id)?;
    let size = [size_numbers[0], size_numbers[1]];
    if size.iter().any(|value| *value <= 0.0) {
        return Err(WorkerError::invalid_parameter(
            "size",
            format!("Feature `{feature_id}` parameter `size` must be positive"),
        )
        .feature(feature_id));
    }
    let depth = parse_length(params, "depth", feature_id, false)?;
    let at = parse_at(params, feature_id)?;
    let at = [at[0], at[1]];
    let half_x = size[0] * 0.5;
    let half_y = size[1] * 0.5;
    if at[0] - half_x < base.min[0] - 1.0e-9
        || at[0] + half_x > base.max[0] + 1.0e-9
        || at[1] - half_y < base.min[1] - 1.0e-9
        || at[1] + half_y > base.max[1] + 1.0e-9
    {
        return Err(WorkerError::invalid_parameter(
            "at",
            format!("Feature `{feature_id}` pocket must lie inside the box cross-section"),
        )
        .feature(feature_id));
    }
    let span = base.max[2] - base.min[2];
    if depth >= span - 1.0e-9 {
        return Err(WorkerError::invalid_parameter(
            "depth",
            format!("Feature `{feature_id}` pocket depth must be smaller than the box thickness"),
        )
        .feature(feature_id));
    }
    Ok(FeatureBoxShape {
        base: base.clone(),
        feature_id: feature_id.to_owned(),
        hole: None,
        kind: FeatureBoxKind::Pocket { size, at, depth },
    })
}

fn parse_offset_distance(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<f64, WorkerError> {
    let distance = params
        .get("distance")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value != 0.0)
        .ok_or_else(|| {
            WorkerError::invalid_parameter(
                "distance",
                format!("Feature `{feature_id}` parameter `distance` must be a nonzero finite number"),
            )
            .feature(feature_id)
            .with_param("distance")
        })?;
    Ok(distance)
}

fn apply_offset(
    params: &Map<String, Value>,
    feature_id: &str,
    existing: &Shape,
) -> Result<Shape, WorkerError> {
    let distance = parse_offset_distance(params, feature_id)?;
    match existing {
        Shape::Box(base) => {
            if distance > 0.0 {
                let expanded = BoxShape {
                    min: [
                        base.min[0] - distance,
                        base.min[1] - distance,
                        base.min[2] - distance,
                    ],
                    max: [
                        base.max[0] + distance,
                        base.max[1] + distance,
                        base.max[2] + distance,
                    ],
                    feature_id: base.feature_id.clone(),
                };
                let mut roles = Vec::new();
                for (role, face) in [
                    ("x_min", 0usize),
                    ("x_max", 1),
                    ("y_min", 2),
                    ("y_max", 3),
                    ("bottom", 4),
                    ("top", 5),
                ] {
                    roles.push((format!("{}/{role}", base.feature_id), face));
                    if role == "top" || role == "bottom" {
                        roles.push((role.to_owned(), face));
                    }
                }
                for face in 6..26 {
                    roles.push((format!("{feature_id}/surface"), face));
                }
                Ok(Shape::Filleted(Box::new(
                    crate::fillet::FilletedShape::AllEdgesBox(
                        crate::fillet::AllEdgesRoundedBoxShape {
                            base: expanded,
                            radius: distance,
                            finish_id: feature_id.to_owned(),
                            roles,
                        },
                    ),
                )))
            } else {
                let shape = parse_offset(params, feature_id, base)?;
                Ok(Shape::FeatureBox(shape))
            }
        }
        Shape::Sphere(sphere) => {
            let new_radius = sphere.radius + distance;
            if !(new_radius.is_finite() && new_radius > TOL_MM) {
                return Err(WorkerError::new(
                    "OFFSET_COLLAPSES",
                    format!(
                        "Feature `{feature_id}` offset distance={distance} mm collapses sphere radius={} mm",
                        sphere.radius
                    ),
                )
                .feature(feature_id)
                .with_param("distance"));
            }
            Ok(Shape::Sphere(SphereShape {
                center: sphere.center,
                radius: new_radius,
                feature_id: feature_id.to_owned(),
            }))
        }
        Shape::Cylinder(cylinder) => {
            if distance < 0.0 {
                let new_radius = cylinder.radius + distance;
                let new_height = cylinder.height + 2.0 * distance;
                if !(new_radius > TOL_MM && new_height > TOL_MM) {
                    return Err(WorkerError::new(
                        "OFFSET_COLLAPSES",
                        format!(
                            "Feature `{feature_id}` inward offset distance={distance} mm collapses cylinder"
                        ),
                    )
                    .feature(feature_id)
                    .with_param("distance"));
                }
                let dir = cylinder.axis.direction();
                let new_base = add(cylinder.base, scale(dir, -distance));
                Ok(Shape::Cylinder(CylinderShape {
                    base: new_base,
                    radius: new_radius,
                    height: new_height,
                    axis: cylinder.axis,
                    feature_id: feature_id.to_owned(),
                }))
            } else {
                let r = cylinder.radius;
                let h = cylinder.height;
                let d = distance;
                let half_pi = 0.5 * std::f64::consts::PI;
                let profile = Profile {
                    outer: crate::profile::ProfileLoop {
                        segments: vec![
                            ProfileSegment::Line {
                                start: [0.0, -d],
                                end: [r, -d],
                            },
                            ProfileSegment::Arc {
                                center: [r, 0.0],
                                radius: d,
                                start_angle: -half_pi,
                                sweep: half_pi,
                                start: [r, -d],
                                end: [r + d, 0.0],
                            },
                            ProfileSegment::Line {
                                start: [r + d, 0.0],
                                end: [r + d, h],
                            },
                            ProfileSegment::Arc {
                                center: [r, h],
                                radius: d,
                                start_angle: 0.0,
                                sweep: half_pi,
                                start: [r + d, h],
                                end: [r, h + d],
                            },
                            ProfileSegment::Line {
                                start: [r, h + d],
                                end: [0.0, h + d],
                            },
                        ],
                    },
                    holes: Vec::new(),
                };
                Ok(Shape::Revolve(RevolveShape::new(
                    profile,
                    cylinder.base,
                    cylinder.axis,
                    feature_id,
                )?))
            }
        }
        Shape::Extrude(extrude) => {
            if !extrude.profile.holes.is_empty() {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` offset does not support extruded profiles with holes by the candidate kernel"
                    ),
                )
                .feature(feature_id));
            }
            let new_height = extrude.height + 2.0 * distance;
            if new_height <= TOL_MM {
                return Err(WorkerError::new(
                    "OFFSET_COLLAPSES",
                    format!(
                        "Feature `{feature_id}` inward offset distance={distance} mm collapses extrude height"
                    ),
                )
                .feature(feature_id)
                .with_param("distance"));
            }
            let offset_outer =
                crate::shell::offset_polygon_signed(&extrude.profile.outer, distance, feature_id)?;
            let offset_profile = Profile {
                outer: offset_outer,
                holes: Vec::new(),
            };
            if !(offset_profile.area().is_finite() && offset_profile.area() > 1.0e-9) {
                return Err(WorkerError::new(
                    "OFFSET_COLLAPSES",
                    format!(
                        "Feature `{feature_id}` offset distance={distance} mm collapses the profile"
                    ),
                )
                .feature(feature_id)
                .with_param("distance"));
            }
            let dir = extrude.axis.direction();
            let new_at = add(extrude.at, scale(dir, extrude.start_offset - distance));
            Ok(Shape::Extrude(ExtrudeShape::new(
                offset_profile,
                new_at,
                extrude.axis,
                new_height,
                false,
                feature_id,
            )))
        }
        Shape::Brep(brep) => apply_offset_brep(brep, distance, feature_id, params),
        _ => Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` offsets a {}; offset is not supported on this shape by the candidate kernel",
                existing.kind()
            ),
        )
        .feature(feature_id)),
    }
}

fn apply_hole_pattern_brep(
    existing: &Shape,
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let diameter = parse_length(params, "diameter", feature_id, false)?;
    let at = parse_at(params, feature_id)?;
    let columns = parse_positive_count(params, "columns", feature_id)?;
    let rows = parse_positive_count(params, "rows", feature_id)?;
    let spacing_x = parse_spacing(params, "spacing_x", feature_id)?;
    let spacing_y = parse_spacing(params, "spacing_y", feature_id)?;
    let axis = parse_axis(params, feature_id)?;
    if columns > 1 && spacing_x <= 0.0 {
        return Err(WorkerError::invalid_parameter(
            "spacing_x",
            format!(
                "Feature `{feature_id}` parameter `spacing_x` must be positive for multiple columns"
            ),
        )
        .feature(feature_id));
    }
    if rows > 1 && spacing_y <= 0.0 {
        return Err(WorkerError::invalid_parameter(
            "spacing_y",
            format!(
                "Feature `{feature_id}` parameter `spacing_y` must be positive for multiple rows"
            ),
        )
        .feature(feature_id));
    }
    if columns.checked_mul(rows).is_none_or(|count| count > 1024) {
        return Err(WorkerError::invalid_parameter(
            "columns",
            format!("Feature `{feature_id}` hole_pattern supports at most 1024 holes"),
        )
        .feature(feature_id));
    }
    let depth = parse_blind_depth(params, feature_id)?;
    // The grid runs the same way whichever side the holes open on.
    let (u, v, _) = if depth.is_some() { positive_axis(axis) } else { axis }.basis();
    let mut current = existing.clone();
    for row in 0..rows {
        for column in 0..columns {
            let hole = HoleSpec {
                feature_id: feature_id.to_owned(),
                at: add(
                    add(at, scale(u, column as f64 * spacing_x)),
                    scale(v, row as f64 * spacing_y),
                ),
                radius: diameter * 0.5,
                axis,
                through: depth.is_none(),
                depth,
            };
            current = cut_hole_brep(&current, &hole)?;
        }
    }
    Ok(current)
}

/// Level of the face a tool enters through along the `ai` axis: the outermost
/// material inside the tool's own footprint, on the high side or, with
/// `from_low`, on the low side. The end of the whole body is not it when
/// something taller stands elsewhere on the part.
/// `column(low, height)` is the footprint swept over that range.
fn entry_level(
    existing: &Shape,
    ai: usize,
    from_low: bool,
    feature_id: &str,
    column: impl Fn(f64, f64) -> Shape,
) -> Result<f64, WorkerError> {
    let bounds = existing.bounds();
    let height = bounds.max[ai] - bounds.min[ai] + 2.0;
    let column = column(bounds.min[ai] - 1.0, height);
    let Some(inside) = crate::brep::bounds_inside(existing, &column, feature_id)? else {
        return Err(WorkerError::invalid_parameter(
            "at",
            format!("Feature `{feature_id}` does not meet the part at this position"),
        )
        .feature(feature_id));
    };
    let (found, end) = if from_low {
        (inside.min[ai], bounds.min[ai])
    } else {
        (inside.max[ai], bounds.max[ai])
    };
    // The usual case is exactly the body's end; do not let rounding move it.
    Ok(if (found - end).abs() <= TOL_MM { end } else { found })
}

/// Cut a round hole into any solid. A through hole spans the whole body. A
/// blind one starts at the surface under it: on the high side for a positive
/// axis and on the low side for a negative one.
fn cut_hole_brep(existing: &Shape, hole: &HoleSpec) -> Result<Shape, WorkerError> {
    let feature_id = hole.feature_id.as_str();
    let ai = hole.axis_index();
    let cylinder = |low: f64, height: f64| {
        let mut base = hole.at;
        base[ai] = low;
        Shape::Cylinder(CylinderShape::new(
            base,
            hole.radius,
            height,
            hole.positive_axis(),
            feature_id,
        ))
    };
    let (tool, floor) = match hole.depth.filter(|_| !hole.through) {
        None => {
            let bounds = existing.bounds();
            let span = (bounds.max[ai] - bounds.min[ai]).abs().max(1.0) + 2.0;
            (cylinder(bounds.min[ai] - 1.0, span), None)
        }
        Some(depth) => {
            let from_low = hole.axis != hole.positive_axis();
            let entry = entry_level(existing, ai, from_low, feature_id, cylinder)?;
            if from_low {
                (cylinder(entry - 1.0, depth + 1.0), Some("top"))
            } else {
                (cylinder(entry - depth, depth + 1.0), Some("bottom"))
            }
        }
    };
    let mut aliases = vec![("side", "wall")];
    aliases.extend(floor.map(|end| (end, "floor")));
    crate::brep::brep_boolean(
        existing,
        &crate::brep::machined_cut_tool(tool, feature_id, &aliases),
        cadpad_kernel::boolean::BooleanOp::Cut,
        feature_id,
    )
}

pub(crate) fn apply_machined_cut_brep(
    existing: &Shape,
    kind: &str,
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let bounds = existing.bounds();
    match kind {
        "counterbore" => {
            let (hole, _) = parse_hole_common(params, feature_id)?;
            let counterbore_diameter =
                parse_length(params, "counterbore_diameter", feature_id, false)?;
            let depth = parse_length(params, "counterbore_depth", feature_id, false)?;
            let radius = counterbore_diameter * 0.5;
            if radius <= hole.radius {
                return Err(WorkerError::invalid_parameter(
                    "counterbore_diameter",
                    format!(
                        "Feature `{feature_id}` counterbore diameter must exceed the through-hole diameter"
                    ),
                )
                .feature(feature_id));
            }
            let ai = hole.axis.index();
            let pos_axis = positive_axis(hole.axis);
            let entry = entry_level(existing, ai, false, feature_id, |low, height| {
                let mut base = hole.at;
                base[ai] = low;
                Shape::Cylinder(CylinderShape::new(base, radius, height, pos_axis, feature_id))
            })?;
            let span = (bounds.max[ai] - bounds.min[ai]).abs().max(1.0) + 2.0;
            let mut through_base = hole.at;
            through_base[ai] = bounds.min[ai] - 1.0;
            let through_tool =
                CylinderShape::new(through_base, hole.radius, span, pos_axis, feature_id);
            let after_hole = crate::brep::brep_boolean(
                existing,
                &crate::brep::machined_cut_tool(Shape::Cylinder(through_tool), feature_id, &[("side", "wall")]),
                cadpad_kernel::boolean::BooleanOp::Cut,
                feature_id,
            )?;
            let mut cb_base = hole.at;
            cb_base[ai] = entry - depth;
            let cb_tool =
                CylinderShape::new(cb_base, radius, depth + 1.0, pos_axis, feature_id);
            crate::brep::brep_boolean(
                &after_hole,
                &crate::brep::machined_cut_tool(Shape::Cylinder(cb_tool), feature_id, &[("side", "counterbore_wall")]),
                cadpad_kernel::boolean::BooleanOp::Cut,
                feature_id,
            )
        }
        "countersink" => {
            let (hole, _) = parse_hole_common(params, feature_id)?;
            let countersink_diameter =
                parse_length(params, "countersink_diameter", feature_id, false)?;
            let angle = match params.get("angle") {
                None | Some(Value::Null) => 90.0,
                Some(value) => value
                    .as_f64()
                    .filter(|number| number.is_finite() && *number > 0.0 && *number < 180.0)
                    .ok_or_else(|| {
                        WorkerError::invalid_parameter(
                            "angle",
                            format!("Feature `{feature_id}` parameter `angle` must be in (0, 180)"),
                        )
                        .feature(feature_id)
                    })?,
            };
            let radius = countersink_diameter * 0.5;
            if radius <= hole.radius {
                return Err(WorkerError::invalid_parameter(
                    "countersink_diameter",
                    format!(
                        "Feature `{feature_id}` countersink diameter must exceed the through-hole diameter"
                    ),
                )
                .feature(feature_id));
            }
            let half_angle = (angle * 0.5).to_radians();
            let tan_half = half_angle.tan();
            let depth = (radius - hole.radius) / tan_half;
            if !depth.is_finite() || depth <= 0.0 {
                return Err(WorkerError::invalid_parameter(
                    "angle",
                    format!("Feature `{feature_id}` countersink angle does not produce a valid cone"),
                )
                .feature(feature_id));
            }
            let ai = hole.axis.index();
            let pos_axis = positive_axis(hole.axis);
            let entry = entry_level(existing, ai, false, feature_id, |low, height| {
                let mut base = hole.at;
                base[ai] = low;
                Shape::Cylinder(CylinderShape::new(base, radius, height, pos_axis, feature_id))
            })?;
            let span = (bounds.max[ai] - bounds.min[ai]).abs().max(1.0) + 2.0;
            let mut through_base = hole.at;
            through_base[ai] = bounds.min[ai] - 1.0;
            let through_tool =
                CylinderShape::new(through_base, hole.radius, span, pos_axis, feature_id);
            let after_hole = crate::brep::brep_boolean(
                existing,
                &crate::brep::machined_cut_tool(Shape::Cylinder(through_tool), feature_id, &[("side", "wall")]),
                cadpad_kernel::boolean::BooleanOp::Cut,
                feature_id,
            )?;
            let mut cone_base = hole.at;
            cone_base[ai] = entry - depth;
            let cs_tool = ConeShape::new(
                cone_base,
                hole.radius,
                radius + tan_half,
                depth + 1.0,
                pos_axis,
                feature_id,
            );
            crate::brep::brep_boolean(
                &after_hole,
                &crate::brep::machined_cut_tool(Shape::Cone(cs_tool), feature_id, &[("side", "countersink")]),
                cadpad_kernel::boolean::BooleanOp::Cut,
                feature_id,
            )
        }
        _ => {
            let size_value = params.get("size").ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "size",
                    format!("Feature `{feature_id}` parameter `size` must be [x, y]"),
                )
                .feature(feature_id)
            })?;
            let size_array = size_value.as_array().ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "size",
                    format!("Feature `{feature_id}` parameter `size` must be [x, y]"),
                )
                .feature(feature_id)
            })?;
            if size_array.len() < 2 {
                return Err(WorkerError::invalid_parameter(
                    "size",
                    format!("Feature `{feature_id}` parameter `size` must be [x, y]"),
                )
                .feature(feature_id));
            }
            let size_numbers = parse_numbers(&size_array[..2], "size", feature_id)?;
            let size = [size_numbers[0], size_numbers[1]];
            if size.iter().any(|value| *value <= 0.0) {
                return Err(WorkerError::invalid_parameter(
                    "size",
                    format!("Feature `{feature_id}` parameter `size` must be positive"),
                )
                .feature(feature_id));
            }
            let depth = parse_length(params, "depth", feature_id, false)?;
            let at = parse_at(params, feature_id)?;
            let half_x = size[0] * 0.5;
            let half_y = size[1] * 0.5;
            let prism = |low: f64, height: f64| BoxShape {
                min: [at[0] - half_x, at[1] - half_y, low],
                max: [at[0] + half_x, at[1] + half_y, low + height],
                feature_id: feature_id.to_owned(),
            };
            let entry = entry_level(existing, 2, false, feature_id, |low, height| {
                Shape::Box(prism(low, height))
            })?;
            let tool = prism(entry - depth, depth + 1.0);
            crate::brep::brep_boolean(
                existing,
                &crate::brep::machined_cut_tool(
                    Shape::Box(tool),
                    feature_id,
                    &[
                        ("bottom", "floor"),
                        ("x_min", "wall"),
                        ("x_max", "wall"),
                        ("y_min", "wall"),
                        ("y_max", "wall"),
                    ],
                ),
                cadpad_kernel::boolean::BooleanOp::Cut,
                feature_id,
            )
        }
    }
}

fn apply_offset_brep(
    brep: &crate::brep::BrepShape,
    distance: f64,
    feature_id: &str,
    params: &Map<String, Value>,
) -> Result<Shape, WorkerError> {
    use cadpad_kernel::geom::SurfaceGeom;
    use cadpad_kernel::offset::{AnalyticSurface, OffsetSurfaceKind, offset_cylinder, offset_sphere};

    if brep.face_count() == 1
        && let Some(SurfaceGeom::Sphere(sphere)) = brep.face_surface(0)
    {
        let res = offset_sphere(sphere, distance);
        if res.is_vanished() {
            return Err(WorkerError::new(
                "OFFSET_COLLAPSES",
                format!(
                    "Feature `{feature_id}` offset distance={distance} mm collapses sphere radius={} mm",
                    sphere.radius
                ),
            )
            .feature(feature_id)
            .with_param("distance"));
        }
        if let OffsetSurfaceKind::Exact(AnalyticSurface::Sphere(offset_s)) = res.surface {
            let shape = Shape::Sphere(SphereShape::new(
                [offset_s.center.x, offset_s.center.y, offset_s.center.z],
                offset_s.radius,
                feature_id,
            ));
            return Ok(crate::brep_build::to_brep(&shape)
                .map(|b| Shape::Brep(Box::new(b)))
                .unwrap_or(shape));
        }
    }
    if brep.solid_count() == 1 && brep.face_count() == 3 {
        let mut cyl = None;
        let mut planes = 0usize;
        for i in 0..3 {
            match brep.face_surface(i) {
                Some(SurfaceGeom::Cylinder(c)) => cyl = Some(c),
                Some(SurfaceGeom::Plane(_)) => planes += 1,
                _ => {}
            }
        }
        if let Some(c) = cyl
            && planes == 2
        {
            let res = offset_cylinder(c, distance);
            if res.is_vanished() {
                return Err(WorkerError::new(
                    "OFFSET_COLLAPSES",
                    format!(
                        "Feature `{feature_id}` inward offset distance={distance} mm collapses cylinder"
                    ),
                )
                .feature(feature_id)
                .with_param("distance"));
            }
            let av = c.axis.as_vector();
            let d = [av.x, av.y, av.z];
            let axis = [
                (Axis::X, [1.0, 0.0, 0.0]),
                (Axis::Y, [0.0, 1.0, 0.0]),
                (Axis::Z, [0.0, 0.0, 1.0]),
            ]
            .into_iter()
            .find(|(_, v)| dot(d, *v).abs() > 1.0 - 1.0e-6)
            .map(|(a, _)| a);
            if let Some(axis) = axis {
                let bounds = brep.rotated_bounds(Mat3::IDENTITY);
                let ai = axis.index();
                let height = bounds.max[ai] - bounds.min[ai];
                let mut base = [c.origin.x, c.origin.y, c.origin.z];
                base[ai] = bounds.min[ai];
                let cyl_shape = Shape::Cylinder(CylinderShape::new(
                    base,
                    c.radius,
                    height,
                    axis,
                    feature_id,
                ));
                let result = apply_offset(params, feature_id, &cyl_shape)?;
                return Ok(crate::brep_build::to_brep(&result)
                    .map(|b| Shape::Brep(Box::new(b)))
                    .unwrap_or(result));
            }
        }
    }
    if brep.solid_count() == 1
        && brep.face_count() == 6
        && brep.edge_count() == 12
        && (0..6).all(|i| matches!(brep.face_surface(i), Some(SurfaceGeom::Plane(_))))
    {
        let bounds = brep.rotated_bounds(Mat3::IDENTITY);
        let box_vol = (bounds.max[0] - bounds.min[0])
            * (bounds.max[1] - bounds.min[1])
            * (bounds.max[2] - bounds.min[2]);
        if (brep.volume() - box_vol).abs() <= 1.0e-4 * box_vol.max(1.0) {
            let box_shape = Shape::Box(BoxShape {
                min: bounds.min,
                max: bounds.max,
                feature_id: feature_id.to_owned(),
            });
            return apply_offset(params, feature_id, &box_shape);
        }
    }
    Err(WorkerError::new(
        "UNSUPPORTED_OPERATION",
        format!(
            "Feature `{feature_id}` offsets a brep; offset is only supported on single-primitive B-rep solids by the candidate kernel"
        ),
    )
    .feature(feature_id))
}

fn parse_offset(
    params: &Map<String, Value>,
    feature_id: &str,
    base: &BoxShape,
) -> Result<FeatureBoxShape, WorkerError> {
    let distance = parse_offset_distance(params, feature_id)?;
    for index in 0..3 {
        if base.max[index] - base.min[index] + 2.0 * distance <= TOL_MM {
            return Err(WorkerError::new(
                "OFFSET_COLLAPSES",
                format!("Feature `{feature_id}` inward offset collapses the box"),
            )
            .feature(feature_id)
            .with_param("distance"));
        }
    }
    Ok(FeatureBoxShape {
        base: base.clone(),
        feature_id: feature_id.to_owned(),
        hole: None,
        kind: FeatureBoxKind::Offset { distance },
    })
}

fn parse_profile(params: &Map<String, Value>, feature_id: &str) -> Result<Profile, WorkerError> {
    let value = params.get("profile").ok_or_else(|| {
        WorkerError::invalid_parameter("profile", format!("Feature `{feature_id}` needs a profile"))
            .feature(feature_id)
    })?;
    Profile::parse(value, feature_id).map_err(|error| error.feature(feature_id))
}

fn parse_symmetric(params: &Map<String, Value>, feature_id: &str) -> Result<bool, WorkerError> {
    match params.get("symmetric") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(WorkerError::invalid_parameter(
            "symmetric",
            format!("Feature `{feature_id}` parameter `symmetric` must be a boolean"),
        )
        .feature(feature_id)),
    }
}

fn parse_bool_param(
    params: &Map<String, Value>,
    name: &str,
    feature_id: &str,
) -> Result<bool, WorkerError> {
    match params.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(WorkerError::invalid_parameter(
            name,
            format!("Feature `{feature_id}` parameter `{name}` must be a boolean"),
        )
        .feature(feature_id)),
    }
}

fn parse_optional_until(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<Option<String>, WorkerError> {
    match params.get("until") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(WorkerError::invalid_parameter(
            "until",
            format!("Feature `{feature_id}` parameter `until` must be top or bottom"),
        )
        .feature(feature_id)),
    }
}

fn parse_vec3_optional(
    params: &Map<String, Value>,
    name: &str,
    feature_id: &str,
) -> Result<[f64; 3], WorkerError> {
    match params.get(name) {
        None | Some(Value::Null) => Ok([0.0, 0.0, 0.0]),
        Some(value) => parse_vec3_value(value, name, feature_id),
    }
}

fn parse_transform(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<(Mat3, [f64; 3]), WorkerError> {
    let translate = parse_vec3_optional(params, "translate", feature_id)?;
    let rotate = parse_vec3_optional(params, "rotate", feature_id)?;
    let about = parse_vec3_optional(params, "about", feature_id)?;
    let mirror = match params.get("mirror") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::String(text)) if matches!(text.as_str(), "x" | "y" | "z") => {
            Some(text.as_str())
        }
        Some(_) => {
            return Err(WorkerError::invalid_parameter(
                "mirror",
                format!("Feature `{feature_id}` transform mirror must be x, y or z"),
            )
            .feature(feature_id));
        }
    };
    let mut rotation = Mat3::from_euler_degrees(rotate);
    if let Some(axis) = mirror {
        let reflection = Mat3::reflection(axis).ok_or_else(|| {
            WorkerError::invalid_parameter(
                "mirror",
                format!("Feature `{feature_id}` transform mirror must be x, y or z"),
            )
            .feature(feature_id)
        })?;
        rotation = rotation.mul(reflection);
    }
    let rotated_about = rotation.mul_vec(about);
    let translation = [
        translate[0] + about[0] - rotated_about[0],
        translate[1] + about[1] - rotated_about[1],
        translate[2] + about[2] - rotated_about[2],
    ];
    Ok((rotation, translation))
}

/// Largest distance a polygon extrude corner is moved onto the circle of a
/// cylinder feature of the same part. Profiles authored to four decimals
/// put corners meant to lie on a circle up to a few 1e-5 mm off it, and the
/// booleans then meet slivers and stub edges far below any tolerance they
/// can resolve.
const PROFILE_HEAL_TOLERANCE: f64 = 1.0e-4;

/// The part's features with every polygon extrude corner that lies within
/// [`PROFILE_HEAL_TOLERANCE`] of the circle of a cylinder feature about a
/// parallel axis, where the two overlap or touch along that axis, moved
/// exactly onto the circle (the nearest such circle). Corners already on a
/// circle and everything else are unchanged; features that do not parse are
/// left for the build to report.
fn heal_profile_corners(features: &[Value]) -> Vec<Value> {
    fn direction(axis: crate::primitives::Axis) -> [f64; 3] {
        use crate::primitives::Axis;
        match axis {
            Axis::X => [1.0, 0.0, 0.0],
            Axis::NegX => [-1.0, 0.0, 0.0],
            Axis::Y => [0.0, 1.0, 0.0],
            Axis::NegY => [0.0, -1.0, 0.0],
            Axis::Z => [0.0, 0.0, 1.0],
            Axis::NegZ => [0.0, 0.0, -1.0],
        }
    }
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let active = |feature: &Value| {
        !feature.get("suppressed").and_then(Value::as_bool).unwrap_or(false)
    };
    let params_of = |feature: &Value| feature.get("params").and_then(Value::as_object).cloned();
    // Circles as (axis direction, base centre, radius, height).
    let circles: Vec<([f64; 3], [f64; 3], f64, f64)> = features
        .iter()
        .filter(|feature| active(feature))
        .filter(|feature| feature.get("kind").and_then(Value::as_str) == Some("cylinder"))
        .filter_map(|feature| parse_cylinder(&params_of(feature)?, "heal").ok())
        .map(|cylinder| (direction(cylinder.axis), cylinder.base, cylinder.radius, cylinder.height))
        .collect();
    if circles.is_empty() {
        return features.to_vec();
    }
    features
        .iter()
        .map(|feature| {
            let mut feature = feature.clone();
            if !active(&feature)
                || feature.get("kind").and_then(Value::as_str) != Some("extrude")
                || feature.pointer("/params/profile/kind").and_then(Value::as_str) != Some("polygon")
            {
                return feature;
            }
            let Some(extrude) = params_of(&feature).and_then(|params| parse_extrude(&params, "heal").ok())
            else {
                return feature;
            };
            let (u, v, d) = extrude.frame();
            let (s0, s1) = extrude.s_range();
            let base_s = dot(extrude.at, d);
            let (lo, hi) = (base_s + s0.min(s1), base_s + s0.max(s1));
            let near: Vec<([f64; 2], f64)> = circles
                .iter()
                .filter(|(axis, ..)| dot(*axis, d).abs() >= 1.0 - 1.0e-12)
                .filter(|(axis, base, _, height)| {
                    let a = dot(*base, d);
                    let b = a + height * dot(*axis, d);
                    a.min(b) <= hi + PROFILE_HEAL_TOLERANCE && a.max(b) >= lo - PROFILE_HEAL_TOLERANCE
                })
                .map(|(_, base, radius, _)| {
                    let offset = [base[0] - extrude.at[0], base[1] - extrude.at[1], base[2] - extrude.at[2]];
                    ([dot(offset, u), dot(offset, v)], *radius)
                })
                .collect();
            if near.is_empty() {
                return feature;
            }
            let Some(points) = feature
                .pointer_mut("/params/profile/points")
                .and_then(Value::as_array_mut)
            else {
                return feature;
            };
            for point in points {
                let Some(pair) = point.as_array() else { continue };
                let (Some(x), Some(y)) = (
                    pair.first().and_then(Value::as_f64),
                    pair.get(1).and_then(Value::as_f64),
                ) else {
                    continue;
                };
                let best = near
                    .iter()
                    .filter_map(|(center, radius)| {
                        let (dx, dy) = (x - center[0], y - center[1]);
                        let length = (dx * dx + dy * dy).sqrt();
                        let off = (length - radius).abs();
                        (length > 0.0 && off > 0.0 && off <= PROFILE_HEAL_TOLERANCE).then(|| {
                            (off, [center[0] + dx * radius / length, center[1] + dy * radius / length])
                        })
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                if let Some((_, [hx, hy])) = best {
                    *point = serde_json::json!([hx, hy]);
                }
            }
            feature
        })
        .collect()
}

fn parse_extrude(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<ExtrudeShape, WorkerError> {
    if params
        .get("through")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!("Feature `{feature_id}` through notch extrusion is not supported by the candidate kernel"),
        )
        .feature(feature_id));
    }
    if params.get("until").and_then(Value::as_str).is_some() {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!("Feature `{feature_id}` until-plane extrusion is not supported by the candidate kernel"),
        )
        .feature(feature_id));
    }
    let profile = parse_profile(params, feature_id)?;
    let height = parse_length(params, "height", feature_id, false)?;
    let at = parse_at(params, feature_id)?;
    let axis = parse_axis(params, feature_id)?;
    let symmetric = parse_symmetric(params, feature_id)?;
    Ok(ExtrudeShape::new(
        profile, at, axis, height, symmetric, feature_id,
    ))
}


fn parse_vec3_value(value: &Value, param: &str, feature_id: &str) -> Result<[f64; 3], WorkerError> {
    let array = value.as_array().ok_or_else(|| {
        WorkerError::invalid_parameter(
            param,
            format!("Feature `{feature_id}` parameter `{param}` must be [x, y, z]"),
        )
        .feature(feature_id)
    })?;
    if array.len() != 3 {
        return Err(WorkerError::invalid_parameter(
            param,
            format!("Feature `{feature_id}` parameter `{param}` must be [x, y, z]"),
        )
        .feature(feature_id));
    }
    let values = parse_numbers(array, param, feature_id)?;
    Ok([values[0], values[1], values[2]])
}

fn parse_circle_profile(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<Option<f64>, WorkerError> {
    let profile = parse_profile(params, feature_id)?;
    if !profile.holes.is_empty() || profile.outer.segments.len() != 1 {
        return Ok(None);
    }
    match &profile.outer.segments[0] {
        ProfileSegment::Arc {
            center,
            radius,
            sweep,
            ..
        } if (sweep.abs() - std::f64::consts::TAU).abs() <= 1.0e-9 => {
            if center[0].abs() > 1.0e-9 || center[1].abs() > 1.0e-9 {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` sweep/loft circular profiles must be centred at the profile origin"
                    ),
                )
                .feature(feature_id));
            }
            Ok(Some(*radius))
        }
        _ => Ok(None),
    }
}

fn principal_axis(direction: [f64; 3], feature_id: &str) -> Result<Option<Axis>, WorkerError> {
    let axes = [
        ([1.0, 0.0, 0.0], Axis::X),
        ([-1.0, 0.0, 0.0], Axis::NegX),
        ([0.0, 1.0, 0.0], Axis::Y),
        ([0.0, -1.0, 0.0], Axis::NegY),
        ([0.0, 0.0, 1.0], Axis::Z),
        ([0.0, 0.0, -1.0], Axis::NegZ),
    ];
    for (unit, axis) in axes {
        let dot_product =
            direction[0] * unit[0] + direction[1] * unit[1] + direction[2] * unit[2];
        if dot_product > 1.0 - 1.0e-9 {
            return Ok(Some(axis));
        }
    }
    let _ = feature_id;
    Ok(None)
}

#[derive(Clone, Debug)]
struct ArcPathSpec {
    center: [f64; 3],
    radius: f64,
    start_angle: f64,
    sweep_angle: f64,
    axis: Axis,
}

impl ArcPathSpec {
    fn is_full(&self) -> bool {
        (self.sweep_angle.abs() - std::f64::consts::TAU).abs() <= 1.0e-7
    }

    fn point_at(&self, theta: f64) -> [f64; 3] {
        let (u, v, _) = self.axis.basis();
        let (sin, cos) = theta.sin_cos();
        [
            self.center[0] + self.radius * (cos * u[0] + sin * v[0]),
            self.center[1] + self.radius * (cos * u[1] + sin * v[1]),
            self.center[2] + self.radius * (cos * u[2] + sin * v[2]),
        ]
    }

    fn start(&self) -> [f64; 3] {
        self.point_at(self.start_angle)
    }

    fn end(&self) -> [f64; 3] {
        self.point_at(self.start_angle + self.sweep_angle)
    }
}

#[derive(Clone, Debug)]
enum PathPieceSpec {
    Line { start: [f64; 3], end: [f64; 3] },
    Arc(ArcPathSpec),
}

impl PathPieceSpec {
    fn start(&self) -> [f64; 3] {
        match self {
            Self::Line { start, .. } => *start,
            Self::Arc(arc) => arc.start(),
        }
    }

    fn end(&self) -> [f64; 3] {
        match self {
            Self::Line { end, .. } => *end,
            Self::Arc(arc) => arc.end(),
        }
    }
}

fn parse_sweep_point_values(
    items: &[Value],
    feature_id: &str,
) -> Result<Vec<[f64; 3]>, WorkerError> {
    if !(2..=256).contains(&items.len()) {
        return Err(WorkerError::invalid_parameter(
            "path",
            format!("Feature `{feature_id}` sweep path needs 2 to 256 points"),
        )
        .feature(feature_id));
    }
    let mut points = Vec::with_capacity(items.len());
    for item in items {
        points.push(parse_vec3_value(item, "path", feature_id)?);
    }
    for pair in points.windows(2) {
        if distance(pair[0], pair[1]) <= 1.0e-9 {
            return Err(WorkerError::invalid_parameter(
                "path",
                format!("Feature `{feature_id}` sweep path has a zero-length segment"),
            )
            .feature(feature_id));
        }
    }
    Ok(points)
}

fn append_line_points(
    points: &[[f64; 3]],
    out: &mut Vec<PathPieceSpec>,
) {
    for pair in points.windows(2) {
        out.push(PathPieceSpec::Line {
            start: pair[0],
            end: pair[1],
        });
    }
}

fn parse_sweep_path_axis(
    object: &Map<String, Value>,
    feature_id: &str,
    what: &str,
) -> Result<Axis, WorkerError> {
    match object.get("axis") {
        None | Some(Value::Null) => Ok(Axis::Z),
        Some(Value::String(text)) => Axis::parse(text).ok_or_else(|| {
            WorkerError::invalid_parameter(
                "path",
                format!(
                    "Feature `{feature_id}` {what} axis must be x, y, z, -x, -y or -z"
                ),
            )
            .feature(feature_id)
        }),
        Some(_) => Err(WorkerError::invalid_parameter(
            "path",
            format!("Feature `{feature_id}` {what} axis must be x, y, z, -x, -y or -z"),
        )
        .feature(feature_id)),
    }
}

fn parse_sweep_arc(
    object: &Map<String, Value>,
    feature_id: &str,
) -> Result<ArcPathSpec, WorkerError> {
    let center = parse_vec3_value(
        object.get("center").ok_or_else(|| {
            WorkerError::invalid_parameter(
                "path",
                format!("Feature `{feature_id}` arc path needs center"),
            )
            .feature(feature_id)
        })?,
        "path",
        feature_id,
    )?;
    let radius = object
        .get("radius")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| {
            WorkerError::invalid_parameter(
                "path",
                format!("Feature `{feature_id}` arc radius must be positive"),
            )
            .feature(feature_id)
        })?;
    let start_angle = match object.get("start_angle").filter(|value| !value.is_null()) {
        None => 0.0,
        Some(value) => value
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "path",
                    format!("Feature `{feature_id}` arc start_angle must be finite"),
                )
                .feature(feature_id)
            })?,
    };
    let sweep_degrees = object
        .get("sweep_angle")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .ok_or_else(|| {
            WorkerError::invalid_parameter(
                "path",
                format!("Feature `{feature_id}` arc path needs sweep_angle"),
            )
            .feature(feature_id)
        })?;
    if sweep_degrees.abs() <= 1.0e-6 || sweep_degrees.abs() > 360.0 + 1.0e-6 {
        return Err(WorkerError::invalid_parameter(
            "path",
            format!(
                "Feature `{feature_id}` arc sweep_angle must be non-zero and at most 360 degrees"
            ),
        )
        .feature(feature_id));
    }
    let axis = parse_sweep_path_axis(object, feature_id, "arc")?;
    let sweep_radians = sweep_degrees.to_radians();
    let sweep_angle = if (sweep_radians.abs() - std::f64::consts::TAU).abs() <= 1.0e-7 {
        sweep_radians.signum() * std::f64::consts::TAU
    } else {
        sweep_radians
    };
    Ok(ArcPathSpec {
        center,
        radius,
        start_angle: start_angle.to_radians(),
        sweep_angle,
        axis,
    })
}

fn parse_sweep_circle(
    object: &Map<String, Value>,
    feature_id: &str,
) -> Result<ArcPathSpec, WorkerError> {
    let center = parse_vec3_value(
        object.get("center").ok_or_else(|| {
            WorkerError::invalid_parameter(
                "path",
                format!("Feature `{feature_id}` circle path needs center"),
            )
            .feature(feature_id)
        })?,
        "path",
        feature_id,
    )?;
    let radius = object
        .get("radius")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| {
            WorkerError::invalid_parameter(
                "path",
                format!("Feature `{feature_id}` circle radius must be positive"),
            )
            .feature(feature_id)
        })?;
    let axis = parse_sweep_path_axis(object, feature_id, "circle")?;
    Ok(ArcPathSpec {
        center,
        radius,
        start_angle: 0.0,
        sweep_angle: std::f64::consts::TAU,
        axis,
    })
}

fn parse_sweep_path_pieces(
    value: &Value,
    feature_id: &str,
    depth: usize,
    out: &mut Vec<PathPieceSpec>,
) -> Result<(), WorkerError> {
    if depth > 8 {
        return Err(WorkerError::invalid_parameter(
            "path",
            format!("Feature `{feature_id}` composite path nesting is too deep"),
        )
        .feature(feature_id));
    }
    if let Some(items) = value.as_array() {
        let points = parse_sweep_point_values(items, feature_id)?;
        append_line_points(&points, out);
        return Ok(());
    }
    let object = value.as_object().ok_or_else(|| {
        WorkerError::invalid_parameter(
            "path",
            format!("Feature `{feature_id}` sweep path must be points or a tagged path"),
        )
        .feature(feature_id)
    })?;
    match object.get("kind").and_then(Value::as_str) {
        Some("polyline") => {
            let items = object
                .get("points")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "path",
                        format!("Feature `{feature_id}` polyline path needs points"),
                    )
                    .feature(feature_id)
                })?;
            let points = parse_sweep_point_values(items, feature_id)?;
            append_line_points(&points, out);
            Ok(())
        }
        Some("line") => {
            let start = parse_vec3_value(
                object.get("start").ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "path",
                        format!("Feature `{feature_id}` line path needs start"),
                    )
                    .feature(feature_id)
                })?,
                "path",
                feature_id,
            )?;
            let end = parse_vec3_value(
                object.get("end").ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "path",
                        format!("Feature `{feature_id}` line path needs end"),
                    )
                    .feature(feature_id)
                })?,
                "path",
                feature_id,
            )?;
            if distance(start, end) <= 1.0e-9 {
                return Err(WorkerError::invalid_parameter(
                    "path",
                    format!("Feature `{feature_id}` sweep path has a zero-length segment"),
                )
                .feature(feature_id));
            }
            out.push(PathPieceSpec::Line { start, end });
            Ok(())
        }
        Some("arc") => {
            out.push(PathPieceSpec::Arc(parse_sweep_arc(object, feature_id)?));
            Ok(())
        }
        Some("circle") => {
            out.push(PathPieceSpec::Arc(parse_sweep_circle(object, feature_id)?));
            Ok(())
        }
        Some("composite") => {
            let items = object
                .get("segments")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "path",
                        format!("Feature `{feature_id}` composite path needs segments"),
                    )
                    .feature(feature_id)
                })?;
            if items.is_empty() || items.len() > 16 {
                return Err(WorkerError::invalid_parameter(
                    "path",
                    format!("Feature `{feature_id}` composite path needs 1 to 16 segments"),
                )
                .feature(feature_id));
            }
            let mut combined = Vec::new();
            for (index, item) in items.iter().enumerate() {
                let mut local = Vec::new();
                parse_sweep_path_pieces(item, feature_id, depth + 1, &mut local)?;
                if local.is_empty() {
                    return Err(WorkerError::invalid_parameter(
                        "path",
                        format!("Feature `{feature_id}` composite path segment {index} is empty"),
                    )
                    .feature(feature_id));
                }
                if let Some(previous) = combined.last() {
                    let gap = distance(
                        PathPieceSpec::end(previous),
                        PathPieceSpec::start(&local[0]),
                    );
                    if gap > 1.0e-5 {
                        return Err(WorkerError::invalid_parameter(
                            "path",
                            format!(
                                "Feature `{feature_id}` composite path segments {} and {index} do not meet: gap {gap:.6} mm exceeds 0.000010 mm",
                                index - 1
                            ),
                        )
                        .feature(feature_id));
                    }
                }
                combined.extend(local);
                if combined.len() > 64 {
                    return Err(WorkerError::invalid_parameter(
                        "path",
                        format!("Feature `{feature_id}` composite path has too many segments"),
                    )
                    .feature(feature_id));
                }
            }
            out.extend(combined);
            Ok(())
        }
        Some(kind) => Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` sweep path kind `{kind}` is not supported by the candidate kernel"
            ),
        )
        .feature(feature_id)),
        None => Err(WorkerError::invalid_parameter(
            "path",
            format!("Feature `{feature_id}` tagged sweep path needs a kind"),
        )
        .feature(feature_id)),
    }
}

fn parse_sweep(params: &Map<String, Value>, feature_id: &str) -> Result<Shape, WorkerError> {
    if let Some(frame) = params.get("frame").filter(|value| !value.is_null()) {
        let frame = frame.as_str().ok_or_else(|| {
            WorkerError::invalid_parameter(
                "frame",
                format!("Feature `{feature_id}` sweep frame must be auto, radial or fixed"),
            )
            .feature(feature_id)
        })?;
        if !matches!(frame, "auto" | "radial" | "fixed") {
            return Err(WorkerError::invalid_parameter(
                "frame",
                format!("Feature `{feature_id}` sweep frame must be auto, radial or fixed"),
            )
            .feature(feature_id));
        }
    }
    if let Some(twist) = params.get("twist").filter(|value| !value.is_null()) {
        let twist = twist.as_f64().filter(|value| value.is_finite()).ok_or_else(|| {
            WorkerError::invalid_parameter(
                "twist",
                format!("Feature `{feature_id}` sweep twist must be finite"),
            )
            .feature(feature_id)
        })?;
        let _ = twist;
    }
    let reverse = match params.get("reverse") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(WorkerError::invalid_parameter(
                "reverse",
                format!("Feature `{feature_id}` parameter `reverse` must be a boolean"),
            )
            .feature(feature_id))
        }
    };
    let path = params.get("path").ok_or_else(|| {
        WorkerError::invalid_parameter(
            "path",
            format!("Feature `{feature_id}` sweep needs a path"),
        )
        .feature(feature_id)
    })?;
    if path
        .as_object()
        .and_then(|object| object.get("kind"))
        .and_then(Value::as_str)
        == Some("helix")
    {
        let frame = params
            .get("frame")
            .and_then(Value::as_str)
            .unwrap_or("auto");
        if !matches!(frame, "auto" | "radial") {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` helix sweep requires frame `auto` or `radial` by the candidate kernel"
                ),
            )
            .feature(feature_id));
        }
        return parse_helix_sweep(params, path, feature_id);
    }
    let simple_straight = !matches!(
        path.as_object()
            .and_then(|object| object.get("kind"))
            .and_then(Value::as_str),
        Some("arc" | "circle" | "composite")
    );
    let mut pieces = Vec::new();
    parse_sweep_path_pieces(path, feature_id, 0, &mut pieces)?;
    if pieces.is_empty() {
        return Err(WorkerError::invalid_parameter(
            "path",
            format!("Feature `{feature_id}` sweep path has no segments"),
        )
        .feature(feature_id));
    }
    if reverse {
        pieces.reverse();
        for piece in &mut pieces {
            match piece {
                PathPieceSpec::Line { start, end } => std::mem::swap(start, end),
                PathPieceSpec::Arc(arc) => {
                    if !arc.is_full() {
                        let old_sweep = arc.sweep_angle;
                        arc.start_angle += old_sweep;
                        arc.sweep_angle = -old_sweep;
                    }
                }
            }
        }
    }
    let circle = parse_circle_profile(params, feature_id)?;
    if let Some(radius) = circle {
        if simple_straight {
            if pieces.len() == 1 {
                if let PathPieceSpec::Line { start, end } = &pieces[0] {
                    let delta = [
                        end[0] - start[0],
                        end[1] - start[1],
                        end[2] - start[2],
                    ];
                    let height = distance(*start, *end);
                    let direction = [
                        delta[0] / height,
                        delta[1] / height,
                        delta[2] / height,
                    ];
                    if let Some(axis) = principal_axis(direction, feature_id)? {
                        return Ok(Shape::Cylinder(CylinderShape::new(
                            *start, radius, height, axis, feature_id,
                        )));
                    }
                }
            }
            let mut segments = Vec::with_capacity(pieces.len());
            for piece in &pieces {
                if let PathPieceSpec::Line { start, end } = piece {
                    let delta = [
                        end[0] - start[0],
                        end[1] - start[1],
                        end[2] - start[2],
                    ];
                    let height = distance(*start, *end);
                    if height <= 1.0e-9 {
                        return Err(WorkerError::invalid_parameter(
                            "path",
                            format!(
                                "Feature `{feature_id}` sweep path has a zero-length segment"
                            ),
                        )
                        .feature(feature_id));
                    }
                    segments.push(SweepCylinder {
                        base: *start,
                        direction: [delta[0] / height, delta[1] / height, delta[2] / height],
                        radius,
                        height,
                    });
                }
            }
            return Ok(Shape::Sweep(SweepShape::new(segments, feature_id)));
        }
        let mut sweep_pieces = Vec::with_capacity(pieces.len());
        for piece in pieces {
            match piece {
                PathPieceSpec::Line { start, end } => {
                    let delta = [
                        end[0] - start[0],
                        end[1] - start[1],
                        end[2] - start[2],
                    ];
                    let height = distance(start, end);
                    if height <= 1.0e-9 {
                        return Err(WorkerError::invalid_parameter(
                            "path",
                            format!(
                                "Feature `{feature_id}` sweep path has a zero-length segment"
                            ),
                        )
                        .feature(feature_id));
                    }
                    sweep_pieces.push(SweepPiece::Cylinder(SweepCylinder {
                        base: start,
                        direction: [delta[0] / height, delta[1] / height, delta[2] / height],
                        radius,
                        height,
                    }));
                }
                PathPieceSpec::Arc(arc) => {
                    sweep_pieces.push(SweepPiece::Arc(TorusArc::new(
                        arc.center,
                        arc.axis,
                        arc.radius,
                        radius,
                        arc.start_angle,
                        arc.sweep_angle,
                    )));
                }
            }
        }
        return Ok(Shape::Sweep(SweepShape::from_pieces(
            sweep_pieces,
            feature_id,
        )));
    }
    // Non-circular profiles are supported along a single straight principal axis
    // by mapping the profile onto the extrusion plane.
    if !simple_straight {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` curved sweep path requires a circular profile by the candidate kernel"
            ),
        )
        .feature(feature_id));
    }
    if pieces.len() != 1 {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` polyline sweep requires a circular profile by the candidate kernel"
            ),
        )
        .feature(feature_id));
    }
    let (start, end) = match &pieces[0] {
        PathPieceSpec::Line { start, end } => (*start, *end),
        PathPieceSpec::Arc(_) => {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` curved sweep path requires a circular profile by the candidate kernel"
                ),
            )
            .feature(feature_id));
        }
    };
    let profile = parse_profile(params, feature_id)?;
    let delta = [
        end[0] - start[0],
        end[1] - start[1],
        end[2] - start[2],
    ];
    let height = distance(start, end);
    let direction = [delta[0] / height, delta[1] / height, delta[2] / height];
    let axis = principal_axis(direction, feature_id)?.ok_or_else(|| {
        WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` non-circular sweep requires a principal-axis path by the candidate kernel"
            ),
        )
        .feature(feature_id)
    })?;
    Ok(Shape::Extrude(ExtrudeShape::new(
        profile, start, axis, height, false, feature_id,
    )))
}

fn rectangle_profile_bounds(
    profile: &Profile,
    feature_id: &str,
) -> Result<(f64, f64, f64, f64), WorkerError> {
    let unsupported = || {
        WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` helix sweep requires an axis-aligned rectangular or centred circular profile by the candidate kernel"
            ),
        )
        .feature(feature_id)
    };
    if !profile.holes.is_empty() || profile.outer.segments.len() != 4 {
        return Err(unsupported());
    }
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for segment in &profile.outer.segments {
        let ProfileSegment::Line { start, end } = segment else {
            return Err(unsupported());
        };
        if (end[0] - start[0]).abs() > 1.0e-9 && (end[1] - start[1]).abs() > 1.0e-9 {
            return Err(unsupported());
        }
        for point in [*start, *end] {
            min[0] = min[0].min(point[0]);
            min[1] = min[1].min(point[1]);
            max[0] = max[0].max(point[0]);
            max[1] = max[1].max(point[1]);
        }
    }
    let width = max[0] - min[0];
    let height = max[1] - min[1];
    if !(width > 1.0e-9) || !(height > 1.0e-9) {
        return Err(WorkerError::invalid_parameter(
            "profile",
            format!("Feature `{feature_id}` helix sweep profile has no area"),
        )
        .feature(feature_id));
    }
    let area = profile.area();
    if (area - width * height).abs() > 1.0e-6 * (width * height).max(1.0) {
        return Err(unsupported());
    }
    Ok((min[0], max[0], min[1], max[1]))
}

/// Vertices of a profile that is a single closed loop of line segments with no
/// holes, or `None` if it has arcs, holes or a broken loop.
fn straight_polygon_vertices(profile: &Profile) -> Option<Vec<[f64; 2]>> {
    if !profile.holes.is_empty() {
        return None;
    }
    let segments = &profile.outer.segments;
    let mut vertices = Vec::with_capacity(segments.len());
    for (index, segment) in segments.iter().enumerate() {
        let ProfileSegment::Line { start, end } = segment else {
            return None;
        };
        let next = match segments[(index + 1) % segments.len()] {
            ProfileSegment::Line { start, .. } => start,
            _ => return None,
        };
        if (end[0] - next[0]).abs() > 1.0e-9 || (end[1] - next[1]).abs() > 1.0e-9 {
            return None;
        }
        vertices.push(*start);
    }
    Some(vertices)
}

fn parse_helix_sweep(
    params: &Map<String, Value>,
    path: &Value,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let object = path.as_object().ok_or_else(|| {
        WorkerError::invalid_parameter(
            "path",
            format!("Feature `{feature_id}` helix path must be an object"),
        )
        .feature(feature_id)
    })?;
    let center = parse_vec3_value(
        object.get("center").ok_or_else(|| {
            WorkerError::invalid_parameter(
                "path",
                format!("Feature `{feature_id}` helix path needs center"),
            )
            .feature(feature_id)
        })?,
        "path",
        feature_id,
    )?;
    let positive = |name: &str| -> Result<f64, WorkerError> {
        object
            .get(name)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0)
            .ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "path",
                    format!(
                        "Feature `{feature_id}` helix path `{name}` must be a positive finite number"
                    ),
                )
                .feature(feature_id)
            })
    };
    let radius = positive("radius")?;
    let pitch = positive("pitch")?;
    let height = positive("height")?;
    let lead = match object.get("lead").filter(|value| !value.is_null()) {
        None => pitch,
        Some(value) => value
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0)
            .ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "path",
                    format!("Feature `{feature_id}` helix path `lead` must be positive"),
                )
                .feature(feature_id)
            })?,
    };
    let handedness = match object.get("handedness") {
        None | Some(Value::Null) => 1.0,
        Some(Value::String(text)) if text == "right" => 1.0,
        Some(Value::String(text)) if text == "left" => -1.0,
        Some(_) => {
            return Err(WorkerError::invalid_parameter(
                "path",
                format!("Feature `{feature_id}` helix handedness must be right or left"),
            )
            .feature(feature_id));
        }
    };
    let axis = match object.get("axis") {
        None | Some(Value::Null) => Axis::Z,
        Some(Value::String(text)) => Axis::parse(text).ok_or_else(|| {
            WorkerError::invalid_parameter(
                "path",
                format!("Feature `{feature_id}` helix axis must be x, y, z, -x, -y or -z"),
            )
            .feature(feature_id)
        })?,
        Some(_) => {
            return Err(WorkerError::invalid_parameter(
                "path",
                format!("Feature `{feature_id}` helix axis must be x, y, z, -x, -y or -z"),
            )
            .feature(feature_id));
        }
    };
    let start_angle = match object.get("start_angle").filter(|value| !value.is_null()) {
        None => 0.0,
        Some(value) => value
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "path",
                    format!("Feature `{feature_id}` helix start_angle must be finite"),
                )
                .feature(feature_id)
            })?,
    };
    if let Some(profile_radius) = parse_circle_profile(params, feature_id)? {
        if 2.0 * profile_radius > lead + 1.0e-6 {
            return Err(WorkerError::invalid_parameter(
                "profile",
                format!(
                    "Feature `{feature_id}` helical sweep self-intersects: profile axial extent exceeds helix lead"
                ),
            )
            .feature(feature_id));
        }
        let shape = HelixSweepShape::new_circle(
            center,
            axis,
            radius,
            lead,
            height,
            handedness,
            start_angle.to_radians(),
            profile_radius,
            feature_id,
        )?;
        return Ok(Shape::HelixSweep(shape));
    }
    let profile = parse_profile(params, feature_id)?;
    let (x_min, x_max, y_min, y_max) = match rectangle_profile_bounds(&profile, feature_id) {
        Ok(bounds) => bounds,
        Err(error) if error.code == "UNSUPPORTED_OPERATION" => {
            // Not an axis-aligned rectangle: accept any straight-edged polygon
            // (convexity is validated by the shape constructor).
            let Some(polygon) = straight_polygon_vertices(&profile) else {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` helix sweep requires a circular profile or a convex straight-edged polygon without arcs or holes by the candidate kernel"
                    ),
                )
                .feature(feature_id));
            };
            let (poly_y_min, poly_y_max) = polygon.iter().fold(
                (f64::INFINITY, f64::NEG_INFINITY),
                |(min, max), point| (min.min(point[1]), max.max(point[1])),
            );
            if poly_y_max - poly_y_min > lead + 1.0e-6 {
                return Err(WorkerError::invalid_parameter(
                    "profile",
                    format!(
                        "Feature `{feature_id}` helical sweep self-intersects: profile axial extent exceeds helix lead"
                    ),
                )
                .feature(feature_id));
            }
            let shape = HelixSweepShape::new_polygon(
                center,
                axis,
                radius,
                lead,
                height,
                handedness,
                start_angle.to_radians(),
                polygon,
                feature_id,
            )?;
            return Ok(Shape::HelixSweep(shape));
        }
        Err(error) => return Err(error),
    };
    if y_max - y_min > lead + 1.0e-6 {
        return Err(WorkerError::invalid_parameter(
            "profile",
            format!(
                "Feature `{feature_id}` helical sweep self-intersects: profile axial extent exceeds helix lead"
            ),
        )
        .feature(feature_id));
    }
    let shape = HelixSweepShape::new(
        center,
        axis,
        radius,
        lead,
        height,
        handedness,
        start_angle.to_radians(),
        x_min,
        x_max,
        y_min,
        y_max,
        feature_id,
    )?;
    Ok(Shape::HelixSweep(shape))
}

fn parse_loft_guide(value: &Value, feature_id: &str) -> Result<Vec<[f64; 3]>, WorkerError> {
    let mut points = Vec::new();
    if let Some(items) = value.as_array() {
        if !(2..=256).contains(&items.len()) {
            return Err(WorkerError::invalid_parameter(
                "guide",
                format!("Feature `{feature_id}` loft guide needs 2 to 256 points"),
            )
            .feature(feature_id));
        }
        for item in items {
            points.push(parse_vec3_value(item, "guide", feature_id)?);
        }
    } else if let Some(object) = value.as_object() {
        match object.get("kind").and_then(Value::as_str) {
            Some("polyline") => {
                let items = object
                    .get("points")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        WorkerError::invalid_parameter(
                            "guide",
                            format!("Feature `{feature_id}` loft guide polyline needs points"),
                        )
                        .feature(feature_id)
                    })?;
                if !(2..=256).contains(&items.len()) {
                    return Err(WorkerError::invalid_parameter(
                        "guide",
                        format!("Feature `{feature_id}` loft guide needs 2 to 256 points"),
                    )
                    .feature(feature_id));
                }
                for item in items {
                    points.push(parse_vec3_value(item, "guide", feature_id)?);
                }
            }
            Some("line") => {
                let start = parse_vec3_value(
                    object.get("start").ok_or_else(|| {
                        WorkerError::invalid_parameter(
                            "guide",
                            format!("Feature `{feature_id}` loft guide line needs start"),
                        )
                        .feature(feature_id)
                    })?,
                    "guide",
                    feature_id,
                )?;
                let end = parse_vec3_value(
                    object.get("end").ok_or_else(|| {
                        WorkerError::invalid_parameter(
                            "guide",
                            format!("Feature `{feature_id}` loft guide line needs end"),
                        )
                        .feature(feature_id)
                    })?,
                    "guide",
                    feature_id,
                )?;
                points.push(start);
                points.push(end);
            }
            _ => {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` loft guide supports only polyline or line paths by the candidate kernel"
                    ),
                )
                .feature(feature_id));
            }
        }
    } else {
        return Err(WorkerError::invalid_parameter(
            "guide",
            format!("Feature `{feature_id}` loft guide must be a tagged path or point array"),
        )
        .feature(feature_id));
    }
    for pair in points.windows(2) {
        if distance(pair[0], pair[1]) <= 1.0e-9 {
            return Err(WorkerError::invalid_parameter(
                "guide",
                format!("Feature `{feature_id}` loft guide has a zero-length segment"),
            )
            .feature(feature_id));
        }
    }
    Ok(points)
}

fn parse_loft(params: &Map<String, Value>, feature_id: &str) -> Result<LoftShape, WorkerError> {
    let sections = params
        .get("sections")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            WorkerError::invalid_parameter(
                "sections",
                format!("Feature `{feature_id}` loft needs sections"),
            )
            .feature(feature_id)
        })?;
    if sections.len() < 2 {
        return Err(WorkerError::invalid_parameter(
            "sections",
            format!("Feature `{feature_id}` loft needs at least two sections"),
        )
        .feature(feature_id));
    }
    struct ParsedLoftSection {
        section: LoftProfileSection,
        circle_radius: Option<f64>,
    }
    let mut parsed = Vec::with_capacity(sections.len());
    for (index, section) in sections.iter().enumerate() {
        let object = section.as_object().ok_or_else(|| {
            WorkerError::invalid_parameter(
                "sections",
                format!("Feature `{feature_id}` loft section {index} must be an object"),
            )
            .feature(feature_id)
        })?;
        let at = match object.get("at") {
            None | Some(Value::Null) => [0.0, 0.0, 0.0],
            Some(value) => parse_vec3_value(value, "sections", feature_id)?,
        };
        let profile_value = object.get("profile").ok_or_else(|| {
            WorkerError::invalid_parameter(
                "sections",
                format!("Feature `{feature_id}` loft section {index} needs a profile"),
            )
            .feature(feature_id)
        })?;
        let profile = Profile::parse(profile_value, feature_id)
            .map_err(|error| error.feature(feature_id))?;
        let rotation = match object.get("rotation") {
            None | Some(Value::Null) => 0.0,
            Some(value) => value
                .as_f64()
                .filter(|number| number.is_finite())
                .ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "sections",
                        format!(
                            "Feature `{feature_id}` loft section rotation must be finite"
                        ),
                    )
                    .feature(feature_id)
                })?,
        };
        let scale = match object.get("scale") {
            None | Some(Value::Null) => 1.0,
            Some(value) => value
                .as_f64()
                .filter(|number| number.is_finite() && *number > 0.0)
                .ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "sections",
                        format!("Feature `{feature_id}` loft section scale must be positive"),
                    )
                    .feature(feature_id)
                })?,
        };
        let alignment_center = match object.get("alignment") {
            None | Some(Value::Null) => false,
            Some(Value::String(text)) if text == "raw" => false,
            Some(Value::String(text)) if text == "center" => true,
            Some(_) => {
                return Err(WorkerError::invalid_parameter(
                    "sections",
                    format!(
                        "Feature `{feature_id}` loft section alignment must be raw or center"
                    ),
                )
                .feature(feature_id));
            }
        };
        let center = match object.get("center") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let items = value.as_array().filter(|items| items.len() == 2).ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "sections",
                        format!("Feature `{feature_id}` loft section center must be [x, y]"),
                    )
                    .feature(feature_id)
                })?;
                let x = items[0]
                    .as_f64()
                    .filter(|number| number.is_finite())
                    .ok_or_else(|| {
                        WorkerError::invalid_parameter(
                            "sections",
                            format!("Feature `{feature_id}` loft section center must be finite"),
                        )
                        .feature(feature_id)
                    })?;
                let y = items[1]
                    .as_f64()
                    .filter(|number| number.is_finite())
                    .ok_or_else(|| {
                        WorkerError::invalid_parameter(
                            "sections",
                            format!("Feature `{feature_id}` loft section center must be finite"),
                        )
                        .feature(feature_id)
                    })?;
                Some([x, y])
            }
        };
        let circle_radius = if profile.holes.is_empty() && profile.outer.segments.len() == 1 {
            match &profile.outer.segments[0] {
                ProfileSegment::Arc {
                    center,
                    radius,
                    sweep,
                    ..
                } if (sweep.abs() - std::f64::consts::TAU).abs() <= 1.0e-9
                    && center[0].abs() <= 1.0e-9
                    && center[1].abs() <= 1.0e-9 =>
                {
                    Some(*radius)
                }
                _ => None,
            }
        } else {
            None
        };
        parsed.push(ParsedLoftSection {
            section: LoftProfileSection {
                profile,
                at,
                rotation_degrees: rotation,
                scale,
                alignment_center,
                center,
            },
            circle_radius,
        });
    }
    let guide = match params.get("guide") {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_loft_guide(value, feature_id)?),
    };
    let guide_steps = match params.get("guide_steps") {
        None | Some(Value::Null) => 4usize,
        Some(value) => {
            let number = value
                .as_f64()
                .filter(|number| number.is_finite() && number.fract() == 0.0)
                .ok_or_else(|| {
                    WorkerError::invalid_parameter(
                        "guide_steps",
                        format!("Feature `{feature_id}` loft guide_steps must be an integer"),
                    )
                    .feature(feature_id)
                })?;
            if !(1.0..=16.0).contains(&number) {
                return Err(WorkerError::invalid_parameter(
                    "guide_steps",
                    format!(
                        "Feature `{feature_id}` loft guide_steps must be between 1 and 16"
                    ),
                )
                .feature(feature_id));
            }
            number as usize
        }
    };
    let first_xy = parsed[0].section.at;
    if guide.is_none()
        && parsed.iter().all(|section| {
            section.circle_radius.is_some()
                && (section.section.at[0] - first_xy[0]).abs() <= 1.0e-9
                && (section.section.at[1] - first_xy[1]).abs() <= 1.0e-9
        })
    {
        let circles: Vec<([f64; 3], f64)> = parsed
            .iter()
            .map(|section| {
                (
                    section.section.at,
                    section.circle_radius.unwrap() * section.section.scale,
                )
            })
            .collect();
        if let Ok(shape) = LoftShape::new(&circles, feature_id) {
            return Ok(shape);
        }
    }
    let profiles: Vec<LoftProfileSection> = parsed
        .into_iter()
        .map(|section| section.section)
        .collect();
    LoftShape::new_profiles(&profiles, guide.as_deref(), guide_steps, feature_id)
}
fn parse_revolve(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<RevolveShape, WorkerError> {
    let profile = parse_profile(params, feature_id)?;
    let at = parse_at(params, feature_id)?;
    let axis = parse_axis(params, feature_id)?;
    let angle = match params.get("angle") {
        None | Some(Value::Null) => 360.0,
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite() && *number > 0.0 && *number <= 360.0)
            .ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "angle",
                    format!("Feature `{feature_id}` parameter `angle` must be in (0, 360]"),
                )
                .feature(feature_id)
            })?,
    };
    if (angle - 360.0).abs() > 1.0e-6 {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` partial revolve ({angle} deg) is not supported by the candidate kernel"
            ),
        )
        .feature(feature_id));
    }
    RevolveShape::new(profile, at, axis, feature_id)
}

fn parse_axis(params: &Map<String, Value>, feature_id: &str) -> Result<Axis, WorkerError> {
    match params.get("axis") {
        None | Some(Value::Null) => Ok(Axis::Z),
        Some(Value::String(text)) => Axis::parse(text).ok_or_else(|| {
            WorkerError::invalid_parameter(
                "axis",
                format!("Feature `{feature_id}` parameter `axis` must be x, y, z, -x, -y or -z"),
            )
            .feature(feature_id)
        }),
        Some(_) => Err(WorkerError::invalid_parameter(
            "axis",
            format!("Feature `{feature_id}` parameter `axis` must be x, y, z, -x, -y or -z"),
        )
        .feature(feature_id)),
    }
}

fn parse_at(params: &Map<String, Value>, feature_id: &str) -> Result<[f64; 3], WorkerError> {
    match params.get("at") {
        None | Some(Value::Null) => Ok([0.0, 0.0, 0.0]),
        Some(value) => {
            let array = value.as_array().ok_or_else(|| {
                WorkerError::invalid_parameter(
                    "at",
                    format!("Feature `{feature_id}` parameter `at` must be an array"),
                )
                .feature(feature_id)
            })?;
            if array.len() < 2 {
                return Err(WorkerError::invalid_parameter(
                    "at",
                    format!("Feature `{feature_id}` parameter `at` must be an array"),
                )
                .feature(feature_id));
            }
            let mut out = [0.0, 0.0, 0.0];
            let count = array.len().min(3);
            let parsed = parse_numbers(&array[..count], "at", feature_id)?;
            out[..count].copy_from_slice(&parsed);
            Ok(out)
        }
    }
}

fn parse_length(
    params: &Map<String, Value>,
    name: &str,
    feature_id: &str,
    allow_zero: bool,
) -> Result<f64, WorkerError> {
    let value = params
        .get(name)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .ok_or_else(|| {
            WorkerError::invalid_parameter(
                name,
                format!("Feature `{feature_id}` parameter `{name}` must be a finite number"),
            )
            .feature(feature_id)
        })?;
    if allow_zero {
        if value < 0.0 {
            return Err(WorkerError::invalid_parameter(
                name,
                format!("Feature `{feature_id}` parameter `{name}` must not be negative"),
            )
            .feature(feature_id));
        }
    } else if value <= 0.0 {
        return Err(WorkerError::invalid_parameter(
            name,
            format!("Feature `{feature_id}` parameter `{name}` must be positive"),
        )
        .feature(feature_id));
    }
    Ok(value)
}

fn parse_box(params: &Map<String, Value>, feature_id: &str) -> Result<BoxShape, WorkerError> {
    let size_value = params.get("size").ok_or_else(|| {
        WorkerError::invalid_parameter(
            "size",
            format!("Feature `{feature_id}` parameter `size` must be three positive numbers"),
        )
        .feature(feature_id)
    })?;
    let size_array = size_value.as_array().ok_or_else(|| {
        WorkerError::invalid_parameter(
            "size",
            format!("Feature `{feature_id}` parameter `size` must be an array"),
        )
        .feature(feature_id)
    })?;
    if size_array.len() < 3 {
        return Err(WorkerError::invalid_parameter(
            "size",
            format!("Feature `{feature_id}` parameter `size` must be three positive numbers"),
        )
        .feature(feature_id));
    }
    let size = parse_numbers(&size_array[..3], "size", feature_id)?;
    if size.iter().any(|value| *value <= 0.0) {
        return Err(WorkerError::invalid_parameter(
            "size",
            format!("Feature `{feature_id}` parameter `size` must contain positive numbers"),
        )
        .feature(feature_id));
    }
    let at = parse_at(params, feature_id)?;
    let anchor = match params.get("anchor") {
        None | Some(Value::Null) => "corner",
        Some(Value::String(anchor)) => anchor.as_str(),
        Some(_) => {
            return Err(WorkerError::invalid_parameter(
                "anchor",
                format!("Feature `{feature_id}` parameter `anchor` must be `corner` or `center`"),
            )
            .feature(feature_id));
        }
    };
    if anchor != "corner" && anchor != "center" {
        return Err(WorkerError::invalid_parameter(
            "anchor",
            format!("Feature `{feature_id}` parameter `anchor` must be `corner` or `center`"),
        )
        .feature(feature_id));
    }
    let min = if anchor == "center" {
        [
            at[0] - size[0] * 0.5,
            at[1] - size[1] * 0.5,
            at[2] - size[2] * 0.5,
        ]
    } else {
        at
    };
    let max = [min[0] + size[0], min[1] + size[1], min[2] + size[2]];
    Ok(BoxShape {
        min,
        max,
        feature_id: feature_id.to_owned(),
    })
}

fn parse_cylinder(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<CylinderShape, WorkerError> {
    let diameter = parse_length(params, "diameter", feature_id, false)?;
    let height = parse_length(params, "height", feature_id, false)?;
    let base = parse_at(params, feature_id)?;
    let axis = parse_axis(params, feature_id)?;
    Ok(CylinderShape::new(
        base,
        diameter * 0.5,
        height,
        axis,
        feature_id,
    ))
}

fn parse_sphere(params: &Map<String, Value>, feature_id: &str) -> Result<SphereShape, WorkerError> {
    let diameter = parse_length(params, "diameter", feature_id, false)?;
    let center = parse_at(params, feature_id)?;
    Ok(SphereShape::new(center, diameter * 0.5, feature_id))
}

fn parse_positive_count(
    params: &Map<String, Value>,
    name: &str,
    feature_id: &str,
) -> Result<usize, WorkerError> {
    let value = params
        .get(name)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value >= 1.0 && (*value - value.round()).abs() < 1.0e-9)
        .ok_or_else(|| {
            WorkerError::invalid_parameter(
                name,
                format!("Feature `{feature_id}` parameter `{name}` must be a positive integer"),
            )
            .feature(feature_id)
        })?;
    if value > 4096.0 {
        return Err(WorkerError::invalid_parameter(
            name,
            format!("Feature `{feature_id}` parameter `{name}` is too large"),
        )
        .feature(feature_id));
    }
    Ok(value as usize)
}

fn parse_spacing(
    params: &Map<String, Value>,
    name: &str,
    feature_id: &str,
) -> Result<f64, WorkerError> {
    // Not needed for a single row or column; callers check it when it is.
    if params.get(name).is_none_or(Value::is_null) {
        return Ok(0.0);
    }
    params
        .get(name)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value >= 0.0)
        .ok_or_else(|| {
            WorkerError::invalid_parameter(
                name,
                format!("Feature `{feature_id}` parameter `{name}` must be a non-negative finite number"),
            )
            .feature(feature_id)
        })
}

fn parse_hole_pattern(
    base: &BoxShape,
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<crate::finish::ProfiledBoxShape, WorkerError> {
    let diameter = parse_length(params, "diameter", feature_id, false)?;
    let at = parse_at(params, feature_id)?;
    let columns = parse_positive_count(params, "columns", feature_id)?;
    let rows = parse_positive_count(params, "rows", feature_id)?;
    let spacing_x = parse_spacing(params, "spacing_x", feature_id)?;
    let spacing_y = parse_spacing(params, "spacing_y", feature_id)?;
    let axis = parse_axis(params, feature_id)?;
    if axis != Axis::Z {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` hole_pattern currently supports only the z axis by the candidate kernel"
            ),
        )
        .feature(feature_id));
    }
    if columns > 1 && spacing_x <= 0.0 {
        return Err(WorkerError::invalid_parameter(
            "spacing_x",
            format!("Feature `{feature_id}` parameter `spacing_x` must be positive for multiple columns"),
        )
        .feature(feature_id));
    }
    if rows > 1 && spacing_y <= 0.0 {
        return Err(WorkerError::invalid_parameter(
            "spacing_y",
            format!("Feature `{feature_id}` parameter `spacing_y` must be positive for multiple rows"),
        )
        .feature(feature_id));
    }
    if columns.checked_mul(rows).is_none_or(|count| count > 1024) {
        return Err(WorkerError::invalid_parameter(
            "columns",
            format!("Feature `{feature_id}` hole_pattern supports at most 1024 holes"),
        )
        .feature(feature_id));
    }
    let mut centers = Vec::with_capacity(columns * rows);
    for row in 0..rows {
        for column in 0..columns {
            centers.push([
                at[0] + column as f64 * spacing_x,
                at[1] + row as f64 * spacing_y,
            ]);
        }
    }
    crate::finish::ProfiledBoxShape::hole_pattern(base, diameter * 0.5, centers, feature_id)
}

/// Depth of a blind hole, or `None` for a through hole. A `depth` on its own
/// makes the hole blind; an explicit `through` decides otherwise.
fn parse_blind_depth(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<Option<f64>, WorkerError> {
    let given = |name: &str| params.get(name).is_some_and(|value| !value.is_null());
    let through = match params.get("through") {
        None | Some(Value::Null) => !given("depth"),
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(WorkerError::invalid_parameter(
                "through",
                format!("Feature `{feature_id}` parameter `through` must be a boolean"),
            )
            .feature(feature_id));
        }
    };
    if through {
        return Ok(None);
    }
    if !given("depth") {
        return Err(WorkerError::invalid_parameter(
            "depth",
            format!("Feature `{feature_id}` is a blind hole and needs a positive `depth`"),
        )
        .feature(feature_id));
    }
    parse_length(params, "depth", feature_id, false).map(Some)
}

fn parse_hole(params: &Map<String, Value>, feature_id: &str) -> Result<HoleSpec, WorkerError> {
    let diameter = parse_length(params, "diameter", feature_id, false)?;
    let at = parse_at(params, feature_id)?;
    let axis = parse_axis(params, feature_id)?;
    let depth = parse_blind_depth(params, feature_id)?;
    let through = depth.is_none();
    Ok(HoleSpec {
        feature_id: feature_id.to_owned(),
        at,
        radius: diameter * 0.5,
        axis,
        through,
        depth,
    })
}

fn parse_cone(params: &Map<String, Value>, feature_id: &str) -> Result<ConeShape, WorkerError> {
    let bottom_diameter = parse_length(params, "bottom_diameter", feature_id, true)?;
    let top_diameter = match params.get("top_diameter") {
        None | Some(Value::Null) => 0.0,
        Some(_) => parse_length(params, "top_diameter", feature_id, true)?,
    };
    if bottom_diameter <= 0.0 && top_diameter <= 0.0 {
        return Err(WorkerError::invalid_parameter(
            "bottom_diameter",
            format!("Feature `{feature_id}` cone needs at least one non-zero diameter"),
        )
        .feature(feature_id));
    }
    let height = parse_length(params, "height", feature_id, false)?;
    let base = parse_at(params, feature_id)?;
    let axis = parse_axis(params, feature_id)?;
    Ok(ConeShape::new(
        base,
        bottom_diameter * 0.5,
        top_diameter * 0.5,
        height,
        axis,
        feature_id,
    ))
}

fn parse_numbers(values: &[Value], param: &str, feature_id: &str) -> Result<Vec<f64>, WorkerError> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        let number = value
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or_else(|| {
                WorkerError::invalid_parameter(
                    param,
                    format!(
                        "Feature `{feature_id}` parameter `{param}` must contain finite numbers"
                    ),
                )
                .feature(feature_id)
            })?;
        out.push(number);
    }
    Ok(out)
}

fn world_pose(
    occurrence: &Value,
    occurrences: &[Value],
    stack: &mut Vec<String>,
) -> Result<Pose, WorkerError> {
    let id = occurrence.get("id").and_then(Value::as_str).unwrap_or("");
    if !id.is_empty() {
        if stack.iter().any(|entry| entry == id) {
            return Err(WorkerError::simple(format!(
                "Occurrence parent cycle at `{id}`"
            )));
        }
        stack.push(id.to_owned());
    }
    let local = local_pose(occurrence)?;
    let parent_id = occurrence
        .get("parent")
        .and_then(Value::as_str)
        .unwrap_or("");
    let result = if parent_id.is_empty() {
        local
    } else {
        let parent = occurrences
            .iter()
            .find(|candidate| candidate.get("id").and_then(Value::as_str) == Some(parent_id))
            .ok_or_else(|| {
                WorkerError::simple(format!("Missing parent occurrence `{parent_id}`"))
            })?;
        let parent_pose = world_pose(parent, occurrences, stack)?;
        parent_pose.compose(local)
    };
    if !id.is_empty() {
        stack.pop();
    }
    Ok(result)
}

fn local_pose(occurrence: &Value) -> Result<Pose, WorkerError> {
    let rotation = optional_vec3(occurrence.get("rotation"), [0.0; 3], "rotation")?;
    let frame_rotation =
        optional_vec3(occurrence.get("frame_rotation"), [0.0; 3], "frame_rotation")?;
    let position = optional_vec3(occurrence.get("position"), [0.0; 3], "position")?;
    let mut matrix =
        Mat3::from_euler_degrees(rotation).mul(Mat3::from_euler_degrees(frame_rotation));
    if let Some(mirror) = occurrence.get("mirror").filter(|value| !value.is_null()) {
        let plane = match mirror {
            Value::String(plane) => Some(plane.as_str()),
            Value::Object(object) => object.get("plane").and_then(Value::as_str),
            _ => None,
        };
        if let Some(plane) = plane.filter(|plane| !plane.is_empty()) {
            let reflection = Mat3::reflection(plane).ok_or_else(|| {
                WorkerError::simple(format!("Unsupported mirror plane `{plane}`"))
            })?;
            matrix = matrix.mul(reflection);
        }
    }
    Ok(Pose {
        rotation: matrix,
        translation: position,
    })
}

fn optional_vec3(
    value: Option<&Value>,
    fallback: [f64; 3],
    name: &str,
) -> Result<[f64; 3], WorkerError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(fallback);
    };
    let array = value.as_array().ok_or_else(|| {
        WorkerError::invalid_parameter(name, format!("parameter `{name}` must be an array"))
    })?;
    if array.len() < 2 {
        return Err(WorkerError::invalid_parameter(
            name,
            format!("parameter `{name}` must be an array of numbers"),
        ));
    }
    let mut out = fallback;
    for index in 0..array.len().min(3) {
        let number = array[index]
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or_else(|| {
                WorkerError::invalid_parameter(
                    name,
                    format!("parameter `{name}` must contain finite numbers"),
                )
            })?;
        out[index] = number;
    }
    Ok(out)
}

fn publish_part(
    definition: &PartDef,
    occurrence: &Value,
    pose: Pose,
    profile: &mut BuildProfile,
) -> Result<Value, WorkerError> {
    let publish_started = Instant::now();
    let occurrence_object = occurrence
        .as_object()
        .ok_or_else(|| WorkerError::simple("Plan occurrence must be an object"))?;
    let name = match occurrence_object.get("name") {
        Some(Value::String(name)) => name.clone(),
        _ => definition.name.clone(),
    };
    let occurrence_id = occurrence_object
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let visible = occurrence_object
        .get("visible")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let shape = &definition.shape;
    let fingerprint = shape.fingerprint();
    let bounds = shape.rotated_bounds(pose.rotation);
    let mass_started = Instant::now();
    let mass = shape.mass_properties(pose.rotation);
    let face_areas = shape.face_areas();
    let face_perimeters = shape.face_perimeters();
    let face_curved_perimeters = shape.face_curved_perimeters();
    let face_count = shape.face_count();
    let edge_count = shape.edge_count();
    let solid_count = shape.solid_count();
    let (closed, loose_edges) = shape.topology_status();
    let mass_elapsed = mass_started.elapsed();

    let step_import_ids: Vec<String> = definition
        .step_imports
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    let mut features = Map::new();
    if step_import_ids.is_empty() {
        for (key, face) in shape.feature_roles() {
            let id = format!("face:{face}");
            let entry = features.entry(key).or_insert_with(|| json!([]));
            if let Some(items) = entry.as_array_mut()
                && !items.iter().any(|item| item.as_str() == Some(id.as_str()))
            {
                items.push(json!(id));
            }
        }
    } else {
        for feature_id in &step_import_ids {
            let ids: Vec<Value> = (0..face_count)
                .map(|index| json!(format!("face:{index}")))
                .collect();
            features.insert(format!("{feature_id}/body"), Value::Array(ids));
        }
    }

    let mut feature_kinds = Map::new();
    for (key, ids) in &features {
        let ids = ids.as_array().cloned().unwrap_or_default();
        let mut joined = String::new();
        for id in &ids {
            if let Some(id) = id.as_str() {
                joined.push_str(id);
                joined.push(';');
            }
        }
        let hash = sha256_hex_str(&format!("{fingerprint}:{key}:{joined}"));
        let face_count = ids
            .iter()
            .filter(|id| id.as_str().is_some_and(|id| id.starts_with("face:")))
            .count();
        let edge_count = ids.len().saturating_sub(face_count);
        let entity = if face_count > 0 && edge_count > 0 {
            "mixed"
        } else if edge_count > 0 {
            "edge"
        } else {
            "face"
        };
        feature_kinds.insert(
            key.clone(),
            json!({
                "entity": entity,
                "count": ids.len(),
                "faces": face_count,
                "edges": edge_count,
                "hash": hash,
            }),
        );
    }

    let axes = ["x", "y", "z"];
    let dimensions: Vec<Value> = (0..3)
        .map(|index| {
            json!({
                "id": format!("{name}:{}", axes[index]),
                "kind": "overall",
                "axis": axes[index],
                "value": bounds.size[index],
                "unit": "mm",
            })
        })
        .collect();
    let volume = mass.volume;
    let area = mass.area;
    let part_id = definition.id.clone();
    let mut generated: Vec<String> = (0..face_count)
        .map(|index| format!("face:{index}"))
        .chain((0..edge_count).map(|index| format!("edge:{index}")))
        .collect();
    generated.sort();
    let generated_for_import = generated.clone();
    let mut lineage_entries = Map::new();
    match shape {
        Shape::ChamferedBox(shape) => {
            lineage_entries.insert(
                shape.base.feature_id.clone(),
                json!({
                    "operation": "add",
                    "inputs": [],
                    "generated": generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
            lineage_entries.insert(
                shape.feature_id.clone(),
                json!({
                    "operation": "finish",
                    "inputs": [shape.base.feature_id.clone()],
                    "generated": [format!("face:{}", shape.surface_face)],
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
        }
        Shape::ProfiledBox(shape) => {
            use crate::finish::ProfiledBoxKind;
            match &shape.kind {
                ProfiledBoxKind::HolePattern {
                    feature_id,
                    centers,
                    ..
                } => {
                    lineage_entries.insert(
                        shape.base.feature_id.clone(),
                        json!({
                            "operation": "add",
                            "inputs": [],
                            "generated": generated,
                            "retained": [],
                            "modified": [],
                            "deleted": [],
                        }),
                    );
                    let walls: Vec<String> = (0..centers.len())
                        .map(|index| format!("face:{}", 6 + index))
                        .collect();
                    lineage_entries.insert(
                        feature_id.clone(),
                        json!({
                            "operation": "cut",
                            "inputs": [shape.base.feature_id.clone()],
                            "generated": walls,
                            "retained": [],
                            "modified": ["face:0", "face:1"],
                            "deleted": [],
                        }),
                    );
                }
                ProfiledBoxKind::MultiHole { holes } => {
                    lineage_entries.insert(
                        shape.base.feature_id.clone(),
                        json!({
                            "operation": "add",
                            "inputs": [],
                            "generated": generated,
                            "retained": [],
                            "modified": [],
                            "deleted": [],
                        }),
                    );
                    for (index, hole) in holes.iter().enumerate() {
                        lineage_entries.insert(
                            hole.feature_id.clone(),
                            json!({
                                "operation": "cut",
                                "inputs": [shape.base.feature_id.clone()],
                                "generated": [format!("face:{}", 6 + index)],
                                "retained": [],
                                "modified": ["face:0", "face:1"],
                                "deleted": [],
                            }),
                        );
                    }
                }
                ProfiledBoxKind::BoxCut {
                    cut_feature_id,
                    hole_feature_id,
                    ..
                } => {
                    lineage_entries.insert(
                        shape.base.feature_id.clone(),
                        json!({
                            "operation": "add",
                            "inputs": [],
                            "generated": generated,
                            "retained": [],
                            "modified": [],
                            "deleted": [],
                        }),
                    );
                    let hole_faces: Vec<String> = shape
                        .roles
                        .iter()
                        .filter(|(key, _)| key == &format!("{hole_feature_id}/wall"))
                        .map(|(_, face)| format!("face:{face}"))
                        .collect();
                    lineage_entries.insert(
                        hole_feature_id.clone(),
                        json!({
                            "operation": "cut",
                            "inputs": [shape.base.feature_id.clone()],
                            "generated": hole_faces,
                            "retained": [],
                            "modified": [],
                            "deleted": [],
                        }),
                    );
                    let cut_faces: Vec<String> = shape
                        .roles
                        .iter()
                        .filter(|(key, _)| key == &format!("{cut_feature_id}/surface"))
                        .map(|(_, face)| format!("face:{face}"))
                        .collect();
                    lineage_entries.insert(
                        cut_feature_id.clone(),
                        json!({
                            "operation": "cut",
                            "inputs": [shape.base.feature_id.clone()],
                            "generated": cut_faces,
                            "retained": [],
                            "modified": [],
                            "deleted": [],
                        }),
                    );
                }
                ProfiledBoxKind::Rounded {
                    finish_id,
                    hole_feature_id,
                    hole_centers,
                    ..
                } => {
                    lineage_entries.insert(
                        shape.base.feature_id.clone(),
                        json!({
                            "operation": "add",
                            "inputs": [],
                            "generated": generated,
                            "retained": [],
                            "modified": [],
                            "deleted": [],
                        }),
                    );
                    if let Some(hole_id) = hole_feature_id {
                        let walls: Vec<String> = (0..hole_centers.len())
                            .map(|index| format!("face:{}", 10 + index))
                            .collect();
                        lineage_entries.insert(
                            hole_id.clone(),
                            json!({
                                "operation": "cut",
                                "inputs": [shape.base.feature_id.clone()],
                                "generated": walls,
                                "retained": [],
                                "modified": ["face:0", "face:1"],
                                "deleted": [],
                            }),
                        );
                    }
                    let input = hole_feature_id
                        .clone()
                        .unwrap_or_else(|| shape.base.feature_id.clone());
                    lineage_entries.insert(
                        finish_id.clone(),
                        json!({
                            "operation": "finish",
                            "inputs": [input],
                            "generated": ["face:3", "face:5", "face:7", "face:9"],
                            "retained": [],
                            "modified": [],
                            "deleted": [],
                        }),
                    );
                }
            }
        }
        Shape::ShellPrism(shape) => {
            lineage_entries.insert(
                shape.base_feature_id.clone(),
                json!({
                    "operation": "add",
                    "inputs": [],
                    "generated": generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
            if let Some(finish_id) = &shape.finish_id {
                lineage_entries.insert(
                    finish_id.clone(),
                    json!({
                        "operation": "finish",
                        "inputs": [shape.base_feature_id.clone()],
                        "generated": [],
                        "retained": [],
                        "modified": [],
                        "deleted": [],
                    }),
                );
            }
            let shell_generated: Vec<String> = shape
                .faces
                .iter()
                .enumerate()
                .filter(|(_, kind)| matches!(kind, crate::shell::ShellPrismFaceKind::InnerSide(_) | crate::shell::ShellPrismFaceKind::InnerFloor | crate::shell::ShellPrismFaceKind::InnerCeiling))
                .map(|(index, _)| format!("face:{index}"))
                .collect();
            lineage_entries.insert(
                shape.shell_id.clone(),
                json!({
                    "operation": "finish",
                    "inputs": [shape.finish_id.clone().unwrap_or_else(|| shape.base_feature_id.clone())],
                    "generated": shell_generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
        }
        Shape::ShellBox(shape) => {
            lineage_entries.insert(
                shape.base.feature_id.clone(),
                json!({
                    "operation": "add",
                    "inputs": [],
                    "generated": generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
            let shell_generated: Vec<String> = shape
                .faces
                .iter()
                .enumerate()
                .filter(|(_, face)| face.inner)
                .map(|(index, _)| format!("face:{index}"))
                .collect();
            lineage_entries.insert(
                shape.feature_id.clone(),
                json!({
                    "operation": "finish",
                    "inputs": [shape.base.feature_id.clone()],
                    "generated": shell_generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
            if let Some(chamfer_id) = &shape.chamfer_id {
                let chamfer_generated: Vec<String> = shape
                    .faces
                    .iter()
                    .enumerate()
                    .filter(|(_, face)| face.chamfer)
                    .map(|(index, _)| format!("face:{index}"))
                    .collect();
                lineage_entries.insert(
                    chamfer_id.clone(),
                    json!({
                        "operation": "finish",
                        "inputs": [shape.feature_id.clone()],
                        "generated": chamfer_generated,
                        "retained": [],
                        "modified": [],
                        "deleted": [],
                    }),
                );
            }
        }
        Shape::ChamferedHoledBox(shape) => {
            lineage_entries.insert(
                shape.base.base.feature_id.clone(),
                json!({
                    "operation": "add",
                    "inputs": [],
                    "generated": generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
            lineage_entries.insert(
                shape.base.hole.feature_id.clone(),
                json!({
                    "operation": "cut",
                    "inputs": [shape.base.base.feature_id.clone()],
                    "generated": [format!("face:{}", shape.base.wall_face())],
                    "retained": [],
                    "modified": [format!("face:{}", 2 * shape.base.hole.axis_index()), format!("face:{}", 2 * shape.base.hole.axis_index() + 1)],
                    "deleted": [],
                }),
            );
            lineage_entries.insert(
                shape.feature_id.clone(),
                json!({
                    "operation": "finish",
                    "inputs": [shape.base.hole.feature_id.clone()],
                    "generated": ["face:7"],
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
        }
        Shape::FilletedExtrude(shape) => {
            lineage_entries.insert(
                shape.extrude.feature_id.clone(),
                json!({
                    "operation": "add",
                    "inputs": [],
                    "generated": generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
            lineage_entries.insert(
                shape.finish_id.clone(),
                json!({
                    "operation": "finish",
                    "inputs": [shape.extrude.feature_id.clone()],
                    "generated": [format!("face:{}", shape.surface_face)],
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
        }
        Shape::CylinderWithHole(shape) => {
            let cylinder = &shape.cylinder;
            lineage_entries.insert(
                cylinder.feature_id.clone(),
                json!({
                    "operation": "add",
                    "inputs": [],
                    "generated": generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
            lineage_entries.insert(
                shape.hole.feature_id.clone(),
                json!({
                    "operation": "cut",
                    "inputs": [
                        format!("{}/side", cylinder.feature_id),
                        format!("{}/top", cylinder.feature_id),
                        format!("{}/bottom", cylinder.feature_id),
                    ],
                    "generated": ["face:3"],
                    "retained": ["face:0"],
                    "modified": [
                        {"from": [format!("{}/top", cylinder.feature_id)], "to": ["face:1"]},
                        {"from": [format!("{}/bottom", cylinder.feature_id)], "to": ["face:2"]},
                    ],
                    "deleted": [],
                }),
            );
        }
        Shape::BoxWithHoles(holed) => {
            lineage_entries.insert(
                holed.base.feature_id.clone(),
                json!({
                    "operation": "add",
                    "inputs": [],
                    "generated": generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
            let base_feature = holed.base.feature_id.clone();
            let axis = holed.hole.axis_index();
            let (min_role, max_role) = match axis {
                0 => ("x_min", "x_max"),
                1 => ("y_min", "y_max"),
                _ => ("bottom", "top"),
            };
            let inputs: Vec<String> = [
                "x_min", "x_max", "y_min", "y_max", "bottom", "top",
            ]
            .iter()
            .map(|role| format!("{base_feature}/{role}"))
            .collect();
            let modified = vec![
                json!({
                    "from": [format!("{base_feature}/{min_role}")],
                    "to": [format!("face:{}", 2 * axis)],
                }),
                json!({
                    "from": [format!("{base_feature}/{max_role}")],
                    "to": [format!("face:{}", 2 * axis + 1)],
                }),
            ];
            let retained: Vec<String> = (0..6)
                .filter(|index| *index != 2 * axis && *index != 2 * axis + 1)
                .map(|index| format!("face:{index}"))
                .collect();
            lineage_entries.insert(
                holed.hole.feature_id.clone(),
                json!({
                    "operation": "cut",
                    "inputs": inputs,
                    "generated": [format!("face:{}", holed.wall_face())],
                    "retained": retained,
                    "modified": modified,
                    "deleted": [],
                }),
            );
        }
        Shape::FeatureBox(shape) => {
            lineage_entries.insert(
                shape.base.feature_id.clone(),
                json!({
                    "operation": "add",
                    "inputs": [],
                    "generated": generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
            lineage_entries.insert(
                shape.feature_id.clone(),
                json!({
                    "operation": if shape.is_finish() { "finish" } else { "cut" },
                    "inputs": [shape.base.feature_id.clone()],
                    "generated": generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
        }
        Shape::BooleanBox(shape) => {
            let mut previous: Option<String> = None;
            for (index, operand) in shape.operands.iter().enumerate() {
                let inputs: Vec<String> = previous.iter().cloned().collect();
                let entry_generated = if index + 1 == shape.operands.len() {
                    generated.clone()
                } else {
                    Vec::new()
                };
                lineage_entries.insert(
                    operand.feature_id.clone(),
                    json!({
                        "operation": operand.operation,
                        "inputs": inputs,
                        "generated": entry_generated,
                        "retained": [],
                        "modified": [],
                        "deleted": [],
                    }),
                );
                previous = Some(operand.feature_id.clone());
            }
        }
        Shape::Compound(shape) => {
            let mut previous: Option<String> = None;
            for (index, child) in shape.shapes.iter().enumerate() {
                let feature_id = child.feature_id().to_owned();
                let inputs: Vec<String> = previous.iter().cloned().collect();
                let entry_generated = if index + 1 == shape.shapes.len() {
                    generated.clone()
                } else {
                    Vec::new()
                };
                lineage_entries.insert(
                    feature_id.clone(),
                    json!({
                        "operation": "add",
                        "inputs": inputs,
                        "generated": entry_generated,
                        "retained": [],
                        "modified": [],
                        "deleted": [],
                    }),
                );
                previous = Some(feature_id);
            }
        }
        _ => {
            lineage_entries.insert(
                shape.feature_id().to_owned(),
                json!({
                    "operation": "add",
                    "inputs": [],
                    "generated": generated,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
        }
    }
    if !step_import_ids.is_empty() {
        lineage_entries.clear();
        for feature_id in &step_import_ids {
            lineage_entries.insert(
                feature_id.clone(),
                json!({
                    "operation": "add",
                    "inputs": [],
                    "generated": generated_for_import,
                    "retained": [],
                    "modified": [],
                    "deleted": [],
                }),
            );
        }
    }
    let lineage = Value::Object(lineage_entries);
    let mut part = json!({
        "id": sha256_hex_str(&name).chars().take(24).collect::<String>(),
        "instance_id": name,
        "name": name,
        "position": pose.translation,
        "bounds": bounds.json(),
        "face_areas": face_areas,
        "face_perimeters": face_perimeters,
        "face_curved_perimeters": face_curved_perimeters,
        "volume": volume,
        "area": area,
        "centroid": mass.centroid,
        "inertia": mass.inertia,
        "shape_kind": "Solid",
        "face_count": face_count,
        "edge_count": edge_count,
        "solids": solid_count,
        "shells": shape.shell_count(),
        "features": Value::Object(features),
        "feature_kinds": Value::Object(feature_kinds),
        "accuracy": "exact",
        "units": "mm",
        "geometry_fingerprint": {
            "format": FINGERPRINT_FORMAT,
            "sha256": fingerprint,
            "producer": PRODUCER,
            "kernel": PRODUCER,
        },
        "dimensions": dimensions,
        "visible": visible,
        "topology": {"faces": face_count, "edges": edge_count, "loose_edges": loose_edges, "closed": closed},
        "native": {"part": part_id, "occurrence": occurrence_id},
        "lineage": lineage,
    });
    if !step_import_ids.is_empty() {
        part["step_imports"] = definition.step_imports.clone();
    }
    if let Some(references) = definition
        .plan_part
        .get("references")
        .and_then(Value::as_array)
    {
        let mut resolved = Map::new();
        for reference in references {
            let reference_object = reference
                .as_object()
                .ok_or_else(|| WorkerError::simple("Part reference must be an object"))?;
            let feature = reference_object
                .get("feature")
                .and_then(Value::as_str)
                .unwrap_or("");
            let role = reference_object
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("");
            let key = format!("{feature}/{role}");
            let ids = part["features"]
                .get(&key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let expected = reference_object
                .get("expected")
                .and_then(Value::as_str)
                .unwrap_or("one");
            let reference_id = reference_object
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("?");
            if expected == "one" && ids.len() != 1 {
                return Err(WorkerError::new(
                    "REFERENCE_UNRESOLVED",
                    format!(
                        "Reference `{reference_id}` expected one entity, found {}",
                        ids.len()
                    ),
                ));
            }
            resolved.insert(reference_id.to_owned(), json!(ids));
        }
        part["resolved_references"] = Value::Object(resolved);
    }
    if let Some(color) = occurrence_object
        .get("color")
        .filter(|value| !value.is_null())
        .or_else(|| {
            definition
                .plan_part
                .get("color")
                .filter(|value| !value.is_null())
        })
    {
        part["color"] = color.clone();
    }
    let density = definition
        .plan_part
        .get("density_kg_m3")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if density > 0.0 {
        part["mass_kg"] = json!(volume * 1e-9 * density);
    }
    if let Some(fastener) = occurrence_object
        .get("fastener")
        .filter(|value| value.is_object())
    {
        part["fastener"] = fastener.clone();
    }
    let publication_elapsed = publish_started.elapsed().saturating_sub(mass_elapsed);
    profile.mass_properties_ns = profile
        .mass_properties_ns
        .saturating_add(mass_elapsed.as_nanos());
    profile.publication_ns = profile
        .publication_ns
        .saturating_add(publication_elapsed.as_nanos());
    Ok(part)
}

fn f32_bytes(values: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

fn u32_bytes(values: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

fn write_buffer(cache: &Path, bytes: &[u8]) -> Result<Value, WorkerError> {
    let digest = sha256_hex(bytes);
    let handle = format!("{digest}.bin");
    let target = cache.join(&handle);
    let existing = std::fs::metadata(&target)
        .map(|metadata| metadata.len() == bytes.len() as u64)
        .unwrap_or(false)
        && std::fs::read(&target)
            .map(|data| data == bytes)
            .unwrap_or(false);
    if !existing {
        let temporary = cache.join(format!(
            ".{}.{}.{}.tmp",
            digest,
            std::process::id(),
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&temporary, bytes)
            .and_then(|()| cadpad_core::platform::rename(&temporary, &target))
            .map_err(|error| {
                let _ = std::fs::remove_file(&temporary);
                WorkerError::simple(format!("Could not publish mesh buffer: {error}"))
            })?;
    }
    Ok(json!({
        "handle": handle,
        "sha256": digest,
        "bytes": bytes.len(),
    }))
}

fn mesh_json(
    cache: &Path,
    shape: &Shape,
    local: &LocalMesh,
    rotation: Mat3,
    deflection: f64,
) -> Result<Value, WorkerError> {
    let data = place_mesh(local, rotation);
    let vertices = write_buffer(cache, &f32_bytes(&data.vertices))?;
    let normals = write_buffer(cache, &f32_bytes(&data.normals))?;
    let triangles = write_buffer(cache, &u32_bytes(&data.triangles))?;
    let triangles_per_face = write_buffer(cache, &u32_bytes(&data.triangles_per_face))?;
    let face_types = write_buffer(cache, &u32_bytes(&data.face_types))?;
    let edges = write_buffer(cache, &f32_bytes(&data.edges))?;
    let segments_per_edge = write_buffer(cache, &u32_bytes(&data.segments_per_edge))?;
    let edge_types = write_buffer(cache, &u32_bytes(&data.edge_types))?;
    let mut buffers = Map::new();
    buffers.insert("vertices".to_owned(), vertices.clone());
    buffers.insert("normals".to_owned(), normals);
    buffers.insert("triangles".to_owned(), triangles);
    buffers.insert("triangles_per_face".to_owned(), triangles_per_face);
    buffers.insert("face_types".to_owned(), face_types);
    buffers.insert("edges".to_owned(), edges);
    buffers.insert("segments_per_edge".to_owned(), segments_per_edge);
    buffers.insert("edge_types".to_owned(), edge_types);
    buffers.insert("obj_vertices".to_owned(), vertices);
    let face_ids: Vec<Value> = (0..shape.face_count())
        .map(|index| json!(format!("face:{index}")))
        .collect();
    let edge_ids: Vec<Value> = (0..shape.edge_count())
        .map(|index| json!(format!("edge:{index}")))
        .collect();
    Ok(json!({
        "buffers": Value::Object(buffers),
        "face_ids": face_ids,
        "edge_ids": edge_ids,
        "format": MESH_FORMAT,
        "tolerance_mm": deflection,
        "cache_policy": display_policy_for(deflection),
        "mesh_frame": matrix3_json(rotation),
    }))
}

fn semantic_labels(occurrence: &BuiltOccurrence, entity_id: &str) -> Vec<String> {
    let mut labels = Vec::new();
    if let Some(features) = occurrence.part.get("features").and_then(Value::as_object) {
        for (key, ids) in features {
            if ids
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(entity_id)))
            {
                labels.push(key.clone());
            }
        }
    }
    labels.sort();
    labels
}

fn base_inspect_item(
    reference: &Value,
    bounds: Bounds,
    center: [f64; 3],
    semantic_labels: Vec<String>,
    kind: &str,
    position: [f64; 3],
) -> Value {
    json!({
        "reference": reference,
        "bounds": bounds.json(),
        "center": center,
        "coordinate_space": "part_local",
        "world_bounds": bounds.translated(position).json(),
        "world_center": std::array::from_fn::<f64, 3, _>(|axis| center[axis] + position[axis]),
        "semantic_labels": semantic_labels,
        "kind": kind,
    })
}

enum Measured<'a> {
    Part(&'a BuiltOccurrence),
    Face(&'a BuiltOccurrence, usize),
    Edge(&'a BuiltOccurrence, usize),
}

fn measured_world_bounds(measured: &Measured<'_>) -> Bounds {
    let (occurrence, bounds) = match measured {
        Measured::Part(occurrence) => (
            *occurrence,
            occurrence.shape.rotated_bounds(occurrence.pose.rotation),
        ),
        Measured::Face(occurrence, index) => (
            *occurrence,
            occurrence
                .shape
                .face_rotated_bounds(*index, occurrence.pose.rotation),
        ),
        Measured::Edge(occurrence, index) => (
            *occurrence,
            occurrence
                .shape
                .edge_rotated_bounds(*index, occurrence.pose.rotation),
        ),
    };
    bounds.translated(occurrence.pose.translation)
}

fn bounds_distance_points(a: Bounds, b: Bounds) -> (f64, [f64; 3], [f64; 3]) {
    let mut point_a = [0.0; 3];
    let mut point_b = [0.0; 3];
    let mut total = 0.0;
    for axis in 0..3 {
        let gap = if a.max[axis] < b.min[axis] {
            point_a[axis] = a.max[axis];
            point_b[axis] = b.min[axis];
            b.min[axis] - a.max[axis]
        } else if b.max[axis] < a.min[axis] {
            point_a[axis] = a.min[axis];
            point_b[axis] = b.max[axis];
            a.min[axis] - b.max[axis]
        } else {
            let mid = 0.5 * (a.min[axis].max(b.min[axis]) + a.max[axis].min(b.max[axis]));
            point_a[axis] = mid;
            point_b[axis] = mid;
            0.0
        };
        total += gap * gap;
    }
    let distance = total.sqrt();
    (if distance <= TOL_MM { 0.0 } else { distance }, point_a, point_b)
}

fn section_mesh_points_and_area(
    shape: &Shape,
    rotation: Mat3,
    face: Option<usize>,
    normal: [f64; 3],
    offset: f64,
    u_axis: [f64; 3],
    v_axis: [f64; 3],
) -> (Vec<[f64; 3]>, f64) {
    let data = build_mesh_data(shape, rotation, crate::DEFAULT_DEFLECTION);
    let vertices: Vec<[f64; 3]> = data
        .vertices
        .chunks_exact(3)
        .map(|chunk| [chunk[0] as f64, chunk[1] as f64, chunk[2] as f64])
        .collect();
    let (start_triangle, triangle_count) = match face {
        Some(index) => {
            let start: usize = data.triangles_per_face[..index]
                .iter()
                .map(|count| *count as usize)
                .sum();
            (start, data.triangles_per_face[index] as usize)
        }
        None => (0, data.triangles.len() / 3),
    };
    let mut points = Vec::new();
    let mut signed_area_2 = 0.0;
    for triangle in start_triangle..start_triangle + triangle_count {
        let indices = &data.triangles[triangle * 3..triangle * 3 + 3];
        let corners = [
            vertices[indices[0] as usize],
            vertices[indices[1] as usize],
            vertices[indices[2] as usize],
        ];
        let mut tri_pts = Vec::new();
        for edge in 0..3 {
            collect_segment_plane_points_normal(
                corners[edge],
                corners[(edge + 1) % 3],
                normal,
                offset,
                &mut tri_pts,
            );
        }
        if tri_pts.len() >= 2 {
            let a = tri_pts[0];
            let b = tri_pts[tri_pts.len() - 1];
            if distance(a, b) > TOL_MM {
                let tri_n = crate::geometry::cross(
                    sub(corners[1], corners[0]),
                    sub(corners[2], corners[0]),
                );
                let desired_dir = crate::geometry::cross(normal, tri_n);
                let (p0, p1) = if dot(sub(b, a), desired_dir) >= 0.0 {
                    (a, b)
                } else {
                    (b, a)
                };
                let (u0, v0) = (dot(p0, u_axis), dot(p0, v_axis));
                let (u1, v1) = (dot(p1, u_axis), dot(p1, v_axis));
                signed_area_2 += u0 * v1 - u1 * v0;
            }
        }
        points.extend(tri_pts);
    }
    (dedup_points(points), 0.5 * signed_area_2.abs())
}

fn collect_segment_plane_points_normal(
    a: [f64; 3],
    b: [f64; 3],
    normal: [f64; 3],
    offset: f64,
    out: &mut Vec<[f64; 3]>,
) {
    let va = dot(normal, a) - offset;
    let vb = dot(normal, b) - offset;
    if va.abs() <= TOL_MM && vb.abs() <= TOL_MM {
        out.push(a);
        out.push(b);
        return;
    }
    if va.abs() <= TOL_MM {
        out.push(a);
        return;
    }
    if vb.abs() <= TOL_MM {
        out.push(b);
        return;
    }
    if (va > 0.0 && vb < 0.0) || (va < 0.0 && vb > 0.0) {
        let t = va / (va - vb);
        out.push(add(a, scale(sub(b, a), t)));
    }
}

fn dedup_points(points: Vec<[f64; 3]>) -> Vec<[f64; 3]> {
    let mut out: Vec<[f64; 3]> = Vec::new();
    for point in points {
        if !out
            .iter()
            .any(|existing| distance(*existing, point) <= TOL_MM * 10.0)
        {
            out.push(point);
        }
    }
    out
}

fn sort_planar_polygon_basis(points: &mut [[f64; 3]], u_axis: [f64; 3], v_axis: [f64; 3]) {
    let count = points.len() as f64;
    let centroid = [
        points.iter().map(|p| p[0]).sum::<f64>() / count,
        points.iter().map(|p| p[1]).sum::<f64>() / count,
        points.iter().map(|p| p[2]).sum::<f64>() / count,
    ];
    points.sort_by(|a, b| {
        let da = sub(*a, centroid);
        let db = sub(*b, centroid);
        let (au, av) = (dot(da, u_axis), dot(da, v_axis));
        let (bu, bv) = (dot(db, u_axis), dot(db, v_axis));
        av.atan2(au)
            .partial_cmp(&bv.atan2(bu))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
}

fn planar_polygon_area(points: &[[f64; 3]], u_axis: [f64; 3], v_axis: [f64; 3]) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    let sum: f64 = (0..points.len())
        .map(|i| {
            let j = (i + 1) % points.len();
            let (ui, vi) = (dot(points[i], u_axis), dot(points[i], v_axis));
            let (uj, vj) = (dot(points[j], u_axis), dot(points[j], v_axis));
            ui * vj - uj * vi
        })
        .sum();
    0.5 * sum.abs()
}

fn parse_split_plane(
    params: &Map<String, Value>,
    feature_id: &str,
) -> Result<crate::booleans::SplitPlane, WorkerError> {
    let source = if let Some(plane_obj) = params.get("plane").and_then(Value::as_object) {
        plane_obj
    } else {
        params
    };
    let axis_str = source
        .get("axis")
        .and_then(Value::as_str)
        .or_else(|| params.get("plane").and_then(Value::as_str));
    let normal = if let Some(normal_val) = source.get("normal") {
        let arr = normal_val.as_array().filter(|a| a.len() == 3).ok_or_else(|| {
            WorkerError::invalid_parameter(
                "normal",
                format!("Feature `{feature_id}` split normal must be [nx, ny, nz]"),
            )
            .feature(feature_id)
        })?;
        let raw = [
            arr[0].as_f64().unwrap_or(f64::NAN),
            arr[1].as_f64().unwrap_or(f64::NAN),
            arr[2].as_f64().unwrap_or(f64::NAN),
        ];
        if !raw.iter().all(|v| v.is_finite()) {
            return Err(WorkerError::invalid_parameter(
                "normal",
                format!("Feature `{feature_id}` split normal must be finite"),
            )
            .feature(feature_id));
        }
        raw
    } else {
        let axis_name = axis_str.unwrap_or("z");
        let axis = match axis_name {
            "x" | "-x" => 0usize,
            "y" | "-y" => 1,
            "z" | "-z" => 2,
            other => {
                return Err(WorkerError::invalid_parameter(
                    "axis",
                    format!("Feature `{feature_id}` split axis `{other}` must be x, y or z"),
                )
                .feature(feature_id));
            }
        };
        let mut n = [0.0; 3];
        n[axis] = if axis_name.starts_with('-') { -1.0 } else { 1.0 };
        if let Some(deg) = source.get("angle_deg").and_then(Value::as_f64) {
            if !deg.is_finite() {
                return Err(WorkerError::invalid_parameter(
                    "angle_deg",
                    format!("Feature `{feature_id}` split angle_deg must be finite"),
                )
                .feature(feature_id));
            }
            let theta = deg.to_radians();
            let perp_axis = if axis == 0 { 1 } else { 0 };
            n[axis] *= theta.cos();
            n[perp_axis] = theta.sin();
        }
        n
    };
    let norm = dot(normal, normal).sqrt();
    if !norm.is_finite() || norm <= 1.0e-12 {
        return Err(WorkerError::invalid_parameter(
            "normal",
            format!("Feature `{feature_id}` split normal must be non-zero"),
        )
        .feature(feature_id));
    }
    let unit_normal = scale(normal, 1.0 / norm);
    let offset = if let Some(origin_val) = source
        .get("origin")
        .or_else(|| source.get("point"))
        .or_else(|| source.get("at"))
    {
        let arr = origin_val.as_array().filter(|a| a.len() == 3).ok_or_else(|| {
            WorkerError::invalid_parameter(
                "origin",
                format!("Feature `{feature_id}` split origin must be [x, y, z]"),
            )
            .feature(feature_id)
        })?;
        let origin = [
            arr[0].as_f64().unwrap_or(f64::NAN),
            arr[1].as_f64().unwrap_or(f64::NAN),
            arr[2].as_f64().unwrap_or(f64::NAN),
        ];
        if !origin.iter().all(|v| v.is_finite()) {
            return Err(WorkerError::invalid_parameter(
                "origin",
                format!("Feature `{feature_id}` split origin must be finite"),
            )
            .feature(feature_id));
        }
        dot(unit_normal, origin)
    } else {
        match source.get("offset") {
            None | Some(Value::Null) => 0.0,
            Some(Value::Number(num)) => {
                let val = num.as_f64().unwrap_or(f64::NAN);
                if !val.is_finite() {
                    return Err(WorkerError::invalid_parameter(
                        "offset",
                        format!("Feature `{feature_id}` split offset must be finite"),
                    )
                    .feature(feature_id));
                }
                val
            }
            Some(_) => {
                return Err(WorkerError::invalid_parameter(
                    "offset",
                    format!("Feature `{feature_id}` split offset must be finite"),
                )
                .feature(feature_id));
            }
        }
    };
    crate::booleans::SplitPlane::from_normal_offset(unit_normal, offset).ok_or_else(|| {
        WorkerError::invalid_parameter(
            "plane",
            format!("Feature `{feature_id}` split plane is invalid"),
        )
        .feature(feature_id)
    })
}
