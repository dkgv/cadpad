//! Multi-hole boxes and additive extrude pads on existing boxes.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-multi-{label}-{}-{}-{}",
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
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-multi",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-multi-1",
        "method": method,
        "params": params,
    });
    let response = worker.handle_request(&request);
    assert_eq!(response["jsonrpc"], "2.0");
    response
}

fn feature(id: &str, kind: &str, operation: &str, params: Value) -> Value {
    json!({
        "id": id,
        "kind": kind,
        "operation": operation,
        "params": params,
        "suppressed": false,
        "version": 1,
    })
}

fn plan(features: Vec<Value>, references: Vec<Value>) -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": [{
            "id": "part:body",
            "name": "body",
            "key": "body-key",
            "density_kg_m3": 2700.0,
            "color": null,
            "features": features,
            "references": references,
        }],
        "occurrences": [{"id": "occ:body", "name": "body", "part": "part:body"}],
        "outputs": [],
    })
}

fn build(worker: &mut Worker, features: Vec<Value>) -> Value {
    let response = request(
        worker,
        "build",
        json!({"plan": plan(features, Vec::new()), "generate_mesh": true}),
    );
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

fn inspect_entity(worker: &mut Worker, entity_id: &str) -> Value {
    let response = request(
        worker,
        "inspect",
        json!({"entities": [{
            "revision": "rev-multi-1",
            "instance_id": "body",
            "entity_id": entity_id,
        }], "pose_version": 0}),
    );
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["entities"][0].clone()
}

#[test]
fn multi_hole_box_roles_radii_mesh_and_step() {
    let cache = temp_cache("holes");
    let mut worker = Worker::new(cache.clone(), "gen-multi".into());
    let features = vec![
        feature(
            "feat:base",
            "box",
            "add",
            json!({"size": [100.0, 60.0, 5.0], "anchor": "corner"}),
        ),
        feature(
            "feat:hole",
            "hole",
            "cut",
            json!({"diameter": 10.0, "at": [20.0, 20.0]}),
        ),
        feature(
            "feat:hole2",
            "hole",
            "cut",
            json!({"diameter": 6.0, "at": [60.0, 20.0]}),
        ),
        feature(
            "feat:hole3",
            "hole",
            "cut",
            json!({"diameter": 4.0, "at": [40.0, 20.0]}),
        ),
    ];
    let part = build(&mut worker, features.clone());
    let base_volume = 100.0 * 60.0 * 5.0;
    let removed_volume = PI * (25.0 + 9.0 + 4.0) * 5.0;
    assert_close(
        part["volume"].as_f64().unwrap(),
        base_volume - removed_volume,
        "multi-hole volume",
    );
    let base_area = 2.0 * (100.0 * 60.0 + 100.0 * 5.0 + 60.0 * 5.0);
    let area = base_area - 2.0 * PI * (25.0 + 9.0 + 4.0) + 2.0 * PI * (5.0 + 3.0 + 2.0) * 5.0;
    assert_close(part["area"].as_f64().unwrap(), area, "multi-hole area");
    assert_eq!(part["face_count"], 9);
    assert_eq!(part["features"]["feat:base/top"], json!(["face:1"]));
    assert_eq!(part["features"]["feat:base/bottom"], json!(["face:0"]));
    assert_eq!(part["features"]["feat:hole/wall"].as_array().unwrap().len(), 1);
    assert_eq!(
        part["features"]["feat:hole2/wall"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        part["features"]["feat:hole3/wall"].as_array().unwrap().len(),
        1
    );
    assert_ne!(
        part["features"]["feat:hole/wall"],
        part["features"]["feat:hole2/wall"]
    );
    assert_ne!(
        part["features"]["feat:hole/wall"],
        part["features"]["feat:hole3/wall"]
    );
    for (role, radius) in [
        ("feat:hole/wall", 5.0),
        ("feat:hole2/wall", 3.0),
        ("feat:hole3/wall", 2.0),
    ] {
        let id = part["features"][role][0].as_str().unwrap();
        let entity = inspect_entity(&mut worker, id);
        assert_eq!(entity["surface_type"], "CYLINDER", "{entity}");
        assert!((entity["radius"].as_f64().unwrap() - radius).abs() < 1e-9);
        assert!(
            entity["semantic_labels"]
                .as_array()
                .unwrap()
                .iter()
                .any(|label| label == role),
            "missing role {role}: {entity}"
        );
    }
    assert_watertight(&mut worker, &cache);
    let step = request(
        &mut worker,
        "export",
        json!({"format": "STEP", "pose_version": 0}),
    );
    assert!(step.get("error").is_none(), "{step}");
    let text =
        std::fs::read_to_string(cache.join(step["result"]["handle"].as_str().unwrap())).unwrap();
    assert_eq!(text.matches("CYLINDRICAL_SURFACE").count(), 3, "{text}");
    assert_eq!(text.matches("MANIFOLD_SOLID_BREP").count(), 1, "{text}");

    // A different feature order keeps roles bound to their feature ids.
    let reordered = vec![
        features[0].clone(),
        features[3].clone(),
        features[1].clone(),
        features[2].clone(),
    ];
    let part = build(&mut worker, reordered);
    for (role, radius) in [
        ("feat:hole/wall", 5.0),
        ("feat:hole2/wall", 3.0),
        ("feat:hole3/wall", 2.0),
    ] {
        let id = part["features"][role][0].as_str().unwrap();
        let entity = inspect_entity(&mut worker, id);
        assert!((entity["radius"].as_f64().unwrap() - radius).abs() < 1e-9);
    }
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn additive_extrude_pad_on_box_publishes_consistent_compound() {
    let cache = temp_cache("pad");
    let mut worker = Worker::new(cache.clone(), "gen-multi".into());
    let features = vec![
        feature(
            "feat:base",
            "box",
            "add",
            json!({"size": [10.0, 10.0, 2.0]}),
        ),
        feature(
            "feat:micro",
            "extrude",
            "add",
            json!({
                "at": [5.0, 5.0, 2.0],
                "profile": {"kind": "rectangle", "size": [0.01, 0.01]},
                "height": 0.05,
            }),
        ),
    ];
    let part = build(&mut worker, features);
    let pad_volume = 0.01 * 0.01 * 0.05;
    assert_close(
        part["volume"].as_f64().unwrap(),
        200.0 + pad_volume,
        "compound volume",
    );
    let pad_area = 2.0 * 0.0001 + 4.0 * (0.01 * 0.05);
    assert_close(
        part["area"].as_f64().unwrap(),
        280.0 + pad_area,
        "compound area",
    );
    assert_eq!(part["bounds"]["max"], json!([10.0, 10.0, 2.05]));
    assert_eq!(part["solids"], 2);
    let face_count = part["face_count"].as_u64().unwrap() as usize;
    assert_eq!(face_count, 12);
    assert_eq!(part["face_perimeters"].as_array().unwrap().len(), face_count);
    assert_eq!(
        part["face_curved_perimeters"].as_array().unwrap().len(),
        face_count
    );
    let area_sum: f64 = part["face_areas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_f64().unwrap())
        .sum();
    assert_close(area_sum, part["area"].as_f64().unwrap(), "face area sum");
    assert_watertight(&mut worker, &cache);
    let step = request(
        &mut worker,
        "export",
        json!({"format": "STEP", "pose_version": 0}),
    );
    assert!(step.get("error").is_none(), "{step}");
    let text =
        std::fs::read_to_string(cache.join(step["result"]["handle"].as_str().unwrap())).unwrap();
    assert_eq!(text.matches("MANIFOLD_SOLID_BREP").count(), 2, "{text}");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn split_top_reference_expected_one_is_ambiguous() {
    let cache = temp_cache("split");
    let mut worker = Worker::new(cache.clone(), "gen-multi".into());
    let features = vec![
        feature(
            "feat:base",
            "box",
            "add",
            json!({"size": [20.0, 10.0, 5.0], "anchor": "corner"}),
        ),
        feature(
            "feat:cut",
            "box",
            "split",
            json!({"size": [10.0, 10.0, 5.0], "at": [10.0, 0.0, 0.0], "anchor": "corner"}),
        ),
    ];
    let references = vec![json!({
        "id": "ref:top",
        "feature": "feat:base",
        "role": "top",
        "expected": "one",
    })];
    let response = request(
        &mut worker,
        "build",
        json!({"plan": plan(features, references), "generate_mesh": false}),
    );
    assert_eq!(
        response["error"]["data"]["code"], "REFERENCE_UNRESOLVED",
        "{response}"
    );
    let message = response["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("expected one entity, found 2"), "{message}");
    let _ = std::fs::remove_dir_all(cache);
}
