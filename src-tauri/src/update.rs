//! Updates, the way Steam and Discord do them: WUPI asks GitHub for the newest release when it
//! starts (and when the paw menu's Check for Updates is clicked), and when there's one it
//! downloads the installer, checks it was signed with WUPI's key, stops the AI engine and runs
//! it. The installer replaces WUPI in place and opens the new version. The engine and models
//! live in app data, so an update never fetches them again.
//!
//! Releases are made by `release.ps1`. Dev builds never update themselves.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{ipc::Channel, AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

/// The update found by the last check, kept for the install that follows it.
#[derive(Default)]
pub struct Pending(Mutex<Option<Update>>);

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
    if let Ok(mut p) = pending.0.lock() {
        *p = found;
    }
    Ok(out)
}

/// Downloads the update the last check found, stops the AI engine and installs it. WUPI closes
/// and the installer opens the new version; this only returns if something went wrong.
#[tauri::command]
pub async fn app_update_install(app: AppHandle, pending: tauri::State<'_, Pending>, on: Channel<Progress>) -> Result<(), String> {
    let update = pending.0.lock().ok().and_then(|p| p.clone()).ok_or("there's no update to install; check again")?;
    crate::logs::line(&format!("[update] downloading WUPI {}", update.version));
    let mut done: u64 = 0;
    let mut told = Instant::now() - Duration::from_secs(1);
    let bytes = update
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
        .map_err(|e| format!("the update didn't download: {e}"))?;
    let _ = on.send(Progress { stage: "install".into(), done, total: done });
    crate::logs::line(&format!("[update] installing WUPI {}", update.version));
    // The installer replaces files the engine holds open: save the story cache and stop it first.
    crate::stop_ai(&app).await;
    update.install(bytes).map_err(|e| format!("the update didn't install: {e}"))?;
    // Windows exits on its own once the installer starts; anywhere else, open the new version.
    app.restart();
}

/// Registered in lib.rs alongside the updater plugin.
pub fn manage(app: &AppHandle) {
    app.manage(Pending::default());
}
