//! Pattern feature: linear fusing and path compound copies on box seeds.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let id = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!(
        "cadpad-candidate-patterns-{label}-{}-{id}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

fn request(worker: &mut Worker, method: &str, params: Value) -> Value {
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-patterns",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-patterns",
        "method": method,
        "params": params,
    });
    let response = worker.handle_request(&request);
    assert_eq!(response["jsonrpc"], "2.0");
    response
}

fn pattern_plan(params: Value) -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": [{
            "id": "part:body",
            "name": "body",
            "features": [
                {
                    "id": "feat:seed",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [10, 10, 10], "anchor": "corner"},
                    "suppressed": false,
                    "version": 1,
                },
                {
                    "id": "feat:pattern",
                    "kind": "pattern",
                    "operation": "add",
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

fn build_pattern(label: &str, params: Value) -> (PathBuf, Value) {
    let cache = temp_cache(label);
    let mut worker = Worker::new(cache.clone(), "gen-patterns".into());
    let built = request(
        &mut worker,
        "build",
        json!({"plan": pattern_plan(params), "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{label}: {built}");
    let part = built["result"]["parts"][0].clone();
    let exported = request(&mut worker, "export", json!({"format": "STL"}));
    assert!(exported.get("error").is_none(), "{label}: {exported}");
    let handle = exported["result"]["handle"].as_str().unwrap();
    let bytes = std::fs::read(cache.join(handle)).unwrap();
    let check = stl_watertight_check(&bytes).unwrap_or_else(|| panic!("{label}: STL parse"));
    assert!(check.is_watertight(), "{label}: STL not watertight: {check:?}");
    (cache, part)
}

#[test]
fn candidate_linear_pattern_fuses_overlapping_boxes_exactly() {
    let params = json!({"kind": "linear", "count": 3, "step": [8, 0, 0]});
    let (cache, part) = build_pattern("linear", params.clone());
    let volume = part["volume"].as_f64().unwrap();
    assert!((volume - 2600.0).abs() < 1e-3 * 2600.0, "{part}");
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([26.0, 10.0, 10.0]));
    assert_eq!(part["solids"], 1);
    assert_eq!(part["topology"]["loose_edges"], 0);
    assert!(!part["features"]["feat:seed/top"].as_array().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(cache);

    let (cache, rebuilt) = build_pattern("linear-rebuilt", params);
    assert_eq!(
        rebuilt["geometry_fingerprint"]["sha256"],
        part["geometry_fingerprint"]["sha256"],
        "linear pattern fingerprint is deterministic"
    );
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_path_pattern_places_disjoint_boxes_as_compound() {
    let params = json!({
        "kind": "path",
        "count": 3,
        "path": {"kind": "line", "start": [0, 0, 0], "end": [40, 0, 0]}
    });
    let (cache, part) = build_pattern("path", params.clone());
    let volume = part["volume"].as_f64().unwrap();
    assert!((volume - 3000.0).abs() < 1e-3 * 3000.0, "{part}");
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([50.0, 10.0, 10.0]));
    assert_eq!(part["solids"], 3);
    assert_eq!(part["topology"]["loose_edges"], 0);
    let _ = std::fs::remove_dir_all(cache);

    let (cache, rebuilt) = build_pattern("path-rebuilt", params);
    assert_eq!(
        rebuilt["geometry_fingerprint"]["sha256"],
        part["geometry_fingerprint"]["sha256"],
        "path pattern fingerprint is deterministic"
    );
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_pattern_reports_unsupported_kinds_and_invalid_counts() {
    let cache = temp_cache("errors");
    let mut worker = Worker::new(cache.clone(), "gen-patterns".into());
    let circular = request(
        &mut worker,
        "build",
        json!({
            "plan": pattern_plan(json!({
                "kind": "circular", "count": 4, "center": [0, 0, 0], "axis": "z"
            })),
            "generate_mesh": false,
        }),
    );
    assert_eq!(
        circular["error"]["data"]["code"],
        "UNSUPPORTED_OPERATION",
        "{circular}"
    );
    assert_eq!(circular["error"]["data"]["feature"], "feat:pattern", "{circular}");
    let bad_count = request(
        &mut worker,
        "build",
        json!({
            "plan": pattern_plan(json!({"kind": "linear", "count": 1, "step": [8, 0, 0]})),
            "generate_mesh": false,
        }),
    );
    assert_eq!(
        bad_count["error"]["data"]["code"],
        "INVALID_PARAMETER",
        "{bad_count}"
    );
    let bad_step = request(
        &mut worker,
        "build",
        json!({
            "plan": pattern_plan(json!({"kind": "linear", "count": 3, "step": [0, 0, 0]})),
            "generate_mesh": false,
        }),
    );
    assert_eq!(
        bad_step["error"]["data"]["code"],
        "INVALID_PARAMETER",
        "{bad_step}"
    );
    let _ = std::fs::remove_dir_all(cache);
}
