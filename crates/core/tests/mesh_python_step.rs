//! apply_python_mesh_step: a CadQuery feature added to or cut from an open STL
//! that has no builder, as one logged step whose script is retained on save.
use crate::mesh_selection_edits::{actor, extruded_stl};
use cadpad_core::portable::{self, bytes_hash};
use cadpad_core::{Core, JobState, worker::WorkerConfig};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

fn worker() -> WorkerConfig {
    WorkerConfig::development(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap(),
    )
    .uncontained_for_trusted_tests()
}

async fn build(core: &Core, tab: &str, base: &str, draft: &str) -> String {
    let job = core.build(tab, base, draft, "user").await.unwrap();
    let job = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let job = core.get_job(tab, &job.id).await.unwrap();
            if !matches!(job.state, JobState::Queued | JobState::Running) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    job.resulting_revision.unwrap()
}

const HOLE: &str = "result = cq.Workplane('XY').workplane(offset=-1).center(5, 5).circle(2).extrude(12)\n";

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "needs the worker's python_mesh_step, cadquery and manifold3d"]
async fn a_cut_step_is_logged_with_its_script_and_retained_on_save() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let cube = extruded_stl(&[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]], 0.0, 10.0);
    std::fs::write(root.join("part.stl"), cube).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(temp.path().join("app"), worker()).await.unwrap();
    let project = core.open_project(root.clone(), "user").await.unwrap();
    let (tab, opened) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    let base = opened.resulting_revision.unwrap();

    // A script that never assigns result is refused before anything is staged.
    let refused = core
        .dispatch(
            &actor(),
            "apply_python_mesh_step",
            json!({"workspace_id": tab, "expected_base_revision": base, "mode": "cut",
                "script": "x = 1\n", "description": "nothing"}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code(), "INVALID_REQUEST");

    let staged = core
        .dispatch(
            &actor(),
            "apply_python_mesh_step",
            json!({"workspace_id": tab, "expected_base_revision": base, "mode": "cut",
                "script": HOLE, "description": "5 mm through hole"}),
        )
        .await
        .unwrap();
    assert!(
        staged["change"]["reading"]
            .as_str()
            .unwrap()
            .starts_with("Cut '5 mm through hole'"),
        "{staged}"
    );
    assert!(staged["change"]["max_deviation_mm"].as_f64().unwrap() > 1.0);
    let revision = build(&core, &tab, &base, staged["draft_id"].as_str().unwrap()).await;
    core.save_project_folder(&tab, &revision, None).await.unwrap();

    let manifest: Value =
        serde_json::from_slice(&std::fs::read(root.join(".cadpad/project.json")).unwrap()).unwrap();
    let record = manifest["mesh_edits"].as_object().unwrap().values().next().unwrap();
    let step = record["steps"].as_array().unwrap().last().unwrap();
    assert_eq!(step["kind"], "python_step", "{record}");
    let operation = &step["operations"][0];
    let hash = operation["script_hash"].as_str().unwrap();
    assert_eq!(hash, bytes_hash(HOLE.as_bytes()));
    assert_eq!(operation["mode"], "cut");
    assert_eq!(operation["description"], "5 mm through hole");
    assert!(operation["report"]["genus_after"].as_i64() > operation["report"]["genus_before"].as_i64());
    let retained = std::fs::read_to_string(root.join(".cadpad/sources").join(hash)).unwrap();
    assert_eq!(retained, HOLE);

    // A feature far from the part changes nothing and is refused.
    let far = core
        .dispatch(
            &actor(),
            "apply_python_mesh_step",
            json!({"workspace_id": tab, "expected_base_revision": revision, "mode": "add",
                "script": "result = cq.Workplane('XY').workplane(offset=100).circle(2).extrude(3)\n",
                "description": "floating pin"}),
        )
        .await
        .unwrap_err();
    assert_eq!(far.code(), "UNSUPPORTED_EDIT");
}
