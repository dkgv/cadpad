//! Portable Stringer acceptance checks: geometry-based sweep discovery,
//! complete-document builds, independent mesh closure checks and exports.
//! External Stringer documents are rechecked when present but are not required
//! for the portable tests to run on any checkout.
use cadpad_core::worker::WorkerConfig;
use cadpad_core::{Core, JobState};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/procedural")
}

fn require_worker() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build it first"
    );
}

async fn open_core(temp: &Path) -> Core {
    let config = WorkerConfig::native()
        .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
        .uncontained_for_trusted_tests();
    Core::open(temp.join("app"), config).await.unwrap()
}

struct Built {
    core: Core,
    workspace: String,
    revision: String,
    project: Value,
    elapsed: Duration,
    logs: String,
}

impl Built {
    fn part(&self, name: &str) -> &Value {
        self.project["model"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["instance_id"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("part {name} missing from build"))
    }

    async fn artifact(&self, handle: &str) -> Vec<u8> {
        self.core
            .artifact(&self.workspace, &self.revision, handle)
            .await
            .unwrap()
    }

    async fn export(&self, format: &str) -> Vec<u8> {
        let reply = self
            .core
            .query_as_actor(
                "test",
                &self.workspace,
                &self.revision,
                "export",
                json!({"format": format, "pose_version": 0}),
            )
            .await
            .unwrap();
        self.artifact(reply["handle"].as_str().unwrap()).await
    }
}

async fn try_build_value(temp: &Path, value: Value) -> Result<Built, String> {
    let document = cadpad_core::native::Document::from_value(value)
        .map_err(|error| format!("document: {error:?}"))?;
    document
        .compile()
        .map_err(|error| format!("compile: {error:?}"))?;
    let path = temp.join("stringer-acceptance.cadpad");
    cadpad_core::native::project::save(&path, &document)
        .map_err(|error| format!("save: {error:?}"))?;
    let core = open_core(temp).await;
    let opened = core
        .open_native(&path, "test")
        .await
        .map_err(|error| format!("open: {error:?}"))?;
    let workspace = opened.workspace_id;
    let started = Instant::now();
    let job = core
        .build(&workspace, &opened.base_revision, &opened.draft.id, "test")
        .await
        .map_err(|error| format!("build request: {error:?}"))?;
    let done = core
        .wait_job(&workspace, &job.id, Duration::from_secs(240), "test")
        .await
        .map_err(|error| format!("wait: {error:?}"))?;
    let elapsed = started.elapsed();
    if done.state != JobState::Succeeded {
        return Err(format!("{:?}", done.diagnostics));
    }
    let revision = done.resulting_revision.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    let logs = done.diagnostics["logs"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    Ok(Built {
        core,
        workspace,
        revision,
        project,
        elapsed,
        logs,
    })
}

/// Geometry-based discovery of helical sweep features. Feature ids are
/// deliberately ignored: a part is a sweep part whenever any feature's `kind`
/// is `sweep`, regardless of additive/subtractive operation, profile, or count.
fn parts_with_sweeps(document: &Value) -> Vec<(String, Vec<Value>)> {
    let mut found = Vec::new();
    for part in document["parts"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        let sweeps: Vec<Value> = part["features"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter(|feature| {
                let kind = feature["kind"].as_str().unwrap_or_default();
                let path_kind = feature["params"]["path"]["kind"]
                    .as_str()
                    .unwrap_or_default();
                kind == "sweep" || kind == "thread" || path_kind == "helix"
            })
            .cloned()
            .collect();
        if !sweeps.is_empty() {
            found.push((part["name"].as_str().unwrap_or_default().to_owned(), sweeps));
        }
    }
    found
}

fn subset(mut value: Value, names: &[&str]) -> Value {
    let parts: Vec<Value> = value["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|part| names.iter().any(|name| part["name"] == *name))
        .cloned()
        .collect();
    let ids: Vec<Value> = parts.iter().map(|part| part["id"].clone()).collect();
    let mut occurrences: Vec<Value> = value["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|occurrence| ids.contains(&occurrence["part"]))
        .cloned()
        .collect();
    let outs: Vec<Value> = occurrences
        .iter()
        .map(|occurrence| occurrence["id"].clone())
        .collect();
    for occurrence in &mut occurrences {
        if !outs.contains(&occurrence["parent"]) {
            occurrence.as_object_mut().unwrap().remove("parent");
        }
    }
    value["parts"] = json!(parts);
    value["occurrences"] = json!(occurrences);
    value["outputs"] =
        json!([{"id": "out:subset", "occurrences": outs, "formats": ["step", "stl"]}]);
    value
}

async fn check_mesh_incidence(built: &Built, part: &Value) {
    let name = part["instance_id"].as_str().unwrap_or("part");
    let buffers = &part["mesh"]["buffers"];
    if buffers["vertices"]["handle"].as_str().is_none() {
        eprintln!(
            "MESH PART {name}: mesh={} warning={}",
            part["mesh"], part["mesh_warning"]
        );
    }
    let vertex_handle = buffers["vertices"]["handle"].as_str().unwrap();
    let triangle_handle = buffers["triangles"]["handle"].as_str().unwrap();
    let vertex_bytes = built.artifact(vertex_handle).await;
    let triangle_bytes = built.artifact(triangle_handle).await;
    assert_eq!(
        vertex_bytes.len() % 12,
        0,
        "{name}: vertex buffer alignment"
    );
    assert_eq!(
        triangle_bytes.len() % 12,
        0,
        "{name}: triangle buffer alignment"
    );
    let vertices: Vec<[f64; 3]> = vertex_bytes
        .chunks_exact(12)
        .map(|chunk| {
            [
                f32::from_le_bytes(chunk[0..4].try_into().unwrap()) as f64,
                f32::from_le_bytes(chunk[4..8].try_into().unwrap()) as f64,
                f32::from_le_bytes(chunk[8..12].try_into().unwrap()) as f64,
            ]
        })
        .collect();
    let triangles: Vec<[u32; 3]> = triangle_bytes
        .chunks_exact(12)
        .map(|chunk| {
            [
                u32::from_le_bytes(chunk[0..4].try_into().unwrap()),
                u32::from_le_bytes(chunk[4..8].try_into().unwrap()),
                u32::from_le_bytes(chunk[8..12].try_into().unwrap()),
            ]
        })
        .collect();
    assert!(!triangles.is_empty(), "{name}: mesh has no triangles");
    let key = |point: [f64; 3]| -> [u64; 3] {
        [point[0].to_bits(), point[1].to_bits(), point[2].to_bits()]
    };
    let mut points_by_key: BTreeMap<[u64; 3], [f64; 3]> = BTreeMap::new();
    for &vertex in &vertices {
        points_by_key.entry(key(vertex)).or_insert(vertex);
    }
    let mut directed: BTreeMap<([u64; 3], [u64; 3]), i32> = BTreeMap::new();
    let mut undirected: BTreeMap<([u64; 3], [u64; 3]), i32> = BTreeMap::new();
    let mut signed_volume = 0.0;
    for triangle in &triangles {
        let mut points = [[0.0; 3]; 3];
        for corner in 0..3 {
            let index = triangle[corner] as usize;
            assert!(
                index < vertices.len(),
                "{name}: triangle index out of range"
            );
            points[corner] = vertices[index];
        }
        let k = [key(points[0]), key(points[1]), key(points[2])];
        // A sub-ULP sliver can collapse two vertices when exported as f32;
        // it has zero area in the published buffers and no boundary edges.
        if k[0] == k[1] || k[1] == k[2] || k[2] == k[0] {
            continue;
        }
        for corner in 0..3 {
            let a = k[corner];
            let b = k[(corner + 1) % 3];
            *directed.entry((a, b)).or_insert(0) += 1;
            let pair = if a <= b { (a, b) } else { (b, a) };
            *undirected.entry(pair).or_insert(0) += 1;
        }
        let [a, b, c] = points;
        signed_volume += (a[0] * (b[1] * c[2] - b[2] * c[1])
            + a[1] * (b[2] * c[0] - b[0] * c[2])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            / 6.0;
    }
    let solids = part["solids"].as_u64().unwrap_or(1);
    for (pair, count) in undirected {
        let forward = directed.get(&(pair.0, pair.1)).copied().unwrap_or(0);
        let backward = directed.get(&(pair.1, pair.0)).copied().unwrap_or(0);
        if solids <= 1 {
            assert_eq!(
                count,
                2,
                "{name}: edge {:?} has {count} triangles",
                (points_by_key[&pair.0], points_by_key[&pair.1])
            );
            assert_eq!(forward, 1, "{name}: forward {pair:?}");
            assert_eq!(backward, 1, "{name}: backward {pair:?}");
        } else {
            // A published compound part may carry several closed shells that
            // touch along an edge; each shell still contributes one triangle in
            // each direction, so forward and backward uses must balance.
            assert_eq!(
                count % 2,
                0,
                "{name}: edge {:?} has {count} triangles",
                (points_by_key[&pair.0], points_by_key[&pair.1])
            );
            assert_eq!(
                forward, backward,
                "{name}: winding {pair:?} {forward} vs {backward}"
            );
        }
    }
    assert!(
        signed_volume > 0.0,
        "{name}: signed mesh volume {signed_volume} must be positive"
    );
    let volume = part["volume"].as_f64().unwrap();
    assert!(volume > 0.0, "{name}: exact volume must be positive");
    assert!(
        (signed_volume - volume).abs() <= 0.05 * volume.max(1.0),
        "{name}: mesh volume {signed_volume} disagrees with exact volume {volume}"
    );
}

fn assert_closed_part(part: &Value, label: &str) {
    assert_eq!(
        part["shape_kind"], "Solid",
        "{label}: must be a single solid"
    );
    assert_eq!(
        part["topology"]["closed"], true,
        "{label}: topology closed flag"
    );
    assert_eq!(part["topology"]["loose_edges"], 0, "{label}: loose edges");
    assert!(
        part["volume"].as_f64().unwrap() > 0.0,
        "{label}: positive volume"
    );
    assert!(part["face_count"].as_u64().unwrap() > 0, "{label}: faces");
}

fn assert_step_and_stl(bytes: &[u8], label: &str, format: &str) {
    assert!(!bytes.is_empty(), "{label}: empty {format}");
    match format {
        "STEP" => {
            let text = String::from_utf8_lossy(bytes);
            assert!(text.starts_with("ISO-10303-21;"), "{label}: STEP header");
            assert!(text.contains("MANIFOLD_SOLID_BREP"), "{label}: STEP solid");
        }
        "STL" => {
            assert!(bytes.len() >= 84, "{label}: STL header");
            let triangles = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
            assert_eq!(bytes.len(), 84 + triangles * 50, "{label}: STL size");
            assert!(triangles > 0, "{label}: STL triangles");
        }
        _ => unreachable!(),
    }
}

#[test]
fn geometry_based_sweep_discovery_ignores_feature_names_and_finds_all_operations() {
    let value: Value = serde_json::from_slice(
        &std::fs::read(fixtures_root().join("stringer_crank_screw.cadpad")).unwrap(),
    )
    .unwrap();
    let found = parts_with_sweeps(&value);
    let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
    assert!(
        names.contains(&"screw"),
        "screw sweep part missed: {names:?}"
    );
    assert!(
        names.contains(&"upper_nut"),
        "upper_nut sweep part missed: {names:?}"
    );
    let screw = found.iter().find(|(name, _)| name == "screw").unwrap();
    let nut = found.iter().find(|(name, _)| name == "upper_nut").unwrap();
    assert!(
        screw.1.iter().any(|f| f["operation"] == "add"),
        "additive sweep"
    );
    assert!(
        nut.1.iter().any(|f| f["operation"] == "cut"),
        "subtractive sweep"
    );

    // Synthetic part with multiple additive/subtractive helical sweeps; feature
    // ids are renamed to prove discovery is geometry based.
    let synthetic = json!({
        "parts": [{
            "name": "multi_sweep",
            "features": [
                {"id": "renamed:0", "kind": "sweep", "operation": "add",
                 "params": {"path": {"kind": "helix"}}},
                {"id": "renamed:1", "kind": "sweep", "operation": "add",
                 "params": {"path": {"kind": "helix"}}},
                {"id": "renamed:2", "kind": "sweep", "operation": "cut",
                 "params": {"path": [ [0,0,0], [0,0,1] ], "path_kind": "helix"}},
                {"id": "renamed:3", "kind": "sweep", "operation": "cut",
                 "params": {"path": {"kind": "helix"}}}
            ]
        }]
    });
    let synthetic_found = parts_with_sweeps(&synthetic);
    assert_eq!(synthetic_found.len(), 1);
    assert_eq!(synthetic_found[0].0, "multi_sweep");
    assert_eq!(
        synthetic_found[0].1.len(),
        4,
        "all sweeps on the part are discovered"
    );
    assert_eq!(
        synthetic_found[0]
            .1
            .iter()
            .filter(|f| f["operation"] == "add")
            .count(),
        2
    );
    assert_eq!(
        synthetic_found[0]
            .1
            .iter()
            .filter(|f| f["operation"] == "cut")
            .count(),
        2
    );
}

#[tokio::test]
async fn portable_crank_screw_complete_document_is_closed_meshed_and_exports_reopen() {
    require_worker();
    let value: Value = serde_json::from_slice(
        &std::fs::read(fixtures_root().join("stringer_crank_screw.cadpad")).unwrap(),
    )
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let built = try_build_value(temp.path(), value.clone())
        .await
        .unwrap_or_else(|error| panic!("complete crank screw build failed: {error}"));
    assert_eq!(
        built.project["model"]["parts"].as_array().unwrap().len(),
        11
    );
    for part in built.project["model"]["parts"].as_array().unwrap() {
        let name = part["instance_id"].as_str().unwrap();
        assert_closed_part(part, name);
        check_mesh_incidence(&built, part).await;
    }

    for format in ["STEP", "STL"] {
        let bytes = built.export(format).await;
        assert_step_and_stl(&bytes, "crank screw complete document", format);
    }

    // Reopen the saved document from a fresh core and reproduce the same
    // geometry fingerprints and closed parts.
    let first: BTreeMap<String, String> = built.project["model"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| {
            (
                part["instance_id"].as_str().unwrap().to_owned(),
                part["geometry_fingerprint"]["sha256"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            )
        })
        .collect();
    let second_temp = tempfile::tempdir().unwrap();
    let rebuilt = try_build_value(second_temp.path(), value)
        .await
        .unwrap_or_else(|error| panic!("cold reopen build failed: {error}"));
    for part in rebuilt.project["model"]["parts"].as_array().unwrap() {
        let name = part["instance_id"].as_str().unwrap();
        assert_eq!(
            part["geometry_fingerprint"]["sha256"].as_str().unwrap(),
            first.get(name).unwrap(),
            "{name}: cold reopen fingerprint changed"
        );
    }
}

#[tokio::test]
async fn portable_isolated_long_screw_profiles_cold_and_warm_under_five_seconds() {
    require_worker();
    let value: Value = serde_json::from_slice(
        &std::fs::read(fixtures_root().join("stringer_crank_screw.cadpad")).unwrap(),
    )
    .unwrap();
    profile_screw(value).await;
}

async fn profile_screw(value: Value) {
    let screw = subset(value, &["screw"]);
    let temp = tempfile::tempdir().unwrap();
    let cold = try_build_value(temp.path(), screw)
        .await
        .unwrap_or_else(|error| panic!("isolated screw cold build failed: {error}"));
    let cold_elapsed = cold.elapsed;
    let profile = |logs: &str| {
        logs.lines()
            .find(|line| line.starts_with("profile build "))
            .unwrap_or_else(|| panic!("missing build profile:\n{logs}"))
            .to_owned()
    };
    let cold_profile = profile(&cold.logs);
    println!(
        "ISOLATED SCREW COLD {:.3}s {cold_profile}",
        cold_elapsed.as_secs_f64()
    );
    let part = cold.part("screw");
    assert_closed_part(part, "screw");
    check_mesh_incidence(&cold, part).await;
    let warm_started = Instant::now();
    let retry = cold
        .core
        .rebuild(&cold.workspace, &cold.revision, "test")
        .await
        .unwrap();
    let done = cold
        .core
        .wait_job(&cold.workspace, &retry.id, Duration::from_secs(60), "test")
        .await
        .unwrap();
    assert_eq!(done.state, JobState::Succeeded, "{:?}", done.diagnostics);
    let warm_elapsed = warm_started.elapsed();
    let warm_logs = done.diagnostics["logs"].as_str().unwrap_or_default();
    let warm_profile = profile(warm_logs);
    println!(
        "ISOLATED SCREW WARM {:.3}s {warm_profile}",
        warm_elapsed.as_secs_f64()
    );
    assert!(
        cold_elapsed < Duration::from_secs(5),
        "isolated screw cold build took {:.3}s: {cold_profile}",
        cold_elapsed.as_secs_f64()
    );

    assert!(
        warm_elapsed < Duration::from_secs(5),
        "isolated screw warm build took {:.3}s: {warm_profile}",
        warm_elapsed.as_secs_f64()
    );
}

#[tokio::test]
async fn thrust_frame_bore_crowns_preserve_subtraction_on_mesh_and_exports() {
    require_worker();
    let value: Value = serde_json::from_slice(
        &std::fs::read(fixtures_root().join("stringer_thrust_frame_release.cadpad")).unwrap(),
    )
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let built = try_build_value(temp.path(), value)
        .await
        .unwrap_or_else(|error| panic!("thrust frame build failed: {error}"));
    let part = built.part("thrust_frame");
    assert_closed_part(part, "thrust_frame");
    check_mesh_incidence(&built, part).await;
    for format in ["STEP", "STL"] {
        let bytes = built.export(format).await;
        assert_step_and_stl(&bytes, "thrust frame", format);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn desktop_retry_refreshes_running_worker_and_reopens_assembly_exports() {
    use std::os::unix::fs::PermissionsExt;
    require_worker();
    let base = WorkerConfig::native().unwrap();
    let real = cadpad_core::native::worker_config(&base)
        .expect("native worker config")
        .executable;
    let temp = tempfile::tempdir().unwrap();
    let wrapper_dir = temp.path().join("worker");
    std::fs::create_dir_all(&wrapper_dir).unwrap();
    let wrapper = wrapper_dir.join("cadpad-native-worker");
    let log = temp.path().join("worker-invocations.log");
    let write_wrapper = |marker: &str| {
        let script = format!(
            "#!/bin/sh\necho {marker} >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            real.display()
        );
        let staged = wrapper_dir.join(format!("next-{marker}"));
        std::fs::write(&staged, script).unwrap();
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&staged, &wrapper).unwrap();
    };
    write_wrapper("worker-v1");
    let mut config = base.clone();
    config.executable = wrapper.clone();
    config.containment = cadpad_core::worker::Containment::UncontainedForTrustedTests;
    let core = Core::open(temp.path().join("app"), config.clone())
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(
        &std::fs::read(fixtures_root().join("two_instances.cadpad")).unwrap(),
    )
    .unwrap();
    let document = cadpad_core::native::Document::from_value(value).unwrap();
    document.compile().unwrap();
    let source = temp.path().join("two_instances.cadpad");
    cadpad_core::native::project::save(&source, &document).unwrap();
    let opened = core.open_native(&source, "test").await.unwrap();
    let workspace = opened.workspace_id;
    let job = core
        .build(&workspace, &opened.base_revision, &opened.draft.id, "test")
        .await
        .unwrap();
    let done = core
        .wait_job(&workspace, &job.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(done.state, JobState::Succeeded, "{:?}", done.diagnostics);
    let revision = done.resulting_revision.unwrap();
    let first = std::fs::read_to_string(&log).unwrap();
    assert_eq!(first.lines().filter(|line| *line == "worker-v1").count(), 1);

    // A rebuilt running worker must be retired before the next query reuses it.
    write_wrapper("worker-v2");
    let exported = core
        .query_as_actor(
            "test",
            &workspace,
            &revision,
            "export",
            json!({"format": "STEP", "pose_version": 0}),
        )
        .await
        .unwrap();
    let handle = exported["handle"].as_str().unwrap();
    let step = core.artifact(&workspace, &revision, handle).await.unwrap();
    assert!(String::from_utf8_lossy(&step).starts_with("ISO-10303-21;"));
    let second = std::fs::read_to_string(&log).unwrap();
    assert!(
        second.lines().any(|line| line == "worker-v2"),
        "cached old worker served the export: {second}"
    );

    // Desktop Retry after replacing the worker again rebuilds the whole assembly.
    write_wrapper("worker-v3");
    let retry = core.rebuild(&workspace, &revision, "test").await.unwrap();
    let retried = core
        .wait_job(&workspace, &retry.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(
        retried.state,
        JobState::Succeeded,
        "{:?}",
        retried.diagnostics
    );
    let rebuilt_revision = retried.resulting_revision.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    assert!(!parts.is_empty(), "assembly has no displayed parts");
    for part in parts {
        let name = part["instance_id"].as_str().unwrap();
        assert_closed_part(part, name);
    }
    for format in ["STEP", "STL"] {
        let reply = core
            .query_as_actor(
                "test",
                &workspace,
                &rebuilt_revision,
                "export",
                json!({"format": format, "pose_version": 0}),
            )
            .await
            .unwrap();
        let bytes = core
            .artifact(
                &workspace,
                &rebuilt_revision,
                reply["handle"].as_str().unwrap(),
            )
            .await
            .unwrap();
        assert_step_and_stl(&bytes, "refreshed assembly", format);
    }
    let final_log = std::fs::read_to_string(&log).unwrap();
    assert!(
        final_log.lines().any(|line| line == "worker-v3"),
        "retry reused stale worker: {final_log}"
    );
}

#[tokio::test]
async fn external_isolated_long_screw_builds_profiled_under_five_seconds_when_available() {
    require_worker();
    let Some(root) = std::env::var_os("CADPAD_STRINGER_NATIVE")
        .map(PathBuf::from)
        .filter(|root| root.is_dir())
    else {
        return;
    };
    let value: Value =
        serde_json::from_slice(&std::fs::read(root.join("tensioner/crank_screw.cadpad")).unwrap())
            .unwrap();
    profile_screw(value).await;
}

#[tokio::test]
async fn external_stringer_documents_recheck_when_available() {
    require_worker();
    let Some(root) = std::env::var_os("CADPAD_STRINGER_NATIVE")
        .map(PathBuf::from)
        .filter(|root| root.is_dir())
    else {
        return;
    };
    let files = [
        "shared/pa6_m8_v2.cadpad",
        "shared/printed_lap.cadpad",
        "tensioner/crank_screw.cadpad",
        "clamps/string_clamp_v4.cadpad",
        "towers/modular_tower.cadpad",
        "base/grip_options.cadpad",
    ];
    let only = std::env::var("CADPAD_STRINGER_FILES").unwrap_or_default();
    let mut failures = Vec::new();
    for file in files {
        if !only.is_empty() && !only.split(',').any(|item| file.contains(item)) {
            continue;
        }
        let value: Value =
            serde_json::from_slice(&std::fs::read(root.join(file)).unwrap()).unwrap();
        let mut cases = vec![(file.to_owned(), value.clone())];
        if file == "base/grip_options.cadpad" {
            let knob = subset(value.clone(), &["knob"]);
            let features = knob["parts"][0]["features"].as_array().unwrap();
            let rim = features.iter().position(|f| f["kind"] == "fillet").unwrap();
            for (label, count) in [("scallops", rim), ("scallops + fillet", rim + 1)] {
                let mut stage = knob.clone();
                stage["parts"][0]["features"]
                    .as_array_mut()
                    .unwrap()
                    .truncate(count);
                cases.push((format!("{file} knob {label}"), stage));
            }
        }
        let mut index = 0;
        while index < cases.len() {
            let (label, case) = &cases[index];
            let result = tokio::spawn(check_external_case(case.clone())).await;
            match result {
                Ok(Ok(count)) => println!("PASS {label} parts={count}"),
                failed => {
                    let reason = match failed {
                        Ok(Err(message)) => message,
                        Err(error) => error.to_string(),
                        _ => unreachable!(),
                    };
                    println!("FAIL {label}: {reason}");
                    failures.push(format!("{label}: {reason}"));
                    if index == 0 {
                        for part in value["parts"].as_array().unwrap() {
                            let name = part["name"].as_str().unwrap();
                            cases.push((format!("{file} {name}"), subset(value.clone(), &[name])));
                        }
                    }
                }
            }
            index += 1;
        }
    }
    assert!(
        failures.is_empty(),
        "external Stringer failures:\n{}",
        failures.join("\n")
    );
}

// Keep assertion failures local to one case so the report covers all documents.
async fn check_external_case(value: Value) -> Result<usize, String> {
    let temp = tempfile::tempdir().unwrap();
    let built = try_build_value(temp.path(), value).await?;
    let parts = built.project["model"]["parts"].as_array().unwrap();
    assert!(!parts.is_empty());
    for part in parts {
        assert_closed_part(part, part["instance_id"].as_str().unwrap());
        check_mesh_incidence(&built, part).await;
    }
    for format in ["STEP", "STL"] {
        assert_step_and_stl(&built.export(format).await, "external document", format);
    }
    Ok(parts.len())
}
