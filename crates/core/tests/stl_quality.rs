use cadpad_core::{Core, JobState, tools::ToolContext, worker::WorkerConfig};
use serde_json::json;
use std::time::Duration;

async fn finished(core: &Core, workspace: &str, job: cadpad_core::Job) -> cadpad_core::Job {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let job = core.get_job(workspace, &job.id).await.unwrap();
            if !matches!(job.state, JobState::Queued | JobState::Running) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

/// The vertex triples of a binary STL, sorted, for comparing two copies.
fn stl_triangles(bytes: &[u8]) -> Vec<[f32; 9]> {
    let mut triangles: Vec<[f32; 9]> = bytes[84..]
        .chunks_exact(50)
        .map(|facet| {
            std::array::from_fn(|slot| {
                let at = 12 + slot * 4;
                f32::from_le_bytes(facet[at..at + 4].try_into().unwrap())
            })
        })
        .collect();
    triangles.sort_by(|a, b| a.partial_cmp(b).unwrap());
    triangles
}

/// Export STL with an explicit scale (plan I08). The scaled copy is the mesh's
/// own geometry times the scale and nothing else, the source file and the
/// edited mesh digest do not change, and undo, redo and a cold reopen replay to
/// the same bytes.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[tokio::test]
async fn export_stl_scales_the_copy_and_leaves_the_edited_source_unchanged() {
    use cadpad_core::mesh_ops::asset::validate_stl;
    use cadpad_core::portable::bytes_hash;
    // A watertight 20 mm ASCII cube: the export path has to write binary.
    let fixture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/procedural/closed_cube.stl");
    let bytes = std::fs::read(&fixture)
        .unwrap_or_else(|_| panic!("missing fixture {}", fixture.display()));
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("part.stl"), &bytes).unwrap();
    cadpad_core::portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temporary.path().join("app"),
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
    let base = model.resulting_revision.unwrap();
    let actor = ToolContext {
        actor: "stl-export".into(),
    };
    let instance = core.get_project(&tab).await.unwrap()["model"]["parts"][0]["instance_id"]
        .clone();
    let staged = core
        .dispatch(
            &actor,
            "stage_mesh_edit",
            json!({"workspace_id": tab, "expected_base_revision": base, "instance_id": instance,
                "operations": [{"kind": "continue_plane", "direction": "remove",
                    "plane_point": [0.0, 0.0, 8.0], "plane_normal": [0.0, 0.0, 1.0],
                    "boundary": [[-1.0, -1.0, 8.0], [21.0, -1.0, 8.0],
                                 [21.0, 21.0, 8.0], [-1.0, 21.0, 8.0]]}]}),
        )
        .await
        .unwrap();
    let job = core
        .build(&tab, &base, staged["draft_id"].as_str().unwrap(), "stl-export")
        .await
        .unwrap();
    let job = finished(&core, &tab, job).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let revision = job.resulting_revision.unwrap();
    core.save_project_folder(&tab, &revision, None)
        .await
        .unwrap();

    let exported = core
        .dispatch(
            &actor,
            "export_stl",
            json!({"workspace_id": tab, "revision": revision,
                "outputs": [{"path": "plain.stl"},
                            {"path": "scaled.stl", "scale": 2.0}]}),
        )
        .await
        .unwrap();
    assert_eq!(exported["files"][0]["result"]["status"], "saved", "{exported}");
    assert_eq!(exported["files"][1]["result"]["status"], "saved", "{exported}");
    let plain = std::fs::read(root.join("plain.stl")).unwrap();
    let scaled = std::fs::read(root.join("scaled.stl")).unwrap();

    // Both copies are closed binary STL, and the scaled one is the plain copy's
    // own vertices doubled: nothing outside the scaled coordinates moves.
    for copy in [&plain, &scaled] {
        let report = validate_stl(copy).unwrap();
        assert_eq!(report.format, "binary");
        assert!(report.closed, "{report:?}");
        assert_eq!(report.open_boundary_edges, 0);
        assert_eq!(report.non_manifold_edges, 0);
    }
    let plain_report = validate_stl(&plain).unwrap();
    let scaled_report = validate_stl(&scaled).unwrap();
    assert_eq!(plain_report.max_mm, [20.0, 20.0, 8.0]);
    assert_eq!(scaled_report.max_mm, [40.0, 40.0, 16.0]);
    assert_eq!(
        scaled_report.size_mm(),
        plain_report.size_mm().map(|extent| extent * 2.0)
    );
    // Scaling by a positive number keeps the sorted order of the triangles.
    let doubled: Vec<[f32; 9]> = stl_triangles(&plain)
        .iter()
        .map(|triangle| triangle.map(|coordinate| coordinate * 2.0))
        .collect();
    assert_eq!(stl_triangles(&scaled), doubled);
    // The reply names the bytes and the digest of the file it wrote.
    assert_eq!(
        exported["files"][1]["result"]["sha256"],
        json!(bytes_hash(&scaled))
    );
    assert_eq!(
        exported["files"][1]["result"]["bytes"],
        json!(scaled.len())
    );
    assert_eq!(
        exported["files"][0]["result"]["sha256"],
        json!(bytes_hash(&plain))
    );

    // The source file and the edited mesh digest did not change.
    assert_eq!(std::fs::read(root.join("part.stl")).unwrap(), bytes);
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join(".cadpad/project.json")).unwrap(),
    )
    .unwrap();
    let record = manifest["mesh_edits"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap();
    assert_eq!(record["source_digest"], json!(bytes_hash(&bytes)));
    assert_eq!(
        record["mesh_digest"],
        json!(bytes_hash(&plain)),
        "the plain copy is the edited mesh byte for byte"
    );
    assert_eq!(
        record["steps"].as_array().unwrap().len(),
        1,
        "exporting adds no edit step"
    );

    // A scale that is not a positive finite number is refused for the request.
    for bad in [0.0, -2.0] {
        let error = core
            .dispatch(
                &actor,
                "export_stl",
                json!({"workspace_id": tab, "revision": revision,
                    "outputs": [{"path": "bad.stl", "scale": bad}]}),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "INVALID_REQUEST", "{error}");
    }
    assert!(!root.join("bad.stl").exists());
    // A scale that pushes a coordinate out of float32 fails that file alone.
    let overflow = core
        .dispatch(
            &actor,
            "export_stl",
            json!({"workspace_id": tab, "revision": revision,
                "outputs": [{"path": "overflow.stl", "scale": 1e38}]}),
        )
        .await
        .unwrap();
    assert_eq!(
        overflow["files"][0]["result"]["status"], "failed",
        "{overflow}"
    );
    assert_eq!(overflow["files"][0]["result"]["code"], "INVALID_GEOMETRY");
    assert!(!root.join("overflow.stl").exists());

    // Undo takes the edit back, redo returns it, and a cold reopen replays the
    // saved edit to the same mesh and the same scaled export.
    let undo = core.undo(&tab, &revision, "user").await.unwrap();
    let undo = finished(&core, &tab, undo).await;
    assert_eq!(undo.state, JobState::Succeeded, "{:?}", undo.diagnostics);
    let undone = undo.resulting_revision.unwrap();
    assert_eq!(
        core.get_project(&tab).await.unwrap()["model"]["parts"][0]["bounds"]["size"][2],
        20.0
    );
    let redo = core.redo(&tab, &undone, "user").await.unwrap();
    let redo = finished(&core, &tab, redo).await;
    assert_eq!(redo.state, JobState::Succeeded, "{:?}", redo.diagnostics);
    assert_eq!(
        core.get_project(&tab).await.unwrap()["model"]["parts"][0]["bounds"]["size"][2],
        8.0
    );
    let cold = Core::open(
        temporary.path().join("cold-app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let cold_project = cold.open_project(root.clone(), "user").await.unwrap();
    let (cold_tab, cold_model) = cold
        .open_project_model(
            &cold_project.workspace_id,
            &cold_project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    let cold_revision = cold_model.resulting_revision.unwrap();
    assert_eq!(
        cold.get_project(&cold_tab).await.unwrap()["model"]["parts"][0]["bounds"]["size"][2],
        8.0,
        "the reopen replays the saved edit"
    );
    let again = cold
        .dispatch(
            &actor,
            "export_stl",
            json!({"workspace_id": cold_tab, "revision": cold_revision,
                "outputs": [{"path": "scaled_again.stl", "scale": 2.0}]}),
        )
        .await
        .unwrap();
    assert_eq!(again["files"][0]["result"]["status"], "saved", "{again}");
    assert_eq!(
        std::fs::read(root.join("scaled_again.stl")).unwrap(),
        scaled,
        "the cold replay exports the same scaled bytes"
    );
}
