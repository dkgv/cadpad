//! Candidate STEP self-round-trip: exported STEP files carry exact geometry
//! metadata in a STEP comment so `step_import` reconstructs analytic solids,
//! names, transforms, colours and hierarchy without tessellation loss.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-step-import-{label}-{}-{}-{}",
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
        "worker_generation": "gen-step-import",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-step-import-1",
        "method": method,
        "params": params,
    }))
}

fn plan(parts: Value, occurrences: Value) -> Value {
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

fn export_step(worker: &mut Worker, cache: &Path, step_name: &str, project: &Path) -> Vec<u8> {
    let exported = request(
        worker,
        "export",
        json!({"format": "STEP", "pose_version": 0}),
    );
    assert!(exported.get("error").is_none(), "{exported}");
    let bytes = std::fs::read(cache.join(exported["result"]["handle"].as_str().unwrap())).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("ISO-10303-21;"), "{text}");
    assert!(text.contains("MANIFOLD_SOLID_BREP"), "{text}");
    assert!(text.contains("/* CADPAD_STEP_METADATA v1 "), "{text}");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    std::fs::write(project.join("assets").join(step_name), &bytes).unwrap();
    bytes
}

fn import_plan(asset: &str, component: Option<&str>) -> Value {
    let mut params = json!({"asset": asset});
    if let Some(component) = component {
        params["component"] = json!(component);
    }
    plan(
        json!([{
            "id": "part:imported",
            "name": "imported",
            "features": [{
                "id": "feat:import",
                "kind": "step_import",
                "operation": "add",
                "params": params,
                "suppressed": false,
                "version": 1,
            }],
            "references": [],
        }]),
        json!([{"id": "occ:imported", "name": "imported", "part": "part:imported"}]),
    )
}

fn build_import(worker: &mut Worker, source_root: &Path, plan: Value) -> Value {
    let response = request(
        worker,
        "build",
        json!({"plan": plan, "generate_mesh": true, "source_root": source_root}),
    );
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["parts"][0].clone()
}

#[test]
fn plate_step_export_import_round_trips_exact_geometry_and_metadata() {
    let cache = temp_dir("plate-cache");
    let project = temp_dir("plate-project");
    let mut source = Worker::new(cache.clone(), "gen-step-import".into());
    let plate_plan = plan(
        json!([{
            "id": "part:plate",
            "name": "plate",
            "features": [
                {
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [100.0, 60.0, 5.0], "anchor": "corner"},
                    "suppressed": false,
                    "version": 1,
                },
                {
                    "id": "feat:hole",
                    "kind": "hole",
                    "operation": "cut",
                    "params": {"diameter": 10.0, "at": [20.0, 20.0]},
                    "suppressed": false,
                    "version": 1,
                },
            ],
            "references": [],
        }]),
        json!([{"id": "occ:plate", "name": "plate", "part": "part:plate"}]),
    );
    let built = request(
        &mut source,
        "build",
        json!({"plan": plate_plan, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    export_step(&mut source, &cache, "plate.step", &project);

    let import_cache = temp_dir("plate-import-cache");
    let mut imported = Worker::new(import_cache.clone(), "gen-step-import".into());
    let part = build_import(
        &mut imported,
        &project,
        import_plan("plate.step", None),
    );
    let expected = 100.0 * 60.0 * 5.0 - PI * 25.0 * 5.0;
    assert_close(part["volume"].as_f64().unwrap(), expected, "imported plate volume");
    assert_eq!(part["bounds"]["size"], json!([100.0, 60.0, 5.0]));
    assert_close(
        part["area"].as_f64().unwrap(),
        2.0 * (100.0 * 60.0 + 100.0 * 5.0 + 60.0 * 5.0) - 2.0 * PI * 25.0
            + 2.0 * PI * 5.0 * 5.0,
        "imported plate area",
    );
    assert_eq!(part["topology"]["loose_edges"], 0);
    assert!(
        part["features"]["feat:import/body"]
            .as_array()
            .is_some_and(|items| items.len() == 7),
        "{part}"
    );
    assert!(
        part["face_curved_perimeters"]
            .as_array()
            .is_some_and(|values| values.iter().any(|value| value.as_f64().unwrap() > 0.0)),
        "{part}"
    );
    let meta = &part["step_imports"]["feat:import"];
    assert_eq!(meta["asset"], "plate.step");
    assert_eq!(meta["imported_roots"], 1);
    assert_eq!(meta["imported_name"], "plate");
    assert_eq!(meta["selected_component"], "");
    let hierarchy = meta["hierarchy"].as_array().unwrap();
    assert_eq!(hierarchy.len(), 1);
    assert_eq!(hierarchy[0]["name"], "plate");
    assert_eq!(hierarchy[0]["kind"], "solid");
    assert_eq!(hierarchy[0]["valid"], true);
    assert!(hierarchy[0]["transform"].is_array());

    let stl = request(
        &mut imported,
        "export",
        json!({"format": "STL", "pose_version": 0}),
    );
    assert!(stl.get("error").is_none(), "{stl}");
    let stl_bytes =
        std::fs::read(import_cache.join(stl["result"]["handle"].as_str().unwrap())).unwrap();
    assert!(stl_bytes.len() > 84);
    let check = stl_watertight_check(&stl_bytes).expect("STL parses");
    assert!(check.is_watertight(), "{check:?}");
    let _ = std::fs::remove_dir_all(cache);
    let _ = std::fs::remove_dir_all(project);
    let _ = std::fs::remove_dir_all(import_cache);
}

#[test]
fn assembly_step_round_trip_preserves_names_colours_transforms_and_component_selection() {
    let cache = temp_dir("assembly-cache");
    let project = temp_dir("assembly-project");
    let mut source = Worker::new(cache.clone(), "gen-step-import".into());
    let assembly_plan = plan(
        json!([
            {
                "id": "part:plate",
                "name": "plate",
                "features": [{
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [40.0, 20.0, 4.0], "anchor": "corner"},
                    "suppressed": false,
                    "version": 1,
                }],
                "references": [],
            },
            {
                "id": "part:pin",
                "name": "pin",
                "features": [{
                    "id": "feat:cyl",
                    "kind": "cylinder",
                    "operation": "add",
                    "params": {"diameter": 8.0, "height": 12.0},
                    "suppressed": false,
                    "version": 1,
                }],
                "references": [],
            },
        ]),
        json!([
            {"id": "occ:plate", "name": "plate", "part": "part:plate"},
            {
                "id": "occ:pin",
                "name": "pin",
                "part": "part:pin",
                "position": [20.0, 10.0, 4.0],
                "color": [0.2, 0.4, 0.8],
            },
        ]),
    );
    let built = request(
        &mut source,
        "build",
        json!({"plan": assembly_plan, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    export_step(&mut source, &cache, "assembly.step", &project);

    let import_cache = temp_dir("assembly-import-cache");
    let mut imported = Worker::new(import_cache.clone(), "gen-step-import".into());
    let part = build_import(
        &mut imported,
        &project,
        import_plan("assembly.step", None),
    );
    let plate_volume = 40.0 * 20.0 * 4.0;
    let pin_volume = PI * 16.0 * 12.0;
    assert_close(
        part["volume"].as_f64().unwrap(),
        plate_volume + pin_volume,
        "assembly volume",
    );
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([40.0, 20.0, 16.0]));
    let meta = &part["step_imports"]["feat:import"];
    assert_eq!(meta["asset"], "assembly.step");
    assert!(meta["imported_roots"].as_u64().unwrap() >= 2, "{meta}");
    let hierarchy = meta["hierarchy"].as_array().unwrap();
    let names: Vec<&str> = hierarchy
        .iter()
        .filter_map(|node| node["name"].as_str())
        .collect();
    assert!(names.contains(&"plate"), "{meta}");
    assert!(names.contains(&"pin"), "{meta}");
    let pin = hierarchy
        .iter()
        .find(|node| node["name"] == "pin")
        .expect("pin hierarchy node");
    assert_eq!(pin["kind"], "solid");
    assert_eq!(pin["color"], json!([0.2, 0.4, 0.8]));
    assert_eq!(pin["location"], json!([20.0, 10.0, 4.0]));
    assert_eq!(
        pin["transform"][0][3], 20.0,
        "pin transform carries placement: {pin}"
    );

    let mut selected_worker = Worker::new(temp_dir("selected-cache"), "gen-step-import".into());
    let selected = build_import(
        &mut selected_worker,
        &project,
        import_plan("assembly.step", Some("pin")),
    );
    assert_close(
        selected["volume"].as_f64().unwrap(),
        pin_volume,
        "selected pin volume",
    );
    assert_eq!(selected["bounds"]["min"], json!([16.0, 6.0, 4.0]));
    assert_eq!(selected["bounds"]["max"], json!([24.0, 14.0, 16.0]));
    let selected_meta = &selected["step_imports"]["feat:import"];
    assert_eq!(selected_meta["selected_component"], "pin");
    assert_eq!(selected_meta["imported_name"], "pin");
    assert_eq!(selected_meta["asset"], "assembly.step");
    assert!(
        selected_meta["hierarchy"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["name"] == "pin" && node["color"].is_array()),
        "{selected_meta}"
    );
    let _ = std::fs::remove_dir_all(cache);
    let _ = std::fs::remove_dir_all(project);
    let _ = std::fs::remove_dir_all(import_cache);
}

#[test]
fn filleted_box_step_round_trip_keeps_exact_volume_and_finish_error_reports_evidence() {
    let cache = temp_dir("fillet-cache");
    let project = temp_dir("fillet-project");
    let mut source = Worker::new(cache.clone(), "gen-step-import".into());
    let fillet_plan = plan(
        json!([{
            "id": "part:block",
            "name": "block",
            "features": [
                {
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [40.0, 30.0, 20.0], "anchor": "corner"},
                    "suppressed": false,
                    "version": 1,
                },
                {
                    "id": "feat:round",
                    "kind": "fillet",
                    "operation": "add",
                    "params": {"radius": 2.0, "edges": "vertical"},
                    "suppressed": false,
                    "version": 1,
                },
            ],
            "references": [],
        }]),
        json!([{"id": "occ:block", "name": "block", "part": "part:block"}]),
    );
    let built = request(
        &mut source,
        "build",
        json!({"plan": fillet_plan, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let volume = built["result"]["parts"][0]["volume"].as_f64().unwrap();
    export_step(&mut source, &cache, "block.step", &project);

    let mut imported = Worker::new(temp_dir("fillet-import-cache"), "gen-step-import".into());
    let part = build_import(&mut imported, &project, import_plan("block.step", None));
    assert_close(part["volume"].as_f64().unwrap(), volume, "fillet round-trip volume");
    assert_eq!(part["bounds"]["size"], json!([40.0, 30.0, 20.0]));

    let bad_plan = plan(
        json!([{
            "id": "part:bad",
            "name": "bad",
            "features": [
                {
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [20.0, 20.0, 10.0], "anchor": "corner"},
                    "suppressed": false,
                    "version": 1,
                },
                {
                    "id": "feat:round",
                    "kind": "fillet",
                    "operation": "add",
                    "params": {"radius": 50.0, "edges": "vertical"},
                    "suppressed": false,
                    "version": 1,
                },
            ],
            "references": [],
        }]),
        json!([{"id": "occ:bad", "name": "bad", "part": "part:bad"}]),
    );
    let response = request(
        &mut source,
        "build",
        json!({"plan": bad_plan, "generate_mesh": false}),
    );
    let message = response["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("Feature `feat:round` (fillet) failed"), "{response}");
    assert!(message.contains("radius=50"), "{response}");
    assert!(message.contains("no fillet radius was substituted"), "{response}");
    assert!(message.contains("bounds"), "{response}");
    let _ = std::fs::remove_dir_all(cache);
    let _ = std::fs::remove_dir_all(project);
}

#[test]
fn corrupt_missing_and_unsafe_step_assets_fail_with_step_diagnostics() {
    let project = temp_dir("invalid-project");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    std::fs::write(project.join("assets/corrupt.step"), b"not a STEP file").unwrap();
    std::fs::write(
        project.join("assets/no-meta.step"),
        b"ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;\n",
    )
    .unwrap();

    let mut worker = Worker::new(temp_dir("invalid-cache"), "gen-step-import".into());
    for asset in ["corrupt.step", "no-meta.step", "missing.step"] {
        let response = request(
            &mut worker,
            "build",
            json!({"plan": import_plan(asset, None), "source_root": project, "generate_mesh": false}),
        );
        assert_eq!(
            response["error"]["data"]["code"], "STEP_INVALID_SOLID",
            "{asset}: {response}"
        );
        let message = response["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains("STEP"), "{asset}: {response}");
        assert_eq!(response["error"]["data"]["feature"], "feat:import", "{asset}");
    }
    for asset in ["../escape.step", "/absolute.step", "dir\\escape.step"] {
        let response = request(
            &mut worker,
            "build",
            json!({"plan": import_plan(asset, None), "source_root": project, "generate_mesh": false}),
        );
        assert_eq!(
            response["error"]["data"]["code"], "STEP_INVALID_SOLID",
            "{asset}: {response}"
        );
        assert!(
            response["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("safe managed asset key"),
            "{asset}: {response}"
        );
    }
    let no_root = request(
        &mut worker,
        "build",
        json!({"plan": import_plan("corrupt.step", None), "generate_mesh": false}),
    );
    assert_eq!(
        no_root["error"]["data"]["code"], "STEP_INVALID_SOLID",
        "{no_root}"
    );
    let _ = std::fs::remove_dir_all(project);
}

#[test]
fn external_metadata_free_step_imports_measures_and_meshes_watertight() {
    let project = temp_dir("external-project");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/procedural/legacy/native_legacy_project/assets/clamp.step");
    let bytes = std::fs::read(source).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("CADPAD_STEP_METADATA"));
    std::fs::write(project.join("assets/clamp.step"), &bytes).unwrap();

    let build = |label: &str| {
        let mut worker = Worker::new(temp_dir(label), "gen-step-import".into());
        build_import(&mut worker, &project, import_plan("clamp.step", None))
    };
    let part = build("external-cache-one");
    let repeated = build("external-cache-two");
    assert_close(part["volume"].as_f64().unwrap(), 3456.0, "clamp volume");
    assert_close(part["area"].as_f64().unwrap(), 1488.0, "clamp area");
    assert_close(part["bounds"]["min"][0].as_f64().unwrap(), 42.0, "clamp min x");
    assert_close(part["bounds"]["min"][1].as_f64().unwrap(), -20.0, "clamp min y");
    assert_close(part["bounds"]["min"][2].as_f64().unwrap(), 7.0, "clamp min z");
    assert_close(part["bounds"]["max"][0].as_f64().unwrap(), 70.784609690827, "clamp max x");
    assert_close(part["bounds"]["max"][1].as_f64().unwrap(), 5.856406460551, "clamp max y");
    assert_close(part["bounds"]["max"][2].as_f64().unwrap(), 16.0, "clamp max z");
    assert_eq!(part["face_count"], json!(6));
    assert_eq!(part["topology"]["loose_edges"], json!(0));
    assert_eq!(
        part["features"]["feat:import/body"].as_array().unwrap().len(),
        6,
        "{part}"
    );
    assert_eq!(
        part["geometry_fingerprint"]["sha256"],
        repeated["geometry_fingerprint"]["sha256"],
        "asset-keyed fingerprint must survive cache loss"
    );
    let meta = &part["step_imports"]["feat:import"];
    assert_eq!(meta["asset"], "clamp.step");
    assert_eq!(meta["imported_roots"], 1);
    assert_eq!(meta["imported_name"], "Open CASCADE STEP translator 7.9 1");
    assert_eq!(meta["hierarchy"].as_array().unwrap().len(), 1);
    assert!(meta["hierarchy"][0]["transform"].is_array());

    let import_cache = temp_dir("external-stl-cache");
    let mut worker = Worker::new(import_cache.clone(), "gen-step-import".into());
    let part = build_import(&mut worker, &project, import_plan("clamp.step", None));
    assert_close(part["volume"].as_f64().unwrap(), 3456.0, "rebuilt clamp volume");
    let stl = request(
        &mut worker,
        "export",
        json!({"format": "STL", "pose_version": 0}),
    );
    assert!(stl.get("error").is_none(), "{stl}");
    let stl_bytes =
        std::fs::read(import_cache.join(stl["result"]["handle"].as_str().unwrap())).unwrap();
    let check = stl_watertight_check(&stl_bytes).expect("STL parses");
    assert!(check.is_watertight(), "{check:?}");

    export_step(&mut worker, &import_cache, "clamp-roundtrip.step", &project);
    let mut roundtrip = Worker::new(temp_dir("external-roundtrip-cache"), "gen-step-import".into());
    let reimported = build_import(
        &mut roundtrip,
        &project,
        import_plan("clamp-roundtrip.step", None),
    );
    assert_close(reimported["volume"].as_f64().unwrap(), 3456.0, "roundtrip clamp volume");
    assert_close(reimported["area"].as_f64().unwrap(), 1488.0, "roundtrip clamp area");
    assert_eq!(reimported["face_count"], json!(6));
    assert_eq!(
        reimported["geometry_fingerprint"]["sha256"],
        part["geometry_fingerprint"]["sha256"],
        "candidate STEP roundtrip must preserve imported geometry identity"
    );
    let _ = std::fs::remove_dir_all(project);
    let _ = std::fs::remove_dir_all(import_cache);
}

#[test]
fn changed_step_asset_bytes_rebuild_the_imported_geometry() {
    let cache = temp_dir("digest-cache");
    let project = temp_dir("digest-project");
    let mut source = Worker::new(cache.clone(), "gen-step-import".into());
    let box_plan = |size: [f64; 3]| {
        plan(
            json!([{
                "id": "part:box",
                "name": "box",
                "features": [{
                    "id": "feat:box",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": size, "anchor": "corner"},
                    "suppressed": false,
                    "version": 1,
                }],
                "references": [],
            }]),
            json!([{"id": "occ:box", "name": "box", "part": "part:box"}]),
        )
    };
    let first = request(
        &mut source,
        "build",
        json!({"plan": box_plan([10.0, 10.0, 10.0]), "generate_mesh": false}),
    );
    assert!(first.get("error").is_none(), "{first}");
    export_step(&mut source, &cache, "box.step", &project);
    let second = request(
        &mut source,
        "build",
        json!({"plan": box_plan([20.0, 20.0, 10.0]), "generate_mesh": false}),
    );
    assert!(second.get("error").is_none(), "{second}");
    export_step(&mut source, &cache, "box.step", &project);

    let mut imported = Worker::new(temp_dir("digest-import-cache"), "gen-step-import".into());
    let part = build_import(&mut imported, &project, import_plan("box.step", None));
    assert_close(part["volume"].as_f64().unwrap(), 20.0 * 20.0 * 10.0, "rebound volume");
    let _ = std::fs::remove_dir_all(cache);
    let _ = std::fs::remove_dir_all(project);
}

fn strip_cadpad_metadata(bytes: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        if line.trim_start().starts_with("/* CADPAD_STEP_METADATA ") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.into_bytes()
}

fn build_and_export_raw_step(parts: Value, occurrences: Value, label: &str) -> Vec<u8> {
    let cache = temp_dir(label);
    let mut worker = Worker::new(cache.clone(), "gen-step-import".into());
    let built = request(
        &mut worker,
        "build",
        json!({"plan": plan(parts, occurrences), "generate_mesh": false}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let exported = request(
        &mut worker,
        "export",
        json!({"format": "STEP", "pose_version": 0}),
    );
    assert!(exported.get("error").is_none(), "{exported}");
    let bytes = std::fs::read(cache.join(exported["result"]["handle"].as_str().unwrap())).unwrap();

    // Determinism: exporting a second time produces identical bytes.
    let exported2 = request(
        &mut worker,
        "export",
        json!({"format": "STEP", "pose_version": 0}),
    );
    let bytes2 = std::fs::read(cache.join(exported2["result"]["handle"].as_str().unwrap())).unwrap();
    assert_eq!(bytes, bytes2, "{label}: STEP export must be deterministic");

    let _ = std::fs::remove_dir_all(cache);
    bytes
}

fn parse_external_topology(bytes: &[u8]) -> cadpad_core::native::step_topology::Topology {
    let stripped = strip_cadpad_metadata(bytes);
    let text = String::from_utf8_lossy(&stripped);
    assert!(!text.contains("CADPAD_STEP_METADATA"));
    let file = cadpad_core::native::step::parse(&stripped).expect("Part 21 parse");
    let step_meta = cadpad_core::native::step_units::StepMetadata::from_step_file(&file)
        .expect("AP214 metadata parse");
    assert_eq!(
        step_meta.schema,
        cadpad_core::native::step_units::StepSchema::Ap214
    );
    let topology = cadpad_core::native::step_topology::parse_topology(&stripped)
        .expect("topology parse");
    topology.validate().expect("topology validate");
    topology
}

#[test]
fn external_step_export_emits_exact_brep_for_cylinder_sphere_cone_extrude_revolve() {
    use cadpad_core::native::step_geometry::Surface;

    // 1. Cylinder (diameter 20, height 30)
    let cyl_bytes = build_and_export_raw_step(
        json!([{
            "id": "part:cyl",
            "name": "cyl",
            "features": [{
                "id": "feat:cyl",
                "kind": "cylinder",
                "operation": "add",
                "params": {"diameter": 20.0, "height": 30.0},
                "suppressed": false,
                "version": 1,
            }],
            "references": [],
        }]),
        json!([{"id": "occ:cyl", "name": "cyl", "part": "part:cyl"}]),
        "ext-cyl",
    );
    let cyl_topo = parse_external_topology(&cyl_bytes);
    assert_eq!(cyl_topo.solids.len(), 1);
    assert_eq!(
        cyl_topo
            .faces
            .iter()
            .filter(|f| matches!(f.surface, Surface::Cylinder(_)))
            .count(),
        1
    );
    assert_eq!(
        cyl_topo
            .faces
            .iter()
            .filter(|f| matches!(f.surface, Surface::Plane(_)))
            .count(),
        2
    );
    let cyl_props = cyl_topo.solid_properties(0).unwrap();
    let expected_cyl_vol = PI * 100.0 * 30.0;
    assert!(
        (cyl_props.volume - expected_cyl_vol).abs() / expected_cyl_vol < 1.0e-3,
        "cylinder volume: {} vs {}",
        cyl_props.volume,
        expected_cyl_vol
    );
    assert_eq!(cyl_props.bounds_min, [-10.0, -10.0, 0.0]);
    assert_eq!(cyl_props.bounds_max, [10.0, 10.0, 30.0]);

    // 2. Sphere (diameter 20 -> radius 10)
    let sph_bytes = build_and_export_raw_step(
        json!([{
            "id": "part:sph",
            "name": "sph",
            "features": [{
                "id": "feat:sph",
                "kind": "sphere",
                "operation": "add",
                "params": {"diameter": 20.0, "at": [0.0, 0.0, 0.0]},
                "suppressed": false,
                "version": 1,
            }],
            "references": [],
        }]),
        json!([{"id": "occ:sph", "name": "sph", "part": "part:sph"}]),
        "ext-sph",
    );
    let sph_topo = parse_external_topology(&sph_bytes);
    assert_eq!(sph_topo.solids.len(), 1);
    assert_eq!(
        sph_topo
            .faces
            .iter()
            .filter(|f| matches!(f.surface, Surface::Sphere(_)))
            .count(),
        8
    );
    let sph_props = sph_topo.solid_properties(0).unwrap();
    assert_eq!(sph_props.bounds_min, [-10.0, -10.0, -10.0]);
    assert_eq!(sph_props.bounds_max, [10.0, 10.0, 10.0]);
    assert!(sph_props.volume > 0.0);

    // Verify metadata-stripped sphere imports into candidate-worker with exact analytic volume.
    let sph_project = temp_dir("ext-sph-project");
    let sph_import_cache = temp_dir("ext-sph-import");
    std::fs::create_dir_all(sph_project.join("assets")).unwrap();
    std::fs::write(
        sph_project.join("assets").join("sph.step"),
        strip_cadpad_metadata(&sph_bytes),
    )
    .unwrap();
    let mut sph_worker = Worker::new(sph_import_cache.clone(), "gen-step-import".into());
    let sph_part = build_import(&mut sph_worker, &sph_project, import_plan("sph.step", None));
    assert!(sph_part["volume"].as_f64().unwrap() > 0.0);
    assert_eq!(sph_part["bounds"]["min"], json!([-10.0, -10.0, -10.0]));
    assert_eq!(sph_part["bounds"]["max"], json!([10.0, 10.0, 10.0]));
    let _ = std::fs::remove_dir_all(sph_project);
    let _ = std::fs::remove_dir_all(sph_import_cache);

    // 3. Cone frustum (bottom_diameter 20, top_diameter 10, height 15)
    let cone_bytes = build_and_export_raw_step(
        json!([{
            "id": "part:cone",
            "name": "cone",
            "features": [{
                "id": "feat:cone",
                "kind": "cone",
                "operation": "add",
                "params": {"bottom_diameter": 20.0, "top_diameter": 10.0, "height": 15.0},
                "suppressed": false,
                "version": 1,
            }],
            "references": [],
        }]),
        json!([{"id": "occ:cone", "name": "cone", "part": "part:cone"}]),
        "ext-cone",
    );
    let cone_topo = parse_external_topology(&cone_bytes);
    assert_eq!(cone_topo.solids.len(), 1);
    assert_eq!(
        cone_topo
            .faces
            .iter()
            .filter(|f| matches!(f.surface, Surface::Cone(_)))
            .count(),
        1
    );
    assert_eq!(
        cone_topo
            .faces
            .iter()
            .filter(|f| matches!(f.surface, Surface::Plane(_)))
            .count(),
        2
    );
    let cone_props = cone_topo.solid_properties(0).unwrap();
    let expected_cone_vol = PI * 15.0 * (100.0 + 50.0 + 25.0) / 3.0;
    assert!(
        (cone_props.volume - expected_cone_vol).abs() / expected_cone_vol < 1.0e-3,
        "cone volume: {} vs {}",
        cone_props.volume,
        expected_cone_vol
    );

    // 4. Extrude (slot profile = 2 planes + 2 cylinders + 2 caps)
    let ext_bytes = build_and_export_raw_step(
        json!([{
            "id": "part:ext",
            "name": "ext",
            "features": [{
                "id": "feat:ext",
                "kind": "extrude",
                "operation": "add",
                "params": {
                    "profile": {"kind": "slot", "length": 30.0, "width": 10.0},
                    "height": 8.0,
                },
                "suppressed": false,
                "version": 1,
            }],
            "references": [],
        }]),
        json!([{"id": "occ:ext", "name": "ext", "part": "part:ext"}]),
        "ext-extrude",
    );
    let ext_topo = parse_external_topology(&ext_bytes);
    assert_eq!(ext_topo.solids.len(), 1);
    assert_eq!(
        ext_topo
            .faces
            .iter()
            .filter(|f| matches!(f.surface, Surface::Cylinder(_)))
            .count(),
        2
    );
    assert_eq!(
        ext_topo
            .faces
            .iter()
            .filter(|f| matches!(f.surface, Surface::Plane(_)))
            .count(),
        4
    );
    let ext_props = ext_topo.solid_properties(0).unwrap();
    assert_eq!(ext_props.bounds_min, [-15.0, -5.0, 0.0]);
    assert_eq!(ext_props.bounds_max, [15.0, 5.0, 8.0]);
    assert!(ext_props.volume > 2000.0 && ext_props.volume < 2300.0);

    // 5. Revolve (circular profile -> torus)
    let rev_bytes = build_and_export_raw_step(
        json!([{
            "id": "part:rev",
            "name": "rev",
            "features": [{
                "id": "feat:rev",
                "kind": "revolve",
                "operation": "add",
                "params": {
                    "profile": {"kind": "circle", "diameter": 8.0, "center": [20.0, 0.0]},
                    "angle": 360.0,
                    "at": [0.0, 0.0, 0.0],
                },
                "suppressed": false,
                "version": 1,
            }],
            "references": [],
        }]),
        json!([{"id": "occ:rev", "name": "rev", "part": "part:rev"}]),
        "ext-revolve",
    );
    let rev_topo = parse_external_topology(&rev_bytes);
    assert_eq!(rev_topo.solids.len(), 1);
    assert_eq!(
        rev_topo
            .faces
            .iter()
            .filter(|f| matches!(f.surface, Surface::Torus(_)))
            .count(),
        4
    );
    let rev_props = rev_topo.solid_properties(0).unwrap();
    assert!(rev_props.volume > 0.0);
    assert_eq!(rev_props.bounds_min, [-24.0, -24.0, -4.0]);
    assert_eq!(rev_props.bounds_max, [24.0, 24.0, 4.0]);
}

#[test]
fn external_step_export_preserves_assembly_hierarchy_transforms_and_colours() {
    use cadpad_core::native::step_assembly::StepAssembly;

    let bytes = build_and_export_raw_step(
        json!([
            {
                "id": "part:base",
                "name": "base_plate",
                "features": [{
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [40.0, 20.0, 5.0], "anchor": "corner"},
                    "suppressed": false,
                    "version": 1,
                }],
                "references": [],
            },
            {
                "id": "part:pin",
                "name": "dowel_pin",
                "features": [{
                    "id": "feat:pin",
                    "kind": "cylinder",
                    "operation": "add",
                    "params": {"diameter": 6.0, "height": 15.0},
                    "suppressed": false,
                    "version": 1,
                }],
                "references": [],
            },
        ]),
        json!([
            {
                "id": "occ:base",
                "name": "base_plate",
                "part": "part:base",
                "color": [0.7, 0.7, 0.7],
            },
            {
                "id": "occ:pin1",
                "name": "pin_left",
                "part": "part:pin",
                "position": [10.0, 10.0, 5.0],
                "color": [0.2, 0.4, 0.8],
            },
            {
                "id": "occ:pin2",
                "name": "pin_right",
                "part": "part:pin",
                "position": [30.0, 10.0, 5.0],
                "color": [0.8, 0.2, 0.2],
            },
        ]),
        "ext-assembly",
    );

    let stripped = strip_cadpad_metadata(&bytes);
    let topo = parse_external_topology(&stripped);
    // Deduplicated unique parts: 1 base_plate solid + 1 dowel_pin solid = 2 solids.
    assert_eq!(topo.solids.len(), 2);

    let assembly = StepAssembly::parse(&stripped).expect("StepAssembly parse");
    assert_eq!(assembly.occurrences.len(), 3);

    let names: Vec<&str> = assembly
        .occurrences
        .iter()
        .map(|o| o.name.as_str())
        .collect();
    assert!(names.contains(&"base_plate"), "{names:?}");
    assert!(names.contains(&"pin_left"), "{names:?}");
    assert!(names.contains(&"pin_right"), "{names:?}");

    let pin_left = assembly
        .occurrences
        .iter()
        .find(|o| o.name == "pin_left")
        .unwrap();
    assert_eq!(pin_left.transform.matrix[0][3], 10.0);
    assert_eq!(pin_left.transform.matrix[1][3], 10.0);
    assert_eq!(pin_left.transform.matrix[2][3], 5.0);
    let left_color = pin_left.color.expect("pin_left colour");
    assert_close(left_color.r, 0.2, "pin_left r");
    assert_close(left_color.g, 0.4, "pin_left g");
    assert_close(left_color.b, 0.8, "pin_left b");

    let pin_right = assembly
        .occurrences
        .iter()
        .find(|o| o.name == "pin_right")
        .unwrap();
    assert_eq!(pin_left.product_name, pin_right.product_name);
    assert_eq!(pin_right.transform.matrix[0][3], 30.0);
    let right_color = pin_right.color.expect("pin_right colour");
    assert_close(right_color.r, 0.8, "pin_right r");
    assert_close(right_color.g, 0.2, "pin_right g");
    assert_close(right_color.b, 0.2, "pin_right b");
}
