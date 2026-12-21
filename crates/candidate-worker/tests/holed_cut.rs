//! Axis-aligned box cuts on a holed box: removing the hole, disjoint cuts,
//! explicit partial-overlap failures and missing-role reference failures.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-holed-cut-{label}-{}-{}-{}",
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
    request_at(worker, method, params, "rev-holed-cut-1")
}

fn request_at(worker: &mut Worker, method: &str, params: Value, revision: &str) -> Value {
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-holed-cut",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": revision,
        "method": method,
        "params": params,
    });
    let response = worker.handle_request(&request);
    assert_eq!(response["jsonrpc"], "2.0");
    response
}

fn plan(cut_size: [f64; 3], cut_at: [f64; 3], references: Vec<Value>) -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": [{
            "id": "part:plate",
            "name": "plate",
            "key": "plate-key",
            "density_kg_m3": 2700.0,
            "color": null,
            "features": [
                {"id": "feat:base", "kind": "box", "operation": "add",
                 "params": {"size": [20.0, 20.0, 5.0], "anchor": "corner"},
                 "suppressed": false, "version": 1},
                {"id": "feat:hole", "kind": "hole", "operation": "cut",
                 "params": {"diameter": 4.0, "at": [10.0, 10.0]},
                 "suppressed": false, "version": 1},
                {"id": "feat:clear", "kind": "box", "operation": "cut",
                 "params": {"size": cut_size, "at": cut_at, "anchor": "corner"},
                 "suppressed": false, "version": 1}
            ],
            "references": references,
        }],
        "occurrences": [{"id": "occ:plate", "name": "plate", "part": "part:plate"}],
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

fn face_area_sum(part: &Value) -> f64 {
    part["face_areas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_f64().unwrap())
        .sum()
}

#[test]
fn box_cut_removing_the_cylinder_publishes_a_square_hole_and_no_hole_role() {
    let cache = temp_cache("removed");
    let mut worker = Worker::new(cache.clone(), "gen-holed-cut".into());
    let part = build(
        &mut worker,
        plan([4.0, 4.0, 5.0], [8.0, 8.0, 0.0], Vec::new()),
    );
    assert_close(part["volume"].as_f64().unwrap(), 1920.0, "volume");
    assert_close(part["area"].as_f64().unwrap(), 1248.0, "area");
    assert_close(face_area_sum(&part), 1248.0, "face area sum");
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([20.0, 20.0, 5.0]));
    assert_eq!(part["solids"], 1);
    let features = part["features"].as_object().unwrap();
    assert!(!features.contains_key("feat:hole/wall"), "{features:?}");
    assert!(!features.contains_key("feat:hole/top"), "{features:?}");
    assert!(!features.contains_key("feat:hole/bottom"), "{features:?}");
    for role in [
        "feat:base/x_min",
        "feat:base/x_max",
        "feat:base/y_min",
        "feat:base/y_max",
        "feat:base/top",
        "feat:base/bottom",
        "top",
        "bottom",
        "feat:clear/surface",
    ] {
        assert!(
            features
                .get(role)
                .and_then(Value::as_array)
                .is_some_and(|items| !items.is_empty()),
            "missing role {role}: {features:?}"
        );
    }
    assert_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn box_cut_disjoint_from_the_cylinder_keeps_the_hole_exactly() {
    let cache = temp_cache("disjoint");
    let mut worker = Worker::new(cache.clone(), "gen-holed-cut".into());
    let corner = build(
        &mut worker,
        plan([3.0, 3.0, 5.0], [0.0, 0.0, 0.0], Vec::new()),
    );
    let expected_volume = 2000.0 - PI * 4.0 * 5.0 - 45.0;
    assert_close(
        corner["volume"].as_f64().unwrap(),
        expected_volume,
        "corner notch volume",
    );
    let expected_area = 1200.0 + 2.0 * PI * 2.0 * 5.0 - 2.0 * PI * 2.0 * 2.0 - 18.0;
    assert_close(
        corner["area"].as_f64().unwrap(),
        expected_area,
        "corner notch area",
    );
    assert_close(
        face_area_sum(&corner),
        expected_area,
        "corner notch face area sum",
    );
    assert_eq!(
        corner["features"]["feat:hole/wall"].as_array().unwrap().len(),
        1
    );
    assert!(
        !corner["features"]["feat:clear/surface"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(corner["features"]["feat:base/top"].as_array().unwrap().len(), 1);
    assert_eq!(
        corner["features"]["feat:base/bottom"].as_array().unwrap().len(),
        1
    );
    assert_watertight(&mut worker, &cache);

    let interior = build(
        &mut worker,
        plan([2.0, 2.0, 5.0], [3.0, 3.0, 0.0], Vec::new()),
    );
    let expected_interior = 2000.0 - PI * 4.0 * 5.0 - 20.0;
    assert_close(
        interior["volume"].as_f64().unwrap(),
        expected_interior,
        "interior cutout volume",
    );
    let expected_interior_area =
        1200.0 + 2.0 * PI * 2.0 * 5.0 - 2.0 * PI * 2.0 * 2.0 - 2.0 * 4.0 + 4.0 * 2.0 * 5.0;
    assert_close(
        interior["area"].as_f64().unwrap(),
        expected_interior_area,
        "interior cutout area",
    );
    assert_close(
        face_area_sum(&interior),
        expected_interior_area,
        "interior cutout face area sum",
    );
    assert_eq!(
        interior["features"]["feat:hole/wall"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        !interior["features"]["feat:clear/surface"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn box_cut_partially_overlapping_the_cylinder_builds_exactly() {
    let cache = temp_cache("partial");
    let mut worker = Worker::new(cache.clone(), "gen-holed-cut".into());
    // The cut's y walls are tangent to the hole and its caps are flush with
    // the plate faces carrying the hole's rim.
    let part = build(&mut worker, plan([4.0, 4.0, 5.0], [9.0, 8.0, 0.0], Vec::new()));
    let disk_right = std::f64::consts::PI * 4.0 - (4.0 * 0.5_f64.acos() - 3.0_f64.sqrt());
    let expected = 20.0 * 20.0 * 5.0 - std::f64::consts::PI * 4.0 * 5.0 - (16.0 - disk_right) * 5.0;
    assert_close(part["volume"].as_f64().unwrap(), expected, "partial cut volume");
    assert_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn missing_removed_wall_reference_fails_after_geometry_and_keeps_the_last_model() {
    let cache = temp_cache("reference");
    let mut worker = Worker::new(cache.clone(), "gen-holed-cut".into());
    let good = build(
        &mut worker,
        plan([4.0, 4.0, 5.0], [8.0, 8.0, 0.0], Vec::new()),
    );
    assert_close(good["volume"].as_f64().unwrap(), 1920.0, "good volume");

    let failing_plan = plan(
        [4.0, 4.0, 5.0],
        [8.0, 8.0, 0.0],
        vec![json!({
            "id": "ref:wall",
            "feature": "feat:hole",
            "role": "wall",
            "expected": "one"
        })],
    );
    let response = request_at(
        &mut worker,
        "build",
        json!({"plan": failing_plan, "generate_mesh": false}),
        "rev-holed-cut-2",
    );
    assert_eq!(
        response["error"]["data"]["code"], "REFERENCE_UNRESOLVED",
        "{response}"
    );
    assert_eq!(response["error"]["data"]["feature"], Value::Null);
    let message = response["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("ref:wall"), "{message}");

    // The failed build did not replace the previously published model.
    let inspected = request(
        &mut worker,
        "inspect",
        json!({"entities": [{
            "revision": "rev-holed-cut-1",
            "instance_id": "plate",
            "entity_id": "part:0",
        }], "pose_version": 0}),
    );
    assert!(inspected.get("error").is_none(), "{inspected}");
    assert_close(
        inspected["result"]["entities"][0]["volume"]
            .as_f64()
            .unwrap(),
        1920.0,
        "kept volume",
    );
    let resolved = request(
        &mut worker,
        "resolve_features",
        json!({"references": [{
            "part": "plate",
            "feature": "feat:hole",
            "role": "wall",
            "expected": "one",
        }]}),
    );
    assert_eq!(
        resolved["result"]["references"][0]["status"], "missing",
        "{resolved}"
    );
    let _ = std::fs::remove_dir_all(cache);
}
