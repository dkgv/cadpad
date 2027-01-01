//! The menu bar on Windows and Linux. Settings are under File with Exit or Quit,
//! About is under Help, and every entry has an access key for Alt.
//!
//! Commands, their state and their events are the same as on macOS. The page
//! draws the menu in its header (`menu-bar.tsx`) from the items kept here.
use super::*;
use serde::Serialize;

pub struct HeaderMenu(Vec<Submenu<Wry>>);

#[derive(Default, Serialize)]
pub struct MenuEntry {
    /// The command to run. Empty for submenus and separators.
    id: String,
    /// Label with `&` before its access key. Empty for a separator.
    text: String,
    enabled: bool,
    /// Whether it is ticked, for items that can be.
    #[serde(skip_serializing_if = "Option::is_none")]
    checked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    items: Option<Vec<MenuEntry>>,
}

fn entries(menu: &Submenu<Wry>) -> tauri::Result<MenuEntry> {
    let command = |id: &tauri::menu::MenuId| {
        id.as_ref()
            .strip_prefix("cadpad.")
            .unwrap_or_default()
            .to_owned()
    };
    let items = menu
        .items()?
        .iter()
        .map(|item| {
            Ok(match item {
                MenuItemKind::Submenu(menu) => entries(menu)?,
                MenuItemKind::MenuItem(item) => MenuEntry {
                    id: command(item.id()),
                    text: item.text()?,
                    enabled: item.is_enabled()?,
                    ..Default::default()
                },
                MenuItemKind::Check(item) => MenuEntry {
                    id: command(item.id()),
                    text: item.text()?,
                    enabled: item.is_enabled()?,
                    checked: Some(item.is_checked()?),
                    ..Default::default()
                },
                _ => MenuEntry::default(),
            })
        })
        .collect::<tauri::Result<_>>()?;
    Ok(MenuEntry {
        text: menu.text()?,
        enabled: true,
        items: Some(items),
        ..Default::default()
    })
}

/// The menus as they are now, for the page's header.
#[tauri::command]
pub fn header_menu(menu: State<'_, HeaderMenu>) -> Result<Vec<MenuEntry>, String> {
    menu.0
        .iter()
        .map(entries)
        .collect::<tauri::Result<_>>()
        .map_err(|error| error.to_string())
}

/// The user chose this item in the header menu.
#[tauri::command]
pub fn choose_menu_item(app: AppHandle, id: &str) {
    if !handle(&app, id) {
        send(&app, id);
    }
}

type Item<'a> = &'a dyn tauri::menu::IsMenuItem<Wry>;

pub fn install(app: &mut tauri::App) -> tauri::Result<()> {
    let app = &*app;
    let mut actions = HashMap::new();
    let mut action = |id: &'static str, label: &str| -> tauri::Result<MenuItem<Wry>> {
        let item = MenuItem::with_id(app, format!("cadpad.{id}"), label, true, None::<&str>)?;
        actions.insert(id, item.clone());
        Ok(item)
    };
    let check = |id: &str, label: &str, on: bool| {
        CheckMenuItem::with_id(app, format!("cadpad.{id}"), label, true, on, None::<&str>)
    };
    let menu = |label: &str, items: &[Item]| Submenu::with_items(app, label, true, items);
    let line = || PredefinedMenuItem::separator(app);

    let export = menu(
        "&Export",
        &[
            &action("export-step", "&STEP…")?,
            &action("export-stl", "S&TL…")?,
            &action("export-3mf", "&3MF…")?,
        ],
    )?;
    let recent = RecentProjects::new(menu("Open &Recent", &[])?, app)?;
    let leave = if cfg!(windows) { "E&xit" } else { "&Quit" };
    let file = menu(
        "&File",
        &[
            &action("new-model", "New &Model")?,
            &action("new-project", "&New Project")?,
            &line()?,
            &action("open", "&Open…")?,
            &recent.menu,
            &line()?,
            &action("save", "&Save")?,
            &action("save-as", "Save &As…")?,
            &line()?,
            &action("import", "&Import Model…")?,
            &action("model-from-image", "Model from Ima&ge…")?,
            &export,
            &action("publish", "&Publish to Hub…")?,
            &line()?,
            &action("settings", "Se&ttings…")?,
            &line()?,
            &action("close-tab", "&Close Tab")?,
            &action("exit", leave)?,
        ],
    )?;

    let undo = action("undo", "Undo Model Change")?;
    let command = |name: &str, label: &str| {
        MenuItem::with_id(
            app,
            format!("cadpad.edit:{name}"),
            label,
            true,
            None::<&str>,
        )
    };
    let edit = menu(
        "&Edit",
        &[
            &undo,
            &command("Redo", "&Redo")?,
            &line()?,
            &command("Cut", "Cu&t")?,
            &command("Copy", "&Copy")?,
            &command("Paste", "&Paste")?,
            &command("SelectAll", "Select &All")?,
        ],
    )?;

    let dimensions = check("dimensions", "Show &Dimensions", false)?;
    let grid = check("grid", "Show &Grid", true)?;
    let advanced = check("advanced", "&Advanced View Controls", false)?;
    let camera = menu(
        "&Camera",
        &[
            &action("iso", "&Isometric")?,
            &action("front", "&Front")?,
            &action("top", "&Top")?,
            &action("right", "&Right")?,
        ],
    )?;
    let selection = vec![
        ("face", check("select-face", "Pick &Faces", true)?),
        ("edge", check("select-edge", "Pick &Edges", false)?),
        ("part", check("select-part", "Pick &Objects", false)?),
    ];
    let fill_selection = check("select-fill", "Chain Faces to Edges", false)?;
    let selection_menu = menu(
        "&Select",
        &[
            &selection[0].1,
            &selection[1].1,
            &selection[2].1,
            &line()?,
            &fill_selection,
        ],
    )?;
    let scopes = vec![
        (
            "selected",
            check("scope-selected", "&Selected Object", true)?,
        ),
        (
            "pinned",
            check("scope-pinned", "&Pinned Dimensions", false)?,
        ),
        ("all", check("scope-all", "&All Visible Objects", false)?),
    ];
    let scope_menu = menu(
        "Dimension &Scope",
        &[&scopes[0].1, &scopes[1].1, &scopes[2].1],
    )?;
    let inspectors = vec![
        ("model", check("panel-model", "&Explorer", true)?),
        (
            "motion",
            check("panel-motion", "&Requirements Panel", false)?,
        ),
        ("assistant", check("panel-assistant", "&Assistant", false)?),
    ];
    let inspector = menu(
        "&Panels",
        &[&inspectors[0].1, &inspectors[1].1, &inspectors[2].1],
    )?;
    let view = menu(
        "&View",
        &[
            &action("fit", "&Fit Model")?,
            &camera,
            &dimensions,
            &scope_menu,
            &grid,
            &advanced,
            &line()?,
            &inspector,
            &line()?,
            &action("split-right", "Split Editor &Right")?,
            &action("split-down", "Split Editor D&own")?,
            &line()?,
            &action("fullscreen", "F&ull Screen")?,
        ],
    )?;
    let model = menu(
        "&Model",
        &[
            &selection_menu,
            &line()?,
            &action("isolate", "&Isolate Selected Part")?,
            &action("show-all", "Show &All Parts")?,
            &line()?,
            &action("rebuild", "&Rebuild Model")?,
        ],
    )?;
    let window = menu(
        "&Window",
        &[
            &action("next-tab", "&Next Tab")?,
            &action("previous-tab", "&Previous Tab")?,
        ],
    )?;
    let help = menu(
        "&Help",
        &[
            &action("check-updates", "Check for &Updates…")?,
            &line()?,
            &MenuItem::with_id(app, "cadpad.about", "&About Cadpad", true, None::<&str>)?,
        ],
    )?;
    // Never given to the window: Cadpad's header shows it, so the window has one
    // row for the menu and the toolbar. The page also runs the shortcuts.
    app.manage(HeaderMenu(vec![
        file.clone(),
        edit.clone(),
        view.clone(),
        model.clone(),
        window.clone(),
        help,
    ]));
    app.manage(NativeMenus {
        channel: Mutex::new(None),
        actions,
        dimensions,
        grid,
        advanced,
        inspectors,
        selection,
        fill_selection,
        scopes,
        submenus: vec![
            file,
            export,
            edit,
            view,
            camera,
            scope_menu,
            inspector,
            model,
            selection_menu,
            window.clone(),
        ],
        window_menu: window,
        recent: Mutex::new(recent),
        shortcuts: Mutex::new(HashMap::new()),
        documents: Mutex::new(OpenDocuments {
            separator: None,
            items: Vec::new(),
            signature: String::new(),
        }),
    });
    Ok(())
}

/// Commands that belong to the window, not to a document. True if handled.
pub fn handle(app: &AppHandle, action: &str) -> bool {
    let Some(window) = app.get_webview_window("main") else {
        return false;
    };
    #[cfg(target_os = "linux")]
    if let Some(command) = action.strip_prefix("edit:") {
        let command = command.to_owned();
        let _ = window.with_webview(move |webview| {
            use webkit2gtk::WebViewExt;
            webview.inner().execute_editing_command(&command);
        });
        return true;
    }
    #[cfg(windows)]
    if let Some(command) = action.strip_prefix("edit:") {
        press_edit_keys(command);
        return true;
    }
    if action == "about" {
        use tauri_plugin_dialog::DialogExt;
        app.dialog()
            .message(format!("Version {}", app.package_info().version))
            .title("Cadpad")
            .parent(&window)
            .show(|_| {});
        return true;
    }
    if action == "exit" {
        let _ = window.close();
        return true;
    }
    false
}

/// WebView2 has no call for its editing commands, so press their keys, as the
/// system's own Edit menu items do.
#[cfg(windows)]
fn press_edit_keys(command: &str) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_CONTROL,
    };
    let key = match command {
        "Redo" => b'Y',
        "Cut" => b'X',
        "Copy" => b'C',
        "Paste" => b'V',
        "SelectAll" => b'A',
        _ => return,
    } as u16;
    let press = |key, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        press(VK_CONTROL, 0),
        press(key, 0),
        press(key, KEYEVENTF_KEYUP),
        press(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    // SAFETY: the pointer and count describe `inputs`, which outlives the call.
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
}

/// Send a command to the page as if it had been chosen from the menu.
pub fn send(app: &AppHandle, action: &str) {
    if let Some(state) = app.try_state::<NativeMenus>()
        && let Some(channel) = state.channel.lock().unwrap().as_ref()
    {
        let _ = channel.send(action.to_string());
    }
}

/// The page saw a key press that belongs to a window command.
#[tauri::command]
pub fn window_command(window: tauri::WebviewWindow, command: &str) -> Result<(), String> {
    match command {
        "fullscreen" => window
            .is_fullscreen()
            .and_then(|on| window.set_fullscreen(!on)),
        "exit" => window.close(),
        _ => return Err("Unknown window command".into()),
    }
    .map_err(|error| error.to_string())
}
