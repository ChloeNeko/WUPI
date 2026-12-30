// The world's SQL rows come back as plain tuples and its rules take the scene's facts as they
// are; wrapping either in types made only for these two lints would add code, not clarity.
#![allow(clippy::too_many_arguments, clippy::type_complexity)]

/// Every engine line the backend prints also lands in the session log (logs.rs). Defined before
/// the modules so it stands in for the standard one everywhere in the crate.
macro_rules! eprintln {
    ($($t:tt)*) => { $crate::logs::line(&::std::format!($($t)*)) };
}

mod logs;
mod ai;
mod backup;
mod folder;
mod setup;
mod single;
mod store;
mod update;
mod world;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, RunEvent,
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
pub(crate) async fn stop_ai(app: &AppHandle) {
    if let Some(state) = app.try_state::<ai::AiState>() && let Ok(a) = state.get() {
        a.shutdown().await;
    }
}

/// The first-run setup or Settings > Local changed how WUPI runs its AI: the engine stops (its
/// story cache saved) and starts again on what's chosen now. Returns why it couldn't, if so.
#[tauri::command]
async fn ai_reload(app: AppHandle) -> Result<(), String> {
    eprintln!("[ai] starting again on what's set up now");
    let state = app.state::<ai::AiState>();
    if let Ok(old) = state.replace(Err("WUPI's AI is starting again".into())) {
        old.shutdown().await;
    }
    let started = ai_for(&app);
    if let Err(e) = &started {
        eprintln!("[ai] not started: {e}");
    }
    // Online Only, or back from it, changes which calls the API takes: connect for that.
    ai::api::recheck(false);
    let _ = state.replace(started.clone());
    started.map(|_| ())
}

/// The window has been shown once (it starts hidden, so the launch never flashes white).
static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Shows the window, borderless fullscreen, the first time. Later calls do nothing, so the tray's
/// Sleep stays asleep.
fn show_first(app: &AppHandle) {
    if !SHOWN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        wake(app);
    }
}

/// The page is listening for requests to close (app_ready).
static SAVE_READY: AtomicBool = AtomicBool::new(false);

/// Which request to close is the newest, and the newest one the page has answered.
static CLOSE_ASKED: AtomicU64 = AtomicU64::new(0);
static CLOSE_HEARD: AtomicU64 = AtomicU64::new(0);
/// How long the page has to answer one. It answers at once and then saves, so this only runs out
/// on a page that's frozen, gone, or stuck on closing already.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

/// Whether close request `id` still waits for the page's answer. An older one never does: the
/// newest asks for both.
fn unheard(id: u64, asked: u64, heard: u64) -> bool {
    id == asked && heard < id
}

/// The window's close button or the tray's Shutdown: the page saves what's open and quits
/// (system.ts). WUPI can always be closed: when the page doesn't answer, the player is asked.
fn request_shutdown(app: &AppHandle) {
    if !SAVE_READY.load(Ordering::Acquire) {
        app.exit(0);
        return;
    }
    wake(app);
    let id = CLOSE_ASKED.fetch_add(1, Ordering::SeqCst) + 1;
    if let Err(e) = app.emit("wupi-save-and-quit", ()) {
        eprintln!("[save] couldn't request shutdown: {e}");
        ask_to_close(app, "WUPI's window isn't responding.", false);
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(CLOSE_WAIT);
        if unheard(id, CLOSE_ASKED.load(Ordering::SeqCst), CLOSE_HEARD.load(Ordering::SeqCst)) {
            ask_to_close(&app, "WUPI's window isn't responding.", false);
        }
    });
}

/// Asks whether to close (or restart) without saving. Windows' own box, not one on the page,
/// which may be frozen or held still while something saves.
fn ask_to_close(app: &AppHandle, why: &str, restart: bool) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    static ASKING: AtomicBool = AtomicBool::new(false);
    if ASKING.swap(true, Ordering::SeqCst) {
        return;
    }
    eprintln!("[save] asking whether to {} anyway: {why}", if restart { "restart" } else { "close" });
    wake(app);
    let what = if restart { "Restart" } else { "Close" };
    let mut ask = app
        .dialog()
        .message(format!("{why}\n\n{what} WUPI anyway? Anything that isn't saved yet will be lost."))
        .title("WUPI")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::YesNo);
    if let Some(window) = app.get_webview_window("main") {
        ask = ask.parent(&window);
    }
    let app = app.clone();
    ask.show(move |yes| {
        ASKING.store(false, Ordering::SeqCst);
        eprintln!("[save] the player chose to {}", if yes { "go ahead" } else { "stay" });
        if !yes {
            return;
        }
        if restart {
            tauri::async_runtime::spawn(app_restart(app));
        } else {
            app.exit(0);
        }
    });
}

/// The page is there and closing WUPI (main.tsx).
#[tauri::command]
fn app_close_heard() {
    CLOSE_HEARD.store(CLOSE_ASKED.load(Ordering::SeqCst), Ordering::SeqCst);
}

/// The page couldn't save everything before closing or restarting: the player decides.
#[tauri::command]
fn app_close_ask(app: AppHandle, why: String, restart: bool) {
    ask_to_close(&app, &why, restart);
}

/// The page is running (main.tsx): the window can appear, already dark, and the app fades in
/// over it (index.html).
#[tauri::command]
fn app_ready(app: AppHandle) {
    SAVE_READY.store(true, Ordering::Release);
    show_first(&app);
}

/// Paw menu: Sleep hides WUPI into the system tray. The model stays loaded.
#[tauri::command]
fn app_sleep(window: tauri::Window) -> Result<(), String> {
    window.hide().map_err(|e| e.to_string())
}

/// Paw menu: Restart relaunches WUPI (on the new version, when an update was set to install on
/// closing).
#[tauri::command]
async fn app_restart(app: AppHandle) {
    stop_ai(&app).await;
    update::install_on_exit(&app, true);
    app.restart();
}

/// Paw menu: Shutdown quits WUPI.
#[tauri::command]
fn app_quit(app: AppHandle) {
    app.exit(0);
}

/// The frontend's side of the session log: errors, warnings and what the player does. Kept on
/// the window's thread so the page's lines land in the order it sent them.
#[tauri::command]
fn app_log(level: String, message: String) {
    logs::line(&format!("[ui {level}] {message}"));
}

/// Starts the session log in the WUPI folder's Logs, so it's easy to find and send.
fn start_logs() {
    logs::init(folder::root());
}

/// Starts the AI on what the setup chose: online only (no local engine), or the engine and models
/// chosen, or a WUPI folder's own.
fn ai_for(app: &AppHandle) -> Result<std::sync::Arc<ai::Ai>, String> {
    let data = folder::data();
    let s = setup::Setup::load(app);
    // The API's settings load first, so they can be set up before any model is.
    ai::api::set_online_only(s.online_only());
    let _ = std::fs::create_dir_all(&data);
    ai::api::init(&data);
    ai::local::init(&data);
    ai::prompts::init(&data);
    ai::phrases::init(&data);
    let paths = if s.online_only() {
        Ok(ai::engine::Paths::online(data))
    } else {
        ai::engine::Paths::resolve(data, app.path().resource_dir().ok(), s.chosen())
    };
    paths.and_then(ai::Ai::start)
}

/// Starts llama.cpp in the background, or notes why it can't (not set up yet).
fn start_ai(app: &AppHandle) -> ai::AiState {
    let started = ai_for(app);
    if let Err(e) = &started {
        eprintln!("[ai] not started: {e}");
    }
    ai::AiState::new(started)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Before migration, a cache restore or the engine: two of them in one folder would fight.
    let Some(_instance) = single::enter(folder::root()) else { return };
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // Everything WUPI keeps lives in its own folder (folder.rs). What an older WUPI left
            // in AppData moves in first, before the log, the AI or the window open any of it.
            let moved = folder::migrate(app.handle());
            // Before the AI starts, so its first connection check can tell the page.
            ai::api::set_app(app.handle().clone());
            start_logs();
            moved.iter().for_each(|m| logs::line(m));
            logs::line(&format!("[folder] {}", folder::root().display()));
            // Before the AI opens the models.
            setup::tidy_models(app.handle()).iter().for_each(|n| logs::line(n));
            // A restore that was cut off is settled before the AI or the page opens a story.
            backup::recover(&folder::data()).iter().for_each(|n| logs::line(n));

            let state = start_ai(app.handle());
            app.manage(state);
            update::manage(app.handle());
            backup::auto::keep(app.handle().clone());

            // The window is made here, not from the config, so its browser storage (cards,
            // stories, preferences) is in the folder too, not in AppData. After the AI's state,
            // which the page asks for as soon as it loads.
            let config = app.config().app.windows.first().cloned().ok_or("no window in tauri.conf.json")?;
            tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?.data_directory(folder::webview()).build()?;
            // It starts hidden and the page shows it once it has drawn (app_ready). Should the
            // page never say so, it appears anyway rather than leave WUPI invisible.
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(6));
                show_first(&handle);
            });

            let handle = app.handle().clone();
            single::listen(move || wake(&handle));

            let wake_item = MenuItem::with_id(app, "wake", "Wake", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Shutdown", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&wake_item, &quit_item])?;

            let mut tray = TrayIconBuilder::with_id("wupi")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "wake" => wake(app),
                    "quit" => request_shutdown(app),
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
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main" && SAVE_READY.load(Ordering::Acquire)
            {
                api.prevent_close();
                request_shutdown(window.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![
            app_ready,
            app_sleep,
            app_restart,
            app_quit,
            app_close_heard,
            app_close_ask,
            backup::app_backup,
            backup::app_restore,
            backup::auto::app_backup_status,
            backup::auto::app_backup_damaged,
            backup::auto::app_backup_story,
            app_log,
            ai_reload,
            setup::setup_status,
            setup::setup_engine,
            setup::setup_stable,
            setup::setup_model,
            setup::setup_model_use,
            setup::setup_model_pick,
            setup::setup_sampler_defaults,
            setup::setup_cancel,
            setup::setup_discard,
            setup::setup_save,
            setup::setup_tour_done,
            setup::setup_imported,
            store::store_list,
            store::store_put,
            store::store_delete,
            store::store_bin,
            store::store_restore,
            store::story_save_text,
            store::store_prefs,
            store::store_set_prefs,
            setup::setup_system,
            update::app_update_check,
            update::app_update_install,
            update::app_update_on_exit,
            ai::ai_glance,
            ai::ai_info,
            ai::ai_clear_cache,
            ai::ai_open_folder,
            ai::ai_status,
            ai::ai_api_get,
            ai::ai_api_set,
            ai::ai_api_status,
            ai::ai_api_notice,
            ai::ai_api_check,
            ai::ai_api_models,
            ai::ai_api_profiles,
            ai::ai_api_profile_use,
            ai::ai_api_profile_delete,
            ai::ai_local_get,
            ai::ai_local_set,
            ai::ai_prompts,
            ai::ai_prompts_set,
            ai::prompts::ai_prompt_write,
            ai::prompts::ai_prompts_design,
            ai::ai_nudge_read,
            ai::ai_memory_reset,
            ai::ai_narrate,
            ai::ai_prewarm,
            ai::ai_draft_ahead,
            ai::ai_untrack,
            ai::ai_epilogue,
            ai::ai_opening,
            ai::ai_new_life,
            ai::ai_bring_story,
            ai::ai_branch_story,
            ai::ai_dev_kill,
            ai::ai_cancel,
            ai::ai_director,
            ai::ai_author,
            ai::ai_embed,
            ai::ai_recall,
            ai::ai_recap,
            ai::ai_threads,
            ai::ai_journal,
            ai::ai_person_card,
            ai::ai_people_known,
            ai::ai_person_known,
            ai::ai_scenario,
            ai::ai_story_open,
            ai::ai_story_close,
            ai::ai_story_bin,
            ai::ai_story_delete,
            ai::wupi::ai_wupi,
            ai::wupi::ai_wupi_tool,
            ai::wupi::ai_wupi_help,
            ai::designer::ai_quick_start,
            ai::designer::ai_card_assist,
            ai::designer::ai_card_wizard,
            ai::designer::ai_card_from_story,
            ai::designer::ai_person_assist,
            ai::designer::ai_meter_assist,
            ai::designer::ai_fit_character,
            ai::designer::ai_lore_assist,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            single::leaving();
            tauri::async_runtime::block_on(stop_ai(app));
            // An update the player asked to have installed on closing goes in now (WUPI doesn't
            // open again after it).
            update::install_on_exit(app, false);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::unheard;

    #[test]
    fn only_the_newest_unanswered_request_to_close_asks_the_player() {
        assert!(unheard(1, 1, 0), "the page never answered");
        assert!(!unheard(1, 1, 1), "it answered");
        assert!(!unheard(1, 2, 0), "asked again since: that one asks");
        assert!(unheard(2, 2, 1), "it answered the first, then froze");
    }
}
