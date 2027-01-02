//! End-to-end native plate: create, build through OCCT, inspect, edit, save,
//! reopen, export and compare analytic properties. Skips only when this
//! machine has no OCCT worker.
use crate::native_document;
use cadpad_core::worker::WorkerConfig;
use cadpad_core::{Core, JobState};
use serde_json::{Value, json};
use std::time::Duration;

async fn core(temp: &std::path::Path) -> Core {
    let config = WorkerConfig::native()
        .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
        .uncontained_for_trusted_tests();
    Core::open(temp.join("app"), config).await.unwrap()
}

async fn build(core: &Core, workspace: &str, base: &str, draft: &str) -> cadpad_core::Job {
    let job = core.build(workspace, base, draft, "test").await.unwrap();
    let done = core
        .wait_job(workspace, &job.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(
        done.state,
        JobState::Succeeded,
        "native build failed: {:?}",
        done.diagnostics
    );
    done
}

fn f64s(bytes: &[u8]) -> Vec<f64> {
    bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()) as f64)
        .collect()
}

#[tokio::test]
async fn native_plate_create_edit_save_reopen_export() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("native-plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id;
    let first = build(&core, &workspace, &opened.base_revision, &opened.draft.id).await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    assert_eq!(project["revision"], revision);
    let model = &project["model"];
    let part = &model["parts"][0];
    // 100 x 60 x 5 plate with one Ø10 through-hole at (20, 20).
    let expected = 100.0 * 60.0 * 5.0 - std::f64::consts::PI * 25.0 * 5.0;
    assert!(
        (part["volume"].as_f64().unwrap() - expected).abs() < 1e-6 * expected,
        "volume {} != {expected}",
        part["volume"]
    );
    assert_eq!(part["face_count"], 7);
    assert_eq!(part["bounds"]["size"], json!([100.0, 60.0, 5.0]));
    assert_eq!(
        part["features"]["feat:base/top"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        part["features"]["feat:hole/wall"].as_array().unwrap().len(),
        1
    );
    assert_eq!(model["parameters"]["hole"]["value"], 10.0);
    // F03: each operation publishes the entities it generated, retained,
    // modified and deleted, with semantic roles for the pre-operation inputs.
    let lineage = &part["lineage"];
    assert!(
        !lineage["feat:base"]["generated"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(lineage["feat:hole"]["operation"], "cut");
    assert!(
        lineage["feat:hole"]["generated"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == "face:6")
    );
    assert!(
        lineage["feat:hole"]["modified"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["from"]
                .as_array()
                .unwrap()
                .iter()
                .any(|role| role == "feat:base/top"))
    );
    assert!(
        lineage["feat:hole"]["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|role| role == "feat:base/top")
    );
    let top = part["features"]["feat:base/top"][0]
        .as_str()
        .unwrap()
        .to_string();
    let wall = part["features"]["feat:hole/wall"][0]
        .as_str()
        .unwrap()
        .to_string();
    let picked = core
        .query_as_actor(
            "test",
            &workspace,
            &revision,
            "inspect",
            json!({"entities":[
                {"revision":revision,"instance_id":"plate","entity_id":top},
                {"revision":revision,"instance_id":"plate","entity_id":wall}
            ],"pose_version":0}),
        )
        .await
        .unwrap();
    assert_eq!(picked["entities"][0]["surface_type"], "PLANE");
    assert_eq!(picked["entities"][1]["surface_type"], "CYLINDER");
    assert!((picked["entities"][1]["radius"].as_f64().unwrap() - 5.0).abs() < 1e-9);
    let resolved = core
        .query_as_actor(
            "test",
            &workspace,
            &revision,
            "resolve_features",
            json!({"references":[
                {"kind":"role","part":"plate","feature":"feat:base","role":"top","expected":"one"},
                {"kind":"role","part":"plate","feature":"feat:hole","role":"wall","expected":"one"},
                {"kind":"role","part":"missing","feature":"feat:base","role":"top"}
            ]}),
        )
        .await
        .unwrap();
    assert_eq!(resolved["references"][0]["status"], "resolved");
    assert_eq!(resolved["references"][1]["status"], "resolved");
    assert_eq!(resolved["references"][2]["status"], "missing_part");
    let mesh = &part["mesh"];
    assert_eq!(mesh["format"], "cadpad-mesh-v2");
    let vertices = core
        .artifact(
            &workspace,
            &revision,
            mesh["buffers"]["vertices"]["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    let points = f64s(&vertices);
    assert!(points.len() % 3 == 0 && !points.is_empty());
    let min_z = points
        .iter()
        .skip(2)
        .step_by(3)
        .cloned()
        .fold(f64::INFINITY, f64::min);
    let max_z = points
        .iter()
        .skip(2)
        .step_by(3)
        .cloned()
        .fold(f64::NEG_INFINITY, f64::max);
    assert!((min_z - 0.0).abs() < 1e-4 && (max_z - 5.0).abs() < 1e-4);

    // Change the published diameter, rebuild, and check the analytic volume.
    let edit = core
        .set_parameter(&workspace, &revision, "hole", 6.0, "mm", "test")
        .await
        .unwrap();
    let edit = core
        .wait_job(&workspace, &edit.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(edit.state, JobState::Succeeded, "{:?}", edit.diagnostics);
    let edited = edit.resulting_revision.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    let expected = 100.0 * 60.0 * 5.0 - std::f64::consts::PI * 9.0 * 5.0;
    assert!(
        (project["model"]["parts"][0]["volume"].as_f64().unwrap() - expected).abs()
            < 1e-6 * expected
    );

    // Undo returns the previous diameter and volume.
    let undo = core.undo(&workspace, &edited, "test").await.unwrap();
    let undo = core
        .wait_job(&workspace, &undo.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(undo.state, JobState::Succeeded, "{:?}", undo.diagnostics);
    let undone = undo.resulting_revision.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    let original = 100.0 * 60.0 * 5.0 - std::f64::consts::PI * 25.0 * 5.0;
    assert!(
        (project["model"]["parts"][0]["volume"].as_f64().unwrap() - original).abs()
            < 1e-6 * original
    );
    let redo = core.redo(&workspace, &undone, "test").await.unwrap();
    let redo = core
        .wait_job(&workspace, &redo.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(redo.state, JobState::Succeeded, "{:?}", redo.diagnostics);
    let redone = redo.resulting_revision.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    assert!(
        (project["model"]["parts"][0]["volume"].as_f64().unwrap() - expected).abs()
            < 1e-6 * expected
    );

    // Export both formats from the frozen revision.
    let step = core
        .query_as_actor(
            "test",
            &workspace,
            &redone,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    let step_bytes = core
        .artifact(&workspace, &redone, step["handle"].as_str().unwrap())
        .await
        .unwrap();
    let step_text = String::from_utf8(step_bytes.clone()).unwrap();
    assert!(step_text.starts_with("ISO-10303-21;"));
    assert!(step_text.contains("CARTESIAN_POINT") && step_text.contains("CYLINDRICAL_SURFACE"));
    assert!(step_text.contains("5.") && step_text.contains("100."));
    let stl = core
        .query_as_actor(
            "test",
            &workspace,
            &redone,
            "export",
            json!({"format":"STL","pose_version":0}),
        )
        .await
        .unwrap();
    let stl_bytes = core
        .artifact(&workspace, &redone, stl["handle"].as_str().unwrap())
        .await
        .unwrap();
    assert!(stl_bytes.len() > 84);
    let triangles = u32::from_le_bytes(stl_bytes[80..84].try_into().unwrap()) as usize;
    assert_eq!(stl_bytes.len(), 84 + triangles * 50);

    // Save the project folder, reopen it from disk, rebuild and export again.
    let project_dir = temp.path().join("saved");
    core.save_project_folder(&workspace, &redone, Some(project_dir.clone()))
        .await
        .unwrap();
    let saved_entry = std::fs::read_dir(&project_dir)
        .unwrap()
        .flatten()
        .find(|entry| {
            // Not the `.cadpad` metadata folder beside it.
            entry.path().is_file() && entry.file_name().to_string_lossy().ends_with(".cadpad")
        })
        .expect("native document was saved")
        .path();
    let reopened_document = cadpad_core::native::project::read(&saved_entry).unwrap();
    assert_eq!(reopened_document.parts.len(), 1);
    assert!(project_dir.join(".cadpad/project.json").is_file());
    let reopened = core
        .open_project(project_dir.clone(), "test")
        .await
        .unwrap();
    let again = build(
        &core,
        &reopened.workspace_id,
        &reopened.base_revision,
        &reopened.draft.id,
    )
    .await;
    let again_revision = again.resulting_revision.unwrap();
    let project = core.get_project(&reopened.workspace_id).await.unwrap();
    assert!(
        (project["model"]["parts"][0]["volume"].as_f64().unwrap() - expected).abs()
            < 1e-6 * expected
    );
    let step = core
        .query_as_actor(
            "test",
            &reopened.workspace_id,
            &again_revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    let bytes = core
        .artifact(
            &reopened.workspace_id,
            &again_revision,
            step["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bytes.len() as u64, step["bytes"].as_u64().unwrap());
}

#[tokio::test]
async fn a_failed_native_edit_preserves_the_committed_revision() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("guard.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    // 0 mm violates the fixture's published minimum; the job fails rather than
    // replacing the last valid revision.
    let error = core
        .set_parameter(&opened.workspace_id, &revision, "hole", 0.0, "mm", "test")
        .await;
    if let Ok(job) = error {
        let job = core
            .wait_job(
                &opened.workspace_id,
                &job.id,
                Duration::from_secs(120),
                "test",
            )
            .await
            .unwrap();
        assert_eq!(job.state, JobState::Failed);
    }
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(project["revision"], revision);
    assert!(project["model"]["parts"][0]["volume"].as_f64().unwrap() > 0.0);
}

#[allow(dead_code)]
fn _unused(_: Value) {}

#[tokio::test]
async fn native_entries_are_indexed_analyzed_and_opened_as_model_views() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let index = core
        .index_project_sources(&opened.workspace_id, &revision)
        .await
        .unwrap();
    let entry = index["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == "plate.cadpad")
        .unwrap();
    assert_eq!(entry["recommended"], "$native");
    assert_eq!(entry["builders"][0]["id"], "$native");
    assert_eq!(entry["builders"][0]["kind"], "model_file");
    assert_eq!(entry["builders"][0]["label"], "Native plate");
    assert_eq!(entry["native"]["parts"], 1);
    let analyzed = core
        .analyze_project_entry(temp.path().to_path_buf(), "plate.cadpad".into())
        .await
        .unwrap();
    assert_eq!(analyzed["recommended"], "$native");
    assert_eq!(analyzed["native"]["parts"], 1);
    assert!(
        analyzed["native"]["parameters"]["hole"]["value"]
            .as_f64()
            .unwrap()
            == 10.0
    );

    let project_dir = temp.path().join("project");
    core.save_project_folder(&opened.workspace_id, &revision, Some(project_dir.clone()))
        .await
        .unwrap();
    let reopened = core
        .open_project(project_dir.clone(), "test")
        .await
        .unwrap();
    let saved = core.get_project(&reopened.workspace_id).await.unwrap();
    let revision = saved["revision"].as_str().unwrap().to_string();
    let (view, job) = core
        .open_project_model(
            &reopened.workspace_id,
            &revision,
            "plate.cadpad",
            "$native",
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(&view, &job.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let view_model = core.get_project(&view).await.unwrap();
    assert_eq!(view_model["model_entry"]["builder"], "$native");
    assert!(view_model["model"]["parts"][0]["volume"].as_f64().unwrap() > 0.0);
}

#[tokio::test]
async fn native_faces_and_edges_inspect_exactly() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("inspect.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];
    let top = part["features"]["feat:base/top"][0]
        .as_str()
        .unwrap()
        .to_string();
    let wall = part["features"]["feat:hole/wall"][0]
        .as_str()
        .unwrap()
        .to_string();
    let reply = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "inspect",
            json!({"entities":[
                {"revision":revision,"instance_id":"plate","entity_id":top},
                {"revision":revision,"instance_id":"plate","entity_id":wall}
            ],"pose_version":0}),
        )
        .await
        .unwrap();
    let entities = reply["entities"].as_array().unwrap();
    assert_eq!(entities.len(), 2);
    assert_eq!(entities[0]["kind"], "face");
    assert_eq!(entities[0]["surface_type"], "PLANE");
    assert!(
        (entities[0]["area"].as_f64().unwrap() - (6000.0 - std::f64::consts::PI * 25.0)).abs()
            < 1e-3
    );
    assert!(
        (entities[0]["normal"].as_array().unwrap()[2]
            .as_f64()
            .unwrap()
            - 1.0)
            .abs()
            < 1e-9
    );
    assert_eq!(entities[1]["kind"], "face");
    assert_eq!(entities[1]["surface_type"], "CYLINDER");
    assert!((entities[1]["radius"].as_f64().unwrap() - 5.0).abs() < 1e-9);
    let edge = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "inspect",
            json!({"entities":[{"revision":revision,"instance_id":"plate","entity_id":"edge:0"}],"pose_version":0}),
        )
        .await
        .unwrap();
    let edge = &edge["entities"][0];
    assert_eq!(edge["kind"], "edge");
    assert!(edge["length"].as_f64().unwrap() > 0.0);
    assert!(edge["curve_type"].is_string());
}

/// A selection is measured from disk while no worker holds the model, and
/// agrees with exact inspection for a moved and turned part.
#[tokio::test]
async fn native_selection_is_measured_without_a_worker() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let mut document = native_document::plate();
    document["occurrences"][0]["position"] = json!([100, 7, 30]);
    document["occurrences"][0]["rotation"] = json!([0, 0, 90]);
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("selection.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let first = core(temp.path()).await;
    let opened = first.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id.clone();
    let job = build(&first, &workspace, &opened.base_revision, &opened.draft.id).await;
    let revision = job.resulting_revision.unwrap();
    let model = first.get_project(&workspace).await.unwrap()["model"].clone();
    let part = &model["parts"][0];
    let entities: Vec<cadpad_core::tools::Entity> = (0..part["face_count"].as_u64().unwrap())
        .map(|index| format!("face:{index}"))
        .chain((0..part["edge_count"].as_u64().unwrap()).map(|index| format!("edge:{index}")))
        .chain(["part:0".to_owned()])
        .map(|id| {
            serde_json::from_value(
                json!({"revision": revision, "instance_id": "plate", "entity_id": id}),
            )
            .unwrap()
        })
        .collect();
    // The build left its worker ready, so exact inspection is cheap.
    assert!(
        first
            .display_selection(&workspace, &revision, &entities)
            .await
            .is_none()
    );
    drop(first);

    let core = core(temp.path()).await;
    let shown = core
        .display_selection(&workspace, &revision, &entities)
        .await
        .expect("published display data");
    assert_eq!(shown["accuracy"], "display");
    let tolerance = shown["tolerance_mm"].as_f64().unwrap();
    let exact = core
        .query_as_actor(
            "test",
            &workspace,
            &revision,
            "inspect",
            json!({"entities": entities, "pose_version": 0}),
        )
        .await
        .unwrap();
    let vector =
        |value: &serde_json::Value| -> [f64; 3] { serde_json::from_value(value.clone()).unwrap() };
    let shown = shown["entities"].as_array().unwrap();
    let exact = exact["entities"].as_array().unwrap();
    assert_eq!(shown.len(), exact.len());
    for (shown, exact) in shown.iter().zip(exact) {
        let id = &exact["reference"]["entity_id"];
        for key in [
            "reference",
            "kind",
            "surface_type",
            "curve_type",
            "semantic_labels",
        ] {
            assert_eq!(shown[key], exact[key], "{id} {key}");
        }
        for space in ["bounds", "world_bounds"] {
            for end in ["min", "max"] {
                let (a, b) = (vector(&shown[space][end]), vector(&exact[space][end]));
                for axis in 0..3 {
                    assert!(
                        (a[axis] - b[axis]).abs() <= tolerance + 1e-4,
                        "{id} {space}.{end}: {a:?} {b:?}"
                    );
                }
            }
        }
        for (key, slack) in [("area", 1e-6), ("radius", 1e-3), ("length", 1e-3)] {
            if let Some(exact) = exact[key].as_f64() {
                let shown = shown[key].as_f64().unwrap();
                assert!(
                    (shown - exact).abs() <= slack,
                    "{id} {key}: {shown} {exact}"
                );
            }
        }
        if exact["normal"].is_array() && exact["surface_type"] == "PLANE" {
            let (a, b) = (
                vector(&shown["world_normal"]),
                vector(&exact["world_normal"]),
            );
            assert!(
                (0..3).all(|i| (a[i] - b[i]).abs() < 1e-5),
                "{id} {a:?} {b:?}"
            );
        }
    }
    // World coordinates include where the assembly puts the part.
    let part = exact.last().unwrap();
    let (local, world) = (
        vector(&part["bounds"]["min"]),
        vector(&part["world_bounds"]["min"]),
    );
    for (axis, offset) in [100.0, 7.0, 30.0].into_iter().enumerate() {
        assert!((world[axis] - local[axis] - offset).abs() < 1e-9, "{part}");
    }
}

#[tokio::test]
async fn native_inspect_distance_is_exact_between_parts() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Distance","units":"mm",
        "parts":[
            {"id":"part:a","name":"a","features":[{"id":"feat:a","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}}]},
            {"id":"part:b","name":"b","features":[{"id":"feat:b","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}}]}
        ],
        "occurrences":[
            {"id":"occ:a","name":"a","part":"part:a"},
            {"id":"occ:b","name":"b","part":"part:b","position":[30,0,0]}
        ],
        "outputs":[{"id":"out:distance","occurrences":["occ:a","occ:b"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("distance.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let reply = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "inspect",
            json!({
                "query":"distance",
                "entities":[
                    {"revision":revision,"instance_id":"a","entity_id":"part:0"},
                    {"revision":revision,"instance_id":"b","entity_id":"part:0"}
                ],
                "pose_version":0
            }),
        )
        .await
        .unwrap();
    // Box A occupies [0,10] on x; box B is placed at x=30 → 20 mm clearance.
    let distance = reply["distance"].as_f64().unwrap();
    assert!(
        (distance - 20.0).abs() < 1e-3,
        "unexpected distance {distance}: {reply}"
    );
    assert_eq!(reply["accuracy"], "exact");
    assert_eq!(reply["units"], "mm");
    assert_eq!(reply["points"].as_array().unwrap().len(), 2);
    let clear = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "inspect",
            json!({
                "query":"interference",
                "entities":[
                    {"revision":revision,"instance_id":"a","entity_id":"part:0"},
                    {"revision":revision,"instance_id":"b","entity_id":"part:0"}
                ],
                "pose_version":0
            }),
        )
        .await
        .unwrap();
    assert_eq!(clear["interferes"], false);
    assert!(clear["overlap_volume"].as_f64().unwrap() < 1e-6);

    // Overlapping placement: move B onto A via a mate offset of 0 on a flush mate
    // is awkward here; rebuild with authored overlap instead.
    let overlapping = json!({
        "schema":"cadpad.native/1","version":1,"name":"Overlap","units":"mm",
        "parts":[
            {"id":"part:a","name":"a","features":[{"id":"feat:a","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}}]},
            {"id":"part:b","name":"b","features":[{"id":"feat:b","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}}]}
        ],
        "occurrences":[
            {"id":"occ:a","name":"a","part":"part:a"},
            {"id":"occ:b","name":"b","part":"part:b","position":[5,0,0]}
        ],
        "outputs":[{"id":"out:overlap","occurrences":["occ:a","occ:b"]}]
    });
    let overlap_path = temp.path().join("overlap.cadpad");
    cadpad_core::native::project::save(
        &overlap_path,
        &cadpad_core::native::Document::from_value(overlapping).unwrap(),
    )
    .unwrap();
    let opened = core.open_native(&overlap_path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let clash = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "inspect",
            json!({
                "query":"interference",
                "entities":[
                    {"revision":revision,"instance_id":"a","entity_id":"part:0"},
                    {"revision":revision,"instance_id":"b","entity_id":"part:0"}
                ],
                "pose_version":0
            }),
        )
        .await
        .unwrap();
    assert_eq!(clash["interferes"], true, "{clash}");
    assert!(
        (clash["overlap_volume"].as_f64().unwrap() - 500.0).abs() < 1.0,
        "10×10×10 boxes overlapping 5 mm on x → 500 mm³: {clash}"
    );
}

#[tokio::test]
async fn native_operations_assemblies_and_finishes_build_exactly() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Bracket assembly", "units": "mm",
        "parameters": {"width": {"value": 100.0, "unit": "mm"}, "depth": {"value": 60.0, "unit": "mm"}},
        "materials": {"steel": {"density_kg_m3": 7850.0}},
        "parts": [
            {"id": "part:plate", "name": "plate", "material": "steel",
             "features": [
                {"id": "feat:base", "kind": "box", "params": {"size": ["width", "depth", 5]}},
                {"id": "feat:holes", "kind": "hole_pattern",
                 "params": {"diameter": 8, "at": [20, 20], "columns": 2, "rows": 2,
                            "spacing_x": 40, "spacing_y": 20}},
                {"id": "feat:round", "kind": "fillet", "params": {"radius": 3, "edges": "outer_vertical"}}
             ],
             "references": [
                {"id": "ref:top", "feature": "feat:base", "role": "top", "expected": "one"},
                {"id": "ref:walls", "feature": "feat:holes", "role": "wall", "expected": "many"}
             ]},
            {"id": "part:boss", "name": "boss", "material": "steel",
             "features": [{"id": "feat:pin", "kind": "cylinder",
                            "params": {"diameter": 20, "height": 15, "at": [0, 0, 5]}}],
             "references": [{"id": "ref:side", "feature": "feat:pin", "role": "side", "expected": "one"}]}
        ],
        "occurrences": [
            {"id": "occ:plate", "name": "plate", "part": "part:plate"},
            {"id": "occ:boss", "name": "boss", "part": "part:boss", "position": [50, 30, 0]}
        ],
        "outputs": [{"id": "out:assembly", "occurrences": ["occ:plate", "occ:boss"], "formats": ["step", "stl"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("assembly.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(project["model"]["parts"].as_array().unwrap().len(), 2);
    let plate = project["model"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["instance_id"] == "plate")
        .unwrap();
    assert!(plate["volume"].as_f64().unwrap() > 0.0);
    assert_eq!(
        plate["features"]["feat:holes/wall"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(plate["mass_kg"].as_f64().unwrap() > 0.0);
    let boss = project["model"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["instance_id"] == "boss")
        .unwrap();
    assert!((boss["volume"].as_f64().unwrap() - std::f64::consts::PI * 100.0 * 15.0).abs() < 1e-4);
    assert_eq!(boss["position"], json!([50.0, 30.0, 0.0]));
    // Assembly export includes both occurrence shapes.
    let step = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    let bytes = core
        .artifact(
            &opened.workspace_id,
            &revision,
            step["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.matches("MANIFOLD_SOLID_BREP").count() >= 2, "{text}");
}

#[tokio::test]
async fn typed_native_edits_and_schema_are_served_to_agents() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("agent.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let context = cadpad_core::tools::ToolContext {
        actor: "test".into(),
    };
    let schema = core
        .dispatch(
            &context,
            "native_schema",
            json!({"operation":"hole_pattern","section":"document"}),
        )
        .await
        .unwrap();
    assert_eq!(
        schema["capabilities"]["operations"][0]["kind"],
        "hole_pattern"
    );
    assert_eq!(schema["document_version"], 1);
    assert!(schema["schema"]["$defs"]["part"]["properties"]["features"].is_object());
    let graph = core
        .dispatch(
            &context,
            "native_graph",
            json!({"workspace_id":opened.workspace_id,"revision":revision,"offset":0,"limit":3}),
        )
        .await
        .unwrap();
    assert_eq!(graph["total"], 11);
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(graph["next_offset"], 3);
    assert!(graph["reverse_dependencies"].is_object());
    let all_nodes = core
        .dispatch(
            &context,
            "native_graph",
            json!({"workspace_id":opened.workspace_id,"revision":revision,"limit":500}),
        )
        .await
        .unwrap();
    assert!(
        all_nodes["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["id"] == "feature:part:plate/feat:hole")
    );

    let current = core.get_project(&opened.workspace_id).await.unwrap();
    let effective = core
        .native_document(&opened.workspace_id, &revision)
        .await
        .unwrap();
    let digest = effective["document_digest"].as_str().unwrap().to_string();
    let repair: cadpad_core::native::Edit = serde_json::from_value(json!({
        "kind":"set_reference",
        "part":"part:plate",
        "reference":{"id":"ref:bottom","feature":"feat:base","role":"bottom","expected":"one"}
    }))
    .unwrap();
    let (_, repaired, _) = core
        .edit_native(
            &opened.workspace_id,
            &revision,
            Some(&digest),
            repair,
            false,
            "test",
        )
        .await
        .unwrap();
    assert_eq!(repaired.changes, vec!["reference:ref:bottom"]);
    let reply = core
        .dispatch(
            &context,
            "edit_native",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": revision,
                "document_digest": digest,
                "include_preview": true,
                "build": true,
                "edit": {
                    "kind": "set_parameter",
                    "name": "hole",
                    "value": 8.0
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(reply["changes"][0], "parameter:hole");
    assert_eq!(
        reply["plan"]["parts"][0]["features"][1]["params"]["diameter"],
        8.0
    );
    let job_id = reply["job"]["id"].as_str().unwrap();
    let job = core
        .wait_job(
            &opened.workspace_id,
            job_id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let built = core.get_project(&opened.workspace_id).await.unwrap();
    assert_ne!(built["revision"], current["revision"]);
    let expected = 100.0 * 60.0 * 5.0 - std::f64::consts::PI * 16.0 * 5.0;
    assert!(
        (built["model"]["parts"][0]["volume"].as_f64().unwrap() - expected).abs() < 1e-6 * expected
    );
    // A stale digest is rejected.
    let stale = core
        .dispatch(
            &context,
            "edit_native",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": built["revision"],
                "document_digest": digest,
                "edit": {"kind":"set_parameter","name":"hole","value":7.0}
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(stale.code(), "REVISION_CONFLICT");

    // J08: after a successful parameter edit, untouched feature IDs stay put and
    // export remains available through the same agent tool surface.
    let built_revision = built["revision"].as_str().unwrap().to_string();
    let base_id = built["model"]["parts"][0]["features"]["feat:base/top"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let hole_id = built["model"]["parts"][0]["features"]["feat:hole/wall"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let export = core
        .dispatch(
            &context,
            "export",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": built_revision,
                "format": "STEP",
                "pose_version": 0
            }),
        )
        .await
        .unwrap();
    assert!(export["handle"].as_str().unwrap().ends_with(".step"));
    let after = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(
        after["model"]["parts"][0]["features"]["feat:base/top"][0],
        base_id
    );
    assert_eq!(
        after["model"]["parts"][0]["features"]["feat:hole/wall"][0],
        hole_id
    );
}

#[tokio::test]
async fn native_scratchpad_and_explorer_creation_write_reopenable_models() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let core = core(temp.path()).await;
    let workspace = core
        .create_native_workspace("test", "Scratch")
        .await
        .unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    assert_eq!(project["model"]["parts"].as_array().unwrap().len(), 1);
    assert!(project["model"]["parts"][0]["volume"].as_f64().unwrap() > 0.0);
    assert_eq!(project["entry_point"], "model.cadpad");
    assert_eq!(project["model_entry"]["builder"], "$native");
    let revision = project["revision"].as_str().unwrap().to_string();
    let directory = temp.path().join("scratch-project");
    core.save_project_folder(&workspace, &revision, Some(directory.clone()))
        .await
        .unwrap();
    assert!(directory.join("model.cadpad").is_file());
    let created = core
        .create_model(workspace.clone(), "parts/new-part.cadpad".into(), None)
        .await;
    assert!(created.is_err(), "parts/ does not exist yet");
    core.create_directory(workspace.clone(), "parts".into())
        .await
        .unwrap();
    let created = core
        .create_model(workspace.clone(), "parts/new-part.cadpad".into(), None)
        .await
        .unwrap();
    assert_eq!(created, "parts/new-part.cadpad");
    let document =
        cadpad_core::native::project::read(&directory.join("parts/new-part.cadpad")).unwrap();
    assert_eq!(document.parts.len(), 1);
    assert_eq!(document.name, "New part", "a model is named after its file");
    document.compile().unwrap();

    // Delete keeps the file in the hidden trash; undo puts it back.
    let part = directory.join("parts/new-part.cadpad");
    let bytes = std::fs::read(&part).unwrap();
    let trashed = core
        .trash_model(&workspace, "parts/new-part.cadpad".into())
        .await
        .unwrap();
    assert!(!part.exists());
    assert_eq!(
        core.missing_files(
            &workspace,
            vec!["parts/new-part.cadpad".into(), "model.cadpad".into()]
        )
        .await
        .unwrap(),
        ["parts/new-part.cadpad"]
    );
    assert!(trashed.used_by.is_empty());
    core.create_model(
        workspace.clone(),
        "parts/new-part.cadpad".into(),
        Some("Replacement".into()),
    )
    .await
    .unwrap();
    let restored = core
        .restore_model(&workspace, trashed.trash.clone(), trashed.path.clone())
        .await
        .unwrap();
    assert_eq!(restored, "parts/new-part_2.cadpad", "never overwrites");
    assert_eq!(std::fs::read(directory.join(&restored)).unwrap(), bytes);
    assert_eq!(
        cadpad_core::native::project::read(&part).unwrap().name,
        "Replacement"
    );
    assert!(
        core.restore_model(&workspace, trashed.trash, trashed.path)
            .await
            .is_err(),
        "a restored model has left the trash"
    );
    assert!(
        core.restore_model(&workspace, "../project.json".into(), "x.cadpad".into())
            .await
            .is_err()
    );
    // Folders removed since the deletion are made again.
    let trashed = core.trash_model(&workspace, restored).await.unwrap();
    std::fs::remove_file(&part).unwrap();
    std::fs::remove_dir(directory.join("parts")).unwrap();
    core.restore_model(&workspace, trashed.trash, "parts/new-part.cadpad".into())
        .await
        .unwrap();
    assert_eq!(std::fs::read(&part).unwrap(), bytes);

    // Renaming changes the name in the file and nothing else.
    core.rename_model(&workspace, "parts/new-part.cadpad".into(), " Lid ")
        .await
        .unwrap();
    let renamed = cadpad_core::native::project::read(&part).unwrap();
    assert_eq!(renamed.name, "Lid");
    assert_eq!(renamed.parts, document.parts);
    assert!(
        core.rename_model(&workspace, "parts/new-part.cadpad".into(), " ")
            .await
            .is_err()
    );

    // Emptying the trash removes deleted models for good, and only those.
    core.create_model(workspace.clone(), "spare.cadpad".into(), None)
        .await
        .unwrap();
    let spare = core
        .trash_model(&workspace, "spare.cadpad".into())
        .await
        .unwrap();
    std::fs::write(directory.join(".cadpad/trash/notes.txt"), "mine").unwrap();
    assert_eq!(core.trash_count(&workspace).await.unwrap(), 1);
    assert_eq!(core.empty_trash(&workspace).await.unwrap(), 1);
    assert_eq!(core.trash_count(&workspace).await.unwrap(), 0);
    assert!(directory.join(".cadpad/trash/notes.txt").exists());
    assert!(part.exists());
    assert!(
        core.restore_model(&workspace, spare.trash, spare.path)
            .await
            .is_err()
    );

    // Agent path: a titled model is created in one step and reopenable by path.
    let context = cadpad_core::tools::ToolContext {
        actor: "test".into(),
    };
    let created = core
        .dispatch(
            &context,
            "create_native_model",
            json!({"workspace_id": workspace, "path": "parts/titled.cadpad", "name": "Lower carriage", "description": "From carriage.py"}),
        )
        .await
        .unwrap();
    assert_eq!(created["document"]["name"], "Lower carriage");
    assert_eq!(created["document"]["description"], "From carriage.py");
    let model_workspace = created["workspace_id"].as_str().unwrap().to_string();
    assert_ne!(model_workspace, workspace);
    let on_disk =
        cadpad_core::native::project::read(&directory.join("parts/titled.cadpad")).unwrap();
    assert_eq!(on_disk.name, "Lower carriage");
    let again = core
        .dispatch(
            &context,
            "create_native_model",
            json!({"workspace_id": workspace, "path": "parts/titled.cadpad"}),
        )
        .await
        .unwrap_err();
    assert!(again.to_string().contains("open_native_model"), "{again}");
    let reopened = core
        .dispatch(
            &context,
            "open_native_model",
            json!({"workspace_id": workspace, "path": "parts/titled.cadpad"}),
        )
        .await
        .unwrap();
    assert_eq!(reopened["document"]["name"], "Lower carriage");
    assert!(!reopened["document_digest"].as_str().unwrap().is_empty());
    let listing = core
        .dispatch(&context, "get_project", json!({}))
        .await
        .unwrap();
    let project_entry = listing["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|listed| listed["workspace_id"] == json!(workspace))
        .unwrap();
    assert_eq!(project_entry["name"], "scratch-project");
    assert!(project_entry["project_directory"].is_string());
}

/// Wait for a job, then for the save that follows a committed build.
async fn settle(core: &Core, workspace: &str, job: &str) -> cadpad_core::Job {
    let mut done = None;
    for _ in 0..240 {
        let current = core.get_job(workspace, job).await.unwrap();
        if !matches!(current.state, JobState::Queued | JobState::Running) {
            done = Some(current);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The save runs right after the job is marked finished.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = done.expect("job finished");
    core.get_job(workspace, job).await.unwrap()
}

#[tokio::test]
async fn linked_parts_name_their_component_file_part_and_feature() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let core = core(temp.path()).await;
    let directory = temp.path().join("linked");
    std::fs::create_dir_all(directory.join("parts")).unwrap();
    let pin = json!({"id": "part:pin", "name": "pin", "features": [
        {"id": "feat:body", "kind": "box", "params": {"size": [10, 10, 20]}}
    ]});
    for (path, document) in [
        (
            "parts/pin.cadpad",
            json!({"schema": "cadpad.native/1", "version": 1, "name": "Pin", "units": "mm",
                "parts": [pin],
                "occurrences": [{"id": "occ:pin", "name": "pin", "part": "part:pin"}]}),
        ),
        (
            "assembly.cadpad",
            json!({"schema": "cadpad.native/1", "version": 1, "name": "Assembly", "units": "mm",
            "parts": [
                {"id": "part:one", "name": "one",
                 "link": {"path": "parts/pin.cadpad", "part": "part:pin"}},
                {"id": "part:lib", "name": "lib", "link": {"path": "parts/pin.cadpad"}},
                {"id": "part:local", "name": "local", "features": [
                    {"id": "feat:base", "kind": "box", "params": {"size": [5, 5, 5]}}
                ]}
            ],
            "occurrences": [
                {"id": "occ:one", "name": "one", "part": "part:one"},
                {"id": "occ:lib", "name": "lib", "part": "part:lib", "position": [30, 0, 0]},
                {"id": "occ:local", "name": "local", "part": "part:local", "position": [60, 0, 0]}
            ]}),
        ),
    ] {
        let document = cadpad_core::native::Document::from_value(document).unwrap();
        cadpad_core::native::project::save(&directory.join(path), &document).unwrap();
    }
    cadpad_core::portable::initialize_folder(&directory, "assembly.cadpad").unwrap();
    let project = core
        .open_project(directory, "test")
        .await
        .unwrap()
        .workspace_id;
    let context = cadpad_core::tools::ToolContext {
        actor: "test".into(),
    };
    let call = |name: &'static str, arguments: Value| {
        let (core, context) = (&core, &context);
        async move { core.dispatch(context, name, arguments).await.unwrap() }
    };
    let opened = call(
        "open_native_model",
        json!({"workspace_id": project, "path": "assembly.cadpad"}),
    )
    .await;
    let view = opened["workspace_id"].as_str().unwrap().to_owned();
    let revision = opened["revision"].as_str().unwrap().to_owned();
    let source = json!({"path": "parts/pin.cadpad", "part": "part:pin"});

    let full = call(
        "get_native_document",
        json!({"workspace_id": view, "revision": revision}),
    )
    .await;
    assert_eq!(
        full["component_sources"],
        json!({"part:one": source, "part:lib/part:pin": source})
    );
    assert!(full.get("plan").is_none(), "the plan is only sent when asked for");
    let planned = call(
        "get_native_document",
        json!({"workspace_id": view, "revision": revision, "plan": true}),
    )
    .await;
    assert!(planned["plan"]["parts"].is_array());
    for (filter, expected) in [
        (
            json!({"occurrence": "occ:one"}),
            json!({"part:one": source}),
        ),
        (
            json!({"selection": [{"revision": revision, "instance_id": "lib/pin", "entity_id": "part:0"}]}),
            json!({"part:lib/part:pin": source}),
        ),
    ] {
        let mut arguments = filter;
        arguments["workspace_id"] = json!(view);
        arguments["revision"] = json!(revision);
        let targeted = call("get_native_document", arguments).await;
        assert_eq!(targeted["component_sources"], expected, "{targeted}");
    }

    let built = core.get_project(&view).await.unwrap();
    for instance in ["one", "lib/pin", "local"] {
        let trace = call(
            "trace_part_source",
            json!({"workspace_id": view, "revision": revision, "instance_id": instance}),
        )
        .await;
        if instance == "local" {
            assert!(trace.get("component_source").is_none(), "{trace}");
            continue;
        }
        assert_eq!(trace["component_source"], source, "{trace}");
        let part = built["model"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["instance_id"] == instance)
            .unwrap();
        let face = part["features"]["feat:body/top"][0].as_str().unwrap();
        let picked = core
            .component_source(&view, &revision, instance, &[face])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(picked.feature.as_deref(), Some("feat:body"));
        // Edges carry no feature record.
        let edge = core
            .component_source(&view, &revision, instance, &["edge:0"])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(edge.feature, None);
    }

    // Opening and building a component name the assembly that links it.
    let users = json!({"total": 1, "files": [
        {"path": "assembly.cadpad", "direct": true, "pinned": false, "pin_breaks": false}
    ]});
    assert!(opened.get("used_by").is_none(), "{opened}");
    let component = call(
        "open_native_model",
        json!({"workspace_id": project, "path": "parts/pin.cadpad"}),
    )
    .await;
    assert_eq!(component["used_by"], users, "{component}");
    let edited = call(
        "edit_native",
        json!({"workspace_id": component["workspace_id"], "revision": component["revision"],
            "document_digest": component["document_digest"], "build": true,
            "edit": {"kind": "update_feature", "part": "part:pin", "feature": "feat:body",
                "params": {"size": [10, 10, 30]}}}),
    )
    .await;
    assert_eq!(edited["used_by"], users, "{edited}");
}

#[tokio::test]
async fn native_project_files_open_as_project_views_and_save_back() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let core = core(temp.path()).await;
    // A migration target: native files only in subfolders, no native file
    // at the root. The entry point, not the folder contents, picks the
    // builder, and no Python worker is configured here.
    let legacy = temp.path().join("legacy");
    std::fs::create_dir_all(&legacy).unwrap();
    let directory = cadpad_core::migration::prepare_native_migration_directory(
        &legacy,
        Some(&temp.path().join("views-project")),
    )
    .unwrap();
    let project = core
        .open_project(directory.clone(), "test")
        .await
        .unwrap()
        .workspace_id;
    let context = cadpad_core::tools::ToolContext {
        actor: "test".into(),
    };
    let (core_ref, context_ref, project_ref) = (&core, &context, &project);
    let create = |path: &'static str| {
        let (core, context, project) = (core_ref, context_ref, project_ref);
        async move {
            core.dispatch(
                context,
                "create_native_model",
                json!({"workspace_id": project, "path": path}),
            )
            .await
            .unwrap()
        }
    };
    let folder_schema = jsonschema::validator_for(
        cadpad_core::tools::definition("create_directory")
            .unwrap()
            .output_schema
            .as_ref()
            .unwrap(),
    )
    .unwrap();
    // Ensuring a folder that exists is not an error for agents, and both
    // replies match the advertised output schema.
    for _ in 0..2 {
        let made = core
            .dispatch(
                &context,
                "create_directory",
                json!({"workspace_id": project, "path": "parts"}),
            )
            .await
            .unwrap();
        assert!(folder_schema.is_valid(&made), "{made}");
    }
    let a = create("parts/a.cadpad").await;
    let b = create("parts/b.cadpad").await;
    let view_a = a["workspace_id"].as_str().unwrap().to_string();
    let view_b = b["workspace_id"].as_str().unwrap().to_string();
    assert_ne!(view_a, view_b);

    // Each view belongs to the project and shows its own file.
    let listing = core
        .dispatch(&context, "get_project", json!({}))
        .await
        .unwrap();
    for (view, entry) in [(&view_a, "parts/a.cadpad"), (&view_b, "parts/b.cadpad")] {
        let listed = listing["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|listed| listed["workspace_id"] == json!(view))
            .unwrap_or_else(|| panic!("{view} listed: {listing}"));
        assert_eq!(listed["model_parent"], json!(project));
        assert_eq!(listed["entry_point"], entry);
        assert_eq!(listed["name"], "views-project");
    }

    // Edit both files side by side; each build saves only its own file.
    let rename = |reply: Value, name: &'static str| {
        let (core, context) = (core_ref, context_ref);
        async move {
            let edited = core
                .dispatch(
                    context,
                    "edit_native",
                    json!({
                        "workspace_id": reply["workspace_id"],
                        "revision": reply["revision"],
                        "document_digest": reply["document_digest"],
                        "edit": {"kind": "rename_part", "part": "part:body", "name": name},
                        "build": true
                    }),
                )
                .await
                .unwrap();
            let job = edited["job"]["id"].as_str().unwrap().to_string();
            let workspace = reply["workspace_id"].as_str().unwrap().to_string();
            settle(core, &workspace, &job).await
        }
    };
    let job_a = rename(a.clone(), "left").await;
    let job_b = rename(b.clone(), "right").await;
    assert_eq!(job_a.state, JobState::Succeeded, "{:?}", job_a.diagnostics);
    assert_eq!(job_b.state, JobState::Succeeded, "{:?}", job_b.diagnostics);
    assert!(
        job_a.diagnostics.get("save").is_none(),
        "{:?}",
        job_a.diagnostics
    );
    assert!(
        job_b.diagnostics.get("save").is_none(),
        "{:?}",
        job_b.diagnostics
    );
    let on_disk = |file: &str| {
        cadpad_core::native::project::read(&directory.join(file))
            .unwrap()
            .parts[0]
            .name
            .clone()
    };
    assert_eq!(on_disk("parts/a.cadpad"), "left");
    assert_eq!(on_disk("parts/b.cadpad"), "right");
    let saved = core.get_project(&view_a).await.unwrap();
    assert_eq!(
        saved["saved_revision"], saved["revision"],
        "view A is clean after its save"
    );

    // Parameters can be declared, and edits chain on the draft before one build.
    let current_a = core.get_project(&view_a).await.unwrap();
    let document_a = core
        .dispatch(
            &context,
            "get_native_document",
            json!({"workspace_id": view_a, "revision": current_a["revision"]}),
        )
        .await
        .unwrap();
    let added = core
        .dispatch(
            &context,
            "edit_native",
            json!({
                "workspace_id": view_a,
                "revision": current_a["revision"],
                "document_digest": document_a["document_digest"],
                "edit": {"kind": "add_parameter", "name": "plate_width", "parameter": {"value": 80, "unit": "mm"}}
            }),
        )
        .await
        .unwrap();
    assert!(added.get("document").is_none() && added.get("plan").is_none());
    let chained = core
        .dispatch(
            &context,
            "edit_native",
            json!({
                "workspace_id": view_a,
                "revision": current_a["revision"],
                "document_digest": added["document_digest"],
                "draft_id": added["draft_id"],
                "edit": {"kind": "update_feature", "part": "part:body", "feature": "feat:base", "params": {"size": ["plate_width", 60, 5]}},
                "build": true
            }),
        )
        .await
        .unwrap();
    assert_eq!(chained["job"]["state"], "succeeded");
    let job = settle(&core, &view_a, chained["job"]["id"].as_str().unwrap()).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let saved_a = cadpad_core::native::project::read(&directory.join("parts/a.cadpad")).unwrap();
    assert!(saved_a.parameters.contains_key("plate_width"));

    // Reopening a file returns its existing view instead of a new workspace.
    let reopened = core
        .dispatch(
            &context,
            "open_native_model",
            json!({"workspace_id": project, "path": "parts/a.cadpad"}),
        )
        .await
        .unwrap();
    assert_eq!(reopened["workspace_id"], json!(view_a));

    // A file changed outside Cadpad is never overwritten by a stale view.
    let mut outside =
        cadpad_core::native::project::read(&directory.join("parts/b.cadpad")).unwrap();
    outside.parts[0].name = "edited outside".into();
    cadpad_core::native::project::save(&directory.join("parts/b.cadpad"), &outside).unwrap();
    let current_b = core.get_project(&view_b).await.unwrap();
    let document_b = core
        .dispatch(
            &context,
            "get_native_document",
            json!({"workspace_id": view_b, "revision": current_b["revision"]}),
        )
        .await
        .unwrap();
    let stale = json!({
        "workspace_id": view_b,
        "revision": current_b["revision"],
        "document_digest": document_b["document_digest"],
    });
    let job = rename(stale, "stale").await;
    assert_eq!(
        job.diagnostics["save"]["code"], "REVISION_CONFLICT",
        "{:?}",
        job.diagnostics
    );
    assert_eq!(on_disk("parts/b.cadpad"), "edited outside");
}

#[tokio::test]
async fn native_shell_and_chamfer_finishes_validate_and_report_failures() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Shell box", "units": "mm",
        "parts": [{
            "id": "part:box", "name": "box",
            "features": [
                {"id": "feat:base", "kind": "box", "params": {"size": [100, 60, 20]}},
                {"id": "feat:shell", "kind": "shell", "params": {"thickness": 2, "faces": "top"}},
                {"id": "feat:bevel", "kind": "chamfer", "params": {"distance": 1, "edges": "outer_vertical"}}
            ]
        }],
        "occurrences": [{"id": "occ:box", "name": "box", "part": "part:box"}],
        "outputs": [{"id": "out:main", "occurrences": ["occ:box"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("shell.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];
    assert!(part["volume"].as_f64().unwrap() > 0.0);
    assert!(part["volume"].as_f64().unwrap() < 100.0 * 60.0 * 20.0);
    assert!(part["face_count"].as_u64().unwrap() > 6);
    // A bad finish must fail the job while the prior revision stays current.
    let error = core
        .edit_native(
            &opened.workspace_id,
            &revision,
            None,
            cadpad_core::native::Edit::AddFeature {
                part: "part:box".into(),
                feature: cadpad_core::native::doc::Feature {
                    id: "feat:bad".into(),
                    kind: "hole".into(),
                    operation: None,
                    suppressed: false,
                    params: std::collections::BTreeMap::from([
                        ("diameter".into(), json!(400)),
                        ("at".into(), json!([50, 30])),
                    ]),
                },
                index: None,
            },
            true,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &opened.workspace_id,
            &error.2.unwrap().id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Failed);
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(project["revision"], revision);
    assert_eq!(
        project["model"]["parts"][0]["face_count"],
        part["face_count"]
    );
}

#[tokio::test]
async fn native_project_thumbnails_render_without_python() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let mut value = native_document::plate();
    value["parts"].as_array_mut().unwrap().push(json!({
        "id":"part:tower","name":"tower","features":[
            {"id":"feat:tower","kind":"box","params":{"size":[20,20,20],"at":[200,0,0]}}
        ]
    }));
    value["occurrences"].as_array_mut().unwrap().push(json!({
        "id":"occ:tower","name":"tower","part":"part:tower"
    }));
    value["outputs"][0]["occurrences"]
        .as_array_mut()
        .unwrap()
        .push(json!("occ:tower"));
    let document = cadpad_core::native::Document::from_value(value).unwrap();
    let path = temp.path().join("thumb.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    // Before saving there is no disk build fallback. Use the existing buffers.
    let live = core
        .project_mesh_thumbnail(&opened.workspace_id, "thumb.cadpad#$native/tower", 64)
        .await
        .unwrap();
    assert_eq!(live["size"], 64);
    let directory = temp.path().join("thumb-project");
    core.save_project_folder(&opened.workspace_id, &revision, Some(directory.clone()))
        .await
        .unwrap();
    let reopened = core.open_project(directory.clone(), "test").await.unwrap();
    let project = core.get_project(&reopened.workspace_id).await.unwrap();
    let _revision = project["revision"].as_str().unwrap().to_string();
    let thumb = core
        .project_mesh_thumbnail(&reopened.workspace_id, "thumb.cadpad#$native", 64)
        .await
        .unwrap();
    assert_eq!(thumb["size"], 64);
    let pixels = thumb["pixels"].as_str().unwrap();
    assert!(pixels.len() > 64);
    // Part rows use the same native renderer, restricted to one occurrence.
    let part = core
        .project_mesh_thumbnail(&reopened.workspace_id, "thumb.cadpad#$native/tower", 64)
        .await
        .unwrap();
    assert_eq!(part["path"], "thumb.cadpad#$native/tower");
    assert_eq!(part["size"], 64);
    assert!(part["pixels"].as_str().unwrap().len() > 64);
    assert_ne!(part["pixels"], thumb["pixels"]);
}

/// Previews of a model that was never built here, as in a freshly opened project.
#[tokio::test]
async fn unbuilt_previews_share_one_build_and_outlive_other_edits() {
    let temp = tempfile::tempdir().unwrap();
    let mut value = native_document::plate();
    value["parts"].as_array_mut().unwrap().push(json!({
        "id":"part:tower","name":"tower","features":[
            {"id":"feat:tower","kind":"box","params":{"size":[20,20,20],"at":[200,0,0]}}
        ]
    }));
    value["occurrences"].as_array_mut().unwrap().push(json!({
        "id":"occ:tower","name":"tower","part":"part:tower"
    }));
    value["outputs"][0]["occurrences"]
        .as_array_mut()
        .unwrap()
        .push(json!("occ:tower"));
    let plate = value["occurrences"][0]["name"].as_str().unwrap().to_owned();
    let document = cadpad_core::native::Document::from_value(value.clone()).unwrap();
    let source = temp.path().join("thumb.cadpad");
    cadpad_core::native::project::save(&source, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&source, "test").await.unwrap();
    let built = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let directory = temp.path().join("project");
    core.save_project_folder(
        &opened.workspace_id,
        &built.resulting_revision.unwrap(),
        Some(directory.clone()),
    )
    .await
    .unwrap();
    let workspace = core
        .open_project(directory.clone(), "test")
        .await
        .unwrap()
        .workspace_id;
    let edit = |size: f64| {
        let mut value = value.clone();
        value["parts"].as_array_mut().unwrap().last_mut().unwrap()["features"][0]["params"]["size"] =
            json!([size, 20, 20]);
        let document = cadpad_core::native::Document::from_value(value).unwrap();
        cadpad_core::native::project::save(&directory.join("thumb.cadpad"), &document).unwrap();
    };
    // The saved file no longer matches anything built, so previews need a build.
    edit(30.0);
    let preview = |part: &str, size: u32| {
        let (core, workspace) = (core.clone(), workspace.clone());
        let path = format!("thumb.cadpad#$native/{part}");
        async move { core.project_mesh_thumbnail(&workspace, &path, size).await }
    };
    // A cold Export request should show a row-sized image before the full
    // preview, and make the same image available to the assistant picker.
    let model = "thumb.cadpad#$native";
    let small = std::sync::Mutex::new(None);
    let full = core
        .project_mesh_thumbnail_with_progress(&workspace, model, 256, |image| {
            assert_eq!(image["partial"], true);
            if image["size"] == 80 {
                *small.lock().unwrap() = Some(image["pixels"].clone());
            }
        })
        .await
        .unwrap();
    assert_eq!(full["size"], 256);
    let row = core.project_mesh_thumbnail(&workspace, model, 80).await.unwrap();
    assert_eq!(small.into_inner().unwrap().unwrap(), row["pixels"]);

    edit(35.0);
    // The large preview can offer a row image without waiting on the row request.
    let dismissed = tokio::spawn(preview("tower", 80));
    let (row, large) = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(preview(&plate, 80), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            dismissed.abort();
            preview(&plate, 256).await
        })
    })
    .await
    .expect("previews of one part in two sizes waited for each other");
    assert_eq!(row.unwrap()["size"], 80);
    assert_eq!(large.unwrap()["size"], 256);

    let stored = || {
        std::fs::read_dir(temp.path().join("app/thumbnails"))
            .unwrap()
            .count()
    };
    let before = stored();
    edit(40.0);
    preview(&plate, 80).await.unwrap();
    assert_eq!(stored(), before, "an edit elsewhere drew this part again");
    preview("tower", 80).await.unwrap();
    assert_eq!(stored(), before + 1, "a row should render only its own size");
}

/// A part's preview needs only that part, not the rest of its model.
#[tokio::test]
async fn unbuilt_part_previews_survive_another_parts_failure() {
    let temp = tempfile::tempdir().unwrap();
    // The fillet compiles, and fails only when the worker builds it.
    let document = cadpad_core::native::Document::from_value(json!({
        "schema":"cadpad.native/1","version":1,"name":"Half bad","units":"mm",
        "parts":[
            {"id":"part:good","name":"good","features":[
                {"id":"feat:good","kind":"box","params":{"size":[20,20,20]}}
            ]},
            {"id":"part:bad","name":"bad","features":[
                {"id":"feat:base","kind":"box","params":{"size":[20,20,10],"anchor":"corner"}},
                {"id":"feat:round","kind":"fillet","params":{"radius":50,"edges":"vertical"}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:good","name":"good","part":"part:good"},
            {"id":"occ:bad","name":"bad","part":"part:bad"}
        ],
        "outputs":[{"id":"out:all","occurrences":["occ:good","occ:bad"]}]
    }))
    .unwrap();
    let source = temp.path().join("plate.cadpad");
    let plate = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    cadpad_core::native::project::save(&source, &plate).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&source, "test").await.unwrap();
    let built = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let directory = temp.path().join("project");
    core.save_project_folder(
        &opened.workspace_id,
        &built.resulting_revision.unwrap(),
        Some(directory.clone()),
    )
    .await
    .unwrap();
    // This model was never built.
    cadpad_core::native::project::save(&directory.join("half.cadpad"), &document).unwrap();
    let workspace = core
        .open_project(directory, "test")
        .await
        .unwrap()
        .workspace_id;
    let preview = |part: &str| {
        let (core, workspace) = (core.clone(), workspace.clone());
        let path = format!("half.cadpad#$native{part}");
        async move { core.project_mesh_thumbnail(&workspace, &path, 64).await }
    };
    let (good, bad, model) = tokio::join!(preview("/good"), preview("/bad"), preview(""));
    assert_eq!(good.unwrap()["size"], 64);
    for error in [bad.unwrap_err(), model.unwrap_err()] {
        assert!(error.to_string().contains("feat:round"), "{error}");
    }
}

#[tokio::test]
async fn native_primitives_cover_box_cylinder_sphere_and_cone() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Primitives", "units": "mm",
        "parts": [
            {"id": "part:box", "name": "box",
             "features": [{"id": "feat:box", "kind": "box", "params": {"size": [10, 20, 30]}}]},
            {"id": "part:cylinder", "name": "cylinder",
             "features": [{"id": "feat:cyl", "kind": "cylinder", "params": {"diameter": 10, "height": 20}}]},
            {"id": "part:sphere", "name": "sphere",
             "features": [{"id": "feat:sphere", "kind": "sphere", "params": {"diameter": 12}}]},
            {"id": "part:cone", "name": "cone",
             "features": [{"id": "feat:cone", "kind": "cone",
                            "params": {"bottom_diameter": 20, "top_diameter": 0, "height": 15}}]}
        ],
        "occurrences": [
            {"id": "occ:box", "name": "box", "part": "part:box"},
            {"id": "occ:cylinder", "name": "cylinder", "part": "part:cylinder", "position": [40, 0, 0]},
            {"id": "occ:sphere", "name": "sphere", "part": "part:sphere", "position": [80, 0, 0]},
            {"id": "occ:cone", "name": "cone", "part": "part:cone", "position": [120, 0, 0]}
        ],
        "outputs": [{"id": "out:all", "occurrences": ["occ:box", "occ:cylinder", "occ:sphere", "occ:cone"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("primitives.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 4);
    let volume = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()["volume"]
            .as_f64()
            .unwrap()
    };
    assert!((volume("box") - 6000.0).abs() < 1e-6);
    assert!((volume("cylinder") - std::f64::consts::PI * 25.0 * 20.0).abs() < 1e-4);
    assert!((volume("sphere") - std::f64::consts::PI * 216.0 * 4.0 / 3.0).abs() < 1e-3);
    assert!((volume("cone") - std::f64::consts::PI * 100.0 * 15.0 / 3.0).abs() < 1e-3);
    let step = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    let bytes = core
        .artifact(
            &opened.workspace_id,
            &revision,
            step["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    assert!(
        String::from_utf8(bytes)
            .unwrap()
            .matches("MANIFOLD_SOLID_BREP")
            .count()
            >= 4
    );
}

#[tokio::test]
async fn native_worker_runs_inside_the_guardian_containment() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::native().unwrap();
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("contained.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let export = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    assert!(export["bytes"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn native_rebuild_is_deterministic_and_recovers_after_worker_eviction() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("stable.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let first_project = core.get_project(&opened.workspace_id).await.unwrap();
    let fingerprint = first_project["model"]["parts"][0]["geometry_fingerprint"].clone();
    // Opening the saved folder creates a new workspace and a new worker.
    let directory = temp.path().join("stable-project");
    core.save_project_folder(&opened.workspace_id, &revision, Some(directory.clone()))
        .await
        .unwrap();
    let reopened = core.open_project(directory.clone(), "test").await.unwrap();
    let second = build(
        &core,
        &reopened.workspace_id,
        &reopened.base_revision,
        &reopened.draft.id,
    )
    .await;
    let second_revision = second.resulting_revision.unwrap();
    let second_project = core.get_project(&reopened.workspace_id).await.unwrap();
    assert_eq!(
        second_project["model"]["parts"][0]["geometry_fingerprint"],
        fingerprint
    );
    // A forced rebuild of the committed inputs produces the same contract.
    let job = core
        .rebuild(&reopened.workspace_id, &second_revision, "test")
        .await
        .unwrap();
    let job = core
        .wait_job(
            &reopened.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let rebuilt = core.get_project(&reopened.workspace_id).await.unwrap();
    assert_eq!(
        rebuilt["model"]["parts"][0]["geometry_fingerprint"],
        fingerprint
    );
}

#[tokio::test]
async fn native_incremental_and_clean_builds_agree_after_randomized_edits() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let mut value = native_document::plate();
    value["parts"].as_array_mut().unwrap().push(json!({
        "id":"part:tower","name":"tower","features":[
            {"id":"feat:tower","kind":"box","params":{"size":[20,20,20],"at":[200,0,0]}}
        ]
    }));
    value["occurrences"].as_array_mut().unwrap().push(json!({
        "id":"occ:tower","name":"tower","part":"part:tower"
    }));
    value["outputs"][0]["occurrences"]
        .as_array_mut()
        .unwrap()
        .push(json!("occ:tower"));
    let document = cadpad_core::native::Document::from_value(value).unwrap();
    let path = temp.path().join("incremental.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let mut revision = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await
    .resulting_revision
    .unwrap();
    // Deterministic pseudo-random parameter walk.
    let mut state = 0x2f6e2b1u64;
    for index in 0..10 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let hole = 4.5 + ((state >> 33) % 7) as f64;
        let digest = core
            .native_document(&opened.workspace_id, &revision)
            .await
            .unwrap()["document_digest"]
            .as_str()
            .unwrap()
            .to_string();
        let edit: cadpad_core::native::Edit = serde_json::from_value(json!({
            "kind":"set_parameter","name":"hole","value":hole
        }))
        .unwrap();
        let (_, _, job) = core
            .edit_native(
                &opened.workspace_id,
                &revision,
                Some(&digest),
                edit,
                true,
                "test",
            )
            .await
            .unwrap();
        let job = core
            .wait_job(
                &opened.workspace_id,
                &job.unwrap().id,
                Duration::from_secs(120),
                "test",
            )
            .await
            .unwrap();
        assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
        let current = core.get_project(&opened.workspace_id).await.unwrap();
        revision = current["revision"].as_str().unwrap().to_string();
        // H09: editing the plate restores the unrelated tower's immutable
        // BRep from the shared shape cache instead of rebuilding it.
        let cache = &current["model"]["cache"];
        assert!(
            cache["solid_hits"].as_i64().unwrap_or(0) >= 1,
            "unrelated branch should stay cached: {cache}"
        );
        assert!(
            cache["solid_hits"].as_i64().unwrap_or(0) + cache["solid_misses"].as_i64().unwrap_or(0)
                >= 2,
            "both parts should be accounted for: {cache}"
        );
        if index == 4 {
            // Pose-only edits must not change the solid fingerprint.
            let before = core.get_project(&opened.workspace_id).await.unwrap();
            let fingerprint = before["model"]["parts"][0]["geometry_fingerprint"].clone();
            let digest = core
                .native_document(&opened.workspace_id, &revision)
                .await
                .unwrap()["document_digest"]
                .as_str()
                .unwrap()
                .to_string();
            let edit: cadpad_core::native::Edit = serde_json::from_value(json!({
                "kind":"update_occurrence",
                "occurrence":{"id":"occ:plate","name":"plate","part":"part:plate","position":[12,7,3]}
            }))
            .unwrap();
            let (_, _, job) = core
                .edit_native(
                    &opened.workspace_id,
                    &revision,
                    Some(&digest),
                    edit,
                    true,
                    "test",
                )
                .await
                .unwrap();
            let job = core
                .wait_job(
                    &opened.workspace_id,
                    &job.unwrap().id,
                    Duration::from_secs(120),
                    "test",
                )
                .await
                .unwrap();
            assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
            revision = core.get_project(&opened.workspace_id).await.unwrap()["revision"]
                .as_str()
                .unwrap()
                .to_string();
            let after = core.get_project(&opened.workspace_id).await.unwrap();
            assert_eq!(
                after["model"]["parts"][0]["geometry_fingerprint"],
                fingerprint
            );
            assert_eq!(
                after["model"]["parts"][0]["position"],
                json!([12.0, 7.0, 3.0])
            );
            // Pose-only edits restore both solids from the shape cache.
            let cache = &after["model"]["cache"];
            assert!(
                cache["solid_hits"].as_i64().unwrap_or(0) >= 2,
                "pose-only edit should reuse solids: {cache}"
            );
            assert_eq!(cache["solid_misses"].as_i64().unwrap_or(-1), 0, "{cache}");
        }
    }
    let incremental = core.get_project(&opened.workspace_id).await.unwrap();
    let fingerprint = incremental["model"]["parts"][0]["geometry_fingerprint"].clone();
    let volume = incremental["model"]["parts"][0]["volume"].clone();
    let features = incremental["model"]["parts"][0]["features"].clone();

    // Force a clean build of the committed inputs on the same revision.
    let job = core
        .rebuild(&opened.workspace_id, &revision, "test")
        .await
        .unwrap();
    let job = core
        .wait_job(
            &opened.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let rebuilt = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(
        rebuilt["model"]["parts"][0]["geometry_fingerprint"],
        fingerprint
    );
    assert_eq!(rebuilt["model"]["parts"][0]["volume"], volume);
    assert_eq!(rebuilt["model"]["parts"][0]["features"], features);

    // Reopen in a fresh worker and confirm the same result survives restart.
    let directory = temp.path().join("incremental-project");
    let saved = rebuilt["revision"].as_str().unwrap().to_string();
    core.save_project_folder(&opened.workspace_id, &saved, Some(directory.clone()))
        .await
        .unwrap();
    let reopened = core.open_project(directory.clone(), "test").await.unwrap();
    build(
        &core,
        &reopened.workspace_id,
        &reopened.base_revision,
        &reopened.draft.id,
    )
    .await;
    let clean = core.get_project(&reopened.workspace_id).await.unwrap();
    assert_eq!(
        clean["model"]["parts"][0]["geometry_fingerprint"],
        fingerprint
    );
    assert_eq!(clean["model"]["parts"][0]["volume"], volume);
    assert_eq!(clean["model"]["parts"][0]["features"], features);
    assert_eq!(
        clean["model"]["parts"][0]["position"],
        json!([12.0, 7.0, 3.0])
    );
}

#[tokio::test]
async fn native_named_frames_rotate_and_translate_occurrences_exactly() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Framed", "units": "mm",
        "frames": {
            "frame:assembly": {"name": "assembly", "origin": [100, 50, 0], "rotation": [0, 0, 90]}
        },
        "parts": [{"id":"part:body","name":"body","features":[
            {"id":"feat:box","kind":"box","params":{"size":[10,20,5]}}
        ]}],
        "occurrences": [{"id":"occ:body","name":"body","part":"part:body","frame":"frame:assembly"}],
        "outputs": [{"id":"out:body","occurrences":["occ:body"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("framed.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];
    for (actual, expected) in part["bounds"]["size"]
        .as_array()
        .unwrap()
        .iter()
        .zip([20.0, 10.0, 5.0])
    {
        assert!(
            (actual.as_f64().unwrap() - expected).abs() < 1e-6,
            "{actual}"
        );
    }
    assert_eq!(part["position"], json!([100.0, 50.0, 0.0]));
    let min = part["bounds"]["min"].as_array().unwrap();
    let max = part["bounds"]["max"].as_array().unwrap();
    assert!((min[0].as_f64().unwrap() + 20.0).abs() < 1e-6, "{min:?}");
    assert!((max[0].as_f64().unwrap()).abs() < 1e-6, "{max:?}");
    let step = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    let bytes = core
        .artifact(
            &opened.workspace_id,
            &revision,
            step["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    assert!(bytes.len() > 0);
}

#[tokio::test]
async fn native_nested_occurrences_compose_parent_pose() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Nested", "units": "mm",
        "parts": [
            {"id":"part:base","name":"base","features":[{"id":"feat:base","kind":"box","params":{"size":[40,20,5]}}]},
            {"id":"part:pin","name":"pin","features":[{"id":"feat:pin","kind":"box","params":{"size":[4,4,10]}}]}
        ],
        "occurrences": [
            {"id":"occ:base","name":"base","part":"part:base","position":[100,0,0],"rotation":[0,0,90]},
            {"id":"occ:pin","name":"pin","part":"part:pin","parent":"occ:base","position":[10,0,5],"fastener":{"kind":"bolt","size":"M4","length":16,"mates":["occ:base"]}}
        ],
        "outputs": [{"id":"out:main","occurrences":["occ:base","occ:pin"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("nested.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{first:?}");
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let pin = parts.iter().find(|part| part["name"] == "pin").unwrap();
    let position = pin["position"].as_array().unwrap();
    assert!(
        (position[0].as_f64().unwrap() - 100.0).abs() < 1e-4
            && (position[1].as_f64().unwrap() - 10.0).abs() < 1e-4
            && (position[2].as_f64().unwrap() - 5.0).abs() < 1e-4,
        "{pin:?}"
    );
    assert_eq!(
        pin["fastener"],
        json!({"kind":"bolt","size":"M4","length":16.0,"mates":["occ:base"]})
    );
    let revision = first.resulting_revision.unwrap();
    let exported = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    let min = exported["bounds"]["min"].as_array().unwrap();
    let max = exported["bounds"]["max"].as_array().unwrap();
    // Parent at x=100 with Rz90; assembly must not collapse to the origin.
    assert!(
        min[0].as_f64().unwrap() > 70.0 && max[0].as_f64().unwrap() > 95.0,
        "exported STEP lost world translation: {exported}"
    );
    assert_eq!(exported["occurrences"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn native_pose_only_edits_reuse_solid_fingerprints() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("pose.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let fingerprint = project["model"]["parts"][0]["geometry_fingerprint"].clone();
    let effective = core
        .native_document(&opened.workspace_id, &revision)
        .await
        .unwrap();
    let digest = effective["document_digest"].as_str().unwrap().to_owned();
    let mut occurrence = document.occurrences[0].clone();
    occurrence.position = vec![json!(25.0), json!(10.0), json!(0.0)];
    let (_, _, job) = core
        .edit_native(
            &opened.workspace_id,
            &revision,
            Some(&digest),
            cadpad_core::native::Edit::UpdateOccurrence { occurrence },
            true,
            "test",
        )
        .await
        .unwrap();
    let job = job.expect("pose edit should start a build");
    let done = core
        .wait_job(
            &opened.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(done.state, JobState::Succeeded, "{:?}", done.diagnostics);
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(
        project["model"]["parts"][0]["geometry_fingerprint"], fingerprint,
        "pose-only edit rebuilt solid geometry"
    );
    assert_eq!(
        project["model"]["parts"][0]["position"],
        json!([25.0, 10.0, 0.0])
    );
}

#[tokio::test]
async fn native_step_import_reads_a_managed_asset_as_exact_solid() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let core = core(temp.path()).await;
    let plate = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let plate_path = temp.path().join("source.cadpad");
    cadpad_core::native::project::save(&plate_path, &plate).unwrap();
    let opened = core.open_native(&plate_path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let exported = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    let step_bytes = core
        .artifact(
            &opened.workspace_id,
            &revision,
            exported["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    let project = temp.path().join("imported");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    std::fs::write(project.join("assets/plate.step"), &step_bytes).unwrap();
    let imported = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Imported", "units": "mm",
        "assets": {"plate.step": {"path": "plate.step", "kind": "step"}},
        "parts": [{"id":"part:imported","name":"imported","features":[
            {"id":"feat:import","kind":"step_import","params":{"asset":"plate.step"}}
        ]}],
        "occurrences": [{"id":"occ:imported","name":"imported","part":"part:imported"}],
        "outputs": [{"id":"out:imported","occurrences":["occ:imported"],"formats":["step","stl"]}]
    });
    cadpad_core::native::project::save(
        &project.join("imported.cadpad"),
        &cadpad_core::native::Document::from_value(imported).unwrap(),
    )
    .unwrap();
    let opened = core
        .open_native(&project.join("imported.cadpad"), "test")
        .await
        .unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let built = core.get_project(&opened.workspace_id).await.unwrap();
    let expected = 100.0 * 60.0 * 5.0 - std::f64::consts::PI * 25.0 * 5.0;
    assert!(
        (built["model"]["parts"][0]["volume"].as_f64().unwrap() - expected).abs() < 1e-6 * expected
    );
    assert!(
        !built["model"]["parts"][0]["features"]["feat:import/body"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let step_meta = &built["model"]["parts"][0]["step_imports"]["feat:import"];
    assert_eq!(step_meta["asset"], "plate.step");
    assert!(
        step_meta["imported_roots"].as_i64().unwrap_or(0) >= 1,
        "XCAF should report at least one free shape: {step_meta}"
    );
    assert!(
        step_meta["hierarchy"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "XCAF hierarchy should list at least one named root: {step_meta}"
    );
    let exported = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STL","pose_version":0}),
        )
        .await
        .unwrap();
    assert!(exported["bytes"].as_u64().unwrap() > 84);

    // A corrupt or missing asset fails the build with a diagnostic, never a
    // silent empty shape.
    std::fs::write(project.join("assets/plate.step"), b"not a STEP file").unwrap();
    let corrupted = cadpad_core::native::project::read(&project.join("imported.cadpad"))
        .unwrap()
        .compile()
        .unwrap();
    assert_eq!(corrupted.plan.parts[0].features[0].kind, "step_import");
    let reopened = core
        .open_native(&project.join("imported.cadpad"), "test")
        .await
        .unwrap();
    let job = core
        .build(
            &reopened.workspace_id,
            &reopened.base_revision,
            &reopened.draft.id,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &reopened.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert!(
        job.diagnostics["message"]
            .as_str()
            .unwrap()
            .contains("STEP")
    );
}

#[tokio::test]
async fn native_step_import_preserves_named_assembly_hierarchy() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Two body","units":"mm",
        "parts":[
            {"id":"part:plate","name":"plate","features":[
                {"id":"feat:base","kind":"box","params":{"size":[40,20,4]}}
            ]},
            {"id":"part:pin","name":"pin","features":[
                {"id":"feat:cyl","kind":"cylinder","params":{"diameter":8,"height":12}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:plate","name":"plate","part":"part:plate"},
            {"id":"occ:pin","name":"pin","part":"part:pin","position":[20,10,4],"color":[0.2,0.4,0.8]}
        ],
        "outputs":[{"id":"out:assy","occurrences":["occ:plate","occ:pin"],"formats":["step"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("two-body.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let exported = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    let step_bytes = core
        .artifact(
            &opened.workspace_id,
            &revision,
            exported["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    let project = temp.path().join("named-import");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    std::fs::write(project.join("assets/assembly.step"), &step_bytes).unwrap();
    let imported = json!({
        "schema":"cadpad.native/1","version":1,"name":"Named import","units":"mm",
        "assets":{"assembly.step":{"path":"assembly.step","kind":"step"}},
        "parts":[{"id":"part:imported","name":"imported","features":[
            {"id":"feat:import","kind":"step_import","params":{"asset":"assembly.step"}}
        ]}],
        "occurrences":[{"id":"occ:imported","name":"imported","part":"part:imported"}],
        "outputs":[{"id":"out:imported","occurrences":["occ:imported"]}]
    });
    cadpad_core::native::project::save(
        &project.join("imported.cadpad"),
        &cadpad_core::native::Document::from_value(imported).unwrap(),
    )
    .unwrap();
    let opened = core
        .open_native(&project.join("imported.cadpad"), "test")
        .await
        .unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{:?}", first.diagnostics);
    let built = core.get_project(&opened.workspace_id).await.unwrap();
    let meta = &built["model"]["parts"][0]["step_imports"]["feat:import"];
    assert!(
        meta["imported_roots"].as_i64().unwrap_or(0) >= 2,
        "assembly STEP should expose both free shapes: {meta}"
    );
    let hierarchy = meta["hierarchy"].as_array().unwrap();
    let names: Vec<&str> = hierarchy
        .iter()
        .filter_map(|node| node["name"].as_str())
        .collect();
    assert!(
        names.iter().any(|name| *name == "plate"),
        "hierarchy should retain plate name: {meta}"
    );
    assert!(
        names.iter().any(|name| *name == "pin"),
        "hierarchy should retain pin name: {meta}"
    );
    let plate_vol = 40.0 * 20.0 * 4.0;
    let pin_vol = std::f64::consts::PI * 16.0 * 12.0;
    let volume = built["model"]["parts"][0]["volume"].as_f64().unwrap();
    assert!(
        (volume - (plate_vol + pin_vol)).abs() < 1e-2 * (plate_vol + pin_vol),
        "imported compound volume {volume} vs {}",
        plate_vol + pin_vol
    );
    // A named leaf can be imported as its own editable replacement part while
    // the managed STEP asset and its provenance stay unchanged.
    let selected = json!({
        "schema":"cadpad.native/1","version":1,"name":"Selected import","units":"mm",
        "assets":{"assembly.step":{"path":"assembly.step","kind":"step"}},
        "parts":[{"id":"part:imported","name":"imported","features":[
            {"id":"feat:import","kind":"step_import","params":{"asset":"assembly.step","component":"pin"}}
        ]}],
        "occurrences":[{"id":"occ:imported","name":"imported","part":"part:imported"}],
        "outputs":[{"id":"out:imported","occurrences":["occ:imported"]}]
    });
    let selected_path = project.join("selected.cadpad");
    cadpad_core::native::project::save(
        &selected_path,
        &cadpad_core::native::Document::from_value(selected).unwrap(),
    )
    .unwrap();
    let opened = core.open_native(&selected_path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{:?}", first.diagnostics);
    let built = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &built["model"]["parts"][0];
    let volume = part["volume"].as_f64().unwrap();
    assert!(
        (volume - pin_vol).abs() < 1e-2 * pin_vol,
        "selected component volume {volume} vs {pin_vol}"
    );
    let meta = &part["step_imports"]["feat:import"];
    assert_eq!(meta["selected_component"], "pin");
    assert_eq!(meta["asset"], "assembly.step");
    assert!(
        meta["hierarchy"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["name"] == "pin" && node["color"].is_array()),
        "STEPCAF hierarchy should carry per-component colors: {meta}"
    );
}

#[tokio::test]
async fn native_profiles_extrude_and_revolve_closed_shapes() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Profiles","units":"mm",
        "parts":[
            {"id":"part:rect","name":"rect","features":[{"id":"feat:rect","kind":"extrude",
                "params":{"profile":{"kind":"rectangle","size":[20,10]},"height":5}}]},
            {"id":"part:circle","name":"circle","features":[{"id":"feat:circle","kind":"extrude",
                "params":{"profile":{"kind":"circle","diameter":10},"height":5,"at":[30,0,0]}}]},
            {"id":"part:ring","name":"ring","features":[{"id":"feat:ring","kind":"revolve",
                "params":{"profile":{"kind":"rectangle","size":[10,10],"center":[25,0]},"angle":360,"at":[0,0,0]}}]},
            {"id":"part:poly","name":"poly","features":[{"id":"feat:poly","kind":"extrude",
                "params":{"profile":{"kind":"polygon","points":[[0,0],[10,0],[0,10]]},"height":5}}]},
            {"id":"part:slot","name":"slot","features":[{"id":"feat:slot","kind":"extrude",
                "params":{"profile":{"kind":"slot","length":30,"width":10},"height":5}}]}
        ],
        "occurrences":[
            {"id":"occ:rect","name":"rect","part":"part:rect"},
            {"id":"occ:circle","name":"circle","part":"part:circle","position":[30,0,0]},
            {"id":"occ:ring","name":"ring","part":"part:ring","position":[80,0,0]},
            {"id":"occ:poly","name":"poly","part":"part:poly","position":[130,0,0]},
            {"id":"occ:slot","name":"slot","part":"part:slot","position":[160,0,0]}
        ],
        "outputs":[{"id":"out:profiles","occurrences":["occ:rect","occ:circle","occ:ring","occ:poly","occ:slot"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("profiles.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let volume = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()["volume"]
            .as_f64()
            .unwrap()
    };
    assert!((volume("rect") - 1000.0).abs() < 1e-6);
    assert!((volume("circle") - std::f64::consts::PI * 25.0 * 5.0).abs() < 1e-4);
    assert!((volume("ring") - std::f64::consts::PI * 500.0 * 10.0).abs() < 1e-2);
    assert!((volume("poly") - 250.0).abs() < 1e-6);
    let slot_area = 20.0 * 10.0 + std::f64::consts::PI * 25.0;
    assert!((volume("slot") - slot_area * 5.0).abs() < 1e-2);
    assert_eq!(
        parts[0]["features"]["feat:rect/start"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        parts[0]["features"]["feat:rect/end"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        !parts[0]["features"]["feat:rect/side"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let step = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    assert!(step["bytes"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn native_sweep_follows_a_polyline_path() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Sweep","units":"mm",
        "parts":[
            {"id":"part:tube","name":"tube","features":[{
                "id":"feat:sweep","kind":"sweep",
                "params":{
                    "profile":{"kind":"circle","diameter":10},
                    "path":[[0,0,0],[0,0,40]]
                }
            }]},
            {"id":"part:elbow","name":"elbow","features":[{
                "id":"feat:elbow","kind":"sweep",
                "params":{
                    "profile":{"kind":"circle","diameter":6},
                    "path":[[0,0,0],[0,0,15],[15,0,15]]
                }
            }]}
        ],
        "occurrences":[
            {"id":"occ:tube","name":"tube","part":"part:tube"},
            {"id":"occ:elbow","name":"elbow","part":"part:elbow","position":[50,0,0]}
        ],
        "outputs":[{"id":"out:sweep","occurrences":["occ:tube","occ:elbow"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("sweep.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{first:?}");
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let tube = parts
        .iter()
        .find(|part| part["instance_id"] == "tube")
        .unwrap();
    let elbow = parts
        .iter()
        .find(|part| part["instance_id"] == "elbow")
        .unwrap();
    let expected = std::f64::consts::PI * 25.0 * 40.0;
    assert!(
        (tube["volume"].as_f64().unwrap() - expected).abs() < 1e-2 * expected,
        "volume {} != {expected}",
        tube["volume"]
    );
    assert!(elbow["volume"].as_f64().unwrap() > 0.0, "{elbow:?}");
    assert!(
        !tube["features"]["feat:sweep/side"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn native_nested_profile_loops_and_arcs_extrude_exactly() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Loops","units":"mm",
        "parts":[
            {"id":"part:loops","name":"loops","features":[{"id":"feat:loops","kind":"extrude",
                "params":{
                    "profile":{"kind":"rectangle","size":[40,30],"holes":[
                        {"kind":"circle","diameter":10},
                        {"kind":"polygon","points":[[-15,-10],[-15,-5],[-10,-5],[-10,-10]]},
                        {"kind":"slot","length":12,"width":4,"center":[10,5]}
                    ]},
                    "height":5
                }}]},
            {"id":"part:arc","name":"arc","features":[{"id":"feat:arc","kind":"extrude",
                "params":{
                    "profile":{"kind":"polygon","points":[[0,0],[20,0],[20,20],[0,20]],"bulges":[0,0,0,-1]},
                    "height":5
                }}]}
        ],
        "occurrences":[
            {"id":"occ:loops","name":"loops","part":"part:loops"},
            {"id":"occ:arc","name":"arc","part":"part:arc","position":[50,0,0]}
        ],
        "outputs":[{"id":"out:loops","occurrences":["occ:loops","occ:arc"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("loops.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let volume = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()["volume"]
            .as_f64()
            .unwrap()
    };
    let slot_area = 12.0 * 4.0 - 16.0 + std::f64::consts::PI * 4.0;
    let expected_loops = (40.0 * 30.0 - std::f64::consts::PI * 25.0 - 25.0 - slot_area) * 5.0;
    assert!(
        (volume("loops") - expected_loops).abs() < 1e-3 * expected_loops,
        "volume {} != {expected_loops}",
        volume("loops")
    );
    let expected_arc = (400.0 + std::f64::consts::PI * 50.0) * 5.0;
    assert!(
        (volume("arc") - expected_arc).abs() < 1e-3 * expected_arc,
        "volume {} != {expected_arc}",
        volume("arc")
    );
    let part = parts
        .iter()
        .find(|part| part["instance_id"] == "loops")
        .unwrap();
    assert!(part["face_count"].as_u64().unwrap() >= 9, "{part}");
    let step = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    assert!(step["bytes"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn native_loft_and_symmetric_extrusion_build_exact_solids() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Loft","units":"mm",
        "parts":[
            {"id":"part:frustum","name":"frustum","features":[{
                "id":"feat:loft","kind":"loft",
                "params":{"sections":[
                    {"profile":{"kind":"circle","diameter":20},"at":[0,0,0]},
                    {"profile":{"kind":"circle","diameter":10},"at":[0,0,40]}
                ]}
            }]},
            {"id":"part:slab","name":"slab","features":[{
                "id":"feat:sym","kind":"extrude",
                "params":{
                    "profile":{"kind":"rectangle","size":[10,10]},
                    "height":20,
                    "symmetric":true
                }
            }]}
        ],
        "occurrences":[
            {"id":"occ:frustum","name":"frustum","part":"part:frustum"},
            {"id":"occ:slab","name":"slab","part":"part:slab","position":[50,0,0]}
        ],
        "outputs":[{"id":"out:loft","occurrences":["occ:frustum","occ:slab"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("loft.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{first:?}");
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let frustum = parts
        .iter()
        .find(|part| part["instance_id"] == "frustum")
        .unwrap();
    let slab = parts
        .iter()
        .find(|part| part["instance_id"] == "slab")
        .unwrap();
    let expected = std::f64::consts::PI / 3.0 * 40.0 * (100.0 + 50.0 + 25.0);
    assert!(
        (frustum["volume"].as_f64().unwrap() - expected).abs() < 1e-2 * expected,
        "volume {} != {expected}",
        frustum["volume"]
    );
    assert!(
        (slab["volume"].as_f64().unwrap() - 2000.0).abs() < 1.0,
        "{slab:?}"
    );
    let bounds = &slab["bounds"];
    assert!(
        bounds["min"][2].as_f64().unwrap() < -9.0 && bounds["max"][2].as_f64().unwrap() > 9.0,
        "symmetric extrusion should span ±10 mm: {bounds:?}"
    );
    assert!(
        !frustum["features"]["feat:loft/side"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn native_through_extrude_cut_clears_the_solid() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"ThroughCut","units":"mm",
        "parts":[{"id":"part:block","name":"block","features":[
            {"id":"feat:base","kind":"box","params":{"size":[40,40,20],"anchor":"corner"}},
            {"id":"feat:slot","kind":"extrude","operation":"cut","params":{
                "profile":{"kind":"rectangle","size":[10,10]},
                "at":[20,20,20],
                "axis":"-z",
                "through":true
            }}
        ]}],
        "occurrences":[{"id":"occ:block","name":"block","part":"part:block"}],
        "outputs":[{"id":"out:block","occurrences":["occ:block"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("through.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{first:?}");
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];
    assert!(
        (part["volume"].as_f64().unwrap() - 30000.0).abs() < 1.0,
        "through cut should remove 10x10x20: {part:?}"
    );
}

#[tokio::test]
async fn native_until_extrude_stops_at_existing_plane() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    // Cut from the top face down until the bottom plane (exact depth, no margin).
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Until","units":"mm",
        "parts":[{"id":"part:block","name":"block","features":[
            {"id":"feat:base","kind":"box","params":{"size":[40,40,20],"anchor":"corner"}},
            {"id":"feat:pocket","kind":"extrude","operation":"cut","params":{
                "profile":{"kind":"rectangle","size":[10,10]},
                "at":[20,20,20],
                "axis":"-z",
                "until":"bottom"
            }}
        ]}],
        "occurrences":[{"id":"occ:block","name":"block","part":"part:block"}],
        "outputs":[{"id":"out:block","occurrences":["occ:block"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("until.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{first:?}");
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];
    assert!(
        (part["volume"].as_f64().unwrap() - 30000.0).abs() < 1.0,
        "until bottom should remove 10x10x20: {}",
        part["volume"]
    );
}

#[tokio::test]
async fn native_display_repair_restores_buffers_without_advancing_history() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("repair.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let handle = project["model"]["parts"][0]["mesh"]["buffers"]["vertices"]["handle"]
        .as_str()
        .unwrap()
        .to_string();
    let artifact = temp
        .path()
        .join("app/artifacts")
        .join(&opened.workspace_id)
        .join(&revision)
        .join(&handle);
    assert!(artifact.is_file());
    std::fs::remove_file(&artifact).unwrap();
    let job = core
        .repair_display(
            "test",
            cadpad_core::recovery::RepairDisplay {
                workspace_id: opened.workspace_id.clone(),
                revision: revision.clone(),
            },
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &opened.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    assert!(artifact.is_file(), "display buffer was not restored");
    let repaired = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(repaired["revision"], revision);
    assert!(repaired["display_error"].is_null());
}

#[tokio::test]
async fn native_entries_and_legacy_python_files_share_a_mixed_project_catalog() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("mixed");
    std::fs::create_dir_all(&directory).unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    cadpad_core::native::project::save(&directory.join("plate.cadpad"), &document).unwrap();
    cadpad_core::native::project::save(&directory.join("plate-copy.cadpad"), &document).unwrap();
    std::fs::write(
        directory.join("legacy.py"),
        "import cadquery as cq\ndef build(context):\n    context.show(cq.Workplane().box(10,10,10), name='legacy')\n",
    )
    .unwrap();
    cadpad_core::portable::initialize_folder(&directory, "plate.cadpad").unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_project(directory.clone(), "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let index = core
        .index_project_sources(&opened.workspace_id, &revision)
        .await
        .unwrap();
    let files = index["files"].as_array().unwrap();
    assert!(
        files
            .iter()
            .any(|file| file["path"] == "plate.cadpad" && file["recommended"] == "$native")
    );
    assert!(
        files
            .iter()
            .any(|file| file["path"] == "plate-copy.cadpad" && file["recommended"] == "$native")
    );
    assert!(files.iter().any(|file| {
        file["path"] == "legacy.py"
            && file["legacy"] == true
            && file["builders"]
                .as_array()
                .is_some_and(|items| items.is_empty())
    }));
    let native = core
        .analyze_project_entry(directory.clone(), "plate.cadpad".into())
        .await
        .unwrap();
    assert_eq!(native["recommended"], "$native");
    let legacy = core
        .analyze_project_entry(directory, "legacy.py".into())
        .await
        .unwrap_err();
    assert_eq!(legacy.code(), "LEGACY_PYTHON_MODEL");
}

#[tokio::test]
async fn native_split_produces_two_valid_solids_and_empty_results_fail() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Split","units":"mm",
        "parts":[{"id":"part:split","name":"split","features":[
            {"id":"feat:base","kind":"box","params":{"size":[20,10,5]}},
            {"id":"feat:cut","kind":"box","operation":"split","params":{"size":[10,10,5],"at":[10,0,0]}}
        ]}],
        "occurrences":[{"id":"occ:split","name":"split","part":"part:split"}],
        "outputs":[{"id":"out:split","occurrences":["occ:split"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("split.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];
    assert!((part["volume"].as_f64().unwrap() - 1000.0).abs() < 1e-6);
    assert!(part["face_count"].as_u64().unwrap() >= 11);
    // Cutting the same box away leaves an empty solid shape and must fail.
    let error = core
        .edit_native(
            &opened.workspace_id,
            &revision,
            None,
            cadpad_core::native::Edit::AddFeature {
                part: "part:split".into(),
                feature: cadpad_core::native::doc::Feature {
                    id: "feat:empty".into(),
                    kind: "box".into(),
                    operation: Some("intersect".into()),
                    suppressed: false,
                    params: std::collections::BTreeMap::from([
                        ("size".into(), json!([100, 100, 5])),
                        ("at".into(), json!([100, 100, 0])),
                    ]),
                },
                index: None,
            },
            true,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &opened.workspace_id,
            &error.2.unwrap().id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Failed);
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(project["revision"], revision);
}

#[tokio::test]
async fn native_boolean_edge_cases_are_explicit() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Booleans","units":"mm",
        "parts":[{"id":"part:b","name":"b","features":[
            {"id":"feat:base","kind":"box","params":{"size":[10,10,10]}},
            {"id":"feat:far","kind":"box","params":{"size":[10,10,10],"at":[20,0,0]}}
        ]}],
        "occurrences":[{"id":"occ:b","name":"b","part":"part:b"}],
        "outputs":[{"id":"out:b","occurrences":["occ:b"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("booleans.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];
    assert!((part["volume"].as_f64().unwrap() - 2000.0).abs() < 1e-6);
    // Intersecting two separated boxes is empty; the build fails instead of
    // publishing a zero-volume part.
    let error = core
        .edit_native(
            &opened.workspace_id,
            &revision,
            None,
            cadpad_core::native::Edit::AddFeature {
                part: "part:b".into(),
                feature: cadpad_core::native::doc::Feature {
                    id: "feat:none".into(),
                    kind: "box".into(),
                    operation: Some("intersect".into()),
                    suppressed: false,
                    params: std::collections::BTreeMap::from([
                        ("size".into(), json!([1, 1, 1])),
                        ("at".into(), json!([100, 100, 0])),
                    ]),
                },
                index: None,
            },
            true,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &opened.workspace_id,
            &error.2.unwrap().id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        core.get_project(&opened.workspace_id).await.unwrap()["revision"],
        revision
    );
}

#[tokio::test]
async fn native_hole_families_pockets_and_offsets_build() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Features","units":"mm",
        "parts":[
            {"id":"part:cb","name":"cb","features":[
                {"id":"feat:cb-base","kind":"box","params":{"size":[100,60,5]}},
                {"id":"feat:cb","kind":"counterbore","params":{"diameter":6,"counterbore_diameter":12,"counterbore_depth":2,"at":[20,20]}}
            ]},
            {"id":"part:cs","name":"cs","features":[
                {"id":"feat:cs-base","kind":"box","params":{"size":[100,60,5]}},
                {"id":"feat:cs","kind":"countersink","params":{"diameter":6,"countersink_diameter":12,"angle":90,"at":[20,20]}}
            ]},
            {"id":"part:pocket","name":"pocket","features":[
                {"id":"feat:pocket-base","kind":"box","params":{"size":[100,60,5]}},
                {"id":"feat:pocket","kind":"pocket","params":{"size":[20,10],"depth":2,"at":[50,30]}}
            ]},
            {"id":"part:offset","name":"offset","features":[
                {"id":"feat:offset-base","kind":"box","params":{"size":[10,10,10]}},
                {"id":"feat:offset","kind":"offset","params":{"distance":1}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:cb","name":"cb","part":"part:cb"},
            {"id":"occ:cs","name":"cs","part":"part:cs"},
            {"id":"occ:pocket","name":"pocket","part":"part:pocket"},
            {"id":"occ:offset","name":"offset","part":"part:offset"}
        ],
        "outputs":[{"id":"out:features","occurrences":["occ:cb","occ:cs","occ:pocket","occ:offset"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("features.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let _revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let part = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()
    };
    let cb = part("cb");
    let expected_cb =
        100.0 * 60.0 * 5.0 - std::f64::consts::PI * 9.0 * 5.0 - std::f64::consts::PI * 27.0 * 2.0;
    assert!((cb["volume"].as_f64().unwrap() - expected_cb).abs() < 1e-4);
    assert!(
        !cb["features"]["feat:cb/counterbore_wall"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let cs = part("cs");
    assert!(cs["volume"].as_f64().unwrap() < 30000.0 && cs["volume"].as_f64().unwrap() > 29000.0);
    assert!(
        !cs["features"]["feat:cs/countersink"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let pocket = part("pocket");
    assert!((pocket["volume"].as_f64().unwrap() - 29600.0).abs() < 1e-6);
    assert!(
        !pocket["features"]["feat:pocket/floor"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let offset = part("offset");
    assert!(offset["volume"].as_f64().unwrap() > 1000.0);
}

/// Blind holes and several cuts in one part, from the document to the solid.
#[tokio::test]
async fn native_blind_holes_and_repeated_cuts_build() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Cuts","units":"mm",
        "parts":[
            {"id":"part:plate","name":"plate","features":[
                {"id":"feat:plate","kind":"box","params":{"size":[60,30,10]}},
                {"id":"feat:hole","kind":"hole","params":{"diameter":6,"depth":4,"at":[15,15]}}
            ]},
            {"id":"part:grid","name":"grid","features":[
                {"id":"feat:grid-base","kind":"box","params":{"size":[60,30,10]}},
                {"id":"feat:grid","kind":"hole_pattern","params":{"diameter":6,"depth":4,"at":[15,15],
                    "columns":2,"rows":1,"spacing_x":20}}
            ]},
            {"id":"part:post","name":"post","features":[
                {"id":"feat:column","kind":"cylinder","params":{"diameter":26,"height":57,"at":[0,0,7]}},
                {"id":"feat:bore","kind":"hole","params":{"diameter":24.3,"at":[0,0],"through":false,"depth":26.5}},
                {"id":"feat:socket","kind":"pocket","params":{"size":[16.3,16.3],"depth":22,"at":[0,0]}}
            ]},
            {"id":"part:brake","name":"brake","features":[
                {"id":"feat:body","kind":"box","params":{"size":[33,68,16],"at":[91,-34,16],"anchor":"corner"}},
                {"id":"feat:mount-l","kind":"counterbore","params":{"diameter":8.5,"counterbore_diameter":14.6,
                    "counterbore_depth":5,"at":[104.5,-25],"through":true}},
                {"id":"feat:mount-r","kind":"counterbore","params":{"diameter":8.5,"counterbore_diameter":14.6,
                    "counterbore_depth":5,"at":[104.5,25],"through":true}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:plate","name":"plate","part":"part:plate"},
            {"id":"occ:grid","name":"grid","part":"part:grid"},
            {"id":"occ:post","name":"post","part":"part:post"},
            {"id":"occ:brake","name":"brake","part":"part:brake"}
        ],
        "outputs":[{"id":"out:cuts","occurrences":["occ:plate","occ:grid","occ:post","occ:brake"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("cuts.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let pi = std::f64::consts::PI;
    for (name, expected) in [
        ("plate", 18000.0 - pi * 9.0 * 4.0),
        ("grid", 18000.0 - pi * 9.0 * 8.0),
        // The socket sits on the bore's floor, the surface under it.
        (
            "post",
            pi * (169.0 * 57.0 - 12.15 * 12.15 * 26.5) - 16.3 * 16.3 * 22.0,
        ),
        (
            "brake",
            33.0 * 68.0 * 16.0 - 2.0 * pi * (4.25 * 4.25 * 11.0 + 7.3 * 7.3 * 5.0),
        ),
    ] {
        let part = parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap();
        let volume = part["volume"].as_f64().unwrap();
        assert!(
            (volume - expected).abs() < 1e-3,
            "{name}: {volume} is not {expected}"
        );
    }
}

#[tokio::test]
async fn native_occurrence_patterns_and_mirrors_keep_stable_keys() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Patterns","units":"mm",
        "parts":[{"id":"part:brick","name":"brick","features":[
            {"id":"feat:brick","kind":"box","params":{"size":[10,10,10]}}
        ]}],
        "occurrences":[
            {"id":"occ:linear","name":"linear","part":"part:brick","position":[0,0,0],
             "pattern":{"kind":"linear","count":3,"step":[20,0,0]}},
            {"id":"occ:circular","name":"circular","part":"part:brick","position":[30,0,0],
             "pattern":{"kind":"circular","count":4,"angle":90,"center":[30,0,0]}},
            {"id":"occ:mirror","name":"mirror","part":"part:brick","position":[-20,10,0],
             "mirror":{"plane":"x"}},
            {"id":"occ:overlap","name":"overlap","part":"part:brick","position":[0,30,0],
             "pattern":{"kind":"linear","count":3,"step":[5,0,0]}}
        ],
        "outputs":[{"id":"out:patterns","occurrences":["occ:linear","occ:circular","occ:mirror","occ:overlap"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("patterns.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let _revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let positions = parts
        .iter()
        .map(|part| {
            (
                part["instance_id"].as_str().unwrap(),
                part["position"].clone(),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(positions["linear#2"], json!([20.0, 0.0, 0.0]));
    assert_eq!(positions["linear#3"], json!([40.0, 0.0, 0.0]));
    assert!(positions.contains_key("circular#4"));
    assert_eq!(positions["mirror"], json!([20.0, 10.0, 0.0]));
    assert_eq!(positions["overlap#3"], json!([10.0, 30.0, 0.0]));
    assert_eq!(parts.len(), 11);
    let invalid = json!({
        "schema":"cadpad.native/1","version":1,"name":"Bad","units":"mm",
        "parts":[],
        "occurrences":[{"id":"occ:bad","name":"bad","part":"part:x",
            "pattern":{"kind":"linear","count":5000,"step":[1,0,0]}}]
    });
    assert!(cadpad_core::native::Document::from_value(invalid).is_err());
}

#[tokio::test]
async fn native_revisions_undo_and_redo_inside_a_project() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("history.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id;
    let first = build(&core, &workspace, &opened.base_revision, &opened.draft.id).await;
    let first_revision = first.resulting_revision.unwrap();
    let volume = |project: &Value| project["model"]["parts"][0]["volume"].as_f64().unwrap();
    let original = 100.0 * 60.0 * 5.0 - std::f64::consts::PI * 25.0 * 5.0;
    let edited = 100.0 * 60.0 * 5.0 - std::f64::consts::PI * 16.0 * 5.0;

    let effective = core
        .native_document(&workspace, &first_revision)
        .await
        .unwrap();
    let digest = effective["document_digest"].as_str().unwrap();
    let (_, _, job) = core
        .edit_native(
            &workspace,
            &first_revision,
            Some(digest),
            cadpad_core::native::Edit::SetParameter {
                name: "hole".into(),
                value: cadpad_core::native::expr::ExprValue::Number(8.0),
            },
            true,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &workspace,
            &job.unwrap().id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    let edited_revision = job.resulting_revision.unwrap();
    assert!((volume(&core.get_project(&workspace).await.unwrap()) - edited).abs() < 1e-6);

    let undo = core
        .undo(&workspace, &edited_revision, "test")
        .await
        .unwrap();
    let undo = core
        .wait_job(&workspace, &undo.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(undo.state, JobState::Succeeded, "{:?}", undo.diagnostics);
    let undone_revision = undo.resulting_revision.unwrap();
    assert!((volume(&core.get_project(&workspace).await.unwrap()) - original).abs() < 1e-6);

    let redo = core
        .redo(&workspace, &undone_revision, "test")
        .await
        .unwrap();
    let redo = core
        .wait_job(&workspace, &redo.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(redo.state, JobState::Succeeded, "{:?}", redo.diagnostics);
    let redone_revision = redo.resulting_revision.unwrap();
    assert!((volume(&core.get_project(&workspace).await.unwrap()) - edited).abs() < 1e-6);
    assert!(
        core.redo(&workspace, &redone_revision, "test")
            .await
            .is_err()
    );

    let checkpoint = core
        .restore_checkpoint(&workspace, &redone_revision, &first_revision, false)
        .await
        .unwrap();
    let checkpoint = core
        .wait_job(&workspace, &checkpoint.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(
        checkpoint.state,
        JobState::Succeeded,
        "{:?}",
        checkpoint.diagnostics
    );
    assert!((volume(&core.get_project(&workspace).await.unwrap()) - original).abs() < 1e-6);
}

#[tokio::test]
async fn native_revert_reuses_the_earlier_result_and_drops_the_replaced_geometry() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    async fn stl(core: &Core, workspace: &str, revision: &str) -> Vec<u8> {
        let export = core
            .query_as_actor(
                "test",
                workspace,
                revision,
                "export",
                json!({"format":"STL","pose_version":0}),
            )
            .await
            .unwrap();
        core.artifact(workspace, revision, export["handle"].as_str().unwrap())
            .await
            .unwrap()
    }
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("revert.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id;
    let first = build(&core, &workspace, &opened.base_revision, &opened.draft.id).await;
    let mut revision = first.resulting_revision.unwrap();
    let original = stl(&core, &workspace, &revision).await;

    // Two edits by one chat turn, so the original is not the direct parent.
    for hole in [6.0, 8.0] {
        let job = core
            .set_parameter(&workspace, &revision, "hole", hole, "mm", "chat")
            .await
            .unwrap();
        let job = core
            .wait_job(&workspace, &job.id, Duration::from_secs(120), "test")
            .await
            .unwrap();
        assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
        revision = job.resulting_revision.unwrap();
    }
    assert_ne!(stl(&core, &workspace, &revision).await, original);

    let plan = core
        .plan_revert(&workspace, &revision, &["chat".to_owned()].into())
        .await
        .unwrap()
        .expect("the turn changed the model");
    let job = core.apply_revert(plan, false).await.unwrap();
    let job = core
        .wait_job(&workspace, &job.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    assert_eq!(job.diagnostics["logs"], "__source_skipped__\n");
    let project = core.get_project(&workspace).await.unwrap();
    assert!(project["display_error"].is_null(), "{project}");
    // Exact queries must not be answered by the worker of the reverted model.
    let reverted = job.resulting_revision.unwrap();
    assert_eq!(stl(&core, &workspace, &reverted).await, original);
}

/// Runs contained like the app does: the sandbox keeps workers out of the
/// shared cache, so the host has to hand finished parts over.
#[tokio::test]
async fn native_contained_builds_reuse_finished_parts_between_workspaces() {
    let config = WorkerConfig::native().expect("missing native worker binary");
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    let mut value = native_document::plate();
    // Perpendicular bores need the general kernel, so the part is a B-rep.
    let features = value["parts"][0]["features"].as_array_mut().unwrap();
    for (id, axis, at, diameter) in [
        ("feat:bore-z", "z", [60, 30, -5], 8),
        ("feat:bore-x", "x", [-5, 45, 2], 3),
    ] {
        features.push(json!({"id": id, "kind": "cylinder", "operation": "cut",
            "params": {"diameter": diameter, "height": 120, "axis": axis, "at": at}}));
    }
    let document = cadpad_core::native::Document::from_value(value).unwrap();
    let mut results = Vec::new();
    for (name, hits) in [("one", 0), ("two", 1)] {
        let path = temp.path().join(format!("{name}.cadpad"));
        cadpad_core::native::project::save(&path, &document).unwrap();
        let opened = core.open_native(&path, "test").await.unwrap();
        let workspace = opened.workspace_id;
        let job = build(&core, &workspace, &opened.base_revision, &opened.draft.id).await;
        let logs = job.diagnostics["logs"].as_str().unwrap_or_default();
        assert!(
            logs.contains(&format!("solid_hits={hits} ")),
            "{name}: {logs}"
        );
        let revision = job.resulting_revision.unwrap();
        let folder = temp
            .path()
            .join("app/artifacts")
            .join(&workspace)
            .join(&revision);
        assert!(
            !std::fs::read_dir(folder)
                .unwrap()
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with(".parts-")),
            "the handover folder is temporary"
        );
        let export = core
            .query_as_actor(
                "test",
                &workspace,
                &revision,
                "export",
                json!({"format":"STL","pose_version":0}),
            )
            .await
            .unwrap();
        results.push(
            core.artifact(&workspace, &revision, export["handle"].as_str().unwrap())
                .await
                .unwrap(),
        );
    }
    assert_eq!(results[0], results[1]);
}

#[tokio::test]
async fn native_project_detects_and_reloads_external_document_edits() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("external.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project_dir = temp.path().join("project");
    core.save_project_folder(&opened.workspace_id, &revision, Some(project_dir.clone()))
        .await
        .unwrap();
    let path = std::fs::read_dir(&project_dir)
        .unwrap()
        .flatten()
        .find(|entry| {
            // Not the `.cadpad` metadata folder beside it.
            entry.path().is_file() && entry.file_name().to_string_lossy().ends_with(".cadpad")
        })
        .expect("native document was saved")
        .path();

    let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    value["parts"][0]["features"][0]["params"]["size"] = json!([120, 60, 5]);
    std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    let observed = core
        .scan_external_changes(&opened.workspace_id)
        .await
        .unwrap();
    assert_eq!(observed["changed"], true);
    let file_name = path.file_name().unwrap().to_string_lossy();
    assert_eq!(observed["changes"][file_name.as_ref()], "modified");
    let draft = core
        .stage_external_changes(
            &opened.workspace_id,
            &revision,
            observed["fingerprint"].as_str().unwrap(),
            "test",
        )
        .await
        .unwrap();
    let rebuilt = build(&core, &opened.workspace_id, &revision, &draft.id).await;
    let rebuilt_revision = rebuilt.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(project["revision"], rebuilt_revision);
    let expected = 120.0 * 60.0 * 5.0 - std::f64::consts::PI * 25.0 * 5.0;
    let volume = project["model"]["parts"][0]["volume"].as_f64().unwrap();
    assert!((volume - expected).abs() < 1e-6);
}

#[tokio::test]
async fn native_build_cancellation_leaves_the_committed_revision_untouched() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let core = core(temp.path()).await;
    let workspace = core.create_native_workspace("test", "Slow").await.unwrap();
    let initial = core.get_project(&workspace).await.unwrap();
    let base = initial["revision"].as_str().unwrap().to_string();
    let effective = core.native_document(&workspace, &base).await.unwrap();
    let digest = effective["document_digest"].as_str().unwrap();
    let edit: cadpad_core::native::Edit = serde_json::from_value(json!({
        "kind": "add_feature",
        "part": "part:body",
        "feature": {
            "id": "feat:many",
            "kind": "hole_pattern",
            "params": {
                "diameter": 0.4,
                "at": [1, 1],
                "columns": 30,
                "rows": 30,
                "spacing_x": 1.5,
                "spacing_y": 1.5
            }
        }
    }))
    .unwrap();
    let (draft, _, _) = core
        .edit_native(&workspace, &base, Some(digest), edit, false, "test")
        .await
        .unwrap();
    let job = core
        .build(&workspace, &base, &draft.id, "test")
        .await
        .unwrap();
    core.cancel_job(&workspace, &job.id).await.unwrap();
    let terminal = core
        .wait_job(&workspace, &job.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(
        terminal.state,
        JobState::Cancelled,
        "{:?}",
        terminal.diagnostics
    );
    let project = core.get_project(&workspace).await.unwrap();
    assert_eq!(project["revision"], base);
    assert!(project["model"]["parts"][0]["volume"].as_f64().unwrap() > 0.0);
}

#[test]
fn native_edit_diagnostics_name_the_feature_and_repair_tools() {
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let mut session = cadpad_core::native::Session::new(document).unwrap();
    let error = session
        .commit(
            0,
            cadpad_core::native::Edit::UpdateFeature {
                part: "part:missing".into(),
                feature: "feat:hole".into(),
                params: Default::default(),
            },
        )
        .unwrap_err();
    let value = cadpad_core::error_value(&error);
    assert_eq!(value["code"], "UNKNOWN_REFERENCE");
    assert_eq!(value["details"]["part"], "part:missing");
    assert_eq!(value["details"]["feature"], "feat:hole");
    assert_eq!(
        value["details"]["repair"],
        json!(["get_native_document", "native_schema", "native_graph"])
    );
}

#[tokio::test]
async fn native_only_core_creates_cadpad_workspaces() {
    let temp = tempfile::tempdir().unwrap();
    let worker = temp.path().join("cadpad-native-worker");
    std::fs::write(&worker, b"unused").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled(worker).uncontained_for_trusted_tests(),
    )
    .await
    .unwrap();
    let workspace = core.create_workspace("test").await.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    assert_eq!(project["entry_point"], "model.cadpad");
    assert_eq!(project["model_entry"]["builder"], "$native");
    assert!(
        project["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file == "model.cadpad"),
        "{project:?}"
    );
}

#[tokio::test]
async fn native_modeling_runs_on_the_bare_native_worker() {
    let config = WorkerConfig::native().unwrap_or_else(|| {
        panic!("missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first")
    });
    assert!(config.is_native_worker());
    assert!(config.args.is_empty());
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(
        temp.path().join("app"),
        config.uncontained_for_trusted_tests(),
    )
    .await
    .unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded);
    let exported = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            first.resulting_revision.as_deref().unwrap(),
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    assert!(exported["handle"].as_str().is_some());
}

#[tokio::test]
async fn native_plan_executor_supports_exact_feature_measures_and_clearance() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Plan","units":"mm",
        "parts":[
            {"id":"part:a","name":"a","features":[{"id":"feat:a","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}}]},
            {"id":"part:b","name":"b","features":[{"id":"feat:b","kind":"cylinder","params":{"diameter":4,"height":20,"at":[0,0,0]}}]},
            {"id":"part:c","name":"c","features":[{"id":"feat:c","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}}]},
            {"id":"part:d","name":"d","features":[
                {"id":"feat:d_base","kind":"box","params":{"size":[20,20,5],"anchor":"corner"}},
                {"id":"feat:d_hole","kind":"hole","params":{"diameter":6,"at":[10,10],"through":true}}
            ]},
            {"id":"part:e","name":"e","features":[{"id":"feat:e","kind":"cylinder","params":{"diameter":8,"height":20}}]}
        ],
        "occurrences":[
            {"id":"occ:a","name":"a","part":"part:a"},
            {"id":"occ:b","name":"b","part":"part:b","position":[20,0,0]},
            {"id":"occ:c","name":"c","part":"part:c","position":[10,0,0]},
            {"id":"occ:d","name":"d","part":"part:d","position":[50,0,0]},
            {"id":"occ:e","name":"e","part":"part:e","position":[0,0,-5],
             "fastener":{"kind":"bolt","size":"M4","length":20,"mates":["occ:a"]}}
        ],
        "outputs":[{"id":"out:plan","occurrences":["occ:a","occ:b","occ:c","occ:d","occ:e"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("plan.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let reply = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "evaluate_plan_chunk",
            json!({
                "chunk_id":"c1",
                "states":[{
                    "id":"s0",
                    "measurements":[
                        {"id":"m_extent","primitive":"extent","a":["a"],"axis":"x"},
                        {"id":"m_volume","primitive":"volume","a":["a"]},
                        {"id":"m_area","primitive":"area","a":["a"]},
                        {"id":"m_diameter","primitive":"diameter",
                         "a":[{"part":"b","feature":{"kind":"explicit","name":"feat:b/side"}}]},
                        {"id":"m_radius","primitive":"radius","a":["b"]},
                        {"id":"m_length","primitive":"length","a":["b"]},
                        {"id":"m_valid","primitive":"valid_solid_count","a":["a"]},
                        {"id":"m_gap","primitive":"gap","a":["a"],"b":["b"]},
                        {"id":"m_clear","primitive":"clearance_along","a":["a"],"b":["b"],"dirs":["x"]},
                        {"id":"m_overlap","primitive":"overlap_depth","a":["a"],"b":["b"],"along":"x"},
                        {"id":"m_contact","primitive":"contact_area","a":["a"],"b":["b"]},
                        {"id":"m_outside","primitive":"outside_volume","a":["a"],"env":["b"]},
                        {"id":"m_diff","primitive":"diameter_difference",
                         "a":[{"part":"b","feature":{"kind":"explicit","name":"feat:b/side"}}],"b":["b"]},
                        {"id":"m_profile","primitive":"profile_size","a":["a"],"b":["b"],"axis":"z"},
                        {"id":"m_axis","primitive":"axis_offset","a":["b"],"b":["b"]},
                        {"id":"m_touch_interference","primitive":"interference","a":["a"],"b":["c"]},
                        {"id":"m_touch_clearance","primitive":"min_clearance","a":["a"],"b":["c"]},
                        {"id":"m_touch_area","primitive":"contact_area","a":["a"],"b":["c"]},
                        {"id":"m_touch_overlap","primitive":"overlap_depth","a":["a"],"b":["c"],"along":"x"},
                        {"id":"m_touch_gap","primitive":"gap","a":["a"],"b":["c"]},
                        {"id":"m_mount","primitive":"mount_features","a":["d"]},
                        {"id":"m_thread","primitive":"thread_protrusion","a":["e"]}
                    ]
                }]
            }),
        )
        .await
        .unwrap();
    assert_eq!(reply["status"], "complete");
    let measurements = reply["results"]["states"][0]["measurements"]
        .as_array()
        .unwrap();
    let item = |id: &str| measurements.iter().find(|item| item["id"] == id).unwrap();
    let measure = |id: &str| {
        let value = item(id);
        assert_eq!(value["status"], "ok", "{value}");
        value["value"].as_f64().unwrap()
    };
    assert!((measure("m_extent") - 10.0).abs() < 1e-6);
    assert!((measure("m_volume") - 1000.0).abs() < 1e-6);
    assert!((measure("m_area") - 600.0).abs() < 1e-6);
    assert!((measure("m_diameter") - 4.0).abs() < 1e-6);
    assert!((measure("m_radius") - 2.0).abs() < 1e-6);
    assert!((measure("m_length") - 20.0).abs() < 1e-6);
    assert!((measure("m_valid") - 1.0).abs() < 1e-6);
    assert!((measure("m_gap") - 8.0).abs() < 1e-6);
    assert!((measure("m_clear") - 8.0).abs() < 1e-6);
    assert!(measure("m_overlap").abs() < 1e-6);
    assert!(measure("m_contact").abs() < 1e-6);
    assert!((measure("m_outside") - 1000.0).abs() < 1e-6);
    assert!(measure("m_diff").abs() < 1e-6);
    assert!(measure("m_profile").is_finite());
    assert!(measure("m_axis").abs() < 1e-6);
    // Tangency: touching faces transfer no volume, contact exactly, and the
    // distance/clearance collapse to zero rather than flipping negative.
    assert!(measure("m_touch_interference").abs() < 1e-6);
    assert!(measure("m_touch_clearance").abs() < 1e-6);
    assert!((measure("m_touch_area") - 100.0).abs() < 1e-6);
    assert!(measure("m_touch_overlap").abs() < 1e-6);
    assert!(measure("m_touch_gap").abs() < 1e-6);
    // Exact BRep mounting faces expose their planar faces and round openings.
    let mount = item("m_mount");
    assert_eq!(mount["status"], "ok", "{mount}");
    let features = &mount["features"];
    assert_eq!(features["boxes"].as_array().unwrap().len(), 1);
    let opening = features["faces"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|face| face["openings"].as_array().unwrap())
        .find(|opening| opening["kind"] == "circle")
        .expect("mounting face should expose the through hole");
    assert!(
        (opening["r"].as_f64().unwrap() - 3.0).abs() < 1e-6,
        "{opening}"
    );
    // Fastener metadata plus exact cylinder axis: 20 mm bolt through a 10 mm
    // stack starting 5 mm below the seat leaves 5 mm overhang.
    assert!(
        (measure("m_thread") - 5.0).abs() < 1e-3,
        "{}",
        item("m_thread")
    );

    // The same measurements run through the requirements executor boundary,
    // not only the raw worker query.
    let replies = cadpad_core::requirements::dispatch::execute_plan_chunks(
        &core,
        &opened.workspace_id,
        vec![json!({
            "chunk_id":"executor",
            "states":[{"id":"s0","measurements":[
                {"id":"m_clear","primitive":"min_clearance","a":["a"],"b":["b"]},
                {"id":"m_volume","primitive":"volume","a":["a"]}
            ]}]
        })],
    )
    .await
    .unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["status"], "complete");
    assert!(
        (replies[0]["results"]["states"][0]["measurements"][0]["value"]
            .as_f64()
            .unwrap()
            - 8.0)
            .abs()
            < 1e-6
    );
    assert!(
        (replies[0]["results"]["states"][0]["measurements"][1]["value"]
            .as_f64()
            .unwrap()
            - 1000.0)
            .abs()
            < 1e-6
    );
}

#[tokio::test]
async fn native_requirements_bind_features_and_run_through_the_executor() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Requirements","units":"mm",
        "parts":[
            {"id":"part:a","name":"a","features":[{"id":"feat:a","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}}]},
            {"id":"part:d","name":"d","features":[
                {"id":"feat:d_base","kind":"box","params":{"size":[20,20,5],"anchor":"corner"}},
                {"id":"feat:d_hole","kind":"hole","params":{"diameter":6,"at":[10,10],"through":true}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:a","name":"a","part":"part:a"},
            {"id":"occ:d","name":"d","part":"part:d","position":[50,0,0]}
        ],
        "outputs":[{"id":"out:req","occurrences":["occ:a","occ:d"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("plan.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{:?}", first.diagnostics);
    let revision = first.resulting_revision.unwrap();
    let directory = temp.path().join("requirements-project");
    core.save_project_folder(&opened.workspace_id, &revision, Some(directory.clone()))
        .await
        .unwrap();
    let reopened = core.open_project(directory.clone(), "test").await.unwrap();
    let built = build(
        &core,
        &reopened.workspace_id,
        &reopened.base_revision,
        &reopened.draft.id,
    )
    .await;
    assert_eq!(built.state, JobState::Succeeded, "{:?}", built.diagnostics);
    let workspace = reopened.workspace_id.clone();
    let project = core.get_project(&workspace).await.unwrap();
    let model_entry = project["model_entry"]["entry"]
        .as_str()
        .unwrap_or("plan.cadpad")
        .to_string();
    let model_builder = project["model_entry"]["builder"]
        .as_str()
        .unwrap_or("$native")
        .to_string();
    let part = |name: &str| {
        json!({
            "model":{"entry":model_entry.clone(),"builder":model_builder.clone()},
            "part":{"name":name}
        })
    };
    let text = "Part A stays clear of part D by at least one millimetre.";
    let ir = json!({
        "ir_version":1,
        "id":"native-clear",
        "name":"Native clearance",
        "text":text,
        "sets":{},
        "claims":[
            {
                "id":"c1",
                "rule":"no_overlap",
                "span":[0,text.len()],
                "args":{
                    "a":{"part":part("a")},
                    "b":{"part":part("d")}
                }
            },
            {
                "id":"c2",
                "rule":"measure",
                "span":[0,text.len()],
                "args":{
                    "fn":{"text":"diameter"},
                    "a":{"feature":{
                        "kind":"explicit",
                        "part":part("d"),
                        "name":"feat:d_hole/wall"
                    }},
                    "cmp":{"compare":{
                        "op":"in",
                        "lo":{"value":5.9,"unit":"mm"},
                        "hi":{"value":6.1,"unit":"mm"}
                    }}
                }
            }
        ],
        "answers":[]
    });
    let call = |command: Value| {
        let (tool, args) = crate::requirement_tools::requirement_tool(&workspace, None, command);
        let core = core.clone();
        async move {
            core.dispatch(
                &cadpad_core::tools::ToolContext {
                    actor: "user".into(),
                },
                tool,
                args,
            )
            .await
        }
    };
    let compiled = call(json!({"action":"compile","ir":ir})).await.unwrap();
    assert_eq!(
        compiled["compiled"]["ok"], true,
        "diagnostics: {}",
        compiled["compiled"]["diagnostics"]
    );
    let catalog = call(json!({"action":"list"})).await.unwrap()["catalog"]
        .as_str()
        .unwrap()
        .to_string();
    let saved = {
        let (tool, args) = crate::requirement_tools::requirement_tool(
            &workspace,
            Some(&catalog),
            json!({"action":"save","ir":ir}),
        );
        core.dispatch(
            &cadpad_core::tools::ToolContext {
                actor: "user".into(),
            },
            tool,
            args,
        )
        .await
        .unwrap()
    };
    let hashes: cadpad_core::requirements::storage::StoredHashes =
        serde_json::from_value(compiled["compiled"]["hashes"].clone()).unwrap();
    let approved = core
        .approve_requirement(cadpad_core::requirements::storage::ApproveRequest {
            workspace_id: workspace.clone(),
            expected_catalog: saved["catalog"].as_str().map(str::to_owned),
            id: "native-clear".into(),
            hashes,
        })
        .await
        .unwrap();
    assert!(
        approved
            .requirements
            .iter()
            .any(|entry| entry.id == "native-clear" && entry.approved.is_some())
    );
    let run = call(json!({"action":"run","id":"native-clear"}))
        .await
        .unwrap();
    assert_eq!(run["run"]["state"], "completed", "{run}");
    let result = run["run"]["result"].clone();
    assert_eq!(result["format"], "requirements-run-v1", "{result}");
    assert_eq!(result["status"], "met", "{result}");
    assert_eq!(result["ran"], true, "{result}");
    assert!(
        result["body"]["primitives"][0]["jobs"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "{result}"
    );
    // The second claim binds the native role `feat:d_hole/wall`, not a face
    // index: its exact diameter is 6 mm after the same revision.
    assert_eq!(result["body"]["primitives"][1]["status"], "met", "{result}");
}

#[tokio::test]
async fn native_evaluate_plan_chunk_measures_rest_state_distance_and_interference() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Plan","units":"mm",
        "parts":[
            {"id":"part:a","name":"a","features":[{"id":"feat:a","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}}]},
            {"id":"part:b","name":"b","features":[{"id":"feat:b","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}}]}
        ],
        "occurrences":[
            {"id":"occ:a","name":"a","part":"part:a"},
            {"id":"occ:b","name":"b","part":"part:b","position":[30,0,0]}
        ],
        "outputs":[{"id":"out:plan","occurrences":["occ:a","occ:b"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("plan.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let reply = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "evaluate_plan_chunk",
            json!({
                "chunk_id":"c1",
                "states":[{
                    "id":"s0",
                    "measurements":[
                        {"id":"m_clear","primitive":"min_clearance","a":["a"],"b":["b"]},
                        {"id":"m_hit","primitive":"interference","a":["a"],"b":["b"]},
                        {"id":"m_extent","primitive":"extent","a":["a"],"axis":"x"}
                    ]
                }]
            }),
        )
        .await
        .unwrap();
    assert_eq!(reply["format"], "requirements-eval-v1");
    assert_eq!(reply["status"], "complete");
    let measurements = &reply["results"]["states"][0]["measurements"];
    let clear = measurements
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "m_clear")
        .unwrap();
    assert_eq!(clear["status"], "ok");
    assert!(
        (clear["value"].as_f64().unwrap() - 20.0).abs() < 1e-3,
        "{clear}"
    );
    let hit = measurements
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "m_hit")
        .unwrap();
    assert_eq!(hit["status"], "ok");
    assert!(hit["value"].as_f64().unwrap() < 1e-6, "{hit}");
    let extent = measurements
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "m_extent")
        .unwrap();
    assert_eq!(extent["status"], "ok", "{extent}");
    assert!(
        (extent["value"].as_f64().unwrap() - 10.0).abs() < 1e-6,
        "{extent}"
    );
}

#[tokio::test]
async fn native_reference_mesh_fit_and_mechanism_pose_validation() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"FitAndMech","units":"mm",
        "parameters":{},
        "parts":[
            {"id":"part:plate","name":"plate","features":[
                {"id":"feat:base","kind":"box","params":{"size":[40,40,6],"anchor":"center"}},
                {"id":"feat:hole","kind":"hole","params":{"diameter":10,"at":[0,0]}}
            ]},
            {"id":"part:arm","name":"arm","features":[
                {"id":"feat:arm","kind":"cylinder","params":{"diameter":10,"height":20}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:plate","name":"plate","part":"part:plate","position":[0,0,0]},
            {"id":"occ:arm","name":"arm","part":"part:arm","position":[0,0,6]}
        ],
        "joints":[
            {"id":"joint:hinge","kind":"revolute","parent":"occ:plate","child":"occ:arm","axis":[0,0,1],"initial":0.0,"limits":[0.0,90.0]}
        ],
        "mounts":[
            {"id":"mount:base","occurrence":"occ:plate","face_ref":"feat:base/top","opening_refs":["feat:hole/wall"]}
        ],
        "outputs":[{"id":"out:all","occurrences":["occ:plate","occ:arm"],"formats":["stl"]}]
    });
    let doc = cadpad_core::native::Document::from_value(document.clone()).unwrap();
    let core = core(temp.path()).await;
    let path = temp.path().join("fit.cadpad");
    cadpad_core::native::project::save(&path, &doc).unwrap();
    let opened = core.open_native(&path, "test").await.unwrap();
    let built = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = built.resulting_revision.unwrap();
    // The joint in the file drives the built parts, which go by their names.
    let motion = core
        .get_motion(&opened.workspace_id, &revision)
        .await
        .unwrap();
    assert!(motion.joint_issues.is_empty(), "{:?}", motion.joint_issues);
    let hinge = &motion.evaluation.joints[0];
    assert_eq!(
        (hinge.id.as_str(), hinge.child.as_str()),
        ("joint:hinge", "arm")
    );
    assert!((hinge.limits.unwrap()[1] - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
    assert_eq!(motion.evaluation.poses["arm"].position, [0.0, 0.0, 6.0]);
    let stl = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STL","pose_version":0}),
        )
        .await
        .unwrap();
    let stl_bytes = core
        .artifact(
            &opened.workspace_id,
            &revision,
            stl["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    let tris = cadpad_core::mesh_canonical::triangles(&stl_bytes).unwrap();
    let soup: Vec<[[f32; 3]; 3]> = tris
        .into_iter()
        .map(|t| {
            let f = |i: usize| f32::from_le_bytes(t[i * 4..i * 4 + 4].try_into().unwrap());
            [[f(0), f(1), f(2)], [f(3), f(4), f(5)], [f(6), f(7), f(8)]]
        })
        .collect();
    let fit_mesh = cadpad_core::mates::types::Mesh::from_soup(&soup);
    let opts = cadpad_core::mates::fit::FitOptions::default();
    let fitted_a = cadpad_core::mates::fit::fit_features(&fit_mesh, &opts);
    let fitted_b = cadpad_core::mates::fit::fit_features(&fit_mesh, &opts);
    assert!(!fitted_a.is_empty());
    assert_eq!(fitted_a.len(), fitted_b.len());
}

#[tokio::test]
async fn native_multi_workspace_stress_and_cancellation_races() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let core = core(temp.path()).await;
    let mut handles = Vec::new();
    for idx in 0..4 {
        let core_ref = &core;
        let dir = temp.path().join(format!("ws-{idx}"));
        std::fs::create_dir_all(&dir).unwrap();
        let doc = cadpad_core::native::Document::from_value(json!({
            "schema":"cadpad.native/1","version":1,"name":format!("Plate{idx}"),"units":"mm",
            "parameters":{"hole":{"value":6.0 + idx as f64,"unit":"mm","minimum":2.0,"maximum":20.0}},
            "parts":[{"id":"part:plate","name":"plate","features":[
                {"id":"feat:base","kind":"box","params":{"size":[80,50,5],"anchor":"corner"}},
                {"id":"feat:hole","kind":"hole","params":{"diameter":"hole","at":[20,20]}}
            ]}],
            "occurrences":[{"id":"occ:plate","name":"plate","part":"part:plate"}],
            "outputs":[{"id":"out:plate","occurrences":["occ:plate"],"formats":["step","stl"]}]
        }))
        .unwrap();
        let path = dir.join("model.cadpad");
        cadpad_core::native::project::save(&path, &doc).unwrap();
        handles.push(async move {
            let opened = core_ref.open_native(&path, "test").await.unwrap();
            let built = build(
                core_ref,
                &opened.workspace_id,
                &opened.base_revision,
                &opened.draft.id,
            )
            .await;
            let rev = built.resulting_revision.unwrap();
            // Start a second edit and immediately cancel it; verify committed revision stays intact.
            let (draft, _, _) = core_ref
                .edit_native(
                    &opened.workspace_id,
                    &rev,
                    None,
                    cadpad_core::native::Edit::SetParameter {
                        name: "hole".into(),
                        value: cadpad_core::native::ExprValue::Number(12.0),
                    },
                    false,
                    "test",
                )
                .await
                .unwrap();
            let job = core_ref
                .build(&opened.workspace_id, &rev, &draft.id, "test")
                .await
                .unwrap();
            let _ = core_ref.cancel_job(&opened.workspace_id, &job.id).await;
            let _ = core_ref
                .wait_job(
                    &opened.workspace_id,
                    &job.id,
                    Duration::from_secs(30),
                    "test",
                )
                .await
                .unwrap();
            let project = core_ref.get_project(&opened.workspace_id).await.unwrap();
            assert!(!project["revision"].as_str().unwrap().is_empty());
        });
    }
    for fut in handles {
        fut.await;
    }
}

#[tokio::test]
async fn native_only_offline_journey_on_the_bare_worker() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::native()
        .expect("native worker must exist")
        .uncontained_for_trusted_tests();
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    let doc = cadpad_core::native::Document::from_value(json!({
        "schema":"cadpad.native/1","version":1,"name":"OfflinePlate","units":"mm",
        "parameters":{"d":{"value":10.0,"unit":"mm","minimum":2.0,"maximum":30.0}},
        "parts":[{"id":"part:plate","name":"plate","features":[
            {"id":"feat:base","kind":"box","params":{"size":[100,60,5],"anchor":"corner"}},
            {"id":"feat:hole","kind":"hole","params":{"diameter":"d","at":[20,20]}}
        ]}],
        "occurrences":[{"id":"occ:plate","name":"plate","part":"part:plate"}],
        "outputs":[{"id":"out:plate","occurrences":["occ:plate"],"formats":["step","stl"]}]
    }))
    .unwrap();
    let path = temp.path().join("offline.cadpad");
    cadpad_core::native::project::save(&path, &doc).unwrap();
    let opened = core.open_native(&path, "test").await.unwrap();
    let built = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let rev1 = built.resulting_revision.unwrap();
    let (draft2, _, _) = core
        .edit_native(
            &opened.workspace_id,
            &rev1,
            None,
            cadpad_core::native::Edit::SetParameter {
                name: "d".into(),
                value: cadpad_core::native::ExprValue::Number(8.0),
            },
            false,
            "test",
        )
        .await
        .unwrap();
    let built2 = build(&core, &opened.workspace_id, &rev1, &draft2.id).await;
    let rev2 = built2.resulting_revision.unwrap();
    assert_ne!(rev1, rev2);
    // Export STEP & STL offline without Python.
    let step = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &rev2,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    let step_bytes = core
        .artifact(
            &opened.workspace_id,
            &rev2,
            step["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&step_bytes).starts_with("ISO-10303-21;"));
}

#[test]
fn native_linked_parts_are_revision_scoped() {
    use cadpad_core::native::project::*;
    let mut inputs = starter_inputs("Assembly").unwrap();
    let mut root: Value = serde_json::from_str(&inputs.files["model.cadpad"]).unwrap();
    let mut source = root.clone();
    root["parts"][0]["features"] = json!([]);
    root["parts"][0]["link"] = json!({"path":"components/base.cadpad","part":"part:body"});
    inputs.files.insert("model.cadpad".into(), root.to_string());
    assert_eq!(
        build_params(&inputs).unwrap_err().code(),
        "UNKNOWN_REFERENCE"
    );
    inputs
        .files
        .insert("components/base.cadpad".into(), source.to_string());
    let snapshot = inputs.clone();
    let plan = |i| build_params(i).unwrap().unwrap()["plan"].clone();
    let before = plan(&snapshot);
    source["parts"][0]["features"][0]["params"]["size"][0] = json!(45);
    inputs
        .files
        .insert("components/base.cadpad".into(), source.to_string());
    let after = plan(&inputs);
    assert_ne!(before["parts"][0]["key"], after["parts"][0]["key"]);
    assert_eq!(after["parts"][0]["features"][0]["params"]["size"][0], 45.0);
    assert_eq!(plan(&snapshot), before);
    root["parts"][0]["link"]["path"] = json!("model.cadpad");
    inputs
        .files
        .insert("components/base.cadpad".into(), root.to_string());
    assert_eq!(
        build_params(&inputs).unwrap_err().code(),
        "CYCLIC_REFERENCE"
    );
    root["parts"][0]["link"]["path"] = json!("../model.cadpad");
    inputs.files.insert("model.cadpad".into(), root.to_string());
    assert!(build_params(&inputs).is_err());
}

#[tokio::test]
async fn native_linked_parts_build_from_separate_files() {
    use cadpad_core::native::project::*;
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    for (name, width) in [("left", 10), ("right", 15)] {
        let mut source = starter(name);
        source.parts[0].features[0]
            .params
            .insert("size".into(), json!([width, 10, 10]));
        source.parts[0].features[0]
            .params
            .insert("anchor".into(), json!("corner"));
        source.occurrences[0].position = vec![json!(5), json!(0), json!(0)];
        save(&temp.path().join(format!("{name}.cadpad")), &source).unwrap();
    }
    let path = temp.path().join("assembly.cadpad");
    let assembly = cadpad_core::native::Document::from_value(json!({
        "schema":"cadpad.native/1","version":1,"name":"Assembly","units":"mm",
        "parts":[
            {"id":"part:a","name":"a","link":{"path":"left.cadpad"}},
            {"id":"part:b","name":"b","link":{"path":"right.cadpad"}}
        ],
        "occurrences":[
            {"id":"occ:a","name":"a","part":"part:a"},
            {"id":"occ:b","name":"b","part":"part:b","position":[30,0,0]},
            {"id":"occ:c","name":"c","part":"part:b","position":[60,0,0],"placements":{"occ:body":{"position":[12,0,0],"rotation":[0,0,0]}}}
        ],
        "outputs":[{"id":"out:main","occurrences":["occ:a","occ:b","occ:c"]}]
    }))
    .unwrap();
    save(&path, &assembly).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let job = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = job.resulting_revision.unwrap();
    for (a, b, gap) in [("a/body", "b/body", 20.0), ("b/body", "c/body", 22.0)] {
        let reply = core
            .query_as_actor(
                "test",
                &opened.workspace_id,
                &revision,
                "inspect",
                json!({
                    "query":"distance","entities":[
                        {"revision":revision,"instance_id":a,"entity_id":"part:0"},
                        {"revision":revision,"instance_id":b,"entity_id":"part:0"}
                    ],"pose_version":0
                }),
            )
            .await
            .unwrap();
        assert!(
            (reply["distance"].as_f64().unwrap() - gap).abs() < 1e-3,
            "{reply}"
        );
    }
}

#[tokio::test]
async fn native_tagged_paths_and_sweep_frames_build_exactly() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"TaggedPaths","units":"mm",
        "parts":[
            {"id":"part:line","name":"line","features":[{"id":"feat:line","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":10},
                "path":{"kind":"line","start":[0,0,0],"end":[0,0,40]}
            }}]},
            {"id":"part:poly","name":"poly","features":[{"id":"feat:poly","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":10},
                "path":{"kind":"polyline","points":[[0,0,0],[0,0,20],[0,0,40]]}
            }}]},
            {"id":"part:arc","name":"arc","features":[{"id":"feat:arc","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":4},
                "path":{"kind":"arc","center":[0,0,0],"radius":20,"start_angle":0,"sweep_angle":90,"axis":"z"}
            }}]},
            {"id":"part:torus","name":"torus","features":[{"id":"feat:torus","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":4},
                "path":{"kind":"circle","center":[0,0,0],"radius":20,"axis":"z"}
            }}]},
            {"id":"part:helix","name":"helix","features":[{"id":"feat:helix","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":2},
                "frame":"radial",
                "path":{"kind":"helix","center":[0,0,0],"radius":10,"pitch":5,"height":10,
                    "handedness":"right","axis":"z","start_angle":0}
            }}]},
            {"id":"part:fixed","name":"fixed","features":[{"id":"feat:fixed","kind":"sweep","params":{
                "profile":{"kind":"rectangle","size":[10,4]},
                "frame":"fixed",
                "path":{"kind":"line","start":[0,0,0],"end":[0,0,30]}
            }}]},
            {"id":"part:twist","name":"twist","features":[{"id":"feat:twist","kind":"sweep","params":{
                "profile":{"kind":"rectangle","size":[10,4]},
                "twist":90,
                "path":{"kind":"line","start":[0,0,0],"end":[0,0,30]}
            }}]},
            {"id":"part:reverse","name":"reverse","features":[{"id":"feat:reverse","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":6},
                "reverse":true,
                "path":{"kind":"line","start":[0,0,0],"end":[0,0,20]}
            }}]},
            {"id":"part:composite","name":"composite","features":[{"id":"feat:composite","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":2},
                "path":{"kind":"composite","segments":[
                    {"kind":"line","start":[0,0,0],"end":[0,0,10]},
                    {"kind":"arc","center":[10,0,10],"radius":10,"start_angle":180,"sweep_angle":-90,"axis":"z"}
                ]}
            }}]}
        ],
        "occurrences":[
            {"id":"occ:line","name":"line","part":"part:line"},
            {"id":"occ:poly","name":"poly","part":"part:poly","position":[100,0,0]},
            {"id":"occ:arc","name":"arc","part":"part:arc","position":[200,0,0]},
            {"id":"occ:torus","name":"torus","part":"part:torus","position":[300,0,0]},
            {"id":"occ:helix","name":"helix","part":"part:helix","position":[400,0,0]},
            {"id":"occ:fixed","name":"fixed","part":"part:fixed","position":[500,0,0]},
            {"id":"occ:twist","name":"twist","part":"part:twist","position":[600,0,0]},
            {"id":"occ:reverse","name":"reverse","part":"part:reverse","position":[700,0,0]},
            {"id":"occ:composite","name":"composite","part":"part:composite","position":[800,0,0]}
        ],
        "outputs":[{"id":"out:main","occurrences":[
            "occ:line","occ:poly","occ:arc","occ:torus","occ:helix",
            "occ:fixed","occ:twist","occ:reverse","occ:composite"
        ]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("tagged-paths.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let part = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()
    };
    let volume = |name: &str| part(name)["volume"].as_f64().unwrap();
    let cylinder = std::f64::consts::PI * 25.0 * 40.0;
    assert!(
        (volume("line") - cylinder).abs() < 1e-2 * cylinder,
        "{}",
        volume("line")
    );
    assert!(
        (volume("poly") - cylinder).abs() < 1e-2 * cylinder,
        "{}",
        volume("poly")
    );
    let arc_length = 20.0 * std::f64::consts::FRAC_PI_2;
    let arc_volume = std::f64::consts::PI * 4.0 * arc_length;
    assert!(
        (volume("arc") - arc_volume).abs() < 2e-2 * arc_volume,
        "arc {} != {arc_volume}",
        volume("arc")
    );
    let torus_volume = std::f64::consts::PI * 4.0 * 2.0 * std::f64::consts::PI * 20.0;
    assert!(
        (volume("torus") - torus_volume).abs() < 2e-2 * torus_volume,
        "torus {} != {torus_volume}",
        volume("torus")
    );
    let helix_length = ((2.0 * std::f64::consts::PI * 10.0 * 2.0).powi(2) + 100.0).sqrt();
    let helix_volume = std::f64::consts::PI * helix_length;
    assert!(
        (volume("helix") - helix_volume).abs() < 3e-2 * helix_volume,
        "helix {} != {helix_volume}",
        volume("helix")
    );
    assert!(
        (volume("fixed") - 1200.0).abs() < 1e-2,
        "{}",
        volume("fixed")
    );
    assert!(
        (volume("twist") - 1200.0).abs() < 6e-2 * 1200.0,
        "twist {} != 1200",
        volume("twist")
    );
    let reverse_volume = std::f64::consts::PI * 9.0 * 20.0;
    assert!(
        (volume("reverse") - reverse_volume).abs() < 1e-2 * reverse_volume,
        "reverse {} != {reverse_volume}",
        volume("reverse")
    );
    assert!(volume("composite") > 20.0, "{}", volume("composite"));
    for name in [
        "line",
        "poly",
        "arc",
        "torus",
        "helix",
        "fixed",
        "twist",
        "reverse",
        "composite",
    ] {
        let item = part(name);
        assert!(item["volume"].as_f64().unwrap() > 0.0, "{name}: {item}");
        assert_eq!(item["topology"]["loose_edges"], 0, "{name}: {item}");
        assert!(
            !item["features"].as_object().unwrap().is_empty(),
            "{name}: {item}"
        );
    }
    let step = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    assert!(step["bytes"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn native_rotor_seven_blades_pattern_union_and_bore() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let rotor = json!({
        "schema":"cadpad.native/1","version":1,"name":"Rotor","units":"mm",
        "parameters":{
            "blade_count":{"value":7,"unit":"scalar","minimum":3,"maximum":16},
            "hub_diameter":{"value":40,"unit":"mm","minimum":20,"maximum":80},
            "bore":{"value":8,"unit":"mm","minimum":2,"maximum":16},
            "height":{"value":8,"unit":"mm","minimum":2,"maximum":40},
            "blade_length":{"value":40,"unit":"mm","minimum":20,"maximum":80},
            "blade_width":{"value":6,"unit":"mm","minimum":2,"maximum":20}
        },
        "materials":{"steel":{"density_kg_m3":7850}},
        "parts":[
            {"id":"part:rotor","name":"rotor","material":"steel","features":[
                {"id":"feat:blade","kind":"extrude","params":{
                    "profile":{"kind":"rectangle","size":["blade_length","blade_width"],"center":["blade_length / 2",0]},
                    "height":"height"
                }},
                {"id":"feat:blades","kind":"pattern","params":{
                    "kind":"circular","count":"blade_count","center":[0,0,0],"axis":"z"
                }},
                {"id":"feat:hub","kind":"cylinder","params":{"diameter":"hub_diameter","height":"height"}},
                {"id":"feat:bore","kind":"hole","params":{"diameter":"bore","at":[0,0],"through":true}}
            ]}
        ],
        "occurrences":[{"id":"occ:rotor","name":"rotor","part":"part:rotor"}],
        "outputs":[{"id":"out:rotor","occurrences":["occ:rotor"],"formats":["step","stl"]}]
    });
    let document = cadpad_core::native::Document::from_value(rotor.clone()).unwrap();
    document.compile().unwrap();
    // The frozen fixture uses the same occurrence circular pattern; compile it
    // here so the fixture and the inline feature-level rotor stay in sync.
    let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/procedural/rotor.cadpad");
    let fixture =
        cadpad_core::native::Document::parse(&std::fs::read(&fixture_path).unwrap()).unwrap();
    let fixture_plan = fixture.compile().unwrap().plan;
    assert_eq!(fixture_plan.parts.len(), 2);
    assert_eq!(fixture_plan.occurrences.len(), 8);
    let expected_volume = |blades: f64| -> f64 {
        let radius = 20.0_f64;
        let bore_radius = 4.0_f64;
        let height = 8.0_f64;
        let length = 40.0_f64;
        let width = 6.0_f64;
        let strip = width / 2.0 * (radius * radius - (width / 2.0).powi(2)).sqrt()
            + radius * radius * (width / (2.0 * radius)).asin();
        let blade_outside = length * width - strip;
        std::f64::consts::PI * (radius * radius - bore_radius * bore_radius) * height
            + blades * blade_outside * height
    };
    let path = temp.path().join("rotor.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = project["model"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["instance_id"] == "rotor")
        .unwrap();
    let volume = part["volume"].as_f64().unwrap();
    let expected = expected_volume(7.0);
    assert!(
        (volume - expected).abs() < 5e-3 * expected,
        "{volume} != {expected}"
    );
    assert_eq!(part["topology"]["loose_edges"], 0, "{part}");
    assert!(part["face_count"].as_u64().unwrap() > 8, "{part}");
    assert!(
        (part["mass_kg"].as_f64().unwrap() - volume * 1e-9 * 7850.0).abs()
            < 1e-3 * volume * 1e-9 * 7850.0
    );
    let (draft, _, _) = core
        .edit_native(
            &opened.workspace_id,
            &revision,
            None,
            cadpad_core::native::Edit::SetParameter {
                name: "blade_count".into(),
                value: cadpad_core::native::ExprValue::Number(9.0),
            },
            false,
            "test",
        )
        .await
        .unwrap();
    let second = build(&core, &opened.workspace_id, &revision, &draft.id).await;
    let second_revision = second.resulting_revision.unwrap();
    assert_ne!(revision, second_revision);
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = project["model"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["instance_id"] == "rotor")
        .unwrap();
    let nine = part["volume"].as_f64().unwrap();
    let expected_nine = expected_volume(9.0);
    assert!(
        (nine - expected_nine).abs() < 5e-3 * expected_nine,
        "{nine} != {expected_nine}"
    );
    let compile_error = |value: Value| -> cadpad_core::Error {
        match cadpad_core::native::Document::from_value(value) {
            Ok(document) => document.compile().unwrap_err(),
            Err(error) => error,
        }
    };
    for bad in [0.0, 2.0, 17.0] {
        let mut value = rotor.clone();
        value["parameters"]["blade_count"]["value"] = json!(bad);
        let error = compile_error(value);
        assert_eq!(error.code(), "PARAMETER_OUT_OF_RANGE", "{bad}: {error}");
    }
    for bad in [1, 65] {
        let mut value = rotor.clone();
        value["parts"][0]["features"][1]["params"]["count"] = json!(bad);
        let error = compile_error(value);
        assert!(error.code() == "INVALID_PARAMETER", "{bad}: {error}");
        assert!(error.to_string().contains("count"), "{bad}: {error}");
    }
    let fixture_file = temp.path().join("fixture-rotor.cadpad");
    cadpad_core::native::project::save(&fixture_file, &fixture).unwrap();
    let fixture_opened = core.open_native(&fixture_file, "test").await.unwrap();
    let fixture_built = build(
        &core,
        &fixture_opened.workspace_id,
        &fixture_opened.base_revision,
        &fixture_opened.draft.id,
    )
    .await;
    assert_eq!(
        fixture_built.state,
        JobState::Succeeded,
        "{fixture_built:?}"
    );
    let fixture_project = core
        .get_project(&fixture_opened.workspace_id)
        .await
        .unwrap();
    let fixture_parts = fixture_project["model"]["parts"].as_array().unwrap();
    assert_eq!(fixture_parts.len(), 8);
    let fixture_total: f64 = fixture_parts
        .iter()
        .map(|part| part["volume"].as_f64().unwrap())
        .sum();
    let fixture_expected = std::f64::consts::PI * 3072.0 + 7.0 * 576.0;
    assert!(
        (fixture_total - fixture_expected).abs() < 1e-4 * fixture_expected,
        "{fixture_total} != {fixture_expected}"
    );
}

#[tokio::test]
async fn native_transforms_and_reusable_definitions_build_exactly() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Transforms","units":"mm",
        "parts":[
            {"id":"part:shifted","name":"shifted","features":[
                {"id":"feat:box","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}},
                {"id":"feat:move","kind":"transform","params":{"translate":[20,5,0]}}
            ]},
            {"id":"part:mirrored","name":"mirrored","features":[
                {"id":"feat:box","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}},
                {"id":"feat:mirror","kind":"transform","params":{"mirror":"x","about":[0,0,0]}}
            ]},
            {"id":"part:rotated","name":"rotated","features":[
                {"id":"feat:box","kind":"box","params":{"size":[10,4,2],"anchor":"corner"}},
                {"id":"feat:turn","kind":"transform","params":{"rotate":[0,0,90],"about":[0,0,0]}}
            ]},
            {"id":"part:cutter","name":"cutter","features":[
                {"id":"feat:tool","kind":"box","params":{"size":[4,4,4],"anchor":"corner"}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:shifted","name":"shifted","part":"part:shifted"},
            {"id":"occ:mirrored","name":"mirrored","part":"part:mirrored"},
            {"id":"occ:rotated","name":"rotated","part":"part:rotated"},
            {"id":"occ:cutter_a","name":"cutter_a","part":"part:cutter","position":[30,0,0]},
            {"id":"occ:cutter_b","name":"cutter_b","part":"part:cutter","position":[40,0,0]}
        ],
        "outputs":[{"id":"out:main","occurrences":["occ:shifted","occ:mirrored","occ:rotated","occ:cutter_a","occ:cutter_b"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("transforms.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{first:?}");
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let part = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()
    };
    let min = |name: &str| part(name)["bounds"]["min"].clone();
    let max = |name: &str| part(name)["bounds"]["max"].clone();
    for (actual, expected) in min("shifted")
        .as_array()
        .unwrap()
        .iter()
        .zip([20.0, 5.0, 0.0])
    {
        assert!((actual.as_f64().unwrap() - expected).abs() < 1e-6);
    }
    for (actual, expected) in max("shifted")
        .as_array()
        .unwrap()
        .iter()
        .zip([30.0, 15.0, 10.0])
    {
        assert!((actual.as_f64().unwrap() - expected).abs() < 1e-6);
    }
    for (actual, expected) in min("mirrored")
        .as_array()
        .unwrap()
        .iter()
        .zip([-10.0, 0.0, 0.0])
    {
        assert!((actual.as_f64().unwrap() - expected).abs() < 1e-6);
    }
    for (actual, expected) in max("mirrored")
        .as_array()
        .unwrap()
        .iter()
        .zip([0.0, 10.0, 10.0])
    {
        assert!((actual.as_f64().unwrap() - expected).abs() < 1e-6);
    }
    for (actual, expected) in min("rotated")
        .as_array()
        .unwrap()
        .iter()
        .zip([-4.0, 0.0, 0.0])
    {
        assert!((actual.as_f64().unwrap() - expected).abs() < 1e-6);
    }
    for (actual, expected) in max("rotated")
        .as_array()
        .unwrap()
        .iter()
        .zip([0.0, 10.0, 2.0])
    {
        assert!((actual.as_f64().unwrap() - expected).abs() < 1e-6);
    }
    let a = part("cutter_a");
    let b = part("cutter_b");
    assert!((a["volume"].as_f64().unwrap() - 64.0).abs() < 1e-6);
    assert_eq!(a["volume"], b["volume"]);
    assert_eq!(
        a["geometry_fingerprint"]["sha256"],
        b["geometry_fingerprint"]["sha256"]
    );
    assert_eq!(b["position"], json!([40.0, 0.0, 0.0]));
}

#[tokio::test]
async fn native_tagged_path_degenerate_validation_and_helix_lead() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let doc_with_path = |path: Value| {
        json!({
            "schema":"cadpad.native/1","version":1,"name":"Path validation","units":"mm",
            "parts":[{"id":"part:s","name":"s","features":[{"id":"feat:s","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":2},"path":path
            }}]}],
            "occurrences":[{"id":"occ:s","name":"s","part":"part:s"}],
            "outputs":[{"id":"out:s","occurrences":["occ:s"]}]
        })
    };
    let error_for = |path: Value| -> cadpad_core::Error {
        match cadpad_core::native::Document::from_value(doc_with_path(path)) {
            Ok(document) => document.compile().unwrap_err(),
            Err(error) => error,
        }
    };
    let cases = [
        (
            json!({"kind":"line","start":[0,0,0],"end":[0,0,0]}),
            "zero length",
        ),
        (
            json!({"kind":"arc","center":[0,0,0],"radius":0,"sweep_angle":90}),
            "radius must be positive",
        ),
        (
            json!({"kind":"arc","center":[0,0,0],"radius":10,"sweep_angle":0}),
            "sweep_angle",
        ),
        (
            json!({"kind":"circle","center":[0,0,0],"radius":0}),
            "circle radius must be positive",
        ),
        (
            json!({"kind":"helix","center":[0,0,0],"radius":10,"pitch":0,"height":10}),
            "radius, pitch and height must be positive",
        ),
        (
            json!({"kind":"helix","center":[0,0,0],"radius":10,"pitch":2,"height":10,"lead":0}),
            "lead must be positive",
        ),
        (
            json!({"kind":"helix","center":[0,0,0],"radius":10,"pitch":2,"height":10,"handedness":"up"}),
            "handedness must be right or left",
        ),
        (
            json!({"kind":"polyline","points":[[0,0,0],[0,0,0],[0,0,10]]}),
            "zero-length segment",
        ),
        (
            json!({"kind":"composite","segments":[
                {"kind":"line","start":[0,0,0],"end":[0,0,10]},
                {"kind":"line","start":[5,0,10],"end":[5,0,20]}
            ]}),
            "do not meet",
        ),
        (
            json!({"kind":"helix","center":[0,0,0],"radius":10,"pitch":0.01,"height":1000}),
            "too many turns",
        ),
    ];
    for (path, needle) in cases {
        let error = error_for(path);
        assert_eq!(error.code(), "INVALID_PARAMETER", "{error}");
        assert!(error.to_string().contains(needle), "{needle}: {error}");
    }
    let schema = cadpad_core::native::schema();
    let paths = schema["$defs"]["path"]["oneOf"].as_array().unwrap();
    for (kind, fields) in [
        ("line", vec!["start", "end"]),
        (
            "arc",
            vec!["center", "radius", "start_angle", "sweep_angle", "axis"],
        ),
        ("circle", vec!["center", "radius", "axis"]),
        (
            "helix",
            vec![
                "center",
                "radius",
                "pitch",
                "height",
                "handedness",
                "axis",
                "start_angle",
                "lead",
            ],
        ),
        ("composite", vec!["segments"]),
    ] {
        let entry = paths
            .iter()
            .find(|entry| entry["properties"]["kind"]["const"] == kind)
            .unwrap_or_else(|| panic!("missing path kind {kind}"));
        for field in fields {
            assert!(
                entry["properties"][field]["description"].is_string(),
                "path {kind}.{field} needs a schema description"
            );
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Helix lead","units":"mm",
        "parts":[
            {"id":"part:pitch","name":"pitch","features":[{"id":"feat:pitch","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":2},
                "path":{"kind":"helix","center":[0,0,0],"radius":10,"pitch":5,"height":10,"handedness":"right","axis":"z","start_angle":0}
            }}]},
            {"id":"part:lead","name":"lead","features":[{"id":"feat:lead","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":2},
                "path":{"kind":"helix","center":[0,0,0],"radius":10,"pitch":5,"lead":10,"height":10,"handedness":"right","axis":"z","start_angle":0}
            }}]},
            {"id":"part:left","name":"left","features":[{"id":"feat:left","kind":"sweep","params":{
                "profile":{"kind":"circle","diameter":2},
                "path":{"kind":"helix","center":[0,0,0],"radius":10,"pitch":5,"height":10,"handedness":"left","axis":"z","start_angle":0}
            }}]}
        ],
        "occurrences":[
            {"id":"occ:pitch","name":"pitch","part":"part:pitch"},
            {"id":"occ:lead","name":"lead","part":"part:lead","position":[100,0,0]},
            {"id":"occ:left","name":"left","part":"part:left","position":[200,0,0]}
        ],
        "outputs":[{"id":"out:main","occurrences":["occ:pitch","occ:lead","occ:left"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("helix-lead.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{first:?}");
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let part = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()
    };
    let length = |turns: f64| -> f64 {
        ((2.0 * std::f64::consts::PI * 10.0 * turns).powi(2) + 10.0_f64.powi(2)).sqrt()
    };
    let pitch_volume = part("pitch")["volume"].as_f64().unwrap();
    let lead_volume = part("lead")["volume"].as_f64().unwrap();
    let left_volume = part("left")["volume"].as_f64().unwrap();
    let pitch_expected = std::f64::consts::PI * length(2.0);
    let lead_expected = std::f64::consts::PI * length(1.0);
    assert!(
        (pitch_volume - pitch_expected).abs() < 5e-2 * pitch_expected,
        "{pitch_volume} != {pitch_expected}"
    );
    assert!(
        (lead_volume - lead_expected).abs() < 5e-2 * lead_expected,
        "{lead_volume} != {lead_expected}"
    );
    assert!(
        (left_volume - pitch_expected).abs() < 5e-2 * pitch_expected,
        "{left_volume} != {pitch_expected}"
    );
    assert_ne!(
        part("pitch")["geometry_fingerprint"]["sha256"],
        part("left")["geometry_fingerprint"]["sha256"]
    );
}

#[tokio::test]
async fn native_sweep_self_intersection_and_endpoint_trimming() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let doc_with_params = |params: Value| {
        json!({
            "schema":"cadpad.native/1","version":1,"name":"Sweep validation","units":"mm",
            "parts":[{"id":"part:s","name":"s","features":[{"id":"feat:s","kind":"sweep","params":params}]}],
            "occurrences":[{"id":"occ:s","name":"s","part":"part:s"}],
            "outputs":[{"id":"out:s","occurrences":["occ:s"]}]
        })
    };
    let error_for = |params: Value| -> cadpad_core::Error {
        match cadpad_core::native::Document::from_value(doc_with_params(params)) {
            Ok(document) => document.compile().unwrap_err(),
            Err(error) => error,
        }
    };
    let cases = [
        (
            json!({"profile":{"kind":"circle","diameter":60},"frame":"radial",
                "path":{"kind":"circle","center":[0,0,0],"radius":20,"axis":"z"}}),
            vec!["self-intersects", "path axis"],
        ),
        (
            json!({"profile":{"kind":"rectangle","size":[2,4],"center":[-1,0]},"frame":"radial",
                "path":{"kind":"helix","center":[0,0,0],"radius":10,"pitch":2,"height":10}}),
            vec!["self-intersects", "exceeds helix lead"],
        ),
        (
            json!({"profile":{"kind":"circle","diameter":2},"frame":"radial",
                "path":{"kind":"line","start":[0,0,0],"end":[0,0,10]}}),
            vec!["radial sweep frame requires"],
        ),
        (
            json!({"profile":{"kind":"circle","diameter":2},"frame":"fixed",
                "path":{"kind":"circle","center":[0,0,0],"radius":10}}),
            vec!["closed-path sweep"],
        ),
        (
            json!({"profile":{"kind":"rectangle","size":[10,10],"holes":[{"kind":"circle","diameter":2}]},
                "twist":30,"path":{"kind":"line","start":[0,0,0],"end":[0,0,10]}}),
            vec!["inner profile loops"],
        ),
    ];
    for (params, needles) in cases {
        let error = error_for(params);
        assert_eq!(error.code(), "INVALID_PARAMETER", "{error}");
        for needle in needles {
            assert!(error.to_string().contains(needle), "{needle}: {error}");
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Sweep trim","units":"mm",
        "parts":[{"id":"part:trim","name":"trim","features":[{"id":"feat:trim","kind":"sweep","params":{
            "profile":{"kind":"rectangle","size":[2,1]},
            "frame":"radial",
            "path":{"kind":"helix","center":[0,0,0],"radius":10,"pitch":4,"height":12,"handedness":"right","axis":"z"}
        }}]}],
        "occurrences":[{"id":"occ:trim","name":"trim","part":"part:trim"}],
        "outputs":[{"id":"out:trim","occurrences":["occ:trim"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("trim.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{first:?}");
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];
    assert!(part["volume"].as_f64().unwrap() > 0.0, "{part}");
    assert_eq!(part["topology"]["loose_edges"], 0, "{part}");
    let min_z = part["bounds"]["min"][2].as_f64().unwrap();
    let max_z = part["bounds"]["max"][2].as_f64().unwrap();
    assert!(
        min_z >= -0.02,
        "endpoint trimming should remove the start overhang: {min_z}"
    );
    assert!(
        max_z <= 12.02,
        "endpoint trimming should remove the end overhang: {max_z}"
    );
}

#[tokio::test]
async fn native_modeled_thread_pipeline_and_step_reopen() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Modeled thread","units":"mm",
        "parts":[
            {"id":"part:shaft","name":"shaft","features":[
                {"id":"feat:shank","kind":"cylinder","params":{"diameter":12,"height":30}},
                {"id":"feat:groove","kind":"sweep","operation":"cut","params":{
                    "profile":{"kind":"rectangle","size":[1.2,1.0],"center":[-0.4,0]},
                    "frame":"radial",
                    "path":{"kind":"helix","center":[0,0,5],"radius":6,"pitch":2,"height":20,"handedness":"right","axis":"z","start_angle":0}
                }}
            ]},
            {"id":"part:shaft_left","name":"shaft_left","features":[
                {"id":"feat:shank","kind":"cylinder","params":{"diameter":12,"height":30}},
                {"id":"feat:groove","kind":"sweep","operation":"cut","params":{
                    "profile":{"kind":"rectangle","size":[1.2,1.0],"center":[-0.4,0]},
                    "frame":"radial",
                    "path":{"kind":"helix","center":[0,0,5],"radius":6,"pitch":2,"height":20,"handedness":"left","axis":"z","start_angle":0}
                }}
            ]}
        ],
        "occurrences":[
            {"id":"occ:shaft","name":"shaft","part":"part:shaft"},
            {"id":"occ:shaft_left","name":"shaft_left","part":"part:shaft_left","position":[30,0,0]}
        ],
        "outputs":[{"id":"out:threads","occurrences":["occ:shaft","occ:shaft_left"],"formats":["step","stl"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let compiled = document.compile().unwrap();
    let sweep_params = &compiled.plan.parts[0].features[1].params;
    assert_eq!(sweep_params["frame"], "radial");
    assert_eq!(sweep_params["path"]["pitch"], 2.0);
    assert_eq!(sweep_params["path"]["height"], 20.0);
    assert_eq!(sweep_params["path"]["handedness"], "right");
    let path = temp.path().join("modeled-thread.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let part = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()
    };
    let cylinder = std::f64::consts::PI * 36.0 * 30.0;
    let volume = part("shaft")["volume"].as_f64().unwrap();
    assert!(
        volume < cylinder * 0.99 && volume > cylinder * 0.7,
        "{volume} vs {cylinder}"
    );
    let left_volume = part("shaft_left")["volume"].as_f64().unwrap();
    assert!(
        (left_volume - volume).abs() < 1e-2 * volume,
        "{left_volume} vs {volume}"
    );
    assert_ne!(
        part("shaft")["geometry_fingerprint"]["sha256"],
        part("shaft_left")["geometry_fingerprint"]["sha256"]
    );
    for name in ["shaft", "shaft_left"] {
        let item = part(name);
        assert_eq!(item["topology"]["loose_edges"], 0, "{name}: {item}");
        assert!(item["face_count"].as_u64().unwrap() > 6, "{name}: {item}");
        assert!(item["mass_kg"].as_f64().unwrap() > 0.0, "{name}: {item}");
    }
    let section = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "inspect",
            json!({
                "query":"section","axis":"x","offset":0,"radial_axis":"z",
                "entities":[{"revision":revision,"instance_id":"shaft","entity_id":"part:0"}],
                "pose_version":0
            }),
        )
        .await
        .unwrap();
    let axial = &section["sections"][0];
    assert!(axial["edges"].as_u64().unwrap() > 4, "{section}");
    let radial = &axial["radial"];
    assert!(
        (radial["max"].as_f64().unwrap() - 6.0).abs() < 0.25,
        "{section}"
    );
    assert!(
        (radial["min"].as_f64().unwrap() - 5.0).abs() < 0.25,
        "{section}"
    );
    let section_bounds = &axial["bounds"];
    assert!(
        (section_bounds["min"][2].as_f64().unwrap()).abs() < 0.05,
        "{section}"
    );
    assert!(
        (section_bounds["max"][2].as_f64().unwrap() - 30.0).abs() < 0.05,
        "{section}"
    );
    // STEP reopen: import the exported solid into a fresh project and compare
    // its exact volume, bounds and topology.
    let exported = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    let step_bytes = core
        .artifact(
            &opened.workspace_id,
            &revision,
            exported["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    let reimport = temp.path().join("reimport-thread");
    std::fs::create_dir_all(reimport.join("assets")).unwrap();
    std::fs::write(reimport.join("assets/shaft.step"), &step_bytes).unwrap();
    let imported = json!({
        "schema":"cadpad.native/1","version":1,"name":"Reimported shaft","units":"mm",
        "assets":{"shaft.step":{"path":"shaft.step","kind":"step"}},
        "parts":[{"id":"part:imported","name":"imported","features":[
            {"id":"feat:import","kind":"step_import","params":{"asset":"shaft.step"}}
        ]}],
        "occurrences":[{"id":"occ:imported","name":"imported","part":"part:imported"}],
        "outputs":[{"id":"out:imported","occurrences":["occ:imported"]}]
    });
    cadpad_core::native::project::save(
        &reimport.join("imported.cadpad"),
        &cadpad_core::native::Document::from_value(imported).unwrap(),
    )
    .unwrap();
    let reopened = core
        .open_native(&reimport.join("imported.cadpad"), "test")
        .await
        .unwrap();
    let rebuilt = build(
        &core,
        &reopened.workspace_id,
        &reopened.base_revision,
        &reopened.draft.id,
    )
    .await;
    assert_eq!(rebuilt.state, JobState::Succeeded, "{rebuilt:?}");
    let reopened_project = core.get_project(&reopened.workspace_id).await.unwrap();
    let imported_part = &reopened_project["model"]["parts"][0];
    let imported_volume = imported_part["volume"].as_f64().unwrap();
    assert!(
        (imported_volume - volume).abs() < 5e-4 * volume,
        "{imported_volume} vs {volume}"
    );
    assert_eq!(
        imported_part["topology"]["loose_edges"], 0,
        "{imported_part}"
    );
    for (actual, expected) in imported_part["bounds"]["size"]
        .as_array()
        .unwrap()
        .iter()
        .zip([12.0, 12.0, 30.0])
    {
        assert!(
            (actual.as_f64().unwrap() - expected).abs() < 0.05,
            "{imported_part}"
        );
    }
}

#[tokio::test]
async fn native_internal_multistart_and_custom_threads_with_annotations() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let threads = json!({
        "schema":"cadpad.native/1","version":1,"name":"Thread cases","units":"mm",
        "parts":[
            {"id":"part:external_single","name":"external_single","features":[
                {"id":"feat:shank","kind":"cylinder","params":{"diameter":12,"height":30}},
                {"id":"feat:thread","kind":"thread","params":{"diameter":12,"pitch":2,"length":20,"depth":1,"starts":1,"handedness":"right","at":[0,0,5],"axis":"z"}}
            ]},
            {"id":"part:external_multi","name":"external_multi","features":[
                {"id":"feat:shank","kind":"cylinder","params":{"diameter":12,"height":30}},
                {"id":"feat:thread","kind":"thread","params":{"diameter":12,"pitch":2,"length":20,"depth":1,"starts":3,"handedness":"right","at":[0,0,5],"axis":"z"}}
            ]},
            {"id":"part:internal","name":"internal","features":[
                {"id":"feat:body","kind":"cylinder","params":{"diameter":20,"height":12}},
                {"id":"feat:bore","kind":"hole","params":{"diameter":8,"at":[0,0],"through":true}},
                {"id":"feat:thread","kind":"thread","params":{"diameter":10,"pitch":2,"length":8,"depth":1,"starts":1,"internal":true,"at":[0,0,2],"axis":"z"}}
            ]},
            {"id":"part:custom","name":"custom","features":[
                {"id":"feat:shank","kind":"cylinder","params":{"diameter":12,"height":30}},
                {"id":"feat:thread","kind":"thread","params":{"diameter":12,"pitch":1.75,"length":18,"depth":0.8,"starts":2,"handedness":"left","at":[0,0,3],"axis":"z"}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:external_single","name":"external_single","part":"part:external_single"},
            {"id":"occ:external_multi","name":"external_multi","part":"part:external_multi","position":[30,0,0]},
            {"id":"occ:internal","name":"internal","part":"part:internal","position":[60,0,0]},
            {"id":"occ:custom","name":"custom","part":"part:custom","position":[90,0,0]}
        ],
        "outputs":[{"id":"out:threads","occurrences":["occ:external_single","occ:external_multi","occ:internal","occ:custom"]}]
    });
    let document = cadpad_core::native::Document::from_value(threads.clone()).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("thread-cases.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let part = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()
    };
    let cylinder = std::f64::consts::PI * 36.0 * 30.0;
    let single = part("external_single")["volume"].as_f64().unwrap();
    let multi = part("external_multi")["volume"].as_f64().unwrap();
    assert!(
        single < cylinder * 0.99 && single > cylinder * 0.75,
        "{single} vs {cylinder}"
    );
    assert!(
        multi < cylinder * 0.99 && multi > cylinder * 0.6,
        "{multi} vs {cylinder}"
    );
    assert_ne!(
        part("external_single")["geometry_fingerprint"]["sha256"],
        part("external_multi")["geometry_fingerprint"]["sha256"]
    );
    let annulus = std::f64::consts::PI * (100.0 - 16.0) * 12.0;
    let internal = part("internal")["volume"].as_f64().unwrap();
    assert!(
        internal < annulus * 0.99 && internal > annulus * 0.5,
        "{internal} vs {annulus}"
    );
    let custom = part("custom")["volume"].as_f64().unwrap();
    assert!(custom > 0.0 && custom < cylinder, "{custom}");
    for name in ["external_single", "external_multi", "internal", "custom"] {
        let item = part(name);
        assert_eq!(item["topology"]["loose_edges"], 0, "{name}: {item}");
        assert!(item["mass_kg"].as_f64().unwrap() > 0.0, "{name}: {item}");
        assert!(item["face_count"].as_u64().unwrap() > 6, "{name}: {item}");
    }
    let section = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "inspect",
            json!({
                "query":"section","axis":"x","offset":0,"radial_axis":"z",
                "entities":[{"revision":revision,"instance_id":"external_single","entity_id":"part:0"}],
                "pose_version":0
            }),
        )
        .await
        .unwrap();
    let radial = &section["sections"][0]["radial"];
    assert!(
        (radial["max"].as_f64().unwrap() - 6.0).abs() < 0.3,
        "{section}"
    );
    assert!(
        (radial["min"].as_f64().unwrap() - 5.0).abs() < 0.3,
        "{section}"
    );
    // Annotations and geometry are separate: adding a cosmetic thread note must
    // not change any part key, while the document digest and saved bytes do.
    let without = cadpad_core::native::Document::from_value(threads.clone()).unwrap();
    let mut with_annotation = threads.clone();
    with_annotation["annotations"] = json!([{
        "id":"ann:thread","label":"M12x2 custom single start right-hand (cosmetic only)",
        "part":"part:external_single","kind":"thread",
        "value":{"pitch_mm":2.0,"starts":1,"hand":"right","standard_claimed":false}
    }]);
    let with = cadpad_core::native::Document::from_value(with_annotation).unwrap();
    assert_ne!(without.digest().unwrap(), with.digest().unwrap());
    let key_of = |document: &cadpad_core::native::Document, part: &str| {
        document
            .compile()
            .unwrap()
            .plan
            .parts
            .iter()
            .find(|item| item.id == part)
            .unwrap()
            .key
            .clone()
    };
    assert_eq!(
        key_of(&without, "part:external_single"),
        key_of(&with, "part:external_single")
    );
    let annotation_path = temp.path().join("annotated-thread.cadpad");
    cadpad_core::native::project::save(&annotation_path, &with).unwrap();
    let reopened = cadpad_core::native::project::read(&annotation_path).unwrap();
    assert_eq!(reopened.annotations.len(), 1);
    assert_eq!(reopened.annotations[0].id, "ann:thread");
    assert!(reopened.annotations[0].label.contains("cosmetic only"));
    assert_eq!(
        key_of(&reopened, "part:external_single"),
        key_of(&without, "part:external_single")
    );
    // Standards presets must not claim compliance without an approved table.
    let capabilities = cadpad_core::native::capabilities();
    assert_eq!(capabilities["thread_standards"]["compliance_claims"], false);
    assert!(
        capabilities["thread_standards"]["presets"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let thread = capabilities["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|operation| operation["kind"] == "thread")
        .unwrap();
    assert!(
        thread["description"]
            .as_str()
            .unwrap()
            .contains("no standard")
    );
    // Invalid thread parameters fail before the kernel with parameter details.
    let compile_error = |feature_params: Value| -> cadpad_core::Error {
        let mut value = threads.clone();
        value["parts"][3]["features"][1]["params"] = feature_params;
        match cadpad_core::native::Document::from_value(value) {
            Ok(document) => document.compile().unwrap_err(),
            Err(error) => error,
        }
    };
    let starts_error = compile_error(
        json!({"diameter":12,"pitch":1.75,"length":18,"depth":0.8,"starts":0,"at":[0,0,3]}),
    );
    assert!(
        starts_error.to_string().contains("starts"),
        "{starts_error}"
    );
    let depth_error =
        compile_error(json!({"diameter":12,"pitch":1.75,"length":18,"depth":6,"at":[0,0,3]}));
    assert!(depth_error.to_string().contains("depth"), "{depth_error}");
    let hand_error = compile_error(
        json!({"diameter":12,"pitch":1.75,"length":18,"depth":0.8,"handedness":"up","at":[0,0,3]}),
    );
    assert!(
        hand_error.to_string().contains("handedness"),
        "{hand_error}"
    );
}

#[tokio::test]
async fn native_bezier_bspline_profiles_local_planes_and_nested_loops() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Sketch curves","units":"mm",
        "parts":[
            {"id":"part:bezier","name":"bezier","features":[{"id":"feat:bezier","kind":"extrude","params":{
                "profile":{"kind":"bezier","points":[[10,0],[0,10],[-10,0],[0,-10],[10,0]]},"height":5
            }}]},
            {"id":"part:bspline","name":"bspline","features":[{"id":"feat:bspline","kind":"extrude","params":{
                "profile":{"kind":"bspline","degree":3,"periodic":true,"points":[[10,0],[10,8],[0,12],[-10,8],[-10,0],[-8,-10],[8,-10]]},"height":5
            }}]},
            {"id":"part:loops","name":"loops","features":[{"id":"feat:loops","kind":"extrude","params":{
                "profile":{"kind":"rectangle","size":[40,30],"holes":[
                    {"kind":"circle","diameter":8},
                    {"kind":"bezier","points":[[8,4],[12,8],[16,4],[12,1],[8,4]]},
                    {"kind":"bspline","degree":3,"periodic":true,"points":[[-14,5],[-10,9],[-6,5],[-10,1]]}
                ]},
                "height":5
            }}]},
            {"id":"part:local_x","name":"local_x","features":[{"id":"feat:local_x","kind":"extrude","params":{
                "profile":{"kind":"circle","diameter":10},"height":5,"at":[0,0,0],"axis":"x"
            }}]},
            {"id":"part:local_y","name":"local_y","features":[{"id":"feat:local_y","kind":"extrude","params":{
                "profile":{"kind":"circle","diameter":10},"height":5,"at":[0,0,0],"axis":"y"
            }}]}
        ],
        "occurrences":[
            {"id":"occ:bezier","name":"bezier","part":"part:bezier"},
            {"id":"occ:bspline","name":"bspline","part":"part:bspline","position":[40,0,0]},
            {"id":"occ:loops","name":"loops","part":"part:loops","position":[80,0,0]},
            {"id":"occ:local_x","name":"local_x","part":"part:local_x","position":[0,40,0]},
            {"id":"occ:local_y","name":"local_y","part":"part:local_y","position":[30,40,0]}
        ],
        "outputs":[{"id":"out:sketch","occurrences":["occ:bezier","occ:bspline","occ:loops","occ:local_x","occ:local_y"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("sketch-curves.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{first:?}");
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let part = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()
    };
    for name in ["bezier", "bspline", "loops"] {
        let item = part(name);
        assert!(item["volume"].as_f64().unwrap() > 0.0, "{name}: {item}");
        assert_eq!(item["topology"]["loose_edges"], 0, "{name}: {item}");
        assert!(
            (item["bounds"]["size"][2].as_f64().unwrap() - 5.0).abs() < 1e-6,
            "{name}: {item}"
        );
    }
    let loops = part("loops")["volume"].as_f64().unwrap();
    assert!(
        loops < 40.0 * 30.0 * 5.0 && loops > 0.5 * 40.0 * 30.0 * 5.0,
        "{loops}"
    );
    for (name, expected) in [
        ("local_x", [5.0, 10.0, 10.0]),
        ("local_y", [10.0, 5.0, 10.0]),
    ] {
        let size = part(name)["bounds"]["size"].as_array().unwrap();
        for (actual, expected) in size.iter().zip(expected) {
            assert!(
                (actual.as_f64().unwrap() - expected).abs() < 1e-6,
                "{name}: {}",
                part(name)
            );
        }
    }
    let error_for_profile = |profile: Value| -> cadpad_core::Error {
        let value = json!({
            "schema":"cadpad.native/1","version":1,"name":"Bad profile","units":"mm",
            "parts":[{"id":"part:p","name":"p","features":[{"id":"feat:p","kind":"extrude","params":{"profile":profile,"height":5}}]}],
            "occurrences":[{"id":"occ:p","name":"p","part":"part:p"}],
            "outputs":[{"id":"out:p","occurrences":["occ:p"]}]
        });
        match cadpad_core::native::Document::from_value(value) {
            Ok(document) => document.compile().unwrap_err(),
            Err(error) => error,
        }
    };
    let cases = [
        (
            json!({"kind":"polygon","points":[[0,0],[10,10],[0,10],[10,0]]}),
            "self-intersects",
        ),
        (
            json!({"kind":"rectangle","size":[10,10],"holes":[{"kind":"circle","diameter":2,"center":[20,0]}]}),
            "not inside",
        ),
        (
            json!({"kind":"rectangle","size":[10,10],"holes":[{"kind":"rectangle","size":[2,2],"holes":[{"kind":"circle","diameter":1}]}]}),
            "cannot contain further loops",
        ),
        (
            json!({"kind":"bezier","points":[[0,0],[5,5],[10,0]],"closed":false}),
            "open",
        ),
        (
            json!({"kind":"bspline","points":[[0,0],[5,5],[10,0]],"degree":1}),
            "degree must be 2 or 3",
        ),
    ];
    for (profile, needle) in cases {
        let error = error_for_profile(profile);
        assert!(error.code() == "INVALID_PROFILE", "{error}");
        assert!(error.to_string().contains(needle), "{needle}: {error}");
    }
    let capabilities = cadpad_core::native::capabilities();
    assert_eq!(
        capabilities["sketch_constraint_evaluator"]["status"],
        "definition_only"
    );
    assert_eq!(
        capabilities["sketch_constraint_evaluator"]["geometry_operations_may_run_solver"],
        false
    );
    let schema = cadpad_core::native::schema();
    assert!(
        schema["$defs"]["sketch_constraint"]["description"]
            .as_str()
            .unwrap()
            .contains("separate")
    );
}

#[tokio::test]
async fn native_lofts_correspondence_alignment_guide_taper_and_patterns() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Loft and patterns","units":"mm",
        "parts":[
            {"id":"part:twisted","name":"twisted","features":[{"id":"feat:loft","kind":"loft","params":{"sections":[
                {"profile":{"kind":"rectangle","size":[12,4]},"at":[0,0,0],"rotation":0,"alignment":"center"},
                {"profile":{"kind":"rectangle","size":[9,3]},"at":[0,0,10],"rotation":30,"alignment":"center"},
                {"profile":{"kind":"rectangle","size":[6,2]},"at":[0,0,20],"rotation":60,"scale":1.0,"alignment":"center"}
            ]}}]},
            {"id":"part:guided","name":"guided","features":[{"id":"feat:loft","kind":"loft","params":{
                "sections":[
                    {"profile":{"kind":"rectangle","size":[8,4]},"at":[0,0,0],"alignment":"center"},
                    {"profile":{"kind":"rectangle","size":[8,4]},"at":[5,0,20],"alignment":"center"}
                ],
                "guide":{"kind":"polyline","points":[[0,0,0],[4,0,10],[5,0,20]]},
                "guide_steps":4
            }}]},
            {"id":"part:unguided","name":"unguided","features":[{"id":"feat:loft","kind":"loft","params":{"sections":[
                {"profile":{"kind":"rectangle","size":[8,4]},"at":[0,0,0],"alignment":"center"},
                {"profile":{"kind":"rectangle","size":[8,4]},"at":[5,0,20],"alignment":"center"}
            ]}}]},
            {"id":"part:linear","name":"linear","features":[
                {"id":"feat:seed","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}},
                {"id":"feat:pattern","kind":"pattern","params":{"kind":"linear","count":3,"step":[8,0,0]}}
            ]},
            {"id":"part:pathpat","name":"pathpat","features":[
                {"id":"feat:seed","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}},
                {"id":"feat:pattern","kind":"pattern","params":{
                    "kind":"path","count":3,"path":{"kind":"line","start":[0,0,0],"end":[40,0,0]}
                }}
            ]},
            {"id":"part:mirror","name":"mirror","features":[
                {"id":"feat:seed","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}},
                {"id":"feat:mirror","kind":"transform","params":{"mirror":"x","about":[0,0,0]}}
            ]},
            {"id":"part:rotated","name":"rotated","features":[
                {"id":"feat:seed","kind":"box","params":{"size":[10,4,2],"anchor":"corner"}},
                {"id":"feat:turn","kind":"transform","params":{"rotate":[0,0,90],"about":[0,0,0]}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:twisted","name":"twisted","part":"part:twisted"},
            {"id":"occ:guided","name":"guided","part":"part:guided","position":[30,0,0]},
            {"id":"occ:unguided","name":"unguided","part":"part:unguided","position":[60,0,0]},
            {"id":"occ:linear","name":"linear","part":"part:linear","position":[0,40,0]},
            {"id":"occ:pathpat","name":"pathpat","part":"part:pathpat","position":[50,40,0]},
            {"id":"occ:mirror","name":"mirror","part":"part:mirror","position":[0,80,0]},
            {"id":"occ:rotated","name":"rotated","part":"part:rotated","position":[30,80,0]}
        ],
        "outputs":[{"id":"out:lofts","occurrences":["occ:twisted","occ:guided","occ:unguided","occ:linear","occ:pathpat","occ:mirror","occ:rotated"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("loft-patterns.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{first:?}");
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let part = |name: &str| {
        parts
            .iter()
            .find(|part| part["instance_id"] == name)
            .unwrap()
    };
    let twisted = part("twisted");
    assert!(twisted["volume"].as_f64().unwrap() > 0.0, "{twisted}");
    assert_eq!(twisted["topology"]["loose_edges"], 0, "{twisted}");
    assert!(
        (twisted["bounds"]["min"][2].as_f64().unwrap()).abs() < 1e-6,
        "{twisted}"
    );
    assert!(
        (twisted["bounds"]["max"][2].as_f64().unwrap() - 20.0).abs() < 1e-6,
        "{twisted}"
    );
    let guided = part("guided");
    let unguided = part("unguided");
    assert!(guided["volume"].as_f64().unwrap() > 0.0, "{guided}");
    assert_eq!(guided["topology"]["loose_edges"], 0, "{guided}");
    assert!(
        (guided["bounds"]["max"][2].as_f64().unwrap() - 20.0).abs() < 1e-6,
        "{guided}"
    );
    assert_ne!(
        guided["geometry_fingerprint"]["sha256"],
        unguided["geometry_fingerprint"]["sha256"]
    );
    let linear = part("linear")["volume"].as_f64().unwrap();
    assert!((linear - 2600.0).abs() < 1e-3 * 2600.0, "{linear}");
    let pathpat = part("pathpat");
    assert!(
        (pathpat["volume"].as_f64().unwrap() - 3000.0).abs() < 1e-3 * 3000.0,
        "{pathpat}"
    );
    assert!(
        (pathpat["bounds"]["max"][0].as_f64().unwrap() - 50.0).abs() < 1e-6,
        "{pathpat}"
    );
    assert_eq!(pathpat["topology"]["loose_edges"], 0, "{pathpat}");
    for (name, expected_min, expected_max) in [
        ("mirror", [-10.0, 0.0, 0.0], [0.0, 10.0, 10.0]),
        ("rotated", [-4.0, 0.0, 0.0], [0.0, 10.0, 2.0]),
    ] {
        let item = part(name);
        for (actual, expected) in item["bounds"]["min"]
            .as_array()
            .unwrap()
            .iter()
            .zip(expected_min)
        {
            assert!(
                (actual.as_f64().unwrap() - expected).abs() < 1e-6,
                "{name}: {item}"
            );
        }
        for (actual, expected) in item["bounds"]["max"]
            .as_array()
            .unwrap()
            .iter()
            .zip(expected_max)
        {
            assert!(
                (actual.as_f64().unwrap() - expected).abs() < 1e-6,
                "{name}: {item}"
            );
        }
    }
    let compile_error = |params: Value| -> cadpad_core::Error {
        let value = json!({
            "schema":"cadpad.native/1","version":1,"name":"Bad pattern","units":"mm",
            "parts":[{"id":"part:p","name":"p","features":[
                {"id":"feat:seed","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}},
                {"id":"feat:pattern","kind":"pattern","params":params}
            ]}],
            "occurrences":[{"id":"occ:p","name":"p","part":"part:p"}],
            "outputs":[{"id":"out:p","occurrences":["occ:p"]}]
        });
        match cadpad_core::native::Document::from_value(value) {
            Ok(document) => document.compile().unwrap_err(),
            Err(error) => error,
        }
    };
    let zero_step = compile_error(json!({"kind":"linear","count":3,"step":[0,0,0]}));
    assert!(zero_step.to_string().contains("step"), "{zero_step}");
    let missing_path = compile_error(json!({"kind":"path","count":3}));
    assert_eq!(missing_path.code(), "MISSING_PARAMETER", "{missing_path}");
    let bad_kind = compile_error(json!({"kind":"spiral","count":3}));
    assert!(bad_kind.to_string().contains("pattern kind"), "{bad_kind}");
    for bad in [1, 65] {
        let error = compile_error(json!({"kind":"linear","count":bad,"step":[5,0,0]}));
        assert!(error.code() == "INVALID_PARAMETER", "{bad}: {error}");
        assert!(error.to_string().contains("count"), "{bad}: {error}");
    }
}

#[tokio::test]
async fn native_feature_failures_report_measured_evidence_and_export_checks() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Rounded block","units":"mm",
        "materials":{"steel":{"density_kg_m3":7850}},
        "parts":[{"id":"part:block","name":"block","material":"steel","features":[
            {"id":"feat:base","kind":"box","params":{"size":[40,30,20],"anchor":"corner"}},
            {"id":"feat:round","kind":"fillet","params":{"radius":2,"edges":"vertical"}}
        ]}],
        "occurrences":[{"id":"occ:block","name":"block","part":"part:block"}],
        "outputs":[{"id":"out:block","occurrences":["occ:block"],"formats":["step","stl"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("rounded.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];
    let volume = part["volume"].as_f64().unwrap();
    assert!(volume > 0.0 && volume < 40.0 * 30.0 * 20.0, "{part}");
    assert!(part["mass_kg"].as_f64().unwrap() > 0.0, "{part}");
    assert_eq!(part["topology"]["loose_edges"], 0, "{part}");
    let section = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "inspect",
            json!({
                "query":"section","axis":"z","offset":10,"radial_axis":"z",
                "entities":[{"revision":revision,"instance_id":"block","entity_id":"part:0"}],
                "pose_version":0
            }),
        )
        .await
        .unwrap();
    let cross = &section["sections"][0];
    assert!(cross["edges"].as_u64().unwrap() >= 4, "{section}");
    assert!(
        (cross["bounds"]["min"][0].as_f64().unwrap()).abs() < 1e-6,
        "{section}"
    );
    assert!(
        (cross["bounds"]["max"][0].as_f64().unwrap() - 40.0).abs() < 1e-6,
        "{section}"
    );
    assert!(
        (cross["bounds"]["max"][1].as_f64().unwrap() - 30.0).abs() < 1e-6,
        "{section}"
    );
    let exported = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STEP","pose_version":0}),
        )
        .await
        .unwrap();
    for (actual, expected) in exported["bounds"]["size"]
        .as_array()
        .unwrap()
        .iter()
        .zip([40.0, 30.0, 20.0])
    {
        assert!(
            (actual.as_f64().unwrap() - expected).abs() < 1e-3,
            "{exported}"
        );
    }
    let step_bytes = core
        .artifact(
            &opened.workspace_id,
            &revision,
            exported["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&step_bytes).contains("MANIFOLD_SOLID_BREP"));
    let stl = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format":"STL","pose_version":0}),
        )
        .await
        .unwrap();
    assert!(stl["bytes"].as_u64().unwrap() > 84);
    let reimport = temp.path().join("reimport-block");
    std::fs::create_dir_all(reimport.join("assets")).unwrap();
    std::fs::write(reimport.join("assets/block.step"), &step_bytes).unwrap();
    let imported = json!({
        "schema":"cadpad.native/1","version":1,"name":"Reimported block","units":"mm",
        "assets":{"block.step":{"path":"block.step","kind":"step"}},
        "parts":[{"id":"part:imported","name":"imported","features":[
            {"id":"feat:import","kind":"step_import","params":{"asset":"block.step"}}
        ]}],
        "occurrences":[{"id":"occ:imported","name":"imported","part":"part:imported"}],
        "outputs":[{"id":"out:imported","occurrences":["occ:imported"]}]
    });
    cadpad_core::native::project::save(
        &reimport.join("imported.cadpad"),
        &cadpad_core::native::Document::from_value(imported).unwrap(),
    )
    .unwrap();
    let reopened = core
        .open_native(&reimport.join("imported.cadpad"), "test")
        .await
        .unwrap();
    let rebuilt = build(
        &core,
        &reopened.workspace_id,
        &reopened.base_revision,
        &reopened.draft.id,
    )
    .await;
    assert_eq!(rebuilt.state, JobState::Succeeded, "{rebuilt:?}");
    let reopened_project = core.get_project(&reopened.workspace_id).await.unwrap();
    let imported_part = &reopened_project["model"]["parts"][0];
    let imported_volume = imported_part["volume"].as_f64().unwrap();
    assert!(
        (imported_volume - volume).abs() < 1e-4 * volume,
        "{imported_volume} vs {volume}"
    );
    assert_eq!(
        imported_part["topology"]["loose_edges"], 0,
        "{imported_part}"
    );
    // A too-large fillet must fail with feature identity and measured evidence,
    // never substitute a safe radius.
    let bad_fillet = json!({
        "schema":"cadpad.native/1","version":1,"name":"Bad fillet","units":"mm",
        "parts":[{"id":"part:bad","name":"bad","features":[
            {"id":"feat:base","kind":"box","params":{"size":[20,20,10],"anchor":"corner"}},
            {"id":"feat:round","kind":"fillet","params":{"radius":50,"edges":"vertical"}}
        ]}],
        "occurrences":[{"id":"occ:bad","name":"bad","part":"part:bad"}],
        "outputs":[{"id":"out:bad","occurrences":["occ:bad"]}]
    });
    let bad_path = temp.path().join("bad-fillet.cadpad");
    cadpad_core::native::project::save(
        &bad_path,
        &cadpad_core::native::Document::from_value(bad_fillet).unwrap(),
    )
    .unwrap();
    let opened = core.open_native(&bad_path, "test").await.unwrap();
    let job = core
        .build(
            &opened.workspace_id,
            &opened.base_revision,
            &opened.draft.id,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &opened.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Failed);
    let message = job.diagnostics["message"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        message.contains("Feature `feat:round` (fillet) failed"),
        "{message}"
    );
    assert!(message.contains("radius=50"), "{message}");
    assert!(
        message.contains("no fillet radius was substituted"),
        "{message}"
    );
    assert!(message.contains("bounds"), "{message}");
    let bad_shell = json!({
        "schema":"cadpad.native/1","version":1,"name":"Bad shell","units":"mm",
        "parts":[{"id":"part:bad","name":"bad","features":[
            {"id":"feat:base","kind":"box","params":{"size":[10,10,10],"anchor":"corner"}},
            {"id":"feat:shell","kind":"shell","params":{"thickness":100,"faces":"top"}}
        ]}],
        "occurrences":[{"id":"occ:bad","name":"bad","part":"part:bad"}],
        "outputs":[{"id":"out:bad","occurrences":["occ:bad"]}]
    });
    let shell_path = temp.path().join("bad-shell.cadpad");
    cadpad_core::native::project::save(
        &shell_path,
        &cadpad_core::native::Document::from_value(bad_shell).unwrap(),
    )
    .unwrap();
    let opened = core.open_native(&shell_path, "test").await.unwrap();
    let job = core
        .build(
            &opened.workspace_id,
            &opened.base_revision,
            &opened.draft.id,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &opened.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Failed);
    let message = job.diagnostics["message"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        message.contains("Feature `feat:shell` (shell) failed"),
        "{message}"
    );
    assert!(message.contains("thickness=100"), "{message}");
}

#[tokio::test]
async fn native_pose_only_rotation_and_mirror_reuse_display_meshes() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("pose-reuse.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id.clone();
    let first = build(&core, &workspace, &opened.base_revision, &opened.draft.id).await;
    let revision = first.resulting_revision.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    let part = &project["model"]["parts"][0];
    let fingerprint = part["geometry_fingerprint"].clone();
    let policy = part["mesh"]["cache_policy"].as_str().unwrap().to_owned();
    assert_eq!(part["mesh"]["format"], "cadpad-mesh-v2");
    assert_eq!(policy.len(), 64);
    assert!(policy.bytes().all(|byte| byte.is_ascii_hexdigit()));

    let check_mesh_bounds = |bytes: &[u8], part: &Value| {
        let values = f64s(bytes);
        assert!(!values.is_empty() && values.len() % 3 == 0);
        for axis in 0..3 {
            let min = values
                .iter()
                .skip(axis)
                .step_by(3)
                .cloned()
                .fold(f64::INFINITY, f64::min);
            let max = values
                .iter()
                .skip(axis)
                .step_by(3)
                .cloned()
                .fold(f64::NEG_INFINITY, f64::max);
            let expected_min = part["bounds"]["min"][axis].as_f64().unwrap();
            let expected_max = part["bounds"]["max"][axis].as_f64().unwrap();
            assert!(
                (min - expected_min).abs() < 1e-2 && (max - expected_max).abs() < 1e-2,
                "axis {axis}: mesh [{min}, {max}] vs bounds [{expected_min}, {expected_max}]"
            );
        }
    };

    // Rotation-only pose edit: the fingerprint stays stable and the copied
    // display buffers are re-posed and reused instead of retessellating.
    let digest = core.native_document(&workspace, &revision).await.unwrap()["document_digest"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut occurrence = document.occurrences[0].clone();
    occurrence.rotation = vec![json!(0.0), json!(0.0), json!(90.0)];
    occurrence.position = vec![json!(25.0), json!(10.0), json!(0.0)];
    let (_, _, job) = core
        .edit_native(
            &workspace,
            &revision,
            Some(&digest),
            cadpad_core::native::Edit::UpdateOccurrence { occurrence },
            true,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &workspace,
            &job.expect("rotation edit should build").id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let logs = job.diagnostics["logs"].as_str().unwrap_or("");
    assert!(
        logs.contains("mesh_hits=1"),
        "expected display reuse: {logs}"
    );
    assert!(
        logs.contains("mesh_misses=0"),
        "expected no retessellation: {logs}"
    );
    assert!(
        logs.contains("mesh_transforms=1"),
        "expected pose transform: {logs}"
    );
    let rotated_project = core.get_project(&workspace).await.unwrap();
    let rotated = &rotated_project["model"]["parts"][0];
    assert_eq!(rotated["geometry_fingerprint"], fingerprint);
    assert_eq!(rotated["position"], json!([25.0, 10.0, 0.0]));
    for (actual, expected) in rotated["bounds"]["size"]
        .as_array()
        .unwrap()
        .iter()
        .zip([60.0, 100.0, 5.0])
    {
        assert!((actual.as_f64().unwrap() - expected).abs() < 1e-6);
    }
    assert_eq!(rotated["mesh"]["cache_policy"], json!(policy));
    let rotated_revision = rotated_project["revision"].as_str().unwrap();
    let vertices = core
        .artifact(
            &workspace,
            rotated_revision,
            rotated["mesh"]["buffers"]["vertices"]["handle"]
                .as_str()
                .unwrap(),
        )
        .await
        .unwrap();
    check_mesh_bounds(&vertices, rotated);

    // Mirror + rotation pose edit: geometry fingerprint is still the local
    // part, and the reused mesh is reflected into the new placed frame.
    let revision = rotated_revision.to_owned();
    let digest = core.native_document(&workspace, &revision).await.unwrap()["document_digest"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut occurrence = document.occurrences[0].clone();
    occurrence.rotation = vec![json!(0.0), json!(0.0), json!(90.0)];
    occurrence.position = vec![json!(25.0), json!(10.0), json!(0.0)];
    occurrence.mirror = Some(cadpad_core::native::doc::OccurrenceMirror {
        plane: "x".into(),
        offset: json!(0.0),
    });
    let (_, _, job) = core
        .edit_native(
            &workspace,
            &revision,
            Some(&digest),
            cadpad_core::native::Edit::UpdateOccurrence { occurrence },
            true,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &workspace,
            &job.expect("mirror edit should build").id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let logs = job.diagnostics["logs"].as_str().unwrap_or("");
    assert!(
        logs.contains("mesh_hits=1"),
        "expected mirrored display reuse: {logs}"
    );
    assert!(
        logs.contains("mesh_misses=0"),
        "expected no retessellation: {logs}"
    );
    let mirrored_project = core.get_project(&workspace).await.unwrap();
    let mirrored = &mirrored_project["model"]["parts"][0];
    assert_eq!(mirrored["geometry_fingerprint"], fingerprint);
    for (actual, expected) in mirrored["bounds"]["size"]
        .as_array()
        .unwrap()
        .iter()
        .zip([60.0, 100.0, 5.0])
    {
        assert!((actual.as_f64().unwrap() - expected).abs() < 1e-6);
    }
    let mirrored_revision = mirrored_project["revision"].as_str().unwrap();
    let vertices = core
        .artifact(
            &workspace,
            mirrored_revision,
            mirrored["mesh"]["buffers"]["vertices"]["handle"]
                .as_str()
                .unwrap(),
        )
        .await
        .unwrap();
    check_mesh_bounds(&vertices, mirrored);
}

#[tokio::test]
async fn native_shape_cache_is_shared_across_project_reopen() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = temp.path().join("shape-cache.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let first = core.open_native(&path, "test").await.unwrap();
    build(
        &core,
        &first.workspace_id,
        &first.base_revision,
        &first.draft.id,
    )
    .await;
    // A new workspace for the same document uses the shared content-addressed
    // shape cache from disk instead of rebuilding the BRep in a fresh worker.
    let second = core.open_native(&path, "test").await.unwrap();
    build(
        &core,
        &second.workspace_id,
        &second.base_revision,
        &second.draft.id,
    )
    .await;
    let project = core.get_project(&second.workspace_id).await.unwrap();
    let cache = &project["model"]["cache"];
    assert!(
        cache["solid_hits"].as_i64().unwrap_or(0) >= 1,
        "reopened project should restore its solid: {cache}"
    );
    assert_eq!(cache["solid_misses"].as_i64().unwrap_or(-1), 0, "{cache}");
    let shape_directory = temp.path().join("app/shape-cache");
    assert!(
        std::fs::read_dir(&shape_directory)
            .unwrap()
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|ext| ext == "brep")),
        "shape cache should hold shared BRep entries"
    );
    let before = core.disk_usage().unwrap();
    assert!(before.shape_cache_bytes > 0, "{before:?}");
    let report = core.collect_cache().await.unwrap();
    assert!(report.errors.is_empty(), "{report:?}");
    let after = core.disk_usage().unwrap();
    assert_eq!(after.shape_cache_bytes, before.shape_cache_bytes);
}

#[tokio::test]
async fn native_step_import_asset_digest_rejects_changed_bytes_and_rebuilds_shape_cache() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let core = core(temp.path()).await;

    async fn export_step(
        core: &Core,
        directory: &std::path::Path,
        name: &str,
        value: Value,
    ) -> Vec<u8> {
        let document = cadpad_core::native::Document::from_value(value).unwrap();
        let path = directory.join(format!("{name}.cadpad"));
        cadpad_core::native::project::save(&path, &document).unwrap();
        let opened = core.open_native(&path, "test").await.unwrap();
        let built = build(
            core,
            &opened.workspace_id,
            &opened.base_revision,
            &opened.draft.id,
        )
        .await;
        let revision = built.resulting_revision.unwrap();
        let exported = core
            .query_as_actor(
                "test",
                &opened.workspace_id,
                &revision,
                "export",
                json!({"format":"STEP","pose_version":0}),
            )
            .await
            .unwrap();
        core.artifact(
            &opened.workspace_id,
            &revision,
            exported["handle"].as_str().unwrap(),
        )
        .await
        .unwrap()
    }

    let plate = export_step(&core, temp.path(), "plate-source", native_document::plate()).await;
    let box_document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Box source","units":"mm",
        "parts":[{"id":"part:box","name":"box","features":[
            {"id":"feat:box","kind":"box","params":{"size":[120,80,10]}}
        ]}],
        "occurrences":[{"id":"occ:box","name":"box","part":"part:box"}],
        "outputs":[{"id":"out:box","occurrences":["occ:box"]}]
    });
    let box_step = export_step(&core, temp.path(), "box-source", box_document).await;
    assert_ne!(plate, box_step);

    let project = temp.path().join("imported-project");
    std::fs::create_dir_all(project.join("assets")).unwrap();
    std::fs::write(project.join("assets/plate.step"), &plate).unwrap();
    let mut imported = json!({
        "schema":"cadpad.native/1","version":1,"name":"Imported","units":"mm",
        "assets":{"plate.step":{"path":"plate.step","kind":"step","sha256":cadpad_core::portable::bytes_hash(&plate)}},
        "parts":[{"id":"part:imported","name":"imported","features":[
            {"id":"feat:import","kind":"step_import","params":{"asset":"plate.step"}}
        ]}],
        "occurrences":[{"id":"occ:imported","name":"imported","part":"part:imported"}],
        "outputs":[{"id":"out:imported","occurrences":["occ:imported"],"formats":["step","stl"]}]
    });
    let entry = project.join("imported.cadpad");
    cadpad_core::native::project::save(
        &entry,
        &cadpad_core::native::Document::from_value(imported.clone()).unwrap(),
    )
    .unwrap();
    let opened = core.open_native(&entry, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let first_revision = first.resulting_revision.unwrap();
    let first_model = core.get_project(&opened.workspace_id).await.unwrap();
    let first_volume = first_model["model"]["parts"][0]["volume"].as_f64().unwrap();
    assert!(first_volume > 0.0, "{first_model}");

    // Replace the asset bytes at the same key and update the declaration; the
    // shared shape cache must key the imported feature by the asset digest so a
    // stale BRep from the earlier bytes is never reused.
    std::fs::write(project.join("assets/plate.step"), &box_step).unwrap();
    imported["assets"]["plate.step"]["sha256"] =
        json!(cadpad_core::portable::bytes_hash(&box_step));
    cadpad_core::native::project::save(
        &entry,
        &cadpad_core::native::Document::from_value(imported.clone()).unwrap(),
    )
    .unwrap();
    let reopened = core.open_native(&entry, "test").await.unwrap();
    let second = build(
        &core,
        &reopened.workspace_id,
        &reopened.base_revision,
        &reopened.draft.id,
    )
    .await;
    let second_revision = second.resulting_revision.unwrap();
    let second_model = core.get_project(&reopened.workspace_id).await.unwrap();
    let second_volume = second_model["model"]["parts"][0]["volume"]
        .as_f64()
        .unwrap();
    assert!(
        (second_volume - first_volume).abs() > 1000.0,
        "changed asset reused stale BRep: {first_volume} vs {second_volume}"
    );
    let expected_box = 120.0 * 80.0 * 10.0;
    assert!(
        (second_volume - expected_box).abs() < 1e-3 * expected_box,
        "{second_volume} != {expected_box}"
    );
    assert_ne!(first_revision, second_revision);

    // Changed bytes with the old declaration fail closed with a typed error.
    std::fs::write(project.join("assets/plate.step"), &plate).unwrap();
    let mismatched = core.open_native(&entry, "test").await.unwrap();
    let job = core
        .build(
            &mismatched.workspace_id,
            &mismatched.base_revision,
            &mismatched.draft.id,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &mismatched.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Failed, "{:?}", job.diagnostics);
    assert_eq!(
        job.diagnostics["code"], "ASSET_DIGEST_MISMATCH",
        "{:?}",
        job.diagnostics
    );
}

#[tokio::test]
async fn native_microscopic_planar_face_and_curved_boundary_build_and_publish_perimeters() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    // Base 10x10x2 mm box with a microscopic 0.01x0.01 mm pad (0.0001 mm^2)
    // and a 4 mm cylinder so both microscopic planar faces and curved
    // planar boundaries are exercised end-to-end.
    let document = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": "Microscopic and curved planar faces",
        "units": "mm",
        "parts": [
            {
                "id": "part:arm",
                "name": "arm",
                "features": [
                    {
                        "id": "feat:base",
                        "kind": "box",
                        "params": {"size": [10.0, 10.0, 2.0]}
                    },
                    {
                        "id": "feat:micro",
                        "kind": "extrude",
                        "params": {
                            "at": [5.0, 5.0, 2.0],
                            "profile": {"kind": "rectangle", "size": [0.01, 0.01]},
                            "height": 0.05
                        }
                    }
                ]
            },
            {
                "id": "part:pin",
                "name": "pin",
                "features": [
                    {
                        "id": "feat:cyl",
                        "kind": "cylinder",
                        "params": {"diameter": 4.0, "height": 5.0}
                    }
                ]
            }
        ],
        "occurrences": [
            {"id": "occ:arm", "name": "arm", "part": "part:arm"},
            {"id": "occ:pin", "name": "pin", "part": "part:pin", "position": [20.0, 0.0, 0.0]}
        ],
        "outputs": [{"id": "out:main", "occurrences": ["occ:arm", "occ:pin"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("micro.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let job = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert!(
        project["display_error"].is_null(),
        "{}",
        project["display_error"]
    );
    let parts = project["model"]["parts"].as_array().unwrap();
    for part in parts {
        let count = part["face_count"].as_u64().unwrap() as usize;
        assert_eq!(part["face_perimeters"].as_array().unwrap().len(), count);
        assert_eq!(
            part["face_curved_perimeters"].as_array().unwrap().len(),
            count
        );
    }
}

#[tokio::test]
async fn native_mesh_validation_failure_preserves_exact_solid_and_step_export() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": "Mesh warning preservation",
        "units": "mm",
        "parts": [{
            "id": "part:box",
            "name": "box",
            "features": [{"id": "feat:box", "kind": "box", "params": {"size": [10.0, 10.0, 10.0]}}]
        }],
        "occurrences": [{"id": "occ:box", "name": "box", "part": "part:box"}],
        "outputs": [{"id": "out:main", "occurrences": ["occ:box"]}]
    });
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("mesh-warn.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let root = temp.path().join("app");
    let core_inst = core(temp.path()).await;
    let opened = core_inst.open_native(&path, "test").await.unwrap();
    let job = build(
        &core_inst,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let rev = job.resulting_revision.unwrap();
    let ws = opened.workspace_id.clone();
    drop(core_inst);

    // Simulate a committed revision whose display mesh failed validation after
    // high-precision retries: exact solid is preserved with `mesh: null` + `mesh_warning`.
    let ws_path = root.join("workspaces").join(&ws).join("workspace.json");
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&ws_path).unwrap()).unwrap();
    let sources = ws_path.with_file_name("sources");
    for revision in stored["revisions"].as_object_mut().unwrap().values_mut() {
        let body = revision.as_object_mut().unwrap();
        if let Some(Value::String(digest)) = body.remove("model_ref") {
            let model: Value =
                serde_json::from_slice(&std::fs::read(sources.join(digest)).unwrap()).unwrap();
            body.insert("model".into(), model);
        }
    }
    let part = stored["revisions"][&rev]["model"]["parts"][0]
        .as_object_mut()
        .unwrap();
    part.insert("mesh".to_owned(), Value::Null);
    part.insert(
        "mesh_warning".to_owned(),
        json!("Native part `box` planar face 0 mesh area disagrees with exact"),
    );
    std::fs::write(&ws_path, serde_json::to_vec(&stored).unwrap()).unwrap();

    let core_inst = core(temp.path()).await;
    let project = core_inst.get_project(&ws).await.unwrap();
    assert_eq!(project["display_error"]["code"], "MESH_VALIDATION_FAILED");
    let volume = project["model"]["parts"][0]["volume"].as_f64().unwrap();
    assert!((volume - 1000.0).abs() < 1e-6, "volume={volume}");

    // Mesh-dependent preview thumbnail is blocked when the mesh is absent/invalid.
    let thumb_err = core_inst
        .project_mesh_thumbnail(&ws, path.to_string_lossy().as_ref(), 64)
        .await
        .unwrap_err();
    assert_eq!(thumb_err.code(), "NO_BUILT_MESH");

    // Exact geometry inspection and STEP export continue to work.
    let inspected = core_inst
        .query_as_actor(
            "test",
            &ws,
            &rev,
            "inspect",
            json!({"entity": {"revision": rev, "instance_id": "box", "entity_id": "part"}}),
        )
        .await
        .unwrap();
    assert_eq!(inspected["accuracy"], "exact");
    let exported = core_inst
        .query_as_actor("test", &ws, &rev, "export", json!({"format": "step"}))
        .await
        .unwrap();
    assert!(
        exported["handle"]
            .as_str()
            .is_some_and(|h| h.ends_with(".step"))
    );
}

#[tokio::test]
async fn native_edge_queries_resolve_persistent_roles() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let plate = json!({
        "schema":"cadpad.native/1","version":1,"name":"Edge query plate","units":"mm",
        "parameters":{"width":{"value":100,"unit":"mm"},"depth":{"value":60,"unit":"mm"},
                      "thickness":{"value":5,"unit":"mm"},"hole":{"value":10,"unit":"mm"}},
        "parts":[{"id":"part:plate","name":"plate","features":[
            {"id":"feat:base","kind":"box","params":{"size":["width","depth","thickness"]}},
            {"id":"feat:hole","kind":"hole","params":{"diameter":"hole","at":[20,20]}},
            {"id":"feat:bevel","kind":"chamfer","params":{
                "distance":1,
                "edges":[{"between":["feat:base/top","feat:hole/wall"],"count":1}]
            }}
        ]}],
        "occurrences":[{"id":"occ:plate","name":"plate","part":"part:plate"}],
        "outputs":[{"id":"out:plate","occurrences":["occ:plate"]}]
    });
    let plate_doc = cadpad_core::native::Document::from_value(plate).unwrap();
    plate_doc.compile().unwrap();
    let plate_path = temp.path().join("query-plate.cadpad");
    cadpad_core::native::project::save(&plate_path, &plate_doc).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&plate_path, "test").await.unwrap();
    let workspace = opened.workspace_id;
    let first = build(&core, &workspace, &opened.base_revision, &opened.draft.id).await;
    let mut revision = first.resulting_revision.clone().unwrap();
    let expected = |radius: f64| {
        30000.0
            - std::f64::consts::PI * radius * radius * 5.0
            - std::f64::consts::PI * (radius + 1.0 / 3.0)
    };
    let project = core.get_project(&workspace).await.unwrap();
    let volume = project["model"]["parts"][0]["volume"].as_f64().unwrap();
    let target = expected(5.0);
    assert!(
        (volume - target).abs() < 1e-6 * target,
        "volume {volume} != {target}"
    );
    assert!(
        project["model"]["parts"][0]["features"]["feat:bevel/surface"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty()),
        "chamfer query did not resolve the plate rim"
    );
    for (diameter, radius) in [(6.0, 3.0), (8.0, 4.0)] {
        let edit = core
            .set_parameter(&workspace, &revision, "hole", diameter, "mm", "test")
            .await
            .unwrap();
        let edit = core
            .wait_job(&workspace, &edit.id, Duration::from_secs(120), "test")
            .await
            .unwrap();
        assert_eq!(edit.state, JobState::Succeeded, "{:?}", edit.diagnostics);
        revision = edit.resulting_revision.unwrap();
        let project = core.get_project(&workspace).await.unwrap();
        let volume = project["model"]["parts"][0]["volume"].as_f64().unwrap();
        let target = expected(radius);
        assert!(
            (volume - target).abs() < 1e-6 * target,
            "d={diameter}: volume {volume} != {target}"
        );
    }

    // Box edge selected by two named faces.
    let box_doc = json!({
        "schema":"cadpad.native/1","version":1,"name":"Edge query box","units":"mm",
        "parts":[{"id":"part:box","name":"box","features":[
            {"id":"feat:base","kind":"box","params":{"size":[20,20,20],"anchor":"corner"}},
            {"id":"feat:bevel","kind":"chamfer","params":{
                "distance":2,
                "edges":[{"between":["feat:base/top","feat:base/x_max"],"count":1}]
            }}
        ]}],
        "occurrences":[{"id":"occ:box","name":"box","part":"part:box"}],
        "outputs":[{"id":"out:box","occurrences":["occ:box"]}]
    });
    let box_doc = cadpad_core::native::Document::from_value(box_doc).unwrap();
    box_doc.compile().unwrap();
    let box_path = temp.path().join("query-box.cadpad");
    cadpad_core::native::project::save(&box_path, &box_doc).unwrap();
    let box_opened = core.open_native(&box_path, "test").await.unwrap();
    let box_job = build(
        &core,
        &box_opened.workspace_id,
        &box_opened.base_revision,
        &box_opened.draft.id,
    )
    .await;
    let box_revision = box_job.resulting_revision.unwrap();
    let project = core.get_project(&box_opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];
    assert!(
        (part["volume"].as_f64().unwrap() - 7960.0).abs() < 1e-6,
        "{part}"
    );
    assert_eq!(part["face_count"], 7, "{part}");

    // L profile inner concave edge: both interior side faces share one edge.
    let l_doc = json!({
        "schema":"cadpad.native/1","version":1,"name":"Edge query L","units":"mm",
        "parts":[{"id":"part:l","name":"l","features":[
            {"id":"feat:extrude","kind":"extrude","params":{
                "profile":{"kind":"polygon","points":[[0,0],[40,0],[40,5],[5,5],[5,40],[0,40]]},
                "height":30
            }},
            {"id":"feat:round","kind":"fillet","params":{
                "radius":4,
                "edges":[{"between":["feat:extrude/inner","feat:extrude/inner"],"count":1}]
            }}
        ]}],
        "occurrences":[{"id":"occ:l","name":"l","part":"part:l"}],
        "outputs":[{"id":"out:l","occurrences":["occ:l"]}]
    });
    let l_doc = cadpad_core::native::Document::from_value(l_doc).unwrap();
    l_doc.compile().unwrap();
    let l_path = temp.path().join("query-l.cadpad");
    cadpad_core::native::project::save(&l_path, &l_doc).unwrap();
    let opened = core.open_native(&l_path, "test").await.unwrap();
    let _job = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let volume = project["model"]["parts"][0]["volume"].as_f64().unwrap();
    let target = 11730.0 - 120.0 * std::f64::consts::PI;
    assert!(
        (volume - target).abs() < 1e-6 * target,
        "L volume {volume} != {target}"
    );

    // Missing and ambiguous queries fail with codes and leave the good revision.
    let good_revision = box_revision;
    for (query, expected_code) in [
        (
            json!([{"between":["feat:base/top","feat:base/missing"]}]),
            "EDGE_QUERY_MISSING",
        ),
        (
            json!([{"between":["feat:base/top","feat:base/y_max"],"count":2}]),
            "EDGE_QUERY_AMBIGUOUS",
        ),
    ] {
        let edit = core
            .edit_native(
                &box_opened.workspace_id,
                &good_revision,
                None,
                cadpad_core::native::Edit::AddFeature {
                    part: "part:box".into(),
                    feature: cadpad_core::native::doc::Feature {
                        id: "feat:bad".into(),
                        kind: "chamfer".into(),
                        operation: None,
                        suppressed: false,
                        params: std::collections::BTreeMap::from([
                            ("distance".into(), json!(1)),
                            ("edges".into(), query),
                        ]),
                    },
                    index: None,
                },
                true,
                "test",
            )
            .await
            .unwrap();
        let job = core
            .wait_job(
                &box_opened.workspace_id,
                &edit.2.unwrap().id,
                Duration::from_secs(120),
                "test",
            )
            .await
            .unwrap();
        assert_eq!(job.state, JobState::Failed, "{:?}", job.diagnostics);
        assert_eq!(
            job.diagnostics["code"], expected_code,
            "{:?}",
            job.diagnostics
        );
        assert_eq!(job.diagnostics["details"]["feature"], "feat:bad");
        assert_eq!(job.diagnostics["details"]["param"], "edges");
        let project = core.get_project(&box_opened.workspace_id).await.unwrap();
        assert_eq!(project["revision"], good_revision);
    }
}

#[tokio::test]
async fn native_naming_examples_resolve_plate_split_and_instance_paths() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let core = core(temp.path()).await;

    // D3 plate example: persistent roles across diameter edits.
    let plate_value = native_document::plate();
    let plate_doc = cadpad_core::native::Document::from_value(plate_value).unwrap();
    plate_doc.compile().unwrap();
    let plate_path = temp.path().join("d3-plate.cadpad");
    cadpad_core::native::project::save(&plate_path, &plate_doc).unwrap();
    let opened = core.open_native(&plate_path, "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let mut revision = first.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let features = &project["model"]["parts"][0]["features"];
    assert_eq!(features["feat:base/top"].as_array().unwrap().len(), 1);
    assert_eq!(features["feat:hole/wall"].as_array().unwrap().len(), 1);
    assert_eq!(features["top"].as_array().unwrap().len(), 1);
    for diameter in [6.0, 8.0, 10.0] {
        let edit = core
            .set_parameter(
                &opened.workspace_id,
                &revision,
                "hole",
                diameter,
                "mm",
                "test",
            )
            .await
            .unwrap();
        let edit = core
            .wait_job(
                &opened.workspace_id,
                &edit.id,
                Duration::from_secs(120),
                "test",
            )
            .await
            .unwrap();
        assert_eq!(edit.state, JobState::Succeeded, "{:?}", edit.diagnostics);
        revision = edit.resulting_revision.unwrap();
        let project = core.get_project(&opened.workspace_id).await.unwrap();
        let features = &project["model"]["parts"][0]["features"];
        assert_eq!(features["feat:base/top"].as_array().unwrap().len(), 1);
        assert_eq!(features["feat:hole/wall"].as_array().unwrap().len(), 1);
    }

    // D3 split top face example: both halves inherit the role.
    let split = json!({
        "schema":"cadpad.native/1","version":1,"name":"D3 split top","units":"mm",
        "parts":[{"id":"part:split","name":"split","features":[
            {"id":"feat:base","kind":"box","params":{"size":[20,10,5],"anchor":"corner"}},
            {"id":"feat:cut","kind":"box","operation":"split","params":{"size":[10,10,5],"at":[10,0,0],"anchor":"corner"}}
        ]}],
        "occurrences":[{"id":"occ:split","name":"split","part":"part:split"}],
        "outputs":[{"id":"out:split","occurrences":["occ:split"]}]
    });
    let split_doc = cadpad_core::native::Document::from_value(split).unwrap();
    split_doc.compile().unwrap();
    let split_path = temp.path().join("d3-split.cadpad");
    cadpad_core::native::project::save(&split_path, &split_doc).unwrap();
    let opened = core.open_native(&split_path, "test").await.unwrap();
    let _ = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let features = &project["model"]["parts"][0]["features"];
    assert_eq!(features["feat:base/top"].as_array().unwrap().len(), 2);
    assert_eq!(features["feat:base/bottom"].as_array().unwrap().len(), 2);
    assert_eq!(features["feat:base/y_min"].as_array().unwrap().len(), 2);
    assert_eq!(features["feat:base/x_min"].as_array().unwrap().len(), 1);
    assert_eq!(features["feat:base/x_max"].as_array().unwrap().len(), 1);

    // D3 six-hole circular occurrence pattern: instance paths keep copies apart.
    let lug = json!({
        "schema":"cadpad.native/1","version":1,"name":"D3 circular pattern","units":"mm",
        "parts":[{"id":"part:lug","name":"lug","features":[
            {"id":"feat:body","kind":"cylinder","params":{"diameter":12,"height":5,"at":[0,0,0]}},
            {"id":"feat:hole","kind":"hole","params":{"diameter":3,"at":[4,0,0],"through":true}}
        ]}],
        "occurrences":[{"id":"occ:lug","name":"lug","part":"part:lug",
            "pattern":{"kind":"circular","count":6,"angle":60,"center":[0,0,0],"axis":"z"}}],
        "outputs":[{"id":"out:lug","occurrences":["occ:lug"]}]
    });
    let lug_doc = cadpad_core::native::Document::from_value(lug).unwrap();
    lug_doc.compile().unwrap();
    let lug_path = temp.path().join("d3-lug.cadpad");
    cadpad_core::native::project::save(&lug_path, &lug_doc).unwrap();
    let opened = core.open_native(&lug_path, "test").await.unwrap();
    let _ = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let parts = project["model"]["parts"].as_array().unwrap();
    let mut occurrence_ids = std::collections::BTreeSet::new();
    for part in parts {
        let occurrence = part["native"]["occurrence"].as_str().unwrap().to_string();
        assert_eq!(
            part["features"]["feat:hole/wall"].as_array().unwrap().len(),
            1
        );
        occurrence_ids.insert(occurrence);
    }
    for expected in [
        "occ:lug",
        "occ:lug[1]",
        "occ:lug[2]",
        "occ:lug[3]",
        "occ:lug[4]",
        "occ:lug[5]",
    ] {
        assert!(
            occurrence_ids.contains(expected),
            "missing {expected}: {occurrence_ids:?}"
        );
    }
}

#[tokio::test]
async fn native_naming_persists_across_inserted_features_and_reports_split_ambiguity() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let doc = json!({
        "schema":"cadpad.native/1","version":1,"name":"N1 naming","units":"mm",
        "parts":[{"id":"part:plate","name":"plate","features":[
            {"id":"feat:base","kind":"box","params":{"size":[100,60,5],"anchor":"corner"}},
            {"id":"feat:hole","kind":"hole","params":{"diameter":10,"at":[20,20]}},
            {"id":"feat:hole2","kind":"hole","params":{"diameter":6,"at":[60,20]}}
        ]}],
        "occurrences":[{"id":"occ:plate","name":"plate","part":"part:plate"}],
        "outputs":[{"id":"out:plate","occurrences":["occ:plate"]}]
    });
    let document = cadpad_core::native::Document::from_value(doc).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("n1-plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id.clone();
    let first = build(&core, &workspace, &opened.base_revision, &opened.draft.id).await;
    let mut revision = first.resulting_revision.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    let features = &project["model"]["parts"][0]["features"];
    assert_eq!(features["feat:hole/wall"].as_array().unwrap().len(), 1);
    assert_eq!(features["feat:hole2/wall"].as_array().unwrap().len(), 1);
    assert_ne!(features["feat:hole/wall"], features["feat:hole2/wall"]);

    // Insert a third hole before the existing first hole; feature IDs keep
    // their own walls regardless of creation order.
    let edit = core
        .edit_native(
            &workspace,
            &revision,
            None,
            cadpad_core::native::Edit::AddFeature {
                part: "part:plate".into(),
                feature: cadpad_core::native::doc::Feature {
                    id: "feat:hole3".into(),
                    kind: "hole".into(),
                    operation: Some("cut".into()),
                    suppressed: false,
                    params: std::collections::BTreeMap::from([
                        ("diameter".into(), json!(4)),
                        ("at".into(), json!([40, 20])),
                    ]),
                },
                index: Some(1),
            },
            true,
            "test",
        )
        .await
        .unwrap();
    let edit = core
        .wait_job(
            &workspace,
            &edit.2.unwrap().id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(edit.state, JobState::Succeeded, "{:?}", edit.diagnostics);
    revision = edit.resulting_revision.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    let part = &project["model"]["parts"][0];
    for (role, radius) in [
        ("feat:hole/wall", 5.0),
        ("feat:hole2/wall", 3.0),
        ("feat:hole3/wall", 2.0),
    ] {
        let id = part["features"][role][0].as_str().unwrap().to_string();
        let inspected = core
            .query_as_actor(
                "test",
                &workspace,
                &revision,
                "inspect",
                json!({"entities":[{"revision":revision,"instance_id":"plate","entity_id":id}],"pose_version":0}),
            )
            .await
            .unwrap();
        let entity = &inspected["entities"][0];
        assert_eq!(entity["surface_type"], "CYLINDER", "{entity}");
        assert!(
            (entity["radius"].as_f64().unwrap() - radius).abs() < 1e-9,
            "{entity}"
        );
        assert!(
            entity["semantic_labels"]
                .as_array()
                .is_some_and(|labels| labels.iter().any(|label| label == role)),
            "viewport pick lost role {role}: {entity}"
        );
    }

    // A split top face makes an expected-one reference ambiguous.
    let split = json!({
        "schema":"cadpad.native/1","version":1,"name":"N1 split","units":"mm",
        "parts":[{"id":"part:split","name":"split","features":[
            {"id":"feat:base","kind":"box","params":{"size":[20,10,5],"anchor":"corner"}},
            {"id":"feat:cut","kind":"box","operation":"split","params":{"size":[10,10,5],"at":[10,0,0],"anchor":"corner"}}
        ],"references":[
            {"id":"ref:top","feature":"feat:base","role":"top","expected":"one"}
        ]}],
        "occurrences":[{"id":"occ:split","name":"split","part":"part:split"}],
        "outputs":[{"id":"out:split","occurrences":["occ:split"]}]
    });
    let split_doc = cadpad_core::native::Document::from_value(split).unwrap();
    split_doc.compile().unwrap();
    let split_path = temp.path().join("n1-split.cadpad");
    cadpad_core::native::project::save(&split_path, &split_doc).unwrap();
    let opened = core.open_native(&split_path, "test").await.unwrap();
    let job = core
        .build(
            &opened.workspace_id,
            &opened.base_revision,
            &opened.draft.id,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &opened.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Failed, "{:?}", job.diagnostics);
    let message = job.diagnostics["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("expected one entity, found 2"),
        "{message}"
    );
}

#[tokio::test]
async fn native_cut_removing_referenced_wall_reports_missing_never_rebinds() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let doc = json!({
        "schema":"cadpad.native/1","version":1,"name":"N1 removed wall","units":"mm",
        "parts":[{"id":"part:plate","name":"plate","features":[
            {"id":"feat:base","kind":"box","params":{"size":[20,20,5],"anchor":"corner"}},
            {"id":"feat:hole","kind":"hole","params":{"diameter":4,"at":[10,10]}},
            {"id":"feat:clear","kind":"box","operation":"cut","params":{"size":[4,4,5],"at":[8,8,0],"anchor":"corner"}}
        ],"references":[
            {"id":"ref:wall","feature":"feat:hole","role":"wall","expected":"one"}
        ]}],
        "occurrences":[{"id":"occ:plate","name":"plate","part":"part:plate"}],
        "outputs":[{"id":"out:plate","occurrences":["occ:plate"]}]
    });
    let document = cadpad_core::native::Document::from_value(doc).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("n1-removed-wall.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let job = core
        .build(
            &opened.workspace_id,
            &opened.base_revision,
            &opened.draft.id,
            "test",
        )
        .await
        .unwrap();
    let job = core
        .wait_job(
            &opened.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Failed, "{:?}", job.diagnostics);
    assert_eq!(
        job.diagnostics["code"], "REFERENCE_UNRESOLVED",
        "{:?}",
        job.diagnostics
    );
    let message = job.diagnostics["message"].as_str().unwrap_or_default();
    assert!(message.contains("ref:wall"), "{message}");
}

#[tokio::test]
async fn native_naming_part_local_hole_pattern_and_lineage() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let core = core(temp.path()).await;

    fn assert_lineage_fields(entry: &serde_json::Value, expected_op: &str) {
        let obj = entry.as_object().expect("lineage entry must be an object");
        assert_eq!(
            obj.get("operation").and_then(|v| v.as_str()),
            Some(expected_op),
            "{entry}"
        );
        for field in ["inputs", "generated", "retained", "modified", "deleted"] {
            assert!(
                obj.get(field).is_some_and(|v| v.is_array()),
                "missing or non-array lineage field `{field}`: {entry}"
            );
        }
    }

    // Part-local six-hole pattern (3x2 hole_pattern on a box).
    let hole_pattern_doc = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": "D3 part-local six-hole pattern",
        "units": "mm",
        "parts": [{
            "id": "part:plate",
            "name": "plate",
            "features": [
                {"id": "feat:base", "kind": "box", "params": {"size": [100, 60, 5], "anchor": "corner"}},
                {"id": "feat:holes", "kind": "hole_pattern", "operation": "cut",
                 "params": {"diameter": 8, "at": [20, 20], "columns": 3, "rows": 2, "spacing_x": 30, "spacing_y": 20}}
            ],
            "references": [
                {"id": "ref:top", "feature": "feat:base", "role": "top", "expected": "one"},
                {"id": "ref:walls", "feature": "feat:holes", "role": "wall", "expected": "many"}
            ]
        }],
        "occurrences": [{"id": "occ:plate", "name": "plate", "part": "part:plate"}],
        "outputs": [{"id": "out:plate", "occurrences": ["occ:plate"]}]
    });
    let document = cadpad_core::native::Document::from_value(hole_pattern_doc).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("d3-hole-pattern.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let opened = core.open_native(&path, "test").await.unwrap();
    let built = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = built.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let part = &project["model"]["parts"][0];

    // Candidate worker publishes all 6 hole walls under the aggregate `feat:holes/wall` key.
    let walls = part["features"]["feat:holes/wall"].as_array().unwrap();
    assert_eq!(walls.len(), 6, "{part}");
    let unique_walls: std::collections::BTreeSet<&str> =
        walls.iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(unique_walls.len(), 6, "{walls:?}");

    let resolved = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "resolve_features",
            json!({"references": [
                {"kind": "role", "part": "plate", "feature": "feat:holes", "role": "wall", "expected": "many"},
                {"kind": "role", "part": "plate", "feature": "feat:holes", "role": "wall", "expected": "one"},
                {"kind": "role", "part": "plate", "feature": "feat:holes[1]", "role": "wall", "expected": "one"}
            ]}),
        )
        .await
        .unwrap();
    assert_eq!(
        resolved["references"][0]["status"], "resolved",
        "{resolved}"
    );
    assert_eq!(
        resolved["references"][0]["entities"]
            .as_array()
            .unwrap()
            .len(),
        6,
        "{resolved}"
    );
    assert_eq!(
        resolved["references"][1]["status"], "ambiguous",
        "{resolved}"
    );
    assert_eq!(resolved["references"][1]["count"], 6, "{resolved}");
    // Candidate worker does not publish per-ordinal `feat:holes[k]/wall` keys yet.
    assert_eq!(resolved["references"][2]["status"], "missing", "{resolved}");

    let lineage = &part["lineage"];
    assert_lineage_fields(&lineage["feat:base"], "add");
    assert_lineage_fields(&lineage["feat:holes"], "cut");
    assert_eq!(lineage["feat:holes"]["inputs"], json!(["feat:base"]));
    assert_eq!(
        lineage["feat:holes"]["generated"].as_array().unwrap().len(),
        6
    );
    assert_eq!(
        lineage["feat:holes"]["modified"].as_array().unwrap().len(),
        2
    );
    assert_eq!(lineage["feat:holes"]["deleted"], json!([]));

    // Split top face lineage and role resolution.
    let split_doc = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": "D3 split lineage",
        "units": "mm",
        "parts": [{
            "id": "part:split",
            "name": "split",
            "features": [
                {"id": "feat:base", "kind": "box", "params": {"size": [20, 10, 5], "anchor": "corner"}},
                {"id": "feat:cut", "kind": "box", "operation": "split", "params": {"size": [10, 10, 5], "at": [10, 0, 0], "anchor": "corner"}}
            ]
        }],
        "occurrences": [{"id": "occ:split", "name": "split", "part": "part:split"}],
        "outputs": [{"id": "out:split", "occurrences": ["occ:split"]}]
    });
    let document = cadpad_core::native::Document::from_value(split_doc).unwrap();
    document.compile().unwrap();
    let split_path = temp.path().join("d3-split-lineage.cadpad");
    cadpad_core::native::project::save(&split_path, &document).unwrap();
    let opened = core.open_native(&split_path, "test").await.unwrap();
    let built = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let split_revision = built.resulting_revision.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    let split_part = &project["model"]["parts"][0];
    assert_eq!(
        split_part["features"]["feat:base/top"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let split_resolved = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &split_revision,
            "resolve_features",
            json!({"references": [
                {"kind": "role", "part": "split", "feature": "feat:base", "role": "top", "expected": "many"},
                {"kind": "role", "part": "split", "feature": "feat:base", "role": "top", "expected": "one"}
            ]}),
        )
        .await
        .unwrap();
    assert_eq!(
        split_resolved["references"][0]["status"], "resolved",
        "{split_resolved}"
    );
    assert_eq!(
        split_resolved["references"][0]["entities"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "{split_resolved}"
    );
    assert_eq!(
        split_resolved["references"][1]["status"], "ambiguous",
        "{split_resolved}"
    );
    assert_eq!(
        split_resolved["references"][1]["count"], 2,
        "{split_resolved}"
    );

    let split_lineage = &split_part["lineage"];
    assert_lineage_fields(&split_lineage["feat:base"], "add");
    assert_lineage_fields(&split_lineage["feat:cut"], "split");
    assert_eq!(split_lineage["feat:cut"]["inputs"], json!(["feat:base"]));
    assert!(
        !split_lineage["feat:cut"]["generated"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{split_lineage}"
    );
}

#[tokio::test]
async fn model_history_reopens_old_versions_without_changing_the_model() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = project.join("plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id.clone();
    let first = build(&core, &workspace, &opened.base_revision, &opened.draft.id)
        .await
        .resulting_revision
        .unwrap();
    let volume = |model: &Value| model["parts"][0]["volume"].as_f64().unwrap();
    let before = core.get_project(&workspace).await.unwrap();
    let job = core
        .set_parameter(&workspace, &first, "hole", 6.0, "mm", "test")
        .await
        .unwrap();
    let job = core
        .wait_job(&workspace, &job.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let after = core.get_project(&workspace).await.unwrap();
    assert!(volume(&after["model"]) > volume(&before["model"]));

    let timeline = core
        .model_timeline(&workspace, "plate.cadpad", "$native")
        .await
        .unwrap();
    let entries = timeline["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{timeline}");
    assert_eq!(entries[0]["revision"], first);
    assert_eq!(entries[1]["revision"], after["revision"]);

    // Once from the retained display, once rebuilt from the saved source.
    for rebuild in [false, true] {
        let version = core
            .open_model_version(&workspace, &first, rebuild, "test")
            .await
            .unwrap();
        assert_eq!(version.temporary, rebuild);
        assert_eq!(version.workspace != workspace, rebuild);
        assert!((volume(&version.model) - volume(&before["model"])).abs() < 1e-6);
        let buffer = &version.model["parts"][0]["mesh"]["buffers"]["vertices"];
        let bytes = core
            .model_version_artifact(
                &version.workspace,
                &version.revision,
                buffer["handle"].as_str().unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bytes.len() as u64, buffer["bytes"].as_u64().unwrap());
        core.close_requirement_replay(&version.workspace)
            .await
            .unwrap();
        // Disposal removes only the temporary workspace.
        assert_eq!(core.get_project(&version.workspace).await.is_err(), rebuild);
    }
    let now = core.get_project(&workspace).await.unwrap();
    assert_eq!(now["revision"], after["revision"]);
    assert_eq!(now["model"], after["model"]);
}

#[tokio::test]
async fn agents_inspect_an_earlier_version_without_changing_the_model() {
    use cadpad_core::tools::ToolContext;
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let path = project.join("plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id.clone();
    let first = build(&core, &workspace, &opened.base_revision, &opened.draft.id)
        .await
        .resulting_revision
        .unwrap();
    let volume = |project: &Value| project["model"]["parts"][0]["volume"].as_f64().unwrap();
    let before = core.get_project(&workspace).await.unwrap();
    let job = core
        .set_parameter(&workspace, &first, "hole", 6.0, "mm", "test")
        .await
        .unwrap();
    let job = core
        .wait_job(&workspace, &job.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let after = core.get_project(&workspace).await.unwrap();
    let listed_workspaces = core.workspace_summaries().await;

    let context = ToolContext {
        actor: "agent".into(),
    };
    let call = |name: &'static str, arguments: Value| core.dispatch(&context, name, arguments);
    let list = call("list_model_versions", json!({"workspace_id": workspace}))
        .await
        .unwrap();
    assert_eq!(list["path"], "plate.cadpad");
    assert_eq!(list["total"], 2, "{list}");
    assert_eq!(list["versions"][0]["current"], true);
    assert_eq!(list["versions"][1]["revision"], first);
    let newest = call(
        "list_model_versions",
        json!({"workspace_id": workspace, "path": "plate.cadpad", "limit": 1}),
    )
    .await
    .unwrap();
    assert_eq!(newest["versions"].as_array().unwrap().len(), 1);
    assert_eq!(newest["total"], 2);

    let open = json!({"workspace_id": workspace, "revision": first});
    let version = call("open_model_version", open.clone()).await.unwrap();
    let view = version["workspace_id"].as_str().unwrap().to_owned();
    let revision = version["revision"].as_str().unwrap().to_owned();
    assert_ne!(view, workspace);
    assert_eq!(version["opened"]["revision"], first);
    assert_eq!(call("open_model_version", open).await.unwrap()["workspace_id"], view);

    // Inspection tools read the old geometry and the old document.
    let old = call("get_project", json!({"workspace_id": view, "sections": ["model"]}))
        .await
        .unwrap();
    assert!((volume(&old) - volume(&before)).abs() < 1e-6);
    assert!(volume(&old) < volume(&after));
    let part = &old["model"]["parts"][0]["instance_id"];
    let faces = call(
        "list_feature_faces",
        json!({"workspace_id": view, "revision": revision, "instance_id": part}),
    )
    .await
    .unwrap();
    assert!(faces["total"].as_u64().unwrap() > 0);
    call(
        "inspect",
        json!({"workspace_id": view, "revision": revision, "entities": [
            {"revision": revision, "instance_id": part, "entity_id": "part:0"}
        ]}),
    )
    .await
    .unwrap();
    let source = call(
        "get_native_document",
        json!({"workspace_id": view, "revision": revision}),
    )
    .await
    .unwrap();
    let current = call(
        "get_native_document",
        json!({"workspace_id": workspace, "revision": after["revision"]}),
    )
    .await
    .unwrap();
    assert_ne!(source["parameters"], current["parameters"]);

    // It cannot be changed or put in front of the user.
    for (name, arguments) in [
        (
            "set_parameter",
            json!({"workspace_id": view, "expected_base_revision": revision, "parameter_id": "hole", "value": 5.0, "unit": "mm"}),
        ),
        ("undo", json!({"workspace_id": view, "expected_current_revision": revision})),
        ("open_model", json!({"workspace_id": view, "entry": "plate.cadpad"})),
        ("open_model_version", json!({"workspace_id": view, "revision": revision})),
    ] {
        let error = call(name, arguments).await.unwrap_err();
        assert_eq!(error.code(), "VERSION_READ_ONLY", "{name}");
    }
    let error = call(
        "open_model_version",
        json!({"workspace_id": workspace, "revision": "unknown"}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), "INVALID_REQUEST");

    let now = core.get_project(&workspace).await.unwrap();
    assert_eq!(now["revision"], after["revision"]);
    assert_eq!(now["model"], after["model"]);
    assert_eq!(core.workspace_summaries().await, listed_workspaces);
}

#[tokio::test]
async fn a_review_shows_one_turns_changes_beside_other_edits_to_the_same_part() {
    async fn set(core: &Core, workspace: &str, name: &str, value: f64, actor: &str) -> String {
        let revision = core.get_project(workspace).await.unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        let job = core
            .set_parameter(workspace, &revision, name, value, "mm", actor)
            .await
            .unwrap();
        let job = core
            .wait_job(workspace, &job.id, Duration::from_secs(120), "test")
            .await
            .unwrap();
        assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
        job.resulting_revision.unwrap()
    }
    let volume = |model: &Value| model["parts"][0]["volume"].as_f64().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut value = native_document::plate();
    value["parameters"]["wide"] = json!({"value": 80.0, "unit": "mm"});
    value["parts"][0]["features"][0]["params"]["size"][0] = json!("wide");
    let document = cadpad_core::native::Document::from_value(value).unwrap();
    let path = temp.path().join("plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id.clone();
    let first = build(&core, &workspace, &opened.base_revision, &opened.draft.id)
        .await
        .resulting_revision
        .unwrap();
    assert!(!core.changed_by(&workspace, "mine").await.unwrap());

    // Nobody else edited yet: the review compares with the earlier revision.
    let mine = set(&core, &workspace, "hole", 8.0, "mine").await;
    assert!(core.changed_by(&workspace, "mine").await.unwrap());
    let before = core
        .open_model_without(&workspace, &mine, "mine")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((before.revision, before.temporary), (first, false));

    // Another chat widens the same part. Its edit is on both sides.
    let current = set(&core, &workspace, "wide", 100.0, "other").await;
    let now = core.get_project(&workspace).await.unwrap();
    let before = core
        .open_model_without(&workspace, &current, "mine")
        .await
        .unwrap()
        .unwrap();
    assert!(before.temporary);
    let size = |model: &Value| model["parts"][0]["bounds"]["size"][0].as_f64().unwrap();
    assert!((size(&before.model) - 100.0).abs() < 1e-6, "{}", before.model);
    assert!((size(&now["model"]) - 100.0).abs() < 1e-6);
    assert!(volume(&before.model) != volume(&now["model"]));
    core.close_requirement_replay(&before.workspace).await.unwrap();
    assert_eq!(core.get_project(&workspace).await.unwrap()["revision"], current);

    // Someone who changed nothing has nothing to review.
    assert!(core.open_model_without(&workspace, &current, "idle").await.unwrap().is_none());

    // The other chat then edits the very value this turn set.
    let current = set(&core, &workspace, "hole", 5.0, "other").await;
    let error = core
        .open_model_without(&workspace, &current, "mine")
        .await
        .unwrap_err();
    assert_eq!(error.code(), "REVIEW_CONFLICT");
}

#[tokio::test]
async fn check_interference_measures_pairs_on_the_real_solids() {
    let temp = tempfile::tempdir().unwrap();
    // A plate with a 20 mm hole. A 16 mm pin stands clear in the hole of one
    // plate and is shifted 3 mm into the wall of the other.
    let document = json!({
        "schema":"cadpad.native/1","version":1,"name":"Fit","units":"mm",
        "parts":[
            {"id":"part:plate","name":"plate","features":[
                {"id":"feat:base","kind":"box","params":{"size":[40,40,10],"anchor":"center"}},
                {"id":"feat:pocket","kind":"hole","params":{"diameter":20,"at":[0,0]}}
            ]},
            {"id":"part:pin","name":"pin","features":[
                {"id":"feat:pin","kind":"cylinder","params":{"diameter":16,"height":10,"at":[0,0,-5],"axis":"z"}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:plate","name":"plate","part":"part:plate"},
            {"id":"occ:clear_pin","name":"clear_pin","part":"part:pin"},
            {"id":"occ:tight_pin","name":"tight_pin","part":"part:pin","position":[3,0,0]}
        ],
        "outputs":[{"id":"out:fit","occurrences":["occ:plate","occ:clear_pin","occ:tight_pin"]}]
    });
    let path = temp.path().join("fit.cadpad");
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let job = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    let revision = job.resulting_revision.unwrap();
    let context = cadpad_core::tools::ToolContext {
        actor: "test".into(),
    };
    let check = |pairs: Value| {
        core.dispatch(
            &context,
            "check_interference",
            json!({"workspace_id":opened.workspace_id,"revision":revision,"pose_version":0,"pairs":pairs}),
        )
    };
    // The repeated pair is checked once, and an occurrence ID names its instance.
    let requested = json!([
        ["plate", "clear_pin"],
        ["occ:tight_pin", "plate"],
        ["clear_pin", "plate"]
    ]);
    let filtered = check(requested.clone()).await.unwrap();
    assert_eq!(filtered["exact"]["clear_count"], 1);
    let reply = core
        .dispatch(
            &context,
            "check_interference",
            json!({"workspace_id":opened.workspace_id,"revision":revision,"pose_version":0,
                "pairs":requested,"only_interfering":false}),
        )
        .await
        .unwrap();
    assert_eq!(filtered["exact"]["pairs"], json!([reply["exact"]["pairs"][1]]));
    let pairs = reply["exact"]["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 2, "{reply}");
    assert_eq!(pairs[0]["interfering"], false, "{reply}");
    assert_eq!(pairs[0]["intersection_volume_mm3"], 0.0, "{reply}");
    let gap = pairs[0]["distance_mm"].as_f64().unwrap();
    assert!((gap - 2.0).abs() < 0.05, "{reply}");
    assert_eq!(pairs[1]["instances"], json!(["tight_pin", "plate"]));
    assert_eq!(pairs[1]["interfering"], true, "{reply}");
    assert_eq!(pairs[1]["distance_mm"], 0.0, "{reply}");
    // Pin area outside the hole: circles of radius 8 and 10, centres 3 apart.
    let (r, h, d) = (8.0_f64, 10.0_f64, 3.0_f64);
    let lens = r * r * ((d * d + r * r - h * h) / (2.0 * d * r)).acos()
        + h * h * ((d * d + h * h - r * r) / (2.0 * d * h)).acos()
        - 0.5 * ((-d + r + h) * (d + r - h) * (d - r + h) * (d + r + h)).sqrt();
    let expected = (std::f64::consts::PI * r * r - lens) * 10.0;
    let volume = pairs[1]["intersection_volume_mm3"].as_f64().unwrap();
    assert!((volume - expected).abs() < 0.01, "{volume} vs {expected}");

    let error = check(json!([["plate", "gear"]])).await.unwrap_err().to_string();
    assert!(
        error.contains("`gear`") && error.contains("`clear_pin`, `plate`, `tight_pin`"),
        "{error}"
    );
    let error = check(json!([{"a":"plate","b":"clear_pin"}]))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains(r#"[["frame", "gear"]]"#), "{error}");

    // The inspect tool keeps the distance beside the entities it measured.
    let distance = core
        .dispatch(
            &context,
            "inspect",
            json!({"workspace_id":opened.workspace_id,"revision":revision,"query":"distance","entities":[
                {"revision":revision,"instance_id":"plate","entity_id":"part:0"},
                {"revision":revision,"instance_id":"clear_pin","entity_id":"part:0"}
            ]}),
        )
        .await
        .unwrap();
    assert!((distance["distance"].as_f64().unwrap() - 2.0).abs() < 0.05, "{distance}");

    // A feature named without its `feat:` prefix is still found.
    let native = core
        .dispatch(
            &context,
            "get_native_document",
            json!({"workspace_id":opened.workspace_id,"revision":revision}),
        )
        .await
        .unwrap();
    let edited = core
        .dispatch(
            &context,
            "edit_native",
            json!({"workspace_id":opened.workspace_id,"revision":revision,
                "document_digest":native["document_digest"],
                "edit":{"kind":"update_feature","part":"part:plate","feature":"pocket","params":{"diameter":24}}}),
        )
        .await
        .unwrap();
    assert!(edited["changes"].to_string().contains("feat:pocket"), "{edited}");
}
