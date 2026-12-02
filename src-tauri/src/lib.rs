/// Every engine line the backend prints also lands in the session log (logs.rs). Defined before
/// the modules so it stands in for the standard one everywhere in the crate.
macro_rules! eprintln {
    ($($t:tt)*) => { $crate::logs::line(&::std::format!($($t)*)) };
}

mod logs;
mod ai;
mod world;

use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager, RunEvent,
};

/// Bring WUPI back from the tray, still borderless fullscreen.
fn wake(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_fullscreen(true);
        let _ = window.set_focus();
    }
}

/// Saves the narrator's cache and stops llama.cpp.
async fn stop_ai(app: &AppHandle) {
    if let Some(state) = app.try_state::<ai::AiState>() {
        if let Ok(a) = &state.0 {
            a.shutdown().await;
        }
    }
}

/// Paw menu: Sleep hides WUPI into the system tray. The model stays loaded.
#[tauri::command]
fn app_sleep(window: tauri::Window) -> Result<(), String> {
    window.hide().map_err(|e| e.to_string())
}

/// Paw menu: Restart relaunches WUPI.
#[tauri::command]
async fn app_restart(app: AppHandle) {
    stop_ai(&app).await;
    app.restart();
}

/// Paw menu: Shutdown quits WUPI.
#[tauri::command]
fn app_quit(app: AppHandle) {
    app.exit(0);
}

/// Settings > Storage: writes the library backup the frontend put together (cards, Player Cards,
/// Codex and stories as JSON) to Documents\WUPI and shows the file. Returns where it went.
#[tauri::command]
fn app_export(app: AppHandle, name: String, json: String) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = app.path().document_dir().map_err(|e| e.to_string())?.join("WUPI");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let safe: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(80).collect();
    let path = dir.join(format!("{}.json", if safe.is_empty() { "wupi-library" } else { safe.as_str() }));
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    let _ = app.opener().reveal_item_in_dir(&path);
    Ok(path.display().to_string())
}

/// The frontend's side of the session log: errors, warnings and what the player does.
#[tauri::command]
fn app_log(level: String, message: String) {
    logs::line(&format!("[ui {level}] {message}"));
}

/// Finds the engine and models and starts llama.cpp in the background.
fn start_ai(app: &AppHandle) -> ai::AiState {
    let data = match app.path().app_data_dir() {
        Ok(d) => d.join("ai"),
        Err(e) => return ai::AiState(Err(e.to_string())),
    };
    let res = app.path().resource_dir().ok();
    let fallback = data.parent().map(std::path::Path::to_path_buf);
    let paths = ai::engine::Paths::locate(data, res);
    // Logs go in the WUPI folder (the one holding models\), so they're easy to find and send.
    // Where that can't be written (an installed copy under Program Files), they go in the app's
    // own data folder instead.
    let root = paths
        .as_ref()
        .ok()
        .and_then(|p| p.narrator_model.parent()?.parent().map(std::path::Path::to_path_buf))
        .or_else(|| std::env::current_exe().ok().and_then(|e| e.parent().map(std::path::Path::to_path_buf)));
    if !root.is_some_and(|r| logs::init(&r)) {
        if let Some(f) = fallback {
            logs::init(&f);
        }
    }
    let started = paths.and_then(ai::Ai::start);
    if let Err(e) = &started {
        eprintln!("[ai] not started: {e}");
    }
    ai::AiState(started)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let state = start_ai(app.handle());
            app.manage(state);

            let wake_item = MenuItem::with_id(app, "wake", "Wake", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Shutdown", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&wake_item, &quit_item])?;

            let mut tray = TrayIconBuilder::with_id("wupi")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "wake" => wake(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        wake(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_sleep,
            app_restart,
            app_quit,
            app_export,
            app_log,
            ai::ai_glance,
            ai::ai_info,
            ai::ai_clear_cache,
            ai::ai_open_folder,
            ai::ai_status,
            ai::ai_api_get,
            ai::ai_api_set,
            ai::ai_api_status,
            ai::ai_api_check,
            ai::ai_narrate,
            ai::ai_prewarm,
            ai::ai_untrack,
            ai::ai_epilogue,
            ai::ai_opening,
            ai::ai_new_life,
            ai::ai_dev_kill,
            ai::ai_cancel,
            ai::ai_director,
            ai::ai_author,
            ai::ai_embed,
            ai::ai_recall,
            ai::ai_recap,
            ai::ai_threads,
            ai::ai_scenario,
            ai::ai_story_open,
            ai::ai_story_close,
            ai::ai_story_delete,
            ai::wupi::ai_wupi,
            ai::wupi::ai_wupi_tool,
            ai::wupi::ai_wupi_help,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            tauri::async_runtime::block_on(stop_ai(app));
        }
    });
}
