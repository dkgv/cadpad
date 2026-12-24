//! Newer versions of Cadpad: finding, downloading and installing one.
//!
//! The Cadpad API answers with the `latest.json` of the newest published
//! release. The updater plugin compares versions and only installs a package
//! signed with the key in `tauri.conf.json`. On Linux the package belongs to the
//! system's package manager, so Cadpad opens the download page instead.
use cadpad_agent::service::AgentService;
use cadpad_core::Core;
use serde::Serialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tauri::{AppHandle, Manager, State, ipc::Channel};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
/// Whether Cadpad replaces itself, or the user installs a package.
const INSTALLS: bool = !cfg!(target_os = "linux");
#[cfg(target_os = "linux")]
const DOWNLOAD_PAGE: &str = "https://github.com/dkgv/cadpad/releases/latest";

#[derive(Default)]
pub struct Updates {
    found: Mutex<Option<Update>>,
    /// The verified package, and the version it holds.
    package: Mutex<Option<(String, Arc<Vec<u8>>)>>,
}

#[derive(Serialize)]
pub struct Available {
    version: String,
    installs: bool,
}

fn failed(message: impl std::fmt::Display) -> Value {
    json!({"code": "UPDATE_FAILED", "message": message.to_string()})
}

/// The newest version, or null when this is it. Development builds only look
/// when the user asks, because they are always behind or ahead of a release.
#[tauri::command]
pub async fn check_for_update(
    app: AppHandle,
    updates: State<'_, Updates>,
    asked: bool,
) -> Result<Option<Available>, Value> {
    if cfg!(debug_assertions) && !asked {
        return Ok(None);
    }
    let update = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        .build()
        .map_err(failed)?
        .check()
        .await
        .map_err(failed)?
        .map(|mut update| {
            // The time limit is for the question. A package can take longer.
            update.timeout = None;
            update
        });
    let available = update.as_ref().map(|update| Available {
        version: update.version.clone(),
        installs: INSTALLS,
    });
    *updates.found.lock().await = update;
    Ok(available)
}

/// Download and verify the package. Sends the percentage when the size is known.
#[tauri::command]
pub async fn download_update(
    updates: State<'_, Updates>,
    progress: Channel<u8>,
) -> Result<(), Value> {
    let update = updates
        .found
        .lock()
        .await
        .clone()
        .ok_or_else(|| failed("There is no update to download"))?;
    // Held throughout, so two requests do not download the same package.
    let mut package = updates.package.lock().await;
    if package
        .as_ref()
        .is_some_and(|(version, _)| *version == update.version)
    {
        return Ok(());
    }
    let mut received = 0_u64;
    let mut sent = None;
    let bytes = update
        .download(
            |chunk, total| {
                received += chunk as u64;
                let Some(total) = total.filter(|total| *total > 0) else {
                    return;
                };
                let percent = (received * 100 / total).min(100) as u8;
                if sent.replace(percent) != Some(percent) {
                    let _ = progress.send(percent);
                }
            },
            || {},
        )
        .await
        .map_err(failed)?;
    *package = Some((update.version, Arc::new(bytes)));
    Ok(())
}

/// Whether a restart would interrupt an assistant reply or a model build.
#[tauri::command]
pub async fn update_would_interrupt(
    core: State<'_, Core>,
    agent: State<'_, AgentService>,
) -> Result<bool, Value> {
    let building = core
        .workspace_summaries()
        .await
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item["running"].as_u64() > Some(0)));
    Ok(building || agent.has_active_turns())
}

/// Install the downloaded package and start the new version.
#[tauri::command]
pub async fn install_update(app: AppHandle, updates: State<'_, Updates>) -> Result<(), Value> {
    let update = updates.found.lock().await.clone();
    let package = updates.package.lock().await.clone();
    let (Some(update), Some((version, bytes))) = (update, package) else {
        return Err(failed("The update has not been downloaded"));
    };
    if update.version != version {
        return Err(failed("A newer update is available. Download it first."));
    }
    // On Windows this ends Cadpad, and the installer starts the new version.
    tauri::async_runtime::spawn_blocking(move || update.install(bytes.as_slice()))
        .await
        .map_err(failed)?
        .map_err(failed)?;
    app.restart()
}

/// Where to get the package on systems where Cadpad does not install it.
#[tauri::command]
pub fn open_update_page() -> Result<(), Value> {
    #[cfg(target_os = "linux")]
    return cadpad_core::shell::open_url(DOWNLOAD_PAGE).map_err(failed);
    #[cfg(not(target_os = "linux"))]
    Err(failed("Cadpad installs updates itself on this system"))
}

pub fn setup(app: &tauri::App) {
    app.manage(Updates::default());
}
