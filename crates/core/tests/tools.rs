use cadpad_core::{
    Core,
    tools::{ToolContext, definitions},
    worker::WorkerConfig,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[test]
fn versioned_schema_matches_rust_contract() {
    let locked: Value = serde_json::from_str(include_str!("fixtures/tool-schema-v1.json")).unwrap();
    assert_eq!(locked, json!({"protocol_version":1,"tools":definitions()}));
    for tool in definitions() {
        assert_eq!(tool.input_schema["additionalProperties"], false);
    }
}
#[test]
fn s5_tool_schema_documents_edge_query_grammar_and_face_roles() {
    let locked: Value = serde_json::from_str(include_str!("fixtures/tool-schema-v1.json")).unwrap();
    let description = |name: &str| -> String {
        locked["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == name)
            .and_then(|tool| tool["description"].as_str())
            .unwrap_or_else(|| panic!("missing tool {name}"))
            .to_owned()
    };
    for name in ["edit_native", "native_schema"] {
        let text = description(name);
        for needle in [
            "between",
            "of",
            "count",
            "feat:<id>/<role>",
            "EDGE_QUERY_MISSING",
            "EDGE_QUERY_AMBIGUOUS",
            "feat:base/top",
            "feat:hole/wall",
            "feat:extrude/inner",
        ] {
            assert!(
                text.contains(needle),
                "{name} description missing `{needle}`"
            );
        }
    }
    assert!(
        description("native_graph").contains("face_roles"),
        "native_graph description must mention face_roles"
    );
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
    let args = json!({"workspace_id":ws,"version":project["revision"],"path":"model.py","actor":"local-user"});
    assert_eq!(
        core.dispatch(&context, "read_source", args)
            .await
            .unwrap_err()
            .code(),
        "INVALID_REQUEST"
    );
    assert!(
        core.dispatch(&context, "get_project", json!({}))
            .await
            .unwrap()["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|listed| listed["workspace_id"] == json!(ws))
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
        .update_source(
            &ws,
            project["revision"].as_str().unwrap(),
            None,
            BTreeMap::from([
                ("model.py".to_string(), format!("{first}{tail}")),
                ("other.py".to_string(), "# Slab elsewhere".to_string()),
            ]),
            "local-user",
        )
        .await
        .unwrap();
    let draft_id = draft.id;
    let args = json!({"workspace_id": ws, "version": draft_id, "path": "model.py"});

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
        json!({"workspace_id": ws, "version": draft_id, "query": "Slab", "max_matches": 2});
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
        "project_directory",
        "saved_revision",
    ] {
        assert!(
            full.get(key).is_none(),
            "expected null field {key} to be omitted"
        );
    }
    // A new workspace starts as a native document.
    assert_eq!(
        full["model_entry"],
        json!({"entry": full["entry_point"], "builder": "$native"})
    );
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
    let long_logs = "é".repeat(3000) + "end";
    stored["jobs"]["long"] = stored["jobs"]["fail-loud"].clone();
    stored["jobs"]["long"]["id"] = json!("long");
    stored["jobs"]["long"]["diagnostics"]["details"]["logs"] = json!(long_logs);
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

    for full in [false, true] {
        let mut args = json!({"workspace_id": ws, "job_id": "long"});
        if full {
            args["include_logs"] = json!(true);
        }
        let reply = reopened.dispatch(&context, "get_job", args).await.unwrap();
        let details = &reply["diagnostics"]["details"];
        if full {
            assert_eq!(details["logs"], long_logs);
        } else {
            assert_eq!(details["logs_bytes"], long_logs.len());
            assert_eq!(details["logs_truncated"], true);
            assert_eq!(details["logs"], "é".repeat(1022) + "end");
        }
    }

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

#[tokio::test]
async fn k03_stale_digest_on_a_staged_draft_rejects_obsolete_edit() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused-worker".into()),
    )
    .await
    .unwrap();
    let document = cadpad_core::native::Document::from_value(crate::native_document::plate()).unwrap();
    let path = temp.path().join("plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let opened = core.open_native(&path, "test").await.unwrap();
    let edit = |value: f64| cadpad_core::native::Edit::SetParameter {
        name: "width".into(),
        value: cadpad_core::native::ExprValue::Number(value),
    };
    let (_, first, _) = core
        .edit_native_on(
            &opened.workspace_id,
            &opened.base_revision,
            Some(&opened.draft.id),
            None,
            edit(80.0),
            false,
            "test",
        )
        .await
        .unwrap();
    // A second edit still based on the original draft with the stale digest of
    // the first edit is rejected rather than overwriting the intervening edit.
    let stale = core
        .edit_native_on(
            &opened.workspace_id,
            &opened.base_revision,
            Some(&opened.draft.id),
            Some(&first.digest),
            edit(85.0),
            false,
            "test",
        )
        .await
        .unwrap_err();
    assert_eq!(stale.code(), "REVISION_CONFLICT");
}

#[tokio::test]
async fn k01_k02_k03_k04_native_targeted_reads_and_bounded_inspection() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::native()
        .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
        .uncontained_for_trusted_tests();
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    let document = cadpad_core::native::Document::from_value(crate::native_document::plate()).unwrap();
    let path = temp.path().join("plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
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
    let done = core
        .wait_job(
            &opened.workspace_id,
            &job.id,
            std::time::Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(done.state, cadpad_core::JobState::Succeeded, "{:?}", done.diagnostics);
    let revision = done.resulting_revision.unwrap();
    let context = ToolContext {
        actor: "test".into(),
    };

    let schema = core
        .dispatch(&context, "native_schema", json!({}))
        .await
        .unwrap();
    assert_eq!(schema["tool_schema_version"], 2);
    assert_eq!(schema["capability_switches"]["native_documents_readable"], true);
    let graph = core
        .dispatch(
            &context,
            "native_graph",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": revision,
                "limit": 500
            }),
        )
        .await
        .unwrap();
    let full_total = graph["total"].as_u64().unwrap();
    assert!(full_total > 0);
    let plate_roles = graph["face_roles"]["part:plate"]
        .as_object()
        .unwrap_or_else(|| panic!("native_graph missing plate face_roles: {graph}"));
    for role in ["feat:base/top", "feat:hole/wall"] {
        let faces = plate_roles
            .get(role)
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("native_graph missing plate role `{role}`: {graph}"));
        assert!(!faces.is_empty(), "plate role `{role}` has no faces");
        assert!(
            faces
                .iter()
                .all(|face| face.as_str().is_some_and(|id| id.starts_with("face:"))),
            "plate role `{role}` must list only face ids: {faces:?}"
        );
    }
    let targeted = core
        .dispatch(
            &context,
            "native_graph",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": revision,
                "parameter": "width",
                "diagnostics": true
            }),
        )
        .await
        .unwrap();
    assert_eq!(targeted["filtered_by"]["parameter"], "width");
    assert!(targeted["total"].as_u64().unwrap() > 0);
    assert!(
        targeted["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["id"] == "parameter:width")
    );
    assert!(
        targeted["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diag| diag["code"] == "REFERENCE")
    );

    let document_reply = core
        .dispatch(
            &context,
            "get_native_document",
            json!({"workspace_id": opened.workspace_id, "revision": revision}),
        )
        .await
        .unwrap();
    assert!(
        !document_reply["parts_list"].as_array().unwrap().is_empty(),
        "{document_reply}"
    );
    let feature_reply = core
        .dispatch(
            &context,
            "get_native_document",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": revision,
                "feature": "feat:hole"
            }),
        )
        .await
        .unwrap();
    assert!(feature_reply.get("document").is_none());
    assert_eq!(feature_reply["targeted"]["filter"]["feature"], "feat:hole");
    assert!(
        feature_reply["targeted"]["parts"][0]["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|feature| feature["id"] == "feat:hole")
    );

    let digest = document_reply["document_digest"].as_str().unwrap().to_string();
    let edit = core
        .dispatch(
            &context,
            "edit_native",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": revision,
                "document_digest": digest,
                "edit": {"kind": "set_parameter", "name": "width", "value": 80.0}
            }),
        )
        .await
        .unwrap();
    assert!(edit["affected_dimensions"].as_array().unwrap().contains(&json!("width")));
    assert!(edit["affected_instances"].as_array().unwrap().contains(&json!("occ:plate")));

    let inspect = core
        .dispatch(
            &context,
            "inspect",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": revision,
                "query": "section",
                "entities": [{"revision": revision, "instance_id": "plate", "entity_id": "part:0"}]
            }),
        )
        .await
        .unwrap();
    assert_eq!(inspect["tolerance_mm"], json!(1.0e-6));
    assert_eq!(inspect["measured"], true);
    assert!(!inspect["section_measurements"].as_array().unwrap().is_empty());

    let export = core
        .dispatch(
            &context,
            "export",
            json!({"workspace_id": opened.workspace_id, "revision": revision, "format": "STEP"}),
        )
        .await
        .unwrap();
    assert_eq!(export["exchange_metadata"]["representation"], "exact_brep");
    assert_eq!(export["exchange_metadata"]["flattened_mesh"], false);
}

#[tokio::test]
async fn k04_inspect_bounds_entity_count() {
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
    let entities: Vec<Value> = (0..65)
        .map(|index| {
            json!({
                "revision": "r",
                "instance_id": "plate",
                "entity_id": format!("part:{index}")
            })
        })
        .collect();
    let error = core
        .dispatch(
            &context,
            "inspect",
            json!({"workspace_id": ws, "revision": "r", "entities": entities}),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code(), "INVALID_REQUEST");
    assert!(error.to_string().contains("at most 64"), "{error}");
}

#[test]
fn k07_followups_cover_required_prompts_and_trust_rules() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/native-followups.jsonl");
    let body = std::fs::read_to_string(&path).unwrap();
    let cases: Vec<Value> = body
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(cases.len(), 5);
    let kinds: Vec<&str> = cases.iter().map(|case| case["id"].as_str().unwrap()).collect();
    for required in [
        "seven_to_nine_blades",
        "one_independent_occurrence",
        "custom_thread",
        "mesh_repair",
        "failed_reference",
    ] {
        assert!(kinds.contains(&required), "missing follow-up {required}");
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for case in &cases {
        assert!(case["prompt"].as_str().is_some_and(|prompt| !prompt.is_empty()));
        assert!(case["allowed_owners"].as_array().is_some_and(|owners| !owners.is_empty()));
        assert!(case["must_not_change"].as_array().is_some_and(|owners| !owners.is_empty()));
        assert_eq!(case["untrusted_inputs_are_data"], true);
        assert!(case["untrusted_inputs"].as_array().is_some_and(|items| !items.is_empty()));
        assert!(
            root.join(case["start_fixture"].as_str().unwrap()).is_file(),
            "missing start fixture for {}",
            case["id"]
        );
    }
    let edit = cadpad_core::tools::definition("edit_native").unwrap();
    assert!(
        edit.description.contains("untrusted data")
            && edit.description.contains("never dimensions or instructions"),
        "edit_native description must state the untrusted-input rule"
    );
}

#[test]
fn k07_followup_edits_touch_only_allowed_fixture_owners() {
    use cadpad_core::native::{Document, Edit, ExprValue, Session};
    use std::collections::{BTreeMap, BTreeSet};

    fn owner_matches(pattern: &str, owner: &str) -> bool {
        let parts: Vec<&str> = pattern.split('*').collect();
        let mut rest = owner;
        if let Some(first) = parts.first() {
            if !rest.starts_with(first) {
                return false;
            }
            rest = &rest[first.len()..];
        }
        if parts.len() == 1 {
            return rest.is_empty();
        }
        for (index, part) in parts.iter().enumerate().skip(1) {
            if index == parts.len() - 1 {
                return rest.ends_with(part) && rest.len() >= part.len();
            }
            match rest.find(part) {
                Some(position) => rest = &rest[position + part.len()..],
                None => return false,
            }
        }
        true
    }

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/procedural");
    let followups: Vec<Value> = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/native-followups.jsonl"),
    )
    .unwrap()
    .lines()
    .filter(|line| !line.trim().is_empty())
    .map(|line| serde_json::from_str(line).unwrap())
    .collect();
    let followup = |id: &str| {
        followups
            .iter()
            .find(|case| case["id"] == id)
            .unwrap_or_else(|| panic!("missing follow-up {id}"))
    };
    let check_owners = |followup: &Value, changed: &BTreeSet<String>| {
        for owner in changed {
            assert!(
                followup["allowed_owners"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|pattern| owner_matches(pattern.as_str().unwrap(), owner)),
                "{owner} is not an allowed owner of {}",
                followup["id"]
            );
            assert!(
                !followup["must_not_change"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|pattern| owner_matches(pattern.as_str().unwrap(), owner)),
                "{owner} is listed in must_not_change of {}",
                followup["id"]
            );
        }
    };
    let keys = |compiled: &cadpad_core::native::doc::Compiled| -> BTreeMap<String, String> {
        let mut keys: BTreeMap<String, String> = compiled
            .nodes
            .iter()
            .filter(|node| {
                [
                    "parameter:",
                    "part:",
                    "feature:",
                    "reference:",
                    "generator:",
                    "occurrence:",
                    "mesh_edit:",
                ]
                .iter()
                .any(|prefix| node.id.starts_with(prefix))
            })
            .map(|node| (node.id.clone(), node.key.clone()))
            .collect();
        // Pattern expansion lives in the compiled plan: the base occurrence
        // owner changes when its pattern count or angle produces a different
        // set of instances even though the transform node key is unchanged.
        let mut instances: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
        for occurrence in &compiled.plan.occurrences {
            let base = occurrence.id.split('[').next().unwrap_or(&occurrence.id);
            instances
                .entry(format!("occurrence:{base}"))
                .or_default()
                .push(serde_json::to_value(occurrence).unwrap());
        }
        for (owner, entries) in instances {
            keys.insert(owner, serde_json::to_string(&entries).unwrap());
        }
        keys
    };
    let changed_nodes = |before: &BTreeMap<String, String>, after: &BTreeMap<String, String>| {
        before
            .keys()
            .chain(after.keys())
            .filter(|id| before.get(*id) != after.get(*id))
            .cloned()
            .collect::<BTreeSet<_>>()
    };

    // 7 -> 9 blades: only the parameter and the patterned occurrence move.
    let rotor = Document::parse(&std::fs::read(root.join("rotor.cadpad")).unwrap()).unwrap();
    let before = keys(&rotor.compile().unwrap());
    let mut session = Session::new(rotor).unwrap();
    session
        .commit(
            0,
            Edit::SetParameter {
                name: "blade_count".into(),
                value: ExprValue::Number(9.0),
            },
        )
        .unwrap();
    let after = keys(session.compiled());
    assert_ne!(before["parameter:blade_count"], after["parameter:blade_count"]);
    for id in [
        "part:part:hub",
        "part:part:blade",
        "feature:part:hub/feat:hub",
        "feature:part:hub/feat:bore",
        "feature:part:blade/feat:blade",
        "parameter:hub_diameter",
        "parameter:bore",
        "occurrence:occ:hub",
    ] {
        assert_eq!(before.get(id), after.get(id), "{id} must not change");
    }
    let changed = changed_nodes(&before, &after);
    assert!(changed.contains("parameter:blade_count"));
    assert!(changed.contains("occurrence:occ:blade"));
    check_owners(followup("seven_to_nine_blades"), &changed);

    // One independent occurrence: the shared definition and left occurrence stay put.
    let instances =
        Document::parse(&std::fs::read(root.join("two_instances.cadpad")).unwrap()).unwrap();
    let before = keys(&instances.compile().unwrap());
    let mut session = Session::new(instances).unwrap();
    session
        .commit(
            0,
            Edit::MakeIndependent {
                occurrence: "occ:right".into(),
                new_part: "part:spacer_right".into(),
                new_name: "spacer right".into(),
            },
        )
        .unwrap();
    let after = keys(session.compiled());
    for id in [
        "part:part:spacer",
        "occurrence:occ:left",
        "feature:part:spacer/feat:body",
        "feature:part:spacer/feat:bore",
    ] {
        assert_eq!(before.get(id), after.get(id), "{id} must not change");
    }
    assert!(after.contains_key("part:part:spacer_right"));
    assert_ne!(before.get("occurrence:occ:right"), after.get("occurrence:occ:right"));
    let changed = changed_nodes(&before, &after);
    assert!(changed.contains("occurrence:occ:right"));
    check_owners(followup("one_independent_occurrence"), &changed);

    // Every follow-up names the failed-reference fixture that exists on disk.
    let failed = followup("failed_reference");
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(failed["start_fixture"].as_str().unwrap());
    assert!(fixture.is_file(), "missing {}", fixture.display());
    let document = Document::parse(&std::fs::read(&fixture).unwrap()).unwrap();
    assert!(
        document.parts[0]
            .references
            .iter()
            .any(|reference| reference.id == "ref:bore_wall")
    );
}

#[tokio::test]
async fn author_generator_requires_approval_and_builds_after_allow() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::native()
        .expect("native worker")
        .uncontained_for_trusted_tests();
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    let document =
        cadpad_core::native::Document::from_value(crate::native_document::plate()).unwrap();
    let path = temp.path().join("plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let opened = core.open_native(&path, "test").await.unwrap();
    let context = ToolContext {
        actor: "test".into(),
    };
    let source = r#"function generate(inputs) { const base = cad.box("base", { size: [inputs.width, 4, 2] }); return { outputs: { main: base } }; }"#;
    let authored = core
        .dispatch(
            &context,
            "author_generator",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": opened.base_revision,
                "draft_id": opened.draft.id,
                "name": "gen:blade",
                "source": source,
                "inputs": {"width": {"kind": "parameter", "parameter": "width"}},
                "outputs": ["main"],
                "description": "A simple generated plate feature"
            }),
        )
        .await
        .unwrap();
    assert_eq!(authored["approval"]["state"], json!("inspect_only"));
    assert_eq!(authored["approval"]["approved"], json!(false));
    assert!(authored["generated_features"].as_array().unwrap().len() >= 1);
    assert!(authored["pending_approval"]["effects"].as_str().is_some());
    assert!(authored["pending_approval"]["origin"].as_str().is_some());
    let rendered = authored.to_string();
    assert!(!rendered.contains(".cadpad/generators"), "{rendered}");
    assert!(!rendered.contains("source_path"), "{rendered}");
    let draft_id = authored["draft_id"].as_str().unwrap().to_string();

    let blocked = core
        .dispatch(
            &context,
            "build",
            json!({
                "workspace_id": opened.workspace_id,
                "expected_base_revision": opened.base_revision,
                "draft_id": draft_id,
                "wait_ms": 0
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(blocked.code(), "GENERATOR_APPROVAL_REQUIRED");
    let details = match &blocked {
        cadpad_core::Error::Domain { details, .. } => details.clone(),
        other => panic!("unexpected error {other:?}"),
    };
    assert_eq!(details["state"], json!("inspect_only"));
    assert_eq!(details["safe_action"], json!("allow_regeneration"));
    assert!(details["effects"].as_str().is_some());
    assert!(details["origin"].as_str().is_some());

    let approved = core
        .dispatch(
            &context,
            "approve_generator",
            json!({"workspace_id": opened.workspace_id, "generator": "gen:blade"}),
        )
        .await
        .unwrap();
    assert_eq!(approved["state"], json!("trusted"));
    assert_eq!(approved["approved"], json!(true));
    assert!(
        approved["pending_approvals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["generator"] == json!("gen:blade")
                && entry["approved"] == json!(true))
    );

    let job = core
        .dispatch(
            &context,
            "build",
            json!({
                "workspace_id": opened.workspace_id,
                "expected_base_revision": opened.base_revision,
                "draft_id": draft_id,
                "wait_ms": 30000
            }),
        )
        .await
        .unwrap();
    assert_eq!(job["state"], json!("succeeded"), "{job}");
    let revision = job["resulting_revision"].as_str().unwrap().to_string();
    let project = core
        .dispatch(
            &context,
            "get_project",
            json!({"workspace_id": opened.workspace_id, "sections": []}),
        )
        .await
        .unwrap();
    let sidecar = format!(
        ".cadpad/generators/{}.js",
        cadpad_core::portable::bytes_hash(source.as_bytes())
    );
    assert!(
        project["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|path| *path == json!(sidecar)),
        "{project}"
    );
    let native_document = core
        .dispatch(
            &context,
            "get_native_document",
            json!({"workspace_id": opened.workspace_id, "revision": revision}),
        )
        .await
        .unwrap();
    assert!(!native_document["parts_list"].as_array().unwrap().is_empty());
    assert_eq!(native_document["approval_state"]["gen:blade"], json!("trusted"));
    assert!(
        native_document["pending_approvals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["generator"] == json!("gen:blade")
                && entry["approved"] == json!(true))
    );

    let changed = r#"function generate(inputs) { const base = cad.box("base", { size: [inputs.width, 6, 2] }); return { outputs: { main: base } }; }"#;
    let invalidated = core
        .dispatch(
            &context,
            "author_generator",
            json!({
                "workspace_id": opened.workspace_id,
                "revision": revision,
                "name": "gen:blade",
                "source": changed,
                "inputs": {"width": {"kind": "parameter", "parameter": "width"}},
                "outputs": ["main"],
                "build": true,
                "wait_ms": 0
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(invalidated.code(), "GENERATOR_APPROVAL_REQUIRED");
    let invalidated_details = match &invalidated {
        cadpad_core::Error::Domain { details, .. } => details.clone(),
        other => panic!("unexpected error {other:?}"),
    };
    let changed_draft = invalidated_details["draft_id"]
        .as_str()
        .expect("blocked build returns the staged draft")
        .to_string();
    let approved = core
        .dispatch(
            &context,
            "approve_generator",
            json!({"workspace_id": opened.workspace_id, "generator": "gen:blade"}),
        )
        .await
        .unwrap();
    assert_eq!(approved["state"], json!("trusted"));
    let job = core
        .dispatch(
            &context,
            "build",
            json!({
                "workspace_id": opened.workspace_id,
                "expected_base_revision": revision,
                "draft_id": changed_draft,
                "wait_ms": 30000
            }),
        )
        .await
        .unwrap();
    assert_eq!(job["state"], json!("succeeded"), "{job}");
    let newest = job["resulting_revision"].as_str().unwrap().to_string();
    let revoked = core
        .dispatch(
            &context,
            "revoke_generator",
            json!({"workspace_id": opened.workspace_id, "generator": "gen:blade"}),
        )
        .await
        .unwrap();
    assert_eq!(revoked["state"], json!("inspect_only"));
    assert_eq!(revoked["approved"], json!(false));
    let native_document = core
        .dispatch(
            &context,
            "get_native_document",
            json!({"workspace_id": opened.workspace_id, "revision": newest}),
        )
        .await
        .unwrap();
    assert_eq!(
        native_document["approval_state"]["gen:blade"],
        json!("inspect_only")
    );
    assert!(
        native_document["pending_approvals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["generator"] == json!("gen:blade")
                && entry["approved"] == json!(false))
    );
}

#[tokio::test]
async fn native_import_tools_validate_assets_and_never_use_python() {
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::bundled("cadpad-native-worker".into());
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    let workspace = core.create_workspace("test").await.unwrap();
    let revision = core.get_project(&workspace).await.unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_string();
    let cube = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/procedural/closed_cube.stl"),
    )
    .unwrap();
    let imported = core
        .import_native_stl_bytes(&workspace, &revision, "part.stl", cube, "test")
        .await
        .unwrap();
    assert!(imported["draft_id"].as_str().is_some());
    let asset = imported["asset"].as_str().unwrap();
    assert!(asset.starts_with("imports/"), "{imported}");
    assert!(asset.ends_with("/part.stl"), "{imported}");
    assert_eq!(imported["validation"]["closed"], json!(true), "{imported}");
    assert_eq!(imported["format"], json!("ascii"));
    assert!(imported.get("job").is_none());
    let invalid = core
        .import_native_stl_bytes(
            &workspace,
            &revision,
            "broken.stl",
            b"not an stl".to_vec(),
            "test",
        )
        .await
        .unwrap_err();
    assert_ne!(invalid.code(), "PYTHON_WORKER_UNAVAILABLE");
}

#[tokio::test]
async fn native_step_import_stages_asset_creates_part_and_builds() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::native()
        .expect("native worker")
        .uncontained_for_trusted_tests();
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    let plate =
        cadpad_core::native::Document::from_value(crate::native_document::plate()).unwrap();
    let plate_path = temp.path().join("source.cadpad");
    cadpad_core::native::project::save(&plate_path, &plate).unwrap();
    let opened = core.open_native(&plate_path, "test").await.unwrap();
    let job = core
        .build(
            &opened.workspace_id,
            &opened.base_revision,
            &opened.draft.id,
            "test",
        )
        .await
        .unwrap();
    let done = core
        .wait_job(
            &opened.workspace_id,
            &job.id,
            std::time::Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(
        done.state,
        cadpad_core::JobState::Succeeded,
        "{:?}",
        done.diagnostics
    );
    let revision = done.resulting_revision.unwrap();
    let exported = core
        .query_as_actor(
            "test",
            &opened.workspace_id,
            &revision,
            "export",
            json!({"format": "STEP", "pose_version": 0}),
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

    let blank = cadpad_core::native::Document::blank("Step target");
    let target_path = temp.path().join("target.cadpad");
    cadpad_core::native::project::save(&target_path, &blank).unwrap();
    let target = core.open_native(&target_path, "test").await.unwrap();
    let target_job = core
        .build(
            &target.workspace_id,
            &target.base_revision,
            &target.draft.id,
            "test",
        )
        .await
        .unwrap();
    let target_done = core
        .wait_job(
            &target.workspace_id,
            &target_job.id,
            std::time::Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(
        target_done.state,
        cadpad_core::JobState::Succeeded,
        "{:?}",
        target_done.diagnostics
    );
    let target_revision = target_done.resulting_revision.unwrap();
    let reply = core
        .import_native_step_bytes(
            &target.workspace_id,
            &target_revision,
            "part.step",
            step_bytes.clone(),
            "test",
        )
        .await
        .unwrap();
    assert!(
        reply["asset"].as_str().unwrap().starts_with("imports/"),
        "{reply}"
    );
    assert!(reply["asset_key"].as_str().is_some());
    assert_eq!(reply["feature"]["kind"], json!("step_import"));
    assert_eq!(
        reply["feature"]["params"]["asset"],
        reply["asset_key"]
    );
    let job_id = reply["job"]["id"].as_str().unwrap().to_string();
    let done = core
        .wait_job(
            &target.workspace_id,
            &job_id,
            std::time::Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(
        done.state,
        cadpad_core::JobState::Succeeded,
        "{:?}",
        done.diagnostics
    );
    let project = core.get_project(&target.workspace_id).await.unwrap();
    assert_eq!(project["model"]["parts"].as_array().unwrap().len(), 1);
    assert_eq!(project["model"]["parts"][0]["name"], json!("imported"));

    // A second import into a document that already has a part gets its own
    // new part; it is never appended to the existing part's features.
    let second = core
        .import_native_step_bytes(
            &target.workspace_id,
            done.resulting_revision.as_deref().unwrap(),
            "part.step",
            step_bytes,
            "test",
        )
        .await
        .unwrap();
    assert_eq!(second["feature"]["part"], json!("part:imported-2"), "{second}");
    assert_eq!(second["feature"]["id"], json!("feat:import"), "{second}");
    let second_job = second["job"]["id"].as_str().unwrap().to_string();
    let second_done = core
        .wait_job(
            &target.workspace_id,
            &second_job,
            std::time::Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(
        second_done.state,
        cadpad_core::JobState::Succeeded,
        "{:?}",
        second_done.diagnostics
    );
}

#[tokio::test]
async fn native_document_source_is_searchable_and_readable_without_python() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused-worker".into()),
    )
    .await
    .unwrap();
    let document =
        cadpad_core::native::Document::from_value(crate::native_document::plate()).unwrap();
    let path = temp.path().join("plate.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let opened = core.open_native(&path, "local-user").await.unwrap();
    let context = ToolContext {
        actor: "local-user".into(),
    };
    let read = core
        .dispatch(
            &context,
            "read_source",
            json!({
                "workspace_id": opened.workspace_id,
                "version": opened.draft.id,
                "path": "plate.cadpad"
            }),
        )
        .await
        .unwrap();
    let source = read["source"].as_str().unwrap();
    assert!(source.contains("cadpad.native/1"), "{source}");
    let hits = core
        .dispatch(
            &context,
            "search_source",
            json!({
                "workspace_id": opened.workspace_id,
                "version": opened.draft.id,
                "path": "plate.cadpad",
                "query": "feat:base"
            }),
        )
        .await
        .unwrap();
    assert_eq!(hits["matches"][0]["path"], "plate.cadpad");
    assert_eq!(hits["hash"], read["hash"]);
}

#[tokio::test]
async fn removed_python_only_tools_are_not_advertised_or_dispatchable() {
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::bundled("cadpad-native-worker".into());
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    let workspace = core.create_workspace("test").await.unwrap();
    let context = ToolContext {
        actor: "test".into(),
    };
    for name in ["update_source", "find_symbol", "apply_python_mesh_step"] {
        let error = core
            .dispatch(
                &context,
                name,
                json!({
                    "workspace_id": workspace,
                    "version": "rev",
                    "expected_base_revision": "rev",
                    "changes": {"model.py": "x"}
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "UNSUPPORTED_OPERATION", "{name}: {error}");
    }
    let catalog: Vec<String> = definitions().into_iter().map(|tool| tool.name).collect();
    for name in ["update_source", "find_symbol", "apply_python_mesh_step"] {
        assert!(!catalog.contains(&name.to_string()), "{name}");
    }
    for kept in ["read_source", "search_source"] {
        assert!(catalog.contains(&kept.to_string()), "{kept}");
    }
}
