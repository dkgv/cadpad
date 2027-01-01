//! Native file authorization belongs to the desktop transport, not CAD tools.
use cadpad_core::{Core, artifacts::FrozenExport, error_value, portable, threemf};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::{collections::BTreeMap, path::PathBuf};
use tauri::{AppHandle, State, ipc::Channel};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::watch;

#[derive(Default)]
pub struct PendingProjectFolder(std::sync::Mutex<Option<PendingEntry>>);
/// Lets the Export dialog stop a running `export_files` between prepare/save steps.
#[derive(Default)]
pub struct ActiveExportCancel(std::sync::Mutex<Option<watch::Sender<bool>>>);
struct ExportCancelGuard<'a>(&'a ActiveExportCancel);
impl Drop for ExportCancelGuard<'_> {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap() = None;
    }
}
fn export_progress(
    channel: &Channel<Value>,
    message: impl Into<String>,
    done: usize,
    total: usize,
) {
    let _ = channel.send(json!({
        "message": message.into(),
        "done": done,
        "total": total,
    }));
}
fn export_was_cancelled(cancel: &watch::Receiver<bool>) -> bool {
    *cancel.borrow()
}
#[tauri::command]
pub fn cancel_export(cancel: State<'_, ActiveExportCancel>) {
    if let Some(sender) = cancel.0.lock().unwrap().as_ref() {
        let _ = sender.send(true);
    }
}
struct PendingEntry {
    id: String,
    directory: PathBuf,
}

fn dialog_error(message: impl ToString) -> Value {
    json!({"code":"IO_ERROR","message":message.to_string()})
}
/// Where the last file was picked. The dialogs of macOS and Windows remember
/// this themselves; GTK would start in whatever folder Cadpad was started from.
#[cfg(target_os = "linux")]
static LAST_FOLDER: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

fn file_dialog(app: &AppHandle) -> tauri_plugin_dialog::FileDialogBuilder<tauri::Wry> {
    let dialog = app.dialog().file();
    #[cfg(target_os = "linux")]
    {
        use tauri::Manager;
        let last = LAST_FOLDER.lock().unwrap().clone();
        let folder = last
            .filter(|folder| folder.is_dir())
            .or_else(|| app.path().document_dir().ok().filter(|folder| folder.is_dir()))
            .or_else(|| app.path().home_dir().ok());
        if let Some(folder) = folder {
            return dialog.set_directory(folder);
        }
    }
    dialog
}
fn chosen(path: Option<tauri_plugin_dialog::FilePath>) -> Option<tauri_plugin_dialog::FilePath> {
    #[cfg(target_os = "linux")]
    if let Some(folder) = path
        .as_ref()
        .and_then(tauri_plugin_dialog::FilePath::as_path)
        .and_then(Path::parent)
    {
        *LAST_FOLDER.lock().unwrap() = Some(folder.to_path_buf());
    }
    path
}
async fn file_path(
    app: &AppHandle,
    title: &str,
    extensions: &[&str],
    save: bool,
    name: &str,
) -> Result<Option<PathBuf>, Value> {
    let (send, receive) = tokio::sync::oneshot::channel();
    let mut dialog = file_dialog(app).set_title(title);
    if !extensions.is_empty() {
        dialog = dialog.add_filter("CAD project", extensions);
    }
    if save {
        dialog.set_file_name(name).save_file(move |path| {
            let _ = send.send(chosen(path));
        });
    } else {
        dialog.pick_file(move |path| {
            let _ = send.send(chosen(path));
        });
    }
    receive
        .await
        .map_err(dialog_error)?
        .map(|path| path.into_path().map_err(dialog_error))
        .transpose()
}
/// Largest image the Cadpad cloud accepts for image→CAD generation.
const CLOUD_IMAGE_LIMIT: usize = 15 << 20;
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "heic", "PNG", "JPG", "JPEG", "WEBP", "GIF", "HEIC",
];
fn image_mime(name: &str) -> &'static str {
    match Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("heic") => "image/heic",
        _ => "image/png",
    }
}
/// Pick an image with the native dialog and return it base64-encoded for
/// `cloud_generate_into_workspace`. Nothing is written to the project.
#[tauri::command]
pub async fn choose_image(app: AppHandle) -> Result<Value, Value> {
    let (send, receive) = tokio::sync::oneshot::channel();
    file_dialog(&app)
        .set_title("Choose an image to turn into CAD")
        .add_filter("Image", IMAGE_EXTENSIONS)
        .pick_file(move |path| {
            let _ = send.send(chosen(path));
        });
    let Some(path) = receive
        .await
        .map_err(dialog_error)?
        .map(|path| path.into_path().map_err(dialog_error))
        .transpose()?
    else {
        return Ok(json!({"cancelled": true}));
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "image.png".into());
    let bytes = tauri::async_runtime::spawn_blocking(move || std::fs::read(&path))
        .await
        .map_err(dialog_error)?
        .map_err(dialog_error)?;
    if bytes.len() > CLOUD_IMAGE_LIMIT {
        return Err(dialog_error("Choose an image smaller than 15 MiB"));
    }
    use base64::Engine;
    Ok(json!({
        "name": name,
        "mime_type": image_mime(&name),
        "image_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
    }))
}
#[tauri::command]
pub async fn new_scratchpad(core: State<'_, Core>) -> Result<Value, Value> {
    let workspace = core
        .create_native_workspace("local-user", "Untitled")
        .await
        .map_err(error_value_owned)?;
    core.get_project(&workspace)
        .await
        .map_err(error_value_owned)
}
fn error_value_owned(error: cadpad_core::Error) -> Value {
    error_value(&error)
}
#[tauri::command]
pub async fn open_project(
    app: AppHandle,
    core: State<'_, Core>,
    pending: State<'_, PendingProjectFolder>,
) -> Result<Value, Value> {
    *pending.0.lock().unwrap() = None;
    let (send, receive) = tokio::sync::oneshot::channel();
    file_dialog(&app)
        .set_title("Open project folder")
        .pick_folder(move |path| {
            let _ = send.send(chosen(path));
        });
    let Some(path) = receive.await.map_err(dialog_error)? else {
        return Ok(json!({"cancelled":true}));
    };
    let directory = path
        .into_path()
        .map_err(dialog_error)?
        .canonicalize()
        .map_err(dialog_error)?;
    let config = portable::metadata_directory(&directory).map_err(error_value_owned)?;
    let legacy = config == directory && portable::read_manifest(&directory).is_ok();
    if config == directory && !legacy {
        let candidates = portable::model_entry_points(&directory).map_err(error_value_owned)?;
        // A folder of STEP or STL files is not empty: its files open on their own, so no
        // starter model is added beside them.
        if candidates.is_empty() && !portable::has_cad_files(&directory) {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(directory.join("model.cadpad"))
                .map_err(dialog_error)?;
            let starter = cadpad_core::native::project::starter("Untitled");
            file.write_all(&starter.to_bytes().map_err(error_value_owned)?)
                .map_err(dialog_error)?;
            portable::initialize_folder(&directory, "model.cadpad").map_err(error_value_owned)?;
        } else if candidates.iter().any(|path| path.ends_with(".cadpad")) {
            let entry = candidates
                .iter()
                .find(|path| path.ends_with(".cadpad"))
                .unwrap()
                .clone();
            portable::initialize_folder(&directory, &entry).map_err(error_value_owned)?;
        } else {
            let root = directory.clone();
            tauri::async_runtime::spawn_blocking(move || {
                portable::initialize_project_browser(&root)
            })
            .await
            .map_err(dialog_error)?
            .map_err(error_value_owned)?;
            return open_directory_mode(&core, directory, false).await;
        }
    }
    open_directory(&core, directory).await
}
#[tauri::command]
pub async fn open_project_model(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    entry: String,
    builder: String,
    cached_view: Option<String>,
    preview: Option<String>,
    webview: tauri::Webview,
) -> Result<Value, Value> {
    let preview = preview
        .and_then(|id| id.parse::<tauri::ipc::JavaScriptChannelId>().ok())
        .map(|id| {
            let channel = id.channel_on(webview);
            std::sync::Arc::new(move |bytes| {
                let _ = channel.send(tauri::ipc::InvokeResponseBody::Raw(bytes));
            }) as cadpad_core::StlPreviewSink
        });
    let (workspace, job) = core
        .open_project_model_streaming(
            &workspace,
            &revision,
            &entry,
            &builder,
            "local-user",
            cached_view.as_deref(),
            preview,
        )
        .await
        .map_err(error_value_owned)?;
    let project = project_with_imports(&core, &workspace).await?;
    let mut reply = json!({"job":job});
    reply["project"] = project;
    Ok(reply)
}
#[tauri::command]
pub async fn work_on_project_builder(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    entry: String,
    builder: String,
) -> Result<Value, Value> {
    core.work_on_project_builder(&workspace, &revision, &entry, &builder, "local-user")
        .await
        .map(|job| json!(job))
        .map_err(error_value_owned)
}
#[tauri::command]
pub async fn project_source_index(
    core: State<'_, Core>,
    pending: State<'_, PendingProjectFolder>,
    request_id: Option<String>,
    workspace: Option<String>,
    revision: Option<String>,
    fingerprint: Option<String>,
) -> Result<Value, Value> {
    if let Some(id) = request_id {
        let directory = pending
            .0
            .lock()
            .unwrap()
            .as_ref()
            .filter(|selection| selection.id == id)
            .map(|selection| selection.directory.clone())
            .ok_or_else(|| dialog_error("Folder selection has expired"))?;
        return core
            .index_project_folder(directory)
            .await
            .map_err(error_value_owned);
    }
    core.project_source_catalog(
        workspace
            .as_deref()
            .ok_or_else(|| dialog_error("Workspace is required"))?,
        revision
            .as_deref()
            .ok_or_else(|| dialog_error("Revision is required"))?,
        fingerprint.as_deref(),
    )
    .await
    .map_err(error_value_owned)
}
#[tauri::command]
pub async fn scan_legacy_project(core: State<'_, Core>, workspace: String) -> Result<Value, Value> {
    core.scan_legacy_project(&workspace)
        .await
        .and_then(|scan| serde_json::to_value(scan).map_err(cadpad_core::Error::from))
        .map_err(error_value_owned)
}
#[tauri::command]
pub async fn prepare_migration_project(
    core: State<'_, Core>,
    workspace: String,
    target_directory: Option<String>,
) -> Result<Value, Value> {
    core.prepare_migration_project(
        &workspace,
        target_directory.map(std::path::PathBuf::from),
        "local-user",
    )
    .await
    .map_err(error_value_owned)
}
#[tauri::command]
pub async fn project_git_status(core: State<'_, Core>, workspace: String) -> Result<Value, Value> {
    let directory = match core.project_directory(&workspace).await {
        Ok(directory) => directory,
        Err(error) if error.code() == "INVALID_REQUEST" => return Ok(crate::git_status::empty()),
        Err(error) => return Err(error_value_owned(error)),
    };
    tokio::task::spawn_blocking(move || crate::git_status::project_status(&directory))
        .await
        .map_err(dialog_error)
}
#[tauri::command]
pub async fn project_meshes(core: State<'_, Core>, workspace: String) -> Result<Value, Value> {
    core.project_meshes(&workspace)
        .await
        .map_err(error_value_owned)
}
#[tauri::command]
pub async fn inspect_project_mesh(
    core: State<'_, Core>,
    workspace: String,
    path: String,
) -> Result<Value, Value> {
    core.inspect_project_mesh(&workspace, &path)
        .await
        .map_err(error_value_owned)
}
#[tauri::command]
pub async fn connect_mesh_thumbnail(
    core: State<'_, Core>,
    subscriptions: State<'_, crate::subscriptions::Subscriptions>,
    workspace: String,
    path: String,
    size: u32,
    channel: tauri::ipc::Channel<Value>,
) -> Result<(), Value> {
    let core = core.inner().clone();
    subscriptions.spawn(channel.id(), async move {
        let partial = channel.clone();
        let built = core
            .project_mesh_thumbnail_with_progress(&workspace, &path, size, move |preview| {
                let _ = partial.send(preview);
            })
            .await;
        let reply = match built {
            Ok(preview) => preview,
            Err(error) => json!({"error": error.to_string()}),
        };
        let _ = channel.send(reply);
    });
    Ok(())
}
#[tauri::command]
pub async fn project_mesh_thumbnail(
    core: State<'_, Core>,
    workspace: String,
    path: String,
    size: u32,
) -> Result<Value, Value> {
    core.project_mesh_thumbnail(&workspace, &path, size)
        .await
        .map_err(error_value_owned)
}
pub(crate) async fn open_directory(core: &Core, directory: PathBuf) -> Result<Value, Value> {
    open_directory_mode(core, directory, true).await
}
async fn open_directory_mode(core: &Core, directory: PathBuf, build: bool) -> Result<Value, Value> {
    let candidates = std::fs::read_dir(&directory)
        .map_err(dialog_error)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && import_kind(&path.to_string_lossy()).is_ok())
        .map(|path| path.to_string_lossy().to_string())
        .collect::<Vec<_>>();
    let opened = core
        .open_project(directory, "local-user")
        .await
        .map_err(error_value_owned)?;
    core.focus_workspace(&opened.workspace_id)
        .await
        .map_err(error_value_owned)?;
    let job = if build {
        Some(
            core.build(
                &opened.workspace_id,
                &opened.base_revision,
                &opened.draft.id,
                "local-user",
            )
            .await
            .map_err(error_value_owned)?,
        )
    } else {
        None
    };
    let mut project = core
        .get_project(&opened.workspace_id)
        .await
        .map_err(error_value_owned)?;
    if project["model"]["parts"]
        .as_array()
        .is_some_and(|parts| parts.is_empty())
    {
        project["import_candidates"] = json!(candidates);
    }
    Ok(json!({"project":project,"job":job}))
}
#[tauri::command]
pub async fn save_project(
    app: AppHandle,
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    save_as: bool,
) -> Result<Value, Value> {
    let project = core
        .get_project(&workspace)
        .await
        .map_err(error_value_owned)?;
    let destination = if save_as || project["saved_revision"].is_null() {
        let Some(path) =
            file_path(&app, "Save project as a new folder", &[], true, "Untitled").await?
        else {
            return Ok(json!({"cancelled":true}));
        };
        Some(path)
    } else {
        None
    };
    core.save_project_folder(&workspace, &revision, destination)
        .await
        .map_err(error_value_owned)?;
    project_with_imports(&core, &workspace).await
}
#[tauri::command]
pub async fn check_external(core: State<'_, Core>, workspace: String) -> Result<Value, Value> {
    core.scan_external_changes(&workspace)
        .await
        .map_err(error_value_owned)
}
#[tauri::command]
pub async fn reload_project(
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    fingerprint: String,
    resolutions: Option<BTreeMap<String, cadpad_core::origins::Resolution>>,
) -> Result<Value, Value> {
    let draft = core
        .stage_external_changes_resolved(
            &workspace,
            &revision,
            &fingerprint,
            "local-user",
            resolutions.unwrap_or_default(),
        )
        .await
        .map_err(error_value_owned)?;
    core.build(&workspace, &revision, &draft.id, "local-user")
        .await
        .map(|job| json!(job))
        .map_err(error_value_owned)
}
async fn stage_imported_asset(
    app: &AppHandle,
    core: &Core,
    workspace: &str,
    revision: &str,
    title: &str,
    extensions: &[&str],
    selected_path: Option<PathBuf>,
) -> Result<Option<(cadpad_core::Draft, String)>, Value> {
    let Some(path) = (if selected_path.is_some() {
        selected_path
    } else {
        file_path(app, title, extensions, false, "").await?
    }) else {
        return Ok(None);
    };
    let name = path
        .file_name()
        .ok_or_else(|| dialog_error("Missing asset name"))?
        .to_string_lossy()
        .to_string();
    portable::relative(&name).map_err(error_value_owned)?;
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        portable::read_bounded(&path, portable::ASSET_LIMIT)
    })
    .await
    .map_err(dialog_error)?
    .map_err(error_value_owned)?;
    let digest = portable::bytes_hash(&bytes);
    let name = format!("imports/{}/{}", &digest[..12], name);
    let draft = core
        .stage_asset(workspace, revision, None, &name, bytes, "local-user")
        .await
        .map_err(error_value_owned)?;
    Ok(Some((draft, name)))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ImportKind {
    Step,
    Stl,
}
fn import_kind(name: &str) -> Result<ImportKind, Value> {
    match Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "step" | "stp" => Ok(ImportKind::Step),
        "stl" => Ok(ImportKind::Stl),
        _ => Err(dialog_error("Choose a STEP or STL file")),
    }
}
pub(crate) fn native_project_entry(project: &Value) -> Option<&str> {
    let candidate = project
        .pointer("/model_entry/entry")
        .and_then(Value::as_str)
        .filter(|entry| !entry.is_empty())
        .or_else(|| project.get("entry_point").and_then(Value::as_str))?;
    candidate
        .to_ascii_lowercase()
        .ends_with(".cadpad")
        .then_some(candidate)
}

async fn workspace_native_entry(core: &Core, workspace: &str) -> Option<String> {
    let project = core.get_project(workspace).await.ok()?;
    native_project_entry(&project).map(str::to_owned)
}

async fn import_native_file(
    app: &AppHandle,
    core: &Core,
    workspace: &str,
    revision: &str,
    title: &str,
    extensions: &[&str],
    selected_path: Option<PathBuf>,
    hint: Option<ImportKind>,
) -> Result<Value, Value> {
    let Some(path) = (if selected_path.is_some() {
        selected_path
    } else {
        file_path(app, title, extensions, false, "").await?
    }) else {
        return Ok(json!({"cancelled": true}));
    };
    let name = path
        .file_name()
        .ok_or_else(|| dialog_error("Missing asset name"))?
        .to_string_lossy()
        .to_string();
    portable::relative(&name).map_err(error_value_owned)?;
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        portable::read_bounded(&path, portable::ASSET_LIMIT)
    })
    .await
    .map_err(dialog_error)?
    .map_err(error_value_owned)?;
    let kind = match hint {
        Some(kind) => kind,
        None => import_kind(&name)?,
    };
    match kind {
        ImportKind::Step => core
            .import_native_step_bytes(workspace, revision, &name, bytes, "local-user")
            .await
            .map_err(error_value_owned),
        ImportKind::Stl => Err(mesh_in_native_model()),
    }
}

/// A `.cadpad` model has no feature that can hold a mesh.
fn mesh_in_native_model() -> Value {
    error_value_owned(cadpad_core::Error::domain(
        "UNSUPPORTED_OPERATION",
        "An STL mesh can't be added to an editable Cadpad model. Copy the STL file into your project folder and open it there instead.",
    ))
}

async fn build_import(
    core: &Core,
    workspace: &str,
    revision: &str,
    draft: cadpad_core::Draft,
    name: String,
    kind: ImportKind,
) -> Result<Value, Value> {
    let source = core
        .read_source(workspace, &draft.id, &draft.inputs.entry_point)
        .await
        .map_err(error_value_owned)?;
    let quoted = serde_json::to_string(&name).map_err(dialog_error)?;
    let unique = &draft.id[..8];
    let base = source["source"].as_str().unwrap();
    let source = match kind {
        ImportKind::Step => {
            format!(
                "{base}\nshow(import_step_named({quoted}, name=\"imported_{unique}\"), name=\"imported_{unique}\")\n"
            )
        }
        ImportKind::Stl => {
            let part = format!("part_{unique}");
            let reference = format!("stl_ref_{unique}");
            // Keep STL as a visual reference with report-mode reconstruction checks.
            format!(
                "{base}\nshow(import_stl({quoted}), name=\"{reference}\", kind=\"surface\")\n\
# Reconstruct a parametric solid named \"{part}\" that matches the STL, then set on_fail=\"error\".\n\
fit_part(\"{part}\", reference_stl={quoted}, strictness=\"strict\", on_fail=\"report\",\n\
         tolerances=dict(bbox_mm=0.5, volume_rel=0.02, section_mm=0.5, hausdorff_mm=0.5))\n"
            )
        }
    };
    core.update_source(
        workspace,
        revision,
        Some(&draft.id),
        BTreeMap::from([(draft.inputs.entry_point.clone(), source)]),
        "local-user",
    )
    .await
    .map_err(error_value_owned)?;
    core.build(workspace, revision, &draft.id, "local-user")
        .await
        .map(|job| json!(job))
        .map_err(error_value_owned)
}
#[tauri::command]
pub async fn import_model(
    app: AppHandle,
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    selected_path: Option<PathBuf>,
) -> Result<Value, Value> {
    if let Some(path) = &selected_path {
        let directory = core
            .project_directory(&workspace)
            .await
            .map_err(error_value_owned)?;
        if !path
            .canonicalize()
            .map_err(dialog_error)?
            .starts_with(directory.canonicalize().map_err(dialog_error)?)
        {
            return Err(dialog_error("Choose a file inside this project"));
        }
    }
    if workspace_native_entry(&core, &workspace).await.is_some() {
        return import_native_file(
            &app,
            &*core,
            &workspace,
            &revision,
            "Import a model",
            &["step", "stp", "stl", "STEP", "STP", "STL"],
            selected_path,
            None,
        )
        .await;
    }
    let Some((draft, name)) = stage_imported_asset(
        &app,
        &*core,
        &workspace,
        &revision,
        "Import a model",
        &["step", "stp", "stl", "STEP", "STP", "STL"],
        selected_path,
    )
    .await?
    else {
        return Ok(json!({"cancelled": true}));
    };
    let kind = import_kind(&name)?;
    build_import(&core, &workspace, &revision, draft, name, kind).await
}
#[tauri::command]
pub async fn import_step(
    app: AppHandle,
    core: State<'_, Core>,
    workspace: String,
    revision: String,
) -> Result<Value, Value> {
    if workspace_native_entry(&core, &workspace).await.is_some() {
        return import_native_file(
            &app,
            &*core,
            &workspace,
            &revision,
            "Import a STEP part",
            &["step", "stp", "STEP", "STP"],
            None,
            Some(ImportKind::Step),
        )
        .await;
    }
    let Some((draft, name)) = stage_imported_asset(
        &app,
        &*core,
        &workspace,
        &revision,
        "Import a STEP part",
        &["step", "stp", "STEP", "STP"],
        None,
    )
    .await?
    else {
        return Ok(json!({"cancelled": true}));
    };
    build_import(&core, &workspace, &revision, draft, name, ImportKind::Step).await
}
#[tauri::command]
pub async fn import_stl(
    app: AppHandle,
    core: State<'_, Core>,
    workspace: String,
    revision: String,
) -> Result<Value, Value> {
    if workspace_native_entry(&core, &workspace).await.is_some() {
        return import_native_file(
            &app,
            &*core,
            &workspace,
            &revision,
            "Import an STL reference for reconstruction",
            &["stl", "STL"],
            None,
            Some(ImportKind::Stl),
        )
        .await;
    }
    let Some((draft, name)) = stage_imported_asset(
        &app,
        &*core,
        &workspace,
        &revision,
        "Import an STL reference for reconstruction",
        &["stl", "STL"],
        None,
    )
    .await?
    else {
        return Ok(json!({"cancelled": true}));
    };
    build_import(&core, &workspace, &revision, draft, name, ImportKind::Stl).await
}
pub(crate) fn decode_base64(value: &str) -> Result<Vec<u8>, cadpad_core::Error> {
    use base64::Engine;
    let trimmed = value
        .trim()
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(',').map(|(_, data)| data))
        .unwrap_or(value.trim());
    base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .map_err(|_| cadpad_core::Error::domain("INVALID_PARAMETER", "Image must be valid base64"))
}
/// The first STEP/STL asset of a cloud generation result (winner or variant),
/// as a unique file name (`generated-<label>.<ext>`), its kind and its bytes.
/// The CadQuery `source` wrapper in the result is ignored.
pub(crate) fn pick_generated_geometry(
    generated: &Value,
    label: &str,
) -> Result<(String, ImportKind, Vec<u8>), Value> {
    let none = || {
        error_value_owned(cadpad_core::Error::domain(
            "NO_GEOMETRY",
            "This generation returned no STEP or STL geometry. Try again or pick another variant.",
        ))
    };
    let assets = generated
        .get("assets")
        .and_then(Value::as_array)
        .ok_or_else(none)?;
    for asset in assets {
        let Some(path) = asset.get("path").and_then(Value::as_str) else {
            continue;
        };
        let (kind, extension) = match path
            .rsplit_once('.')
            .map(|(_, extension)| extension.to_ascii_lowercase())
            .as_deref()
        {
            Some("step" | "stp") => (ImportKind::Step, "step"),
            Some("stl") => (ImportKind::Stl, "stl"),
            _ => continue,
        };
        let content = asset
            .get("content_base64")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                error_value_owned(cadpad_core::Error::domain(
                    "NETWORK_ERROR",
                    "Generated asset is missing its content",
                ))
            })?;
        let bytes = decode_base64(content).map_err(error_value_owned)?;
        let label: String = label
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
            .take(24)
            .collect();
        let label = if label.is_empty() {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_millis().to_string())
                .unwrap_or_else(|_| "0".into())
        } else {
            label
        };
        return Ok((format!("generated-{label}.{extension}"), kind, bytes));
    }
    Err(none())
}
/// Import the geometry of a cloud generation (winner or variant) into the
/// workspace exactly like `import_model` does for a picked STEP/STL file.
/// `label` (short job id, member name) keeps the asset name unique.
pub(crate) async fn import_generated(
    core: &Core,
    workspace: &str,
    generated: &Value,
    label: &str,
) -> Result<Value, Value> {
    let (name, kind, bytes) = pick_generated_geometry(generated, label)?;
    let project = core.get_project(workspace).await.map_err(error_value_owned)?;
    let revision = project
        .get("revision")
        .and_then(Value::as_str)
        .ok_or_else(|| dialog_error("Project revision missing"))?
        .to_string();
    if native_project_entry(&project).is_some() {
        return match kind {
            ImportKind::Step => {
                core.import_native_step_bytes(workspace, &revision, &name, bytes, "cloud-generate")
                    .await
            }
            ImportKind::Stl => return Err(mesh_in_native_model()),
        }
        .map_err(error_value_owned);
    }
    let digest = portable::bytes_hash(&bytes);
    let asset = format!("imports/{}/{}", &digest[..12], name);
    let draft = core
        .stage_asset(workspace, &revision, None, &asset, bytes, "cloud-generate")
        .await
        .map_err(error_value_owned)?;
    build_import(core, workspace, &revision, draft, asset, kind).await
}
fn export_format(format: &str) -> Result<&str, Value> {
    match format {
        "STEP" | "STL" | "3MF" => Ok(format),
        _ => Err(dialog_error("Choose STEP, STL, or 3MF")),
    }
}
/// 3MF geometry is still produced as STL. A part list is packaged as one plate.
fn geometry_format(format: &str) -> &str {
    if format == "3MF" { "STL" } else { format }
}
fn write_frozen(mut frozen: FrozenExport, format: &str, path: PathBuf) -> cadpad_core::Result<()> {
    if format == "3MF" {
        let mesh = frozen.read_bytes()?;
        let package = threemf::package_stl(&mesh)
            .map_err(|message| cadpad_core::Error::domain("INVALID_GEOMETRY", message))?;
        frozen.save_bytes(&path, &package)
    } else {
        frozen.save_to(&path)
    }
}
fn write_prepared(
    prepared: PreparedExport,
    format: &str,
    path: PathBuf,
) -> cadpad_core::Result<()> {
    match prepared {
        PreparedExport::Mesh(frozen) => write_frozen(frozen, format, path),
        PreparedExport::Bytes { lease, bytes } => lease.save_bytes(&path, &bytes),
    }
}
/// File name stem safe to join onto a user-chosen directory.
fn export_stem(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("model");
    let (stem, extension) = base.rsplit_once('.').unwrap_or((base, ""));
    let stem = if matches!(
        extension.to_ascii_lowercase().as_str(),
        "step" | "stp" | "stl" | "3mf"
    ) {
        stem
    } else {
        base
    };
    let mut cleaned = String::new();
    for character in stem.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | ' ') {
            cleaned.push(character);
        } else if !cleaned.ends_with('-') {
            cleaned.push('-');
        }
        if cleaned.len() >= 80 {
            break;
        }
    }
    let cleaned = cleaned.trim_matches(|character: char| character == '-' || character == ' ');
    if cleaned.is_empty() {
        "model".to_string()
    } else {
        cleaned.to_string()
    }
}
fn unique_export_path(directory: &Path, stem: &str, extension: &str) -> PathBuf {
    let candidate = directory.join(format!("{stem}.{extension}"));
    if !candidate.exists() {
        return candidate;
    }
    for index in 2..1000 {
        let candidate = directory.join(format!("{stem}-{index}.{extension}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    directory.join(format!("{stem}-export.{extension}"))
}
async fn folder_path(app: &AppHandle, title: &str) -> Result<Option<PathBuf>, Value> {
    let (send, receive) = tokio::sync::oneshot::channel();
    file_dialog(&app)
        .set_title(title)
        .pick_folder(move |path| {
            let _ = send.send(chosen(path));
        });
    receive
        .await
        .map_err(dialog_error)?
        .map(|path| path.into_path().map_err(dialog_error))
        .transpose()
}
pub(crate) async fn prepare_export(
    core: &Core,
    workspace: &str,
    revision: &str,
    format: &str,
    pose_version: Option<u64>,
    occurrences: &[&str],
) -> Result<FrozenExport, Value> {
    let pose_version = match pose_version {
        Some(version) => version,
        None => {
            core.get_motion(workspace, revision)
                .await
                .map_err(error_value_owned)?
                .pose_version
        }
    };
    let mut args = json!({"format": geometry_format(format), "pose_version": pose_version});
    // Without `occurrences` the whole visible model is exported.
    if !occurrences.is_empty() {
        args["occurrences"] = json!(occurrences);
    }
    let exported = core
        .query(workspace, revision, "export", args)
        .await
        .map_err(error_value_owned)?;
    let handle = exported["handle"]
        .as_str()
        .ok_or_else(|| dialog_error("The geometry worker did not return an export file"))?;
    core.freeze_export(workspace, revision, handle)
        .await
        .map_err(error_value_owned)
}
async fn prepare_part_export(
    core: &Core,
    workspace: &str,
    revision: &str,
    pose_version: Option<u64>,
    instance_id: &str,
) -> Result<FrozenExport, Value> {
    let pose_version = match pose_version {
        Some(version) => version,
        None => {
            core.get_motion(workspace, revision)
                .await
                .map_err(error_value_owned)?
                .pose_version
        }
    };
    let exported = core
        .query(
            workspace,
            revision,
            "export",
            json!({"format": "STL", "pose_version": pose_version, "instance_id": instance_id}),
        )
        .await
        .map_err(error_value_owned)?;
    let handle = exported["handle"]
        .as_str()
        .ok_or_else(|| dialog_error("The geometry worker did not return an export file"))?;
    core.freeze_export(workspace, revision, handle)
        .await
        .map_err(error_value_owned)
}
fn picked_occurrences(parts: &[PlatePartSpec]) -> Result<Vec<&str>, Value> {
    let mut seen = std::collections::BTreeSet::new();
    for part in parts {
        if part.instance_id.is_empty() || !seen.insert(part.instance_id.as_str()) {
            return Err(dialog_error("Choose each part once"));
        }
    }
    Ok(parts.iter().map(|part| part.instance_id.as_str()).collect())
}
/// Diff project models (and native parts) against a Git ref or local history baseline.
#[tauri::command]
pub async fn export_diff(
    core: State<'_, Core>,
    workspace: String,
    base: Option<String>,
) -> Result<Value, Value> {
    core.export_diff(&workspace, base.as_deref())
        .await
        .map_err(error_value_owned)
}
/// A single picked part is named after it, so its file is not mistaken for the full model.
fn target_stem(target: &ExportTarget) -> String {
    let model = export_stem(&target.name);
    let [part] = target.parts.as_slice() else {
        return model;
    };
    let label = if part.name.is_empty() {
        &part.instance_id
    } else {
        &part.name
    };
    format!("{model}-{}", export_stem(label))
}
fn part_export_stem(model_name: &str, part: &PlatePartSpec) -> String {
    let model = export_stem(model_name);
    let label = if part.name.is_empty() {
        &part.instance_id
    } else {
        &part.name
    };
    let part_stem = export_stem(label);
    if part_stem.eq_ignore_ascii_case(&model) {
        model
    } else {
        format!("{model}-{part_stem}")
    }
}
/// Suggested file stem for one combined plate. One model keeps its name; several
/// join the first two stems so the save dialog still reads as those parts.
fn plate_stem(targets: &[ExportTarget]) -> String {
    let first = export_stem(&targets[0].name);
    if targets.len() == 1 {
        return first;
    }
    let second = export_stem(&targets[1].name);
    let combined = format!("{first}-{second}");
    if combined.len() <= 80 {
        combined
    } else {
        first
    }
}

fn unique_plate_name(
    preferred: &str,
    model: &str,
    used: &mut std::collections::BTreeSet<String>,
) -> String {
    let base = {
        let trimmed = preferred.trim();
        if trimmed.is_empty() {
            export_stem(model)
        } else {
            trimmed.to_string()
        }
    };
    if used.insert(base.clone()) {
        return base;
    }
    let prefixed = format!("{}-{}", export_stem(model), base);
    if used.insert(prefixed.clone()) {
        return prefixed;
    }
    for index in 2..1000 {
        let candidate = format!("{prefixed}-{index}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    format!("{prefixed}-export")
}

/// All selected models share one plate. Meshes stay in each model's frame; the
/// build-item transform is that model's published pose.
/// Returns `Ok(None)` when the dialog asked to cancel between parts.
async fn prepare_plate(
    core: &Core,
    targets: &[ExportTarget],
    grouping: ExportGrouping,
    plate_name: &str,
    channel: &Channel<Value>,
    cancel: &watch::Receiver<bool>,
) -> Result<Option<PreparedExport>, Value> {
    let total: usize = targets.iter().map(|target| target.parts.len()).sum();
    if total == 0 || total > 64 {
        return Err(dialog_error("Choose 1 to 64 parts for the plate"));
    }
    let mut meshes = Vec::with_capacity(total);
    let mut lease = None;
    let mut used_names = std::collections::BTreeSet::new();
    let mut done = 0usize;
    // +1 reserves the final step for packaging/saving so the bar does not sit at 100% while writing.
    let steps = total + 1;
    for target in targets.iter().filter(|target| !target.parts.is_empty()) {
        picked_occurrences(&target.parts)?;
        let motion = core
            .get_motion(&target.workspace, &target.revision)
            .await
            .map_err(error_value_owned)?;
        let pose_version = target.pose_version.unwrap_or(motion.pose_version);
        if pose_version != motion.pose_version {
            return Err(dialog_error("Pose changed; export the plate again"));
        }
        for part in &target.parts {
            if export_was_cancelled(cancel) {
                return Ok(None);
            }
            let label = if part.name.is_empty() {
                part.instance_id.as_str()
            } else {
                part.name.as_str()
            };
            export_progress(channel, format!("Preparing {label}…"), done, steps);
            let pose = motion
                .evaluation
                .poses
                .get(&part.instance_id)
                .ok_or_else(|| {
                    dialog_error(format!("\"{label}\" has no pose to place on the plate"))
                })?;
            let transform = threemf::pose_transform(pose.position, pose.quaternion)
                .map_err(|message| dialog_error(message))?;
            let mut frozen = prepare_part_export(
                core,
                &target.workspace,
                &target.revision,
                Some(pose_version),
                &part.instance_id,
            )
            .await?;
            let mesh = frozen.read_bytes().map_err(error_value_owned)?;
            let name = unique_plate_name(&part.name, &target.name, &mut used_names);
            meshes.push((name, mesh, transform));
            lease = Some(frozen);
            done += 1;
        }
    }
    if export_was_cancelled(cancel) {
        return Ok(None);
    }
    export_progress(channel, "Packaging 3MF…", done, steps);
    let plate_parts: Vec<threemf::PlatePart<'_>> = meshes
        .iter()
        .map(|(name, mesh, transform)| threemf::PlatePart {
            name,
            stl: mesh,
            transform: *transform,
        })
        .collect();
    let bytes = match grouping {
        ExportGrouping::Separate => threemf::package_plate(&plate_parts),
        ExportGrouping::Combined => threemf::package_plate_combined(plate_name, &plate_parts),
    }
    .map_err(|message| cadpad_core::Error::domain("INVALID_GEOMETRY", message))
    .map_err(error_value_owned)?;
    Ok(Some(PreparedExport::Bytes {
        lease: lease.expect("a plate part holds its export"),
        bytes,
    }))
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportGrouping {
    #[default]
    Separate,
    Combined,
}
#[derive(Deserialize)]
struct PlatePartSpec {
    instance_id: String,
    name: String,
}
#[derive(Deserialize)]
pub struct ExportTarget {
    workspace: String,
    revision: String,
    name: String,
    #[serde(alias = "poseVersion")]
    pose_version: Option<u64>,
    #[serde(default)]
    parts: Vec<PlatePartSpec>,
    #[serde(default)]
    partial: bool,
}
enum PreparedExport {
    Mesh(FrozenExport),
    Bytes { lease: FrozenExport, bytes: Vec<u8> },
}
#[tauri::command]
pub async fn export_files(
    app: AppHandle,
    core: State<'_, Core>,
    cancel: State<'_, ActiveExportCancel>,
    format: String,
    targets: Vec<ExportTarget>,
    grouping: Option<ExportGrouping>,
    channel: Channel<Value>,
) -> Result<Value, Value> {
    let format = export_format(&format)?.to_string();
    let grouping = grouping.unwrap_or_default();
    if targets.is_empty() || targets.len() > 32 {
        return Err(dialog_error("Choose 1 to 32 models to export"));
    }
    let (sender, receive) = watch::channel(false);
    *cancel.0.lock().unwrap() = Some(sender);
    let _guard = ExportCancelGuard(&*cancel);
    let mut prepared: Vec<(String, PreparedExport, Option<(String, String)>)> =
        Vec::with_capacity(targets.len());
    let choose_done = match (format.as_str(), grouping) {
        ("3MF", _) => {
            // Every selected model contributes parts to one 3MF file.
            if targets.iter().all(|target| target.parts.is_empty()) {
                return Err(dialog_error("Choose parts for the plate"));
            }
            let stem = if targets.len() == 1 && targets[0].partial {
                target_stem(&targets[0])
            } else {
                plate_stem(&targets)
            };
            let Some(prepared_file) =
                prepare_plate(&core, &targets, grouping, &stem, &channel, &receive).await?
            else {
                return Ok(json!({"cancelled": true}));
            };
            prepared.push((stem, prepared_file, None));
            targets
                .iter()
                .map(|target| target.parts.len())
                .sum::<usize>()
        }
        ("STL", ExportGrouping::Separate) => {
            let total: usize = targets
                .iter()
                .map(|target| {
                    if target.parts.is_empty() {
                        1
                    } else {
                        target.parts.len()
                    }
                })
                .sum();
            if total == 0 || total > 64 {
                return Err(dialog_error("Choose 1 to 64 parts to export"));
            }
            let steps = total + 1;
            let mut done = 0usize;
            for target in &targets {
                if target.parts.is_empty() || (target.parts.len() == 1 && !target.partial) {
                    if export_was_cancelled(&receive) {
                        return Ok(json!({"cancelled": true}));
                    }
                    let stem = export_stem(&target.name);
                    export_progress(&channel, format!("Preparing {stem}…"), done, steps);
                    let frozen = prepare_export(
                        &core,
                        &target.workspace,
                        &target.revision,
                        "STL",
                        target.pose_version,
                        &[],
                    )
                    .await?;
                    prepared.push((
                        stem,
                        PreparedExport::Mesh(frozen),
                        Some((target.workspace.clone(), target.revision.clone())),
                    ));
                    done += 1;
                } else {
                    picked_occurrences(&target.parts)?;
                    for part in &target.parts {
                        if export_was_cancelled(&receive) {
                            return Ok(json!({"cancelled": true}));
                        }
                        let label = if part.name.is_empty() {
                            part.instance_id.as_str()
                        } else {
                            part.name.as_str()
                        };
                        export_progress(&channel, format!("Preparing {label}…"), done, steps);
                        let frozen = prepare_part_export(
                            &core,
                            &target.workspace,
                            &target.revision,
                            target.pose_version,
                            &part.instance_id,
                        )
                        .await?;
                        prepared.push((
                            part_export_stem(&target.name, part),
                            PreparedExport::Mesh(frozen),
                            None,
                        ));
                        done += 1;
                    }
                }
            }
            total
        }
        ("STL", ExportGrouping::Combined) => {
            let steps = targets.len() + 1;
            if targets.len() == 1 {
                let target = &targets[0];
                if export_was_cancelled(&receive) {
                    return Ok(json!({"cancelled": true}));
                }
                export_progress(
                    &channel,
                    format!("Preparing {}…", export_stem(&target.name)),
                    0,
                    steps,
                );
                let occurrences = picked_occurrences(&target.parts)?;
                let frozen = prepare_export(
                    &core,
                    &target.workspace,
                    &target.revision,
                    "STL",
                    target.pose_version,
                    &occurrences,
                )
                .await?;
                let record_source = if !target.partial && target.parts.is_empty() {
                    Some((target.workspace.clone(), target.revision.clone()))
                } else {
                    None
                };
                prepared.push((target_stem(target), PreparedExport::Mesh(frozen), record_source));
            } else {
                let mut buffers = Vec::with_capacity(targets.len());
                let mut lease = None;
                for (index, target) in targets.iter().enumerate() {
                    if export_was_cancelled(&receive) {
                        return Ok(json!({"cancelled": true}));
                    }
                    export_progress(
                        &channel,
                        format!("Preparing {}…", export_stem(&target.name)),
                        index,
                        steps,
                    );
                    let occurrences = picked_occurrences(&target.parts)?;
                    let mut frozen = prepare_export(
                        &core,
                        &target.workspace,
                        &target.revision,
                        "STL",
                        target.pose_version,
                        &occurrences,
                    )
                    .await?;
                    buffers.push(frozen.read_bytes().map_err(error_value_owned)?);
                    lease = Some(frozen);
                }
                if export_was_cancelled(&receive) {
                    return Ok(json!({"cancelled": true}));
                }
                let slices: Vec<&[u8]> = buffers.iter().map(Vec::as_slice).collect();
                let bytes = threemf::combine_binary_stls(&slices)
                    .map_err(|message| cadpad_core::Error::domain("INVALID_GEOMETRY", message))
                    .map_err(error_value_owned)?;
                prepared.push((
                    plate_stem(&targets),
                    PreparedExport::Bytes {
                        lease: lease.expect("at least two STL exports"),
                        bytes,
                    },
                    None,
                ));
            }
            targets.len()
        }
        _ => {
            let steps = targets.len() + 1;
            for (index, target) in targets.iter().enumerate() {
                if export_was_cancelled(&receive) {
                    return Ok(json!({"cancelled": true}));
                }
                export_progress(
                    &channel,
                    format!("Preparing {}…", export_stem(&target.name)),
                    index,
                    steps,
                );
                let occurrences = picked_occurrences(&target.parts)?;
                prepared.push((
                    target_stem(target),
                    PreparedExport::Mesh(
                        prepare_export(
                            &core,
                            &target.workspace,
                            &target.revision,
                            &format,
                            target.pose_version,
                            &occurrences,
                        )
                        .await?,
                    ),
                    None,
                ));
            }
            targets.len()
        }
    };
    if export_was_cancelled(&receive) {
        return Ok(json!({"cancelled": true}));
    }
    let extension = format.to_lowercase();
    let choose_total = choose_done + 1;
    export_progress(
        &channel,
        if prepared.len() == 1 {
            format!("Choose where to save the {format} file.")
        } else {
            format!("Choose a folder for {} {format} files.", prepared.len())
        },
        choose_done,
        choose_total,
    );
    if prepared.len() == 1 {
        let (stem, prepared_file, record_source) = prepared.pop().expect("one prepared export");
        let Some(path) = file_path(
            &app,
            &format!("Export {format}"),
            &[&extension],
            true,
            &format!("{stem}.{extension}"),
        )
        .await?
        else {
            return Ok(json!({"cancelled": true}));
        };
        if export_was_cancelled(&receive) {
            return Ok(json!({"cancelled": true}));
        }
        let name = path
            .file_name()
            .ok_or_else(|| dialog_error("Choose a file name for the export"))?
            .to_string_lossy()
            .into_owned();
        export_progress(
            &channel,
            format!("Saving {name}…"),
            choose_total,
            choose_total,
        );
        let saved_format = format.clone();
        let saved_path = path.clone();
        tauri::async_runtime::spawn_blocking(move || {
            write_prepared(prepared_file, &saved_format, path)
        })
        .await
        .map_err(dialog_error)?
        .map_err(error_value_owned)?;
        if format == "STL" {
            if let Some((workspace, revision)) = record_source {
                core.record_project_exports(&workspace, &revision, vec![saved_path])
                    .await;
            }
        }
        return Ok(json!({"names": [name], "format": format, "units": "mm"}));
    }
    let Some(directory) = folder_path(&app, &format!("Export {format} files")).await? else {
        return Ok(json!({"cancelled": true}));
    };
    if export_was_cancelled(&receive) {
        return Ok(json!({"cancelled": true}));
    }
    let file_total = prepared.len();
    export_progress(
        &channel,
        format!("Saving {file_total} files…"),
        0,
        file_total,
    );
    let saved_format = format.clone();
    let saved = tauri::async_runtime::spawn_blocking(
        move || -> cadpad_core::Result<Option<(Vec<String>, Vec<(Option<(String, String)>, PathBuf)>)>> {
            let mut names = Vec::with_capacity(prepared.len());
            let mut recorded = Vec::with_capacity(prepared.len());
            for (stem, prepared_file, record_source) in prepared {
                if export_was_cancelled(&receive) {
                    return Ok(None);
                }
                let path = unique_export_path(&directory, &stem, &extension);
                let name = path
                    .file_name()
                    .ok_or_else(|| {
                        cadpad_core::Error::domain("IO_ERROR", "Choose a file name for the export")
                    })?
                    .to_string_lossy()
                    .into_owned();
                write_prepared(prepared_file, &saved_format, path.clone())?;
                names.push(name);
                recorded.push((record_source, path));
            }
            Ok(Some((names, recorded)))
        },
    )
    .await
    .map_err(dialog_error)?
    .map_err(error_value_owned)?;
    match saved {
        Some((names, recorded)) => {
            if format == "STL" {
                for (record_source, path) in recorded {
                    if let Some((workspace, revision)) = record_source {
                        core.record_project_exports(&workspace, &revision, vec![path])
                            .await;
                    }
                }
            }
            Ok(json!({"names": names, "format": format, "units": "mm"}))
        }
        None => Ok(json!({"cancelled": true})),
    }
}
#[tauri::command]
pub async fn export(
    app: AppHandle,
    core: State<'_, Core>,
    workspace: String,
    revision: String,
    format: String,
    handle: Option<String>,
    pose_version: Option<u64>,
    channel: tauri::ipc::Channel<&'static str>,
) -> Result<Value, Value> {
    let format = export_format(&format)?.to_string();
    let frozen = if let Some(handle) = handle {
        if !matches!(format.as_str(), "STEP" | "STL")
            || !handle.ends_with(&format!(".{}", format.to_lowercase()))
        {
            return Err(
                json!({"code":"INVALID_REQUEST","message":"Invalid export format or artifact handle"}),
            );
        }
        core.freeze_export(&workspace, &revision, &handle)
            .await
            .map_err(error_value_owned)?
    } else {
        prepare_export(&core, &workspace, &revision, &format, pose_version, &[]).await?
    };
    let extension = format.to_lowercase();
    let _ = channel.send("choose-destination");
    let Some(path) = file_path(
        &app,
        &format!("Export {format}"),
        &[&extension],
        true,
        &format!("cadpad.{extension}"),
    )
    .await?
    else {
        return Ok(json!({"cancelled":true}));
    };
    let name = path
        .file_name()
        .ok_or_else(|| dialog_error("Choose a file name for the export"))?
        .to_string_lossy()
        .into_owned();
    let _ = channel.send("saving");
    let saved_format = format.clone();
    let saved_path = path.clone();
    tauri::async_runtime::spawn_blocking(move || write_frozen(frozen, &saved_format, path))
        .await
        .map_err(dialog_error)?
        .map_err(error_value_owned)?;
    if format == "STL" {
        core.record_project_exports(&workspace, &revision, vec![saved_path])
            .await;
    }
    Ok(json!({"name":name,"revision":revision,"format":format,"units":"mm"}))
}

#[tauri::command]
pub async fn workspaces(core: State<'_, Core>) -> Result<Value, Value> {
    let mut items = core.workspace_summaries().await;
    if let Some(items) = items.as_array_mut() {
        for item in items {
            if let Some(workspace) = item["workspace_id"].as_str() {
                if let Some(parent) = core.model_parent(workspace).await {
                    item["model_parent"] = json!(parent);
                }
            }
        }
    }
    Ok(items)
}
#[tauri::command]
pub async fn forget_workspace(core: State<'_, Core>, workspace: String) -> Result<(), Value> {
    core.forget_workspace(&workspace)
        .await
        .map_err(error_value_owned)
}
#[tauri::command]
pub async fn forget_workspaces(core: State<'_, Core>) -> Result<usize, Value> {
    core.forget_workspaces().await.map_err(error_value_owned)
}
#[tauri::command]
pub async fn switch_project(core: State<'_, Core>, workspace: String) -> Result<Value, Value> {
    core.focus_workspace(&workspace)
        .await
        .map_err(error_value_owned)?;
    project_with_imports(&core, &workspace).await
}

#[tauri::command]
pub async fn focus_project(core: State<'_, Core>, workspace: String) -> Result<(), Value> {
    core.focus_workspace(&workspace)
        .await
        .map_err(error_value_owned)
}

/// Show a project file or folder in Finder. A missing file reveals the nearest
/// existing directory. The path stays inside the saved project and symlinks are
/// not followed, so this cannot open a location outside the project folder.
fn reveal_target(root: &Path, relative: &str) -> Result<PathBuf, &'static str> {
    let relative = relative.trim().trim_matches('/');
    if relative.is_empty()
        || relative.len() > 1024
        || relative.contains(['\\', ':'])
        || relative.chars().any(char::is_control)
    {
        return Err("Choose a file inside this project");
    }
    let mut path = root.to_path_buf();
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err("Choose a file inside this project");
        }
        path.push(segment);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err("Project symlinks are not followed");
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                path.pop();
                return if path.starts_with(root) && path.is_dir() {
                    Ok(path)
                } else {
                    Err("This file is not in the project folder")
                };
            }
            Err(_) => return Err("This file is not in the project folder"),
        }
    }
    Ok(path)
}

#[tauri::command]
pub async fn create_project_directory(
    core: State<'_, Core>,
    workspace: String,
    path: String,
) -> Result<Value, Value> {
    core.create_directory(workspace, path)
        .await
        .map(|path| json!({ "path": path }))
        .map_err(error_value_owned)
}

#[tauri::command]
pub async fn create_project_model(
    core: State<'_, Core>,
    workspace: String,
    path: String,
    name: Option<String>,
) -> Result<Value, Value> {
    core.create_model(workspace, path, name)
        .await
        .map(|path| json!({ "path": path }))
        .map_err(error_value_owned)
}

/// Add a file dropped on the Explorer. The webview has the file's bytes but not
/// its path, so they arrive as the raw body, with the other arguments as JSON in
/// the `cadpad-file` header.
#[tauri::command]
pub async fn add_project_file(
    core: State<'_, Core>,
    request: tauri::ipc::Request<'_>,
) -> Result<Value, Value> {
    #[derive(Deserialize)]
    struct Target {
        workspace: String,
        folder: String,
        name: String,
    }
    let target: Target = request
        .headers()
        .get("cadpad-file")
        .and_then(|header| serde_json::from_slice(header.as_bytes()).ok())
        .ok_or_else(|| dialog_error("Missing file name"))?;
    let bytes = match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes) => bytes.clone(),
        // Tauri's fallback transport sends the bytes as a JSON array.
        tauri::ipc::InvokeBody::Json(value) => {
            serde_json::from_value(value.clone()).map_err(dialog_error)?
        }
    };
    core.add_model_file(&target.workspace, &target.folder, &target.name, bytes)
        .await
        .map(|path| json!({ "path": path }))
        .map_err(error_value_owned)
}

#[tauri::command]
pub async fn rename_project_model(
    core: State<'_, Core>,
    workspace: String,
    path: String,
    name: String,
) -> Result<(), Value> {
    core.rename_model(&workspace, path, &name)
        .await
        .map_err(error_value_owned)
}

#[tauri::command]
pub async fn trash_project_model(
    core: State<'_, Core>,
    workspace: String,
    path: String,
) -> Result<Value, Value> {
    core.trash_model(&workspace, path)
        .await
        .map(|trashed| json!(trashed))
        .map_err(error_value_owned)
}

#[tauri::command]
pub async fn restore_project_model(
    core: State<'_, Core>,
    workspace: String,
    trash: String,
    path: String,
) -> Result<Value, Value> {
    core.restore_model(&workspace, trash, path)
        .await
        .map(|path| json!({ "path": path }))
        .map_err(error_value_owned)
}

#[tauri::command]
pub async fn clean_project_trash(core: State<'_, Core>, workspace: String) -> Result<(), Value> {
    core.clean_trash(&workspace)
        .await
        .map_err(error_value_owned)
}

#[tauri::command]
pub async fn project_trash_count(
    core: State<'_, Core>,
    workspace: String,
) -> Result<usize, Value> {
    core.trash_count(&workspace)
        .await
        .map_err(error_value_owned)
}

#[tauri::command]
pub async fn empty_project_trash(
    core: State<'_, Core>,
    workspace: String,
) -> Result<usize, Value> {
    core.empty_trash(&workspace)
        .await
        .map_err(error_value_owned)
}

#[tauri::command]
pub async fn missing_project_files(
    core: State<'_, Core>,
    workspace: String,
    paths: Vec<String>,
) -> Result<Vec<String>, Value> {
    core.missing_files(&workspace, paths)
        .await
        .map_err(error_value_owned)
}

#[tauri::command]
pub async fn undo_time(core: State<'_, Core>, workspace: String) -> Result<Option<u64>, Value> {
    core.undo_time(&workspace).await.map_err(error_value_owned)
}

#[tauri::command]
pub async fn reveal_in_finder(
    core: State<'_, Core>,
    workspace: String,
    path: String,
) -> Result<(), Value> {
    let root = core
        .project_directory(&workspace)
        .await
        .map_err(error_value_owned)?;
    let target = reveal_target(&root, &path)
        .map_err(|message| json!({"code": "INVALID_REQUEST", "message": message}))?;
    #[cfg(not(target_os = "macos"))]
    return tauri::async_runtime::spawn_blocking(move || cadpad_core::shell::reveal(&target))
        .await
        .map_err(dialog_error)?
        .map_err(|error| dialog_error(format!("Could not open the file manager: {error}")));
    // The click is delivered while AppKit is still tracking the context menu.
    // `open -R` during that loop loses: dismissing the menu reactivates Cadpad
    // and covers the Finder window. Wait until tracking has finished.
    #[cfg(target_os = "macos")]
    let status = tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(&target)
            .status()
    })
    .await
    .map_err(dialog_error)?
    .map_err(dialog_error)?;
    #[cfg(target_os = "macos")]
    if status.success() {
        Ok(())
    } else {
        Err(dialog_error("Could not reveal this file in Finder"))
    }
}

#[tauri::command]
pub async fn export_cadpack(
    app: AppHandle,
    core: State<'_, Core>,
    workspace: String,
    entry: Option<String>,
    path: Option<PathBuf>,
) -> Result<Value, Value> {
    let project = core
        .get_project(&workspace)
        .await
        .map_err(error_value_owned)?;
    let directory = core
        .project_directory(&workspace)
        .await
        .map_err(error_value_owned)?;
    let entry = entry
        .filter(|value| !value.trim().is_empty())
        .or_else(|| native_project_entry(&project).map(str::to_owned))
        .or_else(|| {
            project
                .pointer("/model_entry/entry")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            project
                .get("entry_point")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .ok_or_else(|| dialog_error("This project has no model to share"))?;
    let destination = if let Some(path) = path {
        path
    } else {
        let stem = project
            .get("name")
            .and_then(Value::as_str)
            .map(export_stem)
            .filter(|stem| !stem.is_empty())
            .or_else(|| {
                directory
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(export_stem)
            })
            .unwrap_or_else(|| "project".into());
        let name = format!("{stem}.cadpack");
        let Some(path) =
            file_path(&app, "Share or export project", &["cadpack"], true, &name).await?
        else {
            return Ok(json!({"cancelled": true}));
        };
        path
    };
    let destination = if destination.extension().is_some() {
        destination
    } else {
        destination.with_extension("cadpack")
    };
    let report = tauri::async_runtime::spawn_blocking(move || {
        cadpad_core::cadpack::export_folder_archive(&directory, &entry, &destination)
    })
    .await
    .map_err(dialog_error)?
    .map_err(error_value_owned)?;
    let mut value = serde_json::to_value(&report).map_err(dialog_error)?;
    if let Some(name) = report.path.file_name().and_then(|name| name.to_str()) {
        value["name"] = json!(name);
    }
    Ok(value)
}

#[tauri::command]
pub async fn inspect_cadpack(path: PathBuf) -> Result<Value, Value> {
    let inspection = tauri::async_runtime::spawn_blocking(move || {
        cadpad_core::cadpack::inspect_archive_file(&path)
    })
    .await
    .map_err(dialog_error)?
    .map_err(error_value_owned)?;
    serde_json::to_value(&inspection).map_err(dialog_error)
}

#[tauri::command]
pub async fn unpack_cadpack(
    app: AppHandle,
    path: PathBuf,
    destination: Option<PathBuf>,
    replace: Option<bool>,
) -> Result<Value, Value> {
    let destination = if let Some(destination) = destination {
        destination
    } else {
        let Some(destination) = folder_path(&app, "Choose a folder for the shared project").await?
        else {
            return Ok(json!({"cancelled": true}));
        };
        destination
    };
    let options = if replace.unwrap_or(false) {
        cadpad_core::cadpack::UnpackOptions::replace()
    } else {
        cadpad_core::cadpack::UnpackOptions::fail()
    };
    let report = tauri::async_runtime::spawn_blocking(move || {
        cadpad_core::cadpack::unpack_archive_file(&path, &destination, options)
    })
    .await
    .map_err(dialog_error)?
    .map_err(error_value_owned)?;
    let mut value = serde_json::to_value(&report).map_err(dialog_error)?;
    if let Some(name) = report
        .destination
        .file_name()
        .and_then(|name| name.to_str())
    {
        value["name"] = json!(name);
    }
    Ok(value)
}

#[cfg(test)]
mod import_tests {
    use super::*;
    #[test]
    fn combined_import_routes_supported_extensions() {
        for name in ["part.step", "part.stp", "part.STEP", "part.StP"] {
            assert_eq!(import_kind(name).unwrap(), ImportKind::Step);
        }
        for name in ["mesh.stl", "mesh.STL", "mesh.StL"] {
            assert_eq!(import_kind(name).unwrap(), ImportKind::Stl);
        }
        assert!(import_kind("model.obj").is_err());
        assert!(import_kind("model").is_err());
    }
    #[test]
    fn native_projects_route_imports_to_native_core_methods() {
        let native = json!({"entry_point":"model.cadpad","model_entry":{"entry":"cad/rotor.cadpad","builder":"$native"}});
        assert_eq!(native_project_entry(&native), Some("cad/rotor.cadpad"));
        let root_native = json!({"entry_point":"bracket.cadpad","model_entry":null});
        assert_eq!(native_project_entry(&root_native), Some("bracket.cadpad"));
        let legacy = json!({"entry_point":"model.py","model_entry":{"entry":"model.py","builder":"body"}});
        assert_eq!(native_project_entry(&legacy), None, "legacy Python keeps the CadQuery import path");
    }
    #[test]
    fn generated_geometry_picks_first_step_or_stl_asset() {
        use base64::Engine;
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let generation = json!({
            "source": "show(import_step(\"assets/generated.step\"))",
            "assets": [
                {"path": "assets/readme.txt", "content_base64": encode(b"text")},
                {"path": "assets/Generated.STL", "content_base64": encode(b"solid")},
                {"path": "assets/generated.step", "content_base64": encode(b"ISO")},
            ],
        });
        let (name, kind, bytes) = pick_generated_geometry(&generation, "job-1234/../x").unwrap();
        assert_eq!(name, "generated-job-1234x.stl");
        assert_eq!(kind, ImportKind::Stl);
        assert_eq!(bytes, b"solid");
        let step = json!({"assets": [{"path": "a/b.STP", "content_base64": encode(b"ISO")}]});
        let (name, kind, _) = pick_generated_geometry(&step, "").unwrap();
        assert!(name.starts_with("generated-") && name.ends_with(".step"), "{name}");
        assert_eq!(kind, ImportKind::Step);
        let (other, _, _) = pick_generated_geometry(&step, "member-b").unwrap();
        assert_eq!(other, "generated-member-b.step");
    }
    #[test]
    fn generation_without_step_or_stl_is_a_domain_error() {
        for generation in [
            json!({"source": "show(box())"}),
            json!({"source": "x", "assets": []}),
            json!({"assets": [{"path": "assets/preview.png", "content_base64": ""}]}),
        ] {
            let error = pick_generated_geometry(&generation, "job").unwrap_err();
            assert_eq!(error["code"], "NO_GEOMETRY");
        }
    }
    #[test]
    fn export_names_drop_paths_and_format_extensions() {
        assert_eq!(export_stem("parts/Brake Caliper.step"), "Brake Caliper");
        assert_eq!(export_stem("../wheel.STL"), "wheel");
        assert_eq!(export_stem("a/b/pin.3mf"), "pin");
        assert_eq!(export_stem("model.py"), "model-py");
        assert_eq!(export_stem(".."), "model");
        assert_eq!(export_stem("a/b/"), "b");
    }
    #[test]
    fn part_export_stems_dedupe_matching_names_and_fallback_to_instance_id() {
        let same = PlatePartSpec {
            instance_id: "gear_1".into(),
            name: "Gear".into(),
        };
        assert_eq!(part_export_stem("gear", &same), "gear");
        let distinct = PlatePartSpec {
            instance_id: "lid_1".into(),
            name: "Lid".into(),
        };
        assert_eq!(part_export_stem("Box", &distinct), "Box-Lid");
        let unnamed = PlatePartSpec {
            instance_id: "pin_2".into(),
            name: "".into(),
        };
        assert_eq!(part_export_stem("Box", &unnamed), "Box-pin_2");
        assert_eq!(ExportGrouping::default(), ExportGrouping::Separate);
        assert_eq!(
            serde_json::from_str::<ExportGrouping>(r#""combined""#).unwrap(),
            ExportGrouping::Combined
        );
        let target: ExportTarget = serde_json::from_value(json!({
            "workspace": "ws",
            "revision": "r1",
            "name": "Box",
            "poseVersion": 3,
        }))
        .unwrap();
        assert_eq!(target.pose_version, Some(3));
        assert!(!target.partial);
    }
}

#[cfg(test)]
mod reveal_tests {
    use super::reveal_target;
    use std::fs;

    #[test]
    fn reveal_stays_inside_the_project_and_falls_back_to_the_directory() {
        let root = tempfile::tempdir().unwrap();
        let cad = root.path().join("cad");
        fs::create_dir(&cad).unwrap();
        fs::write(cad.join("brake.py"), b"print('brake')").unwrap();

        assert_eq!(
            reveal_target(root.path(), "cad/brake.py").unwrap(),
            cad.join("brake.py")
        );
        assert_eq!(reveal_target(root.path(), "cad/missing.py").unwrap(), cad);
        assert_eq!(
            reveal_target(root.path(), "cad/missing/deeper.py").unwrap(),
            cad
        );
        assert_eq!(reveal_target(root.path(), "cad").unwrap(), cad);
        assert_eq!(
            reveal_target(root.path(), "/cad/brake.py").unwrap(),
            cad.join("brake.py")
        );
        assert!(reveal_target(root.path(), "cad/brake.py/extra").is_err());
        for path in [
            "",
            "..",
            "../secret",
            "cad/../../etc",
            "cad/../secret",
            r"cad\brake.py",
        ] {
            assert!(reveal_target(root.path(), path).is_err(), "{path}");
        }

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", root.path().join("link")).unwrap();
            assert!(reveal_target(root.path(), "link").is_err());
            assert!(reveal_target(root.path(), "link/passwd").is_err());
        }
    }
}

pub async fn project_with_imports(core: &Core, workspace: &str) -> Result<Value, Value> {
    let mut project = core
        .get_project(workspace)
        .await
        .map_err(error_value_owned)?;
    if let Some(parent) = core.model_parent(workspace).await {
        project["model_parent"] = json!(parent);
        project["model_source_dirty"] = json!(core.model_source_dirty(workspace).await);
    }
    if project["model"]["parts"]
        .as_array()
        .is_some_and(|parts| parts.is_empty())
    {
        if let Ok(directory) = core.project_directory(workspace).await {
            if let Ok(entries) = std::fs::read_dir(directory) {
                let mut paths = entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| path.is_file() && import_kind(&path.to_string_lossy()).is_ok())
                    .map(|path| path.to_string_lossy().to_string())
                    .collect::<Vec<_>>();
                paths.sort();
                project["import_candidates"] = json!(paths);
            }
        }
    }
    Ok(project)
}
