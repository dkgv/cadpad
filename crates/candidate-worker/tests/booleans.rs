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

#[test]
fn rounded_coordinate_taper_cuts_then_hex_and_bolt_cuts_build() {
    let cache = temp_cache("rounded-taper");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let bolt = |id: &str, y: f64| {
        json!({
            "id": id, "kind": "cylinder", "operation": "cut", "suppressed": false, "version": 1,
            "params": {"diameter": 8.5, "height": 25.5, "axis": "x", "at": [196.5, y, 16.0]},
        })
    };
    let features = vec![
        json!({
            "id": "feat:spine_inner", "kind": "extrude", "operation": "add",
            "suppressed": false, "version": 1,
            "params": {
                "profile": {"kind": "polygon", "points": [[15.0, -14.636364], [221.0, -24.0], [221.0, 24.0], [15.0, 14.636364]]},
                "height": 16.0, "at": [0, 0, 0],
            },
        }),
        json!({
            "id": "feat:nose_flange", "kind": "box", "operation": "add",
            "suppressed": false, "version": 1,
            "params": {"size": [9.0, 48.0, 60.0], "at": [212.0, -24.0, 0], "anchor": "corner"},
        }),
        json!({
            "id": "feat:taper_cut_neg", "kind": "extrude", "operation": "cut",
            "suppressed": false, "version": 1,
            "params": {
                "profile": {"kind": "polygon", "points": [[45.0, -16.0], [45.0, -60.0], [222.0, -60.0], [222.0, -24.045455]]},
                "height": 70.0, "at": [0, 0, -5.0],
            },
        }),
        json!({
            "id": "feat:taper_cut_pos", "kind": "extrude", "operation": "cut",
            "suppressed": false, "version": 1,
            "params": {
                "profile": {"kind": "polygon", "points": [[45.0, 16.0], [222.0, 24.045455], [222.0, 60.0], [45.0, 60.0]]},
                "height": 70.0, "at": [0, 0, -5.0],
            },
        }),
        bolt("feat:fbolt_0", -9.0),
        bolt("feat:fbolt_1", 9.0),
        json!({
            "id": "feat:low_nut_hex_0", "kind": "extrude", "operation": "cut",
            "suppressed": false, "version": 1,
            "params": {
                "profile": {"kind": "polygon", "points": [[-16.0, -1.148], [-22.8, -5.074], [-22.8, -12.926], [-16.0, -16.852], [-9.2, -12.926], [-9.2, -5.074]]},
                "height": 13.6, "axis": "x", "at": [198.4, 0, 0],
            },
        }),
        json!({
            "id": "feat:low_nut_chan_0", "kind": "box", "operation": "cut",
            "suppressed": false, "version": 1,
            "params": {"size": [13.6, 16.0, 13.6], "at": [198.4, -25.0, 9.2], "anchor": "corner"},
        }),
    ];
    let part = build(&mut worker, plan(features));
    assert!(part["volume"].as_f64().unwrap() > 0.0);
    let _ = std::fs::remove_dir_all(cache);
}

/// A keyhole slot: a box cut exactly as wide as a cylindrical bore, reaching
/// from the edge to the bore's axis. Its walls are tangent to the bore and it
/// overlaps the hole only partially, which the analytic holed-box shortcut
/// cannot represent; it must fall back to the exact boolean.
#[test]
fn keyhole_slot_tangent_to_a_bore_builds_exactly() {
    let cache = temp_cache("keyhole-slot");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let features = vec![
        json!({
            "id": "feat:plate", "kind": "box", "operation": "add", "suppressed": false, "version": 1,
            "params": {"size": [6.0, 10.0, 12.7], "at": [-14.0, -5.0, 91.3], "anchor": "corner"},
        }),
        json!({
            "id": "feat:rod_notch", "kind": "cylinder", "operation": "cut", "suppressed": false, "version": 1,
            "params": {"diameter": 6.2, "height": 8.0, "axis": "x", "at": [-15.0, 0.0, 96.0]},
        }),
        json!({
            "id": "feat:rod_entry", "kind": "box", "operation": "cut", "suppressed": false, "version": 1,
            "params": {"size": [8.0, 6.2, 5.7], "at": [-15.0, -3.1, 90.3], "anchor": "corner"},
        }),
    ];
    let part = build(&mut worker, plan(features));
    let r: f64 = 3.1;
    let bore = std::f64::consts::PI * r * r * 6.0;
    let slot_below_axis = 6.0 * 6.2 * (96.0 - 91.3) - 0.5 * std::f64::consts::PI * r * r * 6.0;
    let expected = 6.0 * 10.0 * 12.7 - bore - slot_below_axis;
    let volume = part["volume"].as_f64().unwrap();
    assert!((volume - expected).abs() < 1e-3 * expected, "volume {volume} vs {expected}");
    let _ = std::fs::remove_dir_all(cache);
}

fn raw_feature(id: &str, kind: &str, operation: &str, params: Value) -> Value {
    json!({
        "id": id,
        "kind": kind,
        "operation": operation,
        "params": params,
        "suppressed": false,
        "version": 1,
    })
}

/// A rounded-rectangle foot plate (r = 4 corners as 4-segment polylines)
/// overlapping a ladder strip and a slot cut through it, as on a frame beam.
fn foot(operation: &str) -> Value {
    let points = json!([
        [690.37, -18.0], [690.0655, -16.4693], [689.1984, -15.1716], [687.9007, -14.3045],
        [686.37, -14.0], [654.37, -14.0], [652.8393, -14.3045], [651.5416, -15.1716],
        [650.6745, -16.4693], [650.37, -18.0], [650.37, -66.0], [650.6745, -67.5307],
        [651.5416, -68.8284], [652.8393, -69.6955], [654.37, -70.0], [686.37, -70.0],
        [687.9007, -69.6955], [689.1984, -68.8284], [690.0655, -67.5307], [690.37, -66.0]
    ]);
    raw_feature(
        "feat:foot",
        "extrude",
        operation,
        json!({"profile": {"kind": "polygon", "points": points}, "height": 6.0, "at": [0, 0, 0]}),
    )
}

fn ladder() -> Value {
    raw_feature(
        "feat:ladder",
        "box",
        "add",
        json!({"size": [269.37, 48.0, 3.0], "at": [421.0, -24.0, 0], "anchor": "corner"}),
    )
}

#[test]
fn overlapping_adds_fuse_whatever_the_order_or_existing_kind() {
    let cache = temp_cache("add-order");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    // An add onto an analytic (non B-rep) shape used to append a separate,
    // overlapping solid, so the overlap was counted twice.
    let box_then_foot = build(&mut worker, plan(vec![ladder(), foot("add")]));
    let foot_then_box = build(&mut worker, plan(vec![foot("add"), ladder()]));
    let a = box_then_foot["volume"].as_f64().unwrap();
    let b = foot_then_box["volume"].as_f64().unwrap();
    assert_close(b, a, "foot then box volume");
    assert_eq!(foot_then_box["solids"], 1, "{foot_then_box}");
    // Ladder 269.37 x 48 x 3 plus the foot plate, less their 3 mm deep overlap.
    let ladder_volume = 269.37 * 48.0 * 3.0;
    assert!(a < ladder_volume + 13349.9 - 1000.0, "{a}");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn curved_cut_does_not_split_edges_where_a_face_intersection_leaves_its_face() {
    let cache = temp_cache("curved-trim");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let slot = raw_feature(
        "feat:slot",
        "extrude",
        "cut",
        json!({"profile": {"kind": "polygon", "points": [
            [676.37, 10.0], [675.9894, 11.9134], [674.9055, 13.5355], [673.2834, 14.6194],
            [671.37, 15.0], [632.6525, 15.0], [630.7391, 14.6194], [629.117, 13.5355],
            [628.0331, 11.9134], [627.6525, 10.0], [627.6525, -10.0], [628.0331, -11.9134],
            [629.117, -13.5355], [630.7391, -14.6194], [632.6525, -15.0], [671.37, -15.0],
            [673.2834, -14.6194], [674.9055, -13.5355], [675.9894, -11.9134], [676.37, -10.0]
        ]}, "height": 5.0, "at": [0, 0, -1]}),
    );
    let plate = raw_feature(
        "feat:plate",
        "box",
        "add",
        json!({"size": [6.0, 48.0, 60.0], "at": [421.0, -24.0, 0], "anchor": "corner"}),
    );
    // A bore far from the foot makes the solid curved, which routes the foot
    // boolean through the curved pipeline. The slot's facet plane meets the
    // foot wall 0.46 mm outside the facet; that line must not split the wall.
    let bore = raw_feature(
        "feat:bore",
        "cylinder",
        "cut",
        json!({"diameter": 8.5, "height": 15.5, "axis": "x", "at": [420.0, 0.0, 46.0]}),
    );
    let flat = vec![ladder(), plate.clone(), slot.clone()];
    let curved = vec![ladder(), plate, slot, bore];
    let volume = |worker: &mut Worker, features: Vec<Value>| {
        build(worker, plan(features))["volume"].as_f64().unwrap()
    };
    let flat_base = volume(&mut worker, flat.clone());
    let curved_base = volume(&mut worker, curved.clone());
    let flat_cut = volume(&mut worker, [flat.clone(), vec![foot("cut")]].concat());
    let curved_cut = volume(&mut worker, [curved.clone(), vec![foot("cut")]].concat());
    let curved_common = volume(&mut worker, [curved.clone(), vec![foot("intersect")]].concat());
    let curved_fuse = volume(&mut worker, [curved, vec![foot("add")]].concat());
    let removed = flat_base - flat_cut;
    assert!(removed > 100.0, "{removed}");
    assert_close(curved_base - curved_cut, removed, "curved cut removes the same overlap");
    assert_close(curved_common, removed, "common equals the removed overlap");
    assert_close(curved_fuse, curved_base + 13349.897287679982 - removed, "fuse inclusion-exclusion");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn scalloped_knob_intersects_chamfer_near_rounded_vertices() {
    let cache = temp_cache("scallop");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let round = |v: f64| (v * 10000.0).round() / 10000.0;
    let points: Vec<_> = (0..200)
        .map(|i| {
            let t = i as f64 * std::f64::consts::PI / 100.0;
            let r = 16.0 + 2.5 * (5.0 * t).cos();
            [round(-r * t.sin()), round(r * t.cos())]
        })
        .collect();
    let features = vec![
        json!({"id":"feat:knob_scallop","kind":"extrude","operation":"add",
            "version":1,"suppressed":false,"params":{"height":22,"axis":"z","at":[0,0,0],
            "profile":{"kind":"polygon","points":points}}}),
        json!({"id":"feat:knob_chamfer_envelope","kind":"revolve","operation":"intersect",
            "version":1,"suppressed":false,"params":{"angle":360,"axis":"z","at":[0,0,0],
            "profile":{"kind":"polygon","points":[[0,0],[16,0],[18.5,2.5],[18.5,19.5],[16,22],[0,22]]}}}),
    ];
    let knob = build(&mut worker, plan(features));
    assert_eq!(knob["topology"]["loose_edges"], 0);
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn mirrored_crank_fuses_overlapping_circular_caps() {
    for sign in [1.0, -1.0] {
        let cache = temp_cache("crank");
        let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
        let mut points = [
            [-2.8622, sign * 33.0358],
            [-16.1466, sign * 17.7769],
            [-8.8534, sign * 10.2231],
            [6.8622, sign * 22.9642],
        ];
        if sign < 0.0 {
            points.reverse();
        }
        let mut features = vec![json!({
            "id":"feat:lever", "kind":"extrude", "operation":"add",
            "version":1, "suppressed":false,
            "params":{"profile":{"kind":"polygon","points":points},
                "axis":"z","at":[0,0,90],"height":6.8}
        })];
        for (id, x, diameter, height) in [
            ("feat:crank_end_old", -12.5, 10.5, 6.8),
            ("feat:crank_end_new", -12.1, 10.5, 6.8),
            ("feat:crank_pin", -12.1, 9.8, 11.0),
        ] {
            features.push(json!({
                "id":id, "kind":"cylinder", "operation":"add",
                "version":1, "suppressed":false,
                "params":{"diameter":diameter,"height":height,"axis":"z","at":[x,sign*14.0,90]}
            }));
        }
        let crank = build(&mut worker, plan(features));
        assert_eq!(crank["topology"]["loose_edges"], 0);
        assert_export_watertight(&mut worker, &cache);
        let _ = std::fs::remove_dir_all(cache);
    }
}

#[test]
fn buttress_fuses_across_chamfer_away_from_cone_axis() {
    let cache = temp_cache("buttress");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let features = vec![
        json!({
            "id":"feat:orig_support", "kind":"extrude", "operation":"add",
            "version":1, "suppressed":false, "params":{"profile": {"kind": "polygon", "points":
                [[-14.0, 0.0],[16.0, 0.0],[16.0, -31.55],[-11.5, -31.55],[-11.5, -24.2554],[0.0, -18.3],[-14.0, -11.05]]}, "axis": "y", "at": [0.0, -7.0, 0.0], "height": 14.0}
        }),
        json!({
            "id":"feat:foot_28", "kind":"cylinder", "operation":"add",
            "version":1, "suppressed":false, "params":{"diameter": 28.0, "height": 11.05, "axis": "z", "at": [0.0, 0.0, 0.0]}
        }),
        json!({
            "id":"feat:foot_36_chamfered", "kind":"revolve", "operation":"add",
            "version":1, "suppressed":false, "params":{"profile": {"kind": "polygon", "points":
                [[10.9, 0.0],[18.0, 0.0],[18.0, 6.4],[15.0, 9.4],[10.9, 9.4]]}, "angle": 360.0, "axis": "z", "at": [0.0, 0.0, 0.0]}
        }),
        json!({
            "id":"feat:buttress", "kind":"extrude", "operation":"add",
            "version":1, "suppressed":false, "params":{"profile": {"kind": "polygon", "points":
                [[9.0, -0.0],[23.0, -0.0],[21.0578, -37.55],[9.0, -37.55]]}, "axis": "y", "at": [0.0, -9.0, 0.0], "height": 18.0}
        }),
    ];
    let holder = build(&mut worker, plan(features));
    assert_eq!(holder["topology"]["loose_edges"], 0);
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

/// Ruled loft through square sections that first rise straight, then twist:
/// one band of planar quads and two bands of non-planar (twisted) quads.
fn twisted_loft(operation: &str) -> Value {
    let section = |z: f64, degrees: f64| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let points: Vec<[f64; 2]> = [[2.0, -2.0], [2.0, 2.0], [-2.0, 2.0], [-2.0, -2.0]]
            .iter()
            .map(|[x, y]| [x * cos - y * sin, x * sin + y * cos])
            .collect();
        json!({"profile": {"kind": "polygon", "points": points}, "at": [0.0, 0.0, z]})
    };
    raw_feature(
        "feat:ramp",
        "loft",
        operation,
        json!({"sections": [section(1.0, 0.0), section(2.0, 0.0), section(3.0, 15.0), section(4.0, 30.0)], "ruled": true}),
    )
}

#[test]
fn polygon_section_loft_takes_part_in_booleans_as_planar_facets() {
    let cache = temp_cache("loft");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let alone = build(&mut worker, plan(vec![twisted_loft("add")]));
    let loft_volume = alone["volume"].as_f64().unwrap();
    assert!(loft_volume > 40.0 && loft_volume < 64.0, "{loft_volume}");

    // Fully contained cut: the box loses exactly the loft's volume.
    let cut = build(
        &mut worker,
        plan(vec![feature("feat:block", None, [10.0, 10.0, 5.0], [-5.0, -5.0, 0.0]), twisted_loft("cut")]),
    );
    assert_close(cut["volume"].as_f64().unwrap(), 500.0 - loft_volume, "cut volume");
    assert_eq!(cut["solids"], 1, "{cut}");
    assert_export_watertight(&mut worker, &cache);

    // Fuse onto a plate whose top face the loft's start cap sits on.
    let fused = build(
        &mut worker,
        plan(vec![feature("feat:plate", None, [10.0, 10.0, 1.0], [-5.0, -5.0, 0.0]), twisted_loft("add")]),
    );
    assert_close(fused["volume"].as_f64().unwrap(), 100.0 + loft_volume, "fused volume");
    assert_eq!(fused["solids"], 1, "{fused}");
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

/// A slot reaches through the chamfer cone of a bored disc, so its walls meet
/// the cone in hyperbola and parabola arcs that span the whole chamfer.
#[test]
fn slotted_disc_takes_a_bottom_chamfer() {
    let cache = temp_cache("slotted-disc");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let part = build(
        &mut worker,
        plan(vec![
            cylinder("feat:disc", "add", 23.0, 3.0, [255.0, 0.0, 153.34], "z"),
            cylinder("feat:bore", "cut", 9.1, 5.0, [255.0, 0.0, 152.34], "z"),
            raw_feature(
                "feat:slot",
                "box",
                "cut",
                json!({"size": [6.6, 12.5, 5.0], "at": [251.7, 0.0, 152.34], "anchor": "corner"}),
            ),
            json!({
                "id": "feat:chamfer",
                "kind": "chamfer",
                "params": {"distance": 0.6, "edges": "bottom"},
            }),
        ]),
    );
    assert_close(part["volume"].as_f64().unwrap(), 890.017327, "chamfered volume");
    assert_eq!(part["solids"], 1, "{part}");
    assert_export_watertight(&mut worker, &cache);
    let _ = std::fs::remove_dir_all(cache);
}

/// Corners authored to four decimals miss the rim they are meant to lie on by
/// more than the boolean tolerance; they are taken as lying on it.
#[test]
fn rounded_profile_corners_on_a_cylinder_rim_fuse() {
    let cache = temp_cache("rounded-rim");
    let mut worker = Worker::new(cache.clone(), "gen-booleans".into());
    let radius = 20.0_f64;
    let round = |value: f64| (value * 1.0e4).round() / 1.0e4;
    for (from, to) in [(10.0_f64, 55.0_f64), (23.7, 81.3), (101.1, 163.9)] {
        let (a, b) = (from.to_radians(), to.to_radians());
        let points = json!([
            [0.0, 0.0],
            [round(radius * a.cos()), round(radius * a.sin())],
            [round(radius * b.cos()), round(radius * b.sin())],
        ]);
        let part = build(
            &mut worker,
            plan(vec![
                cylinder("feat:disc", "add", 2.0 * radius, 5.0, [0.0, 0.0, 0.0], "z"),
                raw_feature(
                    "feat:wedge",
                    "extrude",
                    "add",
                    json!({"profile": {"kind": "polygon", "points": points}, "height": 8.0, "at": [0.0, 0.0, 0.0]}),
                ),
            ]),
        );
        let wedge = 0.5 * radius * radius * (b - a).sin();
        let expected = std::f64::consts::PI * radius * radius * 5.0 + 3.0 * wedge;
        assert_close(part["volume"].as_f64().unwrap(), expected, "fused volume");
        assert_eq!(part["solids"], 1, "{part}");
        assert_export_watertight(&mut worker, &cache);
    }
    let _ = std::fs::remove_dir_all(cache);
}
