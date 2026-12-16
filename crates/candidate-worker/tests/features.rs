//! M10 feature boxes: counterbore, countersink, pocket and offset exact
//! volumes, roles, inspection and watertight display/STL meshes.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::Value;
use serde_json::json;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-features-{label}-{}-{}-{}",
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

fn request(worker: &mut Worker, method: &str, params: Value) -> Value {
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-features",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-features-1",
        "method": method,
        "params": params,
    });
    let response = worker.handle_request(&request);
    assert_eq!(response["jsonrpc"], "2.0");
    response
}

fn feature_plan(
    base_size: [f64; 3],
    feature_id: &str,
    kind: &str,
    operation: &str,
    params: Value,
) -> Value {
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
            "features": [
                {
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": base_size, "anchor": "corner"},
                    "suppressed": false,
                    "version": 1,
                },
                {
                    "id": feature_id,
                    "kind": kind,
                    "operation": operation,
                    "params": params,
                    "suppressed": false,
                    "version": 1,
                },
            ],
            "references": [],
        }],
        "occurrences": [{"id": "occ:body", "name": "body", "part": "part:body"}],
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

fn buffer_u32(cache: &Path, part: &Value, name: &str) -> Vec<u32> {
    let handle = part["mesh"]["buffers"][name]["handle"].as_str().unwrap();
    let bytes = std::fs::read(cache.join(handle)).unwrap_or_else(|error| panic!("{name}: {error}"));
    bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
        .collect()
}

fn assert_watertight(worker: &mut Worker, cache: &Path) {
    let exported = request(
        worker,
        "export",
        json!({"format": "STL", "pose_version": 0}),
    );
    assert!(exported.get("error").is_none(), "{exported}");
    let stl = std::fs::read(cache.join(exported["result"]["handle"].as_str().unwrap())).unwrap();
    let check = stl_watertight_check(&stl).expect("STL parses");
    assert!(check.is_watertight(), "{check:?}");
    assert_eq!(check.boundary_edges, 0);
    assert_eq!(check.non_manifold_edges, 0);
    assert_eq!(check.inconsistent_edges, 0);
}

fn inspect_entity(worker: &mut Worker, entity_id: &str) -> Value {
    let response = request(
        worker,
        "inspect",
        json!({"entities": [{
            "revision": "rev-features-1",
            "instance_id": "body",
            "entity_id": entity_id,
        }], "pose_version": 0}),
    );
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["entities"][0].clone()
}

fn assert_face_area_sum(part: &Value, expected_area: f64) {
    let areas = part["face_areas"].as_array().unwrap();
    let sum: f64 = areas.iter().map(|value| value.as_f64().unwrap()).sum();
    assert_close(sum, expected_area, "face area sum");
}

#[test]
fn counterbore_box_exact_volume_roles_and_watertight_mesh() {
    let cache = temp_cache("counterbore");
    let mut worker = Worker::new(cache.clone(), "gen-features".into());
    let plan = feature_plan(
        [100.0, 60.0, 5.0],
        "feat:cb",
        "counterbore",
        "cut",
        json!({
            "diameter": 6.0,
            "counterbore_diameter": 12.0,
            "counterbore_depth": 2.0,
            "at": [20.0, 20.0],
        }),
    );
    let part = build_part(&mut worker, plan);
    let r = 3.0;
    let radius = 6.0;
    let span = 5.0;
    let depth = 2.0;
    let base_volume = 100.0 * 60.0 * 5.0;
    let base_area = 2.0 * (100.0 * 60.0 + 100.0 * 5.0 + 60.0 * 5.0);
    let volume = base_volume - PI * r * r * span - PI * (radius * radius - r * r) * depth;
    let area = base_area - PI * radius * radius - PI * r * r
        + PI * (radius * radius - r * r)
        + 2.0 * PI * r * (span - depth)
        + 2.0 * PI * radius * depth;
    assert_close(
        part["volume"].as_f64().unwrap(),
        volume,
        "counterbore volume",
    );
    assert_close(part["area"].as_f64().unwrap(), area, "counterbore area");
    assert_face_area_sum(&part, area);
    assert_eq!(part["face_count"], 9);
    assert_eq!(part["edge_count"], 16);
    assert_eq!(part["features"]["feat:cb/wall"], json!(["face:6"]));
    assert_eq!(
        part["features"]["feat:cb/counterbore_wall"],
        json!(["face:7"])
    );
    assert_eq!(part["features"]["feat:cb/top"], json!(["face:5"]));
    assert_eq!(part["features"]["feat:cb/bottom"], json!(["face:4"]));
    assert_eq!(part["features"]["feat:base/top"], json!(["face:5"]));
    assert_eq!(
        buffer_u32(&cache, &part, "face_types"),
        vec![0, 0, 0, 0, 0, 0, 1, 1, 0]
    );
    let mut edge_types = vec![0u32; 12];
    edge_types.extend([1, 1, 1, 1]);
    assert_eq!(buffer_u32(&cache, &part, "edge_types"), edge_types);
    let wall = inspect_entity(&mut worker, "face:6");
    assert_eq!(wall["surface_type"], "CYLINDER");
    assert_eq!(wall["radius"], 3.0);
    let counterbore_wall = inspect_entity(&mut worker, "face:7");
    assert_eq!(counterbore_wall["surface_type"], "CYLINDER");
    assert_eq!(counterbore_wall["radius"], 6.0);
    let floor = inspect_entity(&mut worker, "face:8");
    assert_eq!(floor["surface_type"], "PLANE");
    assert_eq!(floor["normal"], json!([0.0, 0.0, 1.0]));
    assert_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn countersink_box_exact_volume_roles_and_watertight_mesh() {
    let cache = temp_cache("countersink");
    let mut worker = Worker::new(cache.clone(), "gen-features".into());
    let plan = feature_plan(
        [100.0, 60.0, 5.0],
        "feat:cs",
        "countersink",
        "cut",
        json!({
            "diameter": 6.0,
            "countersink_diameter": 12.0,
            "angle": 90.0,
            "at": [20.0, 20.0],
        }),
    );
    let part = build_part(&mut worker, plan);
    let r = 3.0;
    let radius = 6.0;
    let span = 5.0;
    let depth = (radius - r) / (45.0_f64.to_radians().tan());
    let slant = (depth * depth + (radius - r) * (radius - r)).sqrt();
    let base_volume = 100.0 * 60.0 * 5.0;
    let base_area = 2.0 * (100.0 * 60.0 + 100.0 * 5.0 + 60.0 * 5.0);
    let volume = base_volume
        - PI * r * r * span
        - PI * depth / 3.0 * (radius * radius + radius * r - 2.0 * r * r);
    let area = base_area - PI * radius * radius - PI * r * r
        + 2.0 * PI * r * (span - depth)
        + PI * (r + radius) * slant;
    assert_close(
        part["volume"].as_f64().unwrap(),
        volume,
        "countersink volume",
    );
    assert_close(part["area"].as_f64().unwrap(), area, "countersink area");
    assert_face_area_sum(&part, area);
    assert_eq!(part["face_count"], 8);
    assert_eq!(part["edge_count"], 15);
    assert_eq!(part["features"]["feat:cs/wall"], json!(["face:6"]));
    assert_eq!(part["features"]["feat:cs/countersink"], json!(["face:7"]));
    assert_eq!(part["features"]["feat:cs/top"], json!(["face:5"]));
    assert_eq!(part["features"]["feat:cs/bottom"], json!(["face:4"]));
    assert_eq!(
        buffer_u32(&cache, &part, "face_types"),
        vec![0, 0, 0, 0, 0, 0, 1, 2]
    );
    let mut edge_types = vec![0u32; 12];
    edge_types.extend([1, 1, 1]);
    assert_eq!(buffer_u32(&cache, &part, "edge_types"), edge_types);
    let cone = inspect_entity(&mut worker, "face:7");
    assert_eq!(cone["surface_type"], "CONE");
    assert_eq!(cone["bottom_radius"], 3.0);
    assert_eq!(cone["top_radius"], 6.0);
    assert_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn pocket_box_exact_volume_roles_and_watertight_mesh() {
    let cache = temp_cache("pocket");
    let mut worker = Worker::new(cache.clone(), "gen-features".into());
    let plan = feature_plan(
        [100.0, 60.0, 5.0],
        "feat:pocket",
        "pocket",
        "cut",
        json!({"size": [20.0, 10.0], "depth": 2.0, "at": [50.0, 30.0]}),
    );
    let part = build_part(&mut worker, plan);
    let base_volume = 100.0 * 60.0 * 5.0;
    let base_area = 2.0 * (100.0 * 60.0 + 100.0 * 5.0 + 60.0 * 5.0);
    let volume = base_volume - 20.0 * 10.0 * 2.0;
    let area = base_area + 2.0 * 2.0 * (20.0 + 10.0);
    assert_close(part["volume"].as_f64().unwrap(), volume, "pocket volume");
    assert_close(part["area"].as_f64().unwrap(), area, "pocket area");
    assert_face_area_sum(&part, area);
    assert_eq!(part["face_count"], 11);
    assert_eq!(part["edge_count"], 24);
    assert_eq!(part["features"]["feat:pocket/floor"], json!(["face:6"]));
    assert_eq!(
        part["features"]["feat:pocket/wall"],
        json!(["face:7", "face:8", "face:9", "face:10"])
    );
    assert_eq!(part["features"]["feat:pocket/top"], json!(["face:5"]));
    assert_eq!(part["features"]["feat:base/top"], json!(["face:5"]));
    assert_eq!(buffer_u32(&cache, &part, "face_types"), vec![0; 11]);
    assert_eq!(buffer_u32(&cache, &part, "edge_types"), vec![0; 24]);
    let floor = inspect_entity(&mut worker, "face:6");
    assert_eq!(floor["surface_type"], "PLANE");
    assert_eq!(floor["normal"], json!([0.0, 0.0, 1.0]));
    let x_wall = inspect_entity(&mut worker, "face:7");
    assert_eq!(x_wall["normal"], json!([1.0, 0.0, 0.0]));
    let y_wall = inspect_entity(&mut worker, "face:9");
    assert_eq!(y_wall["normal"], json!([0.0, 1.0, 0.0]));
    assert_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

fn assert_bounds(part: &Value, min: [f64; 3], max: [f64; 3], label: &str) {
    for (index, expected) in min.iter().enumerate() {
        let actual = part["bounds"]["min"][index].as_f64().unwrap();
        assert_close(actual, *expected, &format!("{label} min[{index}]"));
    }
    for (index, expected) in max.iter().enumerate() {
        let actual = part["bounds"]["max"][index].as_f64().unwrap();
        assert_close(actual, *expected, &format!("{label} max[{index}]"));
    }
}

#[test]
fn extrude_through_and_until_cuts_clear_box_exactly_and_are_watertight() {
    let cache = temp_cache("extrude-cuts");
    let mut worker = Worker::new(cache.clone(), "gen-features".into());
    let through = feature_plan(
        [40.0, 40.0, 20.0],
        "feat:slot",
        "extrude",
        "cut",
        json!({
            "profile": {"kind": "rectangle", "size": [10.0, 10.0]},
            "at": [20.0, 20.0, 20.0],
            "axis": "-z",
            "through": true
        }),
    );
    let part = build_part(&mut worker, through.clone());
    assert_close(part["volume"].as_f64().unwrap(), 30000.0, "through volume");
    assert_close(part["area"].as_f64().unwrap(), 7000.0, "through area");
    assert_face_area_sum(&part, 7000.0);
    assert_bounds(&part, [0.0, 0.0, 0.0], [40.0, 40.0, 20.0], "through");
    assert!(
        part["features"]["feat:slot/surface"]
            .as_array()
            .is_some_and(|faces| !faces.is_empty()),
        "cut faces carry feature roles: {part}"
    );
    assert!(
        part["features"]["feat:base/top"]
            .as_array()
            .is_some_and(|faces| !faces.is_empty()),
        "base roles survive the cut: {part}"
    );
    let fingerprint = part["geometry_fingerprint"]["sha256"].clone();
    let rebuilt = build_part(&mut worker, through);
    assert_eq!(
        rebuilt["geometry_fingerprint"]["sha256"], fingerprint,
        "through cut fingerprint is deterministic"
    );
    assert_watertight(&mut worker, &cache);

    let until = feature_plan(
        [40.0, 40.0, 20.0],
        "feat:pocket",
        "extrude",
        "cut",
        json!({
            "profile": {"kind": "rectangle", "size": [10.0, 10.0]},
            "at": [20.0, 20.0, 20.0],
            "axis": "-z",
            "until": "bottom"
        }),
    );
    let part = build_part(&mut worker, until);
    assert_close(part["volume"].as_f64().unwrap(), 30000.0, "until volume");
    assert_close(part["area"].as_f64().unwrap(), 7000.0, "until area");
    assert_face_area_sum(&part, 7000.0);
    assert_bounds(&part, [0.0, 0.0, 0.0], [40.0, 40.0, 20.0], "until");
    assert!(
        part["features"]["feat:pocket/surface"]
            .as_array()
            .is_some_and(|faces| !faces.is_empty()),
        "until cut faces carry feature roles: {part}"
    );
    assert_watertight(&mut worker, &cache);

    let circle = feature_plan(
        [40.0, 40.0, 20.0],
        "feat:bore",
        "extrude",
        "cut",
        json!({
            "profile": {"kind": "circle", "diameter": 10.0},
            "at": [20.0, 20.0, 20.0],
            "axis": "-z",
            "through": true
        }),
    );
    let part = build_part(&mut worker, circle);
    let expected_volume = 32000.0 - PI * 25.0 * 20.0;
    let expected_area = 6400.0 - 2.0 * PI * 25.0 + 2.0 * PI * 5.0 * 20.0;
    assert_close(
        part["volume"].as_f64().unwrap(),
        expected_volume,
        "circle through volume",
    );
    assert_close(
        part["area"].as_f64().unwrap(),
        expected_area,
        "circle through area",
    );
    assert_face_area_sum(&part, expected_area);
    assert_bounds(&part, [0.0, 0.0, 0.0], [40.0, 40.0, 20.0], "circle");
    assert_eq!(part["features"]["feat:bore/wall"], json!(["face:6"]));
    assert_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn transform_translate_mirror_rotate_exact_bounds_and_watertight_mesh() {
    let cache = temp_cache("transform");
    let mut worker = Worker::new(cache.clone(), "gen-features".into());

    let shifted_plan = feature_plan(
        [10.0, 10.0, 10.0],
        "feat:move",
        "transform",
        "add",
        json!({"translate": [20.0, 5.0, 0.0]}),
    );
    let shifted = build_part(&mut worker, shifted_plan.clone());
    assert_close(shifted["volume"].as_f64().unwrap(), 1000.0, "shifted volume");
    assert_bounds(
        &shifted,
        [20.0, 5.0, 0.0],
        [30.0, 15.0, 10.0],
        "shifted",
    );
    assert!(
        shifted["features"]["feat:base/top"]
            .as_array()
            .is_some_and(|faces| !faces.is_empty()),
        "transformed roles survive: {shifted}"
    );
    let shifted_fingerprint = shifted["geometry_fingerprint"]["sha256"].clone();
    let rebuilt = build_part(&mut worker, shifted_plan);
    assert_eq!(
        rebuilt["geometry_fingerprint"]["sha256"], shifted_fingerprint,
        "transform fingerprint is deterministic"
    );
    assert_watertight(&mut worker, &cache);

    let mirrored = build_part(
        &mut worker,
        feature_plan(
            [10.0, 10.0, 10.0],
            "feat:mirror",
            "transform",
            "add",
            json!({"mirror": "x", "about": [0.0, 0.0, 0.0]}),
        ),
    );
    assert_close(
        mirrored["volume"].as_f64().unwrap(),
        1000.0,
        "mirrored volume",
    );
    assert_bounds(&mirrored, [-10.0, 0.0, 0.0], [0.0, 10.0, 10.0], "mirrored");
    assert_ne!(
        mirrored["geometry_fingerprint"]["sha256"],
        shifted_fingerprint
    );
    assert_watertight(&mut worker, &cache);

    let rotated = build_part(
        &mut worker,
        feature_plan(
            [10.0, 4.0, 2.0],
            "feat:turn",
            "transform",
            "add",
            json!({"rotate": [0.0, 0.0, 90.0], "about": [0.0, 0.0, 0.0]}),
        ),
    );
    assert_close(rotated["volume"].as_f64().unwrap(), 80.0, "rotated volume");
    assert_bounds(&rotated, [-4.0, 0.0, 0.0], [0.0, 10.0, 2.0], "rotated");
    assert_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

fn m15_plan(features: Value) -> Value {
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
            "features": features,
            "references": [],
        }],
        "occurrences": [{"id": "occ:body", "name": "body", "part": "part:body"}],
        "outputs": [],
    })
}

#[test]
fn offset_box_expands_roles_and_watertight_mesh() {
    let cache = temp_cache("offset");
    let mut worker = Worker::new(cache.clone(), "gen-features".into());
    let plan = feature_plan(
        [10.0, 10.0, 10.0],
        "feat:offset",
        "offset",
        "add",
        json!({"distance": 1.0}),
    );
    let part = build_part(&mut worker, plan);
    let pi = std::f64::consts::PI;
    assert_close(
        part["volume"].as_f64().unwrap(),
        1600.0 + 30.0 * pi + 4.0 * pi / 3.0,
        "offset volume",
    );
    assert_eq!(part["bounds"]["min"], json!([-1.0, -1.0, -1.0]));
    assert_eq!(part["bounds"]["max"], json!([11.0, 11.0, 11.0]));
    assert_eq!(part["face_count"], 26);
    assert_eq!(
        part["features"]["feat:offset/surface"]
            .as_array()
            .unwrap()
            .len(),
        20
    );
    assert_eq!(part["features"]["feat:base/top"], json!(["face:5"]));
    assert_eq!(part["features"]["feat:base/x_min"], json!(["face:0"]));
    let face_types = buffer_u32(&cache, &part, "face_types");
    assert_eq!(face_types.iter().filter(|t| **t == 0).count(), 6);
    assert_eq!(face_types.iter().filter(|t| **t == 1).count(), 12);
    assert_eq!(face_types.iter().filter(|t| **t == 3).count(), 8);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn m15_o1_to_o5_exact_and_watertight() {
    let pi = std::f64::consts::PI;
    // O1: Box 40x30x20 d=+2
    {
        let cache = temp_cache("m15-o1");
        let mut worker = Worker::new(cache.clone(), "gen-features".into());
        let plan = feature_plan(
            [40.0, 30.0, 20.0],
            "feat:offset",
            "offset",
            "add",
            json!({"distance": 2.0}),
        );
        let part = build_part(&mut worker, plan);
        assert_close(
            part["volume"].as_f64().unwrap(),
            34400.0 + 360.0 * pi + 32.0 * pi / 3.0,
            "O1 volume",
        );
        let face_types = buffer_u32(&cache, &part, "face_types");
        assert_eq!(face_types.iter().filter(|t| **t == 0).count(), 6);
        assert_eq!(face_types.iter().filter(|t| **t == 1).count(), 12);
        assert_eq!(face_types.iter().filter(|t| **t == 3).count(), 8);
        let _ = std::fs::remove_dir_all(cache);
    }
    // O2: Box 40x30x20 d=-2
    {
        let cache = temp_cache("m15-o2");
        let mut worker = Worker::new(cache.clone(), "gen-features".into());
        let plan = feature_plan(
            [40.0, 30.0, 20.0],
            "feat:offset",
            "offset",
            "add",
            json!({"distance": -2.0}),
        );
        let part = build_part(&mut worker, plan);
        assert_close(part["volume"].as_f64().unwrap(), 14976.0, "O2 volume");
        assert_eq!(buffer_u32(&cache, &part, "face_types"), vec![0; 6]);
        assert_watertight(&mut worker, &cache);
        let _ = std::fs::remove_dir_all(cache);
    }
    // O3: Sphere R=10 d=+2 and d=-2
    for (label, d, expected_vol) in [
        ("O3+", 2.0, 2304.0 * pi),
        ("O3-", -2.0, 2048.0 * pi / 3.0),
    ] {
        let cache = temp_cache(label);
        let mut worker = Worker::new(cache.clone(), "gen-features".into());
        let plan = m15_plan(json!([
            {"id": "feat:base", "kind": "sphere", "operation": "add", "params": {"diameter": 20.0, "at": [0.0, 0.0, 0.0]}},
            {"id": "feat:offset", "kind": "offset", "operation": "add", "params": {"distance": d}}
        ]));
        let part = build_part(&mut worker, plan);
        assert_close(part["volume"].as_f64().unwrap(), expected_vol, label);
        assert_eq!(buffer_u32(&cache, &part, "face_types"), vec![3]);
        assert_watertight(&mut worker, &cache);
        let _ = std::fs::remove_dir_all(cache);
    }
    // O4: Cylinder R=10, H=20, d=+2
    {
        let cache = temp_cache("m15-o4");
        let mut worker = Worker::new(cache.clone(), "gen-features".into());
        let plan = m15_plan(json!([
            {"id": "feat:base", "kind": "cylinder", "operation": "add", "params": {"diameter": 20.0, "height": 20.0, "at": [0.0, 0.0, 0.0], "axis": "z"}},
            {"id": "feat:offset", "kind": "offset", "operation": "add", "params": {"distance": 2.0}}
        ]));
        let part = build_part(&mut worker, plan);
        assert_close(
            part["volume"].as_f64().unwrap(),
            3280.0 * pi + 40.0 * pi * pi + 32.0 * pi / 3.0,
            "O4 volume",
        );
        let face_types = buffer_u32(&cache, &part, "face_types");
        assert_eq!(face_types.iter().filter(|t| **t == 0).count(), 2);
        assert_eq!(face_types.iter().filter(|t| **t == 1).count(), 1);
        assert_eq!(face_types.iter().filter(|t| **t == 4).count(), 2);
        assert_watertight(&mut worker, &cache);
        let _ = std::fs::remove_dir_all(cache);
    }
    // O5: Extrude L-profile d=+1
    {
        let cache = temp_cache("m15-o5");
        let mut worker = Worker::new(cache.clone(), "gen-features".into());
        let plan = m15_plan(json!([
            {"id": "feat:extrude", "kind": "extrude", "operation": "add", "params": {"profile": {"kind": "polygon", "points": [[0, 0], [40, 0], [40, 5], [5, 5], [5, 40], [0, 40]]}, "height": 30}},
            {"id": "feat:offset", "kind": "offset", "operation": "add", "params": {"distance": 1.0}}
        ]));
        let part = build_part(&mut worker, plan);
        assert_close(
            part["volume"].as_f64().unwrap(),
            17088.0 + 40.0 * pi,
            "O5 volume",
        );
        let face_types = buffer_u32(&cache, &part, "face_types");
        assert_eq!(face_types.iter().filter(|t| **t == 0).count(), 8);
        assert_eq!(face_types.iter().filter(|t| **t == 1).count(), 5);
        assert_watertight(&mut worker, &cache);
        let _ = std::fs::remove_dir_all(cache);
    }
}

#[test]
fn m15_oe1_oe2_oe3_errors() {
    let cases = [
        (
            "OE1",
            json!([
                {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [40.0, 30.0, 20.0], "anchor": "corner"}},
                {"id": "feat:offset", "kind": "offset", "operation": "add", "params": {"distance": -10.0}}
            ]),
            "OFFSET_COLLAPSES",
        ),
        (
            "OE2",
            json!([
                {"id": "feat:base", "kind": "extrude", "operation": "add", "params": {"profile": {"kind": "polygon", "points": [[0, 0], [40, 0], [40, 13], [20, 13], [20, 17], [40, 17], [40, 30], [0, 30]]}, "height": 20.0}},
                {"id": "feat:offset", "kind": "offset", "operation": "add", "params": {"distance": 2.5}}
            ]),
            "OFFSET_SELF_INTERSECTION",
        ),
        (
            "OE3",
            json!([
                {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [40.0, 30.0, 20.0], "anchor": "corner"}},
                {"id": "feat:offset", "kind": "offset", "operation": "add", "params": {"distance": 0.0}}
            ]),
            "INVALID_PARAMETER",
        ),
    ];
    for (name, features, expected_code) in cases {
        let cache = temp_cache(name);
        let mut worker = Worker::new(cache.clone(), "gen-features".into());
        let plan = m15_plan(features);
        let response = request(&mut worker, "build", json!({"plan": plan, "generate_mesh": true}));
        assert_eq!(response["error"]["data"]["code"], expected_code, "{name}: {response}");
        assert_eq!(response["error"]["data"]["feature"], "feat:offset", "{name}: {response}");
        assert_eq!(response["error"]["data"]["param"], "distance", "{name}: {response}");
        let _ = std::fs::remove_dir_all(cache);
    }
}
