//! Cylinder primitives cut by one parallel through hole (coaxial or off-axis):
//! exact volume/area/bounds, semantic roles, wall inspection, watertight mesh
//! and structured rejection of outside/overlapping/blind holes.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-cylinder-hole-{label}-{}-{}-{}",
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
        "{label}: actual {actual} expected {expected}"
    );
}

fn request(worker: &mut Worker, method: &str, params: Value) -> Value {
    worker.handle_request(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-cylinder-hole",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-cylinder-hole-1",
        "method": method,
        "params": params,
    }))
}

fn cylinder_hole_plan(
    cylinder_diameter: f64,
    height: f64,
    hole_params: Value,
) -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": [{
            "id": "part:lug",
            "name": "lug",
            "key": "lug-key",
            "density_kg_m3": 0.0,
            "color": null,
            "features": [
                {
                    "id": "feat:body",
                    "kind": "cylinder",
                    "operation": "add",
                    "params": {"diameter": cylinder_diameter, "height": height, "at": [0.0, 0.0, 0.0]},
                    "suppressed": false,
                    "version": 1,
                },
                {
                    "id": "feat:hole",
                    "kind": "hole",
                    "operation": "cut",
                    "params": hole_params,
                    "suppressed": false,
                    "version": 1,
                },
            ],
            "references": [],
        }],
        "occurrences": [{"id": "occ:lug", "name": "lug", "part": "part:lug"}],
        "outputs": [],
    })
}

fn build(worker: &mut Worker, plan: Value) -> Value {
    let response = request(worker, "build", json!({"plan": plan, "generate_mesh": true}));
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["parts"][0].clone()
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

#[test]
fn off_axis_through_hole_on_cylinder_is_exact_and_watertight() {
    let cache = temp_cache("off-axis");
    let mut worker = Worker::new(cache.clone(), "gen-cylinder-hole".into());
    let part = build(
        &mut worker,
        cylinder_hole_plan(
            12.0,
            5.0,
            json!({"diameter": 3.0, "at": [4.0, 0.0, 0.0], "through": true}),
        ),
    );
    let big_r = 6.0;
    let small_r = 1.5;
    let height = 5.0;
    let expected_volume = PI * (big_r * big_r - small_r * small_r) * height;
    let expected_area = 2.0 * PI * big_r * height + 2.0 * PI * small_r * height
        + 2.0 * PI * (big_r * big_r - small_r * small_r);
    assert_close(part["volume"].as_f64().unwrap(), expected_volume, "volume");
    assert_close(part["area"].as_f64().unwrap(), expected_area, "area");
    let face_area_sum: f64 = part["face_areas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_f64().unwrap())
        .sum();
    assert_close(face_area_sum, expected_area, "face area sum");
    assert_eq!(part["bounds"]["min"], json!([-6.0, -6.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([6.0, 6.0, 5.0]));
    assert_eq!(part["solids"], 1);
    assert!(part["face_count"].as_u64().unwrap() > 0);
    assert_eq!(part["face_count"], 4);
    assert_eq!(part["edge_count"], 4);

    let features = part["features"].as_object().unwrap();
    for role in ["feat:body/side", "feat:body/top", "feat:body/bottom", "feat:hole/wall"] {
        assert_eq!(
            features
                .get(role)
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1),
            "role {role}: {features:?}"
        );
    }
    let wall = features["feat:hole/wall"][0].as_str().unwrap();
    let inspected = request(
        &mut worker,
        "inspect",
        json!({
            "entities": [{
                "revision": "rev-cylinder-hole-1",
                "instance_id": "lug",
                "entity_id": wall,
            }],
            "pose_version": 0,
        }),
    );
    assert!(inspected.get("error").is_none(), "{inspected}");
    let entity = &inspected["result"]["entities"][0];
    assert_eq!(entity["surface_type"], "CYLINDER", "{entity}");
    assert_close(entity["radius"].as_f64().unwrap(), small_r, "hole wall radius");
    assert!(
        entity["semantic_labels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|label| label == "feat:hole/wall"),
        "{entity}"
    );
    assert_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn coaxial_through_hole_on_cylinder_is_exact() {
    let cache = temp_cache("coaxial");
    let mut worker = Worker::new(cache.clone(), "gen-cylinder-hole".into());
    let part = build(
        &mut worker,
        cylinder_hole_plan(
            10.0,
            4.0,
            json!({"diameter": 4.0, "at": [0.0, 0.0, 0.0], "through": true}),
        ),
    );
    let expected_volume = PI * (25.0 - 4.0) * 4.0;
    let expected_area = 2.0 * PI * 5.0 * 4.0 + 2.0 * PI * 2.0 * 4.0 + 2.0 * PI * 21.0;
    assert_close(part["volume"].as_f64().unwrap(), expected_volume, "volume");
    assert_close(part["area"].as_f64().unwrap(), expected_area, "area");
    assert_eq!(part["features"]["feat:hole/wall"].as_array().unwrap().len(), 1);
    assert_eq!(part["features"]["feat:body/top"].as_array().unwrap().len(), 1);
    assert_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn cylinder_hole_outside_overlap_and_blind_without_depth_are_rejected() {
    let cache = temp_cache("errors");
    let mut worker = Worker::new(cache.clone(), "gen-cylinder-hole".into());
    let outside = request(
        &mut worker,
        "build",
        json!({
            "plan": cylinder_hole_plan(
                12.0,
                5.0,
                json!({"diameter": 3.0, "at": [5.0, 0.0, 0.0], "through": true}),
            ),
            "generate_mesh": false,
        }),
    );
    let error = &outside["error"];
    assert_eq!(error["data"]["code"], "INVALID_PARAMETER", "{outside}");
    assert_eq!(error["data"]["feature"], "feat:hole", "{outside}");
    assert_eq!(error["data"]["param"], "at", "{outside}");

    let tangent = request(
        &mut worker,
        "build",
        json!({
            "plan": cylinder_hole_plan(
                12.0,
                5.0,
                json!({"diameter": 3.0, "at": [4.5, 0.0, 0.0], "through": true}),
            ),
            "generate_mesh": false,
        }),
    );
    assert_eq!(tangent["error"]["data"]["code"], "INVALID_PARAMETER", "{tangent}");
    assert_eq!(tangent["error"]["data"]["feature"], "feat:hole", "{tangent}");

    let blind = request(
        &mut worker,
        "build",
        json!({
            "plan": cylinder_hole_plan(
                12.0,
                5.0,
                json!({"diameter": 3.0, "at": [4.0, 0.0, 0.0], "through": false}),
            ),
            "generate_mesh": false,
        }),
    );
    assert_eq!(blind["error"]["data"]["code"], "INVALID_PARAMETER", "{blind}");
    assert_eq!(blind["error"]["data"]["param"], "depth", "{blind}");
    assert_eq!(blind["error"]["data"]["feature"], "feat:hole", "{blind}");

    let wrong_axis = request(
        &mut worker,
        "build",
        json!({
            "plan": cylinder_hole_plan(
                12.0,
                5.0,
                json!({"diameter": 3.0, "at": [0.0, 0.0, 0.0], "axis": "x", "through": true}),
            ),
            "generate_mesh": false,
        }),
    );
    assert_eq!(
        wrong_axis["error"]["data"]["code"], "UNSUPPORTED_OPERATION",
        "{wrong_axis}"
    );
    assert_eq!(wrong_axis["error"]["data"]["feature"], "feat:hole", "{wrong_axis}");
    let _ = std::fs::remove_dir_all(cache);
}
