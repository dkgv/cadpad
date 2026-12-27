use cadpad_agent::cloud::CloudService;
use cadpad_agent::service::AgentService;
use crate::files::{
    ImportKind, decode_base64, import_generated, native_project_entry, pick_generated_geometry,
};
use cadpad_core::{Core, Error, error_value};
use serde_json::{Value, json};
use tauri::{State, ipc::Channel};
use tokio::sync::watch;

fn error(error: Error) -> Value {
    error_value(&error)
}

/// Lets the Cadpad Cloud panel stop an in-flight image→CAD generation.
#[derive(Default)]
pub struct ActiveCloudGeneration(std::sync::Mutex<Option<watch::Sender<bool>>>);

struct CloudGenerationGuard<'a>(&'a ActiveCloudGeneration);

impl Drop for CloudGenerationGuard<'_> {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap() = None;
    }
}

fn begin_cloud_generation(
    cancel: &ActiveCloudGeneration,
) -> (watch::Receiver<bool>, CloudGenerationGuard<'_>) {
    let (sender, receive) = watch::channel(false);
    *cancel.0.lock().unwrap() = Some(sender);
    (receive, CloudGenerationGuard(cancel))
}

#[tauri::command]
pub fn cloud_cancel_generate(cancel: State<'_, ActiveCloudGeneration>) -> bool {
    cancel
        .0
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|sender| sender.send(true).is_ok())
}
#[tauri::command]
pub async fn agent_settings(agent: State<'_, AgentService>) -> Result<Value, Value> {
    agent.settings().await.map_err(error)
}
#[tauri::command]
pub async fn set_agent_turn_timeout(
    agent: State<'_, AgentService>,
    minutes: u16,
) -> Result<(), Value> {
    agent.set_turn_timeout(minutes).await.map_err(error)
}
#[tauri::command]
pub async fn set_agent_max_reply_tokens(
    agent: State<'_, AgentService>,
    tokens: u32,
) -> Result<(), Value> {
    agent.set_max_reply_tokens(tokens).await.map_err(error)
}
#[tauri::command]
pub async fn agent_models(
    agent: State<'_, AgentService>,
    backend: Option<String>,
) -> Result<Value, Value> {
    agent
        .models(backend.unwrap_or_default())
        .await
        .map_err(error)
}
#[tauri::command]
pub async fn configure_agent(
    agent: State<'_, AgentService>,
    backend: Option<String>,
    model: String,
    api_key: Option<String>,
) -> Result<Value, Value> {
    agent
        .configure(
            backend.unwrap_or_else(|| "anthropic_api".into()),
            model,
            api_key,
        )
        .await
        .map_err(error)
}
#[tauri::command]
pub async fn forget_agent_key(agent: State<'_, AgentService>) -> Result<(), Value> {
    agent.forget_key().await.map_err(error)
}
#[tauri::command]
pub async fn agent_start(
    agent: State<'_, AgentService>,
    workspace: String,
    prompt: String,
    references: Option<Vec<cadpad_agent::references::AttachedReference>>,
    image: Option<String>,
    images: Option<Vec<String>>,
    folders: Option<Vec<String>>,
    chat_id: Option<String>,
    model_workspace: Option<String>,
    display: Option<String>,
    origin: Option<cadpad_agent::service::ChatOrigin>,
    requirement_edit_id: Option<String>,
    mode: Option<cadpad_agent::plan::TurnMode>,
) -> Result<Value, Value> {
    agent
        .start_in_mode(
            workspace,
            prompt,
            cadpad_agent::references::Attachments {
                references: references.unwrap_or_default(),
                image,
                images: images.unwrap_or_default(),
                folders: folders.unwrap_or_default(),
                display,
                origin: origin.unwrap_or_default(),
                requirement_edit_id,
            },
            chat_id,
            model_workspace,
            mode.unwrap_or_default(),
        )
        .await
        .map(|turn| json!(turn))
        .map_err(error)
}
#[tauri::command]
pub async fn agent_stop(agent: State<'_, AgentService>, turn_id: String) -> Result<Value, Value> {
    agent
        .stop(&turn_id)
        .await
        .map(|turn| json!(turn))
        .map_err(error)
}
/// Run, retry, skip a step of, discard or stop the plan in a chat. Not an
/// agent tool: only the user approves a plan.
#[tauri::command]
pub async fn agent_plan_action(
    agent: State<'_, AgentService>,
    workspace: String,
    chat_id: String,
    plan_id: String,
    version: u32,
    action: cadpad_agent::service::PlanAction,
    model_workspace: Option<String>,
) -> Result<Value, Value> {
    agent
        .plan_action(
            &workspace,
            &chat_id,
            &plan_id,
            version,
            action,
            model_workspace.as_deref(),
        )
        .await
        .map_err(error)
}
#[tauri::command]
pub async fn agent_edit_plan(
    agent: State<'_, AgentService>,
    workspace: String,
    chat_id: String,
    plan_id: String,
    version: u32,
    draft: cadpad_agent::plan::PlanDraft,
) -> Result<Value, Value> {
    agent
        .edit_plan(&workspace, &chat_id, &plan_id, version, draft)
        .await
        .map_err(error)
}
#[tauri::command]
pub async fn agent_undo_plan_step(
    agent: State<'_, AgentService>,
    workspace: String,
    chat_id: String,
    plan_id: String,
    step_id: String,
) -> Result<Value, Value> {
    agent
        .undo_plan_step(&workspace, &chat_id, &plan_id, &step_id)
        .await
        .map_err(error)
}
#[tauri::command]
pub async fn agent_turn(agent: State<'_, AgentService>, turn_id: String) -> Result<Value, Value> {
    agent.turn(&turn_id).map(|turn| json!(turn)).map_err(error)
}
#[tauri::command]
pub async fn agent_conversation(
    agent: State<'_, AgentService>,
    workspace: String,
    chat_id: Option<String>,
) -> Result<Value, Value> {
    agent
        .conversation(&workspace, chat_id.as_deref())
        .map_err(error)
}
#[tauri::command]
pub async fn agent_search_chats(
    agent: State<'_, AgentService>,
    workspace: String,
    query: String,
) -> Result<Value, Value> {
    agent.search_chats(&workspace, &query).map_err(error)
}
#[tauri::command]
pub async fn agent_chat(
    agent: State<'_, AgentService>,
    workspace: String,
    action: String,
    chat_id: Option<String>,
) -> Result<Value, Value> {
    agent
        .change_chat(&workspace, &action, chat_id.as_deref())
        .await
        .map_err(error)
}
#[tauri::command]
pub async fn agent_revert_chat(
    agent: State<'_, AgentService>,
    workspace: String,
    chat_id: String,
    index: usize,
) -> Result<(), Value> {
    agent
        .revert_chat(&workspace, &chat_id, index)
        .await
        .map_err(error)
}
#[tauri::command]
pub async fn agent_restore_chat(
    agent: State<'_, AgentService>,
    workspace: String,
    chat_id: String,
    index: usize,
    model: String,
    revision: String,
    target: Option<String>,
) -> Result<(), Value> {
    agent
        .restore_chat(
            &workspace,
            &chat_id,
            index,
            &model,
            &revision,
            target.as_deref(),
        )
        .await
        .map_err(error)
}
#[tauri::command]
pub async fn agent_rate_message(
    agent: State<'_, AgentService>,
    cloud: State<'_, CloudService>,
    workspace: String,
    chat_id: String,
    index: usize,
    rating: i8,
) -> Result<Value, Value> {
    agent
        .rate_message(&workspace, &chat_id, index, rating, cloud.inner())
        .await
        .map_err(error)
}
#[tauri::command]
pub async fn connect_agent(
    agent: State<'_, AgentService>,
    subscriptions: State<'_, crate::subscriptions::Subscriptions>,
    channel: Channel<Value>,
) -> Result<(), Value> {
    let mut events = agent.subscribe();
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
pub async fn cloud_settings(cloud: State<'_, CloudService>) -> Result<Value, Value> {
    cloud.settings().await.map_err(error)
}

#[tauri::command]
pub async fn cloud_account(cloud: State<'_, CloudService>) -> Result<Value, Value> {
    cloud.account().await.map_err(error)
}

#[tauri::command]
pub async fn cloud_devices(cloud: State<'_, CloudService>) -> Result<Value, Value> {
    cloud.devices().await.map_err(error)
}

#[tauri::command]
pub async fn cloud_revoke_device(
    cloud: State<'_, CloudService>,
    id: String,
) -> Result<(), Value> {
    cloud.revoke_device(&id).await.map_err(error)
}

#[tauri::command]
pub async fn cloud_history(cloud: State<'_, CloudService>) -> Result<Value, Value> {
    cloud.image_history().await.map_err(error)
}

#[tauri::command]
pub async fn cloud_job(
    cloud: State<'_, CloudService>,
    job_id: String,
) -> Result<Value, Value> {
    cloud.image_job(&job_id).await.map_err(error)
}

/// Send the user's pick (or `ranking: []` for "none fit") for one generation.
#[tauri::command]
pub async fn cloud_rate_generation(
    cloud: State<'_, CloudService>,
    job_id: String,
    ranking: Vec<String>,
    presented_order: Vec<String>,
    preview_failures: Option<Vec<String>>,
    unavailable_options: Option<Vec<String>>,
    comment: Option<String>,
    none_fit: Option<bool>,
) -> Result<(), Value> {
    cloud
        .rate_image_job_detailed(
            &job_id,
            ranking,
            presented_order,
            preview_failures.unwrap_or_default(),
            unavailable_options.unwrap_or_default(),
            comment,
            none_fit.unwrap_or(false),
        )
        .await
        .map(|_| ())
        .map_err(error)
}

#[tauri::command]
pub async fn forget_cloud_key(cloud: State<'_, CloudService>) -> Result<(), Value> {
    cloud.forget_key().await.map_err(error)
}

#[tauri::command]
pub async fn cloud_sign_in(cloud: State<'_, CloudService>) -> Result<Value, Value> {
    cloud.sign_in_with_browser().await.map_err(error)
}

/// Run image→CAD against the backend and return the raw generation (does not mutate the project).
#[tauri::command]
pub async fn cloud_generate(
    cloud: State<'_, CloudService>,
    cancel: State<'_, ActiveCloudGeneration>,
    image_base64: String,
    mime_type: Option<String>,
    prompt: Option<String>,
    filename: Option<String>,
) -> Result<Value, Value> {
    let generated = {
        let (receive, _guard) = begin_cloud_generation(&*cancel);
        let image = decode_base64(&image_base64).map_err(error)?;
        cloud
            .generate_from_image_cancellable(
                image,
                mime_type.unwrap_or_else(|| "image/png".into()),
                prompt,
                filename,
                receive,
            )
            .await
            .map_err(error)?
    };
    Ok(generated.unwrap_or_else(|| json!({"cancelled": true})))
}

/// Wait for the build job inside an import/edit reply and fail unless it succeeded.
async fn settle_job(core: &Core, workspace: &str, job: &Value) -> Result<Value, Value> {
    let id = job
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| error(Error::domain("BUILD_FAILED", "The import did not start a build")))?;
    let done = core
        .wait_job(workspace, id, std::time::Duration::from_secs(180), "local-user")
        .await
        .map_err(error)?;
    if done.state != cadpad_core::JobState::Succeeded {
        let message = done.diagnostics["message"]
            .as_str()
            .unwrap_or("The generated geometry did not build")
            .to_string();
        return Err(error(Error::domain("BUILD_FAILED", message)));
    }
    serde_json::to_value(&done)
        .map_err(|failure| error(Error::domain("BUILD_FAILED", failure.to_string())))
}

/// Import one generation variant into `workspace` as its own part and wait for the build.
/// `expect_entry` guards against importing into any model other than the one just created;
/// `replace_starter` drops the untouched starter box of a freshly created model afterwards.
async fn stage_variant(
    core: &Core,
    workspace: &str,
    variant: &Value,
    label: &str,
    expect_entry: Option<&str>,
    replace_starter: bool,
) -> Result<(), Value> {
    let before = core.get_project(workspace).await.map_err(error)?;
    if let Some(expected) = expect_entry
        && native_project_entry(&before) != Some(expected)
    {
        return Err(error(Error::domain(
            "INVALID_REQUEST",
            "The new model is not open yet, so the generated geometry was not imported",
        )));
    }
    let starter = replace_starter
        && before
            .pointer("/model/parts")
            .and_then(Value::as_array)
            .is_some_and(|parts| parts.len() == 1 && parts[0]["name"] == "body");
    let imported = import_generated(core, workspace, variant, label).await?;
    let job = imported.get("job").cloned().unwrap_or(imported);
    settle_job(core, workspace, &job).await?;
    if starter {
        // Best effort: a leftover starter box is harmless, a failed cleanup must not lose the import.
        let revision = core
            .get_project(workspace)
            .await
            .ok()
            .and_then(|project| project["revision"].as_str().map(str::to_owned));
        if let Some(revision) = revision
            && let Ok((_, _, Some(job))) = core
                .edit_native(
                    workspace,
                    &revision,
                    None,
                    cadpad_core::native::Edit::RemovePart { part: "part:body".into() },
                    true,
                    "cloud-generate",
                )
                .await
        {
            let job = serde_json::to_value(&job).unwrap_or(Value::Null);
            let _ = settle_job(core, workspace, &job).await;
        }
    }
    Ok(())
}

/// The generated variants in the backend's stable presented order (or ranked
/// order for older jobs without `presented_order`).
fn generation_variants(generation: &Value) -> Vec<Value> {
    let mut winner = generation.clone();
    let alternates = winner
        .as_object_mut()
        .and_then(|map| map.remove("alternates"));
    let mut variants = vec![winner];
    if let Some(Value::Array(alternates)) = alternates {
        variants.extend(alternates);
    }
    variants.truncate(3);
    for (index, variant) in variants.iter_mut().enumerate() {
        if variant.get("option_id").and_then(Value::as_str).is_none() {
            if let Some(map) = variant.as_object_mut() {
                map.insert("option_id".into(), json!(format!("opt_{index}")));
            }
        }
    }
    let presented: Vec<String> = generation
        .get("presented_order")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if presented.is_empty() {
        return variants;
    }
    let mut ordered = Vec::with_capacity(variants.len());
    for option_id in presented {
        if let Some(index) = variants.iter().position(|variant| {
            variant.get("option_id").and_then(Value::as_str) == Some(option_id.as_str())
        }) {
            ordered.push(variants.remove(index));
        }
    }
    ordered.extend(variants);
    ordered
}

fn variant_option_id(variant: &Value, index: usize) -> String {
    variant
        .get("option_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("opt_{index}"))
}

/// Stage every variant of a generation in its own hidden native scratch workspace,
/// in parallel, so the choice dialog can preview each one. A variant that fails to
/// import or build carries an `error` and no `workspace`; the others stay usable.
#[tauri::command]
pub async fn cloud_prepare_variants(
    core: State<'_, Core>,
    generation: Value,
    name: Option<String>,
) -> Result<Value, Value> {
    let title = name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Generated model".into());
    let short: String = generation
        .get("job_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(8)
        .collect();
    let core = core.inner().clone();
    let mut staged = Vec::new();
    for (index, variant) in generation_variants(&generation).into_iter().enumerate() {
        let meta = json!({
            "option_id": variant_option_id(&variant, index),
            "label": format!("Option {}", index + 1),
        });
        let label = format!("{short}-{}", index + 1);
        let core = core.clone();
        let title = title.clone();
        let handle = tauri::async_runtime::spawn(async move {
            // A mesh cannot live in a native model, so it is staged as its own STL model.
            let (_, kind, bytes) = pick_generated_geometry(&variant, &label)?;
            if kind == ImportKind::Stl {
                let workspace = core
                    .create_mesh_workspace("local-user", &title, bytes)
                    .await
                    .map_err(error)?;
                return Ok((workspace, true));
            }
            let workspace = core
                .create_native_workspace("local-user", &title)
                .await
                .map_err(error)?;
            match stage_variant(&core, &workspace, &variant, &label, None, true).await {
                Ok(()) => Ok((workspace, false)),
                Err(failure) => {
                    let _ = core.forget_workspace(&workspace).await;
                    Err(failure)
                }
            }
        });
        staged.push((meta, handle));
    }
    let mut prepared = Vec::new();
    for (mut meta, handle) in staged {
        match handle.await {
            Ok(Ok((workspace, mesh))) => {
                meta["workspace"] = json!(workspace);
                if mesh {
                    meta["mesh_entry"] = json!(cadpad_core::project_entry::UNTITLED_MESH_ENTRY);
                }
            }
            Ok(Err(failure)) => {
                meta["error"] = failure
                    .get("message")
                    .cloned()
                    .unwrap_or_else(|| json!("Couldn't import this option"));
            }
            Err(_) => meta["error"] = json!("Couldn't import this option"),
        }
        prepared.push(meta);
    }
    Ok(Value::Array(prepared))
}

/// Save a chosen mesh variant as a new STL file in the project. Fails if `path` is taken.
#[tauri::command]
pub async fn cloud_create_mesh_model(
    core: State<'_, Core>,
    workspace: String,
    path: String,
    variant: Value,
) -> Result<Value, Value> {
    let (_, kind, bytes) = pick_generated_geometry(&variant, "")?;
    if kind != ImportKind::Stl {
        return Err(error(Error::domain(
            "INVALID_REQUEST",
            "This option is not a mesh",
        )));
    }
    core.create_mesh_model(workspace, path, bytes)
        .await
        .map(|path| json!({ "path": path }))
        .map_err(error)
}

/// Import the chosen variant into a project model that was just created, as its own part.
/// Refuses unless `workspace` is exactly the model at `entry`.
#[tauri::command]
pub async fn cloud_import_variant(
    core: State<'_, Core>,
    workspace: String,
    entry: String,
    variant: Value,
    label: Option<String>,
) -> Result<(), Value> {
    let label = label.unwrap_or_default();
    stage_variant(&core, &workspace, &variant, &label, Some(&entry), true).await
}
