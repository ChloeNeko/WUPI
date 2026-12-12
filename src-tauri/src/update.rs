//! Updates: WUPI asks GitHub for the newest release when it starts (and when the paw menu's Check
//! for Updates is clicked). When there's one, the player picks: install it now, or have it
//! installed when WUPI closes. Either way the installer is downloaded, checked against WUPI's
//! signing key and run once the AI engine has stopped. It replaces WUPI in place; installed now,
//! it opens the new version, installed on closing, it doesn't. The engine and models live in the
//! WUPI folder, so an update never fetches them again.
//!
//! Releases are made by `scripts/release.ts`. Dev builds never update themselves.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{ipc::Channel, AppHandle, Manager};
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
        if !same {
            if let Ok(mut b) = pending.bytes.lock() {
                *b = None;
            }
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
