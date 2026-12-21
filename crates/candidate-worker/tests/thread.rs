//! Candidate thread features: helical sweep cuts on cylinders, modeled
//! external/internal thread features, section inspection metadata and STEP/STL
//! round-trips.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-thread-{label}-{}-{}-{}",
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
        "worker_generation": "gen-thread",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-thread-1",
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

fn cylinder(diameter: f64, height: f64) -> Value {
    add_feature(
        "feat:shank",
        "cylinder",
        "add",
        json!({"diameter": diameter, "height": height}),
    )
}

fn inspect_section(
    worker: &mut Worker,
    instance_id: &str,
    axis: &str,
    offset: f64,
    radial_axis: &str,
) -> Value {
    let response = request(
        worker,
        "inspect",
        json!({
            "query": "section",
            "axis": axis,
            "offset": offset,
            "radial_axis": radial_axis,
            "entities": [{
                "revision": "rev-thread-1",
                "instance_id": instance_id,
                "entity_id": "part:0"
            }],
            "pose_version": 0,
        }),
    );
    assert!(response.get("error").is_none(), "{response}");
    response["result"].clone()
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

fn export_and_import_step(
    source: &mut Worker,
    cache: &Path,
    instance_id: &str,
    project: &Path,
    step_name: &str,
) -> Value {
    let exported = request(
        source,
        "export",
        json!({"format": "STEP", "pose_version": 0, "instance_id": instance_id}),
    );
    assert!(exported.get("error").is_none(), "{exported}");
    let bytes = std::fs::read(cache.join(exported["result"]["handle"].as_str().unwrap())).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("ISO-10303-21;"), "{text}");
    assert!(text.contains("MANIFOLD_SOLID_BREP"), "{text}");
    assert!(text.contains("/* CADPAD_STEP_METADATA v1 "), "{text}");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    std::fs::write(project.join("assets").join(step_name), &bytes).unwrap();

    let import_cache = temp_dir("step-import-cache");
    let mut imported = Worker::new(import_cache, "gen-thread".into());
    let import_plan = plan(
        vec![part(
            "part:imported",
            vec![add_feature(
                "feat:import",
                "step_import",
                "add",
                json!({"asset": step_name}),
            )],
        )],
        vec![json!({"id": "occ:imported", "name": "imported", "part": "part:imported"})],
    );
    let built = request(
        &mut imported,
        "build",
        json!({"plan": import_plan, "generate_mesh": true, "source_root": project}),
    );
    assert!(built.get("error").is_none(), "{built}");
    built["result"]["parts"][0].clone()
}

#[test]
fn candidate_sweep_cut_helix_cylinder_threads_and_step_roundtrip() {
    let cache = temp_dir("sweep-cut-cache");
    let project = temp_dir("sweep-cut-project");
    let mut worker = Worker::new(cache.clone(), "gen-thread".into());
    let sweep = |handedness: &str| {
        add_feature(
            "feat:groove",
            "sweep",
            "cut",
            json!({
                "profile": {"kind": "rectangle", "size": [1.2, 1.0], "center": [-0.4, 0.0]},
                "frame": "radial",
                "path": {
                    "kind": "helix",
                    "center": [0.0, 0.0, 5.0],
                    "radius": 6.0,
                    "pitch": 2.0,
                    "height": 20.0,
                    "handedness": handedness,
                    "axis": "z",
                    "start_angle": 0.0
                }
            }),
        )
    };
    let build_plan = plan(
        vec![
            part("part:shaft", vec![cylinder(12.0, 30.0), sweep("right")]),
            part("part:shaft_left", vec![cylinder(12.0, 30.0), sweep("left")]),
        ],
        vec![
            json!({"id": "occ:shaft", "name": "shaft", "part": "part:shaft"}),
            json!({
                "id": "occ:shaft_left",
                "name": "shaft_left",
                "part": "part:shaft_left",
                "position": [30.0, 0.0, 0.0]
            }),
        ],
    );
    let built = request(
        &mut worker,
        "build",
        json!({"plan": build_plan, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let parts = built["result"]["parts"].as_array().unwrap();
    let find = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()
    };
    let cylinder_volume = PI * 36.0 * 30.0;
    let right = find("shaft");
    let left = find("shaft_left");
    let right_volume = right["volume"].as_f64().unwrap();
    let left_volume = left["volume"].as_f64().unwrap();
    assert!(
        right_volume < cylinder_volume * 0.99 && right_volume > cylinder_volume * 0.7,
        "{right_volume} vs {cylinder_volume}"
    );
    assert!(
        (left_volume - right_volume).abs() < 1.0e-2 * right_volume,
        "{left_volume} vs {right_volume}"
    );
    assert_ne!(
        right["geometry_fingerprint"]["sha256"],
        left["geometry_fingerprint"]["sha256"]
    );
    for item in [right, left] {
        assert_eq!(item["bounds"]["size"], json!([12.0, 12.0, 30.0]), "{item}");
        assert_eq!(item["topology"]["loose_edges"], 0, "{item}");
        assert!(item["face_count"].as_u64().unwrap() > 6, "{item}");
        assert!(item["mass_kg"].as_f64().unwrap() > 0.0, "{item}");
    }
    let section = inspect_section(&mut worker, "shaft", "x", 0.0, "z");
    let axial = &section["sections"][0];
    assert!(axial["edges"].as_u64().unwrap() > 4, "{section}");
    let radial = &axial["radial"];
    assert!((radial["max"].as_f64().unwrap() - 6.0).abs() < 0.25, "{section}");
    assert!((radial["min"].as_f64().unwrap() - 5.0).abs() < 0.25, "{section}");
    assert!((axial["bounds"]["min"][2].as_f64().unwrap()).abs() < 0.05, "{section}");
    assert!(
        (axial["bounds"]["max"][2].as_f64().unwrap() - 30.0).abs() < 0.05,
        "{section}"
    );
    assert_watertight_stl(&mut worker, &cache);
    let imported = export_and_import_step(
        &mut worker,
        &cache,
        "shaft",
        &project,
        "shaft.step",
    );
    let imported_volume = imported["volume"].as_f64().unwrap();
    assert!(
        (imported_volume - right_volume).abs() < 5.0e-4 * right_volume,
        "{imported_volume} vs {right_volume}"
    );
    assert_eq!(imported["topology"]["loose_edges"], 0, "{imported}");
    assert_eq!(imported["bounds"]["size"], json!([12.0, 12.0, 30.0]), "{imported}");
    let _ = std::fs::remove_dir_all(cache);
    let _ = std::fs::remove_dir_all(project);
}

#[test]
fn candidate_thread_feature_cases_section_and_export() {
    let cache = temp_dir("thread-cache");
    let project = temp_dir("thread-project");
    let mut worker = Worker::new(cache.clone(), "gen-thread".into());
    let thread = |params: Value| add_feature("feat:thread", "thread", "cut", params);
    let internal = part(
        "part:internal",
        vec![
            cylinder(20.0, 12.0),
            add_feature(
                "feat:bore",
                "hole",
                "cut",
                json!({"diameter": 8.0, "at": [0.0, 0.0], "through": true}),
            ),
            thread(json!({
                "diameter": 10.0,
                "pitch": 2.0,
                "length": 8.0,
                "depth": 1.0,
                "starts": 1,
                "internal": true,
                "at": [0.0, 0.0, 2.0],
                "axis": "z"
            })),
        ],
    );
    let build_plan = plan(
        vec![
            part(
                "part:external_single",
                vec![
                    cylinder(12.0, 30.0),
                    thread(json!({
                        "diameter": 12.0,
                        "pitch": 2.0,
                        "length": 20.0,
                        "depth": 1.0,
                        "starts": 1,
                        "handedness": "right",
                        "at": [0.0, 0.0, 5.0],
                        "axis": "z"
                    })),
                ],
            ),
            part(
                "part:external_multi",
                vec![
                    cylinder(12.0, 30.0),
                    thread(json!({
                        "diameter": 12.0,
                        "pitch": 2.0,
                        "length": 20.0,
                        "depth": 1.0,
                        "starts": 3,
                        "handedness": "right",
                        "at": [0.0, 0.0, 5.0],
                        "axis": "z"
                    })),
                ],
            ),
            internal,
            part(
                "part:custom",
                vec![
                    cylinder(12.0, 30.0),
                    thread(json!({
                        "diameter": 12.0,
                        "pitch": 1.75,
                        "length": 18.0,
                        "depth": 0.8,
                        "starts": 2,
                        "handedness": "left",
                        "at": [0.0, 0.0, 3.0],
                        "axis": "z"
                    })),
                ],
            ),
        ],
        vec![
            json!({"id": "occ:external_single", "name": "external_single", "part": "part:external_single"}),
            json!({"id": "occ:external_multi", "name": "external_multi", "part": "part:external_multi", "position": [30.0, 0.0, 0.0]}),
            json!({"id": "occ:internal", "name": "internal", "part": "part:internal", "position": [60.0, 0.0, 0.0]}),
            json!({"id": "occ:custom", "name": "custom", "part": "part:custom", "position": [90.0, 0.0, 0.0]}),
        ],
    );
    let built = request(
        &mut worker,
        "build",
        json!({"plan": build_plan, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let parts = built["result"]["parts"].as_array().unwrap();
    let find = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()
    };
    let cylinder_volume = PI * 36.0 * 30.0;
    let single = find("external_single")["volume"].as_f64().unwrap();
    let multi = find("external_multi")["volume"].as_f64().unwrap();
    assert!(
        single < cylinder_volume * 0.99 && single > cylinder_volume * 0.75,
        "{single} vs {cylinder_volume}"
    );
    assert!(
        multi < cylinder_volume * 0.99 && multi > cylinder_volume * 0.6,
        "{multi} vs {cylinder_volume}"
    );
    assert_ne!(
        find("external_single")["geometry_fingerprint"]["sha256"],
        find("external_multi")["geometry_fingerprint"]["sha256"]
    );
    let annulus = PI * (100.0 - 16.0) * 12.0;
    let internal_volume = find("internal")["volume"].as_f64().unwrap();
    assert!(
        internal_volume < annulus * 0.99 && internal_volume > annulus * 0.5,
        "{internal_volume} vs {annulus}"
    );
    let custom = find("custom")["volume"].as_f64().unwrap();
    assert!(custom > 0.0 && custom < cylinder_volume, "{custom} vs {cylinder_volume}");
    for name in ["external_single", "external_multi", "internal", "custom"] {
        let item = find(name);
        assert_eq!(item["topology"]["loose_edges"], 0, "{name}: {item}");
        assert!(item["mass_kg"].as_f64().unwrap() > 0.0, "{name}: {item}");
        assert!(item["face_count"].as_u64().unwrap() > 6, "{name}: {item}");
    }
    let section = inspect_section(&mut worker, "external_single", "x", 0.0, "z");
    let radial = &section["sections"][0]["radial"];
    assert!((radial["max"].as_f64().unwrap() - 6.0).abs() < 0.3, "{section}");
    assert!((radial["min"].as_f64().unwrap() - 5.0).abs() < 0.3, "{section}");
    assert_watertight_stl(&mut worker, &cache);
    let imported = export_and_import_step(
        &mut worker,
        &cache,
        "external_single",
        &project,
        "single.step",
    );
    assert!(
        (imported["volume"].as_f64().unwrap() - single).abs() < 5.0e-4 * single,
        "{imported}"
    );
    assert_eq!(imported["topology"]["loose_edges"], 0, "{imported}");
    assert_eq!(imported["bounds"]["size"], json!([12.0, 12.0, 30.0]), "{imported}");
    let _ = std::fs::remove_dir_all(cache);
    let _ = std::fs::remove_dir_all(project);
}

#[test]
fn candidate_external_thread_add_volume_bounds_and_export_markers() {
    let cache = temp_dir("thread-add-cache");
    let mut worker = Worker::new(cache.clone(), "gen-thread".into());
    let build_plan = plan(
        vec![part(
            "part:bolt",
            vec![
                cylinder(13.0, 145.0),
                add_feature(
                    "feat:thread",
                    "thread",
                    "add",
                    json!({
                        "diameter": 15.8,
                        "pitch": 2.0,
                        "length": 140.0,
                        "depth": 1.4,
                        "starts": 1,
                        "handedness": "right",
                        "internal": false,
                        "axis": "z",
                        "at": [0.0, 0.0, 2.5]
                    }),
                ),
            ],
        )],
        vec![json!({"id": "occ:bolt", "name": "bolt", "part": "part:bolt"})],
    );
    let built = request(
        &mut worker,
        "build",
        json!({"plan": build_plan, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let item = built["result"]["parts"][0].clone();
    assert_eq!(item["shape_kind"], "Solid", "{item}");
    assert_eq!(item["topology"]["loose_edges"], 0, "{item}");
    assert!(item["face_count"].as_u64().unwrap() > 103, "{item}");
    let core_volume = PI * 6.5 * 6.5 * 145.0;
    let volume = item["volume"].as_f64().unwrap();
    assert!(
        volume > core_volume + 6000.0 && volume < core_volume + 6500.0,
        "{volume} vs core {core_volume}"
    );
    let size = item["bounds"]["size"].as_array().unwrap();
    assert!((size[0].as_f64().unwrap() - 15.8).abs() < 1.0e-3, "{item}");
    assert!((size[2].as_f64().unwrap() - 145.0).abs() < 1.0e-6, "{item}");

    let step_reply = request(
        &mut worker,
        "export",
        json!({"format": "STEP", "pose_version": 0}),
    );
    assert!(step_reply.get("error").is_none(), "{step_reply}");
    let step = std::fs::read_to_string(
        cache.join(step_reply["result"]["handle"].as_str().unwrap()),
    )
    .unwrap();
    assert!(step.starts_with("ISO-10303-21;"), "{step}");
    assert!(step.contains("B_SPLINE_SURFACE"), "{step}");
    assert!(step.contains("CYLINDRICAL_SURFACE"), "{step}");

    let stl_reply = request(
        &mut worker,
        "export",
        json!({"format": "STL", "pose_version": 0}),
    );
    assert!(stl_reply.get("error").is_none(), "{stl_reply}");
    let stl = std::fs::read(cache.join(stl_reply["result"]["handle"].as_str().unwrap())).unwrap();
    let triangles = u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize;
    assert_eq!(stl.len(), 84 + triangles * 50);
    assert!(triangles > 20_000, "{triangles}");
    assert_watertight_stl(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_cylinder_bore_thread_cut_and_mixed_compound_stay_closed() {
    let cache = temp_dir("thread-compound-cache");
    let mut worker = Worker::new(cache.clone(), "gen-thread".into());
    let nut = part(
        "part:nut",
        vec![
            cylinder(30.0, 40.0),
            add_feature(
                "feat:bore",
                "cylinder",
                "cut",
                json!({"diameter": 14.2, "height": 42.0, "at": [0.0, 0.0, -1.0], "axis": "z"}),
            ),
            add_feature(
                "feat:thread",
                "thread",
                "cut",
                json!({
                    "diameter": 17.0,
                    "pitch": 2.0,
                    "length": 28.0,
                    "depth": 1.4,
                    "starts": 1,
                    "handedness": "right",
                    "internal": true,
                    "axis": "z",
                    "at": [0.0, 0.0, 6.0]
                }),
            ),
        ],
    );
    let mixed = part(
        "part:mixed",
        vec![
            cylinder(10.0, 30.0),
            add_feature(
                "feat:flange",
                "box",
                "add",
                json!({"size": [8.0, 8.0, 4.0], "at": [12.0, -4.0, 0.0], "anchor": "corner"}),
            ),
            add_feature(
                "feat:thread",
                "thread",
                "add",
                json!({
                    "diameter": 12.0,
                    "pitch": 2.0,
                    "length": 16.0,
                    "depth": 1.0,
                    "starts": 1,
                    "handedness": "right",
                    "internal": false,
                    "axis": "z",
                    "at": [0.0, 0.0, 5.0]
                }),
            ),
            add_feature(
                "feat:flange_bore",
                "cylinder",
                "cut",
                json!({"diameter": 3.0, "height": 6.0, "at": [16.0, 0.0, -1.0], "axis": "z"}),
            ),
        ],
    );
    let build_plan = plan(
        vec![nut, mixed],
        vec![
            json!({"id": "occ:nut", "name": "nut", "part": "part:nut"}),
            json!({"id": "occ:mixed", "name": "mixed", "part": "part:mixed", "position": [40.0, 0.0, 0.0]}),
        ],
    );
    let built = request(
        &mut worker,
        "build",
        json!({"plan": build_plan, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let parts = built["result"]["parts"].as_array().unwrap();
    let find = |name: &str| parts.iter().find(|part| part["instance_id"] == name).unwrap();
    let nut = find("nut");
    assert_eq!(nut["shape_kind"], "Solid", "{nut}");
    assert_eq!(nut["topology"]["loose_edges"], 0, "{nut}");
    assert!(nut["face_count"].as_u64().unwrap() > 30, "{nut}");
    let blank = PI * (15.0 * 15.0 - 7.1 * 7.1) * 40.0;
    let volume = nut["volume"].as_f64().unwrap();
    assert!(volume < blank - 100.0 && volume > blank - 2500.0, "{volume} vs {blank}");
    let mixed = find("mixed");
    assert_eq!(mixed["shape_kind"], "Solid", "{mixed}");
    assert_eq!(mixed["topology"]["loose_edges"], 0, "{mixed}");
    // Exact B-rep: core cylinder, flange less its bore, and the added ridge
    // (1 mm radial by 1.44 mm axial, 8 turns about the 5.5 mm path radius).
    let ridge = 1.0 * 1.44 * 2.0 * PI * 5.5 * 8.0;
    let expected = PI * 25.0 * 30.0 + (256.0 - PI * 2.25 * 4.0) + ridge;
    let volume = mixed["volume"].as_f64().unwrap();
    assert!((volume - expected).abs() < 0.01 * ridge, "{volume} vs {expected}");
    assert!(mixed["face_count"].as_u64().unwrap() > 10, "{mixed}");
    // The display mesh must cover every published face, cut faces included.
    for part in [nut, mixed] {
        let handle = part["mesh"]["buffers"]["triangles_per_face"]["handle"].as_str().unwrap();
        let spans = std::fs::read(cache.join(handle)).unwrap().len() / 4;
        assert_eq!(spans, part["mesh"]["face_ids"].as_array().unwrap().len(), "{part}");
        assert_eq!(spans as u64, part["face_count"].as_u64().unwrap(), "{part}");
    }
    let _ = std::fs::remove_dir_all(cache);
}

/// Keep the part of a polygon with `x >= floor` (Sutherland-Hodgman).
fn clip_min_x(polygon: &[[f64; 2]], floor: f64) -> Vec<[f64; 2]> {
    let mut out = Vec::new();
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        let (a_in, b_in) = (a[0] >= floor, b[0] >= floor);
        if a_in != b_in {
            let fraction = (floor - a[0]) / (b[0] - a[0]);
            out.push([floor, a[1] + fraction * (b[1] - a[1])]);
        }
        if b_in {
            out.push(b);
        }
    }
    out
}

/// Sweep volume of a polygon about a helix: `2π/lead · height · ∫(R + x) dA`.
fn polygon_sweep_volume(polygon: &[[f64; 2]], radius: f64, lead: f64, height: f64) -> f64 {
    let mut twice_area = 0.0;
    let mut six_moment_x = 0.0;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        let cross = a[0] * b[1] - b[0] * a[1];
        twice_area += cross;
        six_moment_x += cross * (a[0] + b[0]);
    }
    let radial_integral = radius * twice_area / 2.0 + six_moment_x / 6.0;
    (2.0 * PI / lead) * height * radial_integral.abs()
}

fn polygon_sweep_feature(
    id: &str,
    operation: &str,
    points: Value,
    radius: f64,
    axis: &str,
) -> Value {
    add_feature(
        id,
        "sweep",
        operation,
        json!({
            "profile": {"kind": "polygon", "points": points},
            "frame": "radial",
            "path": {
                "kind": "helix",
                "center": [0.0, 0.0, 4.0],
                "radius": radius,
                "pitch": 1.5,
                "height": 12.0,
                "handedness": "right",
                "axis": axis,
                "start_angle": 0.0
            }
        }),
    )
}

#[test]
fn candidate_polygon_helix_sweep_add_builds_bolt_thread_on_cylinder() {
    let cache = temp_dir("polygon-bolt-cache");
    let mut worker = Worker::new(cache.clone(), "gen-thread".into());
    let ridge = [
        [-0.05, -0.7116],
        [1.02015, -0.09375],
        [1.02015, 0.09375],
        [-0.05, 0.7116],
    ];
    let build_plan = plan(
        vec![part(
            "part:bolt",
            vec![
                cylinder(5.66, 20.0),
                polygon_sweep_feature("feat:thread_ridge", "add", json!(ridge), 2.87985, "z"),
            ],
        )],
        vec![json!({"id": "occ:bolt", "name": "bolt", "part": "part:bolt"})],
    );
    let built = request(
        &mut worker,
        "build",
        json!({"plan": build_plan, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let bolt = &built["result"]["parts"][0];
    assert_eq!(bolt["topology"]["loose_edges"], 0, "{bolt}");
    assert!(bolt["face_count"].as_u64().unwrap() > 6, "{bolt}");
    // Core cylinder plus the ridge material outside the core surface; the
    // ridge floor sits 0.00015 mm inside the core.
    let core = PI * 2.83 * 2.83 * 20.0;
    let prism = polygon_sweep_volume(&ridge, 2.87985, 1.5, 12.0);
    let volume = bolt["volume"].as_f64().unwrap();
    assert!(
        (volume - (core + prism)).abs() <= 5.0e-3 * prism,
        "bolt volume {volume} vs {}",
        core + prism
    );
    let size = bolt["bounds"]["size"].as_array().unwrap();
    assert!((size[0].as_f64().unwrap() - 2.0 * 3.9003).abs() < 0.05, "{bolt}");
    assert!((size[2].as_f64().unwrap() - 20.0).abs() < 1.0e-6, "{bolt}");
    assert_watertight_stl(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_polygon_helix_sweep_cut_builds_nut_thread_in_bore() {
    let cache = temp_dir("polygon-nut-cache");
    let mut worker = Worker::new(cache.clone(), "gen-thread".into());
    // Wider end outward: the groove opens into the 2.6 mm bore wall.
    let groove = [[-0.3, 0.0], [-0.3, 1.44], [2.5, 0.96], [2.5, 0.48]];
    let build_plan = plan(
        vec![part(
            "part:nut",
            vec![
                cylinder(16.0, 20.0),
                add_feature(
                    "feat:bore",
                    "hole",
                    "cut",
                    json!({"diameter": 5.2, "at": [0.0, 0.0], "through": true}),
                ),
                polygon_sweep_feature("feat:thread_cut", "cut", json!(groove), 2.8, "z"),
            ],
        )],
        vec![json!({"id": "occ:nut", "name": "nut", "part": "part:nut"})],
    );
    let built = request(
        &mut worker,
        "build",
        json!({"plan": build_plan, "generate_mesh": true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let nut = &built["result"]["parts"][0];
    assert_eq!(nut["topology"]["loose_edges"], 0, "{nut}");
    assert!(nut["face_count"].as_u64().unwrap() > 6, "{nut}");
    let blank = PI * (8.0 * 8.0 - 2.6 * 2.6) * 20.0;
    // Only the part of the groove beyond the bore wall (x >= 2.6 - 2.8) removes material.
    let removed = polygon_sweep_volume(&clip_min_x(&groove, 2.6 - 2.8), 2.8, 1.5, 12.0);
    assert!(removed > 1.0, "groove volume {removed}");
    let volume = nut["volume"].as_f64().unwrap();
    assert!(
        (volume - (blank - removed)).abs() <= 1.0e-3 * removed,
        "nut volume {volume} vs {}",
        blank - removed
    );
    assert_watertight_stl(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_threaded_cylinder_takes_a_later_chamfer_envelope_boolean() {
    let cache = temp_dir("thread-envelope-cache");
    let mut worker = Worker::new(cache.clone(), "gen-thread".into());
    let thread = add_feature(
        "feat:thread",
        "thread",
        "cut",
        json!({
            "diameter": 12.0,
            "pitch": 2.0,
            "length": 30.0,
            "depth": 1.0,
            "starts": 1,
            "handedness": "right",
            "at": [0.0, 0.0, 0.0],
            "axis": "z"
        }),
    );
    // Cone envelope whose radius drops below the thread crest near the top,
    // chamfering the threaded end as a bolt-tip envelope would.
    let envelope = add_feature(
        "feat:head_chamfer_envelope",
        "cone",
        "intersect",
        json!({
            "bottom_diameter": 40.0,
            "top_diameter": 10.0,
            "height": 31.0,
            "at": [0.0, 0.0, 0.0],
            "axis": "z"
        }),
    );
    let build = |worker: &mut Worker, features: Vec<Value>| {
        let built = request(
            worker,
            "build",
            json!({
                "plan": plan(
                    vec![part("part:bolt", features)],
                    vec![json!({"id": "occ:bolt", "name": "bolt", "part": "part:bolt"})],
                ),
                "generate_mesh": true
            }),
        );
        assert!(built.get("error").is_none(), "{built}");
        built["result"]["parts"][0].clone()
    };
    let threaded = build(&mut worker, vec![cylinder(12.0, 30.0), thread.clone()]);
    let chamfered = build(&mut worker, vec![cylinder(12.0, 30.0), thread, envelope]);
    assert_eq!(chamfered["topology"]["loose_edges"], 0, "{chamfered}");
    let full = threaded["volume"].as_f64().unwrap();
    let trimmed = chamfered["volume"].as_f64().unwrap();
    assert!(trimmed < full && trimmed > 0.9 * full, "trimmed {trimmed} vs threaded {full}");
    let size = chamfered["bounds"]["size"].as_array().unwrap();
    assert!((size[2].as_f64().unwrap() - 30.0).abs() < 1.0e-6, "{chamfered}");
    assert_watertight_stl(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn pull_rod_thread_envelope_and_print_flat_across_nose_chamfer() {
    let cache = temp_dir("pull-rod");
    let mut worker = Worker::new(cache.clone(), "gen-thread".into());
    let features = vec![
        cylinder(17.1, 16.0),
        add_feature(
            "feat:head_thread",
            "sweep",
            "add",
            json!({
                "profile": {"kind":"polygon","points":[[0,-1.1875],[1.95,-0.7],[1.95,0.7],[0,1.1875]]},
                "path": {"kind":"helix","center":[0,0,-1.3],"radius":8.55,"pitch":4.0,
                         "height":17.3,"axis":"z","handedness":"left","start_angle":0},
                "frame":"radial"
            }),
        ),
        add_feature(
            "feat:head_chamfer_envelope",
            "revolve",
            "intersect",
            json!({
                "profile":{"kind":"polygon","points":[[0,0],[8.5,0],[10.5,0.8],[10.5,15.2],[8.5,16],[0,16]]},
                "angle":360.0,"axis":"z","at":[0,0,0]
            }),
        ),
        json!({"id":"feat:place_head","kind":"transform","version":1,"suppressed":false,"params":{"rotate": [0.0, 90.0, 0.0], "translate": [-92.8, 0.0, 96.0]}}),
        add_feature(
            "feat:rod",
            "cylinder",
            "add",
            json!({"diameter": 8.4, "height": 82.93, "axis": "x", "at": [-76.81, 0.0, 96.0]}),
        ),
        add_feature(
            "feat:nose_chamfer",
            "cone",
            "add",
            json!({"bottom_diameter": 8.4, "top_diameter": 7.2, "height": 0.6, "axis": "x", "at": [6.12, 0.0, 96.0]}),
        ),
        add_feature(
            "feat:hex_key",
            "extrude",
            "cut",
            json!({"profile": {"kind": "polygon", "points": [[3.4641, 0.0], [1.7321, 3.0], [-1.7321, 3.0], [-3.4641, 0.0], [-1.7321, -3.0], [1.7321, -3.0]]}, "height": 4.01, "axis": "x", "at": [-92.81, 0.0, 96.0]}),
        ),
        add_feature(
            "feat:fork_groove",
            "cylinder",
            "cut",
            json!({"diameter": 9.4, "height": 6.4, "axis": "x", "at": [-14.2, 0.0, 96.0]}),
        ),
        add_feature(
            "feat:fork_neck",
            "cylinder",
            "add",
            json!({"diameter": 5.6, "height": 6.6, "axis": "x", "at": [-14.3, 0.0, 96.0]}),
        ),
        add_feature(
            "feat:print_flat",
            "box",
            "cut",
            json!({"size": [102.0, 11.1, 24.0], "at": [-94.0, -15.0, 84.0], "anchor": "corner"}),
        ),
    ];
    let build_plan = plan(
        vec![part("part:pull_rod", features)],
        vec![json!({"id":"occ:rod","name":"rod","part":"part:pull_rod"})],
    );
    let built = request(
        &mut worker,
        "build",
        json!({"plan":build_plan,"generate_mesh":true}),
    );
    assert!(built.get("error").is_none(), "{built}");
    let head = &built["result"]["parts"][0];
    assert_eq!(head["topology"]["loose_edges"], 0);
    assert_watertight_stl(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}
