//! The mesh edit step log, canonical triangle order, per-step deltas and
//! pruning of the full copies under `.cadpad/mesh-edits/`.
use crate::mesh_selection_edits::{Opened, actor, extruded_stl, open};
use cadpad_core::portable::bytes_hash;
use cadpad_core::{Core, JobState, mesh_canonical, mesh_delta, portable, worker::WorkerConfig};
use serde_json::{Value, json};
use std::collections::BTreeSet;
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
    assert!(canonical[84..].chunks_exact(50).all(|facet| facet[48..] == [0, 0]));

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
        .build(&opened.tab, base, staged["draft_id"].as_str().unwrap(), "user")
        .await
        .unwrap();
    let job = finished(&opened.core, &opened.tab, &job.id).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    job.resulting_revision.unwrap()
}

fn cube() -> String {
    extruded_stl(&[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]], 0.0, 10.0)
}

fn project_root(opened: &Opened) -> PathBuf {
    opened._temp.path().join("project")
}

/// The one edit record of the saved manifest, with its asset key.
fn saved_record(root: &Path) -> (String, Value) {
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(root.join(".cadpad/project.json")).unwrap()).unwrap();
    let (key, record) = manifest["mesh_edits"].as_object().unwrap().iter().next().unwrap();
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
    assert_eq!(steps.last().unwrap()["output_digest"], record["mesh_digest"]);
    assert_eq!(steps.last().unwrap()["operations"], record["operations"]);
}

#[tokio::test]
async fn edits_append_steps_and_saves_prune_to_verified_deltas() {
    let opened = open(cube()).await;
    let root = project_root(&opened);
    let original = std::fs::read(root.join("part.stl")).unwrap();

    let first = cut(&opened, &opened.base, 8.0).await;
    opened.core.save_project_folder(&opened.tab, &first, None).await.unwrap();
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
    opened.core.save_project_folder(&opened.tab, &second, None).await.unwrap();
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
    opened.core.save_project_folder(&opened.tab, &second, None).await.unwrap();
    assert_eq!(
        stored_meshes(&root),
        BTreeSet::from([mesh_two.clone(), garbage_digest, source_digest]),
        "the verified legacy copy is replaced by a delta; the unverifiable file stays"
    );
    let snapshot = std::fs::read(
        root.join(format!(".cadpad/mesh-edits/deltas/legacy-{legacy_digest}.delta")),
    )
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
    opened.core.save_project_folder(&opened.tab, &third, None).await.unwrap();
    let (_, record) = saved_record(&root);
    let steps = record["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[2]["kind"], "transform_mesh");
    assert_eq!(steps[2]["operations"][0]["translate"], json!([1.0, 0.0, 0.0]));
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
    opened.core.save_project_folder(&opened.tab, &first, None).await.unwrap();

    // Rewrite the manifest as an older version wrote it: no step log.
    let manifest_path = root.join(".cadpad/project.json");
    let mut manifest: Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let key = manifest["mesh_edits"].as_object().unwrap().keys().next().unwrap().clone();
    manifest["mesh_edits"][&key].as_object_mut().unwrap().remove("steps");
    std::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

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
    core.save_project_folder(&tab, &revision, None).await.unwrap();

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
    opened.core.save_project_folder(&opened.tab, &second, None).await.unwrap();

    let manifest_path = root.join(".cadpad/project.json");
    let mut manifest: Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let key = manifest["mesh_edits"].as_object().unwrap().keys().next().unwrap().clone();
    manifest["mesh_edits"][&key]["steps"][1]["input_digest"] = json!("0".repeat(64));
    std::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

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
    core.save_project_folder(&tab, &revision, None).await.unwrap();
    let (_, record) = saved_record(&root);
    assert_eq!(record["steps"].as_array().unwrap().len(), 1);
    assert_eq!(record["steps"][0]["kind"], "legacy");
    assert_chain(&record);
}
