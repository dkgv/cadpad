//! An STL exported through Cadpad records the sources its builder used.
use cadpad_core::{Core, JobState, portable, worker::WorkerConfig};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

fn config() -> WorkerConfig {
    WorkerConfig::development(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap(),
    )
    .uncontained_for_trusted_tests()
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn export_records_sources_digest_and_retained_texts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("design");
    std::fs::create_dir(&root).unwrap();
    let helper =
        "import cadquery as cq\n\ndef block():\n    return cq.Workplane().box(10, 10, 10)\n";
    std::fs::write(root.join("helper.py"), helper).unwrap();
    std::fs::write(root.join("unused.py"), "VALUE = 1\n").unwrap();
    std::fs::write(
        root.join("model.py"),
        "import helper\nshow(helper.block(), name='block')\n",
    )
    .unwrap();
    portable::initialize_folder(&root, "model.py").unwrap();
    let core = Core::open(temp.path().join("app"), config()).await.unwrap();
    let opened = core.open_project(root.clone(), "user").await.unwrap();
    let job = core
        .build(
            &opened.workspace_id,
            &opened.base_revision,
            &opened.draft.id,
            "user",
        )
        .await
        .unwrap();
    let job = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let job = core.get_job(&opened.workspace_id, &job.id).await.unwrap();
            if !matches!(job.state, JobState::Queued | JobState::Running) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let model = core.get_project(&opened.workspace_id).await.unwrap()["model"].clone();
    let dependencies: Vec<&str> = model["source_dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(dependencies, ["helper.py", "model.py"]);

    let context = cadpad_core::tools::ToolContext {
        actor: "user".into(),
    };
    let export = core
        .dispatch(
            &context,
            "export_stl",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": job.resulting_revision.as_ref().unwrap(),
                "outputs": [{"path": "block.stl"}]
            }),
        )
        .await
        .unwrap();
    assert_eq!(export["files"][0]["result"]["status"], "saved");

    let recorded: Value =
        serde_json::from_slice(&std::fs::read(root.join(".cadpad/mesh-sources.json")).unwrap())
            .unwrap();
    let producer = &recorded["files"]["block.stl"];
    assert_eq!(producer["builder"], "block");
    assert_eq!(
        producer["stl_digest"],
        portable::bytes_hash(&std::fs::read(root.join("block.stl")).unwrap())
    );
    assert!(producer["exported_at_ms"].as_u64().unwrap() > 0);
    let sources = producer["sources"].as_object().unwrap();
    assert_eq!(
        sources.keys().map(String::as_str).collect::<Vec<_>>(),
        ["helper.py", "model.py"]
    );
    assert_eq!(
        sources["helper.py"],
        portable::bytes_hash(helper.as_bytes())
    );
    let stored = root
        .join(".cadpad/sources")
        .join(sources["helper.py"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(stored).unwrap(), helper);
}
