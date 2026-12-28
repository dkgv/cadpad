//! Desktop-owned external sessions and viewport channels.
use cadpad_core::{Core, error_value, tools::Entity, views::ViewReply};
use cadpad_mcp::AppServer;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager, State, ipc::Channel};

fn error(error: cadpad_core::Error) -> Value {
    error_value(&error)
}
#[tauri::command]
pub async fn connect_view(
    core: State<'_, Core>,
    subscriptions: State<'_, crate::subscriptions::Subscriptions>,
    channel: Channel<Value>,
) -> Result<String, Value> {
    let (token, mut requests) = core.attach_view();
    subscriptions.spawn(channel.id(), async move {
        while let Some(request) = requests.recv().await {
            if channel.send(json!(request)).is_err() {
                break;
            }
        }
    });
    Ok(token)
}
#[tauri::command]
pub async fn complete_view(
    core: State<'_, Core>,
    token: String,
    request_id: String,
    reply: ViewReply,
) -> Result<(), Value> {
    core.complete_view(&token, &request_id, reply)
        .map_err(error)
}
#[tauri::command]
pub async fn set_selection(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    entities: Vec<Entity>,
) -> Result<(), Value> {
    core.set_selection(&workspace, &revision, entities)
        .await
        .map_err(error)
}
#[tauri::command]
pub async fn mcp_settings(app: AppHandle, server: State<'_, AppServer>) -> Result<Value, Value> {
    let executable = if cfg!(debug_assertions) {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/debug")
            .join(cadpad_core::platform::executable_name("cadpad-mcp"))
    } else {
        cadpad_core::runtime::PackagedRuntime::open(
            &app.path()
                .resource_dir()
                .map_err(|error| json!({"code":"APP_UNAVAILABLE","message":error.to_string()}))?,
        )
        .map_err(error)?
        .bridge
    };
    // Other programs read this path, so it must be in the ordinary form.
    let executable = cadpad_core::platform::plain_path(
        &executable.canonicalize().unwrap_or(executable),
    );
    let connection = cadpad_core::platform::plain_path(server.connection_file());
    Ok(
        json!({"config":{"mcpServers":{"cadpad":{"command":executable,"args":["--connection",connection,"--client-name","External agent"]}}},"sessions":server.sessions().await,"bridge_installed":executable.is_file()}),
    )
}
#[tauri::command]
pub async fn disconnect_external(
    server: State<'_, AppServer>,
    session_id: String,
) -> Result<Value, Value> {
    server
        .disconnect(&session_id)
        .await
        .map(|count| json!({"cancellation_requested_for_jobs":count}))
        .map_err(error)
}

#[tauri::command]
pub async fn connect_activity(
    core: State<'_, Core>,
    subscriptions: State<'_, crate::subscriptions::Subscriptions>,
    channel: Channel<Value>,
) -> Result<(), Value> {
    let mut events = core.subscribe_activity();
    subscriptions.spawn(channel.id(), async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if channel.send(json!(event)).is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if channel.send(json!({"kind":"refresh"})).is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn connect_motion(
    core: State<'_, Core>,
    subscriptions: State<'_, crate::subscriptions::Subscriptions>,
    channel: Channel<Value>,
) -> Result<(), Value> {
    let mut snapshots = core.subscribe_motion();
    subscriptions.spawn(channel.id(), async move {
        loop {
            match snapshots.recv().await {
                Ok(snapshot) => {
                    if channel.send(json!(snapshot)).is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if channel.send(json!({"kind":"refresh"})).is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn motion(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
) -> Result<Value, Value> {
    core.get_motion(&workspace, &revision)
        .await
        .map(|snapshot| json!(snapshot))
        .map_err(error)
}
/// Plan the movement behind a chat link again, for the canvas to play.
#[tauri::command]
pub async fn replay_motion(
    core: State<'_, Core>,
    workspace: String,
    id: String,
) -> Result<Value, Value> {
    core.replay_motion(&workspace, &id)
        .await
        .map(|plan| json!(plan))
        .map_err(error)
}
/// The movements the user can play on the open model.
#[tauri::command]
pub async fn list_motions(core: State<'_, Core>, workspace: String) -> Result<Value, Value> {
    core.list_motions(&workspace)
        .await
        .map(|list| json!(list))
        .map_err(error)
}
/// Take a saved movement off that list; links to it keep playing.
#[tauri::command]
pub async fn hide_motion(
    core: State<'_, Core>,
    workspace: String,
    id: String,
) -> Result<(), Value> {
    core.hide_motion(&workspace, &id).await.map_err(error)
}
/// The user's view of the requirement catalog: list, compile, save, library
/// (the commands agents have, run as the local user).
#[tauri::command]
pub async fn requirements(
    core: State<'_, Core>,
    request: cadpad_core::requirements::tool::Control,
) -> Result<Value, Value> {
    core.control_requirements("local-user", request)
        .await
        .map(|reply| json!(reply))
        .map_err(error)
}

/// Advisory pass over the currently saved draft and canonical print. It is
/// separate from the requirement evaluation lifecycle.
#[tauri::command]
pub async fn cross_check_requirement(
    core: State<'_, Core>,
    agent: State<'_, cadpad_agent::service::AgentService>,
    workspace: String,
    id: String,
    draft_hash: String,
    draft_hashes: cadpad_core::requirements::storage::StoredHashes,
) -> Result<Value, Value> {
    let reply = core
        .control_requirements(
            "local-user",
            cadpad_core::requirements::tool::Control {
                workspace_id: workspace,
                expected_catalog: None,
                command: cadpad_core::requirements::tool::Command::List,
            },
        )
        .await
        .map_err(error)?;
    if let Some(run) = reply.run.as_ref()
        && matches!(
            run["state"].as_str(),
            Some("queued" | "running" | "cancelling")
        )
    {
        return Ok(
            json!({"available":false,"reason":"evaluation_active","draft_hash":draft_hash,"draft_hashes":draft_hashes}),
        );
    }
    let Some(info) = reply.requirements.iter().find(|item| item.id == id) else {
        return Err(
            json!({"code":"STALE_ENTITY","message":"This saved requirement is no longer available. Refresh the review."}),
        );
    };
    if info.draft_hash != draft_hash || info.draft_hashes.as_ref() != Some(&draft_hashes) {
        return Err(
            json!({"code":"STALE_ENTITY","message":"The saved requirement changed. Refresh the review before asking for an advisory."}),
        );
    }
    let Some(canonical_print) = info.rendered.as_deref() else {
        return Ok(
            json!({"available":false,"reason":"no_canonical_print","draft_hash":draft_hash,"draft_hashes":draft_hashes}),
        );
    };
    match agent
        .prose_print_advisory(
            &info.text,
            canonical_print,
            &info.draft_hash,
            &serde_json::to_string(&draft_hashes).unwrap_or_default(),
        )
        .await
        .map_err(error)?
    {
        Some(report) => Ok(
            json!({"available":true,"draft_hash":draft_hash,"draft_hashes":draft_hashes,"warnings":report.warnings}),
        ),
        None => Ok(
            json!({"available":false,"reason":"provider_unavailable","draft_hash":draft_hash,"draft_hashes":draft_hashes}),
        ),
    }
}

/// User-only. Not an agent or MCP tool: nothing in `tools::dispatch` reaches it.
#[tauri::command]
pub async fn approve_requirement(
    core: State<'_, Core>,
    request: cadpad_core::requirements::storage::ApproveRequest,
) -> Result<Value, Value> {
    core.approve_requirement(request)
        .await
        .map(|reply| json!(reply))
        .map_err(error)
}

/// User-only project computational settings. This route is not registered as
/// an agent/MCP tool.
#[tauri::command]
pub async fn set_requirement_settings(
    core: State<'_, Core>,
    request: cadpad_core::requirements::storage::SettingsRequest,
) -> Result<Value, Value> {
    core.set_requirement_settings(request)
        .await
        .map(|reply| json!(reply))
        .map_err(error)
}

/// User-only removal of a requirement and its approved version.
#[tauri::command]
pub async fn delete_requirement(
    core: State<'_, Core>,
    request: cadpad_core::requirements::storage::DeleteRequest,
) -> Result<Value, Value> {
    core.delete_requirement(request)
        .await
        .map(|reply| json!(reply))
        .map_err(error)
}

/// User-only read/replay action. It returns a verified concrete state and
/// never changes the approved requirement or project revision.
#[tauri::command]
pub async fn requirement_replay(
    core: State<'_, Core>,
    workspace: String,
    request: cadpad_core::requirements::replay::ReplayRequest,
) -> Result<Value, Value> {
    core.replay_requirement_state(
        "local-user",
        &workspace,
        &request.requirement_id,
        &request.primitive_id,
        request.state,
    )
    .await
    .map(|reply| json!(reply))
    .map_err(error)
}

/// User-only: show a draft's planned states before approval. Measures and
/// stores nothing; not an agent or MCP tool.
#[tauri::command]
pub async fn requirement_draft_preview(
    core: State<'_, Core>,
    request: cadpad_core::requirements::replay::DraftPreviewRequest,
) -> Result<Value, Value> {
    core.preview_requirement_draft(request)
        .await
        .map(|reply| json!(reply))
        .map_err(error)
}

#[tauri::command]
pub async fn close_requirement_replay(
    core: State<'_, Core>,
    workspace: String,
) -> Result<Value, Value> {
    core.close_requirement_replay(&workspace)
        .await
        .map(|()| json!(true))
        .map_err(error)
}

#[tauri::command]
pub async fn clean_cache(core: State<'_, Core>) -> Result<Value, Value> {
    core.collect_cache()
        .await
        .map(|report| json!(report))
        .map_err(error)
}

#[tauri::command]
pub async fn repair_display(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
) -> Result<Value, Value> {
    core.repair_display(
        "local-user",
        cadpad_core::recovery::RepairDisplay {
            workspace_id: workspace,
            revision,
        },
    )
    .await
    .map(|job| json!(job))
    .map_err(error)
}
#[tauri::command]
pub async fn rebuild(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
) -> Result<Value, Value> {
    core.rebuild(&workspace, &revision, "local-user")
        .await
        .map(|job| json!(job))
        .map_err(error)
}

/// The user's choice of a placement among the engine's candidates. Only this
/// command passes `ChosenBy::User`; the agent's tool cannot.
#[tauri::command]
pub async fn place_model(
    core: State<'_, Core>,
    workspace: String,
    candidate_id: String,
    moving: cadpad_core::requirements::ir::ModelRef,
    fixed: cadpad_core::requirements::placed::candidates::FixedRef,
    ask: Option<cadpad_core::requirements::placed::candidates::PlacementAsk>,
    replace: Option<String>,
) -> Result<Value, Value> {
    core.place_model_replacing(
        "local-user",
        &workspace,
        candidate_id,
        moving,
        fixed,
        ask.unwrap_or_default(),
        cadpad_core::placements::ChosenBy::User,
        replace,
    )
    .await
    .map(|reply| json!(reply))
    .map_err(error)
}

/// The engine's face id for a face picked on the canvas, so a requirement's
/// face chip can carry it (`face:A=plane_3@…`) and the compiler needs no assistant to find it.
#[tauri::command]
pub async fn find_model_face(
    core: State<'_, Core>,
    workspace: String,
    entity: Entity,
    model: Option<cadpad_core::requirements::ir::ModelRef>,
) -> Result<Value, Value> {
    core.find_model_face(
        "local-user",
        cadpad_core::requirements::placed::faces::FindModelFaceArgs {
            workspace_id: workspace,
            entity,
            model,
        },
    )
    .await
    .map(|found| json!(found))
    .map_err(error)
}

#[tauri::command]
pub async fn suggest_placements(
    core: State<'_, Core>,
    workspace: String,
    moving: cadpad_core::requirements::ir::ModelRef,
    fixed: cadpad_core::requirements::placed::candidates::FixedRef,
    ask: Option<cadpad_core::requirements::placed::candidates::PlacementAsk>,
) -> Result<Value, Value> {
    core.suggest_placements(
        "local-user",
        &workspace,
        moving,
        fixed,
        ask.unwrap_or_default(),
    )
    .await
    .map(|reply| json!(reply))
    .map_err(error)
}

#[tauri::command]
pub fn search_placements(
    core: State<'_, Core>,
    subscriptions: State<'_, crate::subscriptions::Subscriptions>,
    workspace: String,
    moving: cadpad_core::requirements::ir::ModelRef,
    fixed: cadpad_core::requirements::placed::candidates::FixedRef,
    ask: cadpad_core::requirements::placed::candidates::PlacementAsk,
    replace: Option<String>,
    channel: Channel<Value>,
) {
    let core = core.inner().clone();
    subscriptions.spawn(channel.id(), async move {
        let progress_channel = channel.clone();
        let reply = core
            .search_placements(
                "local-user",
                &workspace,
                moving,
                fixed,
                ask,
                replace,
                move |message| {
                    let _ = progress_channel.send(json!({ "progress": message }));
                },
            )
            .await;
        let _ = channel.send(match reply {
            Ok(outcome) => json!({ "outcome": outcome }),
            Err(why) => json!({ "error": error(why) }),
        });
    });
}

#[tauri::command]
pub async fn list_placements(core: State<'_, Core>, workspace: String) -> Result<Value, Value> {
    core.list_placements(&workspace)
        .await
        .map(|reply| json!(reply))
        .map_err(error)
}

#[tauri::command]
pub async fn remove_placement(
    core: State<'_, Core>,
    workspace: String,
    instance: String,
) -> Result<Value, Value> {
    core.remove_placement("local-user", &workspace, instance)
        .await
        .map(|reply| json!(reply))
        .map_err(error)
}

/// Two or more model files drawn at the poses of one placement candidate.
#[tauri::command]
pub async fn placement_preview(
    core: State<'_, Core>,
    workspace: String,
    parts: Vec<cadpad_core::requirements::placed::candidates::PosedPart>,
    size: u32,
) -> Result<Value, Value> {
    core.placement_preview(&workspace, parts, size)
        .await
        .map_err(error)
}

/// The posed meshes of a placement candidate, for its 3D view.
#[tauri::command]
pub async fn placement_meshes(
    core: State<'_, Core>,
    workspace: String,
    parts: Vec<cadpad_core::requirements::placed::candidates::PosedPart>,
) -> Result<Value, Value> {
    core.placement_meshes(&workspace, parts)
        .await
        .map_err(error)
}

/// The user's choice of one placed copy for an ambiguous reference: the app
/// applies the offered edit to the saved draft, compiles and saves it. An
/// approved requirement keeps its approved version; the new draft needs review.
#[tauri::command]
pub async fn apply_requirement_fix(
    core: State<'_, Core>,
    workspace: String,
    requirement_id: String,
    edit: cadpad_core::requirements::IrEdit,
) -> Result<Value, Value> {
    core.apply_requirement_fix("local-user", &workspace, &requirement_id, edit)
        .await
        .map(|reply| json!(reply))
        .map_err(error)
}

/// The `choose_placement` payloads of a requirement whose claims between
/// separate models are not placed together, computed by the compile path.
#[tauri::command]
pub async fn placement_choices_for_requirement(
    core: State<'_, Core>,
    workspace: String,
    requirement_id: String,
) -> Result<Value, Value> {
    core.placement_choices_for_requirement("local-user", &workspace, &requirement_id)
        .await
        .map(|reply| json!(reply))
        .map_err(error)
}
