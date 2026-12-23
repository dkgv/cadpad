//! Starting Cadpad on Windows and Linux: one running instance, and model files
//! passed as arguments by the file manager.
use crate::{files, menus};
use cadpad_core::{Core, portable};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{AppHandle, Manager, State, Wry};

/// The file to show, until the page asks for it.
#[derive(Default)]
pub struct RequestedFile(Mutex<Option<PathBuf>>);

/// Before the first window exists.
pub fn prepare() {
    #[cfg(windows)]
    if tauri::webview_version().is_err() {
        cadpad_core::shell::show_error(
            "Cadpad",
            "Cadpad needs Microsoft Edge WebView2, which is not installed.\n\nInstall the Evergreen Runtime from https://developer.microsoft.com/microsoft-edge/webview2/ and start Cadpad again.",
        );
        std::process::exit(1);
    }
    // WebKitGTK's fast renderer shows a blank window with NVIDIA's own driver.
    // Other drivers, and anyone who sets the variable, keep their setting.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none()
        && Path::new("/proc/driver/nvidia/version").exists()
    {
        // SAFETY: this runs first in `main`, before any other thread exists.
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }
}

/// The single-instance plugin comes first, so a second process ends before it
/// opens the workspaces of the first.
pub fn plugins(builder: tauri::Builder<Wry>) -> tauri::Builder<Wry> {
    use tauri_plugin_window_state::StateFlags;
    builder
        // Another launch can hand over its file before `setup` runs.
        .manage(RequestedFile::default())
        .plugin(tauri_plugin_single_instance::init(
            |app, args, directory| {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                }
                request(app, &args, Path::new(&directory));
            },
        ))
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED)
                .build(),
        )
}
pub fn setup(app: &tauri::App) {
    if let Ok(directory) = app.path().app_log_dir() {
        keep_log(&directory, &app.package_info().version.to_string());
    }
    let args: Vec<_> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    request(
        app.handle(),
        &args,
        &std::env::current_dir().unwrap_or_default(),
    );
}
const LOG: &str = "cadpad.log";

fn write_log(path: &Path, line: &str) {
    use std::io::Write;
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(log, "{seconds} {line}");
    }
}
/// A log a user can send: when Cadpad started, where in its code it crashed and
/// which builds failed. Messages can quote file names or model content, so only
/// source positions and error codes are written.
fn keep_log(directory: &Path, version: &str) {
    const MAX_BYTES: u64 = 1 << 20;
    let path = directory.join(LOG);
    if std::fs::create_dir_all(directory).is_err() {
        return;
    }
    if std::fs::metadata(&path).is_ok_and(|log| log.len() > MAX_BYTES) {
        let _ = std::fs::remove_file(&path);
    }
    let started = format!(
        "started Cadpad {version} on {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    write_log(&path, &started);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        if let Some(at) = panic.location() {
            // Only the file's name: build machines have their own folders.
            let file = at.file().rsplit(['/', '\\']).next().unwrap_or_default();
            write_log(&path, &format!("crashed at {file}:{}", at.line()));
        }
        previous(panic);
    }));
}
/// Write the error code of every failed build to the log.
pub fn log_failures(app: &AppHandle, core: &Core) {
    use tokio::sync::broadcast::error::RecvError;
    let Ok(path) = app
        .path()
        .app_log_dir()
        .map(|directory| directory.join(LOG))
    else {
        return;
    };
    let mut activity = core.subscribe_activity();
    tauri::async_runtime::spawn(async move {
        loop {
            match activity.recv().await {
                Ok(event) => {
                    if let Some(line) = event.job.as_ref().and_then(failure) {
                        write_log(&path, &line);
                    }
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
        }
    });
}
fn failure(job: &cadpad_core::Job) -> Option<String> {
    if job.state != cadpad_core::JobState::Failed {
        return None;
    }
    let code = job.diagnostics["code"]
        .as_str()
        .filter(|code| {
            code.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        })
        .unwrap_or("UNKNOWN");
    Some(format!("build failed: {code}"))
}
fn request(app: &AppHandle, args: &[String], directory: &Path) {
    if let Some(path) = model_argument(args, directory)
        && let Some(state) = app.try_state::<RequestedFile>()
    {
        *state.0.lock().unwrap() = Some(path);
        menus::standard::send(app, "open-requested");
    }
}
fn model_argument(args: &[String], directory: &Path) -> Option<PathBuf> {
    args.iter()
        .skip(1)
        .map(|arg| directory.join(arg))
        .find(|path| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("cadpad"))
                && path.is_file()
        })
}

/// Open the project that contains the requested file. Null if there is none.
#[tauri::command]
pub async fn open_requested_file(
    core: State<'_, Core>,
    requested: State<'_, RequestedFile>,
) -> Result<Value, Value> {
    let Some(path) = requested.0.lock().unwrap().take() else {
        return Ok(Value::Null);
    };
    let failed = |message: String| json!({"code": "IO_ERROR", "message": message});
    let path = path
        .canonicalize()
        .map_err(|error| failed(error.to_string()))?;
    let (directory, entry) = project_of(&path).map_err(failed)?;
    if portable::metadata_directory(&directory).map_err(|error| cadpad_core::error_value(&error))?
        == directory
    {
        portable::initialize_folder(&directory, &entry)
            .map_err(|error| cadpad_core::error_value(&error))?;
    }
    let mut reply = files::open_directory(&core, directory).await?;
    reply["entry"] = json!(entry);
    Ok(reply)
}
/// The nearest folder above the file that is a Cadpad project, or else the
/// file's own folder, and the file's name in it.
fn project_of(file: &Path) -> Result<(PathBuf, String), String> {
    let parent = file.parent().ok_or("This file has no folder")?;
    let directory = parent
        .ancestors()
        .find(|folder| folder.join(".cadpad/project.json").is_file())
        .unwrap_or(parent);
    let entry = file
        .strip_prefix(directory)
        .map_err(|error| error.to_string())?
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .ok_or("This file name is not valid text")?
        .join("/");
    Ok((directory.to_path_buf(), entry))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_says_where_it_crashed_but_not_what_the_message_was() {
        let temp = tempfile::tempdir().unwrap();
        keep_log(temp.path(), "1.2.3");
        let _ = std::thread::spawn(|| panic!("secret-part.cadpad")).join();
        let _ = std::panic::take_hook();
        let log = std::fs::read_to_string(temp.path().join("cadpad.log")).unwrap();
        assert!(log.contains("started Cadpad 1.2.3"), "{log}");
        assert!(log.contains("crashed at launch.rs:"), "{log}");
        assert!(!log.contains("secret-part"), "{log}");
    }

    #[test]
    fn a_failed_build_is_logged_by_its_code_alone() {
        let job = |state: &str, code: &str| -> cadpad_core::Job {
            serde_json::from_value(json!({
                "id": "j", "draft_id": "d", "actor": "test", "state": state,
                "diagnostics": {"code": code, "message": "secret-part"},
            }))
            .unwrap()
        };
        assert_eq!(
            failure(&job("failed", "WORKER_EXIT")).unwrap(),
            "build failed: WORKER_EXIT"
        );
        assert_eq!(
            failure(&job("failed", "secret part")).unwrap(),
            "build failed: UNKNOWN"
        );
        assert_eq!(failure(&job("succeeded", "")), None);
    }

    #[test]
    fn a_model_argument_opens_its_own_project() {
        let temp = tempfile::tempdir().unwrap();
        let nested = temp.path().join("project/parts");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir(temp.path().join("project/.cadpad")).unwrap();
        std::fs::write(temp.path().join("project/.cadpad/project.json"), "{}").unwrap();
        std::fs::write(nested.join("arm.cadpad"), "").unwrap();
        let args = ["Cadpad", "--flag", "missing.cadpad", "arm.cadpad"].map(String::from);
        let file = model_argument(&args, &nested).unwrap();
        assert_eq!(file, nested.join("arm.cadpad"));
        assert_eq!(
            project_of(&file).unwrap(),
            (temp.path().join("project"), "parts/arm.cadpad".into())
        );
        let loose = temp.path().join("loose.cadpad");
        std::fs::write(&loose, "").unwrap();
        assert_eq!(
            project_of(&loose).unwrap(),
            (temp.path().to_path_buf(), "loose.cadpad".into())
        );
    }
}
