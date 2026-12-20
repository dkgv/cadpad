use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let id = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!(
        "cadpad-candidate-sweep-loft-{label}-{}-{id}",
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
        "worker_generation": "gen-sweep-loft",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-sweep-loft",
        "method": method,
        "params": params,
    });
    let response = worker.handle_request(&request);
    assert_eq!(response["jsonrpc"], "2.0");
    response
}

fn single_part_plan(feature_id: &str, kind: &str, params: Value) -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": [{
            "id": "part:body",
            "name": "body",
            "features": [{
                "id": feature_id,
                "kind": kind,
                "operation": "add",
                "params": params,
                "suppressed": false,
                "version": 1,
            }],
        }],
        "occurrences": [{"id": "occ:body", "name": "body", "part": "part:body"}],
        "outputs": [],
    })
}

fn build_single(
    label: &str,
    feature_id: &str,
    kind: &str,
    params: Value,
) -> (PathBuf, Value) {
    let cache = temp_cache(label);
    let mut worker = Worker::new(cache.clone(), "gen-sweep-loft".into());
    let built = request(
        &mut worker,
        "build",
        json!({"plan": single_part_plan(feature_id, kind, params), "generate_mesh": true}),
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

fn close(actual: f64, expected: f64, label: &str) {
    assert!(
        (actual - expected).abs() <= 1.0e-6 * expected.abs().max(1.0),
        "{label}: actual {actual} expected {expected}"
    );
}

#[test]
fn candidate_sweep_straight_and_elbow_polyline() {
    let (cache, tube) = build_single(
        "tube",
        "feat:sweep",
        "sweep",
        json!({
            "profile": {"kind": "circle", "diameter": 10},
            "path": [[0, 0, 0], [0, 0, 40]]
        }),
    );
    let expected_volume = PI * 25.0 * 40.0;
    close(tube["volume"].as_f64().unwrap(), expected_volume, "tube volume");
    let expected_area = 2.0 * PI * 25.0 + 2.0 * PI * 5.0 * 40.0;
    close(tube["area"].as_f64().unwrap(), expected_area, "tube area");
    assert_eq!(tube["bounds"]["min"], json!([-5.0, -5.0, 0.0]));
    assert_eq!(tube["bounds"]["max"], json!([5.0, 5.0, 40.0]));
    assert_eq!(tube["face_count"], 3);
    assert_eq!(tube["edge_count"], 2);
    assert!(!tube["features"]["feat:sweep/side"].as_array().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(cache);

    let (cache, elbow) = build_single(
        "elbow",
        "feat:elbow",
        "sweep",
        json!({
            "profile": {"kind": "circle", "diameter": 6},
            "path": [[0, 0, 0], [0, 0, 15], [15, 0, 15]]
        }),
    );
    assert!(elbow["volume"].as_f64().unwrap() > 0.0, "{elbow}");
    let bounds = &elbow["bounds"];
    assert!(bounds["max"][0].as_f64().unwrap() > 14.0, "{bounds}");
    assert!(bounds["max"][2].as_f64().unwrap() > 14.0, "{bounds}");
    assert!(bounds["min"][2].as_f64().unwrap() <= 0.0, "{bounds}");
    assert!(!elbow["features"]["feat:elbow/side"].as_array().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_sweep_accepts_frame_twist_and_reverse_parameters() {
    for (label, extra) in [
        ("fixed", json!({"frame": "fixed"})),
        ("radial", json!({"frame": "radial"})),
        ("twist", json!({"frame": "auto", "twist": 90})),
        ("reverse", json!({"frame": "auto", "reverse": true})),
    ] {
        let (cache, part) = build_single(
            label,
            "feat:sweep",
            "sweep",
            json!({
                "profile": {"kind": "circle", "diameter": 10},
                "path": [[0, 0, 0], [0, 0, 30]],
                "frame": extra["frame"],
                "twist": extra.get("twist").and_then(Value::as_f64).unwrap_or(0.0),
                "reverse": extra.get("reverse").and_then(Value::as_bool).unwrap_or(false),
            }),
        );
        let expected = PI * 25.0 * 30.0;
        close(part["volume"].as_f64().unwrap(), expected, label);
        let _ = std::fs::remove_dir_all(cache);
    }
}

#[test]
fn candidate_loft_circular_sections_exact_frustum_and_multi_section() {
    let (cache, frustum) = build_single(
        "frustum",
        "feat:loft",
        "loft",
        json!({
            "sections": [
                {"profile": {"kind": "circle", "diameter": 20}, "at": [0, 0, 0]},
                {"profile": {"kind": "circle", "diameter": 10}, "at": [0, 0, 40]}
            ]
        }),
    );
    let expected_volume = PI / 3.0 * 40.0 * (100.0 + 50.0 + 25.0);
    close(frustum["volume"].as_f64().unwrap(), expected_volume, "frustum volume");
    let expected_area = PI * 15.0 * (40.0_f64.powi(2) + 5.0_f64.powi(2)).sqrt()
        + PI * 100.0
        + PI * 25.0;
    close(frustum["area"].as_f64().unwrap(), expected_area, "frustum area");
    assert_eq!(frustum["bounds"]["min"], json!([-10.0, -10.0, 0.0]));
    assert_eq!(frustum["bounds"]["max"], json!([10.0, 10.0, 40.0]));
    assert_eq!(frustum["face_count"], 3);
    assert_eq!(frustum["edge_count"], 2);
    assert_eq!(frustum["features"]["feat:loft/start"], json!(["face:0"]));
    assert_eq!(frustum["features"]["feat:loft/end"], json!(["face:1"]));
    assert_eq!(frustum["features"]["feat:loft/side"], json!(["face:2"]));
    let _ = std::fs::remove_dir_all(cache);

    let (cache, stacked) = build_single(
        "stacked",
        "feat:loft",
        "loft",
        json!({
            "sections": [
                {"profile": {"kind": "circle", "diameter": 20}, "at": [0, 0, 0]},
                {"profile": {"kind": "circle", "diameter": 16}, "at": [0, 0, 20]},
                {"profile": {"kind": "circle", "diameter": 10}, "at": [0, 0, 40]}
            ]
        }),
    );
    let expected_stacked = PI / 3.0 * 20.0 * (100.0 + 80.0 + 64.0)
        + PI / 3.0 * 20.0 * (64.0 + 40.0 + 25.0);
    close(stacked["volume"].as_f64().unwrap(), expected_stacked, "stacked volume");
    assert_eq!(stacked["face_count"], 4);
    assert_eq!(stacked["features"]["feat:loft/side"].as_array().unwrap().len(), 2);
    assert_eq!(stacked["bounds"]["min"], json!([-10.0, -10.0, 0.0]));
    assert_eq!(stacked["bounds"]["max"], json!([10.0, 10.0, 40.0]));
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_loft_rectangular_sections_twist_scale_correspondence_and_guide() {
    let params = json!({
        "sections": [
            {"profile": {"kind": "rectangle", "size": [12, 4]}, "at": [0, 0, 0], "rotation": 0, "alignment": "center"},
            {"profile": {"kind": "rectangle", "size": [9, 3]}, "at": [0, 0, 10], "rotation": 30, "alignment": "center"},
            {"profile": {"kind": "rectangle", "size": [6, 2]}, "at": [0, 0, 20], "rotation": 60, "scale": 1.0, "alignment": "center"}
        ]
    });
    let (cache, twisted) = build_single("rect-twist", "feat:loft", "loft", params.clone());
    let twisted_volume = twisted["volume"].as_f64().unwrap();
    assert!(twisted_volume > 0.0, "{twisted}");
    assert_eq!(twisted["topology"]["loose_edges"], 0, "{twisted}");
    assert!(twisted["bounds"]["min"][2].as_f64().unwrap().abs() < 1e-6, "{twisted}");
    assert!((twisted["bounds"]["max"][2].as_f64().unwrap() - 20.0).abs() < 1e-6, "{twisted}");
    assert_eq!(twisted["features"]["feat:loft/start"], json!(["face:0"]));
    assert_eq!(twisted["features"]["feat:loft/end"], json!(["face:1"]));
    assert!(twisted["features"]["feat:loft/side"].as_array().unwrap().len() >= 2);
    let _ = std::fs::remove_dir_all(cache);

    let (cache, rebuilt) = build_single("rect-twist-rebuilt", "feat:loft", "loft", params);
    assert_eq!(
        rebuilt["geometry_fingerprint"]["sha256"],
        twisted["geometry_fingerprint"]["sha256"],
        "rectangular loft fingerprint is deterministic"
    );
    let _ = std::fs::remove_dir_all(cache);

    let guided_params = json!({
        "sections": [
            {"profile": {"kind": "rectangle", "size": [8, 4]}, "at": [0, 0, 0], "alignment": "center"},
            {"profile": {"kind": "rectangle", "size": [8, 4]}, "at": [5, 0, 20], "alignment": "center"}
        ],
        "guide": {"kind": "polyline", "points": [[0, 0, 0], [4, 0, 10], [5, 0, 20]]},
        "guide_steps": 4
    });
    let (cache, guided) = build_single("guided-rect", "feat:loft", "loft", guided_params);
    assert!(guided["volume"].as_f64().unwrap() > 0.0, "{guided}");
    assert_eq!(guided["topology"]["loose_edges"], 0, "{guided}");
    assert!(guided["bounds"]["min"][2].as_f64().unwrap().abs() < 1e-6, "{guided}");
    assert!((guided["bounds"]["max"][2].as_f64().unwrap() - 20.0).abs() < 1e-6, "{guided}");
    let _ = std::fs::remove_dir_all(cache);

    let (cache, unguided) = build_single(
        "unguided-rect",
        "feat:loft",
        "loft",
        json!({
            "sections": [
                {"profile": {"kind": "rectangle", "size": [8, 4]}, "at": [0, 0, 0], "alignment": "center"},
                {"profile": {"kind": "rectangle", "size": [8, 4]}, "at": [5, 0, 20], "alignment": "center"}
            ]
        }),
    );
    assert_ne!(
        guided["geometry_fingerprint"]["sha256"],
        unguided["geometry_fingerprint"]["sha256"],
        "guided and unguided lofts need distinct fingerprints"
    );
    let _ = std::fs::remove_dir_all(cache);

    let (cache, offset_circle) = build_single(
        "offset-circle",
        "feat:loft",
        "loft",
        json!({
            "sections": [
                {"profile": {"kind": "circle", "diameter": 10}, "at": [0, 0, 0], "alignment": "center"},
                {"profile": {"kind": "circle", "diameter": 6}, "at": [5, 0, 20], "alignment": "center"}
            ]
        }),
    );
    assert!(offset_circle["volume"].as_f64().unwrap() > 0.0, "{offset_circle}");
    assert_eq!(offset_circle["topology"]["loose_edges"], 0, "{offset_circle}");
    assert!((offset_circle["bounds"]["max"][2].as_f64().unwrap() - 20.0).abs() < 1e-6, "{offset_circle}");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_symmetric_extrude_spans_both_directions_exactly() {
    let (cache, slab) = build_single(
        "symmetric",
        "feat:sym",
        "extrude",
        json!({
            "profile": {"kind": "rectangle", "size": [10, 10]},
            "height": 20,
            "symmetric": true
        }),
    );
    close(slab["volume"].as_f64().unwrap(), 2000.0, "symmetric volume");
    assert_eq!(slab["bounds"]["min"], json!([-5.0, -5.0, -10.0]));
    assert_eq!(slab["bounds"]["max"], json!([5.0, 5.0, 10.0]));
    assert_eq!(slab["features"]["feat:sym/start"], json!(["face:0"]));
    assert_eq!(slab["features"]["feat:sym/end"], json!(["face:1"]));
    assert_eq!(slab["features"]["feat:sym/side"].as_array().unwrap().len(), 4);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_sweep_helix_radial_rectangle_trims_and_is_watertight() {
    let cache = temp_cache("helix");
    let mut worker = Worker::new(cache.clone(), "gen-sweep-loft".into());
    let params = json!({
        "profile": {"kind": "rectangle", "size": [2, 1]},
        "frame": "radial",
        "path": {
            "kind": "helix",
            "center": [0, 0, 0],
            "radius": 10,
            "pitch": 4,
            "height": 12,
            "handedness": "right",
            "axis": "z"
        }
    });
    let built = request(
        &mut worker,
        "build",
        json!({"plan": single_part_plan("feat:trim", "sweep", params), "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let part = built["result"]["parts"][0].clone();
    // Trimmed (t, y) domain has area 12 - 2 * 0.5 * 0.5 * 0.5 = 11.75.
    let expected_volume = 117.5 * PI;
    close(part["volume"].as_f64().unwrap(), expected_volume, "helix volume");
    assert!(part["area"].as_f64().unwrap() > 0.0, "{part}");
    assert_eq!(part["face_count"], 3);
    assert_eq!(part["edge_count"], 0);
    assert_eq!(part["topology"]["loose_edges"], 0);
    let bounds = &part["bounds"];
    let min_z = bounds["min"][2].as_f64().unwrap();
    let max_z = bounds["max"][2].as_f64().unwrap();
    assert!(min_z.abs() <= 1.0e-6, "{bounds}");
    assert!((max_z - 12.0).abs() <= 1.0e-6, "{bounds}");
    for axis in 0..2 {
        assert!((bounds["min"][axis].as_f64().unwrap() + 11.0).abs() <= 0.02, "{bounds}");
        assert!((bounds["max"][axis].as_f64().unwrap() - 11.0).abs() <= 0.02, "{bounds}");
    }
    assert_eq!(part["features"]["feat:trim/side"], json!(["face:0"]));
    assert_eq!(part["features"]["feat:trim/start"], json!(["face:1"]));
    assert_eq!(part["features"]["feat:trim/end"], json!(["face:2"]));

    let exported = request(&mut worker, "export", json!({"format": "STL"}));
    assert!(exported.get("error").is_none(), "{exported}");
    let handle = exported["result"]["handle"].as_str().unwrap();
    let bytes = std::fs::read(cache.join(handle)).unwrap();
    let check = stl_watertight_check(&bytes).unwrap_or_else(|| panic!("helix STL parse"));
    assert!(check.is_watertight(), "helix STL not watertight: {check:?}");
    let step = request(&mut worker, "export", json!({"format": "STEP"}));
    assert!(step.get("error").is_none(), "{step}");

    let inspected = request(
        &mut worker,
        "inspect",
        json!({
            "entities": [
                {"revision": "rev-sweep-loft", "instance_id": "body", "entity_id": "part:0"},
                {"revision": "rev-sweep-loft", "instance_id": "body", "entity_id": "face:0"},
                {"revision": "rev-sweep-loft", "instance_id": "body", "entity_id": "face:1"},
                {"revision": "rev-sweep-loft", "instance_id": "body", "entity_id": "face:2"}
            ]
        }),
    );
    assert!(inspected.get("error").is_none(), "{inspected}");
    let entities = inspected["result"]["entities"].as_array().unwrap();
    assert_eq!(entities[0]["kind"], "part");
    assert!((entities[0]["volume"].as_f64().unwrap() - expected_volume).abs() <= 1.0e-6);
    assert_eq!(entities[1]["surface_type"], "TORUS");
    assert_eq!(entities[2]["surface_type"], "PLANE");
    assert_eq!(entities[3]["surface_type"], "PLANE");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_sweep_helix_circle_auto_radial_lead_and_handedness() {
    use cadpad_candidate_worker::primitives::Axis;
    use cadpad_candidate_worker::sweep_loft::HelixSweepShape;

    let length = |turns: f64| -> f64 {
        ((2.0 * PI * 10.0 * turns).powi(2) + 10.0_f64.powi(2)).sqrt()
    };
    let expected_pitch = PI * length(2.0);
    let expected_lead = PI * length(1.0);
    let within_five_percent = |actual: f64, expected: f64, label: &str| {
        assert!(
            (actual - expected).abs() < 5.0e-2 * expected,
            "{label}: actual {actual} expected {expected}"
        );
    };

    let cache = temp_cache("helix-circle-pitch");
    let mut worker = Worker::new(cache.clone(), "gen-sweep-loft".into());
    let pitch_params = json!({
        "profile": {"kind": "circle", "diameter": 2},
        "path": {
            "kind": "helix",
            "center": [0, 0, 0],
            "radius": 10,
            "pitch": 5,
            "height": 10,
            "handedness": "right",
            "axis": "z",
            "start_angle": 0
        }
    });
    let built = request(
        &mut worker,
        "build",
        json!({"plan": single_part_plan("feat:pitch", "sweep", pitch_params), "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let pitch = built["result"]["parts"][0].clone();
    within_five_percent(pitch["volume"].as_f64().unwrap(), expected_pitch, "pitch volume");
    assert!(pitch["area"].as_f64().unwrap() > 0.0, "{pitch}");
    assert_eq!(pitch["face_count"], 3);
    assert_eq!(pitch["edge_count"], 0);
    assert_eq!(pitch["topology"]["loose_edges"], 0);
    assert_eq!(pitch["features"]["feat:pitch/side"], json!(["face:0"]));
    assert_eq!(pitch["features"]["feat:pitch/start"], json!(["face:1"]));
    assert_eq!(pitch["features"]["feat:pitch/end"], json!(["face:2"]));
    let bounds = &pitch["bounds"];
    let min_z = bounds["min"][2].as_f64().unwrap();
    let max_z = bounds["max"][2].as_f64().unwrap();
    assert!(min_z <= 1.0e-6 && min_z >= -1.0 - 1.0e-6, "{bounds}");
    assert!(max_z >= 10.0 - 1.0e-6 && max_z <= 11.0 + 1.0e-6, "{bounds}");
    let pitch_fingerprint = pitch["geometry_fingerprint"]["sha256"].clone();

    let exported = request(&mut worker, "export", json!({"format": "STL"}));
    assert!(exported.get("error").is_none(), "{exported}");
    let handle = exported["result"]["handle"].as_str().unwrap();
    let bytes = std::fs::read(cache.join(handle)).unwrap();
    let check = stl_watertight_check(&bytes).unwrap_or_else(|| panic!("circle helix STL parse"));
    assert!(check.is_watertight(), "circle helix STL not watertight: {check:?}");
    let step = request(&mut worker, "export", json!({"format": "STEP"}));
    assert!(step.get("error").is_none(), "{step}");

    let inspected = request(
        &mut worker,
        "inspect",
        json!({
            "entities": [
                {"revision": "rev-sweep-loft", "instance_id": "body", "entity_id": "part:0"},
                {"revision": "rev-sweep-loft", "instance_id": "body", "entity_id": "face:0"},
                {"revision": "rev-sweep-loft", "instance_id": "body", "entity_id": "face:1"},
                {"revision": "rev-sweep-loft", "instance_id": "body", "entity_id": "face:2"}
            ]
        }),
    );
    assert!(inspected.get("error").is_none(), "{inspected}");
    let entities = inspected["result"]["entities"].as_array().unwrap();
    assert_eq!(entities[0]["kind"], "part");
    assert!(
        (entities[0]["volume"].as_f64().unwrap() - pitch["volume"].as_f64().unwrap()).abs()
            <= 1.0e-6
    );
    assert_eq!(entities[1]["surface_type"], "TORUS");
    assert_eq!(entities[2]["surface_type"], "PLANE");
    assert_eq!(entities[3]["surface_type"], "PLANE");
    let _ = std::fs::remove_dir_all(cache);

    let (lead_cache, lead) = build_single(
        "helix-circle-lead",
        "feat:lead",
        "sweep",
        json!({
            "profile": {"kind": "circle", "diameter": 2},
            "frame": "radial",
            "path": {
                "kind": "helix",
                "center": [0, 0, 0],
                "radius": 10,
                "pitch": 5,
                "lead": 10,
                "height": 10,
                "handedness": "right",
                "axis": "z",
                "start_angle": 0
            }
        }),
    );
    within_five_percent(lead["volume"].as_f64().unwrap(), expected_lead, "lead volume");
    assert_eq!(lead["features"]["feat:lead/side"], json!(["face:0"]));
    assert_eq!(lead["features"]["feat:lead/start"], json!(["face:1"]));
    assert_eq!(lead["features"]["feat:lead/end"], json!(["face:2"]));
    let _ = std::fs::remove_dir_all(lead_cache);

    let (left_cache, left) = build_single(
        "helix-circle-left",
        "feat:left",
        "sweep",
        json!({
            "profile": {"kind": "circle", "diameter": 2},
            "path": {
                "kind": "helix",
                "center": [0, 0, 0],
                "radius": 10,
                "pitch": 5,
                "height": 10,
                "handedness": "left",
                "axis": "z",
                "start_angle": 0
            }
        }),
    );
    within_five_percent(left["volume"].as_f64().unwrap(), expected_pitch, "left volume");
    assert_ne!(
        left["geometry_fingerprint"]["sha256"],
        pitch_fingerprint,
        "left and right helices need distinct fingerprints"
    );
    let _ = std::fs::remove_dir_all(left_cache);

    let mut bad_worker = Worker::new(temp_cache("helix-circle-fixed"), "gen-sweep-loft".into());
    let rejected = request(
        &mut bad_worker,
        "build",
        json!({
            "plan": single_part_plan(
                "feat:fixed",
                "sweep",
                json!({
                    "profile": {"kind": "circle", "diameter": 2},
                    "frame": "fixed",
                    "path": {
                        "kind": "helix",
                        "center": [0, 0, 0],
                        "radius": 10,
                        "pitch": 5,
                        "height": 10
                    }
                })
            ),
            "generate_mesh": false
        }),
    );
    assert_eq!(rejected["error"]["data"]["code"], "UNSUPPORTED_OPERATION", "{rejected}");
    assert_eq!(rejected["error"]["data"]["feature"], "feat:fixed", "{rejected}");

    let right = HelixSweepShape::new_circle(
        [0.0; 3], Axis::Z, 10.0, 5.0, 10.0, 1.0, 0.0, 1.0, "feat:mirror",
    )
    .unwrap();
    let left_shape = HelixSweepShape::new_circle(
        [0.0; 3], Axis::Z, 10.0, 5.0, 10.0, -1.0, 0.0, 1.0, "feat:mirror",
    )
    .unwrap();
    let mut right_points: Vec<[f64; 3]> = right
        .mesh_faces(0.1)
        .into_iter()
        .flat_map(|face| face.vertices)
        .collect();
    let mut left_points: Vec<[f64; 3]> = left_shape
        .mesh_faces(0.1)
        .into_iter()
        .flat_map(|face| face.vertices)
        .map(|point| [point[0], -point[1], point[2]])
        .collect();
    let key = |point: &[f64; 3]| {
        (
            (point[0] * 1.0e6).round() as i64,
            (point[1] * 1.0e6).round() as i64,
            (point[2] * 1.0e6).round() as i64,
        )
    };
    right_points.sort_by_key(key);
    left_points.sort_by_key(key);
    assert_eq!(right_points.len(), left_points.len());
    for (a, b) in right_points.iter().zip(left_points.iter()) {
        assert_eq!(key(a), key(b), "left helix mesh is not mirrored: {a:?} vs {b:?}");
    }
}

#[test]
fn candidate_sweep_arc_torus_segment_exact_volume_bounds_roles_and_mesh() {
    let (cache, part) = build_single(
        "arc-path",
        "feat:arc",
        "sweep",
        json!({
            "profile": {"kind": "circle", "diameter": 4},
            "path": {
                "kind": "arc",
                "center": [0, 0, 0],
                "radius": 20,
                "start_angle": 0,
                "sweep_angle": 90,
                "axis": "z"
            }
        }),
    );
    let arc_length = 20.0 * PI / 2.0;
    let expected_volume = PI * 4.0 * arc_length;
    close(
        part["volume"].as_f64().unwrap(),
        expected_volume,
        "arc volume",
    );
    let expected_area = 2.0 * PI * 2.0 * arc_length + 2.0 * PI * 4.0;
    close(part["area"].as_f64().unwrap(), expected_area, "arc area");
    let expected_min = [0.0, 0.0, -2.0];
    let expected_max = [22.0, 22.0, 2.0];
    for axis in 0..3 {
        assert!((part["bounds"]["min"][axis].as_f64().unwrap() - expected_min[axis]).abs() < 1.0e-9);
        assert!((part["bounds"]["max"][axis].as_f64().unwrap() - expected_max[axis]).abs() < 1.0e-9);
    }
    assert_eq!(part["face_count"], 3);
    assert_eq!(part["edge_count"], 2);
    assert_eq!(part["topology"]["loose_edges"], 0);
    assert_eq!(part["features"]["feat:arc/side"], json!(["face:0"]));
    assert_eq!(part["features"]["feat:arc/start"], json!(["face:2"]));
    assert_eq!(part["features"]["feat:arc/end"], json!(["face:1"]));
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_sweep_circle_torus_full_volume_bounds_and_roles() {
    let (cache, part) = build_single(
        "circle-path",
        "feat:torus",
        "sweep",
        json!({
            "profile": {"kind": "circle", "diameter": 4},
            "path": {
                "kind": "circle",
                "center": [0, 0, 0],
                "radius": 20,
                "axis": "z"
            }
        }),
    );
    let expected_volume = PI * 4.0 * 2.0 * PI * 20.0;
    close(
        part["volume"].as_f64().unwrap(),
        expected_volume,
        "torus volume",
    );
    let expected_area = 2.0 * PI * 2.0 * 2.0 * PI * 20.0;
    close(part["area"].as_f64().unwrap(), expected_area, "torus area");
    assert_eq!(part["bounds"]["min"], json!([-22.0, -22.0, -2.0]));
    assert_eq!(part["bounds"]["max"], json!([22.0, 22.0, 2.0]));
    assert_eq!(part["face_count"], 1);
    assert_eq!(part["edge_count"], 0);
    assert_eq!(part["topology"]["loose_edges"], 0);
    assert_eq!(part["features"]["feat:torus/side"], json!(["face:0"]));
    assert!(part["features"].get("feat:torus/start").is_none());
    assert!(part["features"].get("feat:torus/end").is_none());
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_sweep_composite_line_and_negative_arc_builds_watertight() {
    let (cache, part) = build_single(
        "composite-path",
        "feat:composite",
        "sweep",
        json!({
            "profile": {"kind": "circle", "diameter": 2},
            "path": {
                "kind": "composite",
                "segments": [
                    {"kind": "line", "start": [0, 0, 0], "end": [0, 0, 10]},
                    {"kind": "arc", "center": [10, 0, 10], "radius": 10,
                     "start_angle": 180, "sweep_angle": -90, "axis": "z"}
                ]
            }
        }),
    );
    let line_volume = PI * 10.0;
    let arc_volume = PI * 1.0 * (10.0 * PI / 2.0);
    let expected_volume = line_volume + arc_volume;
    assert!(expected_volume > 20.0);
    close(
        part["volume"].as_f64().unwrap(),
        expected_volume,
        "composite volume",
    );
    assert_eq!(part["face_count"], 6);
    assert_eq!(part["edge_count"], 4);
    assert_eq!(part["topology"]["loose_edges"], 0);
    assert_eq!(
        part["features"]["feat:composite/side"],
        json!(["face:0", "face:3"])
    );
    assert_eq!(part["features"]["feat:composite/start"], json!(["face:2"]));
    assert_eq!(part["features"]["feat:composite/end"], json!(["face:4"]));
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_sweep_fixed_auto_twist_and_reverse_straight_paths() {
    for (label, extra) in [
        ("fixed-rect", json!({"frame": "fixed"})),
        ("auto-rect", json!({"frame": "auto"})),
    ] {
        let (cache, part) = build_single(
            label,
            "feat:rect",
            "sweep",
            json!({
                "profile": {"kind": "rectangle", "size": [10, 4]},
                "frame": extra["frame"],
                "path": {"kind": "line", "start": [0, 0, 0], "end": [0, 0, 30]}
            }),
        );
        close(part["volume"].as_f64().unwrap(), 1200.0, label);
        close(part["area"].as_f64().unwrap(), 920.0, label);
        assert_eq!(part["bounds"]["min"], json!([-5.0, -2.0, 0.0]));
        assert_eq!(part["bounds"]["max"], json!([5.0, 2.0, 30.0]));
        assert_eq!(part["topology"]["loose_edges"], 0);
        assert!(!part["features"]["feat:rect/side"].as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(cache);
    }

    let (cache, twist) = build_single(
        "twist-rect",
        "feat:twist",
        "sweep",
        json!({
            "profile": {"kind": "rectangle", "size": [10, 4]},
            "twist": 90,
            "path": {"kind": "line", "start": [0, 0, 0], "end": [0, 0, 30]}
        }),
    );
    let twist_volume = twist["volume"].as_f64().unwrap();
    assert!(
        (twist_volume - 1200.0).abs() < 6.0e-2 * 1200.0,
        "twist volume {twist_volume}"
    );
    assert_eq!(twist["topology"]["loose_edges"], 0);
    assert!(!twist["features"]["feat:twist/side"].as_array().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(cache);

    let (cache, reverse) = build_single(
        "reverse-circle",
        "feat:rev",
        "sweep",
        json!({
            "profile": {"kind": "circle", "diameter": 6},
            "reverse": true,
            "path": {"kind": "line", "start": [0, 0, 0], "end": [0, 0, 20]}
        }),
    );
    let reverse_volume = PI * 9.0 * 20.0;
    close(reverse["volume"].as_f64().unwrap(), reverse_volume, "reverse");
    assert_eq!(reverse["bounds"]["min"], json!([-3.0, -3.0, 0.0]));
    assert_eq!(reverse["bounds"]["max"], json!([3.0, 3.0, 20.0]));
    assert_eq!(reverse["topology"]["loose_edges"], 0);
    assert!(!reverse["features"]["feat:rev/side"].as_array().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(cache);
}

const THREAD_RIDGE: [[f64; 2]; 4] = [
    [-0.05, -0.7116],
    [1.02015, -0.09375],
    [1.02015, 0.09375],
    [-0.05, 0.7116],
];

fn polygon_helix_params(points: Value, axis: &str, handedness: &str) -> Value {
    json!({
        "profile": {"kind": "polygon", "points": points},
        "frame": "radial",
        "path": {
            "kind": "helix",
            "center": [0, 0, 5],
            "radius": 2.87985,
            "pitch": 1.5,
            "height": 12.0,
            "handedness": handedness,
            "axis": axis,
            "start_angle": 0
        }
    })
}

/// Sweep volume of a polygon about the helix: `2π/lead · height · ∫(R + x) dA`.
fn polygon_helix_volume(points: &[[f64; 2]], radius: f64, lead: f64, height: f64) -> f64 {
    let mut twice_area = 0.0;
    let mut six_moment_x = 0.0;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        let cross = a[0] * b[1] - b[0] * a[1];
        twice_area += cross;
        six_moment_x += cross * (a[0] + b[0]);
    }
    let radial_integral = radius * twice_area / 2.0 + six_moment_x / 6.0;
    (2.0 * PI / lead) * height * radial_integral.abs()
}

fn mesh_signed_volume(faces: &[cadpad_candidate_worker::sweep_loft::HelixFaceMesh]) -> f64 {
    let mut volume = 0.0;
    for face in faces {
        for triangle in &face.triangles {
            let a = face.vertices[triangle[0] as usize];
            let b = face.vertices[triangle[1] as usize];
            let c = face.vertices[triangle[2] as usize];
            let cross = [
                b[1] * c[2] - b[2] * c[1],
                b[2] * c[0] - b[0] * c[2],
                b[0] * c[1] - b[1] * c[0],
            ];
            volume += (a[0] * cross[0] + a[1] * cross[1] + a[2] * cross[2]) / 6.0;
        }
    }
    volume
}

#[test]
fn candidate_sweep_helix_polygon_trapezoid_builds_with_exact_volume() {
    use cadpad_candidate_worker::primitives::Axis;
    use cadpad_candidate_worker::sweep_loft::HelixSweepShape;

    let expected = polygon_helix_volume(&THREAD_RIDGE, 2.87985, 1.5, 12.0);
    for axis in ["z", "x", "y"] {
        let (cache, part) = build_single(
            &format!("helix-polygon-{axis}"),
            "feat:thread",
            "sweep",
            polygon_helix_params(json!(THREAD_RIDGE), axis, "right"),
        );
        close(part["volume"].as_f64().unwrap(), expected, "polygon helix volume");
        // Four side faces plus the start and end caps.
        assert_eq!(part["face_count"], 6, "{axis}: {part}");
        assert_eq!(part["edge_count"], 0);
        assert_eq!(part["topology"]["loose_edges"], 0);
        assert_eq!(part["features"]["feat:thread/side"], json!(["face:0"]));
        assert_eq!(part["features"]["feat:thread/side_1"], json!(["face:1"]));
        assert_eq!(part["features"]["feat:thread/side_2"], json!(["face:2"]));
        assert_eq!(part["features"]["feat:thread/side_3"], json!(["face:3"]));
        assert_eq!(part["features"]["feat:thread/start"], json!(["face:4"]));
        assert_eq!(part["features"]["feat:thread/end"], json!(["face:5"]));
        let _ = std::fs::remove_dir_all(cache);
    }

    // The tessellation encloses the analytic volume for either handedness,
    // either input orientation and the wider-end-inward trapezoid.
    let reversed: Vec<[f64; 2]> = THREAD_RIDGE.iter().rev().copied().collect();
    let dovetail = vec![[-0.3, 0.0], [-0.3, 1.44], [2.5, 0.96], [2.5, 0.48]];
    for (points, axis, handed) in [
        (THREAD_RIDGE.to_vec(), Axis::Z, 1.0),
        (THREAD_RIDGE.to_vec(), Axis::X, -1.0),
        (reversed, Axis::Y, 1.0),
        (dovetail, Axis::Z, -1.0),
    ] {
        let shape = HelixSweepShape::new_polygon(
            [0.0, 0.0, 5.0],
            axis,
            2.87985,
            1.5,
            12.0,
            handed,
            0.0,
            points.clone(),
            "feat:thread",
        )
        .unwrap();
        assert_eq!(shape.face_count(), points.len() + 2);
        let analytic = polygon_helix_volume(&points, 2.87985, 1.5, 12.0);
        close(shape.volume(), analytic, "shape volume");
        // Faceting undershoots the curved sides (~1% at 0.02, ~0.3% at 0.005).
        let faces = shape.mesh_faces(0.005);
        assert_eq!(faces.len(), points.len() + 2);
        let meshed = mesh_signed_volume(&faces);
        assert!(
            (meshed - analytic).abs() <= 1.0e-2 * analytic,
            "mesh volume {meshed} vs analytic {analytic}"
        );
        for index in 0..points.len() {
            assert_eq!(shape.face_info(index).surface_type, "TORUS", "side face type");
        }
        let start = shape.face_info(points.len());
        let end = shape.face_info(points.len() + 1);
        assert_eq!(start.surface_type, "PLANE");
        assert_eq!(end.surface_type, "PLANE");
        // The caps close the sweep, so each normal is a unit helix tangent.
        for normal in [start.normal.unwrap(), end.normal.unwrap()] {
            let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2])
                .sqrt();
            assert!((length - 1.0).abs() < 1.0e-9, "cap normal {normal:?}");
        }
    }
}

#[test]
fn candidate_sweep_helix_axis_aligned_polygon_rectangle_keeps_rectangle_path() {
    let rectangle = json!({
        "profile": {"kind": "rectangle", "size": [2, 1]},
        "frame": "radial",
        "path": {
            "kind": "helix", "center": [0, 0, 0], "radius": 10, "pitch": 4,
            "height": 12, "handedness": "right", "axis": "z"
        }
    });
    let polygon = json!({
        "profile": {"kind": "polygon", "points": [[-1, -0.5], [1, -0.5], [1, 0.5], [-1, 0.5]]},
        "frame": "radial",
        "path": {
            "kind": "helix", "center": [0, 0, 0], "radius": 10, "pitch": 4,
            "height": 12, "handedness": "right", "axis": "z"
        }
    });
    let (cache_a, a) = build_single("helix-rect-kind", "feat:trim", "sweep", rectangle);
    let (cache_b, b) = build_single("helix-rect-polygon", "feat:trim", "sweep", polygon);
    assert_eq!(a["face_count"], 3);
    assert_eq!(b["face_count"], 3, "{b}");
    close(
        b["volume"].as_f64().unwrap(),
        a["volume"].as_f64().unwrap(),
        "rectangle polygon volume",
    );
    close(a["volume"].as_f64().unwrap(), 117.5 * PI, "trimmed rectangle volume");
    assert_eq!(a["geometry_fingerprint"]["sha256"], b["geometry_fingerprint"]["sha256"]);
    assert_eq!(b["features"]["feat:trim/side"], json!(["face:0"]));
    let _ = std::fs::remove_dir_all(cache_a);
    let _ = std::fs::remove_dir_all(cache_b);
}

#[test]
fn candidate_sweep_helix_polygon_rejects_concave_and_curved_profiles() {
    let mut worker = Worker::new(temp_cache("helix-polygon-reject"), "gen-sweep-loft".into());
    let mut reject = |label: &str, profile: Value| -> Value {
        let mut params = polygon_helix_params(json!([]), "z", "right");
        params["profile"] = profile;
        params["path"]["pitch"] = json!(3.0);
        let rejected = request(
            &mut worker,
            "build",
            json!({
                "plan": single_part_plan("feat:thread", "sweep", params),
                "generate_mesh": false
            }),
        );
        assert_eq!(
            rejected["error"]["data"]["code"], "UNSUPPORTED_OPERATION",
            "{label}: {rejected}"
        );
        assert_eq!(rejected["error"]["data"]["feature"], "feat:thread", "{label}");
        rejected
    };
    let concave = reject(
        "concave",
        json!({"kind": "polygon", "points": [
            [-0.3, 0.0], [1.0, 0.0], [1.0, 0.4], [0.2, 0.4], [0.2, 1.0], [-0.3, 1.0]
        ]}),
    );
    let message = concave["error"]["message"].to_string();
    assert!(message.contains("convex"), "{concave}");
    let curved = reject(
        "bulged",
        json!({
            "kind": "polygon",
            "points": [[-0.3, 0.0], [1.0, 0.0], [1.0, 1.0], [-0.3, 1.0]],
            "bulges": [0.0, 0.5, 0.0, 0.0]
        }),
    );
    assert!(curved["error"]["message"].to_string().contains("convex straight-edged"), "{curved}");
}
