use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager,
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

/// Paw menu: Sleep hides WUPI into the system tray.
#[tauri::command]
fn app_sleep(window: tauri::Window) -> Result<(), String> {
    window.hide().map_err(|e| e.to_string())
}

/// Paw menu: Restart relaunches WUPI.
#[tauri::command]
fn app_restart(app: AppHandle) {
    app.restart();
}

/// Paw menu: Shutdown quits WUPI.
#[tauri::command]
fn app_quit(app: AppHandle) {
    app.exit(0);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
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
        .invoke_handler(tauri::generate_handler![app_sleep, app_restart, app_quit])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
