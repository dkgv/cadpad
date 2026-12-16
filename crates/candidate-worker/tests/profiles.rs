use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::geometry::{Pose, Shape, world_triangles};
use cadpad_candidate_worker::primitives::Axis;
use cadpad_candidate_worker::profile::{ExtrudeShape, Profile, ProfileCurve, RevolveShape};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache() -> PathBuf {
    let id = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!(
        "cadpad-candidate-profiles-{}-{id}",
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
        "worker_generation": "gen-profiles",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-profiles",
        "method": method,
        "params": params,
    });
    let response = worker.handle_request(&request);
    assert_eq!(response["jsonrpc"], "2.0");
    response
}

fn plan() -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": [
            {"id": "part:rect", "name": "rect", "features": [{"id": "feat:rect", "kind": "extrude", "operation": "add",
                "params": {"profile": {"kind": "rectangle", "size": [20, 10]}, "height": 5}}]},
            {"id": "part:circle", "name": "circle", "features": [{"id": "feat:circle", "kind": "extrude", "operation": "add",
                "params": {"profile": {"kind": "circle", "diameter": 10}, "height": 5, "at": [30, 0, 0]}}]},
            {"id": "part:ring", "name": "ring", "features": [{"id": "feat:ring", "kind": "revolve", "operation": "add",
                "params": {"profile": {"kind": "rectangle", "size": [10, 10], "center": [25, 0]}, "angle": 360, "at": [0, 0, 0]}}]},
            {"id": "part:poly", "name": "poly", "features": [{"id": "feat:poly", "kind": "extrude", "operation": "add",
                "params": {"profile": {"kind": "polygon", "points": [[0, 0], [10, 0], [0, 10]]}, "height": 5}}]},
            {"id": "part:slot", "name": "slot", "features": [{"id": "feat:slot", "kind": "extrude", "operation": "add",
                "params": {"profile": {"kind": "slot", "length": 30, "width": 10}, "height": 5}}]},
            {"id": "part:loops", "name": "loops", "features": [{"id": "feat:loops", "kind": "extrude", "operation": "add",
                "params": {
                    "profile": {"kind": "rectangle", "size": [40, 30], "holes": [
                        {"kind": "circle", "diameter": 10},
                        {"kind": "polygon", "points": [[-15, -10], [-15, -5], [-10, -5], [-10, -10]]},
                        {"kind": "slot", "length": 12, "width": 4, "center": [10, 5]}
                    ]},
                    "height": 5
                }}]},
            {"id": "part:arc", "name": "arc", "features": [{"id": "feat:arc", "kind": "extrude", "operation": "add",
                "params": {"profile": {"kind": "polygon", "points": [[0, 0], [20, 0], [20, 20], [0, 20]], "bulges": [0, 0, 0, -1]}, "height": 5}}]}
        ],
        "occurrences": [
            {"id": "occ:rect", "name": "rect", "part": "part:rect"},
            {"id": "occ:circle", "name": "circle", "part": "part:circle"},
            {"id": "occ:ring", "name": "ring", "part": "part:ring"},
            {"id": "occ:poly", "name": "poly", "part": "part:poly"},
            {"id": "occ:slot", "name": "slot", "part": "part:slot"},
            {"id": "occ:loops", "name": "loops", "part": "part:loops"},
            {"id": "occ:arc", "name": "arc", "part": "part:arc"}
        ],
        "outputs": []
    })
}

fn check_watertight(triangles: &[([f64; 3], [[f64; 3]; 3])], label: &str) {
    let key = |point: [f64; 3]| -> [i64; 3] {
        [
            (point[0] * 1.0e7).round() as i64,
            (point[1] * 1.0e7).round() as i64,
            (point[2] * 1.0e7).round() as i64,
        ]
    };
    let mut directed: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
    let mut undirected: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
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
    }
    for (pair, count) in &undirected {
        assert_eq!(
            *count, 2,
            "{label}: edge {pair:?} has {count} incident triangles"
        );
        assert_eq!(
            directed.get(&(pair.0, pair.1)).copied().unwrap_or(0),
            1,
            "{label}: unbalanced forward edge {pair:?}"
        );
        assert_eq!(
            directed.get(&(pair.1, pair.0)).copied().unwrap_or(0),
            1,
            "{label}: unbalanced backward edge {pair:?}"
        );
    }
}

fn shape_for(profile: Value, kind: &str, height: f64) -> Shape {
    let parsed = Profile::parse(&profile, "feat:test").unwrap();
    match kind {
        "extrude" => Shape::Extrude(ExtrudeShape::new(
            parsed,
            [0.0, 0.0, 0.0],
            Axis::Z,
            height,
            false,
            "feat:test",
        )),
        _ => Shape::Revolve(
            RevolveShape::new(parsed, [0.0, 0.0, 0.0], Axis::Z, "feat:test").unwrap(),
        ),
    }
}

#[test]
fn candidate_profiles_extrude_and_revolve_exact_publication() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-profiles".into());
    let built = request(
        &mut worker,
        "build",
        json!({"plan": plan(), "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let parts = built["result"]["parts"].as_array().unwrap();
    let by_name = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .clone()
    };
    let close = |actual: f64, expected: f64, label: &str| {
        assert!(
            (actual - expected).abs() < 1.0e-6 * expected.abs().max(1.0),
            "{label}: {actual} != {expected}"
        );
    };
    let rect = by_name("rect");
    close(rect["volume"].as_f64().unwrap(), 1000.0, "rect volume");
    close(
        rect["area"].as_f64().unwrap(),
        2.0 * 200.0 + 60.0 * 5.0,
        "rect area",
    );
    assert_eq!(rect["bounds"]["min"], json!([-10.0, -5.0, 0.0]));
    assert_eq!(rect["bounds"]["max"], json!([10.0, 5.0, 5.0]));
    assert_eq!(rect["face_count"], 6);
    assert_eq!(rect["edge_count"], 12);
    assert_eq!(rect["features"]["feat:rect/start"], json!(["face:0"]));
    assert_eq!(rect["features"]["feat:rect/end"], json!(["face:1"]));
    assert_eq!(
        rect["features"]["feat:rect/side"].as_array().unwrap().len(),
        4
    );

    let circle = by_name("circle");
    close(
        circle["volume"].as_f64().unwrap(),
        PI * 25.0 * 5.0,
        "circle volume",
    );
    close(
        circle["area"].as_f64().unwrap(),
        2.0 * PI * 25.0 + 2.0 * PI * 5.0 * 5.0,
        "circle area",
    );
    assert_eq!(circle["bounds"]["min"], json!([25.0, -5.0, 0.0]));
    assert_eq!(circle["bounds"]["max"], json!([35.0, 5.0, 5.0]));
    assert_eq!(circle["face_count"], 3);
    assert_eq!(circle["edge_count"], 2);

    let ring = by_name("ring");
    close(
        ring["volume"].as_f64().unwrap(),
        PI * 500.0 * 10.0,
        "ring volume",
    );
    close(ring["area"].as_f64().unwrap(), 2000.0 * PI, "ring area");
    assert_eq!(ring["bounds"]["min"], json!([-30.0, -30.0, -5.0]));
    assert_eq!(ring["bounds"]["max"], json!([30.0, 30.0, 5.0]));
    assert_eq!(ring["face_count"], 4);
    assert_eq!(ring["edge_count"], 4);
    assert_eq!(
        ring["features"]["feat:ring/side"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        ring["features"]["feat:ring/start"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        ring["features"]["feat:ring/end"].as_array().unwrap().len(),
        1
    );
    close(
        ring["centroid"][0].as_f64().unwrap(),
        0.0,
        "ring centroid x",
    );
    close(
        ring["centroid"][1].as_f64().unwrap(),
        0.0,
        "ring centroid y",
    );
    close(
        ring["centroid"][2].as_f64().unwrap(),
        0.0,
        "ring centroid z",
    );
    let axial_inertia = ring["inertia"][2][2].as_f64().unwrap();
    let expected_axial = PI * 500.0 * 10.0 * (30.0_f64.powi(2) + 20.0_f64.powi(2)) / 2.0;
    close(axial_inertia, expected_axial, "ring axial inertia");

    let poly = by_name("poly");
    close(poly["volume"].as_f64().unwrap(), 250.0, "poly volume");
    assert_eq!(poly["face_count"], 5);
    assert_eq!(poly["edge_count"], 9);

    let slot = by_name("slot");
    let slot_area = 20.0 * 10.0 + PI * 25.0;
    close(
        slot["volume"].as_f64().unwrap(),
        slot_area * 5.0,
        "slot volume",
    );
    assert_eq!(slot["face_count"], 6);
    assert_eq!(slot["edge_count"], 12);

    let loops = by_name("loops");
    let hole_slot = 12.0 * 4.0 - 16.0 + PI * 4.0;
    let expected_loops = (40.0 * 30.0 - PI * 25.0 - 25.0 - hole_slot) * 5.0;
    close(
        loops["volume"].as_f64().unwrap(),
        expected_loops,
        "loops volume",
    );
    assert!(loops["face_count"].as_u64().unwrap() >= 9, "{loops}");
    assert_eq!(loops["features"]["feat:loops/start"], json!(["face:0"]));
    assert_eq!(loops["features"]["feat:loops/end"], json!(["face:1"]));
    assert!(
        !loops["features"]["feat:loops/inner"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let arc = by_name("arc");
    let expected_arc = (400.0 + PI * 50.0) * 5.0;
    close(arc["volume"].as_f64().unwrap(), expected_arc, "arc volume");
    assert_eq!(arc["face_count"], 6);
    assert_eq!(arc["bounds"]["min"], json!([-10.0, 0.0, 0.0]));
    assert_eq!(arc["bounds"]["max"], json!([20.0, 20.0, 5.0]));

    // Inspect face surface types for the curved slot and ring.
    let inspected = request(
        &mut worker,
        "inspect",
        json!({"entities": [
            {"revision": "rev-profiles", "instance_id": "slot", "entity_id": "face:0"},
            {"revision": "rev-profiles", "instance_id": "slot", "entity_id": "face:3"},
            {"revision": "rev-profiles", "instance_id": "ring", "entity_id": "face:1"}
        ], "pose_version": 0}),
    );
    assert!(inspected.get("error").is_none(), "{inspected}");
    let entities = inspected["result"]["entities"].as_array().unwrap();
    assert_eq!(entities[0]["surface_type"], "PLANE");
    assert_eq!(entities[1]["surface_type"], "CYLINDER");
    assert_eq!(entities[2]["surface_type"], "CYLINDER");

    // STEP export is valid Part 21 with a solid per occurrence.
    let step = request(&mut worker, "export", json!({"format": "STEP"}));
    assert!(step.get("error").is_none(), "{step}");
    assert_eq!(step["result"]["format"], "STEP");
    let handle = step["result"]["handle"].as_str().unwrap();
    assert!(handle.ends_with(".step"));
    let bytes = std::fs::read(cache.join(handle)).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.starts_with("ISO-10303-21;"));
    assert_eq!(text.matches("MANIFOLD_SOLID_BREP").count(), 7);
    assert!(text.contains("AUTOMOTIVE_DESIGN"));

    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_profile_meshes_are_watertight_and_cover_faces() {
    let shapes = vec![
        (
            "rect",
            shape_for(
                json!({"kind": "rectangle", "size": [20, 10]}),
                "extrude",
                5.0,
            ),
        ),
        (
            "circle",
            shape_for(json!({"kind": "circle", "diameter": 10}), "extrude", 5.0),
        ),
        (
            "slot",
            shape_for(
                json!({"kind": "slot", "length": 30, "width": 10}),
                "extrude",
                5.0,
            ),
        ),
        (
            "polygon_arc",
            shape_for(
                json!({"kind": "polygon", "points": [[0, 0], [20, 0], [20, 20], [0, 20]], "bulges": [0, 0, 0, -1]}),
                "extrude",
                5.0,
            ),
        ),
        (
            "loops",
            shape_for(
                json!({"kind": "rectangle", "size": [40, 30], "holes": [
                    {"kind": "circle", "diameter": 10},
                    {"kind": "polygon", "points": [[-15, -10], [-15, -5], [-10, -5], [-10, -10]]},
                    {"kind": "slot", "length": 12, "width": 4, "center": [10, 5]}
                ]}),
                "extrude",
                5.0,
            ),
        ),
        (
            "ring",
            shape_for(
                json!({"kind": "rectangle", "size": [10, 10], "center": [25, 0]}),
                "revolve",
                0.0,
            ),
        ),
        (
            "torus",
            shape_for(
                json!({"kind": "circle", "diameter": 10, "center": [25, 0]}),
                "revolve",
                0.0,
            ),
        ),
        (
            "revolve_polygon",
            shape_for(
                json!({"kind": "polygon", "points": [[20, -5], [30, -5], [30, 5], [20, 5]]}),
                "revolve",
                0.0,
            ),
        ),
    ];
    let torus = shape_for(
        json!({"kind": "circle", "diameter": 10, "center": [25, 0]}),
        "revolve",
        0.0,
    );
    let torus_volume = 1250.0 * PI * PI;
    assert!(
        (torus.volume() - torus_volume).abs() < 1.0e-6 * torus_volume,
        "torus volume {}",
        torus.volume()
    );
    let torus_area = 500.0 * PI * PI;
    assert!(
        (torus.area() - torus_area).abs() < 1.0e-6 * torus_area,
        "torus area {}",
        torus.area()
    );
    let revolve_polygon = shape_for(
        json!({"kind": "polygon", "points": [[20, -5], [30, -5], [30, 5], [20, 5]]}),
        "revolve",
        0.0,
    );
    let polygon_ring_volume = 5000.0 * PI;
    assert!(
        (revolve_polygon.volume() - polygon_ring_volume).abs() < 1.0e-6 * polygon_ring_volume,
        "revolve polygon volume {}",
        revolve_polygon.volume()
    );
    for (label, shape) in &shapes {
        let triangles = world_triangles(shape, Pose::IDENTITY);
        assert!(!triangles.is_empty(), "{label}: no triangles");
        check_watertight(&triangles, label);
        let stl = cadpad_candidate_worker::geometry::stl_binary(&triangles);
        let check = cadpad_candidate_worker::mesh::stl_watertight_check(&stl)
            .unwrap_or_else(|| panic!("{label}: STL did not parse"));
        assert!(
            check.is_watertight(),
            "{label}: STL is not watertight: {check:?}"
        );
        let data = cadpad_candidate_worker::geometry::build_mesh_data(
            shape,
            cadpad_candidate_worker::geometry::Mat3::IDENTITY,
            0.1,
        );
        assert_eq!(
            data.triangles_per_face.len(),
            shape.face_count(),
            "{label}: spans"
        );
        assert_eq!(data.face_types.len(), shape.face_count(), "{label}: types");
        assert_eq!(
            data.triangles.len() as u32,
            data.triangles_per_face.iter().sum::<u32>() * 3,
            "{label}: triangle coverage"
        );
    }
}

fn curve_profiles() -> Vec<(&'static str, Value)> {
    vec![
        (
            "bezier",
            json!({"kind": "bezier", "points": [[10, 0], [0, 10], [-10, 0], [0, -10], [10, 0]]}),
        ),
        (
            "bspline",
            json!({
                "kind": "bspline",
                "degree": 3,
                "periodic": true,
                "points": [[10, 0], [10, 8], [0, 12], [-10, 8], [-10, 0], [-8, -10], [8, -10]]
            }),
        ),
        (
            "bspline_quad",
            json!({
                "kind": "bspline",
                "degree": 2,
                "periodic": true,
                "points": [[8, 0], [0, 8], [-8, 0], [0, -8]]
            }),
        ),
        (
            "loops",
            json!({
                "kind": "rectangle",
                "size": [40, 30],
                "holes": [
                    {"kind": "circle", "diameter": 8},
                    {"kind": "bezier", "points": [[8, 4], [12, 8], [16, 4], [12, 1], [8, 4]]},
                    {
                        "kind": "bspline",
                        "degree": 3,
                        "periodic": true,
                        "points": [[-14, 5], [-10, 9], [-6, 5], [-10, 1]]
                    }
                ]
            }),
        ),
    ]
}

#[test]
fn candidate_curve_profiles_and_local_axes_build_watertight_and_round_trip_step() {
    let cache = temp_cache();
    let project = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-profiles".into());
    let profiles = curve_profiles();
    let mut parts = Vec::new();
    let mut occurrences = Vec::new();
    for (name, profile) in &profiles {
        parts.push(json!({
            "id": format!("part:{name}"),
            "name": name,
            "features": [{
                "id": format!("feat:{name}"),
                "kind": "extrude",
                "operation": "add",
                "params": {"profile": profile, "height": 5}
            }]
        }));
        occurrences.push(json!({"id": format!("occ:{name}"), "name": name, "part": format!("part:{name}")}));
    }
    parts.push(json!({
        "id": "part:local_x",
        "name": "local_x",
        "features": [{
            "id": "feat:local_x",
            "kind": "extrude",
            "operation": "add",
            "params": {"profile": {"kind": "circle", "diameter": 10}, "height": 5, "at": [0, 0, 0], "axis": "x"}
        }]
    }));
    occurrences.push(json!({"id": "occ:local_x", "name": "local_x", "part": "part:local_x"}));
    parts.push(json!({
        "id": "part:local_y",
        "name": "local_y",
        "features": [{
            "id": "feat:local_y",
            "kind": "extrude",
            "operation": "add",
            "params": {"profile": {"kind": "circle", "diameter": 10}, "height": 5, "at": [0, 0, 0], "axis": "y"}
        }]
    }));
    occurrences.push(json!({"id": "occ:local_y", "name": "local_y", "part": "part:local_y"}));
    let plan_value = json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": parts,
        "occurrences": occurrences,
        "outputs": []
    });
    let built = request(
        &mut worker,
        "build",
        json!({"plan": plan_value, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let result_parts = built["result"]["parts"].as_array().unwrap();
    assert_eq!(result_parts.len(), 6);
    let by_name = |name: &str| {
        result_parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .clone()
    };
    let close = |actual: f64, expected: f64, label: &str| {
        assert!(
            (actual - expected).abs() < 1.0e-9 * expected.abs().max(1.0),
            "{label}: {actual} != {expected}"
        );
    };
    let check_point = |actual: &Value, expected: [f64; 3], label: &str| {
        let values = actual.as_array().unwrap();
        assert_eq!(values.len(), 3, "{label}: {actual}");
        for (value, expected) in values.iter().zip(expected) {
            close(value.as_f64().unwrap(), expected, label);
        }
    };
    for (name, profile) in &profiles {
        let item = by_name(name);
        let volume = item["volume"].as_f64().unwrap();
        assert!(volume > 0.0, "{name}: {item}");
        assert_eq!(item["topology"]["loose_edges"], 0, "{name}: {item}");
        assert!(item["area"].as_f64().unwrap() > 0.0, "{name}: {item}");
        assert!(item["face_count"].as_u64().unwrap() > 2, "{name}: {item}");
        assert!(item["edge_count"].as_u64().unwrap() > 0, "{name}: {item}");
        for role in ["start", "end", "side"] {
            let key = format!("feat:{name}/{role}");
            assert!(
                item["features"][&key]
                    .as_array()
                    .is_some_and(|values| !values.is_empty()),
                "{name}/{role}: {item}"
            );
        }
        let parsed = Profile::parse(profile, "feat:test").unwrap();
        let (min2, max2) = parsed.bounds_2d();
        check_point(
            &item["bounds"]["min"],
            [min2[0], min2[1], 0.0],
            &format!("{name} min"),
        );
        check_point(
            &item["bounds"]["max"],
            [max2[0], max2[1], 5.0],
            &format!("{name} max"),
        );
        close(
            item["bounds"]["size"][2].as_f64().unwrap(),
            5.0,
            &format!("{name} z size"),
        );
        close(volume, parsed.area() * 5.0, &format!("{name} volume"));
    }

    let loops_item = by_name("loops");
    let loops_volume = loops_item["volume"].as_f64().unwrap();
    assert!(
        loops_volume > 0.5 * 40.0 * 30.0 * 5.0 && loops_volume < 40.0 * 30.0 * 5.0,
        "{loops_item}"
    );
    assert!(
        loops_volume < (40.0 * 30.0 - PI * 16.0) * 5.0,
        "loops did not subtract the circular hole: {loops_item}"
    );
    let loops_profile = Profile::parse(&profiles[3].1, "feat:test").unwrap();
    assert_eq!(loops_profile.holes.len(), 3);
    let hole_area = |profile: Value| Profile::parse(&profile, "feat:test").unwrap().area();
    let expected_loops_area = 40.0 * 30.0
        - hole_area(json!({"kind": "circle", "diameter": 8}))
        - hole_area(json!({"kind": "bezier", "points": [[8, 4], [12, 8], [16, 4], [12, 1], [8, 4]]}))
        - hole_area(json!({
            "kind": "bspline",
            "degree": 3,
            "periodic": true,
            "points": [[-14, 5], [-10, 9], [-6, 5], [-10, 1]]
        }));
    close(
        loops_profile.area(),
        expected_loops_area,
        "loops area subtracts every hole",
    );
    assert!(
        loops_item["features"]["feat:loops/inner"]
            .as_array()
            .is_some_and(|values| values.len() >= 3),
        "{loops_item}"
    );

    let local_x = by_name("local_x");
    check_point(&local_x["bounds"]["min"], [0.0, -5.0, -5.0], "local_x min");
    check_point(&local_x["bounds"]["max"], [5.0, 5.0, 5.0], "local_x max");
    check_point(&local_x["bounds"]["size"], [5.0, 10.0, 10.0], "local_x size");
    close(
        local_x["volume"].as_f64().unwrap(),
        PI * 25.0 * 5.0,
        "local_x volume",
    );
    assert_eq!(local_x["face_count"], 3, "{local_x}");
    let local_y = by_name("local_y");
    check_point(&local_y["bounds"]["min"], [-5.0, 0.0, -5.0], "local_y min");
    check_point(&local_y["bounds"]["max"], [5.0, 5.0, 5.0], "local_y max");
    check_point(&local_y["bounds"]["size"], [10.0, 5.0, 10.0], "local_y size");
    close(
        local_y["volume"].as_f64().unwrap(),
        PI * 25.0 * 5.0,
        "local_y volume",
    );
    assert_eq!(local_y["face_count"], 3, "{local_y}");

    let step = request(&mut worker, "export", json!({"format": "STEP"}));
    assert!(step.get("error").is_none(), "{step}");
    let handle = step["result"]["handle"].as_str().unwrap();
    let bytes = std::fs::read(cache.join(handle)).unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(text.starts_with("ISO-10303-21;"));
    assert!(text.contains("/* CADPAD_STEP_METADATA v1 "));
    assert_eq!(text.matches("MANIFOLD_SOLID_BREP").count(), 6);
    std::fs::create_dir_all(project.join("assets")).unwrap();
    std::fs::write(project.join("assets").join("loops.step"), &bytes).unwrap();

    let import_cache = temp_cache();
    let mut imported = Worker::new(import_cache.clone(), "gen-profiles".into());
    let import_plan = json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": [{
            "id": "part:imported",
            "name": "imported",
            "features": [{
                "id": "feat:import",
                "kind": "step_import",
                "operation": "add",
                "params": {"asset": "loops.step"}
            }]
        }],
        "occurrences": [{"id": "occ:imported", "name": "imported", "part": "part:imported"}],
        "outputs": []
    });
    let imported_build = request(
        &mut imported,
        "build",
        json!({"plan": import_plan, "generate_mesh": true, "source_root": project}),
    );
    assert!(imported_build.get("error").is_none(), "{imported_build}");
    let imported_part = &imported_build["result"]["parts"][0];
    let imported_volume = imported_part["volume"].as_f64().unwrap();
    // STEP round-trip currently exports the polyline tessellation for bezier/bspline holes,
    // while `loops_volume` uses exact Gauss-quadrature integration on the retained curves.
    assert!(
        (imported_volume - loops_volume).abs() < 1.0e-4 * loops_volume.abs().max(1.0),
        "imported loops volume: {imported_volume} != {loops_volume}"
    );
    check_point(
        &imported_part["bounds"]["min"],
        loops_item["bounds"]["min"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_f64().unwrap())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap(),
        "imported loops min",
    );
    check_point(
        &imported_part["bounds"]["max"],
        loops_item["bounds"]["max"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_f64().unwrap())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap(),
        "imported loops max",
    );
    assert_eq!(imported_part["topology"]["loose_edges"], 0, "{imported_part}");
    assert!(
        imported_part["features"]["feat:import/body"]
            .as_array()
            .is_some_and(|values| !values.is_empty()),
        "{imported_part}"
    );
    assert_eq!(
        imported_part["step_imports"]["feat:import"]["asset"],
        "loops.step"
    );
    assert_eq!(
        imported_part["step_imports"]["feat:import"]["imported_name"],
        "loops"
    );

    let _ = std::fs::remove_dir_all(cache);
    let _ = std::fs::remove_dir_all(project);
    let _ = std::fs::remove_dir_all(import_cache);
}

#[test]
fn candidate_curve_profiles_meshes_are_watertight_and_axes_map_locally() {
    let mut shapes: Vec<(String, Shape)> = curve_profiles()
        .into_iter()
        .map(|(name, profile)| (name.to_owned(), shape_for(profile, "extrude", 5.0)))
        .collect();
    let local_x = Shape::Extrude(ExtrudeShape::new(
        Profile::parse(&json!({"kind": "circle", "diameter": 10}), "feat:test").unwrap(),
        [0.0, 0.0, 0.0],
        Axis::X,
        5.0,
        false,
        "feat:local_x",
    ));
    let local_y = Shape::Extrude(ExtrudeShape::new(
        Profile::parse(&json!({"kind": "circle", "diameter": 10}), "feat:test").unwrap(),
        [0.0, 0.0, 0.0],
        Axis::Y,
        5.0,
        false,
        "feat:local_y",
    ));
    let bounds_close = |shape: &Shape, expected_min: [f64; 3], expected_max: [f64; 3], label: &str| {
        let bounds = shape.bounds();
        for index in 0..3 {
            assert!(
                (bounds.min[index] - expected_min[index]).abs() < 1.0e-9,
                "{label} min[{index}]: {:?}",
                bounds.min
            );
            assert!(
                (bounds.max[index] - expected_max[index]).abs() < 1.0e-9,
                "{label} max[{index}]: {:?}",
                bounds.max
            );
        }
    };
    bounds_close(&local_x, [0.0, -5.0, -5.0], [5.0, 5.0, 5.0], "local_x");
    bounds_close(&local_y, [-5.0, 0.0, -5.0], [5.0, 5.0, 5.0], "local_y");
    assert_eq!(local_x.bounds().size, [5.0, 10.0, 10.0]);
    assert_eq!(local_y.bounds().size, [10.0, 5.0, 10.0]);
    shapes.push(("local_x".to_owned(), local_x));
    shapes.push(("local_y".to_owned(), local_y));

    for (label, shape) in &shapes {
        let triangles = world_triangles(shape, Pose::IDENTITY);
        assert!(!triangles.is_empty(), "{label}: no triangles");
        check_watertight(&triangles, label);
        let stl = cadpad_candidate_worker::geometry::stl_binary(&triangles);
        let check = cadpad_candidate_worker::mesh::stl_watertight_check(&stl)
            .unwrap_or_else(|| panic!("{label}: STL did not parse"));
        assert!(
            check.is_watertight(),
            "{label}: STL is not watertight: {check:?}"
        );
        let data = cadpad_candidate_worker::geometry::build_mesh_data(
            shape,
            cadpad_candidate_worker::geometry::Mat3::IDENTITY,
            0.1,
        );
        assert_eq!(
            data.triangles_per_face.len(),
            shape.face_count(),
            "{label}: spans"
        );
        assert_eq!(data.face_types.len(), shape.face_count(), "{label}: types");
        assert_eq!(
            data.triangles.len() as u32,
            data.triangles_per_face.iter().sum::<u32>() * 3,
            "{label}: triangle coverage"
        );
    }

    assert!(
        Profile::parse(
            &json!({"kind": "bezier", "points": [[0, 0], [5, 5], [10, 0]], "closed": false}),
            "feat:bad"
        )
        .is_err()
    );
    assert!(
        Profile::parse(
            &json!({"kind": "bspline", "points": [[0, 0], [5, 5], [10, 0]], "degree": 1}),
            "feat:bad"
        )
        .is_err()
    );
}

#[test]
fn bezier_and_bspline_exact_curve_retention_and_gauss_quadrature_volumes() {
    let close_rel = |actual: f64, expected: f64, label: &str| {
        let rel = (actual - expected).abs() / expected.abs().max(1.0);
        assert!(
            rel < 1.0e-6,
            "{label}: actual={actual} expected={expected} rel={rel}"
        );
    };

    // 1. Cubic Bezier with closed-form area = 60.0 and revolve centroid x_c = 15.0.
    let bezier_json = json!({
        "kind": "bezier",
        "points": [[10.0, 0.0], [10.0, 10.0], [20.0, 10.0], [20.0, 0.0]],
        "closed": true
    });
    let bezier_profile = Profile::parse(&bezier_json, "feat:bezier_exact").unwrap();
    let bezier_curve = bezier_profile
        .outer
        .curve()
        .expect("bezier profile must retain exact curve");
    match &bezier_curve {
        ProfileCurve::Bezier {
            control_points,
            closed,
        } => {
            assert_eq!(control_points.len(), 4);
            assert!(*closed);
        }
        other => panic!("expected Bezier curve, got {other:?}"),
    }
    let mid = bezier_curve.eval_at(0.5);
    assert!((mid[0] - 15.0).abs() < 1.0e-12, "mid x = {}", mid[0]);
    assert!((mid[1] - 7.5).abs() < 1.0e-12, "mid y = {}", mid[1]);
    let tan_mid = bezier_curve.tangent_at(0.5);
    assert!(
        (tan_mid[0].abs() - 1.0).abs() < 1.0e-12 && tan_mid[1].abs() < 1.0e-12,
        "tangent at 0.5 = {tan_mid:?}"
    );

    let bezier_extrude = ExtrudeShape::new(
        bezier_profile.clone(),
        [0.0, 0.0, 0.0],
        Axis::Z,
        7.0,
        false,
        "feat:bezier_extrude",
    );
    close_rel(bezier_extrude.volume(), 60.0 * 7.0, "bezier extrude volume");

    let bezier_revolve =
        RevolveShape::new(bezier_profile, [0.0, 0.0, 0.0], Axis::Z, "feat:bezier_revolve").unwrap();
    close_rel(
        bezier_revolve.volume(),
        1800.0 * PI,
        "bezier revolve volume",
    );

    // 2. Clamped quadratic B-spline.
    let bspline_json = json!({
        "kind": "bspline",
        "degree": 2,
        "points": [[10.0, 0.0], [10.0, 10.0], [20.0, 10.0], [20.0, 0.0]],
        "closed": true
    });
    let bspline_profile = Profile::parse(&bspline_json, "feat:bspline_exact").unwrap();
    let bspline_curve = bspline_profile
        .outer
        .curve()
        .expect("bspline profile must retain exact curve");
    match &bspline_curve {
        ProfileCurve::BSpline {
            degree,
            knots,
            control_points,
            closed,
            periodic,
        } => {
            assert_eq!(*degree, 2);
            assert_eq!(control_points.len(), 4);
            assert_eq!(knots.len(), 7);
            assert!(*closed);
            assert!(!*periodic);
        }
        other => panic!("expected BSpline curve, got {other:?}"),
    }
    let mut ref_area_bspline = 0.0;
    let mut ref_qx_bspline = 0.0;
    let steps = 4096usize;
    for i in 0..steps {
        let p0 = bspline_curve.eval_at(i as f64 / steps as f64);
        let p1 = bspline_curve.eval_at((i + 1) as f64 / steps as f64);
        let dy = p1[1] - p0[1];
        let xm = 0.5 * (p0[0] + p1[0]);
        ref_area_bspline += xm * dy;
        ref_qx_bspline += 0.5 * (p0[0] * p0[0] + p0[0] * p1[0] + p1[0] * p1[0]) / 3.0 * dy;
    }
    ref_area_bspline = ref_area_bspline.abs();
    ref_qx_bspline = ref_qx_bspline.abs();

    let bspline_extrude = ExtrudeShape::new(
        bspline_profile.clone(),
        [0.0, 0.0, 0.0],
        Axis::Z,
        5.0,
        false,
        "feat:bspline_extrude",
    );
    close_rel(
        bspline_extrude.volume(),
        ref_area_bspline * 5.0,
        "bspline extrude volume",
    );
    let bspline_revolve = RevolveShape::new(
        bspline_profile,
        [0.0, 0.0, 0.0],
        Axis::Z,
        "feat:bspline_revolve",
    )
    .unwrap();
    close_rel(
        bspline_revolve.volume(),
        2.0 * PI * ref_qx_bspline,
        "bspline revolve volume",
    );

    // 3. Periodic cubic B-spline.
    let periodic_json = json!({
        "kind": "bspline",
        "degree": 3,
        "periodic": true,
        "points": [[15.0, 0.0], [20.0, 5.0], [15.0, 10.0], [10.0, 5.0]]
    });
    let periodic_profile = Profile::parse(&periodic_json, "feat:periodic_bspline").unwrap();
    let periodic_curve = periodic_profile
        .outer
        .curve()
        .expect("periodic bspline must retain exact curve");
    let p_start = periodic_curve.eval_at(0.0);
    let p_end = periodic_curve.eval_at(1.0);
    assert!(
        (p_start[0] - p_end[0]).abs() < 1.0e-12 && (p_start[1] - p_end[1]).abs() < 1.0e-12,
        "periodic bspline endpoints must match: {p_start:?} vs {p_end:?}"
    );
    let mut ref_area_periodic = 0.0;
    let mut ref_qx_periodic = 0.0;
    for i in 0..steps {
        let p0 = periodic_curve.eval_at(i as f64 / steps as f64);
        let p1 = periodic_curve.eval_at((i + 1) as f64 / steps as f64);
        let dy = p1[1] - p0[1];
        ref_area_periodic += 0.5 * (p0[0] + p1[0]) * dy;
        ref_qx_periodic += (p0[0] * p0[0] + p0[0] * p1[0] + p1[0] * p1[0]) / 6.0 * dy;
    }
    ref_area_periodic = ref_area_periodic.abs();
    ref_qx_periodic = ref_qx_periodic.abs();

    let periodic_extrude = ExtrudeShape::new(
        periodic_profile.clone(),
        [0.0, 0.0, 0.0],
        Axis::Z,
        4.0,
        false,
        "feat:periodic_extrude",
    );
    close_rel(
        periodic_extrude.volume(),
        ref_area_periodic * 4.0,
        "periodic bspline extrude volume",
    );
    let periodic_revolve = RevolveShape::new(
        periodic_profile,
        [0.0, 0.0, 0.0],
        Axis::Z,
        "feat:periodic_revolve",
    )
    .unwrap();
    close_rel(
        periodic_revolve.volume(),
        2.0 * PI * ref_qx_periodic,
        "periodic bspline revolve volume",
    );
}
