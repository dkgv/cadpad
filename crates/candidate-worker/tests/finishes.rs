//! Edge query resolution and chamfer/fillet finish tests.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "cadpad-candidate-finishes-{}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn request(worker: &mut Worker, method: &str, params: Value) -> Value {
    let response = worker.handle_request(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-finishes",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-finishes-1",
        "method": method,
        "params": params,
    }));
    assert_eq!(response["jsonrpc"], "2.0");
    response
}

fn close(actual: f64, expected: f64, label: &str) {
    assert!(
        (actual - expected).abs() <= 1.0e-6 * expected.abs().max(1.0),
        "{label}: actual {actual} expected {expected}"
    );
}

fn plan(features: Value) -> Value {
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

fn build_part(worker: &mut Worker, plan: Value) -> Value {
    let response = request(
        worker,
        "build",
        json!({"plan": plan, "generate_mesh": true}),
    );
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["parts"][0].clone()
}

fn inspect_entity(worker: &mut Worker, entity_id: &str) -> Value {
    let response = request(
        worker,
        "inspect",
        json!({"entities": [{
            "revision": "rev-finishes-1",
            "instance_id": "body",
            "entity_id": entity_id,
        }], "pose_version": 0}),
    );
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["entities"][0].clone()
}

fn mesh_face_types(part: &Value, cache: &Path) -> Vec<u32> {
    let handle = part["mesh"]["buffers"]["face_types"]["handle"]
        .as_str()
        .expect("face_types buffer handle");
    let bytes = std::fs::read(cache.join(handle)).expect("face_types buffer");
    bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
        .collect()
}

fn assert_export_watertight(worker: &mut Worker, cache: &Path) {
    let response = request(
        worker,
        "export",
        json!({"format": "STL", "pose_version": 0}),
    );
    assert!(response.get("error").is_none(), "{response}");
    let bytes = std::fs::read(cache.join(response["result"]["handle"].as_str().unwrap())).unwrap();
    let check = stl_watertight_check(&bytes).expect("STL parses");
    assert!(check.is_watertight(), "{check:?}");
    assert_eq!(check.boundary_edges, 0);
    assert_eq!(check.non_manifold_edges, 0);
    assert_eq!(check.inconsistent_edges, 0);
}

fn hole_rim_plan(diameter: f64) -> Value {
    plan(json!([
        {
            "id": "feat:base",
            "kind": "box",
            "operation": "add",
            "params": {"size": [100.0, 60.0, 5.0], "anchor": "corner"},
        },
        {
            "id": "feat:hole",
            "kind": "hole",
            "operation": "cut",
            "params": {"diameter": diameter, "at": [20.0, 20.0], "axis": "z"},
        },
        {
            "id": "feat:bevel",
            "kind": "chamfer",
            "operation": "add",
            "params": {
                "distance": 1.0,
                "edges": [{"between": ["feat:base/top", "feat:hole/wall"], "count": 1}],
            },
        }
    ]))
}

#[test]
fn plate_hole_rim_chamfer_exact_volume_roles_cone_and_watertight() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    for diameter in [10.0, 6.0, 8.0] {
        let radius = diameter / 2.0;
        let part = build_part(&mut worker, hole_rim_plan(diameter));
        let expected = 100.0 * 60.0 * 5.0 - PI * radius * radius * 5.0 - PI * (radius + 1.0 / 3.0);
        close(part["volume"].as_f64().unwrap(), expected, "plate volume");
        let area = 2.0 * (6000.0 + 500.0 + 300.0)
            - PI * (radius + 1.0) * (radius + 1.0)
            - PI * radius * radius
            + 2.0 * PI * radius * 4.0
            + PI * (2.0 * radius + 1.0) * 2.0_f64.sqrt();
        close(part["area"].as_f64().unwrap(), area, "plate area");
        assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
        assert_eq!(part["bounds"]["max"], json!([100.0, 60.0, 5.0]));
        assert_eq!(part["face_count"], 8);
        assert_eq!(part["edge_count"], 15);
        for role in [
            "feat:base/top",
            "feat:base/x_max",
            "feat:hole/wall",
            "feat:bevel/surface",
        ] {
            assert!(
                part["features"][role]
                    .as_array()
                    .is_some_and(|ids| !ids.is_empty()),
                "missing role {role}: {part}"
            );
        }
        let surface = part["features"]["feat:bevel/surface"][0]
            .as_str()
            .unwrap()
            .to_owned();
        let inspected = inspect_entity(&mut worker, &surface);
        assert_eq!(inspected["surface_type"], "CONE", "{inspected}");
        assert_eq!(inspected["bottom_radius"], json!(radius));
        assert_eq!(inspected["top_radius"], json!(radius + 1.0));
        assert_export_watertight(&mut worker, &cache);
    }
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn box_one_edge_chamfer_exact_volume_faces_and_roles() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [20.0, 20.0, 20.0], "anchor": "corner"},
            },
            {
                "id": "feat:bevel",
                "kind": "chamfer",
                "operation": "add",
                "params": {
                    "distance": 2.0,
                    "edges": [{"between": ["feat:base/top", "feat:base/x_max"], "count": 1}],
                },
            }
        ])),
    );
    close(
        part["volume"].as_f64().unwrap(),
        7960.0,
        "box chamfer volume",
    );
    close(
        part["area"].as_f64().unwrap(),
        2316.0 + 40.0 * 2.0_f64.sqrt(),
        "box chamfer area",
    );
    assert_eq!(part["face_count"], 7);
    assert_eq!(part["edge_count"], 15);
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([20.0, 20.0, 20.0]));
    assert_eq!(part["bounds"]["size"], json!([20.0, 20.0, 20.0]));
    assert!(
        part["features"]["feat:bevel/surface"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty()),
        "{part}"
    );
    assert_eq!(
        part["features"]["feat:base/top"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        part["features"]["feat:base/x_max"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let surface = part["features"]["feat:bevel/surface"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let inspected = inspect_entity(&mut worker, &surface);
    assert_eq!(inspected["surface_type"], "PLANE", "{inspected}");
    let normal = inspected["normal"].as_array().unwrap();
    close(
        normal[0].as_f64().unwrap(),
        2.0_f64.sqrt() / 2.0,
        "normal x",
    );
    close(
        normal[2].as_f64().unwrap(),
        2.0_f64.sqrt() / 2.0,
        "normal z",
    );
    assert_export_watertight(&mut worker, &cache);

    let overridden = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [20.0, 20.0, 20.0], "anchor": "corner"},
            },
            {
                "id": "feat:bevel",
                "kind": "chamfer",
                "operation": "add",
                "params": {
                    "distance": 1.0,
                    "edges": [{
                        "between": ["feat:base/top", "feat:base/x_max"],
                        "count": 1,
                        "distance": 2.0,
                    }],
                },
            }
        ])),
    );
    close(
        overridden["volume"].as_f64().unwrap(),
        7960.0,
        "box chamfer override volume",
    );
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn l_profile_concave_fillet_exact_volume_roles_and_watertight() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:extrude",
                "kind": "extrude",
                "operation": "add",
                "params": {
                    "profile": {
                        "kind": "polygon",
                        "points": [[0, 0], [40, 0], [40, 5], [5, 5], [5, 40], [0, 40]],
                    },
                    "height": 30.0,
                },
            },
            {
                "id": "feat:round",
                "kind": "fillet",
                "operation": "add",
                "params": {
                    "radius": 4.0,
                    "edges": [{"between": ["feat:extrude/inner", "feat:extrude/inner"], "count": 1}],
                },
            }
        ])),
    );
    let expected = 11730.0 - 120.0 * PI;
    close(
        part["volume"].as_f64().unwrap(),
        expected,
        "L fillet volume",
    );
    close(
        part["area"].as_f64().unwrap(),
        5342.0 + 52.0 * PI,
        "L fillet area",
    );
    assert_eq!(part["face_count"], 9);
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([40.0, 40.0, 30.0]));
    assert!(
        part["features"]["feat:round/surface"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty()),
        "{part}"
    );
    assert_eq!(
        part["features"]["feat:extrude/inner"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "{part}"
    );
    assert_eq!(
        part["features"]["feat:extrude/side"]
            .as_array()
            .unwrap()
            .len(),
        7,
        "{part}"
    );
    let surface = part["features"]["feat:round/surface"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let inspected = inspect_entity(&mut worker, &surface);
    assert_eq!(inspected["surface_type"], "CYLINDER", "{inspected}");
    assert_eq!(inspected["radius"], json!(4.0));
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn shell_box_top_open_and_closed_exact_volume_roles_and_watertight() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let base = json!({
        "id": "feat:base",
        "kind": "box",
        "operation": "add",
        "params": {"size": [100.0, 60.0, 20.0], "anchor": "corner"},
    });
    let part = build_part(
        &mut worker,
        plan(json!([
            base,
            {
                "id": "feat:shell",
                "kind": "shell",
                "operation": "add",
                "params": {"thickness": 2.0, "faces": "top"},
            }
        ])),
    );
    close(part["volume"].as_f64().unwrap(), 23232.0, "open shell volume");
    close(part["area"].as_f64().unwrap(), 23872.0, "open shell area");
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([100.0, 60.0, 20.0]));
    assert!(part["face_count"].as_u64().unwrap() > 6, "{part}");
    for role in [
        "feat:base/top",
        "feat:base/bottom",
        "feat:base/x_min",
        "feat:shell/inner",
        "feat:shell/outer",
        "feat:shell/floor",
        "feat:shell/surface",
    ] {
        assert!(
            part["features"][role]
                .as_array()
                .is_some_and(|ids| !ids.is_empty()),
            "missing role {role}: {part}"
        );
    }
    assert_export_watertight(&mut worker, &cache);

    let response = request(
        &mut worker,
        "build",
        json!({
            "plan": plan(json!([
                {
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [100.0, 60.0, 20.0], "anchor": "corner"},
                },
                {
                    "id": "feat:shell",
                    "kind": "shell",
                    "operation": "add",
                    "params": {"thickness": 2.0, "faces": "all"},
                }
            ])),
            "generate_mesh": true,
        }),
    );
    assert_eq!(response["error"]["data"]["code"], "SHELL_FAILED", "{response}");
    assert_eq!(response["error"]["data"]["feature"], "feat:shell", "{response}");
    assert_eq!(response["error"]["data"]["param"], "thickness", "{response}");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn shell_cylinder_top_open_matches_m14_s3() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:base",
                "kind": "cylinder",
                "operation": "add",
                "params": {"diameter": 40.0, "height": 30.0, "at": [0.0, 0.0, 0.0], "axis": "z"},
            },
            {
                "id": "feat:shell",
                "kind": "shell",
                "operation": "add",
                "params": {"thickness": 2.0, "faces": "top"},
            }
        ])),
    );
    close(part["volume"].as_f64().unwrap(), 2928.0 * PI, "S3 volume");
    for (axis, expected_min, expected_max) in [
        ("x", -20.0, 20.0),
        ("y", -20.0, 20.0),
        ("z", 0.0, 30.0),
    ] {
        let index = match axis {
            "x" => 0,
            "y" => 1,
            _ => 2,
        };
        close(part["bounds"]["min"][index].as_f64().unwrap(), expected_min, "S3 min");
        close(part["bounds"]["max"][index].as_f64().unwrap(), expected_max, "S3 max");
    }
    assert_eq!(part["face_count"], 5, "{part}");
    let types = mesh_face_types(&part, &cache);
    assert_eq!(types.iter().filter(|code| **code == 0).count(), 3, "{types:?}");
    assert_eq!(types.iter().filter(|code| **code == 1).count(), 2, "{types:?}");
    let inner = part["features"]["feat:shell/inner"][0].as_str().unwrap();
    let inspected = inspect_entity(&mut worker, inner);
    assert_eq!(inspected["surface_type"], "CYLINDER", "{inspected}");
    assert_eq!(inspected["radius"], json!(18.0), "{inspected}");
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn shell_rounded_box_top_open_matches_m14_s4() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [100.0, 60.0, 40.0], "anchor": "corner"},
            },
            {
                "id": "feat:round",
                "kind": "fillet",
                "operation": "add",
                "params": {"radius": 5.0, "edges": "vertical"},
            },
            {
                "id": "feat:shell",
                "kind": "shell",
                "operation": "add",
                "params": {"thickness": 2.0, "faces": "top"},
            }
        ])),
    );
    close(
        part["volume"].as_f64().unwrap(),
        33080.0 + 658.0 * PI,
        "S4 volume",
    );
    close(part["bounds"]["min"][0].as_f64().unwrap(), 0.0, "S4 min x");
    close(part["bounds"]["min"][1].as_f64().unwrap(), 0.0, "S4 min y");
    close(part["bounds"]["min"][2].as_f64().unwrap(), 0.0, "S4 min z");
    close(part["bounds"]["max"][0].as_f64().unwrap(), 100.0, "S4 max x");
    close(part["bounds"]["max"][1].as_f64().unwrap(), 60.0, "S4 max y");
    close(part["bounds"]["max"][2].as_f64().unwrap(), 40.0, "S4 max z");
    assert_eq!(part["face_count"], 19, "{part}");
    let types = mesh_face_types(&part, &cache);
    assert_eq!(types.iter().filter(|code| **code == 0).count(), 11, "{types:?}");
    assert_eq!(types.iter().filter(|code| **code == 1).count(), 8, "{types:?}");
    let fillet = part["features"]["feat:round/surface"][0].as_str().unwrap();
    let inspected = inspect_entity(&mut worker, fillet);
    assert_eq!(inspected["surface_type"], "CYLINDER", "{inspected}");
    assert_eq!(inspected["radius"], json!(5.0), "{inspected}");
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn shell_extrude_l_profile_matches_m14_s6() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:extrude",
                "kind": "extrude",
                "operation": "add",
                "params": {
                    "profile": {
                        "kind": "polygon",
                        "points": [[0, 0], [40, 0], [40, 5], [5, 5], [5, 40], [0, 40]],
                    },
                    "height": 30.0,
                },
            },
            {
                "id": "feat:shell",
                "kind": "shell",
                "operation": "add",
                "params": {"thickness": 1.0, "faces": "top"},
            }
        ])),
    );
    close(
        part["volume"].as_f64().unwrap(),
        4870.0 + 29.0 * PI / 4.0,
        "S6 volume",
    );
    close(part["bounds"]["min"][0].as_f64().unwrap(), 0.0, "S6 min x");
    close(part["bounds"]["min"][1].as_f64().unwrap(), 0.0, "S6 min y");
    close(part["bounds"]["min"][2].as_f64().unwrap(), 0.0, "S6 min z");
    close(part["bounds"]["max"][0].as_f64().unwrap(), 40.0, "S6 max x");
    close(part["bounds"]["max"][1].as_f64().unwrap(), 40.0, "S6 max y");
    close(part["bounds"]["max"][2].as_f64().unwrap(), 30.0, "S6 max z");
    assert_eq!(part["face_count"], 16, "{part}");
    let types = mesh_face_types(&part, &cache);
    assert_eq!(types.iter().filter(|code| **code == 0).count(), 15, "{types:?}");
    assert_eq!(types.iter().filter(|code| **code == 1).count(), 1, "{types:?}");
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn shell_all_faces_reports_shell_failed_for_box() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let response = request(
        &mut worker,
        "build",
        json!({
            "plan": plan(json!([
                {
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [100.0, 60.0, 40.0], "anchor": "corner"},
                },
                {
                    "id": "feat:shell",
                    "kind": "shell",
                    "operation": "add",
                    "params": {"thickness": 2.0, "faces": "all"},
                }
            ])),
            "generate_mesh": true,
        }),
    );
    assert_eq!(response["error"]["data"]["code"], "SHELL_FAILED", "{response}");
    assert_eq!(response["error"]["data"]["feature"], "feat:shell", "{response}");
    assert_eq!(response["error"]["data"]["param"], "thickness", "{response}");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn shell_sphere_top_publishes_inner_sphere_matches_m14_se3() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:base",
                "kind": "sphere",
                "operation": "add",
                "params": {"diameter": 20.0, "at": [0.0, 0.0, 0.0]},
            },
            {
                "id": "feat:shell",
                "kind": "shell",
                "operation": "add",
                "params": {"thickness": 2.0, "faces": "top"},
            }
        ])),
    );
    close(
        part["volume"].as_f64().unwrap(),
        4.0 * PI * 512.0 / 3.0,
        "SE3 volume",
    );
    for axis in 0..3 {
        close(part["bounds"]["min"][axis].as_f64().unwrap(), -8.0, "SE3 min");
        close(part["bounds"]["max"][axis].as_f64().unwrap(), 8.0, "SE3 max");
    }
    assert_eq!(part["face_count"], 1, "{part}");
    let types = mesh_face_types(&part, &cache);
    assert_eq!(types, vec![3], "{types:?}");
    let inspected = inspect_entity(&mut worker, "face:0");
    assert_eq!(inspected["surface_type"], "SPHERE", "{inspected}");
    assert_eq!(inspected["radius"], json!(8.0), "{inspected}");
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn shell_box_outer_vertical_chamfer_exact_volume_roles_and_watertight() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [100.0, 60.0, 20.0], "anchor": "corner"},
            },
            {
                "id": "feat:shell",
                "kind": "shell",
                "operation": "add",
                "params": {"thickness": 2.0, "faces": "top"},
            },
            {
                "id": "feat:bevel",
                "kind": "chamfer",
                "operation": "add",
                "params": {"distance": 1.0, "edges": "outer_vertical"},
            }
        ])),
    );
    close(
        part["volume"].as_f64().unwrap(),
        23232.0 - 40.0,
        "shell chamfer volume",
    );
    close(
        part["area"].as_f64().unwrap(),
        23821.137084989847,
        "shell chamfer area",
    );
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([100.0, 60.0, 20.0]));
    assert_eq!(part["face_count"], 15);
    for role in ["feat:shell/inner", "feat:shell/floor", "feat:bevel/surface"] {
        assert!(
            part["features"][role]
                .as_array()
                .is_some_and(|ids| !ids.is_empty()),
            "missing role {role}: {part}"
        );
    }
    let surface = part["features"]["feat:bevel/surface"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let inspected = inspect_entity(&mut worker, &surface);
    assert_eq!(inspected["surface_type"], "PLANE", "{inspected}");
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn shell_failures_and_oversized_hole_return_structured_errors() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let response = request(
        &mut worker,
        "build",
        json!({"plan": plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [10.0, 10.0, 10.0], "anchor": "corner"},
            },
            {
                "id": "feat:shell",
                "kind": "shell",
                "operation": "add",
                "params": {"thickness": 100.0, "faces": "top"},
            }
        ])), "generate_mesh": false}),
    );
    assert_eq!(
        response["error"]["data"]["code"], "SHELL_THICKNESS_COLLAPSES",
        "{response}"
    );
    assert_eq!(response["error"]["data"]["feature"], "feat:shell", "{response}");
    assert_eq!(response["error"]["data"]["param"], "thickness", "{response}");
    let message = response["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("Feature `feat:shell` (shell) failed"), "{message}");
    assert!(message.contains("thickness=100"), "{message}");

    let response = request(
        &mut worker,
        "build",
        json!({"plan": plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [10.0, 10.0, 10.0], "anchor": "corner"},
            },
            {
                "id": "feat:shell",
                "kind": "shell",
                "operation": "add",
                "params": {"thickness": 0.0, "faces": "top"},
            }
        ])), "generate_mesh": false}),
    );
    assert_eq!(
        response["error"]["data"]["code"], "INVALID_PARAMETER",
        "{response}"
    );
    assert_eq!(response["error"]["data"]["param"], "thickness", "{response}");

    let response = request(
        &mut worker,
        "build",
        json!({"plan": plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [100.0, 60.0, 20.0], "anchor": "corner"},
            },
            {
                "id": "feat:shell",
                "kind": "shell",
                "operation": "add",
                "params": {"thickness": 2.0, "faces": "top"},
            },
            {
                "id": "feat:bevel",
                "kind": "chamfer",
                "operation": "add",
                "params": {"distance": 1.0, "edges": "outer_vertical"},
            },
            {
                "id": "feat:bad",
                "kind": "hole",
                "operation": "cut",
                "params": {"diameter": 400.0, "at": [50.0, 30.0]},
            }
        ])), "generate_mesh": false}),
    );
    let code = response["error"]["data"]["code"].as_str().unwrap_or_default();
    assert!(!code.is_empty(), "{response}");
    assert_eq!(response["error"]["data"]["feature"], "feat:bad", "{response}");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn edge_query_missing_and_ambiguous_fail_with_structured_codes() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let base = json!([
        {
            "id": "feat:base",
            "kind": "box",
            "operation": "add",
            "params": {"size": [20.0, 20.0, 20.0], "anchor": "corner"},
        }
    ]);
    for (query, code) in [
        (
            json!([{"between": ["feat:base/top", "feat:base/missing"]}]),
            "EDGE_QUERY_MISSING",
        ),
        (
            json!([{"between": ["feat:base/top", "feat:base/y_max"], "count": 2}]),
            "EDGE_QUERY_AMBIGUOUS",
        ),
        (json!([{"of": "feat:base/missing"}]), "EDGE_QUERY_MISSING"),
    ] {
        let mut features = base.clone();
        features.as_array_mut().unwrap().push(json!({
            "id": "feat:bad",
            "kind": "chamfer",
            "operation": "add",
            "params": {"distance": 1.0, "edges": query},
        }));
        let response = request(
            &mut worker,
            "build",
            json!({"plan": plan(features), "generate_mesh": false}),
        );
        assert_eq!(response["error"]["data"]["code"], code, "{response}");
        assert_eq!(
            response["error"]["data"]["feature"], "feat:bad",
            "{response}"
        );
        assert_eq!(response["error"]["data"]["param"], "edges", "{response}");
    }
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn box_hole_pattern_exact_volume_roles_faces_watertight_and_errors() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [100.0, 60.0, 5.0], "anchor": "corner"},
            },
            {
                "id": "feat:holes",
                "kind": "hole_pattern",
                "operation": "cut",
                "params": {
                    "diameter": 8.0,
                    "at": [20.0, 20.0],
                    "columns": 2,
                    "rows": 2,
                    "spacing_x": 40.0,
                    "spacing_y": 20.0,
                },
            }
        ])),
    );
    let r = 4.0;
    let expected_volume = 100.0 * 60.0 * 5.0 - 4.0 * PI * r * r * 5.0;
    close(
        part["volume"].as_f64().unwrap(),
        expected_volume,
        "hole pattern volume",
    );
    let expected_area = 2.0 * (6000.0 + 500.0 + 300.0) - 2.0 * 4.0 * PI * r * r
        + 4.0 * 2.0 * PI * r * 5.0;
    close(
        part["area"].as_f64().unwrap(),
        expected_area,
        "hole pattern area",
    );
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([100.0, 60.0, 5.0]));
    assert_eq!(part["face_count"], 10);
    let area_sum: f64 = part["face_areas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_f64().unwrap())
        .sum();
    close(area_sum, expected_area, "hole pattern face area sum");
    assert_eq!(
        part["features"]["feat:holes/wall"]
            .as_array()
            .unwrap()
            .len(),
        4,
        "{part}"
    );
    assert_eq!(part["features"]["feat:holes/top"], json!(["face:1"]));
    assert_eq!(part["features"]["feat:holes/bottom"], json!(["face:0"]));
    assert_eq!(part["features"]["top"], json!(["face:1"]));
    assert_eq!(part["features"]["bottom"], json!(["face:0"]));
    assert_eq!(part["features"]["feat:base/top"], json!(["face:1"]));
    let walls = part["features"]["feat:holes/wall"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    for wall in &walls {
        let inspected = inspect_entity(&mut worker, wall);
        assert_eq!(inspected["surface_type"], "CYLINDER", "{inspected}");
        assert_eq!(inspected["radius"], json!(4.0), "{inspected}");
        close(
            inspected["area"].as_f64().unwrap(),
            2.0 * PI * r * 5.0,
            "hole wall area",
        );
    }
    assert_export_watertight(&mut worker, &cache);

    for (params, param) in [
        (
            json!({"diameter": 8.0, "at": [98.0, 20.0], "columns": 1, "rows": 1, "spacing_x": 0, "spacing_y": 0}),
            "at",
        ),
        (
            json!({"diameter": 80.0, "at": [50.0, 30.0], "columns": 1, "rows": 1, "spacing_x": 0, "spacing_y": 0}),
            "diameter",
        ),
        (
            json!({"diameter": 8.0, "at": [20.0, 20.0], "columns": 2, "rows": 2, "spacing_x": 4.0, "spacing_y": 20.0}),
            "spacing_x",
        ),
    ] {
        let response = request(
            &mut worker,
            "build",
            json!({"plan": plan(json!([
                {
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [100.0, 60.0, 5.0], "anchor": "corner"},
                },
                {
                    "id": "feat:holes",
                    "kind": "hole_pattern",
                    "operation": "cut",
                    "params": params,
                }
            ])), "generate_mesh": false}),
        );
        assert_eq!(
            response["error"]["data"]["code"], "INVALID_PARAMETER",
            "{response}"
        );
        assert_eq!(response["error"]["data"]["feature"], "feat:holes", "{response}");
        assert_eq!(response["error"]["data"]["param"], param, "{response}");
    }
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn box_outer_vertical_fillet_exact_volume_roles_faces_and_watertight() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let width = 40.0;
    let depth = 30.0;
    let height = 10.0;
    let r = 3.0;
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [width, depth, height], "anchor": "corner"},
            },
            {
                "id": "feat:round",
                "kind": "fillet",
                "operation": "add",
                "params": {"radius": r, "edges": "outer_vertical"},
            }
        ])),
    );
    let cross_area = width * depth - (4.0 - PI) * r * r;
    let outer_perimeter = 2.0 * (width + depth) - 8.0 * r + 2.0 * PI * r;
    close(
        part["volume"].as_f64().unwrap(),
        cross_area * height,
        "fillet volume",
    );
    let expected_area = 2.0 * cross_area + outer_perimeter * height;
    close(
        part["area"].as_f64().unwrap(),
        expected_area,
        "fillet area",
    );
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([width, depth, height]));
    assert_eq!(part["face_count"], 10);
    assert_eq!(part["features"]["feat:base/top"], json!(["face:1"]));
    assert_eq!(part["features"]["feat:base/bottom"], json!(["face:0"]));
    assert_eq!(part["features"]["top"], json!(["face:1"]));
    assert_eq!(part["features"]["bottom"], json!(["face:0"]));
    let surfaces = part["features"]["feat:round/surface"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(surfaces.len(), 4, "{part}");
    for surface in &surfaces {
        let inspected = inspect_entity(&mut worker, surface);
        assert_eq!(inspected["surface_type"], "CYLINDER", "{inspected}");
        assert_eq!(inspected["radius"], json!(r), "{inspected}");
        close(
            inspected["area"].as_f64().unwrap(),
            (PI * r * 0.5) * height,
            "fillet cylinder area",
        );
    }
    let perimeters = part["face_perimeters"].as_array().unwrap();
    for surface in &surfaces {
        let index: usize = surface
            .strip_prefix("face:")
            .unwrap()
            .parse()
            .unwrap();
        close(
            perimeters[index].as_f64().unwrap(),
            2.0 * (PI * r * 0.5) + 2.0 * height,
            "fillet face perimeter",
        );
    }
    assert_export_watertight(&mut worker, &cache);

    let response = request(
        &mut worker,
        "build",
        json!({"plan": plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [10.0, 10.0, 5.0], "anchor": "corner"},
            },
            {
                "id": "feat:round",
                "kind": "fillet",
                "operation": "add",
                "params": {"radius": 6.0, "edges": "outer_vertical"},
            }
        ])), "generate_mesh": false}),
    );
    assert_eq!(
        response["error"]["data"]["code"], "FILLET_RADIUS_TOO_LARGE",
        "{response}"
    );
    assert_eq!(response["error"]["data"]["feature"], "feat:round", "{response}");
    assert_eq!(response["error"]["data"]["param"], "radius", "{response}");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn box_hole_pattern_and_outer_vertical_fillet_combine_exactly() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [100.0, 60.0, 5.0], "anchor": "corner"},
            },
            {
                "id": "feat:holes",
                "kind": "hole_pattern",
                "operation": "cut",
                "params": {
                    "diameter": 8.0,
                    "at": [20.0, 20.0],
                    "columns": 2,
                    "rows": 2,
                    "spacing_x": 40.0,
                    "spacing_y": 20.0,
                },
            },
            {
                "id": "feat:round",
                "kind": "fillet",
                "operation": "add",
                "params": {"radius": 3.0, "edges": "outer_vertical"},
            }
        ])),
    );
    let width = 100.0;
    let depth = 60.0;
    let height = 5.0;
    let fillet_radius = 3.0;
    let hole_radius = 4.0;
    let cross_area = width * depth
        - (4.0 - PI) * fillet_radius * fillet_radius
        - 4.0 * PI * hole_radius * hole_radius;
    let perimeter = 2.0 * (width + depth) - 8.0 * fillet_radius
        + 2.0 * PI * fillet_radius
        + 4.0 * 2.0 * PI * hole_radius;
    close(
        part["volume"].as_f64().unwrap(),
        cross_area * height,
        "combined volume",
    );
    close(
        part["area"].as_f64().unwrap(),
        2.0 * cross_area + perimeter * height,
        "combined area",
    );
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([width, depth, height]));
    assert_eq!(part["face_count"], 14);
    assert_eq!(
        part["features"]["feat:holes/wall"]
            .as_array()
            .unwrap()
            .len(),
        4,
        "{part}"
    );
    assert_eq!(
        part["features"]["feat:round/surface"]
            .as_array()
            .unwrap()
            .len(),
        4,
        "{part}"
    );
    assert!(part["mass_kg"].as_f64().unwrap() > 0.0);
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn assembly_step_export_writes_one_manifold_solid_brep_per_occurrence() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let response = request(
        &mut worker,
        "build",
        json!({"plan": {
            "plan_version": 1,
            "kernel": "cadpad-kernel-0.1",
            "units": "mm",
            "document_digest": "test",
            "parameters": {},
            "parts": [
                {
                    "id": "part:plate",
                    "name": "plate",
                    "key": "plate-key",
                    "density_kg_m3": 7850.0,
                    "color": null,
                    "features": [{
                        "id": "feat:base",
                        "kind": "box",
                        "operation": "add",
                        "params": {"size": [100.0, 60.0, 5.0], "anchor": "corner"},
                    }],
                    "references": [],
                },
                {
                    "id": "part:boss",
                    "name": "boss",
                    "key": "boss-key",
                    "density_kg_m3": 7850.0,
                    "color": null,
                    "features": [{
                        "id": "feat:pin",
                        "kind": "cylinder",
                        "operation": "add",
                        "params": {"diameter": 20.0, "height": 15.0, "at": [0.0, 0.0, 5.0]},
                    }],
                    "references": [],
                }
            ],
            "occurrences": [
                {"id": "occ:plate", "name": "plate", "part": "part:plate"},
                {"id": "occ:boss", "name": "boss", "part": "part:boss", "position": [50.0, 30.0, 0.0]},
            ],
            "outputs": [],
        }, "generate_mesh": false}),
    );
    assert!(response.get("error").is_none(), "{response}");
    let step = request(&mut worker, "export", json!({"format": "STEP", "pose_version": 0}));
    assert!(step.get("error").is_none(), "{step}");
    let handle = step["result"]["handle"].as_str().unwrap();
    let bytes = std::fs::read(cache.join(handle)).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.matches("MANIFOLD_SOLID_BREP").count() >= 2, "{text}");
    assert_eq!(step["result"]["occurrences"].as_array().unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(cache);
}

fn m12_fillet_case(name: &str) -> Option<(Value, f64, Option<f64>, Vec<(u32, usize)>)> {
    let features = match name {
        "F1" => json!([
            {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [20, 20, 20], "anchor": "corner"}},
            {"id": "feat:round", "kind": "fillet", "operation": "add", "params": {"radius": 2, "edges": [{"between": ["feat:base/top", "feat:base/y_min"], "count": 1}]}}
        ]),
        "F3" => json!([
            {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [20, 20, 20], "anchor": "corner"}},
            {"id": "feat:round", "kind": "fillet", "operation": "add", "params": {"radius": 3, "edges": "all"}}
        ]),
        "F4" => json!([
            {"id": "feat:base", "kind": "cylinder", "operation": "add", "params": {"diameter": 20, "height": 20, "at": [0, 0, 0], "axis": "z"}},
            {"id": "feat:round", "kind": "fillet", "operation": "add", "params": {"radius": 2, "edges": [{"between": ["feat:base/top", "feat:base/side"], "count": 1}]}}
        ]),
        "F6" => json!([
            {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [100, 60, 5], "anchor": "corner"}},
            {"id": "feat:hole", "kind": "hole", "operation": "cut", "params": {"diameter": 10, "at": [20, 20], "through": true}},
            {"id": "feat:round", "kind": "fillet", "operation": "add", "params": {"radius": 1, "edges": [{"between": ["feat:base/top", "feat:hole/wall"], "count": 1}]}}
        ]),
        "F7" => json!([
            {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [40, 30, 20], "anchor": "corner"}},
            {"id": "feat:vertical", "kind": "fillet", "operation": "add", "params": {"radius": 3, "edges": "vertical"}},
            {"id": "feat:top", "kind": "fillet", "operation": "add", "params": {"radius": 1, "edges": "top"}}
        ]),
        "F8" => json!([
            {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [20, 20, 20], "anchor": "corner"}},
            {"id": "feat:round", "kind": "fillet", "operation": "add", "params": {"radius": 1, "edges": [
                {"between": ["feat:base/x_max", "feat:base/y_max"], "radius": 1, "count": 1},
                {"between": ["feat:base/x_max", "feat:base/top"], "radius": 2, "count": 1},
                {"between": ["feat:base/y_max", "feat:base/top"], "radius": 3, "count": 1}
            ]}}
        ]),
        "F9" => json!([
            {"id": "feat:extrude", "kind": "extrude", "operation": "add", "params": {"profile": {"kind": "polygon", "points": [[0, 0], [40, 0], [40, 5], [5, 5], [5, 40], [0, 40]]}, "height": 30}},
            {"id": "feat:round", "kind": "fillet", "operation": "add", "params": {"radius": 4, "edges": [
                {"between": ["feat:extrude/inner", "feat:extrude/inner"], "radius": 4, "count": 1},
                {"of": "feat:extrude/end", "radius": 1}
            ]}}
        ]),
        _ => return None,
    };
    let (volume, area, faces): (f64, Option<f64>, Vec<(u32, usize)>) = match name {
        "F1" => (7920.0 + 20.0 * PI, None, vec![(0, 6), (1, 1)]),
        "F3" => (
            6272.0 + 414.0 * PI,
            Some(1176.0 + 288.0 * PI),
            vec![(0, 6), (1, 12), (3, 8)],
        ),
        "F4" => (
            2000.0 * PI
                - 2.0
                    * PI
                    * (10.0 - 2.0 * (10.0 - 3.0 * PI) / (12.0 - 3.0 * PI))
                    * (4.0 - PI),
            None,
            vec![(0, 2), (1, 1), (4, 1)],
        ),
        "F6" => (
            30000.0
                - 125.0 * PI
                - 2.0
                    * PI
                    * (5.0 + (10.0 - 3.0 * PI) / (12.0 - 3.0 * PI))
                    * (1.0 - PI / 4.0),
            None,
            vec![(0, 6), (1, 1), (4, 1)],
        ),
        "F7" => (
            23816.848900835794,
            Some(5023.217035023471),
            vec![],
        ),
        "F8" => (
            7941.027587050049,
            Some(2344.1579280773785),
            vec![],
        ),
        "F9" => (
            11319.44507456788,
            Some(5436.830336775445),
            vec![],
        ),
        _ => unreachable!(),
    };
    Some((plan(features), volume, area, faces))
}

#[test]
fn candidate_m12_fillet_fixtures_exact_and_watertight() {
    for name in ["F1", "F3", "F4", "F6", "F7", "F8", "F9"] {
        let (plan_value, volume, area, faces) = m12_fillet_case(name).unwrap();
        let cache = temp_cache();
        let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
        let part = build_part(&mut worker, plan_value);
        let actual_volume = part["volume"].as_f64().unwrap();
        let actual_area = part["area"].as_f64().unwrap();
        assert!(
            (actual_volume - volume).abs() <= 1.0e-6 * volume.max(1.0),
            "{name} volume: actual {actual_volume} expected {volume} part={part}"
        );
        if let Some(area) = area {
            assert!(
                (actual_area - area).abs() <= 1.0e-6 * area.max(1.0),
                "{name} area: actual {actual_area} expected {area} part={part}"
            );
        }
        if !faces.is_empty() {
            let types = mesh_face_types(&part, &cache);
            for (code, count) in faces {
                assert_eq!(
                    types.iter().filter(|value| **value == code).count(),
                    count,
                    "{name} face type {code} ({types:?})"
                );
            }
        }
        let expected_roles: Vec<(&str, usize)> = match name {
            "F1" => vec![
                ("feat:base/x_min", 1),
                ("feat:base/x_max", 1),
                ("feat:base/y_min", 1),
                ("feat:base/y_max", 1),
                ("feat:base/bottom", 1),
                ("feat:base/top", 1),
                ("top", 1),
                ("bottom", 1),
                ("feat:round/surface", 1),
            ],
            "F3" => vec![
                ("feat:base/x_min", 1),
                ("feat:base/x_max", 1),
                ("feat:base/y_min", 1),
                ("feat:base/y_max", 1),
                ("feat:base/bottom", 1),
                ("feat:base/top", 1),
                ("top", 1),
                ("bottom", 1),
                ("feat:round/surface", 20),
            ],
            "F4" => vec![
                ("feat:base/side", 1),
                ("feat:base/top", 1),
                ("feat:base/bottom", 1),
                ("top", 1),
                ("bottom", 1),
                ("feat:round/surface", 2),
            ],
            "F6" => vec![
                ("feat:base/x_min", 1),
                ("feat:base/x_max", 1),
                ("feat:base/y_min", 1),
                ("feat:base/y_max", 1),
                ("feat:base/top", 1),
                ("feat:base/bottom", 1),
                ("top", 1),
                ("bottom", 1),
                ("feat:hole/top", 1),
                ("feat:hole/bottom", 1),
                ("feat:hole/wall", 1),
                ("feat:round/surface", 2),
            ],
            "F7" => vec![
                ("feat:base/x_min", 1),
                ("feat:base/x_max", 1),
                ("feat:base/y_min", 1),
                ("feat:base/y_max", 1),
                ("feat:base/top", 1),
                ("feat:base/bottom", 1),
                ("top", 1),
                ("bottom", 1),
                ("feat:vertical/surface", 12),
                ("feat:top/surface", 12),
            ],
            "F8" => vec![
                ("feat:base/x_min", 1),
                ("feat:base/x_max", 1),
                ("feat:base/y_min", 1),
                ("feat:base/y_max", 1),
                ("feat:base/top", 1),
                ("feat:base/bottom", 1),
                ("top", 1),
                ("bottom", 1),
                ("feat:round/surface", 4),
            ],
            "F9" => vec![
                ("feat:extrude/start", 1),
                ("feat:extrude/end", 1),
                ("feat:extrude/side", 14),
                ("feat:extrude/inner", 2),
                ("top", 1),
                ("bottom", 1),
                ("feat:round/surface", 8),
            ],
            _ => Vec::new(),
        };
        for (key, count) in expected_roles {
            assert_eq!(
                part["features"][key].as_array().map(Vec::len).unwrap_or(0),
                count,
                "{name} role {key}: part={part}"
            );
        }
        assert_export_watertight(&mut worker, &cache);
        let _ = std::fs::remove_dir_all(cache);
    }
}

#[test]
fn candidate_m12_fillet_errors_report_expected_codes_features_and_params() {
    let cases = [
        (
            "FE1",
            json!([
                {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [20, 20, 20], "anchor": "corner"}},
                {"id": "feat:round", "kind": "fillet", "operation": "add", "params": {"radius": 25, "edges": [{"between": ["feat:base/top", "feat:base/y_min"], "count": 1}]}}
            ]),
            "FILLET_RADIUS_TOO_LARGE",
            "feat:round",
            "radius",
        ),
        (
            "FE2",
            json!([
                {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [40, 6, 20], "anchor": "corner"}},
                {"id": "feat:round", "kind": "fillet", "operation": "add", "params": {"radius": 4, "edges": [{"between": ["feat:base/top", "feat:base/y_min"], "count": 1}, {"between": ["feat:base/top", "feat:base/y_max"], "count": 1}]}}
            ]),
            "FILLET_OVERLAP",
            "feat:round",
            "radius",
        ),
        (
            "FE3",
            json!([
                {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [20, 20, 20], "anchor": "corner"}},
                {"id": "feat:round", "kind": "fillet", "operation": "add", "params": {"radius": 2, "edges": [{"between": ["feat:base/top", "feat:base/y_min"], "count": 1}]}},
                {"id": "feat:seam", "kind": "fillet", "operation": "add", "params": {"radius": 1, "edges": [{"between": ["feat:base/top", "feat:round/surface"], "count": 1}]}}
            ]),
            "FILLET_EDGE_SMOOTH",
            "feat:seam",
            "edges",
        ),
    ];
    for (name, features, code, feature, param) in cases {
        let cache = temp_cache();
        let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
        let response = request(
            &mut worker,
            "build",
            json!({"plan": plan(features), "generate_mesh": true}),
        );
        assert_eq!(response["error"]["data"]["code"], code, "{name}: {response}");
        assert_eq!(response["error"]["data"]["feature"], feature, "{name}: {response}");
        assert_eq!(response["error"]["data"]["param"], param, "{name}: {response}");
        let _ = std::fs::remove_dir_all(cache);
    }
}

#[test]
fn shell_small_fillet_box_top_open_matches_m14_s5() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let part = build_part(
        &mut worker,
        plan(json!([
            {
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [100.0, 60.0, 40.0], "anchor": "corner"},
            },
            {
                "id": "feat:round",
                "kind": "fillet",
                "operation": "add",
                "params": {"radius": 1.0, "edges": "vertical"},
            },
            {
                "id": "feat:shell",
                "kind": "shell",
                "operation": "add",
                "params": {"thickness": 2.0, "faces": "top"},
            }
        ])),
    );
    close(part["volume"].as_f64().unwrap(), 35552.0 + 40.0 * PI, "S5 volume");
    assert_eq!(part["face_count"], 15, "{part}");
    let types = mesh_face_types(&part, &cache);
    assert_eq!(types.iter().filter(|code| **code == 0).count(), 11, "{types:?}");
    assert_eq!(types.iter().filter(|code| **code == 1).count(), 4, "{types:?}");
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn shell_prism_edge_face_incidence_is_populated() {
    use cadpad_candidate_worker::geometry::Axis;
    use cadpad_candidate_worker::profile::{ExtrudeShape, Profile, ProfileLoop, ProfileSegment};
    use cadpad_candidate_worker::shell::{ShellPrismBaseKind, ShellPrismShape};

    let pts = [[0.0, 0.0], [40.0, 0.0], [40.0, 5.0], [5.0, 5.0], [5.0, 40.0], [0.0, 40.0]];
    let segments = (0..pts.len())
        .map(|i| ProfileSegment::Line {
            start: pts[i],
            end: pts[(i + 1) % pts.len()],
        })
        .collect();
    let profile = Profile {
        outer: ProfileLoop { segments },
        holes: Vec::new(),
    };
    let extrude = ExtrudeShape::new(profile, [0.0, 0.0, 0.0], Axis::Z, 30.0, false, "feat:extrude");
    let shell = ShellPrismShape::from_extrude(
        &extrude,
        1.0,
        "top",
        "feat:shell",
        ShellPrismBaseKind::Extrude,
        None,
    )
    .expect("L-profile shell builds");
    let incidence = shell.edge_face_incidence();
    assert_eq!(incidence.len(), shell.edge_count());
    for (edge_idx, faces) in incidence.iter().enumerate() {
        assert_eq!(faces.len(), 2, "edge {edge_idx} must have 2 incident faces: {faces:?}");
        assert_ne!(faces[0], faces[1], "edge {edge_idx} incident faces must be distinct");
        assert!(faces[0] < shell.face_count() && faces[1] < shell.face_count());
    }
}

#[test]
fn shell_m14_500_seed_v2_sweep_on_s1_s4_s6() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let mut rng_state: u64 = 0x5EED_CAFE_BEEF_1234;
    let mut next_u01 = || -> f64 {
        rng_state ^= rng_state << 13;
        rng_state ^= rng_state >> 7;
        rng_state ^= rng_state << 17;
        (rng_state as f64) / (u64::MAX as f64)
    };
    let mut successes = 0usize;
    let mut collapses = 0usize;
    for seed in 0..500usize {
        let variant = seed % 3;
        let u = next_u01();
        let (features, min_extent, outer_volume) = match variant {
            0 => {
                // S1: Box 100x60x40
                let min_extent = 40.0_f64;
                let t = 0.01 + u * (0.6 * min_extent - 0.01);
                (
                    json!([
                        {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [100.0, 60.0, 40.0], "anchor": "corner"}},
                        {"id": "feat:shell", "kind": "shell", "operation": "add", "params": {"thickness": t, "faces": "top"}}
                    ]),
                    min_extent,
                    240000.0,
                )
            }
            1 => {
                // S4: Rounded box 100x60x40 r=5
                let min_extent = 40.0_f64;
                let t = 0.01 + u * (0.6 * min_extent - 0.01);
                (
                    json!([
                        {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [100.0, 60.0, 40.0], "anchor": "corner"}},
                        {"id": "feat:round", "kind": "fillet", "operation": "add", "params": {"radius": 5.0, "edges": "vertical"}},
                        {"id": "feat:shell", "kind": "shell", "operation": "add", "params": {"thickness": t, "faces": "top"}}
                    ]),
                    min_extent,
                    240000.0 - 40.0 * (100.0 - 25.0 * PI),
                )
            }
            _ => {
                // S6: Extrude L-profile (leg width 5, height 30)
                let min_extent = 5.0_f64;
                let t = 0.01 + u * (0.6 * min_extent - 0.01);
                (
                    json!([
                        {"id": "feat:extrude", "kind": "extrude", "operation": "add", "params": {"profile": {"kind": "polygon", "points": [[0, 0], [40, 0], [40, 5], [5, 5], [5, 40], [0, 40]]}, "height": 30}},
                        {"id": "feat:shell", "kind": "shell", "operation": "add", "params": {"thickness": t, "faces": "top"}}
                    ]),
                    min_extent,
                    11250.0,
                )
            }
        };
        let _ = min_extent;
        let response = request(
            &mut worker,
            "build",
            json!({"plan": plan(features), "generate_mesh": false}),
        );
        if response.get("error").is_none() {
            let vol = response["result"]["parts"][0]["volume"].as_f64().unwrap();
            assert!(
                vol.is_finite() && vol > 0.0 && vol < outer_volume,
                "seed {seed}: invalid volume {vol}"
            );
            successes += 1;
        } else {
            assert_eq!(
                response["error"]["data"]["code"], "SHELL_THICKNESS_COLLAPSES",
                "seed {seed}: unexpected error {response}"
            );
            let msg = response["error"]["message"].as_str().unwrap_or_default();
            assert!(
                msg.contains("minimum wall supported by the part is"),
                "seed {seed}: missing measured wall in {msg}"
            );
            collapses += 1;
        }
    }
    assert!(successes > 0 && collapses > 0, "expected both successes and collapses: {successes}/{collapses}");
    let _ = std::fs::remove_dir_all(cache);
}

/// Volume a 45 degree rim chamfer of size `d` removes from a circular wall of
/// radius `r`: the corner triangle swept about the axis at its centroid.
fn rim_chamfer_volume(r: f64, d: f64, outer: bool) -> f64 {
    let centroid = if outer { r - d / 3.0 } else { r + d / 3.0 };
    0.5 * d * d * 2.0 * PI * centroid
}

fn washer(hole_at: [f64; 2], axis: &str, edges: Value) -> Value {
    plan(json!([
        {"id": "feat:ring", "kind": "extrude", "operation": "add", "suppressed": false, "version": 1,
         "params": {"profile": {"kind": "circle", "diameter": 51.8,
                                "holes": [{"kind": "circle", "diameter": 8.4, "center": hole_at}]},
                    "height": 11.2, "axis": axis, "at": [3.0, -2.0, 5.0]}},
        {"id": "feat:chamfer", "kind": "chamfer", "suppressed": false, "version": 1,
         "params": {"distance": 0.4, "edges": edges}},
    ]))
}

#[test]
fn circular_extrude_rim_chamfers_exact_volume_and_watertight() {
    let (big, small, h, d) = (25.9, 4.2, 11.2, 0.4);
    let plain = PI * (big * big - small * small) * h;
    let all = plain - 2.0 * rim_chamfer_volume(big, d, true) - 2.0 * rim_chamfer_volume(small, d, false);
    let cases = [
        ("concentric, all edges, z", [0.0, 0.0], "z", json!("all"), all),
        ("concentric, all edges, x", [0.0, 0.0], "x", json!("all"), all),
        ("off-centre hole, all edges", [9.0, 4.0], "z", json!("all"), all),
        ("concentric, top rims", [0.0, 0.0], "z", json!("top"),
         plain - rim_chamfer_volume(big, d, true) - rim_chamfer_volume(small, d, false)),
    ];
    for (label, hole_at, axis, edges, expected) in cases {
        let cache = temp_cache();
        let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
        let part = build_part(&mut worker, washer(hole_at, axis, edges));
        close(part["volume"].as_f64().unwrap(), expected, label);
        // The removed hole pulls the centroid away from it, in the profile
        // plane at the extrude's `at`.
        let centroid_x = part["centroid"][0].as_f64().unwrap();
        if hole_at[0] != 0.0 {
            assert!(centroid_x < 3.0 - 1.0e-3, "{label}: centroid x {centroid_x}");
        } else if axis == "z" {
            close(centroid_x, 3.0, label);
        }
        assert_export_watertight(&mut worker, &cache);
        let _ = std::fs::remove_dir_all(cache);
    }
}

#[test]
fn circular_extrude_chamfer_too_large_is_reported() {
    let cache = temp_cache();
    let mut worker = Worker::new(cache.clone(), "gen-finishes".into());
    let mut too_big = washer([0.0, 0.0], "z", json!("all"));
    too_big["parts"][0]["features"][1]["params"]["distance"] = json!(6.0);
    let response = request(&mut worker, "build", json!({"plan": too_big, "generate_mesh": false}));
    assert_eq!(response["error"]["data"]["code"], "CHAMFER_DISTANCE_TOO_LARGE", "{response}");
    let _ = std::fs::remove_dir_all(cache);
}
