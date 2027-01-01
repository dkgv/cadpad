#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod agents;
mod builtin;
#[cfg(test)]
mod frontend_assets;
mod menus;
use builtin::{
    agent_chat, agent_conversation, agent_edit_plan, agent_models, agent_plan_action,
    agent_undo_plan_step, agent_rate_message, agent_restore_chat, agent_search_chats,
    agent_revert_chat, agent_settings, agent_start, agent_stop, agent_turn, cloud_account,
    cloud_cancel_generate, cloud_create_mesh_model, cloud_devices, cloud_generate, cloud_history, cloud_import_variant, cloud_job,
    cloud_prepare_variants, cloud_rate_generation, cloud_revoke_device, cloud_settings,
    cloud_sign_in,
    configure_agent, connect_agent, forget_agent_key, forget_cloud_key, set_agent_max_reply_tokens,
    set_agent_turn_timeout,
};
mod files;
#[cfg(not(target_os = "macos"))]
mod launch;
mod hub;
mod git_status;
mod project_watch;
mod subscriptions;
mod updates;
use agents::{
    approve_requirement, clean_cache, close_requirement_replay, complete_view, connect_activity,
    connect_motion, connect_view, cross_check_requirement, delete_requirement, disconnect_external,
    mcp_settings, motion, rebuild, repair_display, requirement_draft_preview, requirement_replay,
    requirements, set_requirement_settings, set_selection,
};
use cadpad_core::{Core, error_value, worker::WorkerConfig};
use files::{
    cancel_export, check_external, export, export_cadpack, export_files, forget_workspace,
    forget_workspaces, import_model, import_step, import_stl, inspect_cadpack, new_scratchpad,
    open_project, reload_project, save_project, switch_project, unpack_cadpack, workspaces,
};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager, State};
use tokio::sync::watch;

struct Startup(watch::Receiver<Option<Result<(), String>>>);

impl Startup {
    async fn wait(&self) -> Result<(), Value> {
        let mut status = self.0.clone();
        status
            .wait_for(Option::is_some)
            .await
            .map_err(|_| {
                error(cadpad_core::Error::domain(
                    "APP_UNAVAILABLE",
                    "Cadpad startup ended unexpectedly",
                ))
            })?
            .as_ref()
            .expect("startup result is ready")
            .clone()
            .map_err(|message| error(cadpad_core::Error::domain("APP_UNAVAILABLE", message)))
    }
}

fn error(error: cadpad_core::Error) -> Value {
    error_value(&error)
}
#[tauri::command]
async fn initialize(app: AppHandle, startup: State<'_, Startup>) -> Result<Value, Value> {
    startup.wait().await?;
    let core = app.state::<Core>();
    let mut workspaces = core.list_workspaces().await;
    workspaces.sort();
    let focused = core.focused_workspace().await;
    let mut workspace = match focused.as_ref().or_else(|| workspaces.first()) {
        Some(id) => id.clone(),
        None => core
            .create_native_workspace("local-user", "Untitled")
            .await
            .map_err(error)?,
    };
    // Model tabs keep their own focused workspace id; boot always remounts the project root
    // so dock restore can reattach modelEntry tabs and Explorer selection.
    if let Some(parent) = core.model_parent(&workspace).await {
        workspace = parent;
    }
    core.focus_workspace(&workspace).await.map_err(error)?;
    files::project_with_imports(&core, &workspace).await
}
#[tauri::command]
fn retain_workspace_memory(core: State<'_, Core>, workspaces: Vec<String>) {
    core.retain_workspace_memory(workspaces);
}
#[tauri::command]
async fn project(core: State<'_, Core>, workspace: String) -> Result<Value, Value> {
    files::project_with_imports(&core, &workspace).await
}
#[tauri::command]
async fn read_source(
    core: State<'_, Core>,
    workspace: String,
    version: String,
    path: String,
) -> Result<Value, Value> {
    core.read_source(&workspace, &version, &path)
        .await
        .map_err(error)
}
#[tauri::command]
async fn add_joint(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    joint: cadpad_core::kinematics::Joint,
) -> Result<Value, Value> {
    core.add_joint(&workspace, &revision, joint, "local-user")
        .await
        .map(|job| json!(job))
        .map_err(error)
}
#[tauri::command]
async fn job(core: State<'_, Core>, workspace: String, job_id: String) -> Result<Value, Value> {
    core.get_job(&workspace, &job_id)
        .await
        .map(|j| json!(j))
        .map_err(error)
}
#[tauri::command]
async fn stop(core: State<'_, Core>, workspace: String, job_id: String) -> Result<Value, Value> {
    core.cancel_job(&workspace, &job_id)
        .await
        .map(|j| json!(j))
        .map_err(error)
}
/// Running geometry workers and builds for the status bar's process panel.
#[tauri::command]
async fn processes(core: State<'_, Core>) -> Result<Value, Value> {
    Ok(json!(core.processes().await))
}
#[tauri::command]
async fn restart_worker(core: State<'_, Core>, worker: String) -> Result<(), Value> {
    core.restart_worker(&worker).await.map_err(error)
}
#[tauri::command]
async fn model_history(core: State<'_, Core>, workspace: String) -> Result<Value, Value> {
    core.model_history(&workspace).await.map_err(error)
}
#[tauri::command]
async fn model_timeline(
    core: State<'_, Core>,
    workspace: String,
    entry: String,
    builder: String,
) -> Result<Value, Value> {
    core.model_timeline(&workspace, &entry, &builder)
        .await
        .map_err(error)
}
#[tauri::command]
async fn open_model_version(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    rebuild: bool,
) -> Result<Value, Value> {
    core.open_model_version(&workspace, &revision, rebuild, "local-user")
        .await
        .map(|version| json!(version))
        .map_err(error)
}
/// The current model without one assistant turn's changes, for reviewing them.
#[tauri::command]
async fn open_model_without(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    actor: String,
) -> Result<Value, Value> {
    core.open_model_without(&workspace, &revision, &actor)
        .await
        .map(|version| json!(version))
        .map_err(error)
}
#[tauri::command]
async fn model_version_artifact(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    handle: String,
) -> Result<tauri::ipc::Response, Value> {
    core.model_version_artifact(&workspace, &revision, &handle)
        .await
        .map(tauri::ipc::Response::new)
        .map_err(error)
}
#[tauri::command]
async fn restore_checkpoint(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    target: String,
) -> Result<Value, Value> {
    core.restore_checkpoint(&workspace, &revision, &target, false)
        .await
        .map(|job| json!(job))
        .map_err(error)
}
#[tauri::command]
async fn undo(core: State<'_, Core>, workspace: String, revision: String) -> Result<Value, Value> {
    core.undo(&workspace, &revision, "local-user")
        .await
        .map(|j| json!(j))
        .map_err(error)
}
#[tauri::command]
async fn native_document(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
) -> Result<Value, Value> {
    core.native_document(&workspace, &revision)
        .await
        .map_err(error)
}
#[tauri::command]
async fn edit_native(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    document_digest: Option<String>,
    edit: Value,
    build: Option<bool>,
) -> Result<Value, Value> {
    let edit: cadpad_core::native::Edit = serde_json::from_value(edit)
        .map_err(|error| json!({"code":"INVALID_REQUEST","message":error.to_string()}))?;
    let (_draft, _preview, job) = core
        .edit_native(
            &workspace,
            &revision,
            document_digest.as_deref(),
            edit,
            build.unwrap_or(true),
            "local-user",
        )
        .await
        .map_err(error)?;
    job.map(|job| json!(job)).ok_or_else(
        || json!({"code":"INVALID_REQUEST","message":"Native edit did not start a build"}),
    )
}
#[tauri::command]
async fn parameter(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    parameter: String,
    value: f64,
    unit: String,
) -> Result<Value, Value> {
    core.set_parameter(
        &workspace,
        &revision,
        &parameter,
        value,
        &unit,
        "local-user",
    )
    .await
    .map(|j| json!(j))
    .map_err(error)
}
#[tauri::command]
async fn annotation(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    annotation_id: String,
    record: Option<cadpad_core::annotations::Annotation>,
) -> Result<Value, Value> {
    core.edit_annotation(&workspace, &revision, &annotation_id, record, "local-user")
        .await
        .map(|job| json!(job))
        .map_err(error)
}
#[tauri::command]
async fn inspect(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    args: Value,
) -> Result<Value, Value> {
    core.query(&workspace, &revision, "inspect", args)
        .await
        .map_err(error)
}
#[tauri::command]
async fn resolve_builder_change(
    core: State<'_, Core>,
    workspace: String,
    choice: String,
) -> Result<Value, Value> {
    core.dispatch(
        &cadpad_core::tools::ToolContext {
            actor: "local-user".into(),
        },
        "resolve_builder_change",
        json!({"workspace_id": workspace, "choice": choice}),
    )
    .await
    .map_err(error)
}
#[tauri::command]
async fn artifact(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    handle: String,
) -> Result<tauri::ipc::Response, Value> {
    core.artifact(&workspace, &revision, &handle)
        .await
        .map(tauri::ipc::Response::new)
        .map_err(error)
}
async fn start_services(app: &AppHandle) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    #[cfg(not(windows))]
    let app_data = app.path().app_data_dir()?;
    // Caches and models must not follow the user between machines.
    #[cfg(windows)]
    let app_data = app.path().app_local_data_dir()?;
    let (config, mcp_executable) = if cfg!(debug_assertions) {
        let repo = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .canonicalize()?;
        let config = WorkerConfig::native().ok_or(
            "Native modeling requires the native worker; build it with `cargo build -p cadpad-candidate-worker --bin cadpad-native-worker`",
        )?;
        (config, repo.join("target/debug")
            .join(cadpad_core::platform::executable_name("cadpad-mcp")))
    } else {
        let runtime = cadpad_core::runtime::PackagedRuntime::open(&app.path().resource_dir()?)?;
        (runtime.worker_config(), runtime.bridge)
    };
    let core = Core::open(app_data.clone(), config).await?;
    #[cfg(not(target_os = "macos"))]
    launch::log_failures(app, &core);
    let server = cadpad_mcp::AppServer::start(core.clone(), app_data.join("mcp")).await?;
    let agent = cadpad_agent::service::AgentService::open_with_bridge(
        core.clone(),
        app_data.join("agent"),
        std::sync::Arc::new(cadpad_agent::credentials::SystemCredentials),
        std::sync::Arc::new(cadpad_agent::service::DefaultProviderFactory),
        cadpad_agent::runner::Limits::default(),
        Some(cadpad_agent::cli::Bridge {
            mcp_executable,
            connection_file: server.connection_file().to_path_buf(),
        }),
    )
    .await?;
    let cloud = cadpad_agent::cloud::CloudService::open_with_data_dir(
        std::sync::Arc::new(cadpad_agent::credentials::CadpadCloudCredentials),
        app_data.join("cloud"),
    )
    .await?;
    app.manage(agent);
    app.manage(cloud);
    app.manage(server);
    app.manage(core);
    Ok(())
}

fn main() {
    let builder = tauri::Builder::default();
    #[cfg(not(target_os = "macos"))]
    let builder = {
        launch::prepare();
        launch::plugins(builder)
    };
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_menu_event(menus::dispatch)
        .setup(|app| {
            menus::install(app)?;
            updates::setup(app);
            #[cfg(not(target_os = "macos"))]
            launch::setup(app);
            app.manage(files::PendingProjectFolder::default());
            app.manage(files::ActiveExportCancel::default());
            app.manage(builtin::ActiveCloudGeneration::default());
            app.manage(subscriptions::Subscriptions::default());
            app.manage(project_watch::ProjectWatchers::default());
            let (finished, status) = watch::channel(None);
            app.manage(Startup(status));
            let handle = app.handle().clone();
            // Workspace recovery can be slow. Return from setup so the webview can paint.
            tauri::async_runtime::spawn(async move {
                let result = start_services(&handle)
                    .await
                    .map_err(|error| error.to_string());
                finished.send_replace(Some(result));
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            initialize,
            updates::check_for_update,
            updates::download_update,
            updates::update_would_interrupt,
            updates::install_update,
            updates::open_update_page,
            retain_workspace_memory,
            subscriptions::disconnect_stream,
            project_watch::connect_project_files,
            project,
            read_source,
            add_joint,
            job,
            stop,
            menus::connect_native_menu,
            menus::update_native_menu,
            menus::set_recent_projects,
            menus::set_menu_shortcuts,
            #[cfg(not(target_os = "macos"))]
            menus::standard::window_command,
            #[cfg(not(target_os = "macos"))]
            menus::standard::header_menu,
            #[cfg(not(target_os = "macos"))]
            menus::standard::choose_menu_item,
            #[cfg(not(target_os = "macos"))]
            launch::open_requested_file,
            undo,
            restore_checkpoint,
            processes,
            restart_worker,
            model_history,
            model_timeline,
            open_model_version,
            open_model_without,
            model_version_artifact,
            native_document,
            edit_native,
            parameter,
            annotation,
            inspect,
            resolve_builder_change,
            export,
            export_files,
            files::export_diff,
            cancel_export,
            artifact,
            new_scratchpad,
            open_project,
            files::project_source_index,
            files::scan_legacy_project,
            files::prepare_migration_project,
            files::project_git_status,
            files::project_meshes,
            files::inspect_project_mesh,
            files::project_mesh_thumbnail,
            files::connect_mesh_thumbnail,
            files::work_on_project_builder,
            files::open_project_model,
            files::choose_image,
            save_project,
            check_external,
            reload_project,
            import_model,
            import_step,
            import_stl,
            export_cadpack,
            inspect_cadpack,
            unpack_cadpack,
            workspaces,
            forget_workspace,
            forget_workspaces,
            switch_project,
            files::focus_project,
            files::create_project_directory,
            files::create_project_model,
            files::add_project_file,
            files::rename_project_model,
            files::trash_project_model,
            files::restore_project_model,
            files::undo_time,
            files::clean_project_trash,
            files::project_trash_count,
            files::empty_project_trash,
            files::missing_project_files,
            files::reveal_in_finder,
            connect_view,
            complete_view,
            set_selection,
            mcp_settings,
            disconnect_external,
            connect_activity,
            connect_motion,
            motion,
            requirements,
            cross_check_requirement,
            approve_requirement,
            set_requirement_settings,
            delete_requirement,
            requirement_replay,
            requirement_draft_preview,
            close_requirement_replay,
            agents::place_model,
            agents::replay_motion,
            agents::list_motions,
            agents::hide_motion,
            agents::suggest_placements,
            agents::search_placements,
            agents::find_model_face,
            agents::list_placements,
            agents::remove_placement,
            agents::placement_preview,
            agents::placement_meshes,
            agents::apply_requirement_fix,
            agents::placement_choices_for_requirement,
            clean_cache,
            repair_display,
            rebuild,
            agent_models,
            agent_settings,
            set_agent_turn_timeout,
            set_agent_max_reply_tokens,
            configure_agent,
            forget_agent_key,
            agent_start,
            agent_stop,
            agent_plan_action,
            agent_edit_plan,
            agent_undo_plan_step,
            agent_turn,
            agent_conversation,
            agent_search_chats,
            agent_chat,
            agent_rate_message,
            agent_revert_chat,
            agent_restore_chat,
            connect_agent,
            cloud_settings,
            cloud_account,
            cloud_devices,
            cloud_revoke_device,
            cloud_history,
            forget_cloud_key,
            cloud_sign_in,
            cloud_generate,
            cloud_cancel_generate,
            cloud_job,
            cloud_prepare_variants,
            cloud_create_mesh_model,
            cloud_import_variant,
            cloud_rate_generation,
            hub::hub_listing,
            hub::publish_to_hub,
            hub::open_hub_listing
        ])
        .run(tauri::generate_context!())
        .expect("Cadpad failed to launch");
}
