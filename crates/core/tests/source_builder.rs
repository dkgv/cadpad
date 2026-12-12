use cadpad_core::{Core, tools::ToolContext, worker::WorkerConfig};
use serde_json::json;

#[tokio::test]
async fn update_source_requires_builder_entry_and_id_as_a_pair() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(dir.path().into(), WorkerConfig::bundled("unused".into()))
        .await
        .unwrap();
    let workspace = core.create_workspace("user").await.unwrap();
    let revision = core.get_project(&workspace).await.unwrap()["revision"].clone();
    let error = core
        .dispatch(
            &ToolContext {
                actor: "user".into(),
            },
            "update_source",
            json!({
                "workspace_id": workspace,
                "expected_base_revision": revision,
                "changes": {},
                "builder_entry": "model.py"
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code(), "INVALID_PARAMETER");
    assert!(error.to_string().contains("provided together"));
}
