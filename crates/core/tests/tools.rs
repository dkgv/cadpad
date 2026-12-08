use cadpad_core::{
    Core,
    tools::{ToolContext, definitions},
    worker::WorkerConfig,
};
use serde_json::{Value, json};

#[test]
fn versioned_schema_matches_rust_contract() {
    let locked: Value = serde_json::from_str(include_str!("fixtures/tool-schema-v1.json")).unwrap();
    assert_eq!(locked, json!({"protocol_version":1,"tools":definitions()}));
    for tool in definitions() {
        assert_eq!(tool.input_schema["additionalProperties"], false);
    }
}
#[test]
#[ignore = "writes the locked tool schema"]
fn regenerate_schema_snapshot() {
    let locked = json!({"protocol_version":1,"tools":definitions()});
    let path = format!(
        "{}/tests/fixtures/tool-schema-v1.json",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::write(path, serde_json::to_string_pretty(&locked).unwrap() + "\n").unwrap();
}

#[tokio::test]
async fn transport_identity_and_explicit_workspace_are_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(
        dir.path().into(),
        WorkerConfig::bundled("unused-worker".into()),
    )
    .await
    .unwrap();
    let context = ToolContext {
        actor: "external-session".into(),
    };
    let ws = core.create_workspace("local-user").await.unwrap();
    let project = core
        .dispatch(&context, "get_project", json!({"workspace_id":ws}))
        .await
        .unwrap();
    let args = json!({"workspace_id":ws,"expected_base_revision":project["revision"],"changes":{"model.py":"print('candidate')"},"actor":"local-user"});
    assert_eq!(
        core.dispatch(&context, "update_source", args)
            .await
            .unwrap_err()
            .code(),
        "INVALID_REQUEST"
    );
    assert!(
        core.dispatch(&context, "get_project", json!({}))
            .await
            .unwrap()["workspace_ids"]
            .as_array()
            .unwrap()
            .contains(&json!(ws))
    );
    assert_eq!(
        core.dispatch(&ToolContext { actor: "".into() }, "get_project", json!({}))
            .await
            .unwrap_err()
            .code(),
        "INVALID_REQUEST"
    );
    assert_eq!(
        core.dispatch(
            &context,
            "read_source",
            json!({"version":project["revision"],"path":"model.py"})
        )
        .await
        .unwrap_err()
        .code(),
        "INVALID_REQUEST"
    );
}

#[tokio::test]
async fn large_source_can_be_searched_and_read_in_bounded_pages() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(
        dir.path().into(),
        WorkerConfig::bundled("unused-worker".into()),
    )
    .await
    .unwrap();
    let context = ToolContext {
        actor: "external-session".into(),
    };
    let ws = core.create_workspace("local-user").await.unwrap();
    let project = core
        .dispatch(&context, "get_project", json!({"workspace_id": ws}))
        .await
        .unwrap();
    let first = format!("#{}\r\n", "é".repeat(6000));
    let tail = "show(make_slab(), name='Slab')\r\n# Slab detail";
    let draft = core
        .dispatch(
            &context,
            "update_source",
            json!({
                "workspace_id": ws, "expected_base_revision": project["revision"],
                "changes": {"model.py": format!("{first}{tail}"), "other.py": "# Slab elsewhere"}
            }),
        )
        .await
        .unwrap();
    let args = json!({"workspace_id": ws, "version": draft["id"], "path": "model.py"});

    let mut search = args.clone();
    search["query"] = json!("Slab");
    search["max_matches"] = json!(1);
    let hit = core
        .dispatch(&context, "search_source", search.clone())
        .await
        .unwrap();
    assert_eq!(hit["matches"][0]["line"], 2);
    assert_eq!(
        hit["matches"][0]["preview"],
        "show(make_slab(), name='Slab')"
    );
    search["start_line"] = hit["next_line"].clone();
    let next = core
        .dispatch(&context, "search_source", search)
        .await
        .unwrap();
    assert_eq!(next["matches"][0]["line"], 3);
    assert!(next["next_line"].is_null());

    let mut project_search =
        json!({"workspace_id": ws, "version": draft["id"], "query": "Slab", "max_matches": 2});
    let first_page = core
        .dispatch(&context, "search_source", project_search.clone())
        .await
        .unwrap();
    assert_eq!(first_page["matches"][0]["entities"], json!([]));
    project_search["cursor"] = first_page["next_cursor"].clone();
    let last_page = core
        .dispatch(&context, "search_source", project_search)
        .await
        .unwrap();
    assert_eq!(last_page["matches"][0]["path"], "other.py");
    assert!(last_page["next_cursor"].is_null());

    let mut paged = args.clone();
    paged["paged"] = json!(true);
    let page = core.dispatch(&context, "read_source", paged).await.unwrap();
    assert_eq!(page["hash"], hit["hash"]);
    assert_eq!(page["next_line"], 1);
    let prefix = page["source"].as_str().unwrap();
    assert!(prefix.len() <= 8192);
    let mut continuation = args;
    continuation["start_line"] = page["next_line"].clone();
    continuation["byte_offset"] = page["next_byte_offset"].clone();
    let remainder = core
        .dispatch(&context, "read_source", continuation)
        .await
        .unwrap();
    assert_eq!(
        format!("{prefix}{}", remainder["source"].as_str().unwrap()),
        format!("{first}{tail}")
    );
    assert!(remainder["next_line"].is_null());
}

#[tokio::test]
async fn get_project_sections_and_null_omission_reduce_payload_and_match_schema() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(
        dir.path().into(),
        WorkerConfig::bundled("unused-worker".into()),
    )
    .await
    .unwrap();
    let context = ToolContext {
        actor: "external-session".into(),
    };
    let ws = core.create_workspace("local-user").await.unwrap();
    let schema = jsonschema::validator_for(
        cadpad_core::tools::definition("get_project")
            .unwrap()
            .output_schema
            .as_ref()
            .unwrap(),
    )
    .unwrap();

    let full = core
        .dispatch(&context, "get_project", json!({"workspace_id": ws}))
        .await
        .unwrap();
    assert!(schema.is_valid(&full), "{full}");
    // Optional null fields are omitted from the top-level Project envelope.
    for key in [
        "display_error",
        "model_entry",
        "project_directory",
        "saved_revision",
    ] {
        assert!(
            full.get(key).is_none(),
            "expected null field {key} to be omitted"
        );
    }
    assert!(full.get("model").is_some());
    assert!(full.get("activity").is_some());

    let header = core
        .dispatch(
            &context,
            "get_project",
            json!({"workspace_id": ws, "sections": []}),
        )
        .await
        .unwrap();
    assert!(schema.is_valid(&header), "{header}");
    assert_eq!(header["revision"], full["revision"]);
    assert_eq!(header["workspace_id"], ws);
    for omitted in [
        "model",
        "parameters",
        "annotations",
        "mechanism",
        "motion",
        "activity",
        "recordings",
        "assets",
        "dependencies",
    ] {
        assert!(
            header.get(omitted).is_none(),
            "sections=[] must omit {omitted}"
        );
    }
    assert!(serde_json::to_vec(&header).unwrap().len() < serde_json::to_vec(&full).unwrap().len());

    let selective = core
        .dispatch(
            &context,
            "get_project",
            json!({"workspace_id": ws, "sections": ["model", "motion"]}),
        )
        .await
        .unwrap();
    assert!(schema.is_valid(&selective), "{selective}");
    assert!(selective.get("model").is_some());
    assert!(selective.get("motion").is_some());
    assert!(selective.get("activity").is_none());
    assert!(selective.get("parameters").is_none());
    assert!(selective.get("annotations").is_none());
}

#[tokio::test]
async fn get_job_validates_wait_ms_and_filters_logs_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(
        dir.path().into(),
        WorkerConfig::bundled("unused-worker".into()),
    )
    .await
    .unwrap();
    let context = ToolContext {
        actor: "external-session".into(),
    };
    let ws = core.create_workspace("local-user").await.unwrap();

    // Reject wait_ms above the 30s cap on both build and get_job.
    let err = core
        .dispatch(
            &context,
            "build",
            json!({"workspace_id": ws, "expected_base_revision": "r0", "draft_id": "d0", "wait_ms": 30_001}),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "INVALID_REQUEST");
    let err = core
        .dispatch(
            &context,
            "get_job",
            json!({"workspace_id": ws, "job_id": "missing", "wait_ms": 30_001}),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "INVALID_REQUEST");

    // Seed synthetic succeeded (with logs) and failed (with logs) jobs in workspace.json
    // and reopen Core to exercise get_job dispatch without spawning a Python worker.
    drop(core);
    let path = dir
        .path()
        .join("workspaces")
        .join(&ws)
        .join("workspace.json");
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    stored["jobs"]["ok-quiet"] = json!({
        "kind": "build",
        "id": "ok-quiet",
        "draft_id": "d1",
        "actor": "local-user",
        "state": "succeeded",
        "resulting_revision": "rev1",
        "diagnostics": {"logs": "", "logs_truncated": false, "auto_edit": null},
        "created_at": 1
    });
    stored["jobs"]["ok-loud"] = json!({
        "kind": "build",
        "id": "ok-loud",
        "draft_id": "d2",
        "actor": "local-user",
        "state": "succeeded",
        "resulting_revision": "rev2",
        "diagnostics": {"logs": "hello from build\n", "logs_truncated": false, "auto_edit": {"decision": "apply"}},
        "created_at": 2
    });
    stored["jobs"]["fail-loud"] = json!({
        "kind": "build",
        "id": "fail-loud",
        "draft_id": "d3",
        "actor": "local-user",
        "state": "failed",
        "resulting_revision": null,
        "diagnostics": {"code": "BUILD_FAILED", "message": "boom", "details": {"logs": "traceback here", "logs_truncated": false}},
        "created_at": 3
    });
    std::fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();

    let reopened = Core::open(
        dir.path().into(),
        WorkerConfig::bundled("unused-worker".into()),
    )
    .await
    .unwrap();
    let schema = jsonschema::validator_for(
        cadpad_core::tools::definition("get_job")
            .unwrap()
            .output_schema
            .as_ref()
            .unwrap(),
    )
    .unwrap();

    // Succeeded job with empty logs & null auto_edit omits diagnostics entirely.
    let quiet = reopened
        .dispatch(
            &context,
            "get_job",
            json!({"workspace_id": ws, "job_id": "ok-quiet", "wait_ms": 100}),
        )
        .await
        .unwrap();
    assert!(schema.is_valid(&quiet), "{quiet}");
    assert!(quiet.get("diagnostics").is_none());
    assert!(quiet.get("snapshot_id").is_none());

    // Succeeded job with non-empty logs omits raw logs by default, keeps auto_edit, and flags logs_omitted.
    let loud_default = reopened
        .dispatch(
            &context,
            "get_job",
            json!({"workspace_id": ws, "job_id": "ok-loud"}),
        )
        .await
        .unwrap();
    assert!(schema.is_valid(&loud_default), "{loud_default}");
    assert!(loud_default["diagnostics"].get("logs").is_none());
    assert_eq!(loud_default["diagnostics"]["logs_omitted"], json!(true));
    assert_eq!(
        loud_default["diagnostics"]["logs_bytes"],
        json!("hello from build\n".len())
    );
    assert_eq!(
        loud_default["diagnostics"]["auto_edit"],
        json!({"decision": "apply"})
    );

    // Passing include_logs=true returns full logs.
    let loud_full = reopened
        .dispatch(
            &context,
            "get_job",
            json!({"workspace_id": ws, "job_id": "ok-loud", "include_logs": true}),
        )
        .await
        .unwrap();
    assert!(schema.is_valid(&loud_full), "{loud_full}");
    assert_eq!(
        loud_full["diagnostics"]["logs"],
        json!("hello from build\n")
    );

    // Failed job includes logs by default, and can omit them with include_logs=false.
    let fail_default = reopened
        .dispatch(
            &context,
            "get_job",
            json!({"workspace_id": ws, "job_id": "fail-loud"}),
        )
        .await
        .unwrap();
    assert!(schema.is_valid(&fail_default), "{fail_default}");
    assert_eq!(
        fail_default["diagnostics"]["details"]["logs"],
        json!("traceback here")
    );
    let fail_quiet = reopened
        .dispatch(
            &context,
            "get_job",
            json!({"workspace_id": ws, "job_id": "fail-loud", "include_logs": false}),
        )
        .await
        .unwrap();
    assert!(schema.is_valid(&fail_quiet), "{fail_quiet}");
    assert!(fail_quiet["diagnostics"]["details"].get("logs").is_none());
    assert_eq!(
        fail_quiet["diagnostics"]["details"]["logs_omitted"],
        json!(true)
    );
}
