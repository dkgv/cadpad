//! Circular blade patterns unioned with a coaxial hub and bore, plus the
//! seven-blade fixture rotor built from separate hub and blade definitions.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-rotor-{label}-{}-{}-{}",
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

fn request(worker: &mut Worker, method: &str, params: Value) -> Value {
    worker.handle_request(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-rotor",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-rotor-1",
        "method": method,
        "params": params,
    }))
}

fn add_feature(id: &str, kind: &str, operation: &str, params: Value) -> Value {
    json!({
        "id": id,
        "kind": kind,
        "operation": operation,
        "params": params,
        "suppressed": false,
        "version": 1,
    })
}

fn part(id: &str, features: Vec<Value>) -> Value {
    json!({
        "id": id,
        "name": id,
        "key": id,
        "density_kg_m3": 7850.0,
        "color": null,
        "features": features,
        "references": [],
    })
}

fn plan(parts: Vec<Value>, occurrences: Vec<Value>) -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "document_digest": "test",
        "parameters": {},
        "parts": parts,
        "occurrences": occurrences,
        "outputs": [],
    })
}

fn expected_volume(blades: f64) -> f64 {
    let radius = 20.0_f64;
    let bore_radius = 4.0_f64;
    let height = 8.0_f64;
    let length = 40.0_f64;
    let width = 6.0_f64;
    let strip = width / 2.0 * (radius * radius - (width / 2.0).powi(2)).sqrt()
        + radius * radius * (width / (2.0 * radius)).asin();
    let blade_outside = length * width - strip;
    PI * (radius * radius - bore_radius * bore_radius) * height
        + blades * blade_outside * height
}

fn rotor_plan(blade_count: u32) -> Value {
    plan(
        vec![part(
            "part:rotor",
            vec![
                add_feature(
                    "feat:blade",
                    "extrude",
                    "add",
                    json!({
                        "profile": {
                            "kind": "rectangle",
                            "size": [40, 6],
                            "center": [20, 0]
                        },
                        "height": 8
                    }),
                ),
                add_feature(
                    "feat:blades",
                    "pattern",
                    "add",
                    json!({
                        "kind": "circular",
                        "count": blade_count,
                        "angle": 360.0 / blade_count as f64,
                        "center": [0, 0, 0],
                        "axis": "z"
                    }),
                ),
                add_feature(
                    "feat:hub",
                    "cylinder",
                    "add",
                    json!({"diameter": 40, "height": 8}),
                ),
                add_feature(
                    "feat:bore",
                    "hole",
                    "cut",
                    json!({"diameter": 8, "at": [0, 0], "through": true}),
                ),
            ],
        )],
        vec![json!({"id": "occ:rotor", "name": "rotor", "part": "part:rotor"})],
    )
}

fn build_rotor(label: &str, blade_count: u32) -> (PathBuf, PathBuf, Value) {
    let cache = temp_dir(&format!("{label}-cache"));
    let mut worker = Worker::new(cache.clone(), "gen-rotor".into());
    let built = request(
        &mut worker,
        "build",
        json!({"plan": rotor_plan(blade_count), "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{label}: {built}");
    (cache, temp_dir(&format!("{label}-project")), built["result"]["parts"][0].clone())
}

fn assert_watertight_stl(worker: &mut Worker, cache: &Path) {
    let exported = request(
        worker,
        "export",
        json!({"format": "STL", "pose_version": 0}),
    );
    assert!(exported.get("error").is_none(), "{exported}");
    let bytes = std::fs::read(cache.join(exported["result"]["handle"].as_str().unwrap())).unwrap();
    let check = stl_watertight_check(&bytes).unwrap_or_else(|| panic!("STL parse failed"));
    assert!(check.is_watertight(), "STL not watertight: {check:?}");
}

fn assert_rotor_part(part: &Value, blade_count: u32) {
    let expected = expected_volume(blade_count as f64);
    let volume = part["volume"].as_f64().unwrap();
    assert!(
        (volume - expected).abs() < 1.0e-9 * expected,
        "{blade_count}: {volume} != {expected}"
    );
    assert_eq!(part["topology"]["loose_edges"], 0, "{part}");
    assert_eq!(part["solids"], 1, "{part}");
    assert!(
        part["face_count"].as_u64().unwrap() > 8,
        "{blade_count}: {part}"
    );
    assert_eq!(
        part["face_count"].as_u64().unwrap(),
        (3 + 4 * blade_count) as u64,
        "{blade_count}: {part}"
    );
    let mass = part["mass_kg"].as_f64().unwrap();
    assert!(
        (mass - volume * 1.0e-9 * 7850.0).abs() < 1.0e-9 * volume * 1.0e-9 * 7850.0,
        "{blade_count}: {mass}"
    );
    for role in [
        "feat:blade/side",
        "feat:blades/side",
        "feat:hub/side",
        "feat:bore/wall",
        "top",
        "bottom",
    ] {
        assert!(
            !part["features"][role].as_array().unwrap().is_empty(),
            "{blade_count}: missing {role}: {part}"
        );
    }
    let bounds = &part["bounds"];
    assert_eq!(bounds["min"][2], json!(0.0), "{blade_count}: {part}");
    assert_eq!(bounds["max"][2], json!(8.0), "{blade_count}: {part}");
    assert!(
        (bounds["max"][0].as_f64().unwrap() - 40.0).abs() < 1.0e-9,
        "{blade_count}: {part}"
    );
    assert!(
        bounds["min"][0].as_f64().unwrap() < -30.0,
        "{blade_count}: {part}"
    );
    assert!(
        bounds["max"][1].as_f64().unwrap() > 35.0
            && bounds["max"][1].as_f64().unwrap() <= 40.0 + 1.0e-9,
        "{blade_count}: {part}"
    );
}

#[test]
fn candidate_circular_rotor_blades_union_with_hub_and_bore() {
    let mut fingerprints = Vec::new();
    for blade_count in [7, 9] {
        let (cache, project, rotor_part) = build_rotor("rotor", blade_count);
        assert_rotor_part(&rotor_part, blade_count);
        fingerprints.push(rotor_part["geometry_fingerprint"]["sha256"].clone());

        let mut worker = Worker::new(cache.clone(), "gen-rotor".into());
        let built = request(
            &mut worker,
            "build",
            json!({"plan": rotor_plan(blade_count), "generate_mesh": true}),
        );
        assert!(built.get("error").is_none(), "{built}");
        assert_watertight_stl(&mut worker, &cache);

        let exported = request(
            &mut worker,
            "export",
            json!({"format": "STEP", "pose_version": 0}),
        );
        assert!(exported.get("error").is_none(), "{exported}");
        let bytes = std::fs::read(cache.join(exported["result"]["handle"].as_str().unwrap())).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("ISO-10303-21;"), "{text}");
        assert!(text.contains("/* CADPAD_STEP_METADATA v1 "), "{text}");
        std::fs::create_dir_all(project.join("assets")).unwrap();
        std::fs::write(project.join("assets/rotor.step"), &bytes).unwrap();

        let import_cache = temp_dir("import-cache");
        let mut imported = Worker::new(import_cache, "gen-rotor".into());
        let import_plan = plan(
            vec![part(
                "part:imported",
                vec![add_feature(
                    "feat:import",
                    "step_import",
                    "add",
                    json!({"asset": "rotor.step"}),
                )],
            )],
            vec![json!({"id": "occ:imported", "name": "imported", "part": "part:imported"})],
        );
        let rebuilt = request(
            &mut imported,
            "build",
            json!({"plan": import_plan, "generate_mesh": true, "source_root": project}),
        );
        assert!(rebuilt.get("error").is_none(), "{rebuilt}");
        let imported_volume = rebuilt["result"]["parts"][0]["volume"].as_f64().unwrap();
        assert!(
            (imported_volume - rotor_part["volume"].as_f64().unwrap()).abs()
                < 1.0e-9 * expected_volume(blade_count as f64),
            "{blade_count}: {imported_volume} vs {}",
            rotor_part["volume"]
        );
        let _ = std::fs::remove_dir_all(cache);
        let _ = std::fs::remove_dir_all(project);
    }
    assert_ne!(fingerprints[0], fingerprints[1]);

    let (first_cache, first_project, first) = build_rotor("determinism", 7);
    let (_second_cache, _second_project, second) = build_rotor("determinism", 7);
    assert_eq!(
        first["geometry_fingerprint"]["sha256"],
        second["geometry_fingerprint"]["sha256"]
    );
    let _ = std::fs::remove_dir_all(first_cache);
    let _ = std::fs::remove_dir_all(first_project);
}

#[test]
fn candidate_fixture_rotor_parts_build_with_expected_total_volume() {
    let cache = temp_dir("fixture-cache");
    let mut worker = Worker::new(cache.clone(), "gen-rotor".into());
    let hub_plan = plan(
        vec![part(
            "part:hub",
            vec![
                add_feature(
                    "feat:hub",
                    "cylinder",
                    "add",
                    json!({"diameter": 40, "height": 8}),
                ),
                add_feature(
                    "feat:bore",
                    "hole",
                    "cut",
                    json!({"diameter": 8, "at": [0, 0], "through": true}),
                ),
            ],
        )],
        vec![json!({"id": "occ:hub", "name": "hub", "part": "part:hub"})],
    );
    let hub_built = request(
        &mut worker,
        "build",
        json!({"plan": hub_plan, "generate_mesh": true}),
    );
    assert!(hub_built.get("error").is_none(), "{hub_built}");
    let hub_volume = hub_built["result"]["parts"][0]["volume"].as_f64().unwrap();
    assert!((hub_volume - PI * 3072.0).abs() < 1.0e-9 * PI * 3072.0);

    let mut occurrences = vec![json!({"id": "occ:hub", "name": "hub", "part": "part:hub"})];
    for index in 0..7 {
        occurrences.push(json!({
            "id": if index == 0 {
                "occ:blade".to_owned()
            } else {
                format!("occ:blade[{index}]")
            },
            "name": if index == 0 {
                "blade".to_owned()
            } else {
                format!("blade#{}", index + 1)
            },
            "part": "part:blade",
            "rotation": [0.0, 0.0, 360.0 * index as f64 / 7.0]
        }));
    }
    let fixture_plan = plan(
        vec![
            part(
                "part:hub",
                vec![
                    add_feature(
                        "feat:hub",
                        "cylinder",
                        "add",
                        json!({"diameter": 40, "height": 8}),
                    ),
                    add_feature(
                        "feat:bore",
                        "hole",
                        "cut",
                        json!({"diameter": 8, "at": [0, 0], "through": true}),
                    ),
                ],
            ),
            part(
                "part:blade",
                vec![add_feature(
                    "feat:blade",
                    "extrude",
                    "add",
                    json!({
                        "profile": {
                            "kind": "rectangle",
                            "size": [18, 4],
                            "center": [29, 0]
                        },
                        "height": 8
                    }),
                )],
            ),
        ],
        occurrences,
    );
    let built = request(
        &mut worker,
        "build",
        json!({"plan": fixture_plan, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let parts = built["result"]["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 8);
    let total: f64 = parts
        .iter()
        .map(|part| part["volume"].as_f64().unwrap())
        .sum();
    let expected = PI * 3072.0 + 7.0 * 576.0;
    assert!((total - expected).abs() < 1.0e-4 * expected, "{total} != {expected}");
    for part in parts {
        assert_eq!(part["topology"]["loose_edges"], 0, "{part}");
    }
    assert_watertight_stl(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_circular_rotor_rejects_unsupported_arrangements() {
    let cache = temp_dir("errors-cache");
    let mut worker = Worker::new(cache.clone(), "gen-rotor".into());
    let mut non_z_hub = rotor_plan(7);
    non_z_hub["parts"][0]["features"][2]["params"]["axis"] = json!("x");
    let response = request(
        &mut worker,
        "build",
        json!({"plan": non_z_hub, "generate_mesh": false}),
    );
    assert_eq!(
        response["error"]["data"]["code"],
        "UNSUPPORTED_OPERATION",
        "{response}"
    );
    assert_eq!(response["error"]["data"]["feature"], "feat:hub", "{response}");

    let mut off_center_bore = rotor_plan(7);
    off_center_bore["parts"][0]["features"][3]["params"]["at"] = json!([1, 0]);
    let response = request(
        &mut worker,
        "build",
        json!({"plan": off_center_bore, "generate_mesh": false}),
    );
    assert_eq!(
        response["error"]["data"]["code"],
        "UNSUPPORTED_OPERATION",
        "{response}"
    );
    assert_eq!(response["error"]["data"]["feature"], "feat:bore", "{response}");

    let incomplete = plan(
        vec![part(
            "part:rotor",
            vec![
                add_feature(
                    "feat:blade",
                    "extrude",
                    "add",
                    json!({
                        "profile": {"kind": "rectangle", "size": [40, 6], "center": [20, 0]},
                        "height": 8
                    }),
                ),
                add_feature(
                    "feat:blades",
                    "pattern",
                    "add",
                    json!({"kind": "circular", "count": 7, "center": [0, 0, 0], "axis": "z"}),
                ),
            ],
        )],
        vec![json!({"id": "occ:rotor", "name": "rotor", "part": "part:rotor"})],
    );
    let response = request(
        &mut worker,
        "build",
        json!({"plan": incomplete, "generate_mesh": false}),
    );
    assert_eq!(
        response["error"]["data"]["code"],
        "UNSUPPORTED_OPERATION",
        "{response}"
    );
    let _ = std::fs::remove_dir_all(cache);
}
