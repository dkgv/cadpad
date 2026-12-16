//! Axis-aligned box booleans: additive compounds, split, cut, fuse, intersect
//! and structured empty-result failures.
use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-booleans-{label}-{}-{}-{}",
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
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-booleans",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-booleans-1",
        "method": method,
        "params": params,
    });
    let response = worker.handle_request(&request);
    assert_eq!(response["jsonrpc"], "2.0");
    response
}

fn plan(features: Vec<Value>) -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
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

fn feature(id: &str, operation: Option<&str>, size: [f64; 3], at: [f64; 3]) -> Value {
    let mut object = json!({
        "id": id,
        "kind": "box",
        "params": {"size": size, "at": at, "anchor": "corner"},
        "suppressed": false,
        "version": 1,
    });
    if let Some(operation) = operation {
        object["operation"] = json!(operation);
    }
    object
}

fn build(worker: &mut Worker, plan: Value) -> Value {
    let response = request(worker, "build", json!({"plan": plan, "generate_mesh": true}));
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["parts"][0].clone()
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
        assert_eq!(directed.get(&(pair.0, pair.1)).copied().unwrap_or(0), 1, "edge {pair:?}");
        assert_eq!(directed.get(&(pair.1, pair.0)).copied().unwrap_or(0), 1, "edge {pair:?}");
    }
}

#[test]
fn additive_separated_boxes_accumulate_volume_roles_and_watertight_solids() {
    let cache = temp_cache("additive");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let features = vec![
        feature("feat:base", Some("add"), [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
        feature("feat:far", None, [10.0, 10.0, 10.0], [20.0, 0.0, 0.0]),
    ];
    let part = build(&mut worker, plan(features.clone()));
    assert_close(part["volume"].as_f64().unwrap(), 2000.0, "volume");
    assert_close(part["area"].as_f64().unwrap(), 1200.0, "area");
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([30.0, 10.0, 10.0]));
    assert_eq!(part["solids"], 2);
    assert_eq!(part["shells"], 2);
    assert_eq!(part["face_count"], 12);
    assert_eq!(part["edge_count"], 24);
    assert_eq!(part["features"]["feat:base/top"], json!(["face:5"]));
    assert_eq!(part["features"]["feat:far/top"], json!(["face:11"]));
    assert_eq!(part["features"]["top"], json!(["face:5", "face:11"]));
    let fingerprint = part["geometry_fingerprint"]["sha256"].clone();
    let rebuilt = build(&mut worker, plan(features));
    assert_eq!(rebuilt["geometry_fingerprint"]["sha256"], fingerprint);
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn split_box_produces_two_touching_solids_with_source_roles() {
    let cache = temp_cache("split");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let features = vec![
        feature("feat:base", None, [20.0, 10.0, 5.0], [0.0, 0.0, 0.0]),
        feature("feat:cut", Some("split"), [10.0, 10.0, 5.0], [10.0, 0.0, 0.0]),
    ];
    let part = build(&mut worker, plan(features));
    assert_close(part["volume"].as_f64().unwrap(), 1000.0, "volume");
    assert_close(part["area"].as_f64().unwrap(), 800.0, "area");
    assert_eq!(part["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["max"], json!([20.0, 10.0, 5.0]));
    assert_eq!(part["solids"], 2);
    assert_eq!(part["face_count"], 12);
    assert_eq!(part["features"]["feat:base/top"].as_array().unwrap().len(), 2);
    assert_eq!(
        part["features"]["feat:base/bottom"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        part["features"]["feat:base/y_min"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        part["features"]["feat:base/y_max"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(part["features"]["feat:base/x_min"], json!(["face:0"]));
    assert_eq!(part["features"]["feat:base/x_max"], json!(["face:7"]));
    assert_eq!(part["features"]["feat:cut/surface"].as_array().unwrap().len(), 2);
    // Each of the two solids is a closed manifold even though they touch.
    assert_face_range_watertight(&cache, &part, 0, 6);
    assert_face_range_watertight(&cache, &part, 6, 12);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn boolean_cut_fuse_intersect_are_exact_and_empty_results_fail() {
    let cache = temp_cache("ops");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let cut = build(
        &mut worker,
        plan(vec![
            feature("feat:base", None, [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
            feature("feat:cut", Some("cut"), [4.0, 4.0, 10.0], [0.0, 0.0, 0.0]),
        ]),
    );
    assert_close(cut["volume"].as_f64().unwrap(), 840.0, "cut volume");
    assert_close(cut["area"].as_f64().unwrap(), 568.0, "cut area");
    assert_eq!(cut["solids"], 1);
    assert_eq!(cut["bounds"]["min"], json!([0.0, 0.0, 0.0]));
    assert_eq!(cut["bounds"]["max"], json!([10.0, 10.0, 10.0]));
    assert_export_watertight(&mut worker, &cache);

    let fused = build(
        &mut worker,
        plan(vec![
            feature("feat:base", None, [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
            feature("feat:fuse", Some("fuse"), [10.0, 10.0, 10.0], [5.0, 0.0, 0.0]),
        ]),
    );
    assert_close(fused["volume"].as_f64().unwrap(), 1500.0, "fuse volume");
    assert_close(fused["area"].as_f64().unwrap(), 800.0, "fuse area");
    assert_eq!(fused["bounds"]["max"], json!([15.0, 10.0, 10.0]));
    assert_eq!(fused["solids"], 1);
    assert_eq!(fused["face_count"], 10);

    let intersected = build(
        &mut worker,
        plan(vec![
            feature("feat:base", None, [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
            feature("feat:keep", Some("intersect"), [10.0, 10.0, 10.0], [5.0, 0.0, 0.0]),
        ]),
    );
    assert_close(
        intersected["volume"].as_f64().unwrap(),
        500.0,
        "intersect volume",
    );
    assert_close(
        intersected["area"].as_f64().unwrap(),
        400.0,
        "intersect area",
    );
    assert_eq!(intersected["bounds"]["min"], json!([5.0, 0.0, 0.0]));
    assert_eq!(intersected["bounds"]["max"], json!([10.0, 10.0, 10.0]));

    let empty = request(
        &mut worker,
        "build",
        json!({"plan": plan(vec![
            feature("feat:base", None, [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
            feature("feat:none", Some("intersect"), [1.0, 1.0, 1.0], [50.0, 50.0, 0.0]),
        ]), "generate_mesh": false}),
    );
    assert_eq!(empty["error"]["data"]["code"], "BUILD_FAILED", "{empty}");
    assert_eq!(empty["error"]["data"]["feature"], "feat:none");

    let removed = request(
        &mut worker,
        "build",
        json!({"plan": plan(vec![
            feature("feat:base", None, [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
            feature("feat:cut", Some("cut"), [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
        ]), "generate_mesh": false}),
    );
    assert_eq!(removed["error"]["data"]["code"], "BUILD_FAILED", "{removed}");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn m5_box_union_cut_face_merging_and_enclosed_void_shells() {
    let cache = temp_cache("m5-boxes");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let union = build(
        &mut worker,
        plan(vec![
            feature("feat:a", Some("add"), [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
            feature("feat:b", Some("add"), [10.0, 10.0, 10.0], [5.0, 5.0, 5.0]),
        ]),
    );
    assert_close(union["volume"].as_f64().unwrap(), 1875.0, "B1 union volume");
    assert_eq!(union["bounds"]["max"], json!([15.0, 15.0, 15.0]));
    assert_eq!(union["face_count"], 12);
    assert_eq!(union["solids"], 1);
    assert_eq!(union["shells"], 1);
    assert_export_watertight(&mut worker, &cache);

    let cut = build(
        &mut worker,
        plan(vec![
            feature("feat:a", Some("add"), [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
            feature("feat:b", Some("cut"), [10.0, 10.0, 10.0], [5.0, 5.0, 5.0]),
        ]),
    );
    assert_close(cut["volume"].as_f64().unwrap(), 875.0, "B1 cut volume");
    assert_eq!(cut["face_count"], 9);
    assert_eq!(cut["solids"], 1);
    assert_eq!(cut["shells"], 1);
    assert_export_watertight(&mut worker, &cache);

    let reversed = build(
        &mut worker,
        plan(vec![
            feature("feat:b", Some("add"), [10.0, 10.0, 10.0], [5.0, 5.0, 5.0]),
            feature("feat:a", Some("cut"), [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
        ]),
    );
    assert_close(reversed["volume"].as_f64().unwrap(), 875.0, "B1 reverse cut volume");
    assert_eq!(reversed["face_count"], 9);
    assert_eq!(reversed["solids"], 1);
    assert_eq!(reversed["shells"], 1);
    assert_export_watertight(&mut worker, &cache);

    let contact = build(
        &mut worker,
        plan(vec![
            feature("feat:a", Some("add"), [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
            feature("feat:b", Some("add"), [10.0, 10.0, 10.0], [10.0, 0.0, 0.0]),
        ]),
    );
    assert_close(contact["volume"].as_f64().unwrap(), 2000.0, "B5 volume");
    assert_eq!(contact["bounds"]["max"], json!([20.0, 10.0, 10.0]));
    assert_eq!(contact["face_count"], 10);
    assert_eq!(contact["solids"], 1);
    assert_eq!(contact["shells"], 1);
    assert_export_watertight(&mut worker, &cache);

    let cavity = build(
        &mut worker,
        plan(vec![
            feature("feat:a", Some("add"), [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
            feature("feat:b", Some("cut"), [6.0, 6.0, 6.0], [2.0, 2.0, 2.0]),
        ]),
    );
    assert_close(cavity["volume"].as_f64().unwrap(), 784.0, "B3 volume");
    assert_eq!(cavity["solids"], 1);
    assert_eq!(cavity["shells"], 2);
    assert_eq!(cavity["face_count"], 12);
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn m5_box_sphere_intersection_is_exact_and_watertight() {
    let cache = temp_cache("m5-b9");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let features = vec![
        feature("feat:cube", Some("add"), [20.0, 20.0, 20.0], [-10.0, -10.0, -10.0]),
        json!({
            "id": "feat:sphere",
            "kind": "sphere",
            "operation": "intersect",
            "params": {"diameter": 24.0, "at": [0.0, 0.0, 0.0]},
        }),
    ];
    let part = build(&mut worker, plan(features));
    assert_close(part["volume"].as_f64().unwrap(), 2032.0 * std::f64::consts::PI, "B9 volume");
    assert_close(part["area"].as_f64().unwrap(), 552.0 * std::f64::consts::PI, "B9 area");
    assert_eq!(part["bounds"]["min"], json!([-10.0, -10.0, -10.0]));
    assert_eq!(part["bounds"]["max"], json!([10.0, 10.0, 10.0]));
    assert_eq!(part["face_count"], 7);
    assert_eq!(part["solids"], 1);
    assert_eq!(part["shells"], 1);
    let face_types = buffer_u32(&cache, &part, "face_types");
    assert_eq!(face_types.iter().filter(|code| **code == 0).count(), 6);
    assert_eq!(face_types.iter().filter(|code| **code == 3).count(), 1);
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

fn b10_expected_volume() -> f64 {
    fn integrand(theta: f64) -> f64 {
        let sin = theta.sin();
        let cos = theta.cos();
        200.0 * cos * cos * (64.0 - 25.0 * sin * sin).sqrt()
    }
    let n = 8192usize;
    let h = std::f64::consts::FRAC_PI_2 / n as f64;
    let mut sum = integrand(0.0) + integrand(std::f64::consts::FRAC_PI_2);
    for index in 1..n {
        let x = index as f64 * h;
        sum += if index % 2 == 0 { 2.0 } else { 4.0 } * integrand(x);
    }
    sum * h / 3.0
}

fn cylinder(id: &str, operation: &str, diameter: f64, height: f64, at: [f64; 3], axis: &str) -> Value {
    json!({
        "id": id,
        "kind": "cylinder",
        "operation": operation,
        "params": {"diameter": diameter, "height": height, "at": at, "axis": axis},
    })
}

#[test]
fn m5_perpendicular_cylinder_intersections_are_exact_and_watertight() {
    let cache = temp_cache("m5-b10");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let b10 = build(
        &mut worker,
        plan(vec![
            cylinder("feat:x", "add", 10.0, 40.0, [-20.0, 0.0, 0.0], "x"),
            cylinder("feat:z", "intersect", 16.0, 40.0, [0.0, 0.0, -20.0], "z"),
        ]),
    );
    assert_close(b10["volume"].as_f64().unwrap(), b10_expected_volume(), "B10 volume");
    assert_eq!(b10["bounds"]["min"], json!([-8.0, -5.0, -5.0]));
    assert_eq!(b10["bounds"]["max"], json!([8.0, 5.0, 5.0]));
    assert_eq!(b10["solids"], 1);
    assert_eq!(b10["shells"], 1);
    assert_export_watertight(&mut worker, &cache);

    let b11 = build(
        &mut worker,
        plan(vec![
            cylinder("feat:x", "add", 10.0, 40.0, [-20.0, 0.0, 0.0], "x"),
            cylinder("feat:z", "intersect", 10.0, 40.0, [0.0, 0.0, -20.0], "z"),
        ]),
    );
    assert_close(b11["volume"].as_f64().unwrap(), 2000.0 / 3.0, "B11 volume");
    assert_eq!(b11["bounds"]["min"], json!([-5.0, -5.0, -5.0]));
    assert_eq!(b11["bounds"]["max"], json!([5.0, 5.0, 5.0]));
    assert_eq!(b11["solids"], 1);
    assert_eq!(b11["shells"], 1);
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn m6_split_box_and_non_box_solids_preserve_total_volume() {
    let cache = temp_cache("m6-split");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());

    // 1. Box split by axis-aligned plane.
    let box_plane = build(
        &mut worker,
        plan(vec![
            feature("feat:base", None, [20.0, 10.0, 5.0], [0.0, 0.0, 0.0]),
            json!({
                "id": "feat:split",
                "kind": "split",
                "operation": "split",
                "params": {"axis": "x", "offset": 7.5},
            }),
        ]),
    );
    assert_eq!(box_plane["solids"], 2);
    assert_close(box_plane["volume"].as_f64().unwrap(), 1000.0, "box plane split volume");
    assert_face_range_watertight(&cache, &box_plane, 0, 6);
    assert_face_range_watertight(&cache, &box_plane, 6, 12);

    // 2. Box split by oblique plane.
    let box_oblique = build(
        &mut worker,
        plan(vec![
            feature("feat:base", None, [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]),
            json!({
                "id": "feat:split",
                "kind": "split",
                "operation": "split",
                "params": {"normal": [1.0, 1.0, 0.0], "origin": [5.0, 5.0, 0.0]},
            }),
        ]),
    );
    assert_eq!(box_oblique["solids"], 2);
    assert_close(box_oblique["volume"].as_f64().unwrap(), 1000.0, "box oblique split volume");
    let fc = box_oblique["face_count"].as_u64().unwrap() as usize;
    assert_face_range_watertight(&cache, &box_oblique, 0, fc / 2);
    assert_face_range_watertight(&cache, &box_oblique, fc / 2, fc);

    // 3. Cylinder split by perpendicular plane (exact analytic).
    let cyl_expected = std::f64::consts::PI * 25.0 * 20.0;
    let cyl_plane = build(
        &mut worker,
        plan(vec![
            cylinder("feat:cyl", "add", 10.0, 20.0, [0.0, 0.0, 0.0], "z"),
            json!({
                "id": "feat:split",
                "kind": "split",
                "operation": "split",
                "params": {"axis": "z", "offset": 8.0},
            }),
        ]),
    );
    assert_eq!(cyl_plane["solids"], 2);
    assert_close(cyl_plane["volume"].as_f64().unwrap(), cyl_expected, "cyl plane split volume");
    assert_face_range_watertight(&cache, &cyl_plane, 0, 3);
    assert_face_range_watertight(&cache, &cyl_plane, 3, 6);

    // 4. Cylinder split by box cutter.
    let cyl_box = build(
        &mut worker,
        plan(vec![
            cylinder("feat:cyl", "add", 10.0, 20.0, [0.0, 0.0, 0.0], "z"),
            feature("feat:cutter", Some("split"), [20.0, 20.0, 20.0], [-10.0, -10.0, 8.0]),
        ]),
    );
    assert_eq!(cyl_box["solids"], 2);
    assert_close(cyl_box["volume"].as_f64().unwrap(), cyl_expected, "cyl box split volume");
    assert_face_range_watertight(&cache, &cyl_box, 0, 3);
    assert_face_range_watertight(&cache, &cyl_box, 3, 6);

    // 5. Sphere split by plane.
    let sphere_base = build(
        &mut worker,
        plan(vec![json!({
            "id": "feat:sphere",
            "kind": "sphere",
            "operation": "add",
            "params": {"diameter": 20.0, "at": [0.0, 0.0, 0.0]},
        })]),
    );
    let sphere_split = build(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:sphere",
                "kind": "sphere",
                "operation": "add",
                "params": {"diameter": 20.0, "at": [0.0, 0.0, 0.0]},
            }),
            json!({
                "id": "feat:split",
                "kind": "split",
                "operation": "split",
                "params": {"axis": "z", "offset": 2.0},
            }),
        ]),
    );
    assert_eq!(sphere_split["solids"], 2);
    let sphere_vol_ratio =
        (sphere_split["volume"].as_f64().unwrap() - sphere_base["volume"].as_f64().unwrap()).abs()
            / sphere_base["volume"].as_f64().unwrap();
    assert!(sphere_vol_ratio < 0.01, "sphere split volume ratio diff {sphere_vol_ratio}");
    assert_face_range_watertight(&cache, &sphere_split, 0, 2);
    assert_face_range_watertight(&cache, &sphere_split, 2, 4);

    // 6. Extrude split by plane.
    let extrude_split = build(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:ext",
                "kind": "extrude",
                "operation": "add",
                "params": {
                    "profile": {"kind": "rectangle", "size": [10.0, 8.0]},
                    "height": 12.0,
                    "at": [0.0, 0.0, 0.0],
                    "axis": "z",
                },
            }),
            json!({
                "id": "feat:split",
                "kind": "split",
                "operation": "split",
                "params": {"axis": "z", "offset": 5.0},
            }),
        ]),
    );
    assert_eq!(extrude_split["solids"], 2);
    assert_close(extrude_split["volume"].as_f64().unwrap(), 960.0, "extrude split volume");
    let ext_fc = extrude_split["face_count"].as_u64().unwrap() as usize;
    assert_face_range_watertight(&cache, &extrude_split, 0, ext_fc / 2);
    assert_face_range_watertight(&cache, &extrude_split, ext_fc / 2, ext_fc);

    // 7. Revolve split by plane.
    let revolve_base = build(
        &mut worker,
        plan(vec![json!({
            "id": "feat:rev",
            "kind": "revolve",
            "operation": "add",
            "params": {
                "profile": {
                    "kind": "polygon",
                    "points": [[5.0, 0.0], [10.0, 0.0], [10.0, 10.0], [5.0, 10.0]],
                },
                "at": [0.0, 0.0, 0.0],
                "axis": "z",
            },
        })]),
    );
    let revolve_split = build(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:rev",
                "kind": "revolve",
                "operation": "add",
                "params": {
                    "profile": {
                        "kind": "polygon",
                        "points": [[5.0, 0.0], [10.0, 0.0], [10.0, 10.0], [5.0, 10.0]],
                    },
                    "at": [0.0, 0.0, 0.0],
                    "axis": "z",
                },
            }),
            json!({
                "id": "feat:split",
                "kind": "split",
                "operation": "split",
                "params": {"axis": "z", "offset": 4.0},
            }),
        ]),
    );
    assert_eq!(revolve_split["solids"], 2);
    let rev_vol_ratio =
        (revolve_split["volume"].as_f64().unwrap() - revolve_base["volume"].as_f64().unwrap()).abs()
            / revolve_base["volume"].as_f64().unwrap();
    assert!(rev_vol_ratio < 0.01, "revolve split volume ratio diff {rev_vol_ratio}");
    let rev_fc = revolve_split["face_count"].as_u64().unwrap() as usize;
    assert_face_range_watertight(&cache, &revolve_split, 0, rev_fc / 2);
    assert_face_range_watertight(&cache, &revolve_split, rev_fc / 2, rev_fc);

    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn m6_section_cylinder_angled_ellipse_area_and_box_polygon_area() {
    let cache = temp_cache("m6-section");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());

    // Cylinder of radius R = 10, height = 100 along Z centered at origin.
    let _part = build(
        &mut worker,
        plan(vec![cylinder("feat:cyl", "add", 20.0, 100.0, [0.0, 0.0, -50.0], "z")]),
    );

    let r = 10.0_f64;
    let base_area = std::f64::consts::PI * r * r;
    for angle_deg in [0.0_f64, 30.0, 45.0, 60.0] {
        let resp = request(
            &mut worker,
            "inspect",
            json!({
                "query": "section",
                "entities": [{"instance_id": "occ:body"}],
                "axis": "z",
                "offset": 0.0,
                "angle_deg": angle_deg,
                "radial_axis": "z",
            }),
        );
        assert!(resp.get("error").is_none(), "{resp}");
        let area = resp["result"]["sections"][0]["area"].as_f64().unwrap();
        let expected = base_area / angle_deg.to_radians().cos();
        assert_close(area, expected, &format!("cylinder section angle {angle_deg}"));
    }

    // Also test explicit `normal` vector at 30 degrees from Z.
    let normal_resp = request(
        &mut worker,
        "inspect",
        json!({
            "query": "section",
            "entities": [{"instance_id": "occ:body"}],
            "normal": [0.0, 0.5, 0.75_f64.sqrt()],
            "offset": 0.0,
            "radial_axis": "z",
        }),
    );
    assert!(normal_resp.get("error").is_none(), "{normal_resp}");
    let normal_area = normal_resp["result"]["sections"][0]["area"].as_f64().unwrap();
    assert_close(
        normal_area,
        base_area / (30.0_f64.to_radians().cos()),
        "cylinder section explicit normal 30 deg",
    );

    // Box section area (axis-aligned and 45-degree oblique).
    let _box_part = build(
        &mut worker,
        plan(vec![feature("feat:box", None, [10.0, 20.0, 30.0], [0.0, 0.0, 0.0])]),
    );
    let box_z = request(
        &mut worker,
        "inspect",
        json!({
            "query": "section",
            "entities": [{"instance_id": "occ:body"}],
            "axis": "z",
            "offset": 15.0,
        }),
    );
    assert_close(
        box_z["result"]["sections"][0]["area"].as_f64().unwrap(),
        200.0,
        "box z section area",
    );
    let box_oblique = request(
        &mut worker,
        "inspect",
        json!({
            "query": "section",
            "entities": [{"instance_id": "occ:body"}],
            "normal": [1.0, 0.0, 1.0],
            "origin": [5.0, 10.0, 15.0],
        }),
    );
    assert_close(
        box_oblique["result"]["sections"][0]["area"].as_f64().unwrap(),
        200.0 * std::f64::consts::SQRT_2,
        "box 45-deg oblique section area",
    );

    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn general_brep_booleans_and_chaining_via_kernel() {
    let cache = std::env::temp_dir().join(format!("cadpad-brep-bool-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    std::fs::create_dir_all(&cache).unwrap();
    let mut worker = Worker::new(cache.clone(), "gen-booleans".to_owned());

    // 1. Rotated box cut by an axis-aligned box.
    // A 10x10x10 cube rotated 45 deg around Z, cut by a box covering x >= 0.
    // By symmetry, half of the volume (500 mm^3) remains.
    let rotated_cut = build(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:base",
                "kind": "box",
                "operation": "add",
                "params": { "size": [10.0, 10.0, 10.0], "at": [-5.0, -5.0, 0.0] }
            }),
            json!({
                "id": "feat:rot",
                "kind": "transform",
                "operation": "add",
                "params": { "rotate": [0.0, 0.0, 45.0] }
            }),
            json!({
                "id": "feat:cut",
                "kind": "box",
                "operation": "cut",
                "params": { "size": [20.0, 20.0, 20.0], "at": [0.0, -10.0, -5.0] }
            }),
        ]),
    );
    let rotated_cut_vol = rotated_cut["volume"].as_f64().unwrap();
    assert_close(rotated_cut_vol, 500.0, "rotated box half-cut volume");

    // 2. Overlapping additive extrudes fused via cadpad-kernel, then chained with box cut & extrude intersect.
    // First extrude: 20x10x10 ([0..20] x [0..10] x [0..10]), vol = 2000.
    // Second overlapping extrude: 10x20x10 ([0..10] x [0..20] x [0..10]), vol = 2000.
    // Overlap: [0..10] x [0..10] x [0..10], vol = 1000.
    // Union volume = 2000 + 2000 - 1000 = 3000.
    let fused_extrudes = build(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:e1",
                "kind": "extrude",
                "operation": "add",
                "params": {
                    "profile": { "kind": "rectangle", "size": [20.0, 10.0], "center": [10.0, 5.0] },
                    "height": 10.0
                }
            }),
            json!({
                "id": "feat:e2",
                "kind": "extrude",
                "operation": "add",
                "params": {
                    "profile": { "kind": "rectangle", "size": [10.0, 20.0], "center": [5.0, 10.0] },
                    "height": 10.0
                }
            }),
        ]),
    );
    let fused_vol = fused_extrudes["volume"].as_f64().unwrap();
    assert_close(fused_vol, 3000.0, "overlapping extrude union volume");

    // 3. Chain another box cut + extrude intersect on top of the B-rep solid.
    // Cut [15..25] x [0..10] x [0..10] (removes 5x10x10 = 500, leaving 2500).
    // Then intersect with [0..15] x [0..15] x [0..5] (keeps bottom half z in [0..5],
    // which is (15x10 - 0 + 5x10) * 5? Wait: x in [0..15], y in [0..15] has
    // [0..15]x[0..10] (150) + [0..10]x[10..15] (50) = 200 area, times height 5 = 1000).
    let chained = build(
        &mut worker,
        plan(vec![
            json!({
                "id": "feat:e1",
                "kind": "extrude",
                "operation": "add",
                "params": {
                    "profile": { "kind": "rectangle", "size": [20.0, 10.0], "center": [10.0, 5.0] },
                    "height": 10.0
                }
            }),
            json!({
                "id": "feat:e2",
                "kind": "extrude",
                "operation": "add",
                "params": {
                    "profile": { "kind": "rectangle", "size": [10.0, 20.0], "center": [5.0, 10.0] },
                    "height": 10.0
                }
            }),
            json!({
                "id": "feat:cut_tip",
                "kind": "box",
                "operation": "cut",
                "params": { "size": [10.0, 10.0, 10.0], "at": [15.0, 0.0, 0.0] }
            }),
            json!({
                "id": "feat:cap",
                "kind": "extrude",
                "operation": "intersect",
                "params": {
                    "profile": { "kind": "rectangle", "size": [15.0, 15.0], "center": [7.5, 7.5] },
                    "height": 5.0
                }
            }),
        ]),
    );
    let chained_vol = chained["volume"].as_f64().unwrap();
    assert_close(chained_vol, 1000.0, "chained B-rep cut + extrude intersect volume");

    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn box_cut_on_accumulated_extrude_compound_trims_each_component() {
    let cache = temp_cache("compound-box-cut");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let features = vec![
        json!({
            "id": "feat:a",
            "kind": "extrude",
            "operation": "add",
            "params": {
                "profile": {"kind": "polygon", "points": [[0, 0], [10, 0], [10, 10], [0, 10]]},
                "height": 10.0,
            },
        }),
        json!({
            "id": "feat:b",
            "kind": "extrude",
            "operation": "add",
            "params": {
                "profile": {"kind": "polygon", "points": [[10, 0], [20, 0], [20, 10], [10, 10]]},
                "height": 10.0,
            },
        }),
        json!({
            "id": "feat:slot",
            "kind": "box",
            "operation": "cut",
            "params": {"size": [5.0, 4.0, 20.0], "at": [7.0, 3.0, -5.0], "anchor": "corner"},
        }),
    ];
    let part = build(&mut worker, plan(features));
    assert_close(part["volume"].as_f64().unwrap(), 1800.0, "compound box cut volume");
    assert_eq!(part["solids"], 2);
    assert_eq!(part["shells"], 2);
    assert_eq!(part["face_count"], 20);
    let exported = request(&mut worker, "export", json!({"format": "STL", "pose_version": 0}));
    assert!(exported.get("error").is_none(), "{exported}");
    let _ = std::fs::remove_dir_all(cache);
}
