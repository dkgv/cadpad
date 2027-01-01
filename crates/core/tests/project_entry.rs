use cadpad_core::{Core, Job, JobState, portable, worker::WorkerConfig};
use serde_json::json;
use std::{path::PathBuf, time::Duration};
async fn done(core: &Core, ws: &str, job: Job) -> Job {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let job = core.get_job(ws, &job.id).await.unwrap();
            if !matches!(job.state, JobState::Queued | JobState::Running) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn legacy_python_sources_are_listed_for_migration_beside_native_models() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("design");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("old.py"), "import cadquery as cq\n").unwrap();
    let native = cadpad_core::native::project::starter("Bracket");
    std::fs::write(root.join("bracket.cadpad"), native.to_bytes().unwrap()).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let index = core.index_project_folder(root).await.unwrap();
    let files = index["files"].as_array().unwrap();
    let legacy = files.iter().find(|file| file["path"] == "old.py").unwrap();
    assert_eq!(legacy["legacy"], true);
    assert_eq!(legacy["builders"], json!([]));
    assert!(legacy["diagnostic"].as_str().unwrap().contains("migrate"));
    let bracket = files
        .iter()
        .find(|file| file["path"] == "bracket.cadpad")
        .unwrap();
    assert_eq!(bracket["builders"][0]["id"], "$native");
}

#[tokio::test]
async fn reopening_a_folder_without_a_main_model_builds_and_lists_the_latest_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("design");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("part.stl"), "solid part\nendsolid part\n").unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let app = temp.path().join("app");
    let core = Core::open(app.clone(), WorkerConfig::bundled("unused".into()))
        .await
        .unwrap();
    let mut opened = Vec::new();
    for _ in 0..4 {
        let project = core.open_project(root.clone(), "user").await.unwrap();
        let job = core
            .build(
                &project.workspace_id,
                &project.base_revision,
                &project.draft.id,
                "user",
            )
            .await
            .unwrap();
        let job = core
            .wait_job(
                &project.workspace_id,
                &job.id,
                std::time::Duration::from_secs(30),
                "user",
            )
            .await
            .unwrap();
        assert_eq!(
            job.state,
            cadpad_core::JobState::Succeeded,
            "{:?}",
            job.diagnostics
        );
        opened.push(project.workspace_id);
    }
    // Whatever their ids, the workspace changed last stands for the folder.
    for (age, id) in opened.iter().rev().chain(&opened).enumerate() {
        let record = app.join("workspaces").join(id).join("workspace.json");
        let time = std::time::SystemTime::now() + std::time::Duration::from_secs(60 + age as u64);
        std::fs::File::options()
            .write(true)
            .open(record)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let listed = core.workspace_summaries().await;
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["workspace_id"], id.as_str());
    }
}

#[tokio::test]
async fn legacy_python_entries_are_never_built() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("design");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("old.py"), "import cadquery as cq\n").unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root, "user").await.unwrap();
    let error = core
        .work_on_project_builder(
            &project.workspace_id,
            &project.base_revision,
            "old.py",
            "main",
            "user",
        )
        .await
        .unwrap_err();
    assert_eq!(error.code(), "LEGACY_PYTHON_MODEL");
}

#[tokio::test]
async fn bounded_stl_cut_stages_applies_and_reopens_without_overwriting_source() {
    check_bounded_stl_cut("part.stl").await;
}

#[tokio::test]
async fn bounded_stl_cut_preserves_the_original_under_the_assets_directory() {
    check_bounded_stl_cut("assets/part.stl").await;
}

async fn check_bounded_stl_cut(entry: &str) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(root.join(entry).parent().unwrap()).unwrap();
    let vertices = [
        [0, 0, 0],
        [2, 0, 0],
        [2, 2, 0],
        [0, 2, 0],
        [0, 0, 2],
        [2, 0, 2],
        [2, 2, 2],
        [0, 2, 2],
    ];
    let faces = [
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [1, 2, 6],
        [1, 6, 5],
        [2, 3, 7],
        [2, 7, 6],
        [3, 0, 4],
        [3, 4, 7],
    ];
    let mut stl = String::from("solid box\n");
    for face in faces {
        stl.push_str("facet normal 0 0 0\nouter loop\n");
        for [x, y, z] in face.map(|index| vertices[index]) {
            stl.push_str(&format!("vertex {x} {y} {z}\n"));
        }
        stl.push_str("endloop\nendfacet\n");
    }
    stl.push_str("endsolid box\n");
    std::fs::write(root.join(entry), &stl).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let worker = || WorkerConfig::bundled("unused".into());
    let core = Core::open(temp.path().join("app"), worker()).await.unwrap();
    let project = core.open_project(root.clone(), "user").await.unwrap();
    let (tab, opened) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            entry,
            "$file",
            "user",
        )
        .await
        .unwrap();
    let base = opened.resulting_revision.unwrap();
    assert!(
        !root.join("model.cadpad").exists(),
        "opening a CAD file adds no model beside it"
    );
    let model = core.get_project(&tab).await.unwrap();
    let instance = &model["model"]["parts"][0]["instance_id"];
    let actor = cadpad_core::tools::ToolContext {
        actor: "user".into(),
    };
    let stage = core
        .dispatch(
            &actor,
            "stage_mesh_edit",
            serde_json::json!({
                "workspace_id": tab, "expected_base_revision": base, "instance_id": instance,
                "operations": [{"kind":"continue_plane", "direction":"remove",
                    "plane_point":[0.,0.,1.], "plane_normal":[0.,0.,1.],
                    "boundary":[[-1.,-1.,1.],[3.,-1.,1.],[3.,3.,1.],[-1.,3.,1.]]}]
            }),
        )
        .await
        .unwrap();
    assert_eq!(stage["bounds_max_mm"][2], 1.0);
    assert_eq!(core.get_project(&tab).await.unwrap()["revision"], base);
    let job = core
        .build(&tab, &base, stage["draft_id"].as_str().unwrap(), "user")
        .await
        .unwrap();
    let job = done(&core, &tab, job).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let applied = job.resulting_revision.unwrap();
    let quality = core
        .dispatch(
            &actor,
            "check_printability",
            serde_json::json!({"workspace_id": tab, "revision": applied}),
        )
        .await
        .unwrap();
    assert_eq!(quality["watertight"], true);
    core.save_project_folder(&tab, &applied, None)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(root.join(entry)).unwrap(), stl);
    assert_eq!(
        core.scan_external_changes(&tab).await.unwrap()["changed"],
        false
    );
    std::fs::write(root.join(entry), stl.replace("solid box", "solid changed")).unwrap();
    let external = core.scan_external_changes(&tab).await.unwrap();
    assert_eq!(external["changes"][entry], "modified");
    let conflict = core
        .stage_external_changes(
            &tab,
            &applied,
            external["fingerprint"].as_str().unwrap(),
            "user",
        )
        .await
        .unwrap_err();
    assert_eq!(conflict.code(), "REVISION_CONFLICT");
    std::fs::write(root.join(entry), &stl).unwrap();
    let stale = core
        .build(&tab, &base, stage["draft_id"].as_str().unwrap(), "user")
        .await
        .unwrap_err();
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    let undo = done(
        &core,
        &tab,
        core.undo(&tab, &applied, "user").await.unwrap(),
    )
    .await;
    assert_eq!(undo.state, JobState::Succeeded, "{:?}", undo.diagnostics);
    assert_eq!(
        core.get_project(&tab).await.unwrap()["model"]["parts"][0]["bounds"]["size"][2],
        2.0
    );

    let reopened = Core::open(temp.path().join("fresh-app"), worker())
        .await
        .unwrap();
    let project = reopened.open_project(root, "user").await.unwrap();
    let (tab, job) = reopened
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            entry,
            "$file",
            "user",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded);
    assert_eq!(
        reopened.get_project(&tab).await.unwrap()["model"]["parts"][0]["bounds"]["size"][2],
        1.0
    );
}

#[tokio::test]
async fn drop_to_plane_stages_and_applies_on_a_local_step() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    // Pad at z=1.2 over a floor at z=1.0, with a thin riser at x=1.
    let profile = [
        [0.0, 0.0],
        [2.0, 0.0],
        [2.0, 1.0],
        [1.0, 1.0],
        [1.0, 1.2],
        [0.0, 1.2],
    ];
    let stl = extruded_ascii_stl(&profile, 0.0, 2.0);
    let entry = "step.stl";
    std::fs::write(root.join(entry), &stl).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root.clone(), "user").await.unwrap();
    let (tab, opened) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            entry,
            "$file",
            "user",
        )
        .await
        .unwrap();
    let base = opened.resulting_revision.unwrap();
    let model = core.get_project(&tab).await.unwrap();
    let instance = &model["model"]["parts"][0]["instance_id"];
    let actor = cadpad_core::tools::ToolContext {
        actor: "user".into(),
    };
    let stage = core
        .dispatch(
            &actor,
            "stage_mesh_edit",
            json!({
                "workspace_id": tab,
                "expected_base_revision": base,
                "instance_id": instance,
                "operations": [{
                    "kind": "drop_to_plane",
                    "plane_point": [1.5, 1.0, 1.0],
                    "plane_normal": [0.0, 0.0, 1.0],
                    "region_point": [0.5, 1.0, 1.1]
                }]
            }),
        )
        .await
        .unwrap();
    assert_eq!(stage["bounds_max_mm"][2], 1.0);
    let job = done(
        &core,
        &tab,
        core.build(&tab, &base, stage["draft_id"].as_str().unwrap(), "user")
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let applied = job.resulting_revision.unwrap();
    assert_eq!(
        core.get_project(&tab).await.unwrap()["model"]["parts"][0]["bounds"]["size"][2],
        1.0
    );
    core.save_project_folder(&tab, &applied, None)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(root.join(entry)).unwrap(), stl);
}

#[tokio::test]
async fn continue_cylinder_stages_and_applies_on_a_shelf() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let junction_x = 1.2 - (1.0_f64 - 0.7 * 0.7).sqrt();
    let mid_x = 1.2 - (0.5_f64).sqrt() * 0.5;
    let mid_z = 1.0 - (0.5_f64).sqrt() * 0.5;
    let profile = [
        [0.0, 0.3],
        [junction_x, 0.3],
        [mid_x, mid_z],
        [1.2, 0.0],
        [2.5, 0.0],
        [2.5, 2.0],
        [0.0, 2.0],
    ];
    let stl = extruded_ascii_stl(&profile, 0.0, 2.0);
    let entry = "shelf.stl";
    std::fs::write(root.join(entry), &stl).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root.clone(), "user").await.unwrap();
    let (tab, opened) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            entry,
            "$file",
            "user",
        )
        .await
        .unwrap();
    let base = opened.resulting_revision.unwrap();
    let model = core.get_project(&tab).await.unwrap();
    let instance = &model["model"]["parts"][0]["instance_id"];
    let actor = cadpad_core::tools::ToolContext {
        actor: "user".into(),
    };
    let stage = core
        .dispatch(
            &actor,
            "stage_mesh_edit",
            json!({
                "workspace_id": tab,
                "expected_base_revision": base,
                "instance_id": instance,
                "operations": [{
                    "kind": "continue_cylinder",
                    "axis_point": [1.2, 0.0, 1.0],
                    "axis_direction": [0.0, 1.0, 0.0],
                    "radius_mm": 1.0,
                    "region_point": [(0.0 + junction_x) / 2.0, 1.0, 0.3],
                    "region_normal": [0.0, 0.0, 1.0]
                }]
            }),
        )
        .await
        .unwrap();
    assert!(stage["draft_id"].as_str().unwrap().len() > 8);
    let job = done(
        &core,
        &tab,
        core.build(&tab, &base, stage["draft_id"].as_str().unwrap(), "user")
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
}

#[tokio::test]
async fn replace_mesh_original_writes_the_source_and_undo_restores_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let profile = [
        [0.0, 0.0],
        [2.0, 0.0],
        [2.0, 1.0],
        [1.0, 1.0],
        [1.0, 1.2],
        [0.0, 1.2],
    ];
    let stl = extruded_ascii_stl(&profile, 0.0, 2.0);
    let entry = "step.stl";
    std::fs::write(root.join(entry), &stl).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root.clone(), "user").await.unwrap();
    let (tab, opened) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            entry,
            "$file",
            "user",
        )
        .await
        .unwrap();
    let base = opened.resulting_revision.unwrap();
    let model = core.get_project(&tab).await.unwrap();
    let instance = &model["model"]["parts"][0]["instance_id"];
    let actor = cadpad_core::tools::ToolContext {
        actor: "user".into(),
    };
    let stage = core
        .dispatch(
            &actor,
            "stage_mesh_edit",
            json!({
                "workspace_id": tab,
                "expected_base_revision": base,
                "instance_id": instance,
                "operations": [{
                    "kind": "drop_to_plane",
                    "plane_point": [1.5, 1.0, 1.0],
                    "plane_normal": [0.0, 0.0, 1.0],
                    "region_point": [0.5, 1.0, 1.1]
                }]
            }),
        )
        .await
        .unwrap();
    let edited = done(
        &core,
        &tab,
        core.build(&tab, &base, stage["draft_id"].as_str().unwrap(), "user")
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        edited.state,
        JobState::Succeeded,
        "{:?}",
        edited.diagnostics
    );
    let edited_revision = edited.resulting_revision.unwrap();
    assert_eq!(std::fs::read_to_string(root.join(entry)).unwrap(), stl);

    std::fs::write(root.join(entry), b"solid changed\nendsolid\n").unwrap();
    let stale = core
        .dispatch(
            &actor,
            "replace_mesh_original",
            json!({
                "workspace_id": tab,
                "expected_base_revision": edited_revision,
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    std::fs::write(root.join(entry), &stl).unwrap();

    let replaced = core
        .dispatch(
            &actor,
            "replace_mesh_original",
            json!({
                "workspace_id": tab,
                "expected_base_revision": edited_revision,
            }),
        )
        .await
        .unwrap();
    let replaced_job = done(
        &core,
        &tab,
        core.get_job(&tab, replaced["job_id"].as_str().unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        replaced_job.state,
        JobState::Succeeded,
        "{:?}",
        replaced_job.diagnostics
    );
    let after = std::fs::read(root.join(entry)).unwrap();
    assert_ne!(after, stl.as_bytes());
    assert_eq!(
        portable::bytes_hash(&after),
        replaced["source_sha256"].as_str().unwrap()
    );
    assert_eq!(
        core.scan_external_changes(&tab).await.unwrap()["changed"],
        false
    );

    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    {
        let copy = "edited-copy.stl";
        let export = core
            .dispatch(
                &actor,
                "export_stl",
                json!({
                    "workspace_id": tab,
                    "revision": replaced_job.resulting_revision.as_ref().unwrap(),
                    "outputs": [{"path": copy}]
                }),
            )
            .await
            .unwrap();
        assert_eq!(export["files"][0]["result"]["status"], "saved");
        assert_eq!(std::fs::read(root.join(copy)).unwrap(), after);
        assert_eq!(
            portable::bytes_hash(&std::fs::read(root.join(entry)).unwrap()),
            replaced["source_sha256"].as_str().unwrap()
        );
    }

    let already = core
        .dispatch(
            &actor,
            "replace_mesh_original",
            json!({
                "workspace_id": tab,
                "expected_base_revision": replaced_job.resulting_revision.as_ref().unwrap(),
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(already.code(), "UNSUPPORTED_OPERATION");

    let undo = done(
        &core,
        &tab,
        core.undo(
            &tab,
            replaced_job.resulting_revision.as_ref().unwrap(),
            "user",
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(undo.state, JobState::Succeeded, "{:?}", undo.diagnostics);
    // Undo of Replace Original restores the prior source bytes on disk while the
    // open revision keeps the edited overlay.
    assert_eq!(std::fs::read(root.join(entry)).unwrap(), stl.as_bytes());
    assert_eq!(
        core.get_project(&tab).await.unwrap()["model"]["parts"][0]["bounds"]["size"][2],
        1.0
    );
}

#[tokio::test]
async fn unsupported_mesh_edit_returns_a_terminal_code() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let stl = extruded_ascii_stl(&[[0.0, 0.0], [1.0, 0.0], [1.0, 5.0], [0.0, 5.0]], 0.0, 1.0);
    let entry = "tall.stl";
    std::fs::write(root.join(entry), &stl).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root, "user").await.unwrap();
    let (tab, opened) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            entry,
            "$file",
            "user",
        )
        .await
        .unwrap();
    let base = opened.resulting_revision.unwrap();
    let model = core.get_project(&tab).await.unwrap();
    let instance = &model["model"]["parts"][0]["instance_id"];
    let actor = cadpad_core::tools::ToolContext {
        actor: "user".into(),
    };
    let error = core
        .dispatch(
            &actor,
            "stage_mesh_edit",
            json!({
                "workspace_id": tab,
                "expected_base_revision": base,
                "instance_id": instance,
                "operations": [{
                    "kind": "drop_to_plane",
                    "plane_point": [0.5, 0.5, 0.0],
                    "plane_normal": [0.0, 0.0, 1.0],
                    "region_point": [0.5, 0.5, 5.0]
                }]
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code(), "UNSUPPORTED_EDIT");
}

fn extruded_ascii_stl(profile: &[[f64; 2]], y0: f64, y1: f64) -> String {
    let count = profile.len();
    let mut vertices = Vec::new();
    for y in [y0, y1] {
        for point in profile {
            vertices.push([point[0], y, point[1]]);
        }
    }
    let mut faces = Vec::new();
    for index in 0..count {
        let next = (index + 1) % count;
        let a = index;
        let b = next;
        let c = count + next;
        let d = count + index;
        faces.push([a, b, c]);
        faces.push([a, c, d]);
    }
    for index in 1..count - 1 {
        faces.push([0, index + 1, index]);
        faces.push([count, count + index, count + index + 1]);
    }
    let mut stl = String::from("solid part\n");
    for face in faces {
        stl.push_str("facet normal 0 0 0\nouter loop\n");
        for index in face {
            let [x, y, z] = vertices[index];
            stl.push_str(&format!("vertex {x} {y} {z}\n"));
        }
        stl.push_str("endloop\nendfacet\n");
    }
    stl.push_str("endsolid part\n");
    stl
}

#[tokio::test]
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
async fn moving_an_open_stl_retargets_that_model_tab_without_rebuilding() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("design");
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(root.join("geometry.py"), "# saved snapshot\n").unwrap();
    let mesh = "solid part\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid\n";
    std::fs::write(root.join("assets/part.stl"), mesh).unwrap();
    std::fs::write(root.join("assets/other.stl"), mesh).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root.clone(), "user").await.unwrap();
    let (parent, base) = (project.workspace_id, project.base_revision);
    let (tab, job) = core
        .open_project_model(&parent, &base, "assets/part.stl", "$file", "user")
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded);
    let (other, other_job) = core
        .open_project_model(&parent, &base, "assets/other.stl", "$file", "user")
        .await
        .unwrap();
    assert_eq!(other_job.state, JobState::Succeeded);
    let before = core.get_project(&tab).await.unwrap();
    let revision = before["revision"].clone();
    let bounds = before["model"]["parts"][0]["bounds"].clone();
    core.dispatch(
        &cadpad_core::tools::ToolContext {
            actor: "user".into(),
        },
        "move_file",
        serde_json::json!({
            "workspace_id": parent,
            "source": "assets/part.stl",
            "destination": "assets/renamed.stl"
        }),
    )
    .await
    .unwrap();
    assert!(root.join("assets/renamed.stl").is_file());
    assert!(!root.join("assets/part.stl").exists());
    let after = core.get_project(&tab).await.unwrap();
    assert_eq!(after["model_entry"]["entry"], "assets/renamed.stl");
    assert_eq!(after["model_entry"]["builder"], "$file");
    assert_eq!(after["revision"], revision);
    assert_eq!(after["model"]["parts"][0]["bounds"], bounds);
    assert!(!core.model_source_dirty(&tab).await);
    let scan = core.scan_external_changes(&tab).await.unwrap();
    assert_eq!(scan["changed"], false);
    assert_eq!(scan["model_entry"]["entry"], "assets/renamed.stl");
    assert_eq!(
        core.get_project(&other).await.unwrap()["model_entry"]["entry"],
        "assets/other.stl"
    );
    assert_eq!(core.get_project(&parent).await.unwrap()["revision"], base);
}

/// Run with CADPAD_BENCH_PROJECT and CADPAD_BENCH_ENTRY set to an existing project and STL.
#[tokio::test]
#[ignore = "explicit real-file benchmark"]
async fn benchmark_stl_open() {
    use serde_json::json;
    use std::{
        collections::BTreeMap,
        sync::{Arc, OnceLock},
        time::Instant,
    };
    use tokio::task::JoinSet;

    let root = PathBuf::from(std::env::var_os("CADPAD_BENCH_PROJECT").expect("project directory"));
    let entry = std::env::var("CADPAD_BENCH_ENTRY").expect("project-relative STL path");
    assert!(
        PathBuf::from(&entry)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("stl"))
    );
    let runs = std::env::var("CADPAD_BENCH_RUNS").map_or(5, |value| value.parse().unwrap());
    assert!(runs > 0);

    let mut samples = BTreeMap::<_, Vec<(f64, f64)>>::new();
    for run in 1..=runs {
        let temp = tempfile::tempdir().unwrap();
        let core = Core::open(
            temp.path().join("app"),
            WorkerConfig::bundled("unused".into()),
        )
        .await
        .unwrap();
        let parent = core.open_project(root.clone(), "benchmark").await.unwrap();
        let mut cached = None;
        for mode in ["new_workspace", "reused_workspace"] {
            let started = Instant::now();
            let first_batch = Arc::new(OnceLock::new());
            let received = first_batch.clone();
            let (view, job) = core
                .open_project_model_streaming(
                    &parent.workspace_id,
                    &parent.base_revision,
                    &entry,
                    "$file",
                    "benchmark",
                    cached.as_deref(),
                    Some(Arc::new(move |_| {
                        received.get_or_init(|| started.elapsed().as_secs_f64() * 1000.0);
                    })),
                )
                .await
                .unwrap();
            let ready = done(&core, &view, job).await;
            assert_eq!(ready.state, JobState::Succeeded);
            if let Some(expected) = &cached {
                assert_eq!(&view, expected);
            }

            let project = core.get_project(&view).await.unwrap();
            let metadata_ms = started.elapsed().as_secs_f64() * 1000.0;
            let revision = project["revision"].as_str().unwrap();
            let mut handles = BTreeMap::new();
            for part in project["model"]["parts"].as_array().unwrap() {
                for info in part["mesh"]["buffers"].as_object().unwrap().values() {
                    handles.insert(
                        info["handle"].as_str().unwrap(),
                        info["bytes"].as_u64().unwrap(),
                    );
                }
            }
            assert!(!handles.is_empty());
            let mut reads = JoinSet::new();
            for (handle, bytes) in handles {
                let (core, view, revision, handle) = (
                    core.clone(),
                    view.clone(),
                    revision.to_owned(),
                    handle.to_owned(),
                );
                reads.spawn(async move {
                    let data = core.artifact(&view, &revision, &handle).await.unwrap();
                    assert_eq!(data.len() as u64, bytes);
                    bytes
                });
            }
            let mut bytes = 0;
            while let Some(result) = reads.join_next().await {
                bytes += result.unwrap();
            }
            let buffers_ms = started.elapsed().as_secs_f64() * 1000.0;
            samples
                .entry(mode)
                .or_default()
                .push((metadata_ms, buffers_ms));
            println!(
                "{}",
                json!({"entry":entry,"run":run,"mode":mode,"bufferBytes":bytes,
                       "openToFirstPreviewBatchMs":first_batch.get(),
                       "openToMetadataMs":metadata_ms,"openToBuffersMs":buffers_ms})
            );
            cached = Some(view);
        }
    }
    fn median(mut values: Vec<f64>) -> f64 {
        values.sort_by(f64::total_cmp);
        let middle = values.len() / 2;
        (values[middle] + values[(values.len() - 1) / 2]) / 2.0
    }
    for (mode, timings) in samples {
        println!(
            "{}",
            json!({"entry":entry,"runs":runs,"mode":mode,
                   "medianOpenToMetadataMs":median(timings.iter().map(|sample| sample.0).collect()),
                   "medianOpenToBuffersMs":median(timings.iter().map(|sample| sample.1).collect())})
        );
    }
}
