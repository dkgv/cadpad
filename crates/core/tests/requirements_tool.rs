//! The requirement tools: catalog storage, CAS, drafts, and the user-only
//! approval boundary.
use cadpad_core::requirements::settings::ProjectSettings;
use cadpad_core::requirements::storage::{ApproveRequest, SettingsRequest, StoredHashes};
use cadpad_core::{Core, tools, worker::WorkerConfig};
use serde_json::{Value, json};

const R1: &str = include_str!("fixtures/requirements/R1.json");

fn context() -> tools::ToolContext {
    tools::ToolContext {
        actor: "agent".into(),
    }
}

async fn open() -> (tempfile::TempDir, Core, String) {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let ws = core.create_workspace("test").await.unwrap();
    (temp, core, ws)
}

async fn call(
    core: &Core,
    ws: &str,
    expected: Option<&str>,
    command: Value,
) -> cadpad_core::Result<Value> {
    let (tool, args) = crate::requirement_tools::requirement_tool(ws, expected, command);
    core.dispatch(&context(), tool, args).await
}

#[test]
fn requirement_tools_are_named_explicitly_and_none_approves() {
    let names: Vec<String> = tools::definitions()
        .iter()
        .map(|t| t.name.clone())
        .filter(|name| name.contains("requirement"))
        .collect();
    assert_eq!(
        names,
        cadpad_core::requirements::tool::TOOL_NAMES.map(String::from)
    );
    assert!(tools::definition("control_requirements").is_none());
    for tool in tools::definitions() {
        assert!(!tool.name.contains("approve"), "{}", tool.name);
    }
    for name in &names {
        let tool = tools::definition(name).unwrap();
        assert!(
            tool.input_schema["properties"].get("command").is_none(),
            "{name} still multiplexes commands"
        );
    }
    let save = tools::definition("save_requirement_draft").unwrap();
    assert!(
        save.input_schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("expected_catalog"))
    );
}

#[tokio::test]
async fn library_includes_the_ir_schema() {
    let (_temp, core, ws) = open().await;
    let reply = call(&core, &ws, None, json!({"action": "library"}))
        .await
        .unwrap();
    let schema = &reply["library"]["ir_schema"];
    assert_eq!(schema["title"], json!("Requirement"));
    assert!(schema["properties"]["ir_version"].is_object());
    assert!(schema["$defs"]["Claim"].is_object());
}

#[tokio::test]
async fn schema_command_returns_the_ir_schema_alone() {
    let (_temp, core, ws) = open().await;
    let reply = call(&core, &ws, None, json!({"action": "schema"}))
        .await
        .unwrap();
    let schema = &reply["library"]["ir_schema"];
    assert_eq!(schema["title"], json!("Requirement"));
    assert_eq!(reply["library"]["ir_version"], json!(1));
    assert!(
        reply["library"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "compile_requirement")
    );
}

#[tokio::test]
async fn dispatch_rejects_approve_and_unknown_tools() {
    let (_temp, core, ws) = open().await;
    for tool in [
        "approve_requirement",
        "delete_requirement",
        "control_requirements",
    ] {
        let err = core
            .dispatch(&context(), tool, json!({"workspace_id": ws, "id": "x"}))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "UNSUPPORTED_OPERATION", "{tool}");
    }
    // A requirement tool refuses fields it does not take.
    let err = core
        .dispatch(
            &context(),
            "list_requirements",
            json!({"workspace_id": ws, "command": {"action": "list"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "INVALID_REQUEST");
}

#[tokio::test]
async fn save_stores_a_draft_with_cas_and_replies_match_the_schema() {
    let (_temp, core, ws) = open().await;
    let schema = tools::definition("list_requirements")
        .unwrap()
        .output_schema
        .clone()
        .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let listed = call(&core, &ws, None, json!({"action": "list"}))
        .await
        .unwrap();
    assert_eq!(listed["requirements"], json!([]));
    assert!(validator.is_valid(&listed), "{listed}");
    let catalog = listed["catalog"].as_str().unwrap().to_owned();

    let ir: Value = serde_json::from_str(R1).unwrap();
    // Compile saves nothing; the workspace has no built model, so binding fails.
    let compiled = call(&core, &ws, None, json!({"action": "compile", "ir": ir}))
        .await
        .unwrap();
    assert_eq!(compiled["compiled"]["ok"], false);
    assert!(validator.is_valid(&compiled), "{compiled}");
    let relisted = call(&core, &ws, None, json!({"action": "list"}))
        .await
        .unwrap();
    assert_eq!(relisted["catalog"], catalog);

    // Save needs the catalog token, and refuses a stale one.
    let err = call(&core, &ws, None, json!({"action": "save", "ir": ir}))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "INVALID_REQUEST");
    let err = call(
        &core,
        &ws,
        Some("stale"),
        json!({"action": "save", "ir": ir}),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "REVISION_CONFLICT");

    let saved = call(
        &core,
        &ws,
        Some(&catalog),
        json!({"action": "save", "ir": ir}),
    )
    .await
    .unwrap();
    assert!(validator.is_valid(&saved), "{saved}");
    let id = ir["id"].as_str().unwrap();
    let entry = &saved["requirements"][0];
    assert_eq!(entry["id"], id);
    assert_eq!(entry["status"], "draft");
    assert_eq!(entry["approval"], "draft");
    assert!(entry["approved"].is_null());
    assert!(!entry["diagnostics"].as_array().unwrap().is_empty());
    assert_ne!(saved["catalog"], json!(catalog));
    // The old token no longer applies.
    let err = call(
        &core,
        &ws,
        Some(&catalog),
        json!({"action": "save", "ir": ir}),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "REVISION_CONFLICT");

    let lib = call(&core, &ws, None, json!({"action": "library"}))
        .await
        .unwrap();
    assert!(validator.is_valid(&lib), "{lib}");
    assert!(
        lib["library"]["rules"]
            .as_array()
            .is_some_and(|r| !r.is_empty())
    );
}

#[tokio::test]
async fn project_settings_have_user_cas_and_are_isolated_per_workspace() {
    let (_temp, core, first) = open().await;
    let second = core.create_workspace("other project").await.unwrap();
    let first_list = call(&core, &first, None, json!({"action":"list"}))
        .await
        .unwrap();
    let second_list = call(&core, &second, None, json!({"action":"list"}))
        .await
        .unwrap();
    assert_eq!(first_list["settings"]["max_states"], 512);
    assert_eq!(second_list["settings"]["max_states"], 512);

    let changed = ProjectSettings {
        max_states: 128,
        ..ProjectSettings::default()
    };
    let updated = core
        .set_requirement_settings(SettingsRequest {
            workspace_id: first.clone(),
            expected_catalog: Some(first_list["catalog"].as_str().unwrap().into()),
            settings: changed.clone(),
        })
        .await
        .unwrap();
    assert_ne!(updated.catalog, first_list["catalog"].as_str().unwrap());
    assert_eq!(updated.settings, changed);
    let first_after = call(&core, &first, None, json!({"action":"list"}))
        .await
        .unwrap();
    let second_after = call(&core, &second, None, json!({"action":"list"}))
        .await
        .unwrap();
    assert_eq!(first_after["settings"]["max_states"], 128);
    assert_eq!(second_after["settings"]["max_states"], 512);

    let stale = core
        .set_requirement_settings(SettingsRequest {
            workspace_id: first,
            expected_catalog: Some(first_list["catalog"].as_str().unwrap().into()),
            settings: ProjectSettings::default(),
        })
        .await
        .unwrap_err();
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert!(
        core.dispatch(&context(), "set_requirement_settings", json!({}))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn project_settings_survive_folder_save_and_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(
        temp.path().join("app-before-save"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let ws = core.create_workspace("empty project").await.unwrap();
    let listed = call(&core, &ws, None, json!({"action":"list"}))
        .await
        .unwrap();
    core.set_requirement_settings(SettingsRequest {
        workspace_id: ws.clone(),
        expected_catalog: Some(listed["catalog"].as_str().unwrap().into()),
        settings: ProjectSettings {
            max_states: 96,
            ..ProjectSettings::default()
        },
    })
    .await
    .unwrap();
    let revision = core.get_project(&ws).await.unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = temp.path().join("saved-empty-project");
    core.save_project_folder(&ws, &revision, Some(directory.clone()))
        .await
        .unwrap();
    assert!(directory.join(".cadpad/requirements.json").is_file());
    assert!(!directory.join("requirements.json").exists());

    let reopened = Core::open(
        temp.path().join("app-after-open"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let opened = reopened
        .open_project(directory, "local-user")
        .await
        .unwrap();
    let restored = call(
        &reopened,
        &opened.workspace_id,
        None,
        json!({"action":"list"}),
    )
    .await
    .unwrap();
    assert_eq!(restored["settings"]["max_states"], 96);
}

#[tokio::test]
async fn legacy_save_keeps_requirements_inside_cadpad() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(
        temp.path().join("app-before-save"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let ws = core.create_workspace("empty project").await.unwrap();
    let listed = call(&core, &ws, None, json!({"action":"list"}))
        .await
        .unwrap();
    core.set_requirement_settings(SettingsRequest {
        workspace_id: ws.clone(),
        expected_catalog: Some(listed["catalog"].as_str().unwrap().into()),
        settings: ProjectSettings {
            max_states: 96,
            ..ProjectSettings::default()
        },
    })
    .await
    .unwrap();
    let revision = core.get_project(&ws).await.unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = temp.path().join("saved-legacy-project");
    core.save_project(&ws, &revision, Some(directory.clone()))
        .await
        .unwrap();
    assert!(directory.join("project.json").is_file());
    assert!(directory.join(".cadpad/requirements.json").is_file());
    assert!(!directory.join("requirements.json").exists());

    let reopened = Core::open(
        temp.path().join("app-after-open"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let opened = reopened
        .open_project(directory, "local-user")
        .await
        .unwrap();
    let restored = call(
        &reopened,
        &opened.workspace_id,
        None,
        json!({"action":"list"}),
    )
    .await
    .unwrap();
    assert_eq!(restored["settings"]["max_states"], 96);
}

#[tokio::test]
async fn agents_cannot_run_drafts_and_approval_refuses_errors() {
    let (_temp, core, ws) = open().await;
    let ir: Value = serde_json::from_str(R1).unwrap();
    let catalog = call(&core, &ws, None, json!({"action": "list"}))
        .await
        .unwrap()["catalog"]
        .as_str()
        .unwrap()
        .to_owned();
    let saved = call(
        &core,
        &ws,
        Some(&catalog),
        json!({"action": "save", "ir": ir}),
    )
    .await
    .unwrap();
    let catalog = saved["catalog"].as_str().unwrap().to_owned();
    let id = ir["id"].as_str().unwrap();

    let err = call(&core, &ws, None, json!({"action": "run", "id": id}))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "REQUIREMENT_NOT_APPROVED");
    let err = call(&core, &ws, None, json!({"action": "run", "id": "nope"}))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "INVALID_REQUIREMENT");

    // The user's approval compiles again and refuses while errors remain.
    let request = ApproveRequest {
        workspace_id: ws.clone(),
        expected_catalog: Some(catalog.clone()),
        id: id.to_owned(),
        hashes: StoredHashes {
            requirement: String::new(),
            manifest: String::new(),
            plan: String::new(),
        },
    };
    let err = core.approve_requirement(request).await.unwrap_err();
    assert_eq!(err.code(), "REQUIREMENT_HAS_ERRORS");
    let after = call(&core, &ws, None, json!({"action": "list"}))
        .await
        .unwrap();
    assert_eq!(after["catalog"], json!(catalog));
    assert_eq!(after["requirements"][0]["approval"], "draft");
}

#[tokio::test]
async fn drafting_preserves_exact_unverified_intent_and_edits_by_id() {
    let (_temp, core, ws) = open().await;
    let first = "At the shared pose, the screw must thread into the crown.";
    let context_id = core.stash_requirement_context(&ws, first.into(), None);
    let create = core
        .dispatch(
            &context(),
            "draft_requirement",
            json!({
                "workspace_id": ws,
                "name": "Screw engagement",
                "context_id": context_id,
                "id": "an-edit-the-user-did-not-submit",
                "text": "A paraphrase from the agent.",
                "relationships": [{
                    "id": "thread",
                    "quote": first,
                    "check": {
                        "kind": "thread_engagement",
                        "screw": {"model": {"entry": "screw.stl", "builder": "$file"}, "part": {"name": "screw"}},
                        "threaded_part": {"model": {"entry": "crown.stl", "builder": "$file"}, "part": {"name": "crown"}}
                    }
                }]
            }),
        )
        .await
        .unwrap();
    let id = create["id"].as_str().unwrap();
    assert!(create["diagnostics"].as_array().unwrap().iter().any(|d| {
        d["code"] == "W_REQUIREMENT_UNVERIFIED"
            && d["message"].as_str().unwrap().contains("shared pose")
    }));
    let list = call(&core, &ws, None, json!({"action": "list"}))
        .await
        .unwrap();
    let saved = &list["requirements"][0];
    assert_eq!(saved["text"], first);
    assert_eq!(saved["approval"], "draft");

    let edited = "The crown must slide 10 mm toward −X.";
    let args = json!({
        "workspace_id": ws,
        "id": id,
        "expected_catalog": list["catalog"],
        "name": "Crown slide",
        "text": edited,
        "relationships": [{
            "id": "direction",
            "quote": edited,
            "check": {"kind": "unverified", "reason": "The requested slide direction and distance are unverified."}
        }]
    });
    let updated = core
        .dispatch(&context(), "draft_requirement", args.clone())
        .await
        .unwrap();
    assert_eq!(updated["id"], id);
    let list = call(&core, &ws, None, json!({"action": "list"}))
        .await
        .unwrap();
    assert_eq!(list["requirements"].as_array().unwrap().len(), 1);
    assert_eq!(list["requirements"][0]["text"], edited);
    let error = core
        .dispatch(&context(), "draft_requirement", args)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("catalog changed"));
}
