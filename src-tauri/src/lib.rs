//! App startup, desktop window, session logs and updates.
//!
//! Source guide
//! - storage.rs  Data paths, preferences, cards and story files.
//! - backup.rs  Manual backups, scheduled backups and recovery.
//! - setup.rs  Hardware detection, model selection, downloads and migration.
//! - ai.rs  Local and online models, sampling, request routing and the queue.
//! - narration.rs  Story turns, play commands, reply streaming, repetition checks and cleanup.
//! - prompts.rs  Every built-in prompt, grouped by what it does.
//! - compose.rs  How each request is put together from its prompt and the story.
//! - tools.rs  Card creation and assistant tools.
//! - npc.rs  Characters, abilities, actions, dialogue, relationships and party behavior.
//! - world.rs  Story database and schema, scene tracking, geography, economy, memory and simulation.

// The world's SQL rows come back as plain tuples and its rules take the scene's facts as they
// are; wrapping either in types made only for these two lints would add code, not clarity.
#![allow(clippy::too_many_arguments, clippy::type_complexity)]

/// Forward backend output to the session log. Defined before
/// the modules so it stands in for the standard one everywhere in the crate.
macro_rules! eprintln {
    ($($t:tt)*) => { $crate::logs::line(&::std::format!($($t)*)) };
}

mod backup;
mod narration;
mod prompts;
mod setup;
mod storage;
pub(crate) use narration::{npc, world};

use storage::{library, paths};

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tauri::{
    AppHandle, Emitter, Manager, RunEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

/// Stable FNV-1a for saved story identifiers, model caches and the per-folder instance name.
pub(crate) fn stable_hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, byte| (h ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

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
    if let Some(state) = app.try_state::<narration::AiState>()
        && let Ok(a) = state.get()
    {
        a.shutdown().await;
    }
}

/// The first-run setup or Settings > Local changed how WUPI runs its AI: the engine stops (its
/// story cache saved) and starts again on what's chosen now. Returns why it couldn't, if so.
#[tauri::command]
async fn ai_reload(app: AppHandle) -> Result<(), String> {
    eprintln!("[ai] starting again on what's set up now");
    let state = app.state::<narration::AiState>();
    if let Ok(old) = state.replace(Err("WUPI's AI is starting again".into())) {
        old.shutdown().await;
    }
    let started = ai_for(&app);
    if let Err(e) = &started {
        eprintln!("[ai] not started: {e}");
    }
    // Online Only, or back from it, changes which calls the API takes: connect for that.
    narration::api::recheck(false);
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
    logs::init(paths::root());
}

/// Starts the AI on what the setup chose: online only (no local engine), or the engine and models
/// chosen, or a WUPI folder's own.
fn ai_for(app: &AppHandle) -> Result<std::sync::Arc<narration::Ai>, String> {
    let data = paths::data();
    let s = setup::Setup::load(app);
    // The API's settings load first, so they can be set up before any model is.
    narration::api::set_online_only(s.online_only());
    let _ = std::fs::create_dir_all(&data);
    narration::api::init(&data);
    narration::local::init(&data);
    narration::phrases::init(&data);
    let paths = if s.online_only() {
        Ok(narration::engine::Paths::online(data))
    } else {
        narration::engine::Paths::resolve(data, app.path().resource_dir().ok(), s.chosen())
    };
    paths.and_then(narration::Ai::start)
}

/// Starts llama.cpp in the background, or notes why it can't (not set up yet).
fn start_ai(app: &AppHandle) -> narration::AiState {
    let started = ai_for(app);
    if let Err(e) = &started {
        eprintln!("[ai] not started: {e}");
    }
    narration::AiState::new(started)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Before migration, a cache restore or the engine: two of them in one folder would fight.
    let Some(_instance) = instance::enter(paths::root()) else { return };
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // Everything WUPI keeps lives in its own folder (storage.rs). What an older WUPI left
            // in AppData moves in first, before the log, the AI or the window open any of it.
            let moved = paths::migrate(app.handle());
            // Before the AI starts, so its first connection check can tell the page.
            narration::api::set_app(app.handle().clone());
            start_logs();
            moved.iter().for_each(|m| logs::line(m));
            logs::line(&format!("[folder] {}", paths::root().display()));
            // Before the AI opens the models.
            setup::tidy_models(app.handle()).iter().for_each(|n| logs::line(n));
            // A restore that was cut off is settled before the AI or the page opens a story.
            backup::recover(&paths::data()).iter().for_each(|n| logs::line(n));

            let state = start_ai(app.handle());
            app.manage(state);
            update::manage(app.handle());
            backup::auto::keep(app.handle().clone());

            // The window is made here, not from the config, so its browser storage (cards,
            // stories, preferences) is in the folder too, not in AppData. After the AI's state,
            // which the page asks for as soon as it loads.
            let config = app.config().app.windows.first().cloned().ok_or("no window in tauri.conf.json")?;
            tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?.data_directory(paths::webview()).build()?;
            // It starts hidden and the page shows it once it has drawn (app_ready). Should the
            // page never say so, it appears anyway rather than leave WUPI invisible.
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(6));
                show_first(&handle);
            });

            let handle = app.handle().clone();
            instance::listen(move || wake(&handle));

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
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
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
                && window.label() == "main"
                && SAVE_READY.load(Ordering::Acquire)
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
            library::store_list,
            library::store_put,
            library::store_delete,
            library::store_bin,
            library::store_restore,
            library::story_save_text,
            library::store_prefs,
            library::store_set_prefs,
            setup::setup_system,
            update::app_update_check,
            update::app_update_install,
            update::app_update_on_exit,
            narration::ai_glance,
            narration::ai_info,
            narration::ai_clear_cache,
            narration::ai_open_folder,
            narration::ai_status,
            narration::ai_api_get,
            narration::ai_api_set,
            narration::ai_api_status,
            narration::ai_api_notice,
            narration::ai_api_check,
            narration::ai_api_models,
            narration::ai_api_profiles,
            narration::ai_api_profile_use,
            narration::ai_api_profile_delete,
            narration::ai_local_get,
            narration::ai_local_set,
            narration::ai_nudge_read,
            narration::ai_memory_reset,
            narration::ai_narrate,
            narration::ai_prewarm,
            narration::ai_draft_ahead,
            narration::ai_untrack,
            narration::ai_epilogue,
            narration::ai_opening,
            narration::ai_new_life,
            narration::ai_bring_story,
            narration::ai_branch_story,
            narration::ai_dev_kill,
            narration::ai_cancel,
            narration::ai_director,
            narration::ai_author,
            narration::ai_recap,
            narration::ai_journal,
            narration::ai_person_card,
            narration::ai_people_known,
            narration::ai_person_known,
            narration::ai_story_close,
            narration::ai_story_bin,
            narration::ai_story_delete,
            narration::wupi::ai_wupi,
            narration::wupi::ai_wupi_tool,
            narration::designer::ai_quick_start,
            narration::designer::ai_card_assist,
            narration::designer::ai_card_wizard,
            narration::designer::ai_card_from_story,
            narration::designer::ai_person_assist,
            narration::designer::ai_meter_assist,
            narration::designer::ai_fit_character,
            narration::designer::ai_lore_assist,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            instance::leaving();
            tauri::async_runtime::block_on(stop_ai(app));
            // An update the player asked to have installed on closing goes in now (WUPI doesn't
            // open again after it).
            update::install_on_exit(app, false);
        }
    });
}

pub(crate) mod instance {
    //! One WUPI per folder. Opening it again brings the open window forward, and a folder it can't
    //! use says so: either used to look like nothing happened at all.

    use std::fs::{File, OpenOptions, TryLockError};
    use std::io::Result;
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// How long opening WUPI waits for one that is still closing (it saves the story's cache first).
    const CLOSING: Duration = Duration::from_secs(20);

    /// The folder's lock, held for as long as WUPI runs. None: another WUPI has it. `asked` is told
    /// each time it's found taken, and says whether the other one answered.
    pub fn lock(root: &Path, wait: Duration, asked: impl Fn() -> bool) -> Result<Option<File>> {
        std::fs::create_dir_all(root)?;
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(root.join(".wupi.lock"))?;
        let began = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(TryLockError::WouldBlock) if asked() || began.elapsed() >= wait => return Ok(None),
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
    }

    /// Before anything else in the folder is touched. None: WUPI shouldn't start, and whoever opened
    /// it has been shown why.
    pub fn enter(root: &Path) -> Option<File> {
        let woke = std::cell::Cell::new(false);
        let got = lock(root, CLOSING, || {
            woke.set(signal::wake_other(root));
            woke.get()
        });
        match got {
            Ok(Some(lock)) => {
                signal::open(root);
                Some(lock)
            }
            Ok(None) => {
                if !woke.get() {
                    signal::tell(
                        "WUPI is already running from this folder.\n\nIf you can't see it, look for its icon near the clock, or close it in Task Manager and open WUPI again.",
                    );
                }
                None
            }
            Err(e) => {
                signal::tell(&format!(
                    "WUPI can't save anything in its own folder, so it can't start:\n\n{}\n\nMove the WUPI folder somewhere you can change files, such as Documents, and open it again.\n\n({e})",
                    root.display()
                ));
                None
            }
        }
    }

    pub use signal::{leaving, listen};

    #[cfg(windows)]
    mod signal {
        use std::path::Path;
        use std::ptr::null;
        use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::Threading::{CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject};
        use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MessageBoxW};

        static EVENT: AtomicIsize = AtomicIsize::new(0);
        static LEAVING: AtomicBool = AtomicBool::new(false);

        fn wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain([0]).collect()
        }

        /// The same for one folder however its path is spelled (FNV-1a).
        pub(super) fn name(root: &Path) -> Vec<u16> {
            let path = root.canonicalize().unwrap_or_else(|_| root.to_path_buf()).to_string_lossy().to_lowercase();
            let hash = crate::stable_hash(&path);
            wide(&format!("Local\\WUPI-wake-{hash:016x}"))
        }

        pub(super) fn create(root: &Path) -> HANDLE {
            // SAFETY: the name is a NUL-terminated string that outlives the call.
            unsafe { CreateEventW(null(), 0, 0, name(root).as_ptr()) }
        }

        /// From here on, opening WUPI again can be heard. It's kept until `listen` answers.
        pub fn open(root: &Path) {
            EVENT.store(create(root) as isize, Ordering::Release);
        }

        /// Calls `wake` each time WUPI is opened again, until it's closing.
        pub fn listen(wake: impl Fn() + Send + 'static) {
            let event = EVENT.load(Ordering::Acquire);
            if event == 0 {
                return;
            }
            std::thread::spawn(move || wait(event, &LEAVING, wake));
        }

        pub(super) fn wait(event: isize, leaving: &AtomicBool, wake: impl Fn()) {
            // SAFETY: the event stays open until this, its only waiter, closes it.
            while unsafe { WaitForSingleObject(event as HANDLE, INFINITE) } == 0 && !leaving.load(Ordering::Acquire) {
                wake();
            }
            unsafe { CloseHandle(event as HANDLE) };
        }

        /// WUPI is closing: whoever opens it now waits for the folder instead of waking this one.
        pub fn leaving() {
            LEAVING.store(true, Ordering::Release);
            let event = EVENT.swap(0, Ordering::AcqRel);
            if event != 0 {
                // SAFETY: only the listener closes it, and only after this wakes it.
                unsafe { SetEvent(event as HANDLE) };
            }
        }

        /// Asks the WUPI that has this folder to come forward. False: none is listening.
        pub fn wake_other(root: &Path) -> bool {
            // SAFETY: a NUL-terminated name, and the handle is closed right here.
            unsafe {
                let event = OpenEventW(EVENT_MODIFY_STATE, 0, name(root).as_ptr());
                if event.is_null() {
                    return false;
                }
                // Windows only lets a window come forward when the program in front allows it.
                AllowSetForegroundWindow(ASFW_ANY);
                let heard = SetEvent(event) != 0;
                CloseHandle(event);
                heard
            }
        }

        pub fn tell(text: &str) {
            eprintln!("{text}");
            // SAFETY: both strings are NUL-terminated and outlive the call.
            unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("WUPI").as_ptr(), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND) };
        }
    }

    #[cfg(not(windows))]
    mod signal {
        use std::path::Path;
        pub fn open(_: &Path) {}
        pub fn listen(_: impl Fn() + Send + 'static) {}
        pub fn leaving() {}
        pub fn wake_other(_: &Path) -> bool {
            false
        }
        pub fn tell(text: &str) {
            eprintln!("{text}");
        }
    }
}

pub(crate) mod logs {
    //! The session log: everything that happens while WUPI runs, in one file per run, so a session
    //! can be read back or sent over whole: `<WUPI folder>\Logs\<date time>.log`.
    //!
    //! In order, timestamped: each turn's header, the player's message, the engine's GM note, the
    //! narrator's text as shown, every engine line (`eprintln!` everywhere in the backend lands here,
    //! see lib.rs), every AI call in full (job, settings, prompt, answer, token counts and speeds),
    //! embeddings, cache saves, story syncs, llama.cpp's own server output, the frontend's warnings
    //! and errors, and panics.
    //!
    //! The newest KEEP logs are kept; older ones are removed when a new session starts.
    //! No privacy filter: everything is written as it is.

    use std::fs::{self, File, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};

    use serde_json::Value;

    /// How many session logs stay on disk.
    const KEEP: usize = 20;

    struct Session {
        root: PathBuf,
        file: Mutex<File>,
    }

    static SESSION: OnceLock<Session> = OnceLock::new();
    static CALL: AtomicU64 = AtomicU64::new(0);

    fn now() -> String {
        chrono::Local::now().format("%H:%M:%S%.3f").to_string()
    }

    /// Starts this run's log under `<root>\Logs`. Called once, before anything else logs. False
    /// when that folder can't be written.
    pub fn init(root: &Path) -> bool {
        if SESSION.get().is_some() {
            return true;
        }
        let logs = root.join("Logs");
        if let Err(e) = fs::create_dir_all(&logs) {
            std::eprintln!("[log] couldn't make {}: {e}", logs.display());
            return false;
        }
        let path = logs.join(format!("{}.log", chrono::Local::now().format("%Y-%m-%d %H-%M-%S")));
        prune(&logs, &path);
        let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) else {
            std::eprintln!("[log] couldn't open {}", path.display());
            return false;
        };
        let _ = SESSION.set(Session { root: logs, file: Mutex::new(file) });
        line(&format!(
            "[wupi] WUPI {} session started on {} ({}), {} build. Log: {}",
            env!("CARGO_PKG_VERSION"),
            chrono::Local::now().format("%Y-%m-%d"),
            std::env::consts::OS,
            if cfg!(debug_assertions) { "dev" } else { "release" },
            path.display()
        ));
        // A panic is written down before WUPI goes.
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            line(&format!("[panic] {info}"));
            default(info);
        }));
        true
    }

    /// Old logs beyond KEEP, oldest first (the names sort by time).
    fn prune(logs: &Path, current: &Path) {
        let Ok(rd) = fs::read_dir(logs) else { return };
        let mut old: Vec<PathBuf> =
            rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "log") && p != current).collect();
        old.sort();
        let extra = (old.len() + 1).saturating_sub(KEEP);
        for p in old.into_iter().take(extra) {
            let _ = fs::remove_file(p);
        }
    }

    /// The folder holding the session logs.
    pub fn root() -> Option<PathBuf> {
        SESSION.get().map(|s| s.root.clone())
    }

    fn write(text: &str) {
        if let Some(s) = SESSION.get()
            && let Ok(mut f) = s.file.lock()
        {
            let _ = f.write_all(text.as_bytes());
        }
    }

    /// One line in the log (and the console). Continuation lines are indented under it.
    pub fn line(text: &str) {
        std::eprintln!("{text}");
        write(&format!("[{}] {}\n", now(), text.replace('\n', "\n               ")));
    }

    /// A line for the log alone: llama.cpp's server output, too chatty for the console.
    pub fn quiet(text: &str) {
        write(&format!("[{}] {text}\n", now()));
    }

    /// A block of text under a heading: chat messages, GM notes.
    pub fn block(heading: &str, text: &str) {
        std::eprintln!("{heading}\n{text}");
        let mut out = format!("[{}] {heading}\n", now());
        for l in text.lines() {
            out += &format!("    {l}\n");
        }
        write(&out);
    }

    /// The job a slot belongs to (ai.rs keeps the slots).
    pub fn job(slot: Option<u64>) -> &'static str {
        match slot {
            Some(0) => "narrator",
            Some(1) => "interpreter",
            Some(2) => "tracker",
            Some(3) => "misc (author, crafter, scenarist, developer, recap, time skip)",
            Some(4) => "cartographer",
            Some(5) => "performer",
            Some(6) => "director",
            Some(7) => "archivist",
            Some(8) => "cartographer b",
            Some(9) => "wupi assistant",
            Some(10) => "performer b",
            _ => "unslotted",
        }
    }

    fn speed(t: &Value, key: &str) -> f64 {
        t[key].as_f64().unwrap_or(0.0)
    }

    /// One AI completion, in full: a summary line, then its settings, prompt, answer and timings.
    /// `streamed` marks a streamed answer (the narrator, WUPI). A call with nothing to write (a cache
    /// warmup) leaves its prompt out, since the next real call on the slot carries the same one.
    /// `api` names the online model when the call went to one (Settings > Online), else it was local.
    pub fn call(body: &Value, output: &str, timings: Option<&Value>, ms: u128, streamed: bool, error: Option<&str>, api: Option<&str>) {
        let n = CALL.fetch_add(1, Ordering::SeqCst) + 1;
        let warmup = body["n_predict"].as_i64() == Some(0);
        let slot = body["id_slot"].as_u64();
        let job = if warmup && slot == Some(3) { "performer c" } else { job(slot) };
        let what = format!(
            "{}{}",
            if warmup {
                " warmup"
            } else if streamed {
                " stream"
            } else {
                ""
            },
            api.map(|m| format!(" via API ({m})")).unwrap_or_default()
        );
        let speeds = timings.map(|t| {
            // An API that doesn't report what it read (most don't when streaming) shows that,
            // rather than "read 0 new (0 cached)".
            if t["api"].as_bool() == Some(true) && t["prompt_n"].as_u64().unwrap_or(0) + t["cache_n"].as_u64().unwrap_or(0) == 0 {
                return format!("wrote {} at {:.1} t/s (the API didn't say what it read)", t["predicted_n"], speed(t, "predicted_per_second"));
            }
            format!(
                "read {} new ({} cached) at {:.0} t/s, wrote {} at {:.1} t/s",
                t["prompt_n"],
                t["cache_n"],
                speed(t, "prompt_per_second"),
                t["predicted_n"],
                speed(t, "predicted_per_second")
            )
        });
        let summary = match error {
            Some(e) => format!("[call #{n}] {job}{what} failed after {ms} ms: {e}"),
            None => format!("[call #{n}] {job}{what}: {}, {:.1} s", speeds.as_deref().unwrap_or("no timings"), ms as f64 / 1000.0),
        };
        std::eprintln!("{summary}");
        let mut settings = body.clone();
        let prompt = settings
            .as_object_mut()
            .and_then(|o| o.remove("prompt"))
            .map(|p| p.as_str().map(str::to_string).unwrap_or_else(|| p.to_string()))
            .unwrap_or_default();
        // The banned token ids are the same thousands of numbers on every call (most of a long
        // session's log once): how many there are says all a reader needs.
        if let Some(bans) = settings.get("logit_bias").and_then(crate::narration::profiles::ban_count) {
            settings["logit_bias"] = Value::String(format!("{bans} tokens banned"));
        }
        let mut out = format!("[{}] {summary}\n", now());
        out += &format!("  ┌─ call #{n} settings\n{settings}\n");
        if warmup {
            out += &format!("  ├─ call #{n} prompt: {} characters, warmup, not shown\n", prompt.len());
        } else {
            out += &format!("  ├─ call #{n} prompt ({} characters)\n{prompt}\n", prompt.len());
        }
        match error {
            Some(e) => out += &format!("  ├─ call #{n} error\n{e}\n"),
            None => out += &format!("  ├─ call #{n} output\n{output}\n"),
        }
        if let Some(t) = timings {
            out += &format!("  ├─ call #{n} timings\n{t}\n");
        }
        out += &format!("  └─ end of call #{n}\n");
        write(&out);
    }
}

pub(crate) mod update {
    //! Updates: WUPI asks GitHub for the newest release when it starts (and when the paw menu's Check
    //! for Updates is clicked). When there's one, the player picks: install it now, or have it
    //! installed when WUPI closes. Either way the installer is downloaded, checked against WUPI's
    //! signing key and run once the AI engine has stopped. It replaces WUPI in place; installed now,
    //! it opens the new version, installed on closing, it doesn't. The engine and models live in the
    //! WUPI folder, so an update never fetches them again.
    //!
    //! Releases are made by `scripts/release.ts`. Dev builds never update themselves.

    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use serde::Serialize;
    use tauri::{AppHandle, Manager, ipc::Channel};
    use tauri_plugin_updater::{Update, UpdaterExt};

    /// The update found by the last check, kept for the install that follows it, and its installer
    /// once downloaded ahead of time for an install on closing.
    #[derive(Default)]
    pub struct Pending {
        update: Mutex<Option<Update>>,
        bytes: Mutex<Option<Vec<u8>>>,
        /// The installer is downloading for an install on closing.
        fetching: AtomicBool,
    }

    /// Install the pending update when WUPI closes (set from the update popup).
    static ON_EXIT: AtomicBool = AtomicBool::new(false);

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct Found {
        pub version: String,
        /// The release's notes, as written on GitHub.
        pub notes: String,
    }

    #[derive(Clone, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct Progress {
        /// "download" or "install".
        pub stage: String,
        pub done: u64,
        pub total: u64,
    }

    /// Whether there's a newer WUPI. None when it's up to date, when this is a dev build, or when
    /// GitHub can't be reached (an update is never worth an error at launch).
    #[tauri::command]
    pub async fn app_update_check(app: AppHandle, pending: tauri::State<'_, Pending>) -> Result<Option<Found>, String> {
        if cfg!(debug_assertions) {
            return Ok(None);
        }
        let updater = app.updater_builder().timeout(Duration::from_secs(15)).build().map_err(|e| e.to_string())?;
        let found = match updater.check().await {
            Ok(f) => f,
            Err(e) => {
                crate::logs::line(&format!("[update] couldn't check for updates: {e}"));
                return Ok(None);
            }
        };
        let out = found.as_ref().map(|u| Found { version: u.version.clone(), notes: u.body.clone().unwrap_or_default() });
        if let Some(f) = &out {
            crate::logs::line(&format!("[update] WUPI {} is out (this is {})", f.version, app.package_info().version));
        }
        if let Ok(mut p) = pending.update.lock() {
            // An installer already fetched for a different version is no use any more.
            let same = matches!((&*p, &found), (Some(a), Some(b)) if a.version == b.version);
            if !same && let Ok(mut b) = pending.bytes.lock() {
                *b = None;
            }
            *p = found;
        }
        Ok(out)
    }

    /// Downloads the update the last check found (unless it was already fetched for an install on
    /// closing), stops the AI engine and installs it. WUPI closes and the installer opens the new
    /// version; this only returns if something went wrong.
    #[tauri::command]
    pub async fn app_update_install(app: AppHandle, pending: tauri::State<'_, Pending>, on: Channel<Progress>) -> Result<(), String> {
        let update = pending.update.lock().ok().and_then(|p| p.clone()).ok_or("there's no update to install; check again")?;
        let ready = pending.bytes.lock().ok().and_then(|b| b.clone());
        let bytes = match ready {
            Some(b) => b,
            None => {
                crate::logs::line(&format!("[update] downloading WUPI {}", update.version));
                let mut done: u64 = 0;
                let mut told = Instant::now() - Duration::from_secs(1);
                update
                    .download(
                        |chunk, total| {
                            done += chunk as u64;
                            if told.elapsed() >= Duration::from_millis(150) {
                                told = Instant::now();
                                let _ = on.send(Progress { stage: "download".into(), done, total: total.unwrap_or(0) });
                            }
                        },
                        || {},
                    )
                    .await
                    .map_err(|e| format!("the update didn't download: {e}"))?
            }
        };
        let size = bytes.len() as u64;
        let _ = on.send(Progress { stage: "install".into(), done: size, total: size });
        crate::logs::line(&format!("[update] installing WUPI {}", update.version));
        // Asked for now, so nothing is left to do on closing.
        ON_EXIT.store(false, Ordering::SeqCst);
        // The installer replaces files the engine holds open: save the story cache and stop it first.
        crate::stop_ai(&app).await;
        update.install(bytes).map_err(|e| format!("the update didn't install: {e}"))?;
        // Windows exits on its own once the installer starts; anywhere else, open the new version.
        app.restart();
    }

    /// Installs the update found when WUPI closes (`on`), or not after all. The installer downloads
    /// in the background right away, so closing doesn't wait on it.
    #[tauri::command]
    pub fn app_update_on_exit(app: AppHandle, on: bool) -> Result<(), String> {
        let pending = app.state::<Pending>();
        let update = pending.update.lock().ok().and_then(|p| p.clone());
        if on && update.is_none() {
            return Err("there's no update to install; check again".into());
        }
        ON_EXIT.store(on, Ordering::SeqCst);
        let Some(update) = update.filter(|_| on) else { return Ok(()) };
        let have = pending.bytes.lock().map(|b| b.is_some()).unwrap_or(false);
        if have || pending.fetching.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        crate::logs::line(&format!("[update] WUPI {} will install when WUPI closes; downloading it now", update.version));
        tauri::async_runtime::spawn(async move {
            let got = update.download(|_, _| {}, || {}).await;
            let pending = app.state::<Pending>();
            match got {
                Ok(bytes) => {
                    if let Ok(mut b) = pending.bytes.lock() {
                        *b = Some(bytes);
                    }
                    crate::logs::line(&format!("[update] WUPI {} is downloaded and installs when WUPI closes", update.version));
                }
                Err(e) => crate::logs::line(&format!("[update] the update didn't download, so it's offered again next time: {e}")),
            }
            pending.fetching.store(false, Ordering::SeqCst);
        });
        Ok(())
    }

    /// When WUPI closes (or restarts, `restart`): installs the update the player asked to have
    /// installed then, once its download is in (waiting up to a minute for one still going). The AI
    /// engine must already be stopped. On Windows this ends WUPI as the installer starts, so it only
    /// returns when there was nothing to install or the install couldn't start.
    pub fn install_on_exit(app: &AppHandle, restart: bool) {
        if !ON_EXIT.swap(false, Ordering::SeqCst) {
            return;
        }
        let Some(pending) = app.try_state::<Pending>() else { return };
        let Some(update) = pending.update.lock().ok().and_then(|p| p.clone()) else { return };
        let waited = Instant::now();
        while pending.fetching.load(Ordering::SeqCst) && waited.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let Some(bytes) = pending.bytes.lock().ok().and_then(|b| b.clone()) else {
            crate::logs::line("[update] the update wasn't downloaded in time; it's offered again next time");
            return;
        };
        crate::logs::line(&format!("[update] installing WUPI {} as WUPI closes", update.version));
        if let Err(e) = update.restart_after_install(restart).install(bytes) {
            crate::logs::line(&format!("[update] the update didn't install: {e}"));
        }
    }

    /// Registered in lib.rs alongside the updater plugin.
    pub fn manage(app: &AppHandle) {
        app.manage(Pending::default());
    }
}
