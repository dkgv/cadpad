//! Rest-state plan chunk evaluation for the analytic candidate primitives.
//!
//! The evaluator supports the `requirements-eval-v1` worker reply shape and
//! exact analytic measures for the box, cylinder, sphere and truncated-cone
//! primitives. Measurements are evaluated in world coordinates through the
//! built occurrence poses; no topology rewriting is performed here.
use crate::WorkerError;
use crate::geometry::{
    Bounds, Pose, Shape, TOL_MM, add, cross, distance, dot, normalize, scale, sha256_hex_str, sub,
    world_triangles,
};
use crate::model::{BuiltModel, BuiltOccurrence};
use serde_json::{Map, Value, json};
use std::f64::consts::PI;
use std::time::Instant;

pub const EVAL_FORMAT: &str = "requirements-eval-v1";

#[derive(Clone, Copy, Debug)]
enum EntityKind {
    Part,
    Face(usize),
    Edge(usize),
}

struct PlanEntity<'a> {
    label: String,
    kind: EntityKind,
    occurrence: &'a BuiltOccurrence,
}

enum EvalError {
    UnsupportedPrimitive,
    Message(String),
}

type EvalResult<T> = Result<T, EvalError>;

fn message(error: impl Into<String>) -> EvalError {
    EvalError::Message(error.into())
}

struct Measured {
    value: f64,
    witness: Option<Value>,
    items: Vec<Value>,
    pairs_total: u64,
    pairs_pruned: u64,
    min: Option<f64>,
    max: Option<f64>,
    features: Option<Value>,
}

impl Measured {
    fn new() -> Self {
        Self {
            value: 0.0,
            witness: None,
            items: Vec::new(),
            pairs_total: 0,
            pairs_pruned: 0,
            min: None,
            max: None,
            features: None,
        }
    }
}

pub fn evaluate_plan_chunk(
    model: &BuiltModel,
    params: &Value,
    revision: &str,
) -> Result<Value, WorkerError> {
    if revision != model.revision {
        return Err(WorkerError::simple(
            "Plan chunk revision does not match the built model",
        ));
    }
    let started = Instant::now();
    let chunk_limit = params
        .get("limits")
        .and_then(Value::as_object)
        .and_then(|limits| limits.get("chunk_time_limit_s"))
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .unwrap_or(120.0);
    let states = params
        .get("states")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut states_out = Vec::with_capacity(states.len());
    let mut timing_measurements = Vec::new();

    for state in &states {
        let state_id = state
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let has_params = state.get("params").is_some_and(|value| {
            if value.is_null() {
                return false;
            }
            value.as_object().map_or(true, |object| !object.is_empty())
        });
        let has_moves = state
            .get("moves")
            .and_then(Value::as_array)
            .is_some_and(|moves| !moves.is_empty());
        if has_params || has_moves {
            states_out.push(json!({
                "id": state_id,
                "status": "error",
                "error": {
                    "code": "UNSUPPORTED_OPERATION",
                    "message": "Native plan evaluation supports rest-state measurements only"
                },
                "measurements": [],
            }));
            continue;
        }
        let specs = state
            .get("measurements")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut measurements_out = Vec::with_capacity(specs.len());
        for spec in &specs {
            let mid = spec
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let primitive = spec
                .get("primitive")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let measurement_started = Instant::now();
            if started.elapsed().as_secs_f64() > chunk_limit {
                measurements_out.push(measurement_error(&mid, &primitive, "chunk_time_limit"));
                let elapsed = measurement_started.elapsed().as_secs_f64();
                timing_measurements.push(json!({
                    "state": state_id,
                    "id": mid,
                    "broad_s": elapsed,
                    "job_cpu_s": elapsed,
                }));
                continue;
            }
            let outcome = evaluate_measurement(model, spec, &primitive);
            let measurement = match outcome {
                Ok(measured) => measurement_ok(&mid, &primitive, measured),
                Err(EvalError::UnsupportedPrimitive) => {
                    measurement_error(&mid, &primitive, "unsupported_primitive")
                }
                Err(EvalError::Message(reason)) => measurement_error(&mid, &primitive, &reason),
            };
            measurements_out.push(measurement);
            let elapsed = measurement_started.elapsed().as_secs_f64();
            timing_measurements.push(json!({
                "state": state_id,
                "id": mid,
                "broad_s": elapsed,
                "job_cpu_s": elapsed,
            }));
        }
        states_out.push(json!({
            "id": state_id,
            "status": "ok",
            "measurements": measurements_out,
        }));
    }

    let results = json!({"states": states_out});
    let canonical = serde_json::to_string(&results).unwrap_or_default();
    Ok(json!({
        "format": EVAL_FORMAT,
        "chunk_id": params.get("chunk_id").and_then(Value::as_str).unwrap_or(""),
        "status": "complete",
        "reason": Value::Null,
        "results": results,
        "results_sha256": sha256_hex_str(&canonical),
        "timings": {
            "total_s": started.elapsed().as_secs_f64(),
            "measurements": timing_measurements,
            "phases": json!({}),
            "states": json!([]),
            "jobs": json!([]),
        },
        "cache": {"result_hits": 0, "result_misses": 0},
    }))
}

fn measurement_ok(id: &str, primitive: &str, measured: Measured) -> Value {
    let mut object = Map::new();
    object.insert("id".to_owned(), json!(id));
    object.insert("primitive".to_owned(), json!(primitive));
    object.insert("status".to_owned(), json!("ok"));
    object.insert("value".to_owned(), json!(measured.value));
    object.insert(
        "witness".to_owned(),
        measured.witness.unwrap_or(Value::Null),
    );
    object.insert("reason".to_owned(), Value::Null);
    object.insert("items".to_owned(), json!(measured.items));
    object.insert("pairs_total".to_owned(), json!(measured.pairs_total));
    object.insert("pairs_pruned".to_owned(), json!(measured.pairs_pruned));
    if let (Some(min), Some(max)) = (measured.min, measured.max) {
        object.insert("min".to_owned(), json!(min));
        object.insert("max".to_owned(), json!(max));
    } else if let Some(max) = measured.max {
        object.insert("max".to_owned(), json!(max));
    }
    if let Some(features) = measured.features {
        object.insert("features".to_owned(), features);
    }
    Value::Object(object)
}

fn measurement_error(id: &str, primitive: &str, reason: &str) -> Value {
    json!({
        "id": id,
        "primitive": primitive,
        "status": "error",
        "value": Value::Null,
        "witness": Value::Null,
        "reason": reason,
        "items": [],
        "pairs_total": 0,
        "pairs_pruned": 0,
    })
}

fn evaluate_measurement(model: &BuiltModel, spec: &Value, primitive: &str) -> EvalResult<Measured> {
    match primitive {
        "interference" => evaluate_interference(model, spec),
        "min_clearance" | "distance" | "gap" => evaluate_distance(model, spec, primitive),
        "extent" => evaluate_extent(model, spec),
        "outside_volume" => evaluate_outside_volume(model, spec),
        "valid_solid_count" => evaluate_valid_solid_count(model, spec),
        "contact_area" => evaluate_contact_area(model, spec),
        "diameter_difference" => evaluate_diameter_difference(model, spec),
        "clearance_along" => evaluate_clearance_along(model, spec),
        "overlap_depth" => evaluate_overlap_depth(model, spec),
        "axis_offset" | "axis_angle" => evaluate_axis_measure(model, spec, primitive),
        "profile_centre" | "profile_size" => evaluate_profile(model, spec, primitive),
        "thread_protrusion" => evaluate_thread_protrusion(model, spec),
        "mount_features" => evaluate_mount_features(model, spec),
        "diameter" | "radius" | "length" | "area" | "volume" => {
            evaluate_entity_measure(model, spec, primitive)
        }
        _ => Err(EvalError::UnsupportedPrimitive),
    }
}

// -------------------------------------------------------------------- entities

fn resolve_occurrence<'a>(model: &'a BuiltModel, name: &str) -> EvalResult<&'a BuiltOccurrence> {
    model
        .occurrences
        .iter()
        .find(|occurrence| {
            occurrence.name == name
                || occurrence.occurrence_id == name
                || occurrence.plan_part_name == name
                || occurrence.plan_part_id == name
        })
        .ok_or_else(|| message(format!("Unknown part `{name}` for plan evaluation")))
}

fn feature_entity_ids(
    occurrence: &BuiltOccurrence,
    feature: &Value,
) -> EvalResult<(String, Vec<String>)> {
    let object = feature
        .as_object()
        .ok_or_else(|| message("Feature reference must be an object"))?;
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("explicit");
    if kind == "geometric" {
        return Err(message(
            "Geometric references are not resolvable on native roles",
        ));
    }
    let name = object.get("name").and_then(Value::as_str).unwrap_or("");
    if name.is_empty() {
        return Err(message("Feature reference has no name"));
    }
    let prefix = format!("{name}/");
    let mut ids = Vec::new();
    if let Some(features) = occurrence.part.get("features").and_then(Value::as_object) {
        for (key, value) in features {
            if key == name || key.starts_with(&prefix) {
                if let Some(array) = value.as_array() {
                    for id in array {
                        if let Some(id) = id.as_str() {
                            ids.push(id.to_owned());
                        }
                    }
                }
            }
        }
    }
    ids.sort();
    ids.dedup();
    Ok((name.to_owned(), ids))
}

fn feature_entities<'a>(
    model: &'a BuiltModel,
    reference: &Value,
    part_name: &str,
) -> EvalResult<Vec<PlanEntity<'a>>> {
    let occurrence = resolve_occurrence(model, part_name)?;
    let Some(feature) = reference.get("feature").filter(|value| !value.is_null()) else {
        return Ok(vec![PlanEntity {
            label: part_name.to_owned(),
            kind: EntityKind::Part,
            occurrence,
        }]);
    };
    let (name, ids) = feature_entity_ids(occurrence, feature)?;
    if ids.is_empty() {
        return Err(message(format!(
            "Feature `{name}` of part `{part_name}` has no published entities"
        )));
    }
    if ids.len() > 64 {
        return Err(message("Feature reference resolves to too many entities"));
    }
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let (kind, label_id) = if let Some(rest) = id.strip_prefix("face:") {
            let index = rest
                .parse::<usize>()
                .map_err(|_| message("Face reference is out of range"))?;
            if index >= occurrence.shape.face_count() {
                return Err(message("Face reference is out of range"));
            }
            (EntityKind::Face(index), id)
        } else if let Some(rest) = id.strip_prefix("edge:") {
            let index = rest
                .parse::<usize>()
                .map_err(|_| message("Edge reference is out of range"))?;
            if index >= occurrence.shape.edge_count() {
                return Err(message("Edge reference is out of range"));
            }
            (EntityKind::Edge(index), id)
        } else {
            continue;
        };
        out.push(PlanEntity {
            label: format!("{part_name}/{label_id}"),
            kind,
            occurrence,
        });
    }
    if out.is_empty() {
        return Err(message("Feature reference resolves to no faces or edges"));
    }
    Ok(out)
}

fn plan_entities<'a>(
    model: &'a BuiltModel,
    value: &Value,
    what: &str,
) -> EvalResult<Vec<PlanEntity<'a>>> {
    if value.is_string() {
        let name = value.as_str().unwrap_or("");
        let occurrence = resolve_occurrence(model, name)?;
        return Ok(vec![PlanEntity {
            label: name.to_owned(),
            kind: EntityKind::Part,
            occurrence,
        }]);
    }
    let array = value
        .as_array()
        .ok_or_else(|| message(format!("{what} must be a part list or feature list")))?;
    let mut out = Vec::new();
    for item in array {
        if item.is_string() {
            let name = item.as_str().unwrap_or("");
            let occurrence = resolve_occurrence(model, name)?;
            out.push(PlanEntity {
                label: name.to_owned(),
                kind: EntityKind::Part,
                occurrence,
            });
        } else if item.is_object() {
            let part_name = item
                .get("part")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .ok_or_else(|| {
                    message(
                        if item.get("feature").is_some_and(|value| !value.is_null()) {
                            "Feature reference needs a part"
                        } else {
                            "Plan entities must be part names or feature objects"
                        },
                    )
                })?;
            if item.get("feature").is_some_and(|value| !value.is_null()) {
                out.extend(feature_entities(model, item, part_name)?);
            } else {
                let occurrence = resolve_occurrence(model, part_name)?;
                out.push(PlanEntity {
                    label: part_name.to_owned(),
                    kind: EntityKind::Part,
                    occurrence,
                });
            }
        } else {
            return Err(message(
                "Plan entities must be part names or feature objects",
            ));
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out.dedup_by(|a, b| a.label == b.label);
    Ok(out)
}

fn entity_bounds(entity: &PlanEntity<'_>) -> Bounds {
    let rotation = entity.occurrence.pose.rotation;
    let translation = entity.occurrence.pose.translation;
    let bounds = match entity.kind {
        EntityKind::Part => entity.occurrence.shape.rotated_bounds(rotation),
        EntityKind::Face(index) => entity.occurrence.shape.face_rotated_bounds(index, rotation),
        EntityKind::Edge(index) => entity.occurrence.shape.edge_rotated_bounds(index, rotation),
    };
    bounds.translated(translation)
}

fn entity_radii(entity: &PlanEntity<'_>) -> EvalResult<Vec<f64>> {
    let shape = &entity.occurrence.shape;
    let mut radii = Vec::new();
    let mut push_positive = |radius: Option<f64>| {
        if let Some(radius) = radius.filter(|radius| *radius > 0.0) {
            radii.push(radius);
        }
    };
    match entity.kind {
        EntityKind::Part => match shape {
            Shape::Box(_) | Shape::BooleanBox(_) => {}
            Shape::BoxSphereIntersection(shape) => {
                radii.push(shape.radius);
            }
            Shape::CylinderIntersection(shape) => {
                radii.push(shape.radius_u);
                radii.push(shape.radius_v);
            }
            Shape::BoxWithHoles(holed) => radii.push(holed.hole.radius),
            Shape::FeatureBox(shape) => {
                for radius in shape.feature_radii() {
                    push_positive(Some(radius));
                }
            }
            Shape::ChamferedHoledBox(shape) => radii.push(shape.base.hole.radius),
            Shape::ChamferedBox(_) | Shape::ShellBox(_) => {}
            Shape::ShellPrism(_) => {
                for index in 0..shape.face_count() {
                    let info = shape.face_info(index);
                    match info.surface_type {
                        "CYLINDER" | "SPHERE" | "TORUS" => push_positive(info.radius),
                        "CONE" => {
                            push_positive(info.bottom_radius);
                            push_positive(info.top_radius);
                        }
                        _ => {}
                    }
                }
            }
            Shape::Cylinder(cylinder) => radii.push(cylinder.radius),
            Shape::CylinderWithHole(shape) => radii.push(shape.cylinder.radius),
            Shape::Sphere(sphere) => radii.push(sphere.radius),
            Shape::Cone(cone) => {
                if cone.bottom_radius > 0.0 {
                    radii.push(cone.bottom_radius);
                }
                if cone.top_radius > 0.0 {
                    radii.push(cone.top_radius);
                }
            }
            Shape::Extrude(_)
            | Shape::Revolve(_)
            | Shape::Sweep(_)
            | Shape::HelixSweep(_)
            | Shape::ThreadedCylinder(_)
            | Shape::Loft(_)
            | Shape::FilletedExtrude(_)
            | Shape::Filleted(_)
            | Shape::ProfiledBox(_)
            | Shape::Compound(_)
            | Shape::Transformed(_)
            | Shape::Rotor(_)
            | Shape::CircularBlades(_)
            | Shape::Imported(_)
            | Shape::Brep(_) => {
                for index in 0..shape.face_count() {
                    let info = shape.face_info(index);
                    match info.surface_type {
                        "CYLINDER" | "SPHERE" | "TORUS" => push_positive(info.radius),
                        "CONE" => {
                            push_positive(info.bottom_radius);
                            push_positive(info.top_radius);
                        }
                        _ => {}
                    }
                }
            }
        },
        EntityKind::Face(index) => {
            let info = shape.face_info(index);
            match info.surface_type {
                "CYLINDER" | "SPHERE" => push_positive(info.radius),
                "CONE" => {
                    push_positive(info.bottom_radius);
                    push_positive(info.top_radius);
                }
                _ => {}
            }
        }
        EntityKind::Edge(index) => {
            let info = shape.edge_info(index);
            if info.curve_type == "CIRCLE" {
                push_positive(info.radius);
            }
        }
    }
    if radii.is_empty() {
        return Err(message(format!(
            "{}: no cylinder, circle or sphere to measure",
            entity.label
        )));
    }
    let first = radii[0];
    for radius in &radii {
        if (*radius - first).abs() > 1.0e-9 * first.abs().max(1.0) {
            return Err(message(format!(
                "{}: members give different radii",
                entity.label
            )));
        }
    }
    Ok(radii)
}

fn entity_measure(primitive: &str, entity: &PlanEntity<'_>) -> EvalResult<f64> {
    match primitive {
        "diameter" | "radius" => {
            let radii = entity_radii(entity)?;
            let radius = radii[0];
            Ok(if primitive == "diameter" {
                2.0 * radius
            } else {
                radius
            })
        }
        "length" => match entity.kind {
            EntityKind::Edge(index) => Ok(entity.occurrence.shape.edge_info(index).length),
            _ => {
                let bounds = entity_bounds(entity);
                Ok(bounds.size[0].max(bounds.size[1]).max(bounds.size[2]))
            }
        },
        "area" => match entity.kind {
            EntityKind::Edge(_) => Err(message(format!("{}: an edge has no area", entity.label))),
            EntityKind::Face(index) => Ok(entity.occurrence.shape.face_info(index).area),
            EntityKind::Part => Ok(entity.occurrence.shape.area()),
        },
        "volume" => match entity.kind {
            EntityKind::Part => Ok(entity.occurrence.shape.volume()),
            _ => Err(message(format!(
                "{}: volume needs solid parts",
                entity.label
            ))),
        },
        _ => Err(message(format!("Unknown entity measure `{primitive}`"))),
    }
}

fn make_entity<'a>(
    model: &'a BuiltModel,
    name: &str,
    kind: EntityKind,
) -> EvalResult<PlanEntity<'a>> {
    let occurrence = resolve_occurrence(model, name)?;
    Ok(PlanEntity {
        label: name.to_owned(),
        kind,
        occurrence,
    })
}

fn evaluate_entity_measure(
    model: &BuiltModel,
    spec: &Value,
    primitive: &str,
) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("Measurement needs an a part set"))?;
    let entities = plan_entities(model, a_value, "a")?;
    if entities.is_empty() {
        return Err(message(format!("{primitive} needs at least one entity")));
    }
    let mut measured = Measured::new();
    let mut best = f64::NEG_INFINITY;
    let mut sum = 0.0;
    for entity in &entities {
        let value = entity_measure(primitive, entity)?;
        sum += value;
        measured.items.push(json!({
            "a": entity.label,
            "status": "ok",
            "value": value,
        }));
        if value > best {
            best = value;
            measured.witness = Some(json!([entity.label]));
        }
        measured.pairs_total += 1;
    }
    measured.value = if matches!(primitive, "diameter" | "radius" | "length") {
        best
    } else {
        sum
    };
    Ok(measured)
}

// ------------------------------------------------------------------- geometry

fn shape_centroid_world(shape: &Shape, pose: Pose) -> [f64; 3] {
    pose.point(shape.local_mass_properties().centroid)
}

fn support_local(shape: &Shape, direction: [f64; 3]) -> [f64; 3] {
    let box_support = |box_shape: &crate::geometry::BoxShape| {
        [
            if direction[0] >= 0.0 {
                box_shape.max[0]
            } else {
                box_shape.min[0]
            },
            if direction[1] >= 0.0 {
                box_shape.max[1]
            } else {
                box_shape.min[1]
            },
            if direction[2] >= 0.0 {
                box_shape.max[2]
            } else {
                box_shape.min[2]
            },
        ]
    };
    match shape {
        Shape::Box(box_shape) => box_support(box_shape),
        Shape::BoxWithHoles(holed) => box_support(&holed.base),
        Shape::FeatureBox(shape) => shape.support_local(direction),
        Shape::BooleanBox(shape) => shape.support_local(direction),
        Shape::BoxSphereIntersection(shape) => shape.support_local(direction),
        Shape::CylinderIntersection(shape) => shape.support_local(direction),
        Shape::Sphere(sphere) => {
            let length = dot(direction, direction).sqrt();
            if length <= 0.0 {
                sphere.center
            } else {
                add(sphere.center, scale(direction, sphere.radius / length))
            }
        }
        Shape::Cylinder(cylinder) => {
            let axis = cylinder.axis.direction();
            let end = if dot(direction, axis) >= 0.0 {
                cylinder.top_center()
            } else {
                cylinder.base
            };
            let radial = sub(direction, scale(axis, dot(direction, axis)));
            let length = dot(radial, radial).sqrt();
            if length > 0.0 {
                add(end, scale(radial, cylinder.radius / length))
            } else {
                end
            }
        }
        Shape::CylinderWithHole(shape) => {
            let cylinder = &shape.cylinder;
            let axis = cylinder.axis.direction();
            let end = if dot(direction, axis) >= 0.0 {
                cylinder.top_center()
            } else {
                cylinder.base
            };
            let radial = sub(direction, scale(axis, dot(direction, axis)));
            let length = dot(radial, radial).sqrt();
            if length > 0.0 {
                add(end, scale(radial, cylinder.radius / length))
            } else {
                end
            }
        }
        Shape::Cone(cone) => {
            let axis = cone.axis.direction();
            let disk_support = |center: [f64; 3], radius: f64| -> [f64; 3] {
                if radius <= 0.0 {
                    return center;
                }
                let radial = sub(direction, scale(axis, dot(direction, axis)));
                let length = dot(radial, radial).sqrt();
                if length > 0.0 {
                    add(center, scale(radial, radius / length))
                } else {
                    center
                }
            };
            let bottom = disk_support(cone.base, cone.bottom_radius);
            let top = disk_support(cone.top_center(), cone.top_radius);
            if dot(direction, bottom) >= dot(direction, top) {
                bottom
            } else {
                top
            }
        }
        Shape::Extrude(extrude) => extrude.supports_local(direction),
        Shape::Sweep(sweep) => sweep.support_local(direction),
        Shape::HelixSweep(sweep) => sweep.support_local(direction),
        Shape::ThreadedCylinder(thread) => thread.support_local(direction),
        Shape::Loft(loft) => loft.support_local(direction),
        Shape::ChamferedBox(shape) => shape.support_local(direction),
        Shape::ChamferedHoledBox(shape) => shape.support_local(direction),
        Shape::ShellBox(shape) => shape.support_local(direction),
        Shape::ShellPrism(shape) => shape.support_local(direction),
        Shape::FilletedExtrude(shape) => shape.support_local(direction),
        Shape::Filleted(shape) => shape.support_local(direction),
        Shape::ProfiledBox(shape) => shape.support_local(direction),
        Shape::Compound(shape) => shape.support_local(direction),
        Shape::Rotor(shape) => shape.support_local(direction),
        Shape::CircularBlades(shape) => shape.support_local(direction),
        Shape::Imported(shape) => shape.support_local(direction),
        Shape::Brep(shape) => shape.support_local(direction),
        Shape::Transformed(shape) => {
            let local_direction = shape.rotation.transpose().mul_vec(direction);
            shape.point(support_local(&shape.inner, local_direction))
        }
        Shape::Revolve(revolve) => {
            let length = dot(direction, direction).sqrt();
            if length <= 0.0 {
                return revolve.at;
            }
            let axial = dot(direction, revolve.axial());
            let radial_part = sub(direction, scale(revolve.axial(), axial));
            let radial_scale = dot(radial_part, radial_part).sqrt();
            let direction2 = [radial_scale, axial];
            let mut best_segment = None;
            let mut best_value = f64::NEG_INFINITY;
            for (loop_value, _) in revolve.profile.loops() {
                for segment in &loop_value.segments {
                    let value = segment.support(direction2);
                    if value > best_value {
                        best_value = value;
                        best_segment = Some(segment);
                    }
                }
            }
            let radial_dir = if radial_scale > 0.0 {
                scale(radial_part, 1.0 / radial_scale)
            } else {
                revolve.radial()
            };
            let point2 = best_segment
                .map(|segment| segment.start())
                .unwrap_or([0.0, 0.0]);
            add(
                revolve.at,
                add(
                    scale(radial_dir, point2[0]),
                    scale(revolve.axial(), point2[1]),
                ),
            )
        }
    }
}

fn support_world(shape: &Shape, pose: Pose, direction: [f64; 3]) -> [f64; 3] {
    let local_direction = pose.rotation.transpose().mul_vec(direction);
    pose.point(support_local(shape, local_direction))
}

pub(crate) fn occurrence_overlap_volume(
    a: &BuiltOccurrence,
    b: &BuiltOccurrence,
) -> Result<f64, String> {
    let a_entity = PlanEntity {
        label: String::new(),
        kind: EntityKind::Part,
        occurrence: a,
    };
    let b_entity = PlanEntity {
        label: String::new(),
        kind: EntityKind::Part,
        occurrence: b,
    };
    overlap_volume(&a_entity, &b_entity).map_err(|error| match error {
        EvalError::UnsupportedPrimitive => "Unsupported overlap primitive".to_owned(),
        EvalError::Message(message) => message,
    })
}

fn norm(v: [f64; 3]) -> f64 {
    dot(v, v).sqrt()
}

fn closest_point_on_subset(
    points: &[[f64; 3]],
) -> Option<(f64, Vec<(usize, f64)>, [f64; 3])> {
    // Enumerate convex hull faces (vertices, edges, triangles) and find the
    // closest point to the origin. The subset is reduced to the vertices with
    // positive barycentric weight so GJK can keep a minimal simplex.
    let count = points.len();
    let mut best: Option<(f64, Vec<(usize, f64)>, [f64; 3])> = None;
    let mut consider = |weighted: Vec<(usize, f64)>, point: [f64; 3]| {
        let weights: Vec<(usize, f64)> = weighted
            .into_iter()
            .filter(|(_, weight)| *weight > 1.0e-12)
            .collect();
        if weights.is_empty() {
            return;
        }
        let norm2 = dot(point, point);
        match &best {
            Some((best_norm2, best_weights, _)) => {
                if norm2 < *best_norm2 - 1.0e-24
                    || ((norm2 - *best_norm2).abs() <= 1.0e-24
                        && weights.len() < best_weights.len())
                {
                    best = Some((norm2, weights, point));
                }
            }
            None => best = Some((norm2, weights, point)),
        }
    };

    // Vertices.
    for index in 0..count {
        consider(vec![(index, 1.0)], points[index]);
    }
    // Edges.
    for i in 0..count {
        for j in (i + 1)..count {
            let a = points[i];
            let b = points[j];
            let d = sub(b, a);
            let dd = dot(d, d);
            if dd <= 1.0e-30 {
                continue;
            }
            let t = (-dot(a, d) / dd).clamp(0.0, 1.0);
            let point = add(a, scale(d, t));
            consider(vec![(i, 1.0 - t), (j, t)], point);
        }
    }
    // Triangles.
    for i in 0..count {
        for j in (i + 1)..count {
            for k in (j + 1)..count {
                let a = points[i];
                let b = sub(points[j], a);
                let c = sub(points[k], a);
                let bb = dot(b, b);
                let bc = dot(b, c);
                let cc = dot(c, c);
                let det = bb * cc - bc * bc;
                if det.abs() <= 1.0e-24 {
                    continue;
                }
                let rhs0 = -dot(a, b);
                let rhs1 = -dot(a, c);
                let u = (rhs0 * cc - rhs1 * bc) / det;
                let v = (rhs1 * bb - rhs0 * bc) / det;
                if u >= -1.0e-10 && v >= -1.0e-10 && u + v <= 1.0 + 1.0e-10 {
                    let point = add(a, add(scale(b, u), scale(c, v)));
                    consider(vec![(i, 1.0 - u - v), (j, u), (k, v)], point);
                }
            }
        }
    }
    // Tetrahedron interior (origin inside the simplex points).
    if count == 4 {
        let a = points[0];
        let b = sub(points[1], a);
        let c = sub(points[2], a);
        let d = sub(points[3], a);
        let det = dot(b, cross(c, d));
        if det.abs() > 1.0e-24 {
            let rhs = scale(a, -1.0);
            let u = dot(rhs, cross(c, d)) / det;
            let v = dot(cross(b, rhs), d) / det;
            let w = dot(b, cross(c, rhs)) / det;
            if u >= -1.0e-10 && v >= -1.0e-10 && w >= -1.0e-10 && u + v + w <= 1.0 + 1.0e-10 {
                let point = add(a, add(scale(b, u), add(scale(c, v), scale(d, w))));
                consider(vec![(0, 1.0 - u - v - w), (1, u), (2, v), (3, w)], point);
            }
        }
    }
    best
}

fn shape_distance(a: &PlanEntity<'_>, b: &PlanEntity<'_>) -> EvalResult<f64> {
    if !matches!(a.kind, EntityKind::Part) || !matches!(b.kind, EntityKind::Part) {
        return Ok(bounds_distance(&entity_bounds(a), &entity_bounds(b)));
    }
    Ok(gjk_part_distance(a, b).0)
}

/// Exact distance and witness points between two occurrence solids in world
/// coordinates using GJK on the Minkowski difference of their support maps.
pub(crate) fn occurrence_distance_points(
    a: &BuiltOccurrence,
    b: &BuiltOccurrence,
) -> (f64, Option<([f64; 3], [f64; 3])>) {
    let a_entity = PlanEntity {
        label: String::new(),
        kind: EntityKind::Part,
        occurrence: a,
    };
    let b_entity = PlanEntity {
        label: String::new(),
        kind: EntityKind::Part,
        occurrence: b,
    };
    gjk_part_distance(&a_entity, &b_entity)
}

fn gjk_part_distance(
    a: &PlanEntity<'_>,
    b: &PlanEntity<'_>,
) -> (f64, Option<([f64; 3], [f64; 3])>) {
    let witness = |pairs: &[([f64; 3], [f64; 3])], weights: &[(usize, f64)]| {
        let mut point_a = [0.0; 3];
        let mut point_b = [0.0; 3];
        for (index, weight) in weights {
            point_a = add(point_a, scale(pairs[*index].0, *weight));
            point_b = add(point_b, scale(pairs[*index].1, *weight));
        }
        (point_a, point_b)
    };
    let finish = |result: f64, pair: Option<([f64; 3], [f64; 3])>| {
        (if result <= TOL_MM { 0.0 } else { result }, pair)
    };
    let a_center = shape_centroid_world(&a.occurrence.shape, a.occurrence.pose);
    let b_center = shape_centroid_world(&b.occurrence.shape, b.occurrence.pose);
    let mut direction = sub(a_center, b_center);
    if norm(direction) <= 1.0e-12 {
        direction = [1.0, 0.0, 0.0];
    }
    let first_pair = (
        support_world(&a.occurrence.shape, a.occurrence.pose, direction),
        support_world(
            &b.occurrence.shape,
            b.occurrence.pose,
            scale(direction, -1.0),
        ),
    );
    let mut simplex = vec![sub(first_pair.0, first_pair.1)];
    let mut pairs = vec![first_pair];
    let mut weights = vec![(0usize, 1.0f64)];
    let mut closest = simplex[0];
    for _ in 0..64 {
        let norm2 = dot(closest, closest);
        if norm2 <= 1.0e-24 {
            return finish(0.0, Some(witness(&pairs, &weights)));
        }
        let direction = scale(closest, -1.0);
        let pair = (
            support_world(&a.occurrence.shape, a.occurrence.pose, direction),
            support_world(
                &b.occurrence.shape,
                b.occurrence.pose,
                scale(direction, -1.0),
            ),
        );
        let support = sub(pair.0, pair.1);
        if dot(support, closest) >= norm2 - 1.0e-12 * norm2.max(1.0) {
            return finish(
                norm2.sqrt(),
                Some(witness(&pairs, &weights)),
            );
        }
        if simplex
            .iter()
            .any(|point| norm(sub(*point, support)) <= 1.0e-12 * norm2.sqrt().max(1.0))
        {
            return finish(
                norm2.sqrt(),
                Some(witness(&pairs, &weights)),
            );
        }
        simplex.push(support);
        pairs.push(pair);
        let Some((new_norm2, weighted, point)) = closest_point_on_subset(&simplex) else {
            break;
        };
        simplex = weighted.iter().map(|(index, _)| simplex[*index]).collect();
        pairs = weighted.iter().map(|(index, _)| pairs[*index]).collect();
        weights = weighted
            .iter()
            .enumerate()
            .map(|(new_index, (_, weight))| (new_index, *weight))
            .collect();
        closest = point;
        if new_norm2 <= 1.0e-24 {
            return finish(0.0, Some(witness(&pairs, &weights)));
        }
    }
    finish(norm(closest), Some(witness(&pairs, &weights)))
}

fn bounds_distance(a: &Bounds, b: &Bounds) -> f64 {
    let mut sum = 0.0;
    for axis in 0..3 {
        let gap = if a.max[axis] < b.min[axis] {
            b.min[axis] - a.max[axis]
        } else if b.max[axis] < a.min[axis] {
            a.min[axis] - b.max[axis]
        } else {
            0.0
        };
        sum += gap * gap;
    }
    sum.sqrt()
}

fn bounds_overlap_positive(a: &Bounds, b: &Bounds) -> bool {
    (0..3).all(|axis| {
        a.min[axis].min(b.min[axis]) < a.max[axis].max(b.max[axis])
            && a.min[axis] < b.max[axis]
            && b.min[axis] < a.max[axis]
    })
}

fn axis_aligned_box_bounds(entity: &PlanEntity<'_>) -> Option<Bounds> {
    if !matches!(entity.kind, EntityKind::Part) {
        return None;
    }
    if !matches!(
        entity.occurrence.shape,
        Shape::Box(_)
            | Shape::BoxWithHoles(_)
            | Shape::FeatureBox(_)
            | Shape::ProfiledBox(_)
            | Shape::ShellBox(_)
    ) {
        return None;
    }
    let rotation = entity.occurrence.pose.rotation.0;
    for row in rotation {
        let mut nonzero = 0;
        for value in row {
            if value.abs() > 1.0e-9 {
                if (value.abs() - 1.0).abs() > 1.0e-9 {
                    return None;
                }
                nonzero += 1;
            }
        }
        if nonzero != 1 {
            return None;
        }
    }
    Some(entity_bounds(entity))
}

fn sphere_world(entity: &PlanEntity<'_>) -> Option<([f64; 3], f64)> {
    if !matches!(entity.kind, EntityKind::Part) {
        return None;
    }
    match &entity.occurrence.shape {
        Shape::Sphere(sphere) => Some((entity.occurrence.pose.point(sphere.center), sphere.radius)),
        _ => None,
    }
}

fn cylinder_world<'a>(entity: &PlanEntity<'a>) -> Option<([f64; 3], [f64; 3], f64)> {
    if !matches!(entity.kind, EntityKind::Part) {
        return None;
    }
    match &entity.occurrence.shape {
        Shape::Cylinder(cylinder) => {
            let base = entity.occurrence.pose.point(cylinder.base);
            let top = entity.occurrence.pose.point(cylinder.top_center());
            Some((base, top, cylinder.radius))
        }
        Shape::CylinderWithHole(shape) => {
            let cylinder = &shape.cylinder;
            let base = entity.occurrence.pose.point(cylinder.base);
            let top = entity.occurrence.pose.point(cylinder.top_center());
            Some((base, top, cylinder.radius))
        }
        _ => None,
    }
}

fn disk_intersection_area(r0: f64, r1: f64, distance: f64) -> f64 {
    if distance >= r0 + r1 {
        return 0.0;
    }
    if distance <= (r0 - r1).abs() {
        return PI * r0.min(r1) * r0.min(r1);
    }
    if distance <= 1.0e-12 {
        return PI * r0.min(r1) * r0.min(r1);
    }
    let r0_sq = r0 * r0;
    let r1_sq = r1 * r1;
    let d_sq = distance * distance;
    let a = ((d_sq + r0_sq - r1_sq) / (2.0 * distance * r0)).clamp(-1.0, 1.0);
    let b = ((d_sq + r1_sq - r0_sq) / (2.0 * distance * r1)).clamp(-1.0, 1.0);
    let product =
        (-distance + r0 + r1) * (distance + r0 - r1) * (distance - r0 + r1) * (distance + r0 + r1);
    let area = r0_sq * a.acos() + r1_sq * b.acos() - 0.5 * product.max(0.0).sqrt();
    area.max(0.0)
}

fn sphere_sphere_volume(center_a: [f64; 3], ra: f64, center_b: [f64; 3], rb: f64) -> f64 {
    let d = distance(center_a, center_b);
    if d >= ra + rb {
        return 0.0;
    }
    if d <= (ra - rb).abs() {
        let r = ra.min(rb);
        return 4.0 * PI * r * r * r / 3.0;
    }
    if d <= 1.0e-12 {
        let r = ra.min(rb);
        return 4.0 * PI * r * r * r / 3.0;
    }
    let sum = ra + rb;
    let diff = ra - rb;
    let value =
        PI * (sum - d) * (sum - d) * (d * d + 2.0 * d * sum - 3.0 * diff * diff) / (12.0 * d);
    value.max(0.0)
}

fn parallel_cylinder_volume(
    base_a: [f64; 3],
    top_a: [f64; 3],
    ra: f64,
    base_b: [f64; 3],
    top_b: [f64; 3],
    rb: f64,
) -> Option<f64> {
    let axis_a = normalize(sub(top_a, base_a));
    let axis_b = normalize(sub(top_b, base_b));
    if dot(axis_a, axis_b).abs() < 1.0 - 1.0e-9 {
        return None;
    }
    let ta0 = dot(base_a, axis_a);
    let ta1 = dot(top_a, axis_a);
    let tb0 = dot(base_b, axis_a);
    let tb1 = dot(top_b, axis_a);
    let a_low = ta0.min(ta1);
    let a_high = ta0.max(ta1);
    let b_low = tb0.min(tb1);
    let b_high = tb0.max(tb1);
    let overlap = a_high.min(b_high) - a_low.max(b_low);
    if overlap <= 0.0 {
        return Some(0.0);
    }
    let offset = sub(base_b, base_a);
    let perpendicular = sub(offset, scale(axis_a, dot(offset, axis_a)));
    let axis_distance = norm(perpendicular);
    Some(overlap * disk_intersection_area(ra, rb, axis_distance))
}

fn overlap_volume(a: &PlanEntity<'_>, b: &PlanEntity<'_>) -> EvalResult<f64> {
    let bounds_a = entity_bounds(a);
    let bounds_b = entity_bounds(b);
    if !bounds_overlap_positive(&bounds_a, &bounds_b) {
        return Ok(0.0);
    }
    if let (Some(box_a), Some(box_b)) = (axis_aligned_box_bounds(a), axis_aligned_box_bounds(b)) {
        let mut volume = 1.0;
        for axis in 0..3 {
            let low = box_a.min[axis].max(box_b.min[axis]);
            let high = box_a.max[axis].min(box_b.max[axis]);
            let size = high - low;
            if size <= 0.0 {
                return Ok(0.0);
            }
            volume *= size;
        }
        return Ok(volume);
    }
    if let (Some((center_a, ra)), Some((center_b, rb))) = (sphere_world(a), sphere_world(b)) {
        return Ok(sphere_sphere_volume(center_a, ra, center_b, rb));
    }
    if let (Some((base_a, top_a, ra)), Some((base_b, top_b, rb))) =
        (cylinder_world(a), cylinder_world(b))
    {
        if let Some(volume) = parallel_cylinder_volume(base_a, top_a, ra, base_b, top_b, rb) {
            return Ok(volume);
        }
    }
    // The remaining convex pairs are not represented by a closed-form volume
    // here. Keep interference conservative: disjoint solids are zero, and any
    // solid intersection falls back to the AABB overlap volume.
    if shape_distance(a, b)? > TOL_MM {
        return Ok(0.0);
    }
    let mut volume = 1.0;
    for axis in 0..3 {
        let low = bounds_a.min[axis].max(bounds_b.min[axis]);
        let high = bounds_a.max[axis].min(bounds_b.max[axis]);
        let size = high - low;
        if size <= 0.0 {
            return Ok(0.0);
        }
        volume *= size;
    }
    Ok(volume)
}

fn contact_area_between(a: &PlanEntity<'_>, b: &PlanEntity<'_>) -> EvalResult<f64> {
    if overlap_volume(a, b)? > 0.0 {
        return Ok(0.0);
    }
    let Some(box_a) = axis_aligned_box_bounds(a) else {
        return Ok(0.0);
    };
    let Some(box_b) = axis_aligned_box_bounds(b) else {
        return Ok(0.0);
    };
    let mut touching_axes = 0;
    let mut area = 1.0;
    for axis in 0..3 {
        let low = box_a.min[axis].max(box_b.min[axis]);
        let high = box_a.max[axis].min(box_b.max[axis]);
        let overlap = high - low;
        if overlap > TOL_MM {
            area *= overlap;
        } else if overlap < -TOL_MM {
            return Ok(0.0);
        } else {
            touching_axes += 1;
        }
    }
    if touching_axes == 1 {
        Ok(area.max(0.0))
    } else {
        Ok(0.0)
    }
}

fn project_interval(bounds: &Bounds, direction: [f64; 3]) -> (f64, f64) {
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for mask in 0..8 {
        let point = [
            if mask & 1 != 0 {
                bounds.max[0]
            } else {
                bounds.min[0]
            },
            if mask & 2 != 0 {
                bounds.max[1]
            } else {
                bounds.min[1]
            },
            if mask & 4 != 0 {
                bounds.max[2]
            } else {
                bounds.min[2]
            },
        ];
        let value = dot(point, direction);
        low = low.min(value);
        high = high.max(value);
    }
    (low, high)
}

fn project_extent(bounds: &Bounds, direction: [f64; 3]) -> f64 {
    let (low, high) = project_interval(bounds, direction);
    high - low
}

fn box_corner_distance(a: &Bounds, b: &Bounds) -> f64 {
    let mut best = 0.0_f64;
    for mask_a in 0..8 {
        let p = [
            if mask_a & 1 != 0 { a.max[0] } else { a.min[0] },
            if mask_a & 2 != 0 { a.max[1] } else { a.min[1] },
            if mask_a & 4 != 0 { a.max[2] } else { a.min[2] },
        ];
        for mask_b in 0..8 {
            let q = [
                if mask_b & 1 != 0 { b.max[0] } else { b.min[0] },
                if mask_b & 2 != 0 { b.max[1] } else { b.min[1] },
                if mask_b & 4 != 0 { b.max[2] } else { b.min[2] },
            ];
            best = best.max(distance(p, q));
        }
    }
    best
}

fn shadow_clearance(a: &PlanEntity<'_>, b: &PlanEntity<'_>, direction: [f64; 3]) -> f64 {
    let (a_low, a_high) = project_interval(&entity_bounds(a), direction);
    let (b_low, b_high) = project_interval(&entity_bounds(b), direction);
    if b_high < a_low {
        return f64::INFINITY;
    }
    if b_low <= a_high {
        return 0.0;
    }
    b_low - a_high
}

fn plan_direction(model: &BuiltModel, value: &Value) -> EvalResult<[f64; 3]> {
    if let Some(axis) = value.as_str() {
        return match axis {
            "x" => Ok([1.0, 0.0, 0.0]),
            "y" => Ok([0.0, 1.0, 0.0]),
            "z" => Ok([0.0, 0.0, 1.0]),
            "-x" => Ok([-1.0, 0.0, 0.0]),
            "-y" => Ok([0.0, -1.0, 0.0]),
            "-z" => Ok([0.0, 0.0, -1.0]),
            other => Err(message(format!("Unknown axis `{other}`"))),
        };
    }
    if let Some(array) = value.as_array() {
        if array.len() == 3 {
            let vector = [
                array[0].as_f64().unwrap_or(f64::NAN),
                array[1].as_f64().unwrap_or(f64::NAN),
                array[2].as_f64().unwrap_or(f64::NAN),
            ];
            if !vector.iter().all(|value| value.is_finite()) || norm(vector) <= 1.0e-12 {
                return Err(message("Axis vector is degenerate"));
            }
            return Ok(normalize(vector));
        }
    }
    if let Some(object) = value.as_object() {
        if let Some(on) = object.get("on") {
            let part_name = on
                .as_str()
                .ok_or_else(|| message("Axis object needs a part"))?;
            let occurrence = resolve_occurrence(model, part_name)?;
            let reference = json!({"part": part_name, "feature": object.get("feature")});
            let mut entities = Vec::new();
            if object
                .get("feature")
                .is_some_and(|feature| !feature.is_null())
            {
                entities.extend(feature_entities(model, &reference, part_name)?);
            } else {
                entities.push(PlanEntity {
                    label: part_name.to_owned(),
                    kind: EntityKind::Part,
                    occurrence,
                });
            }
            if let Some(entity) = entities.first() {
                return Ok(entity_axis_single(entity)?.dir);
            }
            return Err(message("Axis object has no part entity"));
        }
        if let Some(part_name) = object.get("part").and_then(Value::as_str) {
            let reference = json!({"part": part_name, "feature": object.get("feature")});
            let entities = if object
                .get("feature")
                .is_some_and(|feature| !feature.is_null())
            {
                feature_entities(model, &reference, part_name)?
            } else {
                vec![make_entity(model, part_name, EntityKind::Part)?]
            };
            if let Some(entity) = entities.first() {
                return Ok(entity_axis_single(entity)?.dir);
            }
            return Err(message("Axis object has no part entity"));
        }
        return Err(message("Axis object needs a part"));
    }
    Err(message("Axis must be x/y/z, a vector or a part feature"))
}

// ---------------------------------------------------------------------- axes

struct AxisLine {
    point: [f64; 3],
    dir: [f64; 3],
}

fn push_face_axes(
    entity: &PlanEntity<'_>,
    index: usize,
    strict: &mut Vec<AxisLine>,
    loose: &mut Vec<AxisLine>,
) {
    let shape = &entity.occurrence.shape;
    let info = shape.face_info(index);
    let pose = entity.occurrence.pose;
    match info.surface_type {
        "PLANE" => {
            if let Some(normal) = info.normal {
                let dir = normalize(pose.rotation.mul_vec(normal));
                strict.push(AxisLine {
                    point: pose.point(info.center),
                    dir,
                });
            }
        }
        "CYLINDER" => match shape {
            Shape::Cylinder(cylinder) => {
                let dir = normalize(pose.rotation.mul_vec(cylinder.axis.direction()));
                strict.push(AxisLine {
                    point: pose.point(cylinder.base),
                    dir,
                });
            }
            Shape::CylinderWithHole(shape) => {
                let cylinder = &shape.cylinder;
                let dir = normalize(pose.rotation.mul_vec(cylinder.axis.direction()));
                let point = if index == 3 {
                    shape.hole_base()
                } else {
                    cylinder.base
                };
                strict.push(AxisLine {
                    point: pose.point(point),
                    dir,
                });
            }
            Shape::BoxWithHoles(holed) => {
                let dir = normalize(
                    pose.rotation
                        .mul_vec(holed.hole.positive_axis().direction()),
                );
                strict.push(AxisLine {
                    point: pose.point(holed.hole.center_on_plane(&holed.base, false)),
                    dir,
                });
            }
            _ => {}
        },
        "CONE" => {
            if let Shape::Cone(cone) = shape {
                let dir = normalize(pose.rotation.mul_vec(cone.axis.direction()));
                strict.push(AxisLine {
                    point: pose.point(cone.base),
                    dir,
                });
            }
        }
        _ => {}
    }
    let _ = loose;
}

fn push_edge_axes(
    entity: &PlanEntity<'_>,
    index: usize,
    strict: &mut Vec<AxisLine>,
    loose: &mut Vec<AxisLine>,
) {
    let shape = &entity.occurrence.shape;
    let pose = entity.occurrence.pose;
    let info = shape.edge_info(index);
    match info.curve_type {
        "CIRCLE" => {
            if let Some((center, _radius, axis)) = shape.edge_circle(index) {
                let dir = normalize(pose.rotation.mul_vec(axis.direction()));
                strict.push(AxisLine {
                    point: pose.point(center),
                    dir,
                });
            }
        }
        _ => {
            if let Some((a, b)) = shape.edge_line(index) {
                let world_a = pose.point(a);
                let world_b = pose.point(b);
                let dir = normalize(sub(world_b, world_a));
                loose.push(AxisLine {
                    point: world_a,
                    dir,
                });
            }
        }
    }
}

fn entity_axes(entity: &PlanEntity<'_>) -> (Vec<AxisLine>, Vec<AxisLine>) {
    let mut strict = Vec::new();
    let mut loose = Vec::new();
    match entity.kind {
        EntityKind::Part => {
            for index in 0..entity.occurrence.shape.face_count() {
                push_face_axes(entity, index, &mut strict, &mut loose);
            }
            for index in 0..entity.occurrence.shape.edge_count() {
                push_edge_axes(entity, index, &mut strict, &mut loose);
            }
        }
        EntityKind::Face(index) => push_face_axes(entity, index, &mut strict, &mut loose),
        EntityKind::Edge(index) => push_edge_axes(entity, index, &mut strict, &mut loose),
    }
    (strict, loose)
}

fn entity_axis_single(entity: &PlanEntity<'_>) -> EvalResult<AxisLine> {
    let (strict, loose) = entity_axes(entity);
    let axes = if strict.is_empty() { loose } else { strict };
    if axes.is_empty() {
        return Err(message(format!(
            "{}: no measurable axis (need a cylinder face, circle or line edge, or plane face)",
            entity.label
        )));
    }
    let first = axes[0].dir;
    for axis in &axes[1..] {
        if dot(first, axis.dir).abs() < 1.0 - 1.0e-9 {
            return Err(message(format!(
                "{}: members give different axes",
                entity.label
            )));
        }
        let offset = cross(sub(axis.point, axes[0].point), first);
        let scale_value = axes[0]
            .point
            .iter()
            .map(|value| value.abs())
            .fold(1.0_f64, f64::max)
            .max(
                axis.point
                    .iter()
                    .map(|value| value.abs())
                    .fold(1.0_f64, f64::max),
            );
        if norm(offset) > 1.0e-6 * scale_value {
            return Err(message(format!(
                "{}: members give offset axes",
                entity.label
            )));
        }
    }
    Ok(AxisLine {
        point: axes[0].point,
        dir: first,
    })
}

fn axis_distance(a: &AxisLine, b: &AxisLine) -> f64 {
    let w = sub(b.point, a.point);
    let normal = cross(a.dir, b.dir);
    let normal_length = norm(normal);
    if normal_length > 1.0e-12 {
        dot(w, normal).abs() / normal_length
    } else {
        norm(cross(w, a.dir))
    }
}

// ----------------------------------------------------------------- profiling

fn perpendicular_basis(direction: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let d = normalize(direction);
    let z = [0.0, 0.0, 1.0];
    let cos_angle = dot(z, d).clamp(-1.0, 1.0);
    if cos_angle > 1.0 - 1.0e-12 {
        return ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    }
    if cos_angle < -1.0 + 1.0e-12 {
        return ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    }
    let axis = normalize(cross(z, d));
    let angle = cos_angle.acos();
    let rotate = |v: [f64; 3]| -> [f64; 3] {
        let c = angle.cos();
        let s = angle.sin();
        add(
            add(scale(v, c), scale(cross(axis, v), s)),
            scale(axis, dot(axis, v) * (1.0 - c)),
        )
    };
    (rotate([1.0, 0.0, 0.0]), rotate([0.0, 1.0, 0.0]))
}

fn entity_projection_extent(entity: &PlanEntity<'_>, direction: [f64; 3]) -> (f64, f64) {
    if !matches!(entity.kind, EntityKind::Part) {
        return project_interval(&entity_bounds(entity), direction);
    }
    let shape = &entity.occurrence.shape;
    let pose = entity.occurrence.pose;
    let max_point = support_world(shape, pose, direction);
    let min_point = support_world(shape, pose, scale(direction, -1.0));
    (dot(direction, min_point), dot(direction, max_point))
}

fn profile_measure(entity: &PlanEntity<'_>, direction: [f64; 3]) -> [f64; 4] {
    let (u, v) = perpendicular_basis(direction);
    let (min_u, max_u) = entity_projection_extent(entity, u);
    let (min_v, max_v) = entity_projection_extent(entity, v);
    [
        0.5 * (min_u + max_u),
        0.5 * (min_v + max_v),
        max_u - min_u,
        max_v - min_v,
    ]
}

// ----------------------------------------------------------------- measures

fn occurrence_world_bounds(occurrence: &BuiltOccurrence) -> Bounds {
    occurrence
        .shape
        .rotated_bounds(occurrence.pose.rotation)
        .translated(occurrence.pose.translation)
}

fn fastener_axis(shape: &Shape) -> Option<([f64; 3], [f64; 3])> {
    match shape {
        Shape::Cylinder(cylinder) => Some((cylinder.base, cylinder.axis.direction())),
        Shape::CylinderWithHole(shape) => {
            Some((shape.cylinder.base, shape.cylinder.axis.direction()))
        }
        Shape::ThreadedCylinder(shape) => {
            Some((shape.cylinder.base, shape.cylinder.axis.direction()))
        }
        Shape::Cone(cone) => Some((cone.base, cone.axis.direction())),
        Shape::BoxWithHoles(holed) => Some((
            holed.hole.center_on_plane(&holed.base, false),
            holed.hole.positive_axis().direction(),
        )),
        Shape::FeatureBox(shape) => shape.fastener_axis(),
        Shape::ChamferedHoledBox(shape) => Some((
            shape.base.hole.center_on_plane(&shape.base.base, false),
            shape.base.hole.positive_axis().direction(),
        )),
        Shape::Box(_)
        | Shape::BooleanBox(_)
        | Shape::BoxSphereIntersection(_)
        | Shape::CylinderIntersection(_)
        | Shape::Sphere(_)
        | Shape::Extrude(_)
        | Shape::Revolve(_)
        | Shape::Sweep(_)
        | Shape::HelixSweep(_)
        | Shape::Loft(_)
        | Shape::ChamferedBox(_)
        | Shape::FilletedExtrude(_)
        | Shape::Filleted(_)
        | Shape::ProfiledBox(_)
        | Shape::ShellBox(_)
        | Shape::ShellPrism(_)
        | Shape::Compound(_)
        | Shape::Transformed(_)
        | Shape::Rotor(_)
        | Shape::CircularBlades(_)
        | Shape::Imported(_)
        | Shape::Brep(_) => None,
    }
}

fn thread_protrusion_for(model: &BuiltModel, occurrence: &BuiltOccurrence) -> EvalResult<f64> {
    let label = occurrence.name.clone();
    let (axis_point_local, axis_direction_local) =
        fastener_axis(&occurrence.shape).ok_or_else(|| {
            message(format!(
                "{label}: fastener has no cylindrical face or circular edge"
            ))
        })?;
    let axis_point = occurrence.pose.point(axis_point_local);
    let axis_direction = normalize(occurrence.pose.rotation.mul_vec(axis_direction_local));
    let triangles = world_triangles(&occurrence.shape, occurrence.pose);
    if triangles.is_empty() {
        return Err(message(format!(
            "{label}: fastener has no measurable extent"
        )));
    }
    let mut ts = Vec::new();
    let mut radii = Vec::new();
    for (_, corners) in &triangles {
        for corner in corners {
            let relative = sub(*corner, axis_point);
            let t = dot(relative, axis_direction);
            let radial = sub(relative, scale(axis_direction, t));
            ts.push(t);
            radii.push(norm(radial));
        }
    }
    if ts.is_empty() {
        return Err(message(format!(
            "{label}: fastener has no measurable extent"
        )));
    }
    let low = ts.iter().copied().fold(f64::INFINITY, f64::min);
    let high = ts.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = high - low;
    if span <= 1.0e-9 {
        return Err(message(format!("{label}: fastener has no axial extent")));
    }
    let step = (span * 2.0e-4).max(0.01);
    let band = (0.25 * span).max(step);
    let mut low_sum = 0.0;
    let mut high_sum = 0.0;
    let mut low_count = 0usize;
    let mut high_count = 0usize;
    for index in 0..ts.len() {
        if ts[index] <= low + band {
            low_sum += radii[index];
            low_count += 1;
        }
        if ts[index] >= high - band {
            high_sum += radii[index];
            high_count += 1;
        }
    }
    let low_mean = if low_count > 0 {
        low_sum / low_count as f64
    } else {
        0.0
    };
    let high_mean = if high_count > 0 {
        high_sum / high_count as f64
    } else {
        0.0
    };
    let scale_value = low_mean.max(high_mean).max(1.0e-9);
    let head_at_low = if (low_mean - high_mean).abs() > 0.05 * scale_value {
        Some(if low_mean > high_mean { 1 } else { 0 })
    } else {
        None
    };
    let fastener = occurrence
        .part
        .get("fastener")
        .filter(|value| value.is_object())
        .ok_or_else(|| {
            message(format!(
                "{label}: thread_protrusion needs fastener metadata with mates"
            ))
        })?;
    let mates = fastener
        .get("mates")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if mates.is_empty() {
        return Err(message(format!(
            "{label}: thread_protrusion needs fastener metadata with mates"
        )));
    }
    let mut mates_low = f64::INFINITY;
    let mut mates_high = f64::NEG_INFINITY;
    for mate in &mates {
        let Some(mate_name) = mate.as_str() else {
            continue;
        };
        let mate_occurrence = model
            .occurrences
            .iter()
            .find(|candidate| candidate.occurrence_id == mate_name)
            .or_else(|| {
                model
                    .occurrences
                    .iter()
                    .find(|candidate| candidate.name == mate_name)
            })
            .ok_or_else(|| {
                message(format!(
                    "{label}: thread_protrusion requires an occurrence ID, got {mate_name}"
                ))
            })?;
        let bounds = occurrence_world_bounds(mate_occurrence);
        for mask in 0..8 {
            let point = [
                if mask & 1 != 0 {
                    bounds.max[0]
                } else {
                    bounds.min[0]
                },
                if mask & 2 != 0 {
                    bounds.max[1]
                } else {
                    bounds.min[1]
                },
                if mask & 4 != 0 {
                    bounds.max[2]
                } else {
                    bounds.min[2]
                },
            ];
            let t = dot(sub(point, axis_point), axis_direction);
            mates_low = mates_low.min(t);
            mates_high = mates_high.max(t);
        }
    }
    if !mates_low.is_finite() || !mates_high.is_finite() {
        return Err(message(format!(
            "{label}: fastener mates could not be measured"
        )));
    }
    let over_low = mates_low - low;
    let over_high = high - mates_high;
    let protrusion = match head_at_low {
        None => over_low.max(over_high),
        Some(1) => over_high,
        Some(_) => over_low,
    };
    Ok(protrusion.max(0.0))
}

fn evaluate_thread_protrusion(model: &BuiltModel, spec: &Value) -> EvalResult<Measured> {
    let a_value = spec.get("a").cloned().unwrap_or_else(|| json!([]));
    let entities = plan_entities(model, &a_value, "a")?;
    if entities.is_empty() {
        return Err(message("thread_protrusion needs at least one fastener"));
    }
    let mut measured = Measured::new();
    let mut best = f64::INFINITY;
    for entity in &entities {
        let protrusion = thread_protrusion_for(model, entity.occurrence)?;
        measured.items.push(json!({
            "a": entity.label,
            "status": "ok",
            "value": protrusion,
        }));
        if protrusion < best {
            best = protrusion;
            measured.witness = Some(json!([entity.label]));
        }
        measured.pairs_total += 1;
    }
    if !best.is_finite() {
        return Err(message("thread_protrusion needs at least one fastener"));
    }
    measured.value = best;
    Ok(measured)
}

fn evaluate_mount_features(model: &BuiltModel, spec: &Value) -> EvalResult<Measured> {
    let mut names: Vec<String> = Vec::new();
    match spec.get("a") {
        Some(Value::String(name)) => names.push(name.clone()),
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(name) = item.as_str() {
                    names.push(name.to_owned());
                }
            }
        }
        _ => {}
    }
    names.sort();
    names.dedup();
    if names.is_empty() {
        return Err(message("mount_features needs at least one part"));
    }
    let mut faces = Vec::new();
    let mut boxes = Vec::new();
    let mut opening_count = 0u64;
    let mut face_limit = 0usize;
    for name in &names {
        let occurrence = resolve_occurrence(model, name)?;
        let bounds = occurrence_world_bounds(occurrence);
        boxes.push(json!({
            "min": bounds.min,
            "max": bounds.max,
        }));
        for face_index in 0..occurrence.shape.face_count() {
            if face_limit >= 12 {
                break;
            }
            let info = occurrence.shape.face_info(face_index);
            if info.surface_type != "PLANE" {
                continue;
            }
            let Some(normal_local) = info.normal else {
                continue;
            };
            let normal = normalize(occurrence.pose.rotation.mul_vec(normal_local));
            let mut axis = [0.0; 3];
            let mut pick = 0usize;
            for index in 0..3 {
                if index == 0 || normal[index].abs() < normal[pick].abs() {
                    pick = index;
                }
            }
            axis[pick] = 1.0;
            let projection = dot(axis, normal);
            let u = normalize([
                axis[0] - normal[0] * projection,
                axis[1] - normal[1] * projection,
                axis[2] - normal[2] * projection,
            ]);
            let v = cross(normal, u);
            let origin = occurrence.pose.point(info.center);
            let mut openings = Vec::new();
            if let Shape::BoxWithHoles(holed) = &occurrence.shape {
                if let Some((center_local, radius)) = holed.face_circle_opening(face_index) {
                    let center_world = occurrence.pose.point(center_local);
                    let delta = sub(center_world, origin);
                    openings.push(json!({
                        "kind": "circle",
                        "c": [dot(delta, u), dot(delta, v)],
                        "r": radius,
                    }));
                    opening_count += 1;
                }
            }
            faces.push(json!({
                "normal": normal,
                "u": u,
                "origin": origin,
                "label": name,
                "openings": openings,
            }));
            face_limit += 1;
        }
    }
    let mut measured = Measured::new();
    measured.value = opening_count as f64;
    measured.pairs_total = names.len() as u64;
    measured.features = Some(json!({"faces": faces, "boxes": boxes}));
    Ok(measured)
}

fn evaluate_interference(model: &BuiltModel, spec: &Value) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("Measurement needs non-empty a and b part sets"))?;
    let b_value = spec
        .get("b")
        .ok_or_else(|| message("Measurement needs non-empty a and b part sets"))?;
    let a_entities = plan_entities(model, a_value, "a")?;
    let b_entities = plan_entities(model, b_value, "b")?;
    if a_entities.is_empty() || b_entities.is_empty() {
        return Err(message("Measurement needs non-empty a and b part sets"));
    }
    let mut measured = Measured::new();
    let mut total = 0.0;
    let mut best_volume = 0.0;
    for a in &a_entities {
        for b in &b_entities {
            if a.label == b.label {
                continue;
            }
            if a.label > b.label
                && a_entities.iter().any(|entity| entity.label == b.label)
                && b_entities.iter().any(|entity| entity.label == a.label)
            {
                continue;
            }
            measured.pairs_total += 1;
            let volume = overlap_volume(a, b)?;
            total += volume;
            measured.items.push(json!({
                "a": a.label,
                "b": b.label,
                "status": "ok",
                "value": volume,
            }));
            if volume > TOL_MM * TOL_MM * TOL_MM && volume > best_volume {
                best_volume = volume;
                measured.witness = Some(json!([a.label, b.label]));
            }
        }
    }
    measured.value = total;
    Ok(measured)
}

fn evaluate_distance(model: &BuiltModel, spec: &Value, primitive: &str) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("Measurement needs non-empty a and b part sets"))?;
    let b_value = spec
        .get("b")
        .ok_or_else(|| message("Measurement needs non-empty a and b part sets"))?;
    let a_entities = plan_entities(model, a_value, "a")?;
    let b_entities = plan_entities(model, b_value, "b")?;
    if a_entities.is_empty() || b_entities.is_empty() {
        return Err(message("Measurement needs non-empty a and b part sets"));
    }
    let mut measured = Measured::new();
    let mut best = f64::INFINITY;
    let mut witness = None;
    let mut gap_max = 0.0_f64;
    for a in &a_entities {
        for b in &b_entities {
            if a.label == b.label {
                continue;
            }
            measured.pairs_total += 1;
            let distance = shape_distance(a, b)?;
            if primitive == "gap" {
                gap_max = gap_max.max(box_corner_distance(&entity_bounds(a), &entity_bounds(b)));
            }
            measured.items.push(json!({
                "a": a.label,
                "b": b.label,
                "status": "ok",
                "value": distance,
            }));
            if distance < best {
                best = distance;
                witness = Some(json!([a.label, b.label]));
            }
        }
    }
    if !best.is_finite() {
        return Err(message("No part pairs to measure"));
    }
    measured.value = best;
    measured.witness = witness;
    if primitive == "gap" {
        measured.max = Some(gap_max);
    }
    Ok(measured)
}

fn evaluate_extent(model: &BuiltModel, spec: &Value) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("extent needs at least one part"))?;
    let entities = plan_entities(model, a_value, "a")?;
    if entities.is_empty() {
        return Err(message("extent needs at least one part"));
    }
    let axis = spec.get("axis").and_then(Value::as_str).unwrap_or("x");
    let index = match axis {
        "x" => 0,
        "y" => 1,
        _ => 2,
    };
    let mut measured = Measured::new();
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for entity in &entities {
        let bounds = entity_bounds(entity);
        low = low.min(bounds.min[index]);
        high = high.max(bounds.max[index]);
        measured.pairs_total += 1;
    }
    measured.value = high - low;
    measured.min = Some(low);
    measured.max = Some(high);
    Ok(measured)
}

fn evaluate_outside_volume(model: &BuiltModel, spec: &Value) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("outside_volume needs at least one part"))?;
    let env_value = spec
        .get("env")
        .ok_or_else(|| message("outside_volume needs an env part list"))?;
    let a_entities = plan_entities(model, a_value, "a")?;
    let env_entities = plan_entities(model, env_value, "env")?;
    let mut measured = Measured::new();
    let mut total = 0.0;
    for entity in &a_entities {
        let mut volume = match entity.kind {
            EntityKind::Part => entity.occurrence.shape.volume(),
            _ => 0.0,
        };
        for other in &env_entities {
            if other.label == entity.label {
                continue;
            }
            volume -= overlap_volume(entity, other)?;
        }
        let volume = volume.max(0.0);
        total += volume;
        measured.items.push(json!({
            "a": entity.label,
            "status": "ok",
            "value": volume,
        }));
        measured.pairs_total += 1;
    }
    measured.value = total;
    Ok(measured)
}

fn evaluate_valid_solid_count(model: &BuiltModel, spec: &Value) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("valid_solid_count needs at least one part"))?;
    let entities = plan_entities(model, a_value, "a")?;
    let mut measured = Measured::new();
    let mut valid = 0u64;
    for entity in &entities {
        let count = if matches!(entity.kind, EntityKind::Part) {
            entity.occurrence.shape.solid_count() as f64
        } else {
            0.0
        };
        valid += count as u64;
        measured.items.push(json!({
            "a": entity.label,
            "status": "ok",
            "value": count,
        }));
        measured.pairs_total += 1;
    }
    measured.value = valid as f64;
    Ok(measured)
}

fn evaluate_contact_area(model: &BuiltModel, spec: &Value) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("contact_area needs non-empty a and b part sets"))?;
    let b_value = spec
        .get("b")
        .ok_or_else(|| message("contact_area needs non-empty a and b part sets"))?;
    let a_entities = plan_entities(model, a_value, "a")?;
    let b_entities = plan_entities(model, b_value, "b")?;
    let mut measured = Measured::new();
    let mut total = 0.0;
    for a in &a_entities {
        for b in &b_entities {
            if a.label == b.label {
                continue;
            }
            let area = contact_area_between(a, b)?;
            total += area;
            measured.items.push(json!({
                "a": a.label,
                "b": b.label,
                "status": "ok",
                "value": area,
            }));
            if area > 0.0 {
                measured.witness = Some(json!([a.label, b.label]));
            }
            measured.pairs_total += 1;
        }
    }
    measured.value = total;
    Ok(measured)
}

fn evaluate_diameter_difference(model: &BuiltModel, spec: &Value) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("diameter_difference needs non-empty a and b part sets"))?;
    let b_value = spec
        .get("b")
        .ok_or_else(|| message("diameter_difference needs non-empty a and b part sets"))?;
    let a_entities = plan_entities(model, a_value, "a")?;
    let b_entities = plan_entities(model, b_value, "b")?;
    let mut measured = Measured::new();
    let mut best = f64::NEG_INFINITY;
    for a in &a_entities {
        for b in &b_entities {
            let difference = entity_measure("diameter", a)? - entity_measure("diameter", b)?;
            measured.items.push(json!({
                "a": a.label,
                "b": b.label,
                "status": "ok",
                "value": difference,
            }));
            if difference.abs() > best {
                best = difference.abs();
                measured.value = difference;
                measured.witness = Some(json!([a.label, b.label]));
            }
            measured.pairs_total += 1;
        }
    }
    Ok(measured)
}

fn evaluate_clearance_along(model: &BuiltModel, spec: &Value) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("clearance_along needs non-empty a and b part sets"))?;
    let b_value = spec
        .get("b")
        .ok_or_else(|| message("clearance_along needs non-empty a and b part sets"))?;
    let a_entities = plan_entities(model, a_value, "a")?;
    let b_entities = plan_entities(model, b_value, "b")?;
    let dirs_value = spec
        .get("dirs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if dirs_value.is_empty() {
        return Err(message("clearance_along needs at least one direction"));
    }
    let mut directions = Vec::with_capacity(dirs_value.len());
    for value in &dirs_value {
        directions.push(plan_direction(model, value)?);
    }
    let mut measured = Measured::new();
    let mut best = f64::INFINITY;
    for a in &a_entities {
        for b in &b_entities {
            for direction in &directions {
                let clearance = shadow_clearance(a, b, *direction);
                measured.items.push(json!({
                    "a": a.label,
                    "b": b.label,
                    "status": "ok",
                    "value": if clearance.is_finite() { json!(clearance) } else { Value::Null },
                }));
                if clearance < best {
                    best = clearance;
                    measured.witness = Some(json!([a.label, b.label]));
                }
                measured.pairs_total += 1;
            }
        }
    }
    if !best.is_finite() {
        return Err(message("No part pairs to measure"));
    }
    measured.value = best;
    Ok(measured)
}

fn evaluate_overlap_depth(model: &BuiltModel, spec: &Value) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("overlap_depth needs non-empty a and b part sets"))?;
    let b_value = spec
        .get("b")
        .ok_or_else(|| message("overlap_depth needs non-empty a and b part sets"))?;
    let a_entities = plan_entities(model, a_value, "a")?;
    let b_entities = plan_entities(model, b_value, "b")?;
    let direction_value = spec.get("along").cloned().unwrap_or_else(|| json!("z"));
    let direction = plan_direction(model, &direction_value)?;
    let mut measured = Measured::new();
    let mut best = 0.0_f64;
    for a in &a_entities {
        for b in &b_entities {
            let volume = overlap_volume(a, b)?;
            let depth = if volume <= 0.0 {
                0.0
            } else {
                let bounds_a = entity_bounds(a);
                let bounds_b = entity_bounds(b);
                let intersection = Bounds::from_min_max(
                    [
                        bounds_a.min[0].max(bounds_b.min[0]),
                        bounds_a.min[1].max(bounds_b.min[1]),
                        bounds_a.min[2].max(bounds_b.min[2]),
                    ],
                    [
                        bounds_a.max[0].min(bounds_b.max[0]),
                        bounds_a.max[1].min(bounds_b.max[1]),
                        bounds_a.max[2].min(bounds_b.max[2]),
                    ],
                );
                project_extent(&intersection, direction)
            };
            measured.items.push(json!({
                "a": a.label,
                "b": b.label,
                "status": "ok",
                "value": depth,
            }));
            if depth > best {
                best = depth;
                measured.witness = Some(json!([a.label, b.label]));
            }
            measured.pairs_total += 1;
        }
    }
    measured.value = best;
    Ok(measured)
}

fn evaluate_axis_measure(
    model: &BuiltModel,
    spec: &Value,
    primitive: &str,
) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("axis measurement needs non-empty a and b part sets"))?;
    let b_value = spec
        .get("b")
        .ok_or_else(|| message("axis measurement needs non-empty a and b part sets"))?;
    let a_entities = plan_entities(model, a_value, "a")?;
    let b_entities = plan_entities(model, b_value, "b")?;
    let mut measured = Measured::new();
    let mut best = f64::NEG_INFINITY;
    for a in &a_entities {
        for b in &b_entities {
            let axis_a = entity_axis_single(a)?;
            let axis_b = entity_axis_single(b)?;
            let value = if primitive == "axis_offset" {
                axis_distance(&axis_a, &axis_b)
            } else {
                dot(axis_a.dir, axis_b.dir).abs().clamp(-1.0, 1.0).acos()
            };
            measured.items.push(json!({
                "a": a.label,
                "b": b.label,
                "status": "ok",
                "value": value,
            }));
            if value > best {
                best = value;
                measured.value = value;
                measured.witness = Some(json!([a.label, b.label]));
            }
            measured.pairs_total += 1;
        }
    }
    if !best.is_finite() {
        return Err(message("No part pairs to measure"));
    }
    Ok(measured)
}

fn evaluate_profile(model: &BuiltModel, spec: &Value, primitive: &str) -> EvalResult<Measured> {
    let a_value = spec
        .get("a")
        .ok_or_else(|| message("profile measurement needs non-empty a and b part sets"))?;
    let b_value = spec
        .get("b")
        .ok_or_else(|| message("profile measurement needs non-empty a and b part sets"))?;
    let a_entities = plan_entities(model, a_value, "a")?;
    let b_entities = plan_entities(model, b_value, "b")?;
    let axis_value = spec.get("axis").cloned().unwrap_or_else(|| json!("z"));
    let direction = plan_direction(model, &axis_value)?;
    let mut measured = Measured::new();
    let mut best = f64::INFINITY;
    for a in &a_entities {
        for b in &b_entities {
            let left = profile_measure(a, direction);
            let right = profile_measure(b, direction);
            let value = if primitive == "profile_centre" {
                (right[0] - left[0]).hypot(right[1] - left[1])
            } else {
                right[2].max(right[3]) - left[2].max(left[3])
            };
            measured.items.push(json!({
                "a": a.label,
                "b": b.label,
                "status": "ok",
                "value": value,
            }));
            if value < best {
                best = value;
                measured.value = value;
                measured.witness = Some(json!([a.label, b.label]));
            }
            measured.pairs_total += 1;
        }
    }
    if !best.is_finite() {
        return Err(message("No part pairs to measure"));
    }
    Ok(measured)
}
