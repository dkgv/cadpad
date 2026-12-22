//! Solid fingerprint cache and display remesh reuse accounting.
use cadpad_candidate_worker::Worker;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_cache(label: &str) -> PathBuf {
    let unique = format!(
        "cadpad-candidate-{label}-{}-{}-{}",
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

fn request_at(worker: &mut Worker, method: &str, revision: &str, params: Value) -> Value {
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "protocol_version": 1,
        "worker_generation": "gen-cache-reuse",
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": revision,
        "method": method,
        "params": params,
    });
    let response = worker.handle_request(&request);
    assert_eq!(response["jsonrpc"], "2.0");
    assert!(response.get("error").is_none(), "{response}");
    response
}

fn box_part(id: &str, feature_id: &str, size: [f64; 3]) -> Value {
    json!({
        "id": id,
        "name": id,
        "key": format!("{id}-key"),
        "density_kg_m3": 2700.0,
        "color": null,
        "features": [{
            "id": feature_id,
            "kind": "box",
            "operation": "add",
            "params": {"size": size, "at": [0, 0, 0], "anchor": "corner"},
            "suppressed": false,
            "version": 1,
        }],
        "references": [],
    })
}

fn two_part_plan(a_size: [f64; 3], a_feature_id: &str, a_pose: Value, b_pose: Value) -> Value {
    let mut plan = json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "document_digest": "test",
        "parameters": {},
        "parts": [
            box_part("part:a", a_feature_id, a_size),
            box_part("part:b", "feat:b", [4.0, 6.0, 8.0]),
        ],
        "occurrences": [
            {
                "id": "occ:a",
                "name": "a",
                "part": "part:a",
                "position": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0],
            },
            {
                "id": "occ:b",
                "name": "b",
                "part": "part:b",
                "position": [50.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0],
            },
        ],
        "outputs": [],
    });
    for (index, pose) in [a_pose, b_pose].into_iter().enumerate() {
        if let Some(extra) = pose.as_object() {
            for (key, value) in extra {
                plan["occurrences"][index][key.as_str()] = value.clone();
            }
        }
    }
    plan
}

fn one_box_plan(size: [f64; 3], occurrence_extra: Value) -> Value {
    let mut occurrence = json!({
        "id": "occ:body",
        "name": "body",
        "part": "part:body",
        "position": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0],
    });
    if let Some(extra) = occurrence_extra.as_object() {
        for (key, value) in extra {
            occurrence[key] = value.clone();
        }
    }
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "document_digest": "test",
        "parameters": {},
        "parts": [box_part("part:body", "feat:box", size)],
        "occurrences": [occurrence],
        "outputs": [],
    })
}

fn mesh_bounds(cache: &Path, part: &Value) -> ([f64; 3], [f64; 3]) {
    let handle = part["mesh"]["buffers"]["vertices"]["handle"]
        .as_str()
        .unwrap();
    let bytes = std::fs::read(cache.join(handle)).unwrap();
    assert!(bytes.len() % 12 == 0 && !bytes.is_empty());
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for chunk in bytes.chunks_exact(12) {
        for (axis, value) in chunk
            .chunks_exact(4)
            .map(|value| f32::from_le_bytes(value.try_into().unwrap()) as f64)
            .enumerate()
        {
            min[axis] = min[axis].min(value);
            max[axis] = max[axis].max(value);
        }
    }
    (min, max)
}

fn assert_bounds(actual: ([f64; 3], [f64; 3]), expected: ([f64; 3], [f64; 3]), label: &str) {
    for axis in 0..3 {
        assert!(
            (actual.0[axis] - expected.0[axis]).abs() < 1.0e-4
                && (actual.1[axis] - expected.1[axis]).abs() < 1.0e-4,
            "{label} axis {axis}: actual {:?} expected {expected:?}",
            actual
        );
    }
}

#[test]
fn build_cache_counts_fingerprint_hits_across_changed_and_pose_only_rebuilds() {
    let cache = temp_cache("cache-build");
    let mut worker = Worker::new(cache.clone(), "gen-cache-reuse".into());
    let first_plan = two_part_plan(
        [10.0, 20.0, 30.0],
        "feat:a",
        json!({}),
        json!({}),
    );
    let first = request_at(
        &mut worker,
        "build",
        "rev-build-1",
        json!({"plan": first_plan, "generate_mesh": false}),
    );
    assert_eq!(
        first["result"]["cache"],
        json!({"solid_hits": 0, "solid_misses": 2})
    );
    let fingerprint_a = first["result"]["parts"][0]["geometry_fingerprint"]["sha256"].clone();
    let fingerprint_b = first["result"]["parts"][1]["geometry_fingerprint"]["sha256"].clone();

    // Pose-only edits on a new revision keep both part fingerprints.
    let posed_plan = two_part_plan(
        [10.0, 20.0, 30.0],
        "feat:a",
        json!({"position": [12.0, 7.0, 3.0], "rotation": [0.0, 0.0, 90.0]}),
        json!({"position": [80.0, 0.0, 0.0]}),
    );
    let posed = request_at(
        &mut worker,
        "build",
        "rev-build-2",
        json!({"plan": posed_plan, "generate_mesh": false}),
    );
    assert_eq!(
        posed["result"]["cache"],
        json!({"solid_hits": 2, "solid_misses": 0})
    );
    assert_eq!(
        posed["result"]["parts"][0]["geometry_fingerprint"]["sha256"],
        fingerprint_a
    );
    assert_eq!(
        posed["result"]["parts"][1]["geometry_fingerprint"]["sha256"],
        fingerprint_b
    );
    assert_eq!(posed["result"]["parts"][0]["position"], json!([12.0, 7.0, 3.0]));
    assert_eq!(posed["result"]["parts"][1]["position"], json!([80.0, 0.0, 0.0]));

    // Changing one part is a miss for that part and a hit for the other.
    let changed_plan = two_part_plan(
        [11.0, 20.0, 30.0],
        "feat:a",
        json!({"position": [12.0, 7.0, 3.0], "rotation": [0.0, 0.0, 90.0]}),
        json!({"position": [80.0, 0.0, 0.0]}),
    );
    let changed = request_at(
        &mut worker,
        "build",
        "rev-build-3",
        json!({"plan": changed_plan, "generate_mesh": false}),
    );
    assert_eq!(
        changed["result"]["cache"],
        json!({"solid_hits": 1, "solid_misses": 1})
    );
    assert_ne!(
        changed["result"]["parts"][0]["geometry_fingerprint"]["sha256"],
        fingerprint_a
    );
    assert_eq!(
        changed["result"]["parts"][1]["geometry_fingerprint"]["sha256"],
        fingerprint_b
    );
    assert!((changed["result"]["parts"][0]["volume"].as_f64().unwrap() - 6600.0).abs() < 1e-9);

    // Reverting to an earlier shape hits the cache again from a later revision.
    let reverted_plan = two_part_plan(
        [10.0, 20.0, 30.0],
        "feat:a",
        json!({"position": [12.0, 7.0, 3.0], "rotation": [0.0, 0.0, 90.0]}),
        json!({"position": [80.0, 0.0, 0.0]}),
    );
    let reverted = request_at(
        &mut worker,
        "build",
        "rev-build-4",
        json!({"plan": reverted_plan, "generate_mesh": false}),
    );
    assert_eq!(
        reverted["result"]["cache"],
        json!({"solid_hits": 2, "solid_misses": 0})
    );
    assert_eq!(
        reverted["result"]["parts"][0]["geometry_fingerprint"]["sha256"],
        fingerprint_a
    );

    // Same geometry under a new feature id reuses the fingerprint but publishes
    // roles from the new definition rather than stale cached metadata.
    let renamed_plan = two_part_plan(
        [10.0, 20.0, 30.0],
        "feat:a_renamed",
        json!({"position": [12.0, 7.0, 3.0], "rotation": [0.0, 0.0, 90.0]}),
        json!({"position": [80.0, 0.0, 0.0]}),
    );
    let renamed = request_at(
        &mut worker,
        "build",
        "rev-build-5",
        json!({"plan": renamed_plan, "generate_mesh": false}),
    );
    assert_eq!(
        renamed["result"]["cache"],
        json!({"solid_hits": 2, "solid_misses": 0})
    );
    assert_eq!(
        renamed["result"]["parts"][0]["geometry_fingerprint"]["sha256"],
        fingerprint_a
    );
    let features = renamed["result"]["parts"][0]["features"].as_object().unwrap();
    assert!(features.contains_key("feat:a_renamed/top"), "{features:?}");
    assert!(!features.contains_key("feat:a/top"), "{features:?}");
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn build_cache_persists_fingerprints_across_fresh_workers_sharing_solid_cache() {
    let root = temp_cache("cache-disk");
    let shape_cache = root.join("shape-cache");
    let workspace_a = shape_cache.join("11111111-1111-1111-1111-111111111111");
    let workspace_b = shape_cache.join("22222222-2222-2222-2222-222222222222");
    let plan = one_box_plan([4.0, 6.0, 10.0], json!({}));

    let cache_a = root.join("rev-a");
    std::fs::create_dir_all(&cache_a).unwrap();
    let mut first = Worker::new(cache_a, "gen-cache-reuse".into());
    let initial = request_at(
        &mut first,
        "build",
        "rev-a",
        json!({
            "plan": plan,
            "generate_mesh": false,
            "solid_cache": workspace_a.to_string_lossy(),
        }),
    );
    assert_eq!(
        initial["result"]["cache"],
        json!({"solid_hits": 0, "solid_misses": 1})
    );
    let fingerprint = initial["result"]["parts"][0]["geometry_fingerprint"]["sha256"].clone();
    drop(first);

    let cache_b = root.join("rev-b");
    std::fs::create_dir_all(&cache_b).unwrap();
    let mut second = Worker::new(cache_b, "gen-cache-reuse".into());
    let restored = request_at(
        &mut second,
        "build",
        "rev-b",
        json!({
            "plan": plan,
            "generate_mesh": false,
            "solid_cache": workspace_b.to_string_lossy(),
        }),
    );
    assert_eq!(
        restored["result"]["cache"],
        json!({"solid_hits": 1, "solid_misses": 0})
    );
    assert_eq!(
        restored["result"]["parts"][0]["geometry_fingerprint"]["sha256"],
        fingerprint
    );

    let changed_plan = one_box_plan([5.0, 6.0, 10.0], json!({}));
    let cache_c = root.join("rev-c");
    std::fs::create_dir_all(&cache_c).unwrap();
    let mut third = Worker::new(cache_c, "gen-cache-reuse".into());
    let changed = request_at(
        &mut third,
        "build",
        "rev-c",
        json!({
            "plan": changed_plan,
            "generate_mesh": false,
            "solid_cache": workspace_a.to_string_lossy(),
        }),
    );
    assert_eq!(
        changed["result"]["cache"],
        json!({"solid_hits": 0, "solid_misses": 1})
    );
    assert_ne!(
        changed["result"]["parts"][0]["geometry_fingerprint"]["sha256"],
        fingerprint
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn remesh_reuses_offered_meshes_and_counts_pose_transforms() {
    let cache = temp_cache("cache-remesh");
    let mut worker = Worker::new(cache.clone(), "gen-cache-reuse".into());
    let identity_plan = one_box_plan(
        [4.0, 6.0, 10.0],
        json!({"position": [10.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0]}),
    );
    let first = request_at(
        &mut worker,
        "build",
        "rev-mesh-1",
        json!({"plan": identity_plan, "generate_mesh": false}),
    );
    let fingerprint = first["result"]["parts"][0]["geometry_fingerprint"]["sha256"]
        .clone()
        .as_str()
        .unwrap()
        .to_owned();
    let initial_remesh = request_at(
        &mut worker,
        "remesh",
        "rev-mesh-1",
        json!({"reuse_meshes": {}}),
    );
    assert_eq!(
        initial_remesh["logs"],
        "mesh_hits=0 mesh_misses=1 mesh_transforms=0\n"
    );
    let identity_mesh = initial_remesh["result"]["parts"][0]["mesh"].clone();
    assert_eq!(
        identity_mesh["mesh_frame"],
        json!([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0])
    );
    assert_eq!(identity_mesh["tolerance_mm"], 0.1);

    // Translation-only pose change keeps the mesh frame: buffers are shared.
    let moved_plan = one_box_plan(
        [4.0, 6.0, 10.0],
        json!({"position": [25.0, 10.0, 0.0], "rotation": [0.0, 0.0, 0.0]}),
    );
    let moved_build = request_at(
        &mut worker,
        "build",
        "rev-mesh-2",
        json!({"plan": moved_plan, "generate_mesh": false}),
    );
    assert_eq!(
        moved_build["result"]["cache"],
        json!({"solid_hits": 1, "solid_misses": 0})
    );
    let moved_remesh = request_at(
        &mut worker,
        "remesh",
        "rev-mesh-2",
        json!({"reuse_meshes": {fingerprint.clone(): identity_mesh.clone()}}),
    );
    assert_eq!(
        moved_remesh["logs"],
        "mesh_hits=1 mesh_misses=0 mesh_transforms=0\n"
    );
    let moved_mesh = &moved_remesh["result"]["parts"][0]["mesh"];
    assert_eq!(moved_mesh["buffers"], identity_mesh["buffers"]);
    assert_eq!(moved_mesh["mesh_frame"], identity_mesh["mesh_frame"]);
    assert_eq!(
        moved_remesh["result"]["parts"][0]["position"],
        json!([25.0, 10.0, 0.0])
    );

    // Rotation re-poses the offered buffers into the new frame.
    let rotated_plan = one_box_plan(
        [4.0, 6.0, 10.0],
        json!({"position": [25.0, 10.0, 0.0], "rotation": [0.0, 0.0, 90.0]}),
    );
    let rotated_build = request_at(
        &mut worker,
        "build",
        "rev-mesh-3",
        json!({"plan": rotated_plan, "generate_mesh": false}),
    );
    assert_eq!(
        rotated_build["result"]["cache"],
        json!({"solid_hits": 1, "solid_misses": 0})
    );
    let rotated_remesh = request_at(
        &mut worker,
        "remesh",
        "rev-mesh-3",
        json!({"reuse_meshes": {fingerprint.clone(): identity_mesh.clone()}}),
    );
    assert_eq!(
        rotated_remesh["logs"],
        "mesh_hits=1 mesh_misses=0 mesh_transforms=1\n"
    );
    let rotated_part = &rotated_remesh["result"]["parts"][0];
    let rotated_mesh = &rotated_part["mesh"];
    assert_eq!(
        rotated_mesh["mesh_frame"],
        json!([0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0])
    );
    assert_ne!(
        rotated_mesh["buffers"]["vertices"]["sha256"],
        identity_mesh["buffers"]["vertices"]["sha256"]
    );
    assert_eq!(
        rotated_mesh["buffers"]["triangles"],
        identity_mesh["buffers"]["triangles"]
    );
    assert_bounds(
        mesh_bounds(&cache, rotated_part),
        ([-6.0, 0.0, 0.0], [0.0, 4.0, 10.0]),
        "rotated mesh",
    );

    // Mirroring flips winding and reflects the buffers into the mirrored frame.
    let mirrored_plan = one_box_plan(
        [4.0, 6.0, 10.0],
        json!({
            "position": [25.0, 10.0, 0.0],
            "rotation": [0.0, 0.0, 90.0],
            "mirror": "x",
        }),
    );
    let mirrored_build = request_at(
        &mut worker,
        "build",
        "rev-mesh-4",
        json!({"plan": mirrored_plan, "generate_mesh": false}),
    );
    assert_eq!(
        mirrored_build["result"]["cache"],
        json!({"solid_hits": 1, "solid_misses": 0})
    );
    let mirrored_remesh = request_at(
        &mut worker,
        "remesh",
        "rev-mesh-4",
        json!({"reuse_meshes": {fingerprint.clone(): rotated_mesh.clone()}}),
    );
    assert_eq!(
        mirrored_remesh["logs"],
        "mesh_hits=1 mesh_misses=0 mesh_transforms=1\n"
    );
    let mirrored_part = &mirrored_remesh["result"]["parts"][0];
    let mirrored_mesh = &mirrored_part["mesh"];
    assert_eq!(
        mirrored_mesh["mesh_frame"],
        json!([0.0, -1.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0])
    );
    assert_ne!(
        mirrored_mesh["buffers"]["triangles"]["sha256"],
        rotated_mesh["buffers"]["triangles"]["sha256"]
    );
    assert_bounds(
        mesh_bounds(&cache, mirrored_part),
        ([-6.0, -4.0, 0.0], [0.0, 0.0, 10.0]),
        "mirrored mesh",
    );

    // Incompatible policy/tolerance or missing offers retessellate.
    let mut incompatible = identity_mesh.clone();
    incompatible["cache_policy"] = json!("0".repeat(64));
    let missed = request_at(
        &mut worker,
        "remesh",
        "rev-mesh-4",
        json!({"reuse_meshes": {fingerprint.clone(): incompatible}}),
    );
    assert_eq!(
        missed["logs"],
        "mesh_hits=0 mesh_misses=1 mesh_transforms=0\n"
    );
    let retessellated = request_at(
        &mut worker,
        "remesh",
        "rev-mesh-4",
        json!({"deflection": 0.05, "reuse_meshes": {fingerprint: identity_mesh}}),
    );
    assert_eq!(
        retessellated["logs"],
        "mesh_hits=0 mesh_misses=1 mesh_transforms=0\n"
    );
    assert_eq!(
        retessellated["result"]["parts"][0]["mesh"]["tolerance_mm"],
        0.05
    );
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn remesh_across_three_deflections_on_lofted_part_is_fast_and_deterministic() {
    let cache = temp_cache("remesh-deflections");
    let mut worker = Worker::new(cache.clone(), "gen-cache-reuse".to_owned());
    let sections: Vec<Value> = (0..24)
        .map(|i| {
            let z = i as f64 * 4.0;
            let diameter = 16.0 + 4.0 * (i as f64 * 0.4).sin();
            json!({
                "profile": {"kind": "circle", "diameter": diameter},
                "at": [0.0, 0.0, z],
            })
        })
        .collect();
    let plan = json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "document_digest": "test-loft-remesh",
        "parameters": {},
        "parts": [{
            "id": "part:lofted",
            "name": "lofted",
            "key": "lofted-key",
            "density_kg_m3": 2700.0,
            "color": null,
            "features": [{
                "id": "feat:loft",
                "kind": "loft",
                "operation": "add",
                "params": {"sections": sections},
                "suppressed": false,
                "version": 1,
            }],
            "references": [],
        }],
        "occurrences": [{
            "id": "occ:lofted",
            "name": "lofted",
            "part": "part:lofted",
            "position": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0],
        }],
        "outputs": [],
    });

    let build = request_at(
        &mut worker,
        "build",
        "rev-loft-1",
        json!({"plan": plan, "generate_mesh": false}),
    );
    assert_eq!(build["result"]["parts"][0]["face_count"], 25);

    let start = std::time::Instant::now();
    let r1 = request_at(&mut worker, "remesh", "rev-loft-1", json!({"deflection": 0.1}));
    let r2 = request_at(&mut worker, "remesh", "rev-loft-1", json!({"deflection": 0.05}));
    let r3 = request_at(&mut worker, "remesh", "rev-loft-1", json!({"deflection": 0.02}));
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_secs_f64() < 2.0,
        "remesh across 3 deflections took {:.3}s (expected < 2.0s)",
        elapsed.as_secs_f64()
    );

    // Finer deflection produces more triangles than coarser deflection.
    let tris = |resp: &Value| -> u64 {
        resp["result"]["parts"][0]["mesh"]["buffers"]["triangles"]["bytes"]
            .as_u64()
            .unwrap()
    };
    assert!(tris(&r3) > tris(&r2) && tris(&r2) > tris(&r1));

    // Re-running remesh at 0.1 without reuse produces identical buffer digests.
    let r1_repeat = request_at(&mut worker, "remesh", "rev-loft-1", json!({"deflection": 0.1}));
    assert_eq!(
        r1["result"]["parts"][0]["mesh"]["buffers"],
        r1_repeat["result"]["parts"][0]["mesh"]["buffers"]
    );

    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn solid_cache_writes_and_roundtrips_cpdb_and_rebuilds_on_invalid_cpdb() {
    use cadpad_candidate_worker::cpdb::save_file_to_brep;
    use cadpad_kernel::save_format;

    let root = temp_cache("cache-cpdb-roundtrip");
    let shape_cache = root.join("shape-cache");
    let workspace_a = shape_cache.join("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa");
    let workspace_b = shape_cache.join("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb");
    let plan = one_box_plan([10.0, 20.0, 30.0], json!({}));

    let cache_a = root.join("rev-a");
    std::fs::create_dir_all(&cache_a).unwrap();
    let mut first = Worker::new(cache_a, "gen-cache-reuse".into());
    let initial = request_at(
        &mut first,
        "build",
        "rev-a",
        json!({
            "plan": plan,
            "generate_mesh": false,
            "solid_cache": workspace_a.to_string_lossy(),
        }),
    );
    assert_eq!(
        initial["result"]["cache"],
        json!({"solid_hits": 0, "solid_misses": 1})
    );
    let fingerprint = initial["result"]["parts"][0]["geometry_fingerprint"]["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    let brep_path = shape_cache.join(format!("{fingerprint}.brep"));
    let cpdb_bytes = std::fs::read(&brep_path).unwrap();
    assert!(cpdb_bytes.starts_with(&save_format::MAGIC));

    let decoded = save_format::decode(&cpdb_bytes).expect("cached .brep is valid CPDB");
    let restored = save_file_to_brep("feat:box", &decoded).expect("CPDB restores BrepShape");
    assert_eq!(restored.face_count(), 6);
    assert_eq!(restored.edge_count(), 12);
    assert_eq!(restored.solid_count(), 1);
    assert!((restored.volume() - 6000.0).abs() < 1e-6);
    assert!((restored.area() - 2200.0).abs() < 1e-6);
    assert_eq!(restored.feature_roles().len(), decoded.role_map.len());
    assert!(restored.feature_roles().iter().any(|(role, _)| role == "feat:box/top"));

    // Fresh worker sharing solid_cache hits the CPDB entry.
    let cache_b = root.join("rev-b");
    std::fs::create_dir_all(&cache_b).unwrap();
    let mut second = Worker::new(cache_b, "gen-cache-reuse".into());
    let restored_build = request_at(
        &mut second,
        "build",
        "rev-b",
        json!({
            "plan": plan,
            "generate_mesh": false,
            "solid_cache": workspace_b.to_string_lossy(),
        }),
    );
    assert_eq!(
        restored_build["result"]["cache"],
        json!({"solid_hits": 1, "solid_misses": 0})
    );

    // Future CPDB version in .brep is treated as a cache miss and rebuilt.
    let mut future_bytes = cpdb_bytes.clone();
    let future_version = (save_format::CURRENT_FORMAT_VERSION + 1).to_le_bytes();
    future_bytes[4..8].copy_from_slice(&future_version);
    std::fs::write(&brep_path, &future_bytes).unwrap();

    let cache_c = root.join("rev-c");
    std::fs::create_dir_all(&cache_c).unwrap();
    let mut third = Worker::new(cache_c, "gen-cache-reuse".into());
    let rebuilt = request_at(
        &mut third,
        "build",
        "rev-c",
        json!({
            "plan": plan,
            "generate_mesh": false,
            "solid_cache": workspace_b.to_string_lossy(),
        }),
    );
    assert_eq!(
        rebuilt["result"]["cache"],
        json!({"solid_hits": 0, "solid_misses": 1})
    );
    let refreshed_bytes = std::fs::read(&brep_path).unwrap();
    assert!(save_format::decode(&refreshed_bytes).is_ok());

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_finished_part_is_loaded_exactly_and_a_damaged_one_is_rebuilt() {
    let root = temp_cache("cache-parts");
    let directory = root.join("parts");
    std::fs::create_dir_all(&directory).unwrap();
    // Crossing bores need the general kernel, so the part is a B-rep.
    let mut plan = one_box_plan([40.0, 30.0, 20.0], json!({}));
    let features = plan["parts"][0]["features"].as_array_mut().unwrap();
    for (id, axis, at, diameter) in [
        ("feat:z", "z", [20.0, 15.0, -5.0], 10.0),
        ("feat:x", "x", [-5.0, 5.0, 9.0], 8.0),
    ] {
        features.push(json!({
            "id": id, "kind": "cylinder", "operation": "cut",
            "params": {"diameter": diameter, "height": 60.0, "at": at, "axis": axis},
            "suppressed": false, "version": 1,
        }));
    }
    let key = "a".repeat(64);
    let build = |name: &str| {
        let cache = root.join(name);
        std::fs::create_dir_all(&cache).unwrap();
        let mut worker = Worker::new(cache, "gen-cache-reuse".into());
        let mut reply = request_at(
            &mut worker,
            "build",
            "rev",
            json!({"plan": plan, "generate_mesh": true, "part_cache":
                {"directory": directory, "keys": {"part:body": key}}}),
        );
        assert!(reply["error"].is_null(), "{reply}");
        let cache = reply["result"]["cache"].take();
        (reply["result"].take(), cache, reply["logs"].to_string())
    };
    let (built, cache, _) = build("first");
    assert_eq!(cache, json!({"solid_hits": 0, "solid_misses": 1}));
    let entry = directory.join(format!("{key}.part"));
    let stored = std::fs::read(&entry).expect("the finished part was stored");

    let (reused, cache, logs) = build("second");
    assert_eq!(cache, json!({"solid_hits": 1, "solid_misses": 0}));
    assert!(logs.contains("reused from an earlier build"), "{logs}");
    assert_eq!(reused, built);

    let mut damaged = stored.clone();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 1;
    std::fs::write(&entry, damaged).unwrap();
    let (rebuilt, cache, _) = build("third");
    assert_eq!(cache, json!({"solid_hits": 0, "solid_misses": 1}));
    assert_eq!(rebuilt, built);
    assert_eq!(std::fs::read(&entry).unwrap(), stored);
    let _ = std::fs::remove_dir_all(root);
}
