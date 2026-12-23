//! The mesh edit step log, canonical triangle order, per-step deltas and
//! pruning of the full copies under `.cadpad/mesh-edits/`.
use crate::mesh_selection_edits::{Opened, actor, extruded_stl, open};
use cadpad_core::portable::bytes_hash;
use cadpad_core::{Core, JobState, mesh_canonical, mesh_delta, portable, worker::WorkerConfig};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

type Tri = [[f32; 3]; 3];

/// A deterministic spread of distinct triangles.
fn triangles(count: usize, seed: u32) -> Vec<Tri> {
    let mut state = seed;
    let mut next = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as f32 / 1000.0
    };
    (0..count)
        .map(|_| std::array::from_fn(|_| std::array::from_fn(|_| next())))
        .collect()
}

/// A binary STL in the given order with zero normals and a custom header and
/// attribute word: deliberately not canonical.
fn raw_stl(triangles: &[Tri], header: u8, attribute: u16) -> Vec<u8> {
    let mut out = vec![header; 80];
    out.extend_from_slice(&(triangles.len() as u32).to_le_bytes());
    for triangle in triangles {
        out.extend_from_slice(&[0u8; 12]);
        for vertex in triangle {
            for coordinate in vertex {
                out.extend_from_slice(&coordinate.to_le_bytes());
            }
        }
        out.extend_from_slice(&attribute.to_le_bytes());
    }
    out
}

fn sorted_vertex_bytes(bytes: &[u8]) -> Vec<mesh_canonical::Triangle> {
    let mut all = mesh_canonical::triangles(bytes).unwrap();
    all.sort_unstable();
    all
}

#[test]
fn canonicalization_is_idempotent_and_keeps_every_coordinate() {
    let mut shuffled = triangles(300, 7);
    shuffled.reverse();
    shuffled.rotate_left(41);
    // A repeated triangle is part of the multiset and must survive.
    shuffled.push(shuffled[3]);
    let raw = raw_stl(&shuffled, b'x', 9);
    assert!(!mesh_canonical::is_canonical(&raw));

    let canonical = mesh_canonical::canonicalize(&raw).unwrap();
    assert!(mesh_canonical::is_canonical(&canonical));
    assert_eq!(mesh_canonical::canonicalize(&canonical).unwrap(), canonical);
    assert_eq!(&canonical[..80], &mesh_canonical::header());
    assert_eq!(sorted_vertex_bytes(&canonical), sorted_vertex_bytes(&raw));
    let in_order = mesh_canonical::triangles(&canonical).unwrap();
    assert!(in_order.windows(2).all(|pair| pair[0] <= pair[1]));
    // Attribute bytes are zero.
    assert!(
        canonical[84..]
            .chunks_exact(50)
            .all(|facet| facet[48..] == [0, 0])
    );

    // The same triangles in another order give the same bytes.
    let mut other = shuffled.clone();
    other.reverse();
    assert_eq!(
        mesh_canonical::canonicalize(&raw_stl(&other, b'y', 0)).unwrap(),
        canonical
    );
    assert!(mesh_canonical::canonicalize(b"solid ascii").is_err());
}

fn edited(base: &[Tri]) -> Vec<Tri> {
    let mut next = base.to_vec();
    next.drain(10..13);
    next[0][0][0] += 0.25;
    next[40][2][1] -= 0.5;
    next.extend(triangles(4, 99));
    next
}

#[test]
fn a_delta_rebuilds_the_input_of_a_step_exactly() {
    let before = triangles(400, 3);
    let input = mesh_canonical::canonicalize(&raw_stl(&before, b' ', 0)).unwrap();
    let output = mesh_canonical::canonicalize(&raw_stl(&edited(&before), b' ', 0)).unwrap();
    let delta = mesh_delta::build(&input, &output).unwrap();
    assert!(delta.len() < output.len() / 10, "{} bytes", delta.len());

    let rebuilt = mesh_delta::reconstruct_input(&output, &delta).unwrap();
    assert_eq!(bytes_hash(&rebuilt), bytes_hash(&input));
    assert_eq!(rebuilt, input);
    let parsed = mesh_delta::parse(&delta).unwrap();
    assert_eq!(parsed.input_digest, bytes_hash(&input));
    assert_eq!(parsed.input_canonical_digest, parsed.input_digest);
    assert_eq!(parsed.output_digest, bytes_hash(&output));
    // Rebuilding the input removes the output's 2 changed + 4 new triangles and
    // adds back the input's 3 dropped + 2 original ones.
    assert_eq!((parsed.remove.len(), parsed.add.len()), (6, 5));

    // Another mesh, or a damaged delta, never reconstructs.
    assert!(mesh_delta::reconstruct_input(&input, &delta).is_err());
    let mut damaged = delta.clone();
    let last = damaged.len() - 1;
    damaged[last] ^= 0x40;
    assert!(mesh_delta::reconstruct_input(&output, &damaged).is_err());
    assert!(mesh_delta::reconstruct_input(&output, &delta[..delta.len() - 5]).is_err());
}

#[test]
fn a_legacy_input_rebuilds_to_its_canonical_form() {
    let before = triangles(250, 11);
    let mut scrambled = before.clone();
    scrambled.reverse();
    let legacy = raw_stl(&scrambled, b'L', 5);
    let output = mesh_canonical::canonicalize(&raw_stl(&edited(&before), b' ', 0)).unwrap();
    let delta = mesh_delta::build(&legacy, &output).unwrap();
    let parsed = mesh_delta::parse(&delta).unwrap();
    assert_eq!(parsed.input_digest, bytes_hash(&legacy));
    assert_ne!(parsed.input_canonical_digest, parsed.input_digest);

    let rebuilt = mesh_delta::reconstruct_input(&output, &delta).unwrap();
    assert_eq!(bytes_hash(&rebuilt), parsed.input_canonical_digest);
    assert_eq!(rebuilt, mesh_canonical::canonicalize(&legacy).unwrap());
    assert_eq!(sorted_vertex_bytes(&rebuilt), sorted_vertex_bytes(&legacy));
}

async fn finished(core: &Core, workspace: &str, job_id: &str) -> cadpad_core::Job {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let job = core.get_job(workspace, job_id).await.unwrap();
            if !matches!(job.state, JobState::Queued | JobState::Running) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

/// Cut a 10 mm cube flat at `z` and build it. Returns the new revision.
async fn cut(opened: &Opened, base: &str, z: f64) -> String {
    let project = opened.core.get_project(&opened.tab).await.unwrap();
    let instance = project["model"]["parts"][0]["instance_id"].clone();
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "stage_mesh_edit",
            json!({
                "workspace_id": opened.tab, "expected_base_revision": base,
                "instance_id": instance,
                "operations": [{"kind": "continue_plane", "direction": "remove",
                    "plane_point": [0.0, 0.0, z], "plane_normal": [0.0, 0.0, 1.0],
                    "boundary": [[-1.0, -1.0, z], [11.0, -1.0, z], [11.0, 11.0, z], [-1.0, 11.0, z]]}]
            }),
        )
        .await
        .unwrap();
    let job = opened
        .core
        .build(
            &opened.tab,
            base,
            staged["draft_id"].as_str().unwrap(),
            "user",
        )
        .await
        .unwrap();
    let job = finished(&opened.core, &opened.tab, &job.id).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    job.resulting_revision.unwrap()
}

fn cube() -> String {
    extruded_stl(
        &[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
        0.0,
        10.0,
    )
}

fn project_root(opened: &Opened) -> PathBuf {
    opened._temp.path().join("project")
}

/// The one edit record of the saved manifest, with its asset key.
fn saved_record(root: &Path) -> (String, Value) {
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(root.join(".cadpad/project.json")).unwrap()).unwrap();
    let (key, record) = manifest["mesh_edits"]
        .as_object()
        .unwrap()
        .iter()
        .next()
        .unwrap();
    (key.clone(), record.clone())
}

fn stored_meshes(root: &Path) -> BTreeSet<String> {
    std::fs::read_dir(root.join(".cadpad/mesh-edits"))
        .unwrap()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            Some(name.strip_suffix(".stl")?.to_owned())
        })
        .collect()
}

fn mesh_path(root: &Path, digest: &str) -> PathBuf {
    root.join(format!(".cadpad/mesh-edits/{digest}.stl"))
}

fn assert_chain(record: &Value) {
    let steps = record["steps"].as_array().unwrap();
    assert_eq!(steps[0]["input_digest"], record["source_digest"]);
    for pair in steps.windows(2) {
        assert_eq!(pair[0]["output_digest"], pair[1]["input_digest"]);
    }
    assert_eq!(
        steps.last().unwrap()["output_digest"],
        record["mesh_digest"]
    );
    assert_eq!(steps.last().unwrap()["operations"], record["operations"]);
}

#[tokio::test]
async fn edits_append_steps_and_saves_prune_to_verified_deltas() {
    let opened = open(cube()).await;
    let root = project_root(&opened);
    let original = std::fs::read(root.join("part.stl")).unwrap();

    let first = cut(&opened, &opened.base, 8.0).await;
    opened
        .core
        .save_project_folder(&opened.tab, &first, None)
        .await
        .unwrap();
    let (key, record) = saved_record(&root);
    let mesh_one = record["mesh_digest"].as_str().unwrap().to_owned();
    assert_eq!(record["steps"].as_array().unwrap().len(), 1);
    assert_eq!(record["steps"][0]["kind"], "mesh_edit");
    assert_eq!(record["source_digest"], bytes_hash(&original));
    assert_chain(&record);
    let mesh_one_bytes = std::fs::read(mesh_path(&root, &mesh_one)).unwrap();
    assert!(mesh_canonical::is_canonical(&mesh_one_bytes));

    // A second edit appends and chains onto the first.
    let second = cut(&opened, &first, 6.0).await;
    opened
        .core
        .save_project_folder(&opened.tab, &second, None)
        .await
        .unwrap();
    let (_, record) = saved_record(&root);
    let mesh_two = record["mesh_digest"].as_str().unwrap().to_owned();
    assert_ne!(mesh_one, mesh_two);
    let steps = record["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[1]["input_digest"], mesh_one);
    assert_chain(&record);

    // The step's delta rebuilds the first mesh; the superseded copy is gone.
    let delta_file = root.join(format!(".cadpad/mesh-edits/deltas/{mesh_two}.delta"));
    assert_eq!(
        steps[1]["delta"],
        format!(".cadpad/mesh-edits/deltas/{mesh_two}.delta")
    );
    let mesh_two_bytes = std::fs::read(mesh_path(&root, &mesh_two)).unwrap();
    let rebuilt =
        mesh_delta::reconstruct_input(&mesh_two_bytes, &std::fs::read(&delta_file).unwrap())
            .unwrap();
    assert_eq!(bytes_hash(&rebuilt), mesh_one);
    assert_eq!(rebuilt, mesh_one_bytes);
    assert_eq!(
        stored_meshes(&root),
        BTreeSet::from([mesh_two.clone()]),
        "only the current mesh remains"
    );

    // Pre-existing unreferenced copies: one rebuildable from the current mesh,
    // one that is not a mesh at all, and a retained source.
    let mut near = mesh_canonical::triangles(&mesh_two_bytes).unwrap();
    near.reverse();
    let bumped = f32::from_le_bytes(near[0][..4].try_into().unwrap()) + 0.5;
    near[0][..4].copy_from_slice(&bumped.to_le_bytes());
    let mut legacy = vec![b'L'; 80];
    legacy.extend_from_slice(&(near.len() as u32).to_le_bytes());
    for triangle in &near {
        legacy.extend_from_slice(&[0u8; 12]);
        legacy.extend_from_slice(triangle);
        legacy.extend_from_slice(&[0, 0]);
    }
    let legacy_digest = bytes_hash(&legacy);
    let garbage = b"not a mesh, but named by its own digest".to_vec();
    let garbage_digest = bytes_hash(&garbage);
    let source_digest = bytes_hash(&original);
    for (digest, bytes) in [
        (&legacy_digest, &legacy),
        (&garbage_digest, &garbage),
        (&source_digest, &original),
    ] {
        std::fs::write(mesh_path(&root, digest), bytes).unwrap();
    }
    opened
        .core
        .save_project_folder(&opened.tab, &second, None)
        .await
        .unwrap();
    assert_eq!(
        stored_meshes(&root),
        BTreeSet::from([mesh_two.clone(), garbage_digest, source_digest]),
        "the verified legacy copy is replaced by a delta; the unverifiable file stays"
    );
    let snapshot = std::fs::read(root.join(format!(
        ".cadpad/mesh-edits/deltas/legacy-{legacy_digest}.delta"
    )))
    .unwrap();
    assert!(snapshot.len() < legacy.len());
    assert_eq!(
        mesh_delta::reconstruct_input(&mesh_two_bytes, &snapshot).unwrap(),
        mesh_canonical::canonicalize(&legacy).unwrap()
    );

    // A rigid transform appends a step that records its parameters.
    let moved = opened
        .core
        .dispatch(
            &actor(),
            "transform_mesh",
            json!({"workspace_id": opened.tab, "expected_base_revision": second,
                   "asset": key, "translate": [1.0, 0.0, 0.0]}),
        )
        .await
        .unwrap();
    let job = finished(&opened.core, &opened.tab, moved["id"].as_str().unwrap()).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let third = job.resulting_revision.unwrap();
    opened
        .core
        .save_project_folder(&opened.tab, &third, None)
        .await
        .unwrap();
    let (_, record) = saved_record(&root);
    let steps = record["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[2]["kind"], "transform_mesh");
    assert_eq!(
        steps[2]["operations"][0]["translate"],
        json!([1.0, 0.0, 0.0])
    );
    assert_eq!(steps[2]["input_digest"], mesh_two);
    assert_chain(&record);
    let mesh_three = record["mesh_digest"].as_str().unwrap().to_owned();
    assert!(stored_meshes(&root).contains(&mesh_three));
    assert!(!stored_meshes(&root).contains(&mesh_two));
}

#[tokio::test]
async fn a_record_without_steps_migrates_to_one_legacy_step() {
    let opened = open(cube()).await;
    let root = project_root(&opened);
    let first = cut(&opened, &opened.base, 8.0).await;
    opened
        .core
        .save_project_folder(&opened.tab, &first, None)
        .await
        .unwrap();

    // Rewrite the manifest as an older version wrote it: no step log.
    let manifest_path = root.join(".cadpad/project.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let key = manifest["mesh_edits"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    manifest["mesh_edits"][&key]
        .as_object_mut()
        .unwrap()
        .remove("steps");
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let core = Core::open(
        opened._temp.path().join("fresh-app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root.clone(), "user").await.unwrap();
    let (tab, model) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    let revision = model.resulting_revision.unwrap();
    core.save_project_folder(&tab, &revision, None)
        .await
        .unwrap();

    let (_, record) = saved_record(&root);
    let steps = record["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0]["kind"], "legacy");
    assert_eq!(steps[0]["input_digest"], record["source_digest"]);
    assert_eq!(steps[0]["output_digest"], record["mesh_digest"]);
    assert_eq!(steps[0]["operations"], record["operations"]);
    assert_chain(&record);
    // The migrated record still opens and the mesh is the saved one.
    assert!(portable::read_manifest(&root).is_ok());
    assert!(stored_meshes(&root).contains(record["mesh_digest"].as_str().unwrap()));
}

#[tokio::test]
async fn a_log_that_does_not_chain_falls_back_to_a_legacy_step() {
    let opened = open(cube()).await;
    let root = project_root(&opened);
    let first = cut(&opened, &opened.base, 8.0).await;
    let second = cut(&opened, &first, 6.0).await;
    opened
        .core
        .save_project_folder(&opened.tab, &second, None)
        .await
        .unwrap();

    let manifest_path = root.join(".cadpad/project.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let key = manifest["mesh_edits"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    manifest["mesh_edits"][&key]["steps"][1]["input_digest"] = json!("0".repeat(64));
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let core = Core::open(
        opened._temp.path().join("fresh-app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root.clone(), "user").await.unwrap();
    let (tab, model) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    let revision = model.resulting_revision.unwrap();
    core.save_project_folder(&tab, &revision, None)
        .await
        .unwrap();
    let (_, record) = saved_record(&root);
    assert_eq!(record["steps"].as_array().unwrap().len(), 1);
    assert_eq!(record["steps"][0]["kind"], "legacy");
    assert_chain(&record);
}

// ---------------------------------------------------------------------------
// Native feature references (I01, I04), STL asset validation and import (I02,
// M02) and the operations an open surface allows (I03).

/// A fixture under `fixtures/procedural/`, by file name. A missing fixture
/// fails the test with the file it needs.
fn procedural_fixture(name: &str) -> Vec<u8> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/procedural")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|_| panic!("missing fixture {}", path.display()))
}

#[tokio::test]
async fn migrating_a_legacy_record_derives_feature_regions_without_reapplying_edits() {
    use cadpad_core::mesh_ops::features::{
        MeshFeatureKind, RegionRole, features_of_steps,
    };
    let opened = open(cube()).await;
    let root = project_root(&opened);
    let original = std::fs::read(root.join("part.stl")).unwrap();
    let first = cut(&opened, &opened.base, 8.0).await;
    opened
        .core
        .save_project_folder(&opened.tab, &first, None)
        .await
        .unwrap();
    let (key, before) = saved_record(&root);

    // Rewrite the manifest the way a build before regions wrote it: the same
    // steps and digests, with no `regions` field.
    let manifest_path = root.join(".cadpad/project.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    for step in manifest["mesh_edits"][&key]["steps"]
        .as_array_mut()
        .unwrap()
    {
        step.as_object_mut().unwrap().remove("regions");
    }
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    // A fresh core migrates the record as it loads it, then saves it again.
    let core = Core::open(
        opened._temp.path().join("fresh-app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root.clone(), "user").await.unwrap();
    let (tab, model) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    let revision = model.resulting_revision.unwrap();
    core.save_project_folder(&tab, &revision, None)
        .await
        .unwrap();

    let (_, after) = saved_record(&root);
    assert_eq!(after["source_digest"], before["source_digest"]);
    assert_eq!(after["mesh_digest"], before["mesh_digest"]);
    let steps = after["steps"].as_array().unwrap();
    assert_eq!(
        steps.len(),
        1,
        "migration adds no step, so the edit is not applied twice"
    );
    assert_eq!(steps[0]["input_digest"], before["steps"][0]["input_digest"]);
    assert_eq!(
        steps[0]["output_digest"],
        before["steps"][0]["output_digest"]
    );
    assert_eq!(steps[0]["operations"], before["steps"][0]["operations"]);
    assert_chain(&after);
    // The original bytes are still the file on disk and still its digest.
    assert_eq!(std::fs::read(root.join("part.stl")).unwrap(), original);
    assert_eq!(bytes_hash(&original), after["source_digest"]);
    assert!(stored_meshes(&root).contains(after["mesh_digest"].as_str().unwrap()));

    // Every step is now a native feature with the region its operation names.
    let regions = steps[0]["regions"].as_array().expect("migration fills regions");
    assert_eq!(regions.len(), 1);
    assert_eq!(regions[0]["role"], "plane");
    assert_eq!(regions[0]["point_mm"], json!([0.0, 0.0, 8.0]));
    assert!(regions[0].get("alias").is_none(), "a legacy step has no pick");
    let features = features_of_steps(&after["steps"]);
    assert_eq!(features.len(), 1);
    assert_eq!(features[0].index, 0);
    assert_eq!(features[0].step_kind, "mesh_edit");
    assert_eq!(features[0].kind, MeshFeatureKind::ContinuePlane);
    assert_eq!(features[0].regions.len(), 1);
    assert_eq!(features[0].regions[0].role, RegionRole::Plane);
    assert_eq!(features[0].regions[0].point_mm, [0.0, 0.0, 8.0]);
}

/// Every face of a published STL revision, from `inspect`, one entity at a
/// time until the first unknown id.
async fn inspect_face(opened: &Opened, revision: &str, entity: &Value) -> Value {
    let reply = opened
        .core
        .dispatch(
            &actor(),
            "inspect",
            json!({"workspace_id": opened.tab, "revision": revision, "entities": [entity]}),
        )
        .await
        .unwrap();
    reply["entities"][0].clone()
}

async fn face_samples(
    opened: &Opened,
    revision: &str,
) -> Vec<cadpad_core::mesh_ops::features::MeshFaceSample> {
    let mut samples = Vec::new();
    for index in 0..256 {
        let entity = json!({"revision": revision, "instance_id": "model",
            "entity_id": format!("face:{index}")});
        let Ok(reply) = opened
            .core
            .dispatch(
                &actor(),
                "inspect",
                json!({"workspace_id": opened.tab, "revision": revision, "entities": [entity]}),
            )
            .await
        else {
            break;
        };
        samples.extend(cadpad_core::mesh_ops::features::MeshFaceSample::from_inspect(&reply));
    }
    samples
}

#[tokio::test]
async fn a_face_pick_persists_its_alias_and_signature_and_remaps_after_a_source_change() {
    use cadpad_core::mesh_ops::features::{
        MeshFaceSample, MeshFeatureKind, MeshRegionReference, MeshRegionRemap, features_of_steps,
        remap_region, requires_reselection,
    };
    use cadpad_core::mesh_reconcile::steps_needing_reselection;
    // Deck at z=5 for x>15, a 0.2 mm pad from x=5 to 15, a wall up to z=8: the
    // riser at x=15 is 2 mm² and nothing else on the mesh looks like it.
    let profile = [
        [0.0, 0.0],
        [20.0, 0.0],
        [20.0, 5.0],
        [15.0, 5.0],
        [15.0, 5.2],
        [5.0, 5.2],
        [5.0, 8.0],
        [0.0, 8.0],
    ];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let root = project_root(&opened);
    let riser = crate::mesh_selection_edits::find_face(&opened, |n, c| {
        n[0] > 0.99 && (c[0] - 15.0).abs() < 1e-3
    })
    .await;
    let deck = crate::mesh_selection_edits::find_face(&opened, |n, c| {
        n[2] > 0.99 && (c[2] - 5.0).abs() < 1e-3
    })
    .await;
    let alias = riser["entity_id"].as_str().unwrap().to_owned();
    // Measure the picked face and the mesh samples while the base revision is
    // still current: the edit/save replaces it as the current revision.
    let face = inspect_face(&opened, &opened.base, &riser).await;
    let samples = face_samples(&opened, &opened.base).await;
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "make_mesh_flush",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                   "face": riser, "reference": deck}),
        )
        .await
        .unwrap();
    assert_eq!(staged["operation"]["kind"], "drop_to_plane");
    let revision = crate::mesh_selection_edits::build_and_check(&opened, &staged).await;
    opened
        .core
        .save_project_folder(&opened.tab, &revision, None)
        .await
        .unwrap();

    let (_, record) = saved_record(&root);
    let steps = record["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1);
    let regions = steps[0]["regions"]
        .as_array()
        .expect("the step persists its regions");
    assert_eq!(regions[0]["role"], "face");
    assert_eq!(
        regions[0]["alias"],
        json!(alias),
        "the picked face keeps its face:{{index}} alias"
    );
    // The signature is the surface measured on the revision the edit started from.
    let signature = &regions[0]["signature"];
    assert_eq!(signature["normal"], face["normal"]);
    assert!(
        (signature["area_mm2"].as_f64().unwrap() - face["area"].as_f64().unwrap()).abs() < 1e-9,
        "{signature} vs {face}"
    );
    assert_eq!(signature["center_mm"], face["center"]);

    // The step reads back as a native feature reference.
    let features = features_of_steps(&record["steps"]);
    assert_eq!(features.len(), 1);
    assert_eq!(features[0].kind, MeshFeatureKind::DropToPlane);
    let region: MeshRegionReference = serde_json::from_value(regions[0].clone()).unwrap();
    assert_eq!(region.alias.as_deref(), Some(alias.as_str()));

    // Remapping it onto the faces of the same mesh finds exactly that face.
    assert!(samples.len() > 4, "{samples:?}");
    match remap_region(&region, &samples) {
        MeshRegionRemap::Unique(remapped) => {
            assert_eq!(remapped.alias.as_deref(), Some(alias.as_str()))
        }
        other => panic!("expected a unique remap, got {other:?}"),
    }
    assert!(steps_needing_reselection(&record["steps"], &samples).is_empty());

    // Two faces with the same signature are ambiguous: the region is not
    // replayed onto one of them and the step has to be picked again.
    let only: MeshFaceSample = samples
        .iter()
        .find(|sample| sample.alias == alias)
        .expect("the picked face is one of the samples")
        .clone();
    let twins = [
        only.clone(),
        MeshFaceSample {
            alias: "face:9999".into(),
            signature: only.signature.clone(),
        },
    ];
    let ambiguous = remap_region(&region, &twins);
    assert!(
        matches!(&ambiguous, MeshRegionRemap::Ambiguous { candidates } if candidates.len() == 2),
        "{ambiguous:?}"
    );
    assert!(requires_reselection(&[ambiguous]));
    assert_eq!(steps_needing_reselection(&record["steps"], &twins), vec![0]);
    // Nothing to remap onto at all is a missing region, also not replayed.
    let missing = remap_region(&region, &[]);
    assert_eq!(missing, MeshRegionRemap::Missing);
    assert!(requires_reselection(&[missing]));
}

#[test]
fn stl_validation_reports_the_closed_cube_fixture() {
    use cadpad_core::mesh_ops::asset::validate_stl;
    let bytes = procedural_fixture("closed_cube.stl");
    let report = validate_stl(&bytes).unwrap();
    assert_eq!(report.format, "ascii");
    assert_eq!(report.bytes, bytes.len());
    assert_eq!(report.triangles, 12);
    assert_eq!(report.unique_edges, 18);
    assert_eq!(report.degenerate_triangles, 0);
    assert_eq!(report.open_boundary_edges, 0);
    assert_eq!(report.non_manifold_edges, 0);
    assert_eq!(report.non_manifold_regions, 0);
    assert_eq!(report.missing_normals, 0);
    assert_eq!(report.disagreeing_normals, 0);
    assert!(report.closed);
    assert!(report.finite_coordinates);
    assert_eq!(report.min_mm, [0.0, 0.0, 0.0]);
    assert_eq!(report.max_mm, [20.0, 20.0, 20.0]);
    assert_eq!(report.size_mm(), [20.0, 20.0, 20.0]);
}

#[test]
fn stl_validation_reports_the_damaged_open_fixture() {
    use cadpad_core::mesh_ops::asset::validate_stl;
    let bytes = procedural_fixture("damaged_open.stl");
    let report = validate_stl(&bytes).unwrap();
    assert_eq!(report.triangles, 12);
    assert_eq!(report.unique_edges, 19);
    assert_eq!(report.degenerate_triangles, 1);
    assert_eq!(report.open_boundary_edges, 4);
    assert_eq!(report.non_manifold_edges, 1);
    assert_eq!(report.non_manifold_regions, 1);
    assert_eq!(report.missing_normals, 1);
    assert_eq!(report.disagreeing_normals, 0);
    assert!(!report.closed);
}

#[test]
fn importing_an_stl_records_units_scale_transform_and_digest_without_rewriting_bytes() {
    use cadpad_core::mesh_ops::asset::{StlImportOptions, StlUnits, import_stl_asset};
    let bytes = procedural_fixture("closed_cube.stl");
    let options = StlImportOptions {
        units: StlUnits::Centimetres,
        scale: 0.5,
        translate_mm: [5.0, 0.0, 0.0],
        rotate_axis: [0.0, 0.0, 1.0],
        rotate_angle_deg: 90.0,
    };
    let record = import_stl_asset(&bytes, &options).unwrap();
    assert_eq!(record.digest, bytes_hash(&bytes));
    assert_eq!(record.bytes, bytes.len());
    assert_eq!(record.format, "ascii");
    assert_eq!(record.units, "cm");
    assert_eq!(record.millimetres_per_unit, 10.0);
    assert_eq!(record.scale, 0.5);
    assert_eq!(record.millimetres_per_coordinate(), 5.0);
    // 20 written units, at 10 mm per unit and a scale of 0.5, span 100 mm.
    assert_eq!(record.scaled_size_mm(), [100.0, 100.0, 100.0]);
    assert_eq!(record.translate_mm, [5.0, 0.0, 0.0]);
    assert_eq!(record.rotate_axis, [0.0, 0.0, 1.0]);
    assert_eq!(record.rotate_angle_deg, 90.0);
    assert!(record.validation.closed);
    // The asset is immutable: import records the digest of the bytes as they are.
    assert_eq!(bytes_hash(&bytes), record.digest);

    assert_eq!(StlUnits::parse("in").unwrap(), StlUnits::Inches);
    assert!(StlUnits::parse("furlong").is_err());
    let mut zero = options.clone();
    zero.scale = 0.0;
    assert_eq!(
        import_stl_asset(&bytes, &zero).unwrap_err().code(),
        "INVALID_REQUEST"
    );
    let mut overflow = StlImportOptions::default();
    overflow.scale = 1e39;
    assert_eq!(
        import_stl_asset(&bytes, &overflow).unwrap_err().code(),
        "INVALID_REQUEST"
    );
    let mut bad_axis = StlImportOptions {
        rotate_angle_deg: 45.0,
        ..StlImportOptions::default()
    };
    bad_axis.rotate_axis = [0.0, 0.0, 0.0];
    assert_eq!(
        import_stl_asset(&bytes, &bad_axis).unwrap_err().code(),
        "INVALID_REQUEST"
    );
}

#[test]
fn malformed_stl_inputs_are_refused_with_typed_errors() {
    use cadpad_core::mesh_ops::asset::{StlImportOptions, import_stl_asset, validate_stl};
    let cube = procedural_fixture("closed_cube.stl");

    // A binary header that claims four facets while the file holds one.
    let mut truncated = vec![0u8; 80];
    truncated.extend_from_slice(&4u32.to_le_bytes());
    truncated.extend_from_slice(&[0u8; 50]);
    assert_eq!(validate_stl(&truncated).unwrap_err().code(), "INVALID_GEOMETRY");

    // A binary facet whose first coordinate is not a number.
    let mut nonfinite = vec![0u8; 80];
    nonfinite.extend_from_slice(&1u32.to_le_bytes());
    nonfinite.extend_from_slice(&[0u8; 12]);
    nonfinite.extend_from_slice(&f32::NAN.to_le_bytes());
    nonfinite.extend_from_slice(&[0u8; 8]);
    nonfinite.extend_from_slice(&[0u8; 24]);
    nonfinite.extend_from_slice(&[0u8; 2]);
    let error = validate_stl(&nonfinite).unwrap_err();
    assert_eq!(error.code(), "INVALID_GEOMETRY");
    assert!(error.to_string().contains("not finite"), "{error}");

    // An ASCII vertex that is not three numbers.
    let broken = b"solid x\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 one 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid x\n";
    assert_eq!(validate_stl(broken).unwrap_err().code(), "INVALID_GEOMETRY");

    // An ASCII file that states no facet at all.
    assert_eq!(
        validate_stl(b"solid empty\nendsolid empty\n").unwrap_err().code(),
        "INVALID_GEOMETRY"
    );

    // Bytes that are neither binary nor ASCII STL.
    assert_eq!(
        validate_stl(b"not an stl file at all").unwrap_err().code(),
        "INVALID_GEOMETRY"
    );

    // A single collapsed facet: reported, and nothing is closed by it.
    let collapsed = b"solid flat\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 0 0 0\nvertex 0 0 0\nendloop\nendfacet\nendsolid flat\n";
    let report = validate_stl(collapsed).unwrap();
    assert_eq!(report.triangles, 1);
    assert_eq!(report.degenerate_triangles, 1);
    assert_eq!(report.unique_edges, 1);
    assert_eq!(report.non_manifold_edges, 1);
    assert!(!report.closed);

    // A good file still validates, and a non-finite import scale is refused.
    assert!(validate_stl(&cube).is_ok());
    let options = StlImportOptions {
        scale: f64::NAN,
        ..StlImportOptions::default()
    };
    assert_eq!(
        import_stl_asset(&cube, &options).unwrap_err().code(),
        "INVALID_REQUEST"
    );
}

#[tokio::test]
async fn a_local_edit_on_an_open_surface_is_refused_with_its_boundary_count() {
    // Two triangles sharing one edge: an open surface with four boundary edges.
    let patch = "solid patch\n\
facet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 10 0 0\nvertex 0 10 0\nendloop\nendfacet\n\
facet normal 0 0 1\nouter loop\nvertex 10 0 0\nvertex 10 10 0\nvertex 0 10 0\nendloop\nendfacet\n\
endsolid patch\n";
    let opened = open(patch.to_string()).await;
    let project = opened.core.get_project(&opened.tab).await.unwrap();
    let instance = project["model"]["parts"][0]["instance_id"].clone();
    let key = project["assets"]
        .as_object()
        .unwrap()
        .keys()
        .find(|name| name.ends_with(".stl"))
        .cloned()
        .expect("the project holds an STL asset");
    let refused = opened
        .core
        .dispatch(
            &actor(),
            "stage_mesh_edit",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                "instance_id": instance,
                "operations": [{"kind": "continue_plane", "direction": "remove",
                    "plane_point": [0.0, 0.0, 0.0], "plane_normal": [0.0, 0.0, 1.0],
                    "boundary": [[-1.0, -1.0, 0.0], [11.0, -1.0, 0.0],
                                 [11.0, 11.0, 0.0], [-1.0, 11.0, 0.0]]}]}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code(), "UNSUPPORTED_EDIT");
    assert!(
        refused.to_string().contains("4 open boundary edges"),
        "{refused}"
    );

    // A fold repair is a closed-solid operation too, both previewed and staged.
    let preview = cadpad_core::mesh_ops::preview_fold_repair(patch.as_bytes()).unwrap_err();
    assert_eq!(preview.code(), "UNSUPPORTED_EDIT");
    assert!(
        preview.to_string().contains("4 open boundary edges"),
        "{preview}"
    );
    let repair = opened
        .core
        .dispatch(
            &actor(),
            "repair_mesh_folds",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base}),
        )
        .await
        .unwrap_err();
    assert_eq!(repair.code(), "UNSUPPORTED_EDIT");
    assert!(
        repair.to_string().contains("4 open boundary edges"),
        "{repair}"
    );

    // A rigid transform moves every vertex by one matrix, so it is allowed on
    // an open surface: it cannot change which edges are open.
    let moved = opened
        .core
        .dispatch(
            &actor(),
            "transform_mesh",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                "asset": key, "translate": [1.0, 2.0, 3.0]}),
        )
        .await
        .unwrap();
    let job = finished(&opened.core, &opened.tab, moved["id"].as_str().unwrap()).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
}

#[test]
fn previewing_a_fold_repair_leaves_the_source_bytes_alone() {
    use cadpad_core::mesh_ops::asset::validate_stl;
    let cube = procedural_fixture("closed_cube.stl");
    let preview = cadpad_core::mesh_ops::preview_fold_repair(&cube).unwrap();
    assert_eq!(preview.source_digest, bytes_hash(&cube));
    assert_eq!(preview.folded_pairs, 0);
    assert_eq!(preview.removed, 0);
    assert_eq!(preview.triangles_before, 12);
    assert_eq!(preview.triangles_after, 12);
    // The preview read the bytes and wrote nothing: the source still validates
    // as the cube it was.
    let report = validate_stl(&cube).unwrap();
    assert!(report.closed);
    assert_eq!(report.triangles, preview.triangles_before);
}

#[tokio::test]
async fn a_published_stl_carries_its_validation_report_and_inspect_reports_it() {
    // The damaged fixture is ASCII: it opens, and its report travels with the
    // published mesh and with an inspect of the whole part.
    let text = String::from_utf8(procedural_fixture("damaged_open.stl")).unwrap();
    let opened = open(text).await;
    let project = opened.core.get_project(&opened.tab).await.unwrap();
    let validation = project["model"]["parts"][0]["mesh"]["validation"].clone();
    assert_eq!(validation["format"], "ascii");
    assert_eq!(validation["triangles"], 12);
    assert_eq!(validation["unique_edges"], 19);
    assert_eq!(validation["degenerate_triangles"], 1);
    assert_eq!(validation["open_boundary_edges"], 4);
    assert_eq!(validation["non_manifold_edges"], 1);
    assert_eq!(validation["non_manifold_regions"], 1);
    assert_eq!(validation["missing_normals"], 1);
    assert_eq!(validation["closed"], false);
    assert_eq!(validation["finite_coordinates"], true);

    let part = json!({"revision": opened.base, "instance_id": "model", "entity_id": "part:0"});
    let reply = opened
        .core
        .dispatch(
            &actor(),
            "inspect",
            json!({"workspace_id": opened.tab, "revision": opened.base, "entities": [part]}),
        )
        .await
        .unwrap();
    let entity = &reply["entities"][0];
    assert_eq!(entity["kind"], "part");
    assert_eq!(entity["validation"], validation);
    assert!(
        entity.get("mesh").is_none(),
        "inspect reports the validation without the buffers"
    );
}

// ---------------------------------------------------------------------------
// Boolean study fixtures (I05) and mixed solid/mesh rules (I06); existing
// feature references cover extension, plane and local edge edits (I04) and
// export reproduces the untouched geometry (I08).

/// A file relative to the repository root, read from disk. A missing fixture
/// fails the test instead of being skipped.
fn repo_file(relative: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read(&path).unwrap_or_else(|_| panic!("missing fixture {}", path.display()))
}

/// Every triangle corner of a binary or ASCII STL, in file order.
fn stl_corners(bytes: &[u8]) -> Vec<[f64; 3]> {
    let Ok(triangles) = mesh_canonical::triangles(bytes) else {
        let text = String::from_utf8_lossy(bytes);
        let mut corners = Vec::new();
        for line in text.lines() {
            let Some(rest) = line.trim().strip_prefix("vertex ") else {
                continue;
            };
            let values: Vec<f64> = rest
                .split_whitespace()
                .filter_map(|value| value.parse::<f64>().ok())
                .collect();
            assert_eq!(values.len(), 3, "malformed ASCII vertex line: {line}");
            corners.push([values[0], values[1], values[2]]);
        }
        return corners;
    };
    triangles
        .iter()
        .flat_map(|triangle| -> [[f64; 3]; 3] {
            std::array::from_fn(|corner| {
                std::array::from_fn(|axis| {
                    let at = (corner * 3 + axis) * 4;
                    f32::from_le_bytes(triangle[at..at + 4].try_into().unwrap()) as f64
                })
            })
        })
        .collect()
}

/// Signed volume of a binary STL mesh about the origin, in mm3.
fn stl_signed_volume(bytes: &[u8]) -> f64 {
    mesh_canonical::triangles(bytes)
        .unwrap()
        .iter()
        .map(|triangle| {
            let point = |corner: usize| -> [f64; 3] {
                std::array::from_fn(|axis| {
                    let at = (corner * 3 + axis) * 4;
                    f32::from_le_bytes(triangle[at..at + 4].try_into().unwrap()) as f64
                })
            };
            let [a, b, c] = [point(0), point(1), point(2)];
            (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]))
                / 6.0
        })
        .sum()
}

/// Sorted vertex triples of a binary STL as f32 arrays.
fn binary_triangle_coordinates(bytes: &[u8]) -> Vec<[f32; 9]> {
    let mut triangles: Vec<[f32; 9]> = mesh_canonical::triangles(bytes)
        .unwrap()
        .iter()
        .map(|triangle| {
            std::array::from_fn(|slot| {
                let at = slot * 4;
                f32::from_le_bytes(triangle[at..at + 4].try_into().unwrap())
            })
        })
        .collect();
    triangles.sort_by(|a, b| a.partial_cmp(b).unwrap());
    triangles
}

#[test]
fn boolean_study_declares_its_candidates_capabilities_and_closed_fixtures() {
    use cadpad_core::mesh_ops::asset::validate_stl;
    use cadpad_core::mesh_ops::boolean::{
        BOOLEAN_LIBRARY_STUDY, CANDIDATES, CAPABILITIES,
    };

    // Every candidate the plan asks to compare carries licence, packaging,
    // robustness, fidelity and speed evidence, even where the value is that a
    // measurement is still missing.
    let names: Vec<&str> = CANDIDATES.iter().map(|candidate| candidate.name).collect();
    assert_eq!(
        names,
        [
            "manifold",
            "cgal-nef-polyhedron",
            "opencascade-brep",
            "igl-csg",
            "clipper2"
        ]
    );
    for candidate in CANDIDATES {
        for (label, value) in [
            ("licence", candidate.license),
            ("packaging", candidate.packaging),
            ("interface", candidate.interface),
            ("robustness", candidate.robustness),
            ("fidelity", candidate.fidelity),
            ("speed", candidate.speed),
            ("provenance", candidate.provenance),
        ] {
            assert!(
                !value.trim().is_empty(),
                "{} has no {label}",
                candidate.name
            );
        }
    }
    let study = BOOLEAN_LIBRARY_STUDY;
    assert!(!study.question.is_empty());
    assert!(study.method.len() >= 4);
    assert_eq!(study.candidates.len(), CANDIDATES.len());
    assert_eq!(study.capabilities.len(), CAPABILITIES.len());
    assert!(
        study.decision.contains("undecided") && study.decision.contains("no boolean library"),
        "{}",
        study.decision
    );

    // The three fixtures the capabilities name exist, are closed, carry no
    // degeneracy or non-manifold edge, and match their analytic volumes.
    let ids: Vec<&str> = CAPABILITIES.iter().map(|capability| capability.id).collect();
    assert_eq!(ids, ["holes", "adapters", "embossing"]);
    let mut volumes = BTreeMap::new();
    for capability in CAPABILITIES {
        assert!(!capability.today.is_empty() && !capability.required.is_empty());
        let relative = capability
            .fixture
            .split_whitespace()
            .next()
            .expect("fixture path");
        let bytes = repo_file(relative);
        let report = validate_stl(&bytes).unwrap();
        assert_eq!(report.format, "binary", "{relative}");
        assert!(report.closed, "{relative}: {report:?}");
        assert_eq!(report.open_boundary_edges, 0, "{relative}");
        assert_eq!(report.non_manifold_edges, 0, "{relative}");
        assert_eq!(report.degenerate_triangles, 0, "{relative}");
        assert_eq!(report.missing_normals, 0, "{relative}");
        assert_eq!(report.disagreeing_normals, 0, "{relative}");
        assert!(report.finite_coordinates, "{relative}");
        volumes.insert(capability.id.to_owned(), stl_signed_volume(&bytes));
    }
    // block 40x30x10 minus 8x8 through hole minus 8x8x4 blind hole
    assert!((volumes["holes"] - 11104.0).abs() < 0.01, "{:?}", volumes["holes"]);
    // block + angled hollow tube (polygonal annulus prism)
    assert!(
        (volumes["adapters"] - 13254.619369).abs() < 0.05,
        "{:?}",
        volumes["adapters"]
    );
    // plate 40x30x5 plus a raised 1 mm cross/logo of 120 mm2
    assert!(
        (volumes["embossing"] - 6120.0).abs() < 0.01,
        "{:?}",
        volumes["embossing"]
    );
}

#[test]
fn importing_a_binary_stl_records_digest_units_scale_and_validation_without_rewriting_bytes() {
    use cadpad_core::mesh_ops::asset::{StlImportOptions, StlUnits, import_stl_asset};
    let bytes = repo_file("fixtures/mesh/boolean_holes.stl");
    let record = import_stl_asset(
        &bytes,
        &StlImportOptions {
            units: StlUnits::Millimetres,
            scale: 1.0,
            ..StlImportOptions::default()
        },
    )
    .unwrap();
    assert_eq!(record.digest, bytes_hash(&bytes));
    assert_eq!(record.bytes, bytes.len());
    assert_eq!(record.format, "binary");
    assert_eq!(record.units, "mm");
    assert_eq!(record.millimetres_per_coordinate(), 1.0);
    assert_eq!(record.scaled_size_mm(), [40.0, 30.0, 10.0]);
    assert!(record.validation.closed);
    assert_eq!(record.validation.triangles, 144);
    // The asset bytes are untouched: the digest is the digest as imported.
    assert_eq!(bytes_hash(&bytes), record.digest);
}

#[test]
fn mixed_solid_mesh_rules_require_mesh_output_tolerance_and_the_original_tool() {
    use cadpad_core::mesh_ops::boolean::{
        BodyKind, MAX_TESSELLATION_TOLERANCE_MM, MIN_TESSELLATION_TOLERANCE_MM,
        MIXED_OPERATIONS, MixedOperationError, MixedOperationRequest, OutputRepresentation,
        tessellation_tolerance, validate_mixed_operation,
    };
    let operations: Vec<&str> = MIXED_OPERATIONS
        .iter()
        .map(|rule| rule.operation)
        .collect();
    assert_eq!(
        operations,
        [
            "cut_mesh_with_solid",
            "union_mesh_with_solid",
            "intersect_mesh_with_solid"
        ]
    );
    for rule in MIXED_OPERATIONS {
        assert_eq!(rule.operands, &[BodyKind::Mesh, BodyKind::Solid][..]);
        assert_eq!(rule.output, OutputRepresentation::Mesh);
        let tolerance = rule
            .tessellation_tolerance_mm
            .expect("mixed operations state a tessellation tolerance");
        assert!(
            (MIN_TESSELLATION_TOLERANCE_MM..=MAX_TESSELLATION_TOLERANCE_MM).contains(&tolerance),
            "{tolerance}"
        );
        assert!(!rule.notes.is_empty());
        let request = MixedOperationRequest {
            operation: rule.operation.to_owned(),
            solid: Some("part:tool".into()),
            mesh: Some("part:mesh".into()),
            output: Some(OutputRepresentation::Mesh),
            tessellation_tolerance_mm: Some(tolerance),
            keeps_original_tool: true,
        };
        assert_eq!(
            validate_mixed_operation(&request).unwrap().operation,
            rule.operation
        );
        assert_eq!(tessellation_tolerance(&request).unwrap(), tolerance);

        // A mesh operand can never become a B-rep or claim editable STEP faces.
        let brep = MixedOperationRequest {
            output: Some(OutputRepresentation::Brep),
            ..request.clone()
        };
        let error = validate_mixed_operation(&brep).unwrap_err();
        assert!(matches!(error, MixedOperationError::MeshAsBrep { .. }));
        assert!(error.to_string().contains("editable faces"), "{error}");
        // The original B-rep tool stays in the document.
        let replaced = MixedOperationRequest {
            keeps_original_tool: false,
            ..request.clone()
        };
        assert_eq!(
            validate_mixed_operation(&replaced).unwrap_err(),
            MixedOperationError::OriginalToolNotPreserved {
                operation: rule.operation.to_owned()
            }
        );
        // The tessellation tolerance is explicit and bounded.
        let missing = MixedOperationRequest {
            tessellation_tolerance_mm: None,
            ..request.clone()
        };
        assert_eq!(
            validate_mixed_operation(&missing).unwrap_err(),
            MixedOperationError::MissingTessellationTolerance {
                operation: rule.operation.to_owned()
            }
        );
        for bad in [
            0.0,
            MIN_TESSELLATION_TOLERANCE_MM * 0.5,
            MAX_TESSELLATION_TOLERANCE_MM * 2.0,
            f64::NAN,
        ] {
            let out_of_range = MixedOperationRequest {
                tessellation_tolerance_mm: Some(bad),
                ..request.clone()
            };
            assert_eq!(
                validate_mixed_operation(&out_of_range).unwrap_err(),
                MixedOperationError::MissingTessellationTolerance {
                    operation: rule.operation.to_owned()
                }
            );
        }
        // Both operands and the output must be named.
        let not_mixed = MixedOperationRequest {
            mesh: None,
            ..request.clone()
        };
        assert_eq!(
            validate_mixed_operation(&not_mixed).unwrap_err(),
            MixedOperationError::NotMixed {
                operation: rule.operation.to_owned()
            }
        );
        let output_missing = MixedOperationRequest {
            output: None,
            ..request.clone()
        };
        assert_eq!(
            validate_mixed_operation(&output_missing).unwrap_err(),
            MixedOperationError::MissingOutput {
                operation: rule.operation.to_owned()
            }
        );
    }
    let unknown = MixedOperationRequest {
        operation: "mesh_boolean".into(),
        solid: Some("part:tool".into()),
        mesh: Some("part:mesh".into()),
        output: Some(OutputRepresentation::Mesh),
        tessellation_tolerance_mm: Some(0.01),
        keeps_original_tool: true,
    };
    assert_eq!(
        validate_mixed_operation(&unknown).unwrap_err(),
        MixedOperationError::UnknownOperation {
            operation: "mesh_boolean".into()
        }
    );
}

#[test]
fn recorded_operations_map_to_native_feature_regions_for_planes_edges_and_extensions() {
    use cadpad_core::mesh_ops::features::{
        MeshFeatureKind, MeshPick, MeshRegionSignature, RegionRole, features_of_steps,
        regions_with_picks, valid_alias,
    };
    let signature = MeshRegionSignature {
        area_mm2: 64.0,
        center_mm: [10.0, 10.0, 8.0],
        normal: [0.0, 0.0, 1.0],
        bounds_min_mm: [8.0, 8.0, 8.0],
        bounds_max_mm: [12.0, 12.0, 8.0],
    };
    let operations = json!([
        {"kind": "continue_plane", "plane_point": [0.0, 0.0, 8.0],
            "plane_normal": [0.0, 0.0, 1.0]},
        {"kind": "extend_face", "face_point": [10.0, 10.0, 8.0],
            "face_normal": [0.0, 0.0, 1.0],
            "stop": {"to": "face", "point": [20.0, 0.0, 0.0], "normal": [1.0, 0.0, 0.0]},
            "level_with": {"to": "edge", "start": [5.0, 0.0, 8.0],
                "end": [5.0, 10.0, 8.0]}},
        {"kind": "move_edge", "edge_start": [0.0, 0.0, 8.0],
            "edge_end": [0.0, 10.0, 8.0],
            "target": {"to": "plane", "point": [1.0, 0.0, 8.0], "normal": [1.0, 0.0, 0.0]}}
    ]);
    let picks = [
        None,
        Some(MeshPick {
            alias: "face:7".into(),
            signature: Some(signature.clone()),
        }),
        Some(MeshPick {
            alias: "edge:9".into(),
            signature: None,
        }),
    ];
    let regions = regions_with_picks(&operations, &picks);
    assert_eq!(regions.len(), 6, "{regions:?}");
    assert_eq!(regions[0].role, RegionRole::Plane);
    assert_eq!(regions[0].point_mm, [0.0, 0.0, 8.0]);
    assert!(regions[0].alias.is_none());
    assert_eq!(regions[1].role, RegionRole::Face);
    assert_eq!(regions[1].alias.as_deref(), Some("face:7"));
    assert_eq!(regions[1].signature.as_ref(), Some(&signature));
    assert_eq!(regions[2].role, RegionRole::Stop);
    assert_eq!(regions[2].point_mm, [20.0, 0.0, 0.0]);
    assert_eq!(regions[3].role, RegionRole::LevelWith);
    assert_eq!(regions[3].point_mm, [5.0, 0.0, 8.0]);
    assert_eq!(regions[4].role, RegionRole::Edge);
    assert_eq!(regions[4].alias.as_deref(), Some("edge:9"));
    assert_eq!(regions[4].point_mm, [0.0, 0.0, 8.0]);
    assert!(regions[4].signature.is_none());
    assert_eq!(regions[5].role, RegionRole::Stop);
    assert_eq!(regions[5].point_mm, [1.0, 0.0, 8.0]);

    // Each step reads back as its native feature kind, and an extension maps
    // its face, stop and level regions even when nothing was persisted yet.
    let steps = json!([
        {"kind": "mesh_edit", "operations": [operations[0].clone()]},
        {"kind": "mesh_edit", "operations": [operations[1].clone()]},
        {"kind": "mesh_edit", "operations": [operations[2].clone()]}
    ]);
    let features = features_of_steps(&steps);
    assert_eq!(features.len(), 3);
    assert_eq!(features[0].kind, MeshFeatureKind::ContinuePlane);
    assert_eq!(features[0].regions.len(), 1);
    assert_eq!(features[1].kind, MeshFeatureKind::ExtendFace);
    assert_eq!(features[1].regions.len(), 3, "{:?}", features[1].regions);
    assert_eq!(features[2].kind, MeshFeatureKind::MoveEdge);
    assert_eq!(features[2].regions.len(), 2);

    // A persisted face alias and signature win over the derived operation.
    let persisted = json!({
        "kind": "mesh_edit",
        "operations": [operations[1].clone()],
        "regions": [
            serde_json::to_value(&regions[1]).unwrap(),
            serde_json::to_value(&regions[2]).unwrap(),
            serde_json::to_value(&regions[3]).unwrap()
        ]
    });
    let feature = cadpad_core::mesh_ops::features::feature_of_step(0, &persisted);
    assert_eq!(feature.regions.len(), 3);
    assert_eq!(feature.regions[0].alias.as_deref(), Some("face:7"));
    assert_eq!(feature.regions[0].signature.as_ref(), Some(&signature));

    assert!(valid_alias("face:0"));
    assert!(valid_alias("edge:12"));
    assert!(!valid_alias("part:0"));
    assert!(!valid_alias("face:"));
    assert!(!valid_alias("face:x"));
}

#[tokio::test]
async fn a_local_edge_edit_persists_its_edge_alias_in_step_history() {
    use crate::mesh_selection_edits::{build_and_check, find_edge};
    use cadpad_core::mesh_ops::features::{MeshFeatureKind, RegionRole, features_of_steps};
    let profile = [[0.0, 0.0], [20.0, 0.0], [20.0, 8.0], [0.0, 8.0]];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let edge = find_edge(&opened, |a, b| {
        let on_edge = |point: [f64; 3]| {
            (point[0] - 20.0).abs() < 1e-3 && (point[2] - 8.0).abs() < 1e-3
        };
        on_edge(a) && on_edge(b)
    })
    .await;
    let alias = edge["entity_id"].as_str().unwrap().to_owned();
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "move_mesh_edge",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                "edge": edge, "offset_mm": [0.0, 0.0, 0.5]}),
        )
        .await
        .unwrap();
    assert_eq!(staged["operation"]["kind"], "move_edge");
    let revision = build_and_check(&opened, &staged).await;
    opened
        .core
        .save_project_folder(&opened.tab, &revision, None)
        .await
        .unwrap();
    let (_, record) = saved_record(&project_root(&opened));
    let steps = record["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1);
    let regions = steps[0]["regions"]
        .as_array()
        .expect("the edge step persists its region");
    assert_eq!(regions.len(), 1);
    assert_eq!(regions[0]["role"], "edge");
    assert_eq!(regions[0]["alias"], json!(alias));
    assert!(
        regions[0].get("signature").is_none(),
        "an edge pick has no face surface signature"
    );
    let point: [f64; 3] = std::array::from_fn(|axis| regions[0]["point_mm"][axis].as_f64().unwrap());
    assert!(
        (point[0] - 20.0).abs() < 1e-3 && (point[2] - 8.0).abs() < 1e-3,
        "{point:?}"
    );
    assert!(
        point[1].abs() < 1e-3 || (point[1] - 10.0).abs() < 1e-3,
        "{point:?}"
    );
    let features = features_of_steps(&record["steps"]);
    assert_eq!(features.len(), 1);
    assert_eq!(features[0].kind, MeshFeatureKind::MoveEdge);
    assert_eq!(features[0].regions.len(), 1);
    assert_eq!(features[0].regions[0].role, RegionRole::Edge);
    assert_eq!(features[0].regions[0].alias.as_deref(), Some(alias.as_str()));
}

/// Export STL with an explicit scale (I08): dimensions scale with the copy,
/// both copies stay closed, vertices outside the edited region match the
/// source exactly and the source file and edit record keep their digest.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[tokio::test]
async fn export_stl_with_scale_keeps_unedited_geometry_and_source_digest() {
    use cadpad_core::mesh_ops::asset::validate_stl;
    let opened = open(cube()).await;
    let root = project_root(&opened);
    let source = root.join("part.stl");
    let original = std::fs::read(&source).unwrap();
    let source_digest = bytes_hash(&original);
    let revision = cut(&opened, &opened.base, 8.0).await;
    opened
        .core
        .save_project_folder(&opened.tab, &revision, None)
        .await
        .unwrap();
    let exported = opened
        .core
        .dispatch(
            &actor(),
            "export_stl",
            json!({"workspace_id": opened.tab, "revision": revision,
                "outputs": [{"path": "plain.stl"}, {"path": "scaled.stl", "scale": 2.5}]}),
        )
        .await
        .unwrap();
    assert_eq!(exported["files"][0]["result"]["status"], "saved", "{exported}");
    assert_eq!(exported["files"][1]["result"]["status"], "saved", "{exported}");
    let plain = std::fs::read(root.join("plain.stl")).unwrap();
    let scaled = std::fs::read(root.join("scaled.stl")).unwrap();
    let plain_report = validate_stl(&plain).unwrap();
    let scaled_report = validate_stl(&scaled).unwrap();
    for report in [&plain_report, &scaled_report] {
        assert_eq!(report.format, "binary");
        assert!(report.closed, "{report:?}");
        assert_eq!(report.open_boundary_edges, 0);
        assert_eq!(report.non_manifold_edges, 0);
        assert_eq!(report.degenerate_triangles, 0);
    }
    assert_eq!(plain_report.size_mm(), [10.0, 10.0, 8.0]);
    assert_eq!(scaled_report.size_mm(), [25.0, 25.0, 20.0]);

    // Outside the edited top (z < 8) every exported vertex is a source corner:
    // the largest deviation there is zero.
    let source_corners = stl_corners(&original);
    let mut max_deviation = 0.0_f64;
    for point in stl_corners(&plain) {
        if point[2] < 7.999 {
            let distance = source_corners
                .iter()
                .map(|corner| {
                    (0..3)
                        .map(|axis| (point[axis] - corner[axis]).powi(2))
                        .sum::<f64>()
                        .sqrt()
                })
                .fold(f64::INFINITY, f64::min);
            max_deviation = max_deviation.max(distance);
        }
    }
    assert!(
        max_deviation < 1e-5,
        "the untouched region moved {max_deviation} mm"
    );

    // The scaled copy is the plain copy with every coordinate multiplied by 2.5.
    let expected: Vec<[f32; 9]> = binary_triangle_coordinates(&plain)
        .into_iter()
        .map(|triangle| triangle.map(|coordinate| coordinate * 2.5))
        .collect();
    assert_eq!(binary_triangle_coordinates(&scaled), expected);

    // The source bytes and the edit record's source digest did not change.
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let (_, record) = saved_record(&root);
    assert_eq!(record["source_digest"], json!(source_digest));
    assert_eq!(record["steps"].as_array().unwrap().len(), 1);
}
