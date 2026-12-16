//! Rest-state plan-chunk evaluation tests for the analytic candidate shapes.
use cadpad_candidate_worker::Worker;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "cadpad-candidate-plan-{}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn request(worker: &mut Worker, method: &str, revision: &str, params: Value) -> Value {
    worker.handle_request(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-plan",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": revision,
        "method": method,
        "params": params,
    }))
}

fn box_part(id: &str, name: &str, size: [f64; 3]) -> Value {
    json!({
        "id": id,
        "name": name,
        "features": [{
            "id": format!("feat:{name}"),
            "kind": "box",
            "operation": "add",
            "params": {"size": size, "anchor": "corner"},
        }],
        "references": [],
    })
}

fn plan() -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": [
            box_part("part:a", "a", [10.0, 10.0, 10.0]),
            box_part("part:c", "c", [10.0, 10.0, 10.0]),
            box_part("part:d", "d", [10.0, 10.0, 10.0]),
            {
                "id": "part:b",
                "name": "b",
                "features": [{
                    "id": "feat:b",
                    "kind": "cylinder",
                    "operation": "add",
                    "params": {"diameter": 4.0, "height": 20.0, "at": [0.0, 0.0, 0.0], "axis": "z"},
                }],
                "references": [],
            },
        ],
        "occurrences": [
            {"id": "occ:a", "name": "a", "part": "part:a"},
            {"id": "occ:b", "name": "b", "part": "part:b", "position": [20.0, 0.0, 0.0]},
            {"id": "occ:c", "name": "c", "part": "part:c", "position": [10.0, 0.0, 0.0]},
            {"id": "occ:d", "name": "d", "part": "part:d", "position": [5.0, 0.0, 0.0]},
        ],
        "outputs": [],
    })
}

#[test]
fn candidate_evaluate_plan_chunk_rest_state_measures() {
    let mut worker = Worker::new(temp_cache(), "gen-plan".into());
    let built = request(
        &mut worker,
        "build",
        "rev-plan-1",
        json!({"plan": plan(), "generate_mesh": false}),
    );
    assert!(built.get("error").is_none(), "{built}");

    let reply = request(
        &mut worker,
        "evaluate_plan_chunk",
        "rev-plan-1",
        json!({
            "chunk_id": "c1",
            "states": [{
                "id": "s0",
                "measurements": [
                    {"id": "m_extent", "primitive": "extent", "a": ["a"], "axis": "x"},
                    {"id": "m_volume", "primitive": "volume", "a": ["a"]},
                    {"id": "m_area", "primitive": "area", "a": ["a"]},
                    {"id": "m_diameter", "primitive": "diameter",
                     "a": [{"part": "b", "feature": {"kind": "explicit", "name": "feat:b/side"}}]},
                    {"id": "m_radius", "primitive": "radius", "a": ["b"]},
                    {"id": "m_length", "primitive": "length", "a": ["b"]},
                    {"id": "m_valid", "primitive": "valid_solid_count", "a": ["a"]},
                    {"id": "m_gap", "primitive": "gap", "a": ["a"], "b": ["b"]},
                    {"id": "m_clear", "primitive": "clearance_along", "a": ["a"], "b": ["b"], "dirs": ["x"]},
                    {"id": "m_overlap", "primitive": "overlap_depth", "a": ["a"], "b": ["b"], "along": "x"},
                    {"id": "m_contact", "primitive": "contact_area", "a": ["a"], "b": ["b"]},
                    {"id": "m_outside", "primitive": "outside_volume", "a": ["a"], "env": ["b"]},
                    {"id": "m_diff", "primitive": "diameter_difference",
                     "a": [{"part": "b", "feature": {"kind": "explicit", "name": "feat:b/side"}}],
                     "b": ["b"]},
                    {"id": "m_profile", "primitive": "profile_size", "a": ["a"], "b": ["b"], "axis": "z"},
                    {"id": "m_axis", "primitive": "axis_offset", "a": ["b"], "b": ["b"]},
                    {"id": "m_touch_interference", "primitive": "interference", "a": ["a"], "b": ["c"]},
                    {"id": "m_touch_clearance", "primitive": "min_clearance", "a": ["a"], "b": ["c"]},
                    {"id": "m_touch_area", "primitive": "contact_area", "a": ["a"], "b": ["c"]},
                    {"id": "m_touch_overlap", "primitive": "overlap_depth", "a": ["a"], "b": ["c"], "along": "x"},
                    {"id": "m_touch_gap", "primitive": "gap", "a": ["a"], "b": ["c"]},
                    {"id": "m_interference", "primitive": "interference", "a": ["a"], "b": ["d"]},
                ],
            }],
        }),
    );
    assert_eq!(reply["result"]["format"], "requirements-eval-v1", "{reply}");
    assert_eq!(reply["result"]["status"], "complete", "{reply}");
    let measurements = reply["result"]["results"]["states"][0]["measurements"]
        .as_array()
        .unwrap();
    let item = |id: &str| measurements.iter().find(|item| item["id"] == id).unwrap();
    let measure = |id: &str| {
        let value = item(id);
        assert_eq!(value["status"], "ok", "{value}");
        value["value"].as_f64().unwrap()
    };
    assert!((measure("m_extent") - 10.0).abs() < 1e-6);
    assert!((measure("m_volume") - 1000.0).abs() < 1e-6);
    assert!((measure("m_area") - 600.0).abs() < 1e-6);
    assert!((measure("m_diameter") - 4.0).abs() < 1e-6);
    assert!((measure("m_radius") - 2.0).abs() < 1e-6);
    assert!((measure("m_length") - 20.0).abs() < 1e-6);
    assert!((measure("m_valid") - 1.0).abs() < 1e-6);
    assert!((measure("m_gap") - 8.0).abs() < 1e-6, "{}", item("m_gap"));
    assert!(
        (measure("m_clear") - 8.0).abs() < 1e-6,
        "{}",
        item("m_clear")
    );
    assert!(measure("m_overlap").abs() < 1e-6);
    assert!(measure("m_contact").abs() < 1e-6);
    assert!((measure("m_outside") - 1000.0).abs() < 1e-6);
    assert!(measure("m_diff").abs() < 1e-6);
    assert!(measure("m_profile").is_finite());
    assert!(measure("m_axis").abs() < 1e-6);
    assert!(measure("m_touch_interference").abs() < 1e-6);
    assert!(measure("m_touch_clearance").abs() < 1e-6);
    assert!(
        (measure("m_touch_area") - 100.0).abs() < 1e-6,
        "{}",
        item("m_touch_area")
    );
    assert!(measure("m_touch_overlap").abs() < 1e-6);
    assert!(measure("m_touch_gap").abs() < 1e-6);
    assert!(
        (measure("m_interference") - 500.0).abs() < 1e-6,
        "{}",
        item("m_interference")
    );
}

#[test]
fn candidate_evaluate_plan_chunk_holed_box_mount_features_and_thread_protrusion() {
    let mut worker = Worker::new(temp_cache(), "gen-plan".into());
    let plan = json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": [
            box_part("part:a", "a", [10.0, 10.0, 10.0]),
            {
                "id": "part:d",
                "name": "d",
                "features": [
                    {
                        "id": "feat:d_base",
                        "kind": "box",
                        "operation": "add",
                        "params": {"size": [20.0, 20.0, 5.0], "anchor": "corner"},
                    },
                    {
                        "id": "feat:d_hole",
                        "kind": "hole",
                        "operation": "cut",
                        "params": {
                            "diameter": 6.0,
                            "at": [10.0, 10.0],
                            "through": true,
                            "axis": "z",
                        },
                    },
                ],
                "references": [],
            },
            {
                "id": "part:e",
                "name": "e",
                "features": [{
                    "id": "feat:e",
                    "kind": "cylinder",
                    "operation": "add",
                    "params": {"diameter": 8.0, "height": 20.0},
                }],
                "references": [],
            },
        ],
        "occurrences": [
            {"id": "occ:a", "name": "a", "part": "part:a"},
            {"id": "occ:d", "name": "d", "part": "part:d", "position": [50.0, 0.0, 0.0]},
            {
                "id": "occ:e",
                "name": "e",
                "part": "part:e",
                "position": [0.0, 0.0, -5.0],
                "fastener": {
                    "kind": "bolt",
                    "size": "M4",
                    "length": 20.0,
                    "mates": ["occ:a"],
                },
            },
        ],
        "outputs": [],
    });
    let built = request(
        &mut worker,
        "build",
        "rev-plan-1",
        json!({"plan": plan, "generate_mesh": false}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let reply = request(
        &mut worker,
        "evaluate_plan_chunk",
        "rev-plan-1",
        json!({
            "chunk_id": "c1",
            "states": [{
                "id": "s0",
                "measurements": [
                    {
                        "id": "m_diameter",
                        "primitive": "diameter",
                        "a": [{"part": "d", "feature": {"kind": "explicit", "name": "feat:d_hole/wall"}}],
                    },
                    {
                        "id": "m_filtered",
                        "primitive": "diameter",
                        "a": [{"part": "e", "feature": {"kind": "explicit", "name": "feat:e/side"}}],
                    },
                    {"id": "m_mount", "primitive": "mount_features", "a": ["d"]},
                    {"id": "m_thread", "primitive": "thread_protrusion", "a": ["e"]},
                    {"id": "m_volume", "primitive": "volume", "a": ["d"]},
                ],
            }],
        }),
    );
    let result = &reply["result"];
    assert_eq!(result["status"], "complete", "{result}");
    let measurements = result["results"]["states"][0]["measurements"]
        .as_array()
        .unwrap();
    let item = |id: &str| measurements.iter().find(|item| item["id"] == id).unwrap();
    let measure = |id: &str| {
        let value = item(id);
        assert_eq!(value["status"], "ok", "{value}");
        value["value"].as_f64().unwrap()
    };
    assert!((measure("m_diameter") - 6.0).abs() < 1e-6);
    assert!((measure("m_filtered") - 8.0).abs() < 1e-6);
    assert!((measure("m_volume") - (2000.0 - 45.0 * std::f64::consts::PI)).abs() < 1e-6);
    assert!(
        (measure("m_thread") - 5.0).abs() < 1e-3,
        "{}",
        item("m_thread")
    );
    let mount = item("m_mount");
    assert_eq!(mount["status"], "ok", "{mount}");
    let features = &mount["features"];
    assert_eq!(features["boxes"].as_array().unwrap().len(), 1);
    assert_eq!(features["boxes"][0]["min"], json!([50.0, 0.0, 0.0]));
    assert_eq!(features["boxes"][0]["max"], json!([70.0, 20.0, 5.0]));
    let opening = features["faces"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|face| face["openings"].as_array().unwrap())
        .find(|opening| opening["kind"] == "circle")
        .expect("holed box exposes a circle opening");
    assert!((opening["r"].as_f64().unwrap() - 3.0).abs() < 1e-6);
    assert_eq!(measure("m_mount") as u64, 2);
}

#[test]
fn candidate_evaluate_plan_chunk_rejects_revision_and_unrest_state() {
    let mut worker = Worker::new(temp_cache(), "gen-plan".into());
    let built = request(
        &mut worker,
        "build",
        "rev-plan-1",
        json!({"plan": plan(), "generate_mesh": false}),
    );
    assert!(built.get("error").is_none(), "{built}");

    let mismatch = request(
        &mut worker,
        "evaluate_plan_chunk",
        "rev-other",
        json!({"chunk_id": "c1", "states": []}),
    );
    assert!(mismatch.get("error").is_some(), "{mismatch}");

    let reply = request(
        &mut worker,
        "evaluate_plan_chunk",
        "rev-plan-1",
        json!({
            "chunk_id": "c2",
            "states": [
                {
                    "id": "moving",
                    "moves": [{"op": "translate", "parts": ["a"], "vector": [1, 0, 0]}],
                    "measurements": []
                },
                {
                    "id": "rest",
                    "measurements": [
                        {"id": "m_known", "primitive": "diameter", "a": ["b"]},
                        {"id": "m_unsupported", "primitive": "not_a_primitive", "a": ["a"]}
                    ]
                }
            ],
        }),
    );
    let result = &reply["result"];
    assert_eq!(result["format"], "requirements-eval-v1");
    assert_eq!(result["status"], "complete");
    assert!(result["reason"].is_null());
    assert_eq!(result["results"]["states"][0]["status"], "error");
    assert_eq!(
        result["results"]["states"][0]["error"]["code"],
        "UNSUPPORTED_OPERATION"
    );
    let measurements = result["results"]["states"][1]["measurements"]
        .as_array()
        .unwrap();
    assert_eq!(measurements[0]["primitive"], "diameter");
    assert_eq!(measurements[0]["status"], "ok");
    assert!((measurements[0]["value"].as_f64().unwrap() - 4.0).abs() < 1e-6);
    assert_eq!(measurements[1]["status"], "error");
    assert_eq!(measurements[1]["reason"], "unsupported_primitive");
    assert_eq!(
        result["timings"]["measurements"].as_array().unwrap().len(),
        2
    );
    assert_eq!(result["cache"]["result_hits"], 0);
    assert_eq!(result["cache"]["result_misses"], 0);
}
