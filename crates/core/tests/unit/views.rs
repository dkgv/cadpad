use crate::{
    tools::{Entity, ToolContext},
    views::{Capture, ViewReply},
};
use serde_json::{Value, json};

fn capture(ws: &str, revision: &str) -> Capture {
    serde_json::from_value(json!({"workspace_id":ws,"revision":revision})).unwrap()
}
pub fn image(revision: &str) -> Value {
    json!({"image":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jA98AAAAASUVORK5CYII=","camera":{"position":[100,100,100],"target":[0,0,0],"quaternion":[0,0,0,1],"zoom":1,"orthographic":true},"revision":revision,"pose_version":0,"visible_part_ids":["plate"]})
}
#[tokio::test]
async fn selection_capture_and_dimension_requests_keep_explicit_revision_scope() {
    let temp = tempfile::tempdir().unwrap();
    let (core, ws, revision) = super::plate(temp.path()).await;
    core.set_selection(
        &ws,
        &revision,
        vec![Entity {
            revision: revision.clone(),
            instance_id: "plate".into(),
            entity_id: "face:0".into(),
        }],
    )
    .await
    .unwrap();
    let selected = core.get_selection(&ws).await.unwrap();
    assert_eq!(selected["entities"][0]["entity_id"], "face:0");
    assert_eq!(selected["parts"][0]["volume"], 6000.0);
    assert_eq!(
        core.capture_view("agent", capture(&ws, &revision))
            .await
            .unwrap_err()
            .code(),
        "APP_UNAVAILABLE"
    );
    let (token, mut requests) = core.attach_view();
    let task_core = core.clone();
    let ws_copy = ws.clone();
    let rev = revision.clone();
    let targets = json!([{"revision":revision,"instance_id":"plate","entity_id":"part:0"}]);
    let requested = targets.clone();
    let task =
        tokio::spawn(async move {
            task_core.dispatch(&ToolContext {actor:"agent".into()}, "capture_views",
            json!({"workspace_id":ws_copy,"revision":rev,"single":true,"entities":requested})).await
        });
    let request = requests.recv().await.unwrap();
    assert_eq!(request.arguments["entities"], targets);
    let mut rendered = image(&revision);
    rendered["highlighted_entities"] = targets.clone();
    core.complete_view(
        &token,
        &request.id,
        ViewReply {
            data: Some(rendered),
            error: None,
        },
    )
    .unwrap();
    let snapshot = task.await.unwrap().unwrap();
    assert_eq!(snapshot["numeric_context"][0]["volume"], 6000.0);
    assert_eq!(snapshot["tolerance_mm"], 1.0e-6);
    assert_eq!(snapshot["units"], "mm");
    assert_eq!(snapshot["revision"], revision);
    assert!(snapshot["numeric_context"][0]["feature_count"].is_u64());
    assert!(snapshot["numeric_context"][0].get("features").is_none());
    assert_eq!(snapshot["highlighted_entities"], targets);
    assert_eq!(
        core.get_selection(&ws).await.unwrap()["entities"],
        selected["entities"]
    );
    assert_eq!(snapshot["width"], 1);
    assert_eq!(snapshot["image"]["mime_type"], "image/png");
    let definition = crate::tools::definition("capture_views").unwrap();
    let native_schema =
        jsonschema::validator_for(definition.output_schema.as_ref().unwrap()).unwrap();
    let mcp_schema =
        jsonschema::validator_for(definition.mcp_output_schema.as_ref().unwrap()).unwrap();
    assert!(native_schema.is_valid(&snapshot));
    let mut metadata = snapshot.clone();
    metadata.as_object_mut().unwrap().remove("image");
    assert!(
        !native_schema.is_valid(&metadata),
        "native capture must include its image"
    );
    assert!(mcp_schema.is_valid(&metadata));
    let mut broken = snapshot.clone();
    broken["image"]["mime_type"] = json!("image/jpeg");
    assert!(!native_schema.is_valid(&broken));
    let mut broken = snapshot.clone();
    broken["camera"]["quaternion"] = json!([0, 0, 1]);
    assert!(!native_schema.is_valid(&broken));
    let mut broken = snapshot.clone();
    broken["poses"]["plate"]["position"] = json!([0, 0]);
    assert!(!native_schema.is_valid(&broken));
    let mut broken = metadata.clone();
    broken["width"] = json!(0);
    assert!(!mcp_schema.is_valid(&broken));
    let mut broken = metadata.clone();
    broken["height"] = json!(1201);
    assert!(!mcp_schema.is_valid(&broken));
    let mut broken = metadata.clone();
    broken["numeric_context"][0]["coordinate_space"] = json!("world");
    assert!(!mcp_schema.is_valid(&broken));
    let mut broken = metadata.clone();
    broken["numeric_context"] = json!(vec![metadata["numeric_context"][0].clone(); 129]);
    assert!(!mcp_schema.is_valid(&broken));
    assert_eq!(
        core.complete_view(
            "obsolete-window",
            &request.id,
            ViewReply {
                data: Some(json!({})),
                error: None
            }
        )
        .unwrap_err()
        .code(),
        "STALE_ENTITY"
    );
    let task_core = core.clone();
    let ws_copy = ws.clone();
    let task = tokio::spawn(async move {
        task_core
            .dispatch(
                &ToolContext {
                    actor: "agent".into(),
                },
                "set_dimensions",
                json!({"workspace_id":ws_copy,"visible":true,"scope":"all"}),
            )
            .await
    });
    let request = requests.recv().await.unwrap();
    assert_eq!(request.command, "dimensions");
    core.complete_view(
        &token,
        &request.id,
        ViewReply {
            data: Some(json!({"workspace_id":request.workspace_id,"revision":request.revision,"visible":true,"scope":"all"})),
            error: None,
        },
    )
    .unwrap();
    assert_eq!(task.await.unwrap().unwrap()["visible"], true);
    let task_core = core.clone();
    let ws_copy = ws.clone();
    let task = tokio::spawn(async move {
        task_core
            .dispatch(
                &ToolContext {
                    actor: "agent".into(),
                },
                "redraw_canvas",
                json!({"workspace_id":ws_copy}),
            )
            .await
    });
    let request = requests.recv().await.unwrap();
    assert_eq!(request.command, "redraw");
    assert_eq!(request.workspace_id, ws);
    core.complete_view(
        &token,
        &request.id,
        ViewReply {
            data: Some(json!({"workspace_id":request.workspace_id,"revision":request.revision})),
            error: None,
        },
    )
    .unwrap();
    let redrawn = task.await.unwrap().unwrap();
    assert_eq!(redrawn["workspace_id"], ws);
    assert_eq!(redrawn["revision"], revision);
    assert!(
        jsonschema::validator_for(
            crate::tools::definition("redraw_canvas")
                .unwrap()
                .output_schema
                .as_ref()
                .unwrap()
        )
        .unwrap()
        .is_valid(&redrawn)
    );
    let actor = ToolContext {
        actor: "agent".into(),
    };
    assert_eq!(
        core.dispatch(
            &actor,
            "open_model",
            json!({"workspace_id":ws,"entry":"parts/knob.py"})
        )
        .await
        .unwrap_err()
        .code(),
        "INVALID_REQUEST"
    );
    assert_eq!(
        core.dispatch(
            &actor,
            "open_model",
            json!({"workspace_id":ws,"entry":"parts/knob.py","builder":"$file"})
        )
        .await
        .unwrap_err()
        .code(),
        "INVALID_REQUEST"
    );
    let task_core = core.clone();
    let ws_copy = ws.clone();
    let task = tokio::spawn(async move {
        task_core
            .dispatch(
                &actor,
                "open_model",
                json!({"workspace_id":ws_copy,"entry":"parts/knob.stl"}),
            )
            .await
    });
    let request = requests.recv().await.unwrap();
    assert_eq!(request.command, "open_model");
    assert_eq!(request.arguments["entry"], "parts/knob.stl");
    assert_eq!(request.arguments["builder"], "$file");
    core.complete_view(
        &token,
        &request.id,
        ViewReply {
            data: Some(json!({"workspace_id":request.workspace_id,"entry":"parts/knob.stl","builder":"$file"})),
            error: None,
        },
    )
    .unwrap();
    let opened = task.await.unwrap().unwrap();
    assert_eq!(opened["entry"], "parts/knob.stl");
    assert!(
        jsonschema::validator_for(
            crate::tools::definition("open_model")
                .unwrap()
                .output_schema
                .as_ref()
                .unwrap()
        )
        .unwrap()
        .is_valid(&opened)
    );
    let mut oversized = capture(&ws, &revision);
    oversized.width = Some(10000);
    assert_eq!(
        core.capture_view("agent", oversized)
            .await
            .unwrap_err()
            .code(),
        "INVALID_PARAMETER"
    );
    assert!(
        core.set_selection(
            &ws,
            &revision,
            vec![Entity {
                revision: revision.clone(),
                instance_id: "plate".into(),
                entity_id: "face:999".into()
            }]
        )
        .await
        .is_err()
    );
}
#[tokio::test]
async fn stale_images_window_replacement_and_actor_cancellation_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let (core, ws, revision) = super::plate(temp.path()).await;
    let (token, mut requests) = core.attach_view();
    let task_core = core.clone();
    let ws_copy = ws.clone();
    let rev = revision.clone();
    let task = tokio::spawn(async move {
        task_core
            .capture_view("agent", capture(&ws_copy, &rev))
            .await
    });
    let request = requests.recv().await.unwrap();
    core.complete_view(
        &token,
        &request.id,
        ViewReply {
            data: Some(image("obsolete")),
            error: None,
        },
    )
    .unwrap();
    assert_eq!(task.await.unwrap().unwrap_err().code(), "STALE_ENTITY");
    let task_core = core.clone();
    let ws_copy = ws.clone();
    let rev = revision.clone();
    let task = tokio::spawn(async move {
        task_core
            .capture_view("agent", capture(&ws_copy, &rev))
            .await
    });
    let _ = requests.recv().await.unwrap();
    let (_, mut current) = core.attach_view();
    assert_eq!(task.await.unwrap().unwrap_err().code(), "APP_UNAVAILABLE");
    let task_core = core.clone();
    let ws_copy = ws.clone();
    let task = tokio::spawn(async move {
        task_core
            .capture_view("agent", capture(&ws_copy, &revision))
            .await
    });
    let _ = current.recv().await.unwrap();
    core.revoke_actor("agent").await;
    assert_eq!(task.await.unwrap().unwrap_err().code(), "CANCELLED");
    assert_eq!(
        core.dispatch(
            &ToolContext {
                actor: "agent".into()
            },
            "get_project",
            json!({"workspace_id":ws})
        )
        .await
        .unwrap_err()
        .code(),
        "CANCELLED"
    );
}

#[tokio::test]
async fn point_out_checks_geometry_and_returns_links_for_the_reply() {
    let temp = tempfile::tempdir().unwrap();
    let (core, ws, revision) = super::plate(temp.path()).await;
    let (token, mut requests) = core.attach_view();
    let actor = || ToolContext {
        actor: "agent".into(),
    };
    let entity = |id: &str| json!({"revision":revision,"instance_id":"plate","entity_id":id});
    let mark = |label: &str, id: &str| json!({"label":label,"entities":[entity(id)]});
    for (rev, marks, code) in [
        ("old", json!([]), "STALE_ENTITY"),
        (&*revision, json!([mark("top", "face:9999")]), "STALE_ENTITY"),
        (&*revision, json!([mark(" ", "face:0")]), "INVALID_PARAMETER"),
        (&*revision, json!([{"label":"top","entities":[]}]), "INVALID_PARAMETER"),
        (
            &*revision,
            json!([mark("top", "face:0"), mark("top", "face:1")]),
            "INVALID_PARAMETER",
        ),
    ] {
        let args = json!({"workspace_id":ws,"revision":rev,"marks":marks});
        let error = core.dispatch(&actor(), "point_out", args).await.unwrap_err();
        assert_eq!(error.code(), code);
    }
    let args = json!({"workspace_id":ws,"revision":revision,"view":"bottom",
        "marks":[{"label":"foot","entities":[entity("face:0"),entity("face:1")]},mark("plate","part:0")]});
    let task_core = core.clone();
    let task =
        tokio::spawn(async move { task_core.dispatch(&actor(), "point_out", args).await });
    let request = requests.recv().await.unwrap();
    assert_eq!(request.command, "point_out");
    assert_eq!(request.arguments["view"], "bottom");
    core.complete_view(
        &token,
        &request.id,
        ViewReply {
            data: Some(json!({"workspace_id":ws,"revision":revision,"missing":["plate"]})),
            error: None,
        },
    )
    .unwrap();
    let reply = task.await.unwrap().unwrap();
    assert_eq!(
        reply["marks"],
        json!([
            {"label":"foot","link":format!("cadpad:show/{revision}/1/plate=face:0,face:1"),"shown":true},
            {"label":"plate","link":format!("cadpad:show/{revision}/2/plate=part:0"),"shown":false},
        ])
    );
    let definition = crate::tools::definition("point_out").unwrap();
    let schema = jsonschema::validator_for(definition.output_schema.as_ref().unwrap()).unwrap();
    assert!(schema.is_valid(&reply));
}

#[tokio::test]
async fn project_catalog_and_open_export_dialog_resolve_owner_parts_and_validate() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("printer_project");
    std::fs::create_dir_all(dir.join("parts")).unwrap();

    // Standalone linked part with a declared material.
    let mut bracket = crate::native::project::starter("bracket");
    bracket.description = "Mounting bracket".into();
    bracket.materials.insert(
        "petg".into(),
        crate::native::doc::Material {
            density_kg_m3: 1270.0,
            description: None,
        },
    );
    bracket.parts[0].material = Some("petg".into());
    std::fs::write(dir.join("parts/bracket.cadpad"), bracket.to_bytes().unwrap()).unwrap();

    // Assembly linking bracket + adding a fastener occurrence + a hidden occurrence.
    let mut asm = crate::native::project::starter("assembly");
    asm.description = "Full printer head".into();
    asm.parts[0].name = "body".into();
    asm.occurrences[0].name = "body".into();
    asm.parts.push(crate::native::doc::Part {
        link: Some(crate::native::doc::PartLink {
            path: "parts/bracket.cadpad".into(),
            part: Some("part:body".into()),
            digest: None,
            revision: None,
        }),
        id: "part:bracket".into(),
        name: "bracket".into(),
        material: None,
        color: None,
        features: Vec::new(),
        references: Vec::new(),
        parameter_overrides: Default::default(),
    });
    asm.occurrences.push(crate::native::doc::Occurrence {
        placements: Default::default(),
        id: "occ:bracket".into(),
        name: "left_bracket".into(),
        part: "part:bracket".into(),
        parent: None,
        frame: None,
        pattern: None,
        mirror: None,
        position: vec![json!(0.0), json!(0.0), json!(0.0)],
        rotation: vec![json!(0.0), json!(0.0), json!(0.0)],
        visible: true,
        color: None,
        fastener: None,
    });
    asm.occurrences.push(crate::native::doc::Occurrence {
        placements: Default::default(),
        id: "occ:bolt".into(),
        name: "m3_bolt".into(),
        part: "part:body".into(),
        parent: None,
        frame: None,
        pattern: None,
        mirror: None,
        position: vec![json!(0.0), json!(0.0), json!(0.0)],
        rotation: vec![json!(0.0), json!(0.0), json!(0.0)],
        visible: true,
        color: None,
        fastener: Some(crate::geometry::FastenerMetadata {
            kind: "socket_head_cap_screw".into(),
            size: "M3".into(),
            length: Some(12.0),
            mates: None,
        }),
    });
    asm.occurrences.push(crate::native::doc::Occurrence {
        placements: Default::default(),
        id: "occ:hidden".into(),
        name: "hidden_jig".into(),
        part: "part:body".into(),
        parent: None,
        frame: None,
        pattern: None,
        mirror: None,
        position: vec![json!(0.0), json!(0.0), json!(0.0)],
        rotation: vec![json!(0.0), json!(0.0), json!(0.0)],
        visible: false,
        color: None,
        fastener: None,
    });
    std::fs::write(dir.join("assembly.cadpad"), asm.to_bytes().unwrap()).unwrap();
    // Minimal binary STL (1 triangle).
    let mut stl = vec![0u8; 84 + 50];
    stl[80..84].copy_from_slice(&1u32.to_le_bytes());
    std::fs::write(dir.join("parts/knob.stl"), stl).unwrap();

    let core = crate::Core::open(
        temp.path().join("app"),
        crate::worker::WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    crate::portable::initialize_folder(&dir, "assembly.cadpad").unwrap();
    let opened = core.open_project(dir, "local-user").await.unwrap();
    let ws = opened.workspace_id;
    let actor = ToolContext {
        actor: "agent".into(),
    };

    // Open a model view for parts/bracket.cadpad to verify model_parent resolution.
    let (model_ws, _) = core
        .open_project_model(
            &ws,
            &opened.base_revision,
            "parts/bracket.cadpad",
            "$native",
            "local-user",
        )
        .await
        .unwrap();

    // Default get_project omits the opt-in catalog section.
    let default_project = core
        .dispatch(&actor, "get_project", json!({"workspace_id": model_ws}))
        .await
        .unwrap();
    assert!(
        default_project.get("catalog").is_none(),
        "default get_project must omit opt-in catalog"
    );

    let listed = core
        .dispatch(
            &actor,
            "get_project",
            json!({"workspace_id": model_ws, "sections": ["catalog"]}),
        )
        .await
        .unwrap();
    assert_eq!(listed["workspace_id"], model_ws);
    let project_schema = jsonschema::validator_for(
        crate::tools::definition("get_project")
            .unwrap()
            .output_schema
            .as_ref()
            .unwrap(),
    )
    .unwrap();
    assert!(project_schema.is_valid(&listed), "{listed}");
    let models = listed["catalog"].as_array().unwrap();
    let asm_entry = models
        .iter()
        .find(|m| m["entry"] == "assembly.cadpad" && m["builder"] == "$native")
        .unwrap();
    let parts = asm_entry["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 3, "hidden occurrence must be excluded: {parts:?}");
    let bracket_part = parts.iter().find(|p| p["instance_id"] == "left_bracket").unwrap();
    assert_eq!(bracket_part["source_entry"], "parts/bracket.cadpad");
    assert_eq!(bracket_part["material"], "petg");
    let bolt_part = parts.iter().find(|p| p["instance_id"] == "m3_bolt").unwrap();
    assert_eq!(bolt_part["fastener"], true);
    assert!(models.iter().any(|m| m["entry"] == "parts/knob.stl" && m["builder"] == "$file"));

    // Validation errors on open_export_dialog.
    for bad in [
        json!({"workspace_id": ws, "items": []}),
        json!({"workspace_id": ws, "items": [{"entry": "parts/missing.stl"}]}),
        json!({"workspace_id": ws, "items": [{"entry": "parts/knob.stl"}, {"entry": "parts/knob.stl"}]}),
        json!({"workspace_id": ws, "items": [{"entry": "assembly.cadpad", "parts": ["does_not_exist"]}]}),
    ] {
        let error = core
            .dispatch(&actor, "open_export_dialog", bad.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "INVALID_REQUEST", "{bad}");
    }

    // Valid open_export_dialog from the model-view workspace routes to the project workspace.
    let (token, mut requests) = core.attach_view();
    let task_core = core.clone();
    let model_ws_copy = model_ws.clone();
    let task = tokio::spawn(async move {
        task_core
            .dispatch(
                &ToolContext {
                    actor: "agent".into(),
                },
                "open_export_dialog",
                json!({
                    "workspace_id": model_ws_copy,
                    "format": "3MF",
                    "items": [
                        {"entry": "assembly.cadpad", "parts": ["body", "left_bracket", "left_bracket"]},
                        {"entry": "parts/knob.stl"}
                    ]
                }),
            )
            .await
    });
    let request = requests.recv().await.unwrap();
    assert_eq!(request.command, "open_export_dialog");
    assert_eq!(request.workspace_id, ws);
    assert_eq!(request.arguments["format"], "3MF");
    assert_eq!(
        request.arguments["items"],
        json!([
            {"entry": "assembly.cadpad", "builder": "$native", "parts": ["body", "left_bracket"]},
            {"entry": "parts/knob.stl", "builder": "$file"}
        ])
    );
    core.complete_view(
        &token,
        &request.id,
        ViewReply {
            data: Some(json!({
                "workspace_id": ws,
                "format": "3MF",
                "items": [
                    {"entry": "assembly.cadpad", "builder": "$native", "parts": ["body", "left_bracket"]},
                    {"entry": "parts/knob.stl", "builder": "$file"}
                ]
            })),
            error: None,
        },
    )
    .unwrap();
    let reply = task.await.unwrap().unwrap();
    assert_eq!(reply["format"], "3MF");
    let export_schema = jsonschema::validator_for(
        crate::tools::definition("open_export_dialog")
            .unwrap()
            .output_schema
            .as_ref()
            .unwrap(),
    )
    .unwrap();
    assert!(export_schema.is_valid(&reply), "{reply}");
}
/// Every other tool takes the model's own workspace, so `open_model` must too.
#[tokio::test]
async fn a_models_own_workspace_opens_it_in_its_project() {
    let temp = tempfile::tempdir().unwrap();
    let (core, model, _) = super::plate(temp.path()).await;
    let project = core.create_workspace("test").await.unwrap();
    core.workspaces
        .lock()
        .await
        .get_mut(&model)
        .unwrap()
        .stored
        .model_parent = Some(project.clone());
    let (token, mut requests) = core.attach_view();
    let task = {
        let (core, model) = (core.clone(), model.clone());
        tokio::spawn(async move {
            let actor = ToolContext {
                actor: "agent".into(),
            };
            let args = json!({"workspace_id":model,"entry":"clamps/clamp.cadpad"});
            core.dispatch(&actor, "open_model", args).await
        })
    };
    let request = requests.recv().await.unwrap();
    assert_eq!(request.workspace_id, project);
    let shown = json!({"workspace_id":project,"entry":"clamps/clamp.cadpad","builder":"$native"});
    let reply = ViewReply {
        data: Some(shown),
        error: None,
    };
    core.complete_view(&token, &request.id, reply).unwrap();
    assert_eq!(task.await.unwrap().unwrap()["workspace_id"], model);
}
