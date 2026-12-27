//! Publishes the open model to Cadpad Hub.
use crate::files::prepare_export;
use cadpad_agent::cloud::{CloudService, Listing};
use cadpad_core::{Core, Error, error_value};
use serde_json::{Value, json};
use std::path::PathBuf;
use tauri::{AppHandle, Manager, State, ipc::Channel};

fn error(error: Error) -> Value {
    error_value(&error)
}

fn listings(app: &AppHandle) -> Result<PathBuf, Value> {
    app.path()
        .app_data_dir()
        .map(|directory| directory.join("cloud").join("hub.json"))
        .map_err(|_| error(Error::domain("IO_ERROR", "Could not open the Cadpad data folder")))
}

/// What would be published, and the listing it would update. Fails when the
/// model cannot be shared, before the user fills in the form.
#[tauri::command]
pub async fn hub_listing(
    app: AppHandle,
    core: State<'_, Core>,
    cloud: State<'_, CloudService>,
    workspace: String,
    revision: String,
) -> Result<Value, Value> {
    let model = core.publishable_model(&workspace, &revision).await.map_err(error)?;
    let published = cloud.published_listing(&listings(&app)?, &model.key);
    Ok(json!({
        "name": model.name,
        "listing": published.as_ref().map(|(listing, _)| listing),
        "url": published.as_ref().map(|(_, url)| url),
    }))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn publish_to_hub(
    app: AppHandle,
    core: State<'_, Core>,
    cloud: State<'_, CloudService>,
    workspace: String,
    revision: String,
    pose_version: Option<u64>,
    listing: Listing,
    channel: Channel<String>,
) -> Result<Value, Value> {
    let _ = channel.send("Preparing the model…".into());
    let model = core.publishable_model(&workspace, &revision).await.map_err(error)?;
    let mut export = prepare_export(&core, &workspace, &revision, "STL", pose_version, &[]).await?;
    let mesh = tokio::task::spawn_blocking(move || export.read_bytes())
        .await
        .map_err(|_| error(Error::domain("IO_ERROR", "Could not read the model's mesh")))?
        .map_err(error)?;
    let published = cloud
        .publish_model(&listings(&app)?, model, mesh, listing, |step| {
            let _ = channel.send(step.into());
        })
        .await
        .map_err(error)?;
    Ok(json!(published))
}

#[tauri::command]
pub fn open_hub_listing(cloud: State<'_, CloudService>, url: String) -> Result<(), Value> {
    cloud.open_listing(&url).map_err(error)
}
