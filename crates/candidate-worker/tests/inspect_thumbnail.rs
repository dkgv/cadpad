//! Candidate worker inspect distance/interference and thumbnail protocol tests.
use cadpad_candidate_worker::Worker;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "cadpad-candidate-{label}-{}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn request(worker: &mut Worker, method: &str, params: Value) -> Value {
    worker.handle_request(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-inspect-thumbnail",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-inspect-thumbnail-1",
        "method": method,
        "params": params,
    }))
}

fn two_box_plan(b_position: [f64; 3]) -> Value {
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
                "id": "feat:box",
                "kind": "box",
                "operation": "add",
                "params": {"size": [10.0, 10.0, 10.0], "anchor": "corner"},
                "suppressed": false,
                "version": 1,
            }],
            "references": [],
        }],
        "occurrences": [
            {"id": "occ:a", "name": "a", "part": "part:body"},
            {"id": "occ:b", "name": "b", "part": "part:body", "position": b_position},
        ],
        "outputs": [],
    })
}

fn entity(instance_id: &str) -> Value {
    json!({
        "revision": "rev-inspect-thumbnail-1",
        "instance_id": instance_id,
        "entity_id": "part:0",
    })
}

fn decode_base64(encoded: &str) -> Vec<u8> {
    let value = |byte: u8| -> u8 {
        match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 0,
        }
    };
    let mut out = Vec::new();
    for chunk in encoded.as_bytes().chunks(4) {
        let a = value(chunk[0]);
        let b = value(chunk[1]);
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = value(chunk[2]);
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = value(chunk[3]);
                out.push((c << 6) | d);
            }
        }
    }
    out
}

#[test]
fn candidate_inspect_distance_and_interference_are_exact() {
    let cache = temp_cache("inspect-distance");
    let mut worker = Worker::new(cache.clone(), "gen-inspect-thumbnail".to_owned());

    let build = request(
        &mut worker,
        "build",
        json!({"plan": two_box_plan([30.0, 0.0, 0.0]), "generate_mesh": false}),
    );
    assert!(build.get("error").is_none(), "{build}");

    let reply = request(
        &mut worker,
        "inspect",
        json!({
            "query": "distance",
            "entities": [entity("a"), entity("b")],
            "pose_version": 0,
        }),
    );
    assert!(reply.get("error").is_none(), "{reply}");
    let result = &reply["result"];
    assert!(
        (result["distance"].as_f64().unwrap() - 20.0).abs() < 1e-6,
        "{result}"
    );
    assert_eq!(result["accuracy"], "exact");
    assert_eq!(result["units"], "mm");
    let points = result["points"].as_array().unwrap();
    assert_eq!(points.len(), 2, "{result}");
    assert!((points[0][0].as_f64().unwrap() - 10.0).abs() < 1e-6);
    assert!((points[1][0].as_f64().unwrap() - 30.0).abs() < 1e-6);

    let clear = request(
        &mut worker,
        "inspect",
        json!({
            "query": "interference",
            "entities": [entity("a"), entity("b")],
            "pose_version": 0,
        }),
    );
    assert!(clear.get("error").is_none(), "{clear}");
    assert_eq!(clear["result"]["interferes"], false);
    assert!(clear["result"]["overlap_volume"].as_f64().unwrap() < 1e-9);

    let build = request(
        &mut worker,
        "build",
        json!({"plan": two_box_plan([5.0, 0.0, 0.0]), "generate_mesh": false}),
    );
    assert!(build.get("error").is_none(), "{build}");
    let touching = request(
        &mut worker,
        "inspect",
        json!({
            "query": "distance",
            "entities": [entity("a"), entity("b")],
            "pose_version": 0,
        }),
    );
    let touching_distance = touching["result"]["distance"].as_f64().unwrap();
    assert!(
        touching_distance.abs() < 1e-9,
        "overlapping solids have zero distance: {touching}"
    );
    let clash = request(
        &mut worker,
        "inspect",
        json!({
            "query": "interference",
            "entities": [entity("a"), entity("b")],
            "pose_version": 0,
        }),
    );
    assert!(clash.get("error").is_none(), "{clash}");
    assert_eq!(clash["result"]["interferes"], true, "{clash}");
    assert!(
        (clash["result"]["overlap_volume"].as_f64().unwrap() - 500.0).abs() < 1e-6,
        "{clash}"
    );
}

#[test]
fn candidate_thumbnail_returns_binary_stl_for_all_or_one_part() {
    let cache = temp_cache("thumbnail");
    let mut worker = Worker::new(cache.clone(), "gen-inspect-thumbnail".to_owned());
    let build = request(
        &mut worker,
        "build",
        json!({"plan": two_box_plan([30.0, 0.0, 0.0]), "generate_mesh": false}),
    );
    assert!(build.get("error").is_none(), "{build}");

    let reply = request(&mut worker, "thumbnail", json!({}));
    assert!(reply.get("error").is_none(), "{reply}");
    let parts = reply["result"]["parts"].as_object().unwrap();
    let names: Vec<&str> = parts.keys().map(String::as_str).collect();
    assert_eq!(names, vec!["a", "b"]);
    for name in ["a", "b"] {
        let stl = decode_base64(parts[name].as_str().unwrap());
        assert!(stl.len() >= 84, "{name}: too short");
        assert_eq!((stl.len() - 84) % 50, 0, "{name}: invalid facet records");
        let triangles = u32::from_le_bytes(stl[80..84].try_into().unwrap());
        assert_eq!(triangles as usize, (stl.len() - 84) / 50, "{name}");
        assert!(triangles > 0, "{name}: no triangles");
    }

    let subset = request(&mut worker, "thumbnail", json!({"instance_id": "b"}));
    assert!(subset.get("error").is_none(), "{subset}");
    let subset_parts = subset["result"]["parts"].as_object().unwrap();
    assert_eq!(subset_parts.len(), 1);
    assert_eq!(subset_parts["b"], parts["b"]);
}

#[test]
fn candidate_interference_pairs_use_the_requested_poses() {
    let mut worker = Worker::new(temp_cache("pairs"), "gen-inspect-thumbnail".to_owned());
    let build = request(
        &mut worker,
        "build",
        json!({"plan": two_box_plan([30.0, 0.0, 0.0]), "generate_mesh": false}),
    );
    assert!(build.get("error").is_none(), "{build}");
    let mut check = |poses: Value| {
        let reply = request(
            &mut worker,
            "inspect",
            json!({"query": "interference", "pairs": [["a", "b"]], "poses": poses, "pose_version": 1}),
        );
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"]["pairs"][0].clone()
    };
    let still = check(json!({}));
    assert_eq!(still["interfering"], false, "{still}");
    assert!((still["distance_mm"].as_f64().unwrap() - 20.0).abs() < 1e-6);
    // b turned a quarter about z covers x -10..0, then moves 15 along x.
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let moved = check(json!({
        "b": {"position": [15.0, 0.0, 0.0], "quaternion": [0.0, 0.0, half, half]}
    }));
    assert_eq!(moved["interfering"], true, "{moved}");
    let volume = moved["intersection_volume_mm3"].as_f64().unwrap();
    assert!((volume - 500.0).abs() < 1e-3, "{moved}");
}
