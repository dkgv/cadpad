//! M16 operation composition matrix: additive + subtractive tools, multi-body
//! compounds, transformed cutters and occurrences, suppressed steps, target
//! selection, empty/disconnected/error cases, role propagation, and watertight
//! mesh / T5-equivalent validity checks.

use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-composition-{label}-{}-{}-{}",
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
    let response = worker.handle_request(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-composition",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-composition-1",
        "method": method,
        "params": params,
    }));
    assert_eq!(response["jsonrpc"], "2.0");
    response
}

fn plan_with(features: Vec<Value>, references: Vec<Value>, occurrences: Vec<Value>) -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "document_digest": "composition-matrix",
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
        "occurrences": occurrences,
        "outputs": [],
    })
}

fn plan(features: Vec<Value>) -> Value {
    plan_with(
        features,
        Vec::new(),
        vec![json!({"id": "occ:body", "name": "body", "part": "part:body"})],
    )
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

fn build_error(worker: &mut Worker, plan: Value) -> Value {
    let response = request(
        worker,
        "build",
        json!({"plan": plan, "generate_mesh": false}),
    );
    assert!(response.get("error").is_some(), "expected error: {response}");
    response["error"].clone()
}

fn assert_roles_present(part: &Value, roles: &[&str]) {
    let features = part["features"].as_object().expect("part features map");
    for role in roles {
        assert!(
            features
                .get(*role)
                .and_then(Value::as_array)
                .is_some_and(|ids| !ids.is_empty()),
            "missing role `{role}` in {features:?}"
        );
    }
}

fn assert_roles_absent(part: &Value, roles: &[&str]) {
    let features = part["features"].as_object().expect("part features map");
    for role in roles {
        assert!(
            !features.contains_key(*role),
            "unexpected role `{role}` in {features:?}"
        );
    }
}

fn assert_export_watertight(worker: &mut Worker, cache: &Path) {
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

fn buffer_u32(cache: &Path, part: &Value, name: &str) -> Vec<u32> {
    let handle = part["mesh"]["buffers"][name]["handle"].as_str().unwrap();
    let bytes = std::fs::read(cache.join(handle)).unwrap_or_else(|error| panic!("{name}: {error}"));
    bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
        .collect()
}

fn buffer_f64(cache: &Path, part: &Value, name: &str) -> Vec<f64> {
    let handle = part["mesh"]["buffers"][name]["handle"].as_str().unwrap();
    let bytes = std::fs::read(cache.join(handle)).unwrap_or_else(|error| panic!("{name}: {error}"));
    bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()) as f64)
        .collect()
}

fn assert_face_range_watertight(cache: &Path, part: &Value, start_face: usize, end_face: usize) {
    let vertices = buffer_f64(cache, part, "vertices");
    let triangles = buffer_u32(cache, part, "triangles");
    let spans = buffer_u32(cache, part, "triangles_per_face");
    let first_triangle: usize = spans[..start_face].iter().map(|value| *value as usize).sum();
    let triangle_count: usize = spans[start_face..end_face]
        .iter()
        .map(|value| *value as usize)
        .sum();
    let key = |point: [f64; 3]| -> [i64; 3] {
        [
            (point[0] * 1.0e7).round() as i64,
            (point[1] * 1.0e7).round() as i64,
            (point[2] * 1.0e7).round() as i64,
        ]
    };
    let mut directed: BTreeMap<([i64; 3], [i64; 3]), i32> = BTreeMap::new();
    let mut undirected: BTreeMap<([i64; 3], [i64; 3]), i32> = BTreeMap::new();
    for triangle in first_triangle..first_triangle + triangle_count {
        let mut points = [[0.0; 3]; 3];
        for corner in 0..3 {
            let index = triangles[triangle * 3 + corner] as usize;
            points[corner] = [
                vertices[index * 3],
                vertices[index * 3 + 1],
                vertices[index * 3 + 2],
            ];
        }
        let keys = [key(points[0]), key(points[1]), key(points[2])];
        for index in 0..3 {
            let a = keys[index];
            let b = keys[(index + 1) % 3];
            *directed.entry((a, b)).or_insert(0) += 1;
            let pair = if a <= b { (a, b) } else { (b, a) };
            *undirected.entry(pair).or_insert(0) += 1;
        }
    }
    assert!(!undirected.is_empty(), "solid faces have triangles");
    for (pair, count) in undirected {
        assert_eq!(count, 2, "edge {pair:?} incident triangle count");
        assert_eq!(directed.get(&(pair.0, pair.1)).copied().unwrap_or(0), 1);
        assert_eq!(directed.get(&(pair.1, pair.0)).copied().unwrap_or(0), 1);
    }
}

fn assert_bounds_close(part: &Value, expected_min: [f64; 3], expected_max: [f64; 3], label: &str) {
    for (axis, (lo, hi)) in expected_min.into_iter().zip(expected_max).enumerate() {
        assert_close(
            part["bounds"]["min"][axis].as_f64().unwrap(),
            lo,
            &format!("{label} min[{axis}]"),
        );
        assert_close(
            part["bounds"]["max"][axis].as_f64().unwrap(),
            hi,
            &format!("{label} max[{axis}]"),
        );
    }
}

#[test]
fn matrix_additive_and_subtractive_tools_propagate_roles_and_stay_watertight() {
    let cache = temp_cache("add-sub");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());

    // Cell 1: box (add) + hole (cut) + chamfer (add)
    let box_hole_chamfer = build_part(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [60.0, 40.0, 6.0], "anchor": "corner"},
            }),
            json!({
                "id": "feat:hole",
                "kind": "hole",
                "operation": "cut",
                "params": {"diameter": 10.0, "at": [20.0, 20.0], "axis": "z"},
            }),
            json!({
                "id": "feat:bevel",
                "kind": "chamfer",
                "operation": "add",
                "params": {
                    "distance": 1.0,
                    "edges": [{"between": ["feat:base/top", "feat:hole/wall"], "count": 1}],
                },
            }),
        ]),
    );
    let r = 5.0;
    let expected_vol = 60.0 * 40.0 * 6.0 - PI * r * r * 6.0 - PI * (r + 1.0 / 3.0);
    assert_close(
        box_hole_chamfer["volume"].as_f64().unwrap(),
        expected_vol,
        "box+hole+chamfer volume",
    );
    assert_eq!(box_hole_chamfer["solids"], 1);
    assert_roles_present(
        &box_hole_chamfer,
        &[
            "feat:base/top",
            "feat:base/bottom",
            "feat:base/x_max",
            "feat:hole/wall",
            "feat:bevel/surface",
        ],
    );
    assert_export_watertight(&mut worker, &cache);

    // Cell 2: extrude (add) + fillet (add)
    let extrude_fillet = build_part(
        &mut worker,
        plan(vec![
            json!({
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
            }),
            json!({
                "id": "feat:round",
                "kind": "fillet",
                "operation": "add",
                "params": {
                    "radius": 4.0,
                    "edges": [{"between": ["feat:extrude/inner", "feat:extrude/inner"], "count": 1}],
                },
            }),
        ]),
    );
    assert_close(
        extrude_fillet["volume"].as_f64().unwrap(),
        11730.0 - 120.0 * PI,
        "extrude+fillet volume",
    );
    assert_eq!(extrude_fillet["solids"], 1);
    assert_roles_present(
        &extrude_fillet,
        &[
            "feat:extrude/start",
            "feat:extrude/end",
            "feat:extrude/inner",
            "feat:extrude/side",
            "feat:round/surface",
        ],
    );
    assert_export_watertight(&mut worker, &cache);

    // Cell 3: box (add) + cylinder (add, disjoint) + cylinder (cut on compound)
    let box_cyl_cut = build_part(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [30.0, 20.0, 10.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
            }),
            json!({
                "id": "feat:boss",
                "kind": "cylinder",
                "operation": "add",
                "params": {"diameter": 10.0, "height": 10.0, "at": [50.0, 10.0, 0.0], "axis": "z"},
            }),
            json!({
                "id": "feat:bore",
                "kind": "cylinder",
                "operation": "cut",
                "params": {"diameter": 6.0, "height": 10.0, "at": [15.0, 10.0, 0.0], "axis": "z"},
            }),
        ]),
    );
    let expected_compound_cut = 30.0 * 20.0 * 10.0 + PI * 25.0 * 10.0 - PI * 9.0 * 10.0;
    assert_close(
        box_cyl_cut["volume"].as_f64().unwrap(),
        expected_compound_cut,
        "box+cyl+cyl_cut volume",
    );
    assert_eq!(box_cyl_cut["solids"], 2);
    assert_roles_present(
        &box_cyl_cut,
        &[
            "feat:base/top",
            "feat:boss/side",
            "feat:boss/top",
            "feat:bore/side",
        ],
    );
    assert_export_watertight(&mut worker, &cache);

    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn matrix_multi_body_compounds_and_split_solids_are_watertight() {
    let cache = temp_cache("multibody");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());

    // Disjoint 3-body mixed compound: box + cylinder + extrude
    let mixed = build_part(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:box",
                "kind": "box",
                "operation": "add",
                "params": {"size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
            }),
            json!({
                "id": "feat:cyl",
                "kind": "cylinder",
                "operation": "add",
                "params": {"diameter": 10.0, "height": 10.0, "at": [25.0, 5.0, 0.0], "axis": "z"},
            }),
            json!({
                "id": "feat:ext",
                "kind": "extrude",
                "operation": "add",
                "params": {
                    "profile": {"kind": "polygon", "points": [[40, 0], [50, 0], [50, 10], [40, 10]]},
                    "height": 10.0,
                },
            }),
        ]),
    );
    assert_close(
        mixed["volume"].as_f64().unwrap(),
        1000.0 + PI * 25.0 * 10.0 + 1000.0,
        "mixed compound volume",
    );
    assert_eq!(mixed["solids"], 3);
    assert_eq!(mixed["shells"], 3);
    assert_bounds_close(&mixed, [0.0, 0.0, 0.0], [50.0, 10.0, 10.0], "mixed");
    assert_roles_present(
        &mixed,
        &[
            "feat:box/top",
            "feat:cyl/side",
            "feat:cyl/top",
            "feat:ext/start",
            "feat:ext/end",
            "feat:ext/side",
        ],
    );
    let fp = mixed["geometry_fingerprint"]["sha256"].clone();
    let rebuilt = build_part(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:box",
                "kind": "box",
                "operation": "add",
                "params": {"size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
            }),
            json!({
                "id": "feat:cyl",
                "kind": "cylinder",
                "operation": "add",
                "params": {"diameter": 10.0, "height": 10.0, "at": [25.0, 5.0, 0.0], "axis": "z"},
            }),
            json!({
                "id": "feat:ext",
                "kind": "extrude",
                "operation": "add",
                "params": {
                    "profile": {"kind": "polygon", "points": [[40, 0], [50, 0], [50, 10], [40, 10]]},
                    "height": 10.0,
                },
            }),
        ]),
    );
    assert_eq!(rebuilt["geometry_fingerprint"]["sha256"], fp);
    assert_export_watertight(&mut worker, &cache);

    // Split box: 2 touching manifold solids, each watertight on its face range.
    let split = build_part(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [20.0, 10.0, 5.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
            }),
            json!({
                "id": "feat:split",
                "kind": "box",
                "operation": "split",
                "params": {"size": [10.0, 10.0, 5.0], "at": [10.0, 0.0, 0.0], "anchor": "corner"},
            }),
        ]),
    );
    assert_close(split["volume"].as_f64().unwrap(), 1000.0, "split volume");
    assert_eq!(split["solids"], 2);
    assert_eq!(split["face_count"], 12);
    assert_roles_present(&split, &["feat:base/top", "feat:base/x_min", "feat:split/surface"]);
    assert_face_range_watertight(&cache, &split, 0, 6);
    assert_face_range_watertight(&cache, &split, 6, 12);

    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn matrix_transformed_features_and_occurrences_preserve_roles_and_watertightness() {
    let cache = temp_cache("transforms");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());

    // Feature transform after hole cut, followed by cylinder cut
    let feature_transformed = build_part(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [20.0, 10.0, 5.0], "anchor": "corner"},
            }),
            json!({
                "id": "feat:hole",
                "kind": "hole",
                "operation": "cut",
                "params": {"diameter": 4.0, "at": [5.0, 5.0]},
            }),
            json!({
                "id": "feat:move",
                "kind": "transform",
                "operation": "add",
                "params": {
                    "rotate": [0.0, 0.0, 90.0],
                    "translate": [10.0, 0.0, 2.0],
                    "about": [0.0, 0.0, 0.0],
                },
            }),
        ]),
    );
    assert_close(
        feature_transformed["volume"].as_f64().unwrap(),
        20.0 * 10.0 * 5.0 - PI * 4.0 * 5.0,
        "feature-transformed volume",
    );
    // [0..20, 0..10, 0..5] rotated +90 deg Z -> [-10..0, 0..20, 0..5], then +[10, 0, 2] -> [0..10, 0..20, 2..7]
    assert_bounds_close(
        &feature_transformed,
        [0.0, 0.0, 2.0],
        [10.0, 20.0, 7.0],
        "feature-transformed",
    );
    assert_roles_present(
        &feature_transformed,
        &["feat:base/top", "feat:base/bottom", "feat:hole/wall"],
    );
    assert_export_watertight(&mut worker, &cache);

    // Occurrence transform (position + rotation) on a multi-feature part
    let occ_transformed = build_part(
        &mut worker,
        plan_with(
            vec![
                json!({
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [20.0, 10.0, 5.0], "anchor": "corner"},
                }),
                json!({
                    "id": "feat:hole",
                    "kind": "hole",
                    "operation": "cut",
                    "params": {"diameter": 4.0, "at": [10.0, 5.0]},
                }),
            ],
            Vec::new(),
            vec![json!({
                "id": "occ:placed",
                "name": "placed",
                "part": "part:body",
                "position": [30.0, 10.0, 5.0],
                "rotation": [0.0, 0.0, 90.0],
            })],
        ),
    );
    assert_close(
        occ_transformed["volume"].as_f64().unwrap(),
        20.0 * 10.0 * 5.0 - PI * 4.0 * 5.0,
        "occurrence-transformed volume",
    );
    assert_roles_present(
        &occ_transformed,
        &["feat:base/top", "feat:hole/wall"],
    );
    assert!(occ_transformed["mesh"]["mesh_frame"].is_array());
    assert_export_watertight(&mut worker, &cache);

    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn matrix_suppressed_steps_are_skipped_without_emitting_roles() {
    let cache = temp_cache("suppressed");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());

    let part = build_part(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": {"size": [20.0, 20.0, 10.0], "anchor": "corner"},
                "suppressed": false,
            }),
            json!({
                "id": "feat:hole_sup",
                "kind": "hole",
                "operation": "cut",
                "params": {"diameter": 6.0, "at": [10.0, 10.0]},
                "suppressed": true,
            }),
            json!({
                "id": "feat:slot",
                "kind": "box",
                "operation": "cut",
                "params": {"size": [4.0, 4.0, 10.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
                "suppressed": false,
            }),
            json!({
                "id": "feat:offset_sup",
                "kind": "offset",
                "operation": "add",
                "params": {"distance": 2.0},
                "suppressed": true,
            }),
        ]),
    );
    assert_close(
        part["volume"].as_f64().unwrap(),
        20.0 * 20.0 * 10.0 - 4.0 * 4.0 * 10.0,
        "suppressed steps skipped volume",
    );
    assert_eq!(part["solids"], 1);
    assert_roles_present(&part, &["feat:base/top", "feat:slot/surface"]);
    assert_roles_absent(
        &part,
        &["feat:hole_sup/wall", "feat:offset_sup/surface"],
    );
    assert_export_watertight(&mut worker, &cache);

    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn matrix_target_selection_and_reference_resolution() {
    let cache = temp_cache("targets");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());

    // Valid target selection via `between`, `faces`, explicit `"target": "feat:..."`,
    // and `part.references` + `resolve_references` RPC.
    let part = build_part(
        &mut worker,
        plan_with(
            vec![
                json!({
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [40.0, 30.0, 6.0], "anchor": "corner"},
                }),
                json!({
                    "id": "feat:hole",
                    "kind": "hole",
                    "operation": "cut",
                    "target": "feat:base",
                    "params": {"diameter": 8.0, "at": [15.0, 15.0], "axis": "z"},
                }),
                json!({
                    "id": "feat:bevel",
                    "kind": "chamfer",
                    "operation": "add",
                    "target": "feat:base",
                    "params": {
                        "distance": 1.0,
                        "edges": [{"between": ["feat:base/top", "feat:hole/wall"], "count": 1}],
                    },
                }),
            ],
            vec![
                json!({"id": "ref:top", "feature": "feat:base", "role": "top", "expected": "one"}),
                json!({"id": "ref:wall", "feature": "feat:hole", "role": "wall", "expected": "one"}),
                json!({"id": "ref:bevel", "feature": "feat:bevel", "role": "surface", "expected": "one"}),
            ],
            vec![json!({"id": "occ:body", "name": "body", "part": "part:body"})],
        ),
    );
    assert_eq!(part["resolved_references"]["ref:top"].as_array().unwrap().len(), 1);
    assert_eq!(part["resolved_references"]["ref:wall"].as_array().unwrap().len(), 1);
    assert_eq!(part["resolved_references"]["ref:bevel"].as_array().unwrap().len(), 1);
    assert_export_watertight(&mut worker, &cache);

    let resolved = request(
        &mut worker,
        "resolve_features",
        json!({"references": [
            {"part": "body", "feature": "feat:hole", "role": "wall"},
            {"part": "body", "feature": "feat:bevel", "role": "surface"},
        ]}),
    );
    assert!(resolved.get("error").is_none(), "{resolved}");
    assert_eq!(resolved["result"]["references"][0]["status"], "resolved");
    assert_eq!(
        resolved["result"]["references"][0]["entities"],
        part["features"]["feat:hole/wall"]
    );
    assert_eq!(resolved["result"]["references"][1]["status"], "resolved");
    assert_eq!(
        resolved["result"]["references"][1]["entities"],
        part["features"]["feat:bevel/surface"]
    );

    // Missing target reference fails with REFERENCE_UNRESOLVED when a box cut removes the hole.
    let err = build_error(
        &mut worker,
        plan_with(
            vec![
                json!({
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [20.0, 20.0, 5.0], "anchor": "corner"},
                }),
                json!({
                    "id": "feat:hole",
                    "kind": "hole",
                    "operation": "cut",
                    "params": {"diameter": 4.0, "at": [10.0, 10.0]},
                }),
                json!({
                    "id": "feat:clear",
                    "kind": "box",
                    "operation": "cut",
                    "params": {"size": [4.0, 4.0, 5.0], "at": [8.0, 8.0, 0.0], "anchor": "corner"},
                }),
            ],
            vec![json!({"id": "ref:gone", "feature": "feat:hole", "role": "wall", "expected": "one"})],
            vec![json!({"id": "occ:body", "name": "body", "part": "part:body"})],
        ),
    );
    assert_eq!(err["data"]["code"], "REFERENCE_UNRESOLVED", "{err}");

    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn matrix_empty_disconnected_and_invalid_compositions_report_expected_codes() {
    let cache = temp_cache("errors");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());

    let cases = [
        (
            "disjoint_intersect",
            vec![
                json!({
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
                }),
                json!({
                    "id": "feat:none",
                    "kind": "box",
                    "operation": "intersect",
                    "params": {"size": [2.0, 2.0, 2.0], "at": [50.0, 50.0, 0.0], "anchor": "corner"},
                }),
            ],
            "BUILD_FAILED",
            "feat:none",
        ),
        (
            "full_cut_empty",
            vec![
                json!({
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
                }),
                json!({
                    "id": "feat:cut_all",
                    "kind": "box",
                    "operation": "cut",
                    "params": {"size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
                }),
            ],
            "BUILD_FAILED",
            "feat:cut_all",
        ),
        (
            "cut_before_add",
            vec![json!({
                "id": "feat:cut_first",
                "kind": "hole",
                "operation": "cut",
                "params": {"diameter": 4.0, "at": [5.0, 5.0]},
            })],
            "UNSUPPORTED_OPERATION",
            "feat:cut_first",
        ),
        (
            "offset_collapses",
            vec![
                json!({
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [20.0, 20.0, 20.0], "anchor": "corner"},
                }),
                json!({
                    "id": "feat:offset",
                    "kind": "offset",
                    "operation": "add",
                    "params": {"distance": -10.0},
                }),
            ],
            "OFFSET_COLLAPSES",
            "feat:offset",
        ),
        (
            "shell_all_faces",
            vec![
                json!({
                    "id": "feat:base",
                    "kind": "box",
                    "operation": "add",
                    "params": {"size": [20.0, 20.0, 20.0], "anchor": "corner"},
                }),
                json!({
                    "id": "feat:shell",
                    "kind": "shell",
                    "operation": "add",
                    "params": {"thickness": 2.0, "faces": "all"},
                }),
            ],
            "SHELL_FAILED",
            "feat:shell",
        ),
    ];

    for (label, features, expected_code, expected_feature) in cases {
        let err = build_error(&mut worker, plan(features));
        assert_eq!(err["data"]["code"], expected_code, "{label}: {err}");
        assert_eq!(err["data"]["feature"], expected_feature, "{label}: {err}");
    }

    // Disconnected multi-body result from disjoint additive boxes: 2 solids, 2 shells, watertight.
    let disconnected = build_part(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:left",
                "kind": "box",
                "operation": "add",
                "params": {"size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
            }),
            json!({
                "id": "feat:right",
                "kind": "box",
                "operation": "add",
                "params": {"size": [10.0, 10.0, 10.0], "at": [25.0, 0.0, 0.0], "anchor": "corner"},
            }),
        ]),
    );
    assert_close(disconnected["volume"].as_f64().unwrap(), 2000.0, "disconnected volume");
    assert_eq!(disconnected["solids"], 2);
    assert_eq!(disconnected["shells"], 2);
    assert_roles_present(&disconnected, &["feat:left/top", "feat:right/top"]);
    assert_export_watertight(&mut worker, &cache);

    let _ = std::fs::remove_dir_all(cache);
}

/// A hole's wall keeps its published name when a later feature turns the body
/// into a general solid, even where that feature never touches the hole.
#[test]
fn matrix_later_adds_keep_hole_wall_role() {
    let cache = temp_cache("hole-wall");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());
    for anchor in ["corner", "center"] {
        for (size, at) in [
            ([100.0, 4.0, 2.0], [0.0, 0.0, 0.0]),
            ([30.0, 4.0, 2.0], [1.0, 1.0, 1.0]),
            ([30.0, 4.0, 9.0], [1.0, 1.0, 0.0]),
        ] {
            let part = build_part(
                &mut worker,
                plan(vec![
                    json!({"id": "feat:base", "kind": "box", "operation": "add",
                        "params": {"size": [100.0, 60.0, 5.0], "anchor": anchor}}),
                    json!({"id": "feat:hole", "kind": "hole", "operation": "cut",
                        "params": {"diameter": 10.0, "at": [20.0, 20.0]}}),
                    json!({"id": "feat:bar", "kind": "box", "operation": "add",
                        "params": {"size": size, "at": at, "anchor": anchor}}),
                ]),
            );
            assert_eq!(
                part["features"]["feat:hole/wall"].as_array().map(Vec::len),
                Some(1),
                "{anchor} {size:?}: {}",
                part["features"]
            );
        }
    }
    let _ = std::fs::remove_dir_all(cache);
}

/// Hole-like cuts publish the same role names on a general solid as they do
/// on a plain box.
#[test]
fn matrix_machined_cuts_on_general_solid_publish_documented_roles() {
    let cache = temp_cache("machined-roles");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());
    for (kind, params, expected) in [
        ("hole", json!({"diameter": 6.0, "at": [15.0, 15.0]}), vec![("wall", 1)]),
        (
            "hole_pattern",
            json!({"diameter": 4.0, "at": [10.0, 10.0], "columns": 2, "rows": 1,
                "spacing_x": 10.0, "spacing_y": 10.0}),
            vec![("wall", 2)],
        ),
        (
            "counterbore",
            json!({"diameter": 6.0, "at": [15.0, 15.0], "counterbore_diameter": 10.0,
                "counterbore_depth": 3.0}),
            vec![("wall", 1), ("counterbore_wall", 1)],
        ),
        (
            "countersink",
            json!({"diameter": 6.0, "at": [15.0, 15.0], "countersink_diameter": 10.0}),
            vec![("wall", 1), ("countersink", 1)],
        ),
        (
            "pocket",
            json!({"size": [8.0, 6.0], "at": [15.0, 15.0], "depth": 3.0}),
            vec![("wall", 4), ("floor", 1)],
        ),
    ] {
        let part = build_part(
            &mut worker,
            plan(vec![
                json!({"id": "feat:base", "kind": "box", "operation": "add",
                    "params": {"size": [40.0, 30.0, 10.0], "anchor": "corner"}}),
                json!({"id": "feat:lug", "kind": "cylinder", "operation": "add",
                    "params": {"diameter": 8.0, "height": 10.0, "at": [32.0, 15.0, -5.0], "axis": "z"}}),
                json!({"id": "feat:cut", "kind": kind, "operation": "cut", "params": params}),
            ]),
        );
        for (role, count) in expected {
            assert_eq!(
                part["features"][format!("feat:cut/{role}")].as_array().map(Vec::len),
                Some(count),
                "{kind}/{role}: {}",
                part["features"]
            );
        }
    }
    let _ = std::fs::remove_dir_all(cache);
}

/// Counterbore, countersink and pocket depths start at the face under the tool,
/// not at the highest point of the part.
#[test]
fn matrix_machined_cut_depth_starts_at_the_face_under_the_tool() {
    let cache = temp_cache("cut-depth");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());
    // A 10 mm plate with a boss that stands 20 mm above it.
    let body = |cut: Value| {
        plan(vec![
            json!({"id": "feat:base", "kind": "box", "operation": "add",
                "params": {"size": [60.0, 30.0, 10.0], "anchor": "corner"}}),
            json!({"id": "feat:boss", "kind": "cylinder", "operation": "add",
                "params": {"diameter": 12.0, "height": 25.0, "at": [48.0, 15.0, 5.0], "axis": "z"}}),
            cut,
        ])
    };
    let solid = 60.0 * 30.0 * 10.0 + PI * 36.0 * 20.0;
    let bore = PI * 9.0;
    for (kind, params, removed) in [
        (
            "counterbore",
            json!({"diameter": 6.0, "at": [15.0, 15.0], "counterbore_diameter": 10.0,
                "counterbore_depth": 3.0}),
            bore * 7.0 + PI * 25.0 * 3.0,
        ),
        (
            // Over the boss the same depth starts at the boss top.
            "counterbore",
            json!({"diameter": 6.0, "at": [48.0, 15.0], "counterbore_diameter": 10.0,
                "counterbore_depth": 3.0}),
            bore * 27.0 + PI * 25.0 * 3.0,
        ),
        (
            "countersink",
            json!({"diameter": 6.0, "at": [15.0, 15.0], "countersink_diameter": 10.0,
                "angle": 90.0}),
            bore * 8.0 + PI * 2.0 / 3.0 * (9.0 + 15.0 + 25.0),
        ),
        (
            "pocket",
            json!({"size": [8.0, 6.0], "at": [15.0, 15.0], "depth": 3.0}),
            8.0 * 6.0 * 3.0,
        ),
    ] {
        let part = build_part(
            &mut worker,
            body(json!({"id": "feat:cut", "kind": kind, "operation": "cut", "params": params})),
        );
        assert_close(
            part["volume"].as_f64().unwrap(),
            solid - removed,
            &format!("{kind} at {}", params["at"]),
        );
    }
    // A cut beside the part is an error, not a cut that does nothing.
    let error = build_error(
        &mut worker,
        body(json!({"id": "feat:cut", "kind": "pocket", "operation": "cut",
            "params": {"size": [8.0, 6.0], "at": [100.0, 15.0], "depth": 3.0}})),
    );
    assert_eq!(error["data"]["feature"], "feat:cut", "{error}");
    assert_eq!(error["data"]["param"], "at", "{error}");
    let _ = std::fs::remove_dir_all(cache);
}

/// A hole with a depth stops at that depth, whatever solid it is cut into and
/// whichever side it opens on.
#[test]
fn matrix_blind_holes_stop_at_their_depth() {
    let cache = temp_cache("blind-holes");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());
    let base = json!({"id": "feat:base", "kind": "box", "operation": "add",
        "params": {"size": [60.0, 30.0, 10.0], "anchor": "corner"}});
    let boss = json!({"id": "feat:boss", "kind": "cylinder", "operation": "add",
        "params": {"diameter": 12.0, "height": 25.0, "at": [48.0, 15.0, 5.0], "axis": "z"}});
    let post = json!({"id": "feat:base", "kind": "cylinder", "operation": "add",
        "params": {"diameter": 26.0, "height": 57.0, "at": [0.0, 0.0, 7.0], "axis": "z"}});
    let plate = 60.0 * 30.0 * 10.0;
    let bossed = plate + PI * 36.0 * 20.0;
    let bore = PI * 9.0;
    for (label, solids, kind, params, volume, cut_middle) in [
        ("depth alone", vec![&base], "hole",
            json!({"diameter": 6.0, "depth": 4.0, "at": [15.0, 15.0]}), plate - bore * 4.0, 8.0),
        ("beside a boss", vec![&base, &boss], "hole",
            json!({"diameter": 6.0, "depth": 4.0, "through": false, "at": [15.0, 15.0]}),
            bossed - bore * 4.0, 8.0),
        ("from below", vec![&base, &boss], "hole",
            json!({"diameter": 6.0, "depth": 4.0, "at": [15.0, 15.0], "axis": "-z"}),
            bossed - bore * 4.0, 2.0),
        ("into a cylinder", vec![&post], "hole",
            json!({"diameter": 24.3, "depth": 26.5, "through": false, "at": [0.0, 0.0]}),
            PI * (169.0 * 57.0 - 12.15 * 12.15 * 26.5), 50.75),
        ("pattern", vec![&base], "hole_pattern",
            json!({"diameter": 6.0, "depth": 4.0, "at": [10.0, 10.0], "columns": 3, "rows": 2,
                "spacing_x": 10.0, "spacing_y": 10.0}), plate - bore * 24.0, 8.0),
        ("pattern from below", vec![&base], "hole_pattern",
            json!({"diameter": 6.0, "depth": 4.0, "at": [10.0, 10.0], "columns": 3, "rows": 2,
                "spacing_x": 10.0, "spacing_y": 10.0, "axis": "-z"}), plate - bore * 24.0, 2.0),
    ] {
        // Volume and height moment of the uncut solid.
        let (solid, moment) = match solids.as_slice() {
            [_, _] => (bossed, plate * 5.0 + (bossed - plate) * 20.0),
            [only] if **only == post => (PI * 169.0 * 57.0, PI * 169.0 * 57.0 * 35.5),
            _ => (plate, plate * 5.0),
        };
        let mut features = solids.into_iter().cloned().collect::<Vec<_>>();
        features.push(json!({"id": "feat:cut", "kind": kind, "operation": "cut", "params": params}));
        let part = build_part(&mut worker, plan(features));
        assert_close(part["volume"].as_f64().unwrap(), volume, label);
        for role in ["feat:cut/wall", "feat:cut/floor"] {
            assert!(
                part["features"][role].as_array().is_some_and(|faces| !faces.is_empty()),
                "{label}: {role} in {}", part["features"]
            );
        }
        // The centroid tells which side the hole was cut from.
        assert_close(
            part["centroid"][2].as_f64().unwrap(),
            (moment - (solid - volume) * cut_middle) / volume,
            &format!("{label}: centroid"),
        );
    }
    let _ = std::fs::remove_dir_all(cache);
}

/// A box accepts any further cut after its first one.
#[test]
fn matrix_box_accepts_cuts_after_the_first() {
    let cache = temp_cache("second-cuts");
    let mut worker = Worker::new(cache.clone(), "gen-composition".into());
    let bore = PI * 9.0 * 10.0;
    let cuts = |x: f64| {
        [
            ("hole", json!({"diameter": 6.0, "at": [x, 15.0]}), bore),
            ("hole", json!({"diameter": 6.0, "at": [x, 15.0], "depth": 4.0}), PI * 9.0 * 4.0),
            ("counterbore", json!({"diameter": 6.0, "at": [x, 15.0],
                "counterbore_diameter": 10.0, "counterbore_depth": 3.0}),
                bore + PI * 16.0 * 3.0),
            ("countersink", json!({"diameter": 6.0, "at": [x, 15.0],
                "countersink_diameter": 10.0, "angle": 90.0}),
                PI * 9.0 * 8.0 + PI * 2.0 / 3.0 * 49.0),
            ("pocket", json!({"size": [8.0, 6.0], "at": [x, 15.0], "depth": 3.0}), 144.0),
        ]
    };
    for (first, first_params, first_volume) in cuts(15.0) {
        for (second, second_params, second_volume) in cuts(45.0) {
            let part = build_part(
                &mut worker,
                plan(vec![
                    json!({"id": "feat:base", "kind": "box", "operation": "add",
                        "params": {"size": [60.0, 30.0, 10.0], "anchor": "corner"}}),
                    json!({"id": "feat:a", "kind": first, "operation": "cut", "params": first_params}),
                    json!({"id": "feat:b", "kind": second, "operation": "cut", "params": second_params}),
                ]),
            );
            let label = format!("{first} then {second}");
            assert_close(
                part["volume"].as_f64().unwrap(),
                18000.0 - first_volume - second_volume,
                &label,
            );
            for role in ["feat:a/wall", "feat:b/wall"] {
                assert!(
                    part["features"][role].as_array().is_some_and(|faces| !faces.is_empty()),
                    "{label}: {role} in {}", part["features"]
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(cache);
}
