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

/// Finds the engine and models and starts llama.cpp in the background.
fn start_ai(app: &AppHandle) -> ai::AiState {
    let data = match app.path().app_data_dir() {
        Ok(d) => d.join("ai"),
        Err(e) => return ai::AiState(Err(e.to_string())),
    };
    let res = app.path().resource_dir().ok();
    let started = ai::engine::Paths::locate(data, res).and_then(ai::Ai::start);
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
            ai::ai_status,
            ai::ai_narrate,
            ai::ai_prewarm,
            ai::ai_epilogue,
            ai::ai_opening,
            ai::ai_new_life,
            ai::ai_dev_kill,
            ai::ai_cancel,
            ai::ai_director,
            ai::ai_author,
            ai::ai_embed,
            ai::ai_recall,
            ai::ai_story_open,
            ai::ai_story_close,
            ai::ai_story_delete,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            tauri::async_runtime::block_on(stop_ai(app));
        }
    });
}
