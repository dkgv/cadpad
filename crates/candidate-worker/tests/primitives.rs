//! M1 primitive protocol, topology, inspection, tessellation and remesh tests.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::geometry::{
    Axis, BoxShape, ConeShape, CylinderShape, HoleSpec, HoledBoxShape, Mat3, Pose, Shape,
    SphereShape, build_mesh_data, cone_mass_properties, cylinder_mass_properties,
    sphere_mass_properties, world_triangles,
};
use cadpad_candidate_worker::mesh::{MAX_CIRCLE_SEGMENTS, MIN_CIRCLE_SEGMENTS, circle_segments};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-{label}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let path = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn assert_close(actual: f64, expected: f64, label: &str) {
    let scale = expected.abs().max(1.0);
    assert!(
        (actual - expected).abs() <= 1.0e-6 * scale,
        "{label}: actual {actual} expected {expected} relative error {}",
        (actual - expected).abs() / scale
    );
}

fn assert_array_close(actual: &Value, expected: &[f64], label: &str) {
    let values = actual
        .as_array()
        .unwrap_or_else(|| panic!("{label}: not an array"));
    assert_eq!(values.len(), expected.len(), "{label}: length");
    for (index, value) in values.iter().enumerate() {
        assert_close(
            value.as_f64().unwrap(),
            expected[index],
            &format!("{label}[{index}]"),
        );
    }
}

fn assert_inertia_close(actual: &Value, expected: [[f64; 3]; 3], label: &str) {
    let rows = actual
        .as_array()
        .unwrap_or_else(|| panic!("{label}: not a matrix"));
    assert_eq!(rows.len(), 3, "{label}: rows");
    for (row, expected_row) in expected.iter().enumerate() {
        let values = rows[row].as_array().unwrap();
        assert_eq!(values.len(), 3, "{label}: columns");
        for (column, expected_value) in expected_row.iter().enumerate() {
            assert_close(
                values[column].as_f64().unwrap(),
                *expected_value,
                &format!("{label}[{row}][{column}]"),
            );
        }
    }
}

fn request(worker: &mut Worker, method: &str, params: Value) -> Value {
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-primitives",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-primitives-1",
        "method": method,
        "params": params,
    });
    let response = worker.handle_request(&request);
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["producer"], "cadpad-kernel-0.1");
    assert_eq!(response["producer_protocol"], "cadpad-native-1");
    response
}

fn primitive_plan(feature_id: &str, kind: &str, params: Value, occurrence_extra: Value) -> Value {
    let reference_role = if kind == "sphere" {
        "surface"
    } else if kind == "cone" && params.get("top_diameter").and_then(Value::as_f64) == Some(0.0) {
        "bottom"
    } else {
        "top"
    };
    let mut occurrence = json!({
        "id": "occ:body",
        "name": "body",
        "part": "part:body",
    });
    if let Some(extra) = occurrence_extra.as_object() {
        for (key, value) in extra {
            occurrence[key] = value.clone();
        }
    }
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "document_digest": "test",
        "parameters": {},
        "parts": [{
            "id": "part:body",
            "name": "body",
            "key": "body-key",
            "density_kg_m3": 2700.0,
            "color": null,
            "features": [{
                "id": feature_id,
                "kind": kind,
                "operation": "add",
                "params": params,
                "suppressed": false,
                "version": 1,
            }],
            "references": [{
                "id": "ref:role",
                "feature": feature_id,
                "role": reference_role,
                "expected": "one",
            }],
        }],
        "occurrences": [occurrence],
        "outputs": [],
    })
}

fn build_part(worker: &mut Worker, plan: Value) -> Value {
    let response = request(
        worker,
        "build",
        json!({"plan": plan, "generate_mesh": true}),
    );
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["parts"][0].clone()
}

fn buffer_bytes(cache: &Path, part: &Value, name: &str) -> Vec<u8> {
    let handle = part["mesh"]["buffers"][name]["handle"].as_str().unwrap();
    std::fs::read(cache.join(handle)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn buffer_u32(cache: &Path, part: &Value, name: &str) -> Vec<u32> {
    buffer_bytes(cache, part, name)
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
        .collect()
}

fn validate_model(worker: &mut Worker) {
    let validated = request(worker, "validate", json!({}));
    assert_eq!(
        validated["result"],
        json!({"valid": true, "revision": "rev-primitives-1"}),
        "{validated}"
    );
}

fn inspect_entity(worker: &mut Worker, entity_id: &str) -> Value {
    let response = request(
        worker,
        "inspect",
        json!({"entities": [{
            "revision": "rev-primitives-1",
            "instance_id": "body",
            "entity_id": entity_id,
        }], "pose_version": 0}),
    );
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["entities"][0].clone()
}

#[test]
fn cylinder_protocol_publication_inspect_and_mesh() {
    let cache = temp_cache("cylinder");
    let mut worker = Worker::new(cache.clone(), "gen-primitives".into());
    let plan = primitive_plan(
        "feat:cyl",
        "cylinder",
        json!({"diameter": 10.0, "height": 20.0, "at": [1.0, 2.0, 3.0], "axis": "z"}),
        json!({"position": [10.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0]}),
    );
    let part = build_part(&mut worker, plan);
    let radius: f64 = 5.0;
    let height = 20.0;
    let volume = PI * radius * radius * height;
    let area = 2.0 * PI * radius * height + 2.0 * PI * radius * radius;
    assert_close(part["volume"].as_f64().unwrap(), volume, "cylinder volume");
    assert_close(part["area"].as_f64().unwrap(), area, "cylinder area");
    assert_eq!(part["bounds"]["min"], json!([-4.0, -3.0, 3.0]));
    assert_eq!(part["bounds"]["max"], json!([6.0, 7.0, 23.0]));
    assert_eq!(part["bounds"]["size"], json!([10.0, 10.0, 20.0]));
    assert_eq!(part["face_count"], 3);
    assert_eq!(part["edge_count"], 2);
    assert_eq!(part["shape_kind"], "Solid");
    assert_eq!(
        part["topology"],
        json!({"faces": 3, "edges": 2, "loose_edges": 0, "closed": true})
    );
    assert_eq!(part["position"], json!([10.0, 0.0, 0.0]));
    assert_eq!(part["features"]["feat:cyl/side"], json!(["face:0"]));
    assert_eq!(part["features"]["feat:cyl/top"], json!(["face:1"]));
    assert_eq!(part["features"]["feat:cyl/bottom"], json!(["face:2"]));
    assert_eq!(part["features"]["top"], json!(["face:1"]));
    assert_eq!(part["features"]["bottom"], json!(["face:2"]));
    assert_eq!(part["resolved_references"]["ref:role"], json!(["face:1"]));
    assert_eq!(part["face_areas"].as_array().unwrap().len(), 3);
    assert_close(
        part["face_areas"][0].as_f64().unwrap(),
        2.0 * PI * radius * height,
        "side area",
    );
    assert_close(
        part["face_areas"][1].as_f64().unwrap(),
        PI * radius * radius,
        "top area",
    );
    assert_close(
        part["face_areas"][2].as_f64().unwrap(),
        PI * radius * radius,
        "bottom area",
    );
    assert_close(
        part["face_perimeters"][0].as_f64().unwrap(),
        4.0 * PI * radius,
        "side perimeter",
    );
    assert_close(
        part["face_curved_perimeters"][0].as_f64().unwrap(),
        4.0 * PI * radius,
        "side curved",
    );
    assert_array_close(&part["centroid"], &[1.0, 2.0, 13.0], "cylinder centroid");
    let expected = cylinder_mass_properties([1.0, 2.0, 3.0], radius, height, Axis::Z);
    assert_inertia_close(&part["inertia"], expected.inertia, "cylinder inertia");
    assert_eq!(
        part["mesh"]["face_ids"],
        json!(["face:0", "face:1", "face:2"])
    );
    assert_eq!(part["mesh"]["edge_ids"], json!(["edge:0", "edge:1"]));
    assert_eq!(buffer_u32(&cache, &part, "face_types"), vec![1, 0, 0]);
    assert_eq!(buffer_u32(&cache, &part, "edge_types"), vec![1, 1]);
    let spans = buffer_u32(&cache, &part, "triangles_per_face");
    assert_eq!(spans.len(), 3);
    assert!(spans.iter().all(|count| *count > 0));
    let indices = buffer_u32(&cache, &part, "triangles");
    assert_eq!(indices.len() as u32, spans.iter().sum::<u32>() * 3);
    let segments = buffer_u32(&cache, &part, "segments_per_edge");
    assert_eq!(segments.len(), 2);
    assert!(
        segments
            .iter()
            .all(|count| *count as usize >= MIN_CIRCLE_SEGMENTS)
    );
    assert_eq!(
        buffer_bytes(&cache, &part, "edges").len() as u32,
        segments.iter().sum::<u32>() * 6 * 4
    );
    validate_model(&mut worker);

    let side = inspect_entity(&mut worker, "face:0");
    assert_eq!(side["surface_type"], "CYLINDER");
    assert_eq!(side["radius"], 5.0);
    assert_close(
        side["area"].as_f64().unwrap(),
        2.0 * PI * radius * height,
        "inspect side area",
    );
    assert!(side.get("normal").is_none());
    let top = inspect_entity(&mut worker, "face:1");
    assert_eq!(top["surface_type"], "PLANE");
    assert_eq!(top["normal"], json!([0.0, 0.0, 1.0]));
    assert_close(
        top["area"].as_f64().unwrap(),
        PI * radius * radius,
        "inspect top area",
    );
    assert!(top.get("radius").is_none());
    let bottom = inspect_entity(&mut worker, "face:2");
    assert_eq!(bottom["surface_type"], "PLANE");
    assert_eq!(bottom["normal"], json!([0.0, 0.0, -1.0]));
    let edge = inspect_entity(&mut worker, "edge:0");
    assert_eq!(edge["curve_type"], "CIRCLE");
    assert_eq!(edge["radius"], 5.0);
    assert_close(
        edge["length"].as_f64().unwrap(),
        2.0 * PI * radius,
        "circle edge length",
    );
    let part_entity = inspect_entity(&mut worker, "part:0");
    assert_close(
        part_entity["volume"].as_f64().unwrap(),
        volume,
        "inspect volume",
    );
    assert_array_close(
        &part_entity["centroid"],
        &[1.0, 2.0, 13.0],
        "inspect centroid",
    );
    assert_inertia_close(&part_entity["inertia"], expected.inertia, "inspect inertia");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn sphere_protocol_publication_inspect_and_mesh() {
    let cache = temp_cache("sphere");
    let mut worker = Worker::new(cache.clone(), "gen-primitives".into());
    let plan = primitive_plan(
        "feat:sph",
        "sphere",
        json!({"diameter": 8.0, "at": [2.0, -3.0, 5.0]}),
        json!({}),
    );
    let part = build_part(&mut worker, plan);
    let radius: f64 = 4.0;
    let volume = 4.0 * PI * radius.powi(3) / 3.0;
    let area = 4.0 * PI * radius * radius;
    assert_close(part["volume"].as_f64().unwrap(), volume, "sphere volume");
    assert_close(part["area"].as_f64().unwrap(), area, "sphere area");
    assert_eq!(part["bounds"]["min"], json!([-2.0, -7.0, 1.0]));
    assert_eq!(part["bounds"]["max"], json!([6.0, 1.0, 9.0]));
    assert_eq!(part["bounds"]["size"], json!([8.0, 8.0, 8.0]));
    assert_eq!(part["face_count"], 1);
    assert_eq!(part["edge_count"], 0);
    assert_eq!(
        part["topology"],
        json!({"faces": 1, "edges": 0, "loose_edges": 0, "closed": true})
    );
    assert_eq!(part["features"]["feat:sph/surface"], json!(["face:0"]));
    assert!(part["features"].get("top").is_none());
    assert_eq!(part["resolved_references"]["ref:role"], json!(["face:0"]));
    assert_eq!(part["face_areas"], json!([area]));
    assert_eq!(part["face_perimeters"], json!([0.0]));
    assert_eq!(part["face_curved_perimeters"], json!([0.0]));
    assert_array_close(&part["centroid"], &[2.0, -3.0, 5.0], "sphere centroid");
    let expected = sphere_mass_properties([2.0, -3.0, 5.0], radius);
    assert_inertia_close(&part["inertia"], expected.inertia, "sphere inertia");
    assert_eq!(part["mesh"]["face_ids"], json!(["face:0"]));
    assert_eq!(part["mesh"]["edge_ids"], json!([]));
    assert_eq!(buffer_u32(&cache, &part, "face_types"), vec![3]);
    assert!(buffer_u32(&cache, &part, "edge_types").is_empty());
    assert!(buffer_bytes(&cache, &part, "edges").is_empty());
    let spans = buffer_u32(&cache, &part, "triangles_per_face");
    assert_eq!(spans.len(), 1);
    assert!(spans[0] > 0);
    validate_model(&mut worker);

    let surface = inspect_entity(&mut worker, "face:0");
    assert_eq!(surface["surface_type"], "SPHERE");
    assert_eq!(surface["radius"], 4.0);
    assert_close(
        surface["area"].as_f64().unwrap(),
        area,
        "inspect sphere area",
    );
    assert!(surface.get("normal").is_none());
    let part_entity = inspect_entity(&mut worker, "part:0");
    assert_close(
        part_entity["volume"].as_f64().unwrap(),
        volume,
        "inspect sphere volume",
    );
    assert_array_close(
        &part_entity["centroid"],
        &[2.0, -3.0, 5.0],
        "inspect sphere centroid",
    );
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn truncated_cone_and_apex_cone_protocol_and_inspect() {
    let cache = temp_cache("cone");
    let mut worker = Worker::new(cache.clone(), "gen-primitives".into());
    let plan = primitive_plan(
        "feat:cone",
        "cone",
        json!({
            "bottom_diameter": 10.0,
            "top_diameter": 4.0,
            "height": 6.0,
            "at": [0.0, 0.0, 0.0],
            "axis": "z"
        }),
        json!({}),
    );
    let part = build_part(&mut worker, plan);
    let (r0, r1, height): (f64, f64, f64) = (5.0, 2.0, 6.0);
    let slant = (height * height + (r1 - r0).powi(2)).sqrt();
    let volume = PI * height * (r0 * r0 + r0 * r1 + r1 * r1) / 3.0;
    let side_area = PI * (r0 + r1) * slant;
    let area = side_area + PI * r0 * r0 + PI * r1 * r1;
    assert_close(part["volume"].as_f64().unwrap(), volume, "cone volume");
    assert_close(part["area"].as_f64().unwrap(), area, "cone area");
    assert_eq!(part["bounds"]["min"], json!([-5.0, -5.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([5.0, 5.0, 6.0]));
    assert_eq!(part["face_count"], 3);
    assert_eq!(part["edge_count"], 2);
    assert_eq!(part["features"]["feat:cone/side"], json!(["face:0"]));
    assert_eq!(part["features"]["feat:cone/top"], json!(["face:1"]));
    assert_eq!(part["features"]["feat:cone/bottom"], json!(["face:2"]));
    assert_eq!(part["features"]["top"], json!(["face:1"]));
    assert_eq!(part["features"]["bottom"], json!(["face:2"]));
    assert_eq!(buffer_u32(&cache, &part, "face_types"), vec![2, 0, 0]);
    assert_eq!(buffer_u32(&cache, &part, "edge_types"), vec![1, 1]);
    assert_close(
        part["face_areas"][0].as_f64().unwrap(),
        side_area,
        "cone side area",
    );
    assert_close(
        part["face_areas"][1].as_f64().unwrap(),
        PI * r1 * r1,
        "cone top area",
    );
    assert_close(
        part["face_areas"][2].as_f64().unwrap(),
        PI * r0 * r0,
        "cone bottom area",
    );
    assert_close(
        part["face_perimeters"][0].as_f64().unwrap(),
        2.0 * PI * (r0 + r1),
        "cone side perimeter",
    );
    let expected = cone_mass_properties([0.0, 0.0, 0.0], r0, r1, height, Axis::Z);
    assert_array_close(&part["centroid"], &expected.centroid, "cone centroid");
    assert_inertia_close(&part["inertia"], expected.inertia, "cone inertia");
    validate_model(&mut worker);

    let side = inspect_entity(&mut worker, "face:0");
    assert_eq!(side["surface_type"], "CONE");
    assert_close(
        side["area"].as_f64().unwrap(),
        side_area,
        "inspect cone side",
    );
    assert_eq!(side["bottom_radius"], 5.0);
    assert_eq!(side["top_radius"], 2.0);
    let top = inspect_entity(&mut worker, "face:1");
    assert_eq!(top["surface_type"], "PLANE");
    assert_eq!(top["normal"], json!([0.0, 0.0, 1.0]));
    assert_close(
        top["area"].as_f64().unwrap(),
        PI * r1 * r1,
        "inspect cone top",
    );
    let bottom = inspect_entity(&mut worker, "face:2");
    assert_eq!(bottom["normal"], json!([0.0, 0.0, -1.0]));
    let bottom_edge = inspect_entity(&mut worker, "edge:0");
    assert_eq!(bottom_edge["curve_type"], "CIRCLE");
    assert_eq!(bottom_edge["radius"], 5.0);
    let top_edge = inspect_entity(&mut worker, "edge:1");
    assert_eq!(top_edge["radius"], 2.0);

    // Apex cone: top_diameter = 0 drops the top face and edge.
    let apex_plan = primitive_plan(
        "feat:apex",
        "cone",
        json!({
            "bottom_diameter": 10.0,
            "top_diameter": 0.0,
            "height": 8.0,
            "at": [0.0, 0.0, 0.0],
            "axis": "z"
        }),
        json!({}),
    );
    let apex = build_part(&mut worker, apex_plan);
    let apex_slant: f64 = (8.0_f64 * 8.0 + 5.0 * 5.0).sqrt();
    assert_close(
        apex["volume"].as_f64().unwrap(),
        PI * 8.0 * 25.0 / 3.0,
        "apex cone volume",
    );
    assert_close(
        apex["area"].as_f64().unwrap(),
        PI * 5.0 * apex_slant + PI * 25.0,
        "apex cone area",
    );
    assert_eq!(apex["bounds"]["min"], json!([-5.0, -5.0, 0.0]));
    assert_eq!(apex["bounds"]["max"], json!([5.0, 5.0, 8.0]));
    assert_eq!(apex["face_count"], 2);
    assert_eq!(apex["edge_count"], 1);
    assert_eq!(apex["features"]["feat:apex/side"], json!(["face:0"]));
    assert_eq!(apex["features"]["feat:apex/bottom"], json!(["face:1"]));
    assert!(apex["features"].get("feat:apex/top").is_none());
    assert!(apex["features"].get("top").is_none());
    assert_eq!(apex["features"]["bottom"], json!(["face:1"]));
    assert_eq!(buffer_u32(&cache, &apex, "face_types"), vec![2, 0]);
    assert_eq!(buffer_u32(&cache, &apex, "edge_types"), vec![1]);
    validate_model(&mut worker);
    let apex_side = inspect_entity(&mut worker, "face:0");
    assert_eq!(apex_side["surface_type"], "CONE");
    assert_eq!(apex_side["top_radius"], 0.0);
    let inverted_plan = primitive_plan(
        "feat:inverted",
        "cone",
        json!({
            "bottom_diameter": 0.0,
            "top_diameter": 10.0,
            "height": 8.0,
            "at": [0.0, 0.0, 0.0],
            "axis": "z"
        }),
        json!({}),
    );
    let inverted = build_part(&mut worker, inverted_plan);
    assert_eq!(inverted["face_count"], 2);
    assert_eq!(inverted["edge_count"], 1);
    assert_eq!(
        inverted["features"]["feat:inverted/side"],
        json!(["face:0"])
    );
    assert_eq!(inverted["features"]["feat:inverted/top"], json!(["face:1"]));
    assert!(inverted["features"].get("feat:inverted/bottom").is_none());
    assert_eq!(inverted["bounds"]["min"], json!([-5.0, -5.0, 0.0]));
    assert_eq!(inverted["bounds"]["max"], json!([5.0, 5.0, 8.0]));
    validate_model(&mut worker);
    // Resolving a missing role reports missing rather than inventing a face.
    let resolved = request(
        &mut worker,
        "resolve_features",
        json!({"references": [
            {"kind": "role", "part": "body", "feature": "feat:apex", "role": "top", "expected": "one"}
        ]}),
    );
    assert_eq!(resolved["result"]["references"][0]["status"], "missing");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn primitive_axes_bounds_and_occurrence_placement() {
    let cache = temp_cache("placement");
    let mut worker = Worker::new(cache.clone(), "gen-primitives".into());
    let x_plan = primitive_plan(
        "feat:cyl",
        "cylinder",
        json!({"diameter": 4.0, "height": 10.0, "at": [0.0, 0.0, 0.0], "axis": "x"}),
        json!({}),
    );
    let x_cylinder = build_part(&mut worker, x_plan);
    assert_eq!(x_cylinder["bounds"]["min"], json!([0.0, -2.0, -2.0]));
    assert_eq!(x_cylinder["bounds"]["max"], json!([10.0, 2.0, 2.0]));
    assert_eq!(x_cylinder["centroid"], json!([5.0, 0.0, 0.0]));
    let x_inertia = cylinder_mass_properties([0.0; 3], 2.0, 10.0, Axis::X);
    assert_inertia_close(
        &x_cylinder["inertia"],
        x_inertia.inertia,
        "x cylinder inertia",
    );
    let edge = inspect_entity(&mut worker, "edge:1");
    assert_array_close(
        &edge["bounds"]["min"],
        &[10.0, -2.0, -2.0],
        "x top edge min",
    );
    assert_array_close(&edge["bounds"]["max"], &[10.0, 2.0, 2.0], "x top edge max");

    let negative_plan = primitive_plan(
        "feat:cone",
        "cone",
        json!({
            "bottom_diameter": 4.0,
            "top_diameter": 2.0,
            "height": 4.0,
            "at": [0.0, 0.0, 10.0],
            "axis": "-z"
        }),
        json!({}),
    );
    let negative_cone = build_part(&mut worker, negative_plan);
    assert_eq!(negative_cone["bounds"]["min"], json!([-2.0, -2.0, 6.0]));
    assert_eq!(negative_cone["bounds"]["max"], json!([2.0, 2.0, 10.0]));
    let cone_expected = cone_mass_properties([0.0, 0.0, 10.0], 2.0, 1.0, 4.0, Axis::NegZ);
    assert_array_close(
        &negative_cone["centroid"],
        &cone_expected.centroid,
        "negative cone centroid",
    );
    assert_inertia_close(
        &negative_cone["inertia"],
        cone_expected.inertia,
        "negative cone inertia",
    );

    // Occurrence pose keeps the geometry fingerprint, rotates local bounds
    // and mass properties, and publishes translation separately.
    let identity_plan = primitive_plan(
        "feat:cyl",
        "cylinder",
        json!({"diameter": 4.0, "height": 12.0, "at": [0.0, 0.0, 0.0], "axis": "z"}),
        json!({}),
    );
    let identity = build_part(&mut worker, identity_plan);
    let posed_plan = primitive_plan(
        "feat:cyl",
        "cylinder",
        json!({"diameter": 4.0, "height": 12.0, "at": [0.0, 0.0, 0.0], "axis": "z"}),
        json!({"position": [5.0, -3.0, 2.0], "rotation": [0.0, 90.0, 0.0]}),
    );
    let posed = build_part(&mut worker, posed_plan);
    assert_eq!(
        posed["geometry_fingerprint"]["sha256"],
        identity["geometry_fingerprint"]["sha256"]
    );
    assert_eq!(posed["position"], json!([5.0, -3.0, 2.0]));
    assert_eq!(posed["bounds"]["min"], json!([0.0, -2.0, -2.0]));
    assert_eq!(posed["bounds"]["max"], json!([12.0, 2.0, 2.0]));
    assert_array_close(&posed["centroid"], &[6.0, 0.0, 0.0], "rotated centroid");
    let rotation = Mat3::from_euler_degrees([0.0, 90.0, 0.0]);
    let expected = Shape::Cylinder(CylinderShape::new([0.0; 3], 2.0, 12.0, Axis::Z, "feat:cyl"))
        .mass_properties(rotation);
    assert_inertia_close(&posed["inertia"], expected.inertia, "rotated inertia");

    // Remesh honours deflection and changes curved buffer hashes only.
    let hit_before = posed["mesh"]["buffers"]["triangles"]["sha256"].clone();
    let side_spans_before = buffer_u32(&cache, &identity, "triangles_per_face")[0];
    let remeshed = request(&mut worker, "remesh", json!({"deflection": 0.05}));
    assert!(remeshed.get("error").is_none(), "{remeshed}");
    let remeshed_part = &remeshed["result"]["parts"][0];
    assert_eq!(remeshed_part["mesh"]["tolerance_mm"], 0.05);
    assert_ne!(
        remeshed_part["mesh"]["buffers"]["triangles"]["sha256"],
        hit_before
    );
    assert_eq!(
        remeshed_part["geometry_fingerprint"],
        posed["geometry_fingerprint"]
    );
    let side_spans_after = buffer_u32(&cache, remeshed_part, "triangles_per_face")[0];
    assert!(
        side_spans_after > side_spans_before,
        "{side_spans_before} -> {side_spans_after}"
    );
    validate_model(&mut worker);

    // Invalid primitive parameters are rejected with the parameter name.
    let zero_cylinder = primitive_plan(
        "feat:bad",
        "cylinder",
        json!({"diameter": 0.0, "height": 10.0}),
        json!({}),
    );
    let rejected = request(&mut worker, "build", json!({"plan": zero_cylinder}));
    assert_eq!(rejected["error"]["data"]["code"], "INVALID_PARAMETER");
    assert_eq!(rejected["error"]["data"]["param"], "diameter");
    assert_eq!(rejected["error"]["data"]["feature"], "feat:bad");
    let negative_top = primitive_plan(
        "feat:badcone",
        "cone",
        json!({"bottom_diameter": 10.0, "top_diameter": -1.0, "height": 5.0}),
        json!({}),
    );
    let rejected = request(&mut worker, "build", json!({"plan": negative_top}));
    assert_eq!(rejected["error"]["data"]["code"], "INVALID_PARAMETER");
    assert_eq!(rejected["error"]["data"]["param"], "top_diameter");
    let _ = std::fs::remove_dir_all(cache);
}

fn shapes_for_mesh_tests() -> Vec<(&'static str, Shape)> {
    vec![
        (
            "box",
            Shape::Box(BoxShape {
                min: [-1.0, -2.0, -3.0],
                max: [4.0, 5.0, 6.0],
                feature_id: "feat:box".into(),
            }),
        ),
        ("holed_box_z", holed_box(Axis::Z)),
        ("holed_box_x", holed_box(Axis::X)),
        ("holed_box_y", holed_box(Axis::Y)),
        (
            "cylinder",
            Shape::Cylinder(CylinderShape::new(
                [0.0, 0.0, 0.0],
                5.0,
                20.0,
                Axis::Z,
                "feat:cyl",
            )),
        ),
        (
            "sphere",
            Shape::Sphere(SphereShape::new([0.0, 0.0, 0.0], 8.0, "feat:sph")),
        ),
        (
            "cone",
            Shape::Cone(ConeShape::new(
                [0.0, 0.0, 0.0],
                5.0,
                2.0,
                9.0,
                Axis::Z,
                "feat:cone",
            )),
        ),
        (
            "apex_cone",
            Shape::Cone(ConeShape::new(
                [0.0, 0.0, 0.0],
                5.0,
                0.0,
                9.0,
                Axis::Z,
                "feat:apex",
            )),
        ),
        (
            "inverted_cone",
            Shape::Cone(ConeShape::new(
                [0.0, 0.0, 0.0],
                0.0,
                5.0,
                9.0,
                Axis::Z,
                "feat:inverted",
            )),
        ),
        (
            "neg_x_cylinder",
            Shape::Cylinder(CylinderShape::new(
                [1.0, 2.0, 3.0],
                2.0,
                5.0,
                Axis::NegX,
                "feat:negx",
            )),
        ),
        (
            "y_cone",
            Shape::Cone(ConeShape::new(
                [1.0, 2.0, 3.0],
                3.0,
                1.0,
                4.0,
                Axis::Y,
                "feat:ycone",
            )),
        ),
    ]
}

fn holed_box(axis: Axis) -> Shape {
    Shape::BoxWithHoles(HoledBoxShape {
        base: BoxShape {
            min: [-1.0, -2.0, -3.0],
            max: [4.0, 5.0, 6.0],
            feature_id: "feat:base".into(),
        },
        hole: HoleSpec {
            feature_id: "feat:hole".into(),
            at: [1.0, 1.0, 1.0],
            radius: 1.0,
            axis,
            through: true,
            depth: None,
        },
    })
}

fn check_outward_triangles(data: &cadpad_candidate_worker::geometry::MeshData, label: &str) {
    let vertex_count = data.vertices.len() / 3;
    assert_eq!(vertex_count * 3, data.vertices.len(), "{label}: vertices");
    assert_eq!(data.normals.len(), data.vertices.len(), "{label}: normals");
    assert_eq!(data.triangles.len() % 3, 0, "{label}: triangles");
    assert_eq!(
        data.triangles.len() as u32,
        data.triangles_per_face.iter().sum::<u32>() * 3,
        "{label}: spans"
    );
    assert_eq!(
        data.face_types.len(),
        data.triangles_per_face.len(),
        "{label}: face types"
    );
    for triangle in data.triangles.chunks_exact(3) {
        let mut points = [[0.0; 3]; 3];
        let mut normal_sum = [0.0; 3];
        for corner in 0..3 {
            let index = triangle[corner] as usize;
            assert!(index < vertex_count, "{label}: index out of range");
            points[corner] = [
                data.vertices[index * 3] as f64,
                data.vertices[index * 3 + 1] as f64,
                data.vertices[index * 3 + 2] as f64,
            ];
            for axis in 0..3 {
                normal_sum[axis] += data.normals[index * 3 + axis] as f64;
            }
        }
        let ab = [
            points[1][0] - points[0][0],
            points[1][1] - points[0][1],
            points[1][2] - points[0][2],
        ];
        let ac = [
            points[2][0] - points[0][0],
            points[2][1] - points[0][1],
            points[2][2] - points[0][2],
        ];
        let cross = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        let area2 = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
        assert!(area2 > 0.0, "{label}: degenerate triangle");
        let dot = cross[0] * normal_sum[0] + cross[1] * normal_sum[1] + cross[2] * normal_sum[2];
        assert!(dot > 0.0, "{label}: triangle winding is not outward");
    }
    let edge_values = data.edges.len() / 6;
    assert_eq!(
        edge_values as u32,
        data.segments_per_edge.iter().sum::<u32>(),
        "{label}: edge spans"
    );
    assert_eq!(
        data.segments_per_edge.len(),
        data.edge_types.len(),
        "{label}: edge types"
    );
}

fn check_watertight(triangles: &[([f64; 3], [[f64; 3]; 3])], label: &str) -> f64 {
    let key = |point: [f64; 3]| -> [i64; 3] {
        [
            (point[0] * 1.0e7).round() as i64,
            (point[1] * 1.0e7).round() as i64,
            (point[2] * 1.0e7).round() as i64,
        ]
    };
    let mut directed: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
    let mut undirected: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
    let mut signed_volume = 0.0;
    for (_, corners) in triangles {
        let k = [key(corners[0]), key(corners[1]), key(corners[2])];
        for index in 0..3 {
            let a = k[index];
            let b = k[(index + 1) % 3];
            assert_ne!(a, b, "{label}: collapsed triangle edge");
            *directed.entry((a, b)).or_insert(0) += 1;
            let pair = if a <= b { (a, b) } else { (b, a) };
            *undirected.entry(pair).or_insert(0) += 1;
        }
        let [a, b, c] = *corners;
        signed_volume += (a[0] * (b[1] * c[2] - b[2] * c[1])
            + a[1] * (b[2] * c[0] - b[0] * c[2])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            / 6.0;
    }
    for (pair, count) in &undirected {
        assert_eq!(
            *count, 2,
            "{label}: edge {pair:?} has {count} incident triangles"
        );
        let forward = directed.get(&(pair.0, pair.1)).copied().unwrap_or(0);
        let backward = directed.get(&(pair.1, pair.0)).copied().unwrap_or(0);
        assert_eq!(forward, 1, "{label}: unbalanced forward edge {pair:?}");
        assert_eq!(backward, 1, "{label}: unbalanced backward edge {pair:?}");
    }
    assert!(
        signed_volume > 0.0,
        "{label}: outward winding requires positive signed volume, got {signed_volume}"
    );
    signed_volume
}

#[test]
fn primitive_meshes_are_outward_sized_and_watertight() {
    for (label, shape) in shapes_for_mesh_tests() {
        let info = shape.face_infos();
        assert_eq!(info.len(), shape.face_count(), "{label}: face count");
        let area_sum: f64 = info.iter().map(|face| face.area).sum();
        assert_close(
            area_sum,
            shape.area(),
            &format!("{label}: sum of face areas"),
        );
        assert_eq!(shape.face_types().len(), shape.face_count());
        assert_eq!(shape.edge_types().len(), shape.edge_count());
        let roles = shape.feature_roles();
        for (key, index) in &roles {
            assert!(
                *index < shape.face_count(),
                "{label}: role {key} face {index}"
            );
        }
        let data = build_mesh_data(&shape, Mat3::IDENTITY, 0.1);
        check_outward_triangles(&data, label);
        assert_eq!(data.face_types, shape.face_types(), "{label}: face types");
        assert_eq!(data.edge_types, shape.edge_types(), "{label}: edge types");
        let triangles = world_triangles(&shape, Pose::IDENTITY);
        let mesh_volume = check_watertight(&triangles, label);
        let exact_volume = shape.volume();
        assert!(
            (mesh_volume - exact_volume).abs() <= 0.05 * exact_volume.abs().max(1.0),
            "{label}: mesh volume {mesh_volume} disagrees with exact {exact_volume}"
        );

        let rotation = Mat3::from_euler_degrees([37.0, 21.0, 11.0]);
        let rotated = build_mesh_data(&shape, rotation, 0.05);
        check_outward_triangles(&rotated, &format!("{label} rotated"));
        let pose = Pose {
            rotation,
            translation: [1.0e4, -1.0e4, 1.0e4],
        };
        let world = world_triangles(&shape, pose);
        check_watertight(&world, &format!("{label} world"));
        let mirrored = build_mesh_data(&shape, Mat3::reflection("x").unwrap(), 0.1);
        check_outward_triangles(&mirrored, &format!("{label} mirrored"));
    }
}

#[test]
fn holed_box_publishes_roles_measurements_inspect_and_watertight_mesh() {
    let cache = temp_cache("holed-box");
    let mut worker = Worker::new(cache.clone(), "gen-primitives".into());
    let plan = |diameter: f64| {
        json!({
            "plan_version": 1,
            "kernel": "cadpad-kernel-0.1",
            "units": "mm",
            "parameters": {},
            "parts": [{
                "id": "part:plate",
                "name": "plate",
                "features": [
                    {
                        "id": "feat:base",
                        "kind": "box",
                        "operation": "add",
                        "params": {"size": [20.0, 20.0, 5.0], "anchor": "corner"},
                        "suppressed": false,
                        "version": 1,
                    },
                    {
                        "id": "feat:hole",
                        "kind": "hole",
                        "operation": "cut",
                        "params": {
                            "diameter": diameter,
                            "at": [10.0, 10.0],
                            "through": true,
                            "axis": "z",
                        },
                        "suppressed": false,
                        "version": 1,
                    },
                ],
                "references": [],
            }],
            "occurrences": [{"id": "occ:plate", "name": "body", "part": "part:plate"}],
            "outputs": [],
        })
    };
    let part = build_part(&mut worker, plan(6.0));
    let radius = 3.0;
    let height = 5.0;
    let volume = 20.0 * 20.0 * height - PI * radius * radius * height;
    let area =
        2.0 * (400.0 + 100.0 + 100.0) - 2.0 * PI * radius * radius + 2.0 * PI * radius * height;
    assert_close(part["volume"].as_f64().unwrap(), volume, "holed volume");
    assert_close(part["area"].as_f64().unwrap(), area, "holed area");
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([20.0, 20.0, 5.0]));
    assert_eq!(part["face_count"], 7);
    assert_eq!(part["edge_count"], 14);
    assert_eq!(
        part["topology"],
        json!({"faces": 7, "edges": 14, "loose_edges": 0, "closed": true})
    );
    assert_eq!(part["solids"], 1);
    assert_eq!(part["shells"], 1);
    let areas: Vec<f64> = part["face_areas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_f64().unwrap())
        .collect();
    let plan_areas = [
        100.0,
        100.0,
        100.0,
        100.0,
        400.0 - PI * radius * radius,
        400.0 - PI * radius * radius,
        2.0 * PI * radius * height,
    ];
    for (index, expected) in plan_areas.iter().enumerate() {
        assert_close(areas[index], *expected, &format!("face area {index}"));
    }
    assert_close(areas.iter().sum::<f64>(), area, "face area sum");
    let perimeter = |index: usize| part["face_perimeters"][index].as_f64().unwrap();
    let curved = |index: usize| part["face_curved_perimeters"][index].as_f64().unwrap();
    assert_close(perimeter(0), 50.0, "x face perimeter");
    assert_close(perimeter(4), 80.0 + 2.0 * PI * radius, "bottom perimeter");
    assert_close(perimeter(6), 4.0 * PI * radius, "wall perimeter");
    assert_close(curved(0), 0.0, "x face curved");
    assert_close(curved(4), 2.0 * PI * radius, "bottom curved");
    assert_close(curved(6), 4.0 * PI * radius, "wall curved");

    assert_eq!(part["features"]["feat:base/x_min"], json!(["face:0"]));
    assert_eq!(part["features"]["feat:base/x_max"], json!(["face:1"]));
    assert_eq!(part["features"]["feat:base/y_min"], json!(["face:2"]));
    assert_eq!(part["features"]["feat:base/y_max"], json!(["face:3"]));
    assert_eq!(part["features"]["feat:base/bottom"], json!(["face:4"]));
    assert_eq!(part["features"]["feat:base/top"], json!(["face:5"]));
    assert_eq!(part["features"]["top"], json!(["face:5"]));
    assert_eq!(part["features"]["bottom"], json!(["face:4"]));
    assert_eq!(part["features"]["feat:hole/wall"], json!(["face:6"]));
    assert_eq!(part["features"]["feat:hole/top"], json!(["face:5"]));
    assert_eq!(part["features"]["feat:hole/bottom"], json!(["face:4"]));
    let resolved = request(
        &mut worker,
        "resolve_features",
        json!({"references": [{
            "kind": "role",
            "part": "body",
            "feature": "feat:hole",
            "role": "wall",
            "expected": "one",
        }]}),
    );
    assert_eq!(resolved["result"]["references"][0]["status"], "resolved");
    assert_eq!(
        resolved["result"]["references"][0]["entities"],
        json!(["face:6"])
    );
    assert_eq!(part["mesh"]["face_ids"].as_array().unwrap().len(), 7);
    assert_eq!(part["mesh"]["edge_ids"].as_array().unwrap().len(), 14);
    assert_eq!(
        buffer_u32(&cache, &part, "face_types"),
        vec![0, 0, 0, 0, 0, 0, 1]
    );
    assert_eq!(
        buffer_u32(&cache, &part, "edge_types"),
        vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1]
    );
    let spans = buffer_u32(&cache, &part, "triangles_per_face");
    assert_eq!(spans.len(), 7);
    assert!(spans.iter().all(|count| *count > 0), "{spans:?}");
    let indices = buffer_u32(&cache, &part, "triangles");
    assert_eq!(indices.len() as u32, spans.iter().sum::<u32>() * 3);
    let edge_spans = buffer_u32(&cache, &part, "segments_per_edge");
    assert_eq!(edge_spans.len(), 14);
    assert_eq!(
        buffer_bytes(&cache, &part, "edges").len() as u32,
        edge_spans.iter().sum::<u32>() * 6 * 4
    );
    validate_model(&mut worker);

    // Planar mesh areas agree with the exact analytic areas.
    let vertices: Vec<[f64; 3]> = buffer_bytes(&cache, &part, "vertices")
        .chunks_exact(12)
        .map(|chunk| {
            [
                f32::from_le_bytes(chunk[0..4].try_into().unwrap()) as f64,
                f32::from_le_bytes(chunk[4..8].try_into().unwrap()) as f64,
                f32::from_le_bytes(chunk[8..12].try_into().unwrap()) as f64,
            ]
        })
        .collect();
    let mut triangle = 0usize;
    for (face, count) in spans.iter().enumerate() {
        let mut mesh_area = 0.0;
        for _ in 0..*count {
            let offset = triangle * 3;
            triangle += 1;
            let a = vertices[indices[offset] as usize];
            let b = vertices[indices[offset + 1] as usize];
            let c = vertices[indices[offset + 2] as usize];
            let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cross = [
                ab[1] * ac[2] - ab[2] * ac[1],
                ab[2] * ac[0] - ab[0] * ac[2],
                ab[0] * ac[1] - ab[1] * ac[0],
            ];
            mesh_area +=
                (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt() / 2.0;
        }
        if face_types_planar(face) {
            let exact = areas[face];
            let tolerance = (0.05 * exact.abs())
                .max(0.0001)
                .max(curved(face) * 0.1 + 1.0e-6 * (exact.abs() + 50.0 * 20.0));
            assert!(
                (mesh_area - exact).abs() <= tolerance,
                "planar face {face} mesh area {mesh_area} vs exact {exact} tolerance {tolerance}"
            );
        }
    }
    assert_eq!(triangle, indices.len() / 3);

    let wall = inspect_entity(&mut worker, "face:6");
    assert_eq!(wall["surface_type"], "CYLINDER");
    assert_eq!(wall["radius"], radius);
    assert_close(
        wall["area"].as_f64().unwrap(),
        2.0 * PI * radius * height,
        "wall inspect",
    );
    assert_array_close(&wall["center"], &[10.0, 10.0, 2.5], "wall center");
    let top = inspect_entity(&mut worker, "face:5");
    assert_eq!(top["surface_type"], "PLANE");
    assert_eq!(top["normal"], json!([0.0, 0.0, 1.0]));
    assert_close(
        top["area"].as_f64().unwrap(),
        400.0 - PI * radius * radius,
        "top inspect",
    );
    assert!(
        top["semantic_labels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|label| label == "feat:hole/top")
    );
    let circle = inspect_entity(&mut worker, "edge:12");
    assert_eq!(circle["curve_type"], "CIRCLE");
    assert_eq!(circle["radius"], radius);
    assert_close(
        circle["length"].as_f64().unwrap(),
        2.0 * PI * radius,
        "circle edge",
    );
    assert_array_close(
        &circle["center"],
        &[10.0, 10.0, 0.0],
        "bottom circle center",
    );
    let top_circle = inspect_entity(&mut worker, "edge:13");
    assert_array_close(
        &top_circle["center"],
        &[10.0, 10.0, 5.0],
        "top circle center",
    );
    let part_entity = inspect_entity(&mut worker, "part:0");
    assert_close(
        part_entity["volume"].as_f64().unwrap(),
        volume,
        "inspect part volume",
    );

    // Exported STL is watertight after f32 vertex welding.
    let exported = request(
        &mut worker,
        "export",
        json!({"format": "STL", "pose_version": 0}),
    );
    assert!(exported.get("error").is_none(), "{exported}");
    let stl = std::fs::read(cache.join(exported["result"]["handle"].as_str().unwrap())).unwrap();
    let check = cadpad_candidate_worker::mesh::stl_watertight_check(&stl).expect("STL parses");
    assert!(check.is_watertight(), "{check:?}");
    assert_eq!(check.boundary_edges, 0);
    assert_eq!(check.non_manifold_edges, 0);
    assert_eq!(check.inconsistent_edges, 0);

    // Hole parameters change the exact geometry fingerprint.
    let changed = build_part(&mut worker, plan(8.0));
    assert_ne!(
        changed["geometry_fingerprint"]["sha256"],
        part["geometry_fingerprint"]["sha256"]
    );
    let _ = std::fs::remove_dir_all(cache);
}

fn face_types_planar(face: usize) -> bool {
    face < 6
}

#[test]
fn circle_segments_respect_deflection_and_budget() {
    for radius in [0.25, 1.0, 5.0, 10.0, 50.0, 200.0] {
        for deflection in [0.1, 0.05, 0.01] {
            let segments = circle_segments(radius, deflection);
            assert!(segments >= MIN_CIRCLE_SEGMENTS, "minimum segments");
            assert!(segments <= MAX_CIRCLE_SEGMENTS, "maximum segments");
            if segments < MAX_CIRCLE_SEGMENTS {
                let sagitta = radius * (1.0 - (PI / segments as f64).cos());
                assert!(
                    sagitta <= deflection * (1.0 + 1.0e-12),
                    "r={radius} d={deflection} n={segments} sagitta={sagitta}"
                );
            }
        }
    }
    assert!(circle_segments(10.0, 0.05) >= circle_segments(10.0, 0.1));
    assert!(circle_segments(10.0, 0.05) > MIN_CIRCLE_SEGMENTS);
    assert!(circle_segments(1000.0, 0.001) <= MAX_CIRCLE_SEGMENTS);
}
