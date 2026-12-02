//! The first-run setup and Settings > Local: how WUPI runs its AI (on this PC, on this PC with an
//! online model for narration and tracking, or online only) and, for the local model, which
//! engine build and which model files. Kept in `<app data>/setup.json`.
//!
//! The engine is llama.cpp's own release, the build WUPI is made for ([`ENGINE_BUILD`]), fetched
//! for the graphics card this PC has. Models come from a link the player pastes (Hugging Face or
//! any direct address) or files they already have. Everything fetched goes in the local app data
//! folder (`%LOCALAPPDATA%\wupi`), where updates to WUPI never touch it.
//!
//! A dev checkout (`engine/` and `models/` beside or above the exe, as in C:\WUPI) still runs with
//! no setup at all (ai::engine::Paths::locate).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tauri::{ipc::Channel, AppHandle, Manager};

/// The llama.cpp release WUPI is built against.
pub const ENGINE_BUILD: &str = "b12024";
const RELEASES: &str = "https://github.com/ggml-org/llama.cpp/releases/download";

/// Set to stop the download in progress.
static CANCEL: AtomicBool = AtomicBool::new(false);
/// A download is running (only one at a time).
static BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Setup {
    /// The first-run setup was finished or closed.
    pub done: bool,
    /// "local", "both" (an online model narrates and tracks, the local one does the rest) or
    /// "online" (no local model at all). Empty until chosen: local.
    pub mode: String,
    /// llama-server.exe.
    pub engine: Option<PathBuf>,
    pub narrator: Option<PathBuf>,
    pub embed: Option<PathBuf>,
}

impl Setup {
    pub fn load(app: &AppHandle) -> Setup {
        file(app).ok().and_then(|f| fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, app: &AppHandle) -> Result<(), String> {
        let f = file(app)?;
        if let Some(d) = f.parent() {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let tmp = f.with_extension("tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &f).map_err(|e| e.to_string())
    }

    pub fn online_only(&self) -> bool {
        self.mode == "online"
    }

    /// The engine and models chosen here, when all three are set.
    pub fn chosen(&self) -> Option<(PathBuf, PathBuf, PathBuf)> {
        Some((self.engine.clone()?, self.narrator.clone()?, self.embed.clone()?))
    }
}

fn file(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join("setup.json"))
}

/// Where downloads go: the local (not roaming) app data folder.
fn local_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_local_data_dir().map_err(|e| e.to_string())
}

/// The engine build that fits this PC's graphics: CUDA where NVIDIA's driver is installed,
/// Vulkan where any Vulkan driver is (AMD, Intel), the CPU build otherwise.
pub fn detect_gpu() -> &'static str {
    let sys = PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())).join("System32");
    if sys.join("nvcuda.dll").is_file() {
        "cuda"
    } else if sys.join("vulkan-1.dll").is_file() {
        "vulkan"
    } else {
        "cpu"
    }
}

/// The release files each engine build needs, unpacked into one folder.
fn engine_assets(backend: &str) -> Result<Vec<String>, String> {
    Ok(match backend {
        "cuda" => vec![format!("llama-{ENGINE_BUILD}-bin-win-cuda-13.4-x64.zip"), "cudart-llama-bin-win-cuda-13.4-x64.zip".into()],
        "vulkan" => vec![format!("llama-{ENGINE_BUILD}-bin-win-vulkan-x64.zip")],
        "cpu" => vec![format!("llama-{ENGINE_BUILD}-bin-win-cpu-x64.zip")],
        other => return Err(format!("there's no {other} build of the engine")),
    })
}

/// A model link as a direct download: a Hugging Face page link ("/blob/") becomes the file's
/// own address ("/resolve/"). Only .gguf files.
pub fn direct_link(url: &str) -> Result<(String, String), String> {
    let url = url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("That isn't a link".into());
    }
    let url = if url.contains("huggingface.co/") || url.contains("hf.co/") { url.replacen("/blob/", "/resolve/", 1) } else { url.to_string() };
    let name = url.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
    let name: String = name.replace("%20", " ").chars().filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).collect();
    if !name.to_lowercase().ends_with(".gguf") {
        return Err("That link isn't to a .gguf file".into());
    }
    Ok((url, name))
}

/// Whether a file is a GGUF model (it starts with the GGUF magic).
fn is_gguf(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic)).is_ok() && &magic == b"GGUF"
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// "download" or "unpack".
    pub stage: String,
    /// Which file of how many (an engine can be two downloads).
    pub part: usize,
    pub parts: usize,
    pub done: u64,
    pub total: u64,
}

/// One file, with progress, picking up a `.part` left by an earlier try. The finished file is
/// only put in place once all of it has arrived.
async fn fetch(http: &reqwest::Client, url: &str, to: &Path, part: usize, parts: usize, on: &Channel<Progress>) -> Result<(), String> {
    let partial = to.with_extension(format!("{}.part", to.extension().and_then(|e| e.to_str()).unwrap_or("")));
    let have = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
    let mut req = http.get(url).header("User-Agent", "WUPI");
    if have > 0 {
        req = req.header("Range", format!("bytes={have}-"));
    }
    let r = req.send().await.map_err(|e| format!("couldn't reach the download: {e}"))?;
    let status = r.status();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 | 403 => "that download needs a sign in (the model may be gated: accept its terms on Hugging Face first)".into(),
            404 => "that file isn't there".into(),
            _ => format!("the download failed ({status})"),
        });
    }
    // 206: the rest of a file already part fetched. Anything else starts over.
    let resumed = status.as_u16() == 206 && have > 0;
    let mut done = if resumed { have } else { 0 };
    let total = r.content_length().map(|n| n + done).unwrap_or(0);
    let mut out = if resumed {
        OpenOptions::new().append(true).open(&partial)
    } else {
        File::create(&partial)
    }
    .map_err(|e| format!("couldn't write the download: {e}"))?;
    let mut stream = r.bytes_stream();
    let mut told = Instant::now() - Duration::from_secs(1);
    while let Some(chunk) = stream.next().await {
        if CANCEL.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let chunk = chunk.map_err(|e| format!("the download broke off: {e}"))?;
        out.write_all(&chunk).map_err(|e| format!("couldn't write the download (is the disk full?): {e}"))?;
        done += chunk.len() as u64;
        if told.elapsed() >= Duration::from_millis(200) {
            told = Instant::now();
            let _ = on.send(Progress { stage: "download".into(), part, parts, done, total });
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    drop(out);
    if total > 0 && done < total {
        return Err("the download broke off; try again to pick up where it stopped".into());
    }
    let _ = on.send(Progress { stage: "download".into(), part, parts, done, total: total.max(done) });
    fs::rename(&partial, to).map_err(|e| e.to_string())
}

/// Unpacks a zip into a folder, flat or not, as it was made.
fn unzip(zip: &Path, into: &Path) -> Result<(), String> {
    let f = File::open(zip).map_err(|e| e.to_string())?;
    let mut a = zip::ZipArchive::new(f).map_err(|e| format!("the engine download is damaged: {e}"))?;
    a.extract(into).map_err(|e| format!("couldn't unpack the engine: {e}"))
}

/// llama-server.exe somewhere in a folder.
fn find_server(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("llama-server.exe");
    if direct.is_file() {
        return Some(direct);
    }
    fs::read_dir(dir).ok()?.flatten().filter(|e| e.path().is_dir()).find_map(|e| find_server(&e.path()))
}

/// Holds the one download slot while it runs.
struct Slot;
impl Slot {
    fn take() -> Result<Slot, String> {
        if BUSY.swap(true, Ordering::SeqCst) {
            return Err("another download is running".into());
        }
        CANCEL.store(false, Ordering::SeqCst);
        Ok(Slot)
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())
}

/* Commands */

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub path: Option<String>,
    pub ok: bool,
    /// Its size in bytes, when it's there.
    pub size: u64,
}

fn item(p: Option<&Path>, check: impl Fn(&Path) -> bool) -> Item {
    match p {
        Some(p) => {
            let ok = p.is_file() && check(p);
            Item { path: Some(p.display().to_string()), ok, size: if ok { fs::metadata(p).map(|m| m.len()).unwrap_or(0) } else { 0 } }
        }
        None => Item { path: None, ok: false, size: 0 },
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub done: bool,
    pub mode: String,
    /// The engine build this PC should use: cuda, vulkan or cpu.
    pub gpu: String,
    pub engine: Item,
    pub narrator: Item,
    pub embed: Item,
    /// Running from a WUPI folder with its own engine/ and models/ (a dev checkout).
    pub folder: Option<String>,
    /// The AI engine is up (or, online only, set up to answer).
    pub running: bool,
    pub error: Option<String>,
}

/// What's set up, and whether the AI is running on it.
#[tauri::command]
pub fn setup_status(app: AppHandle) -> Status {
    let s = Setup::load(&app);
    let folder = crate::ai::engine::Paths::find_root(app.path().resource_dir().ok());
    // What actually runs: the setup's choice, else the WUPI folder's own files.
    let from_folder = |sub: &[&str]| folder.as_ref().map(|r| sub.iter().fold(r.clone(), |p, s| p.join(s)));
    let engine = s.engine.clone().or_else(|| {
        folder.as_ref().and_then(|r| ["cuda", "vulkan", "cpu"].iter().map(|b| r.join("engine").join(b).join("llama-server.exe")).find(|p| p.is_file()))
    });
    let narrator = s.narrator.clone().or_else(|| from_folder(&["models", "model.gguf"]));
    let embed = s.embed.clone().or_else(|| from_folder(&["models", "embed.gguf"]));
    let (running, error) = match app.try_state::<crate::ai::AiState>().map(|st| st.get()) {
        Some(Ok(_)) => (true, None),
        Some(Err(e)) => (false, Some(e)),
        None => (false, None),
    };
    Status {
        done: s.done,
        mode: if s.mode.is_empty() { "local".into() } else { s.mode.clone() },
        gpu: detect_gpu().into(),
        engine: item(engine.as_deref(), |_| true),
        narrator: item(narrator.as_deref(), is_gguf),
        embed: item(embed.as_deref(), is_gguf),
        folder: folder.map(|f| f.display().to_string()),
        running,
        error,
    }
}

/// Fetches the engine build for `backend` (cuda, vulkan or cpu) and makes it the one WUPI runs.
/// Returns where llama-server.exe is.
#[tauri::command]
pub async fn setup_engine(app: AppHandle, backend: String, on: Channel<Progress>) -> Result<String, String> {
    let _slot = Slot::take()?;
    let assets = engine_assets(&backend)?;
    let base = local_dir(&app)?.join("engine");
    let dir = base.join(&backend);
    let downloads = base.join("downloads");
    fs::create_dir_all(&downloads).map_err(|e| e.to_string())?;
    let http = client()?;
    let parts = assets.len();
    let mut zips = Vec::new();
    for (i, name) in assets.iter().enumerate() {
        let to = downloads.join(name);
        if !to.is_file() {
            fetch(&http, &format!("{RELEASES}/{ENGINE_BUILD}/{name}"), &to, i + 1, parts, &on).await?;
        }
        zips.push(to);
    }
    // A fresh folder, so files from an older build never mix in. The engine running from it (a
    // re-download) is stopped first: Windows won't delete files a running program holds.
    let _ = on.send(Progress { stage: "unpack".into(), part: parts, parts, done: 0, total: 0 });
    if let Some(state) = app.try_state::<crate::ai::AiState>() {
        if let Ok(a) = state.get() {
            if a.runs_from(&dir) {
                let _ = state.replace(Err("WUPI's engine is being replaced".into()));
                a.shutdown().await;
            }
        }
    }
    let unpack_dir = dir.clone();
    let server = tauri::async_runtime::spawn_blocking(move || -> Result<PathBuf, String> {
        if unpack_dir.exists() {
            fs::remove_dir_all(&unpack_dir).map_err(|e| format!("couldn't clear the old engine (is WUPI's engine still running?): {e}"))?;
        }
        fs::create_dir_all(&unpack_dir).map_err(|e| e.to_string())?;
        for z in &zips {
            unzip(z, &unpack_dir)?;
        }
        let server = find_server(&unpack_dir).ok_or("the engine download has no llama-server.exe")?;
        // Only the server is ever run; llama.cpp's other tools aren't needed.
        if let Some(bin) = server.parent() {
            for e in fs::read_dir(bin).map_err(|e| e.to_string())?.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) && p != server {
                    let _ = fs::remove_file(p);
                }
            }
        }
        for z in &zips {
            let _ = fs::remove_file(z);
        }
        Ok(server)
    })
    .await
    .map_err(|e| e.to_string())??;
    let mut s = Setup::load(&app);
    s.engine = Some(server.clone());
    s.save(&app)?;
    Ok(server.display().to_string())
}

/// Fetches a model from a link and makes it the narrator's or the embedder's (`kind`).
#[tauri::command]
pub async fn setup_model_link(app: AppHandle, kind: String, url: String, on: Channel<Progress>) -> Result<String, String> {
    if !matches!(kind.as_str(), "narrator" | "embed") {
        return Err("no such model".into());
    }
    let (url, name) = direct_link(&url)?;
    let _slot = Slot::take()?;
    let dir = local_dir(&app)?.join("models");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let to = dir.join(&name);
    if !(to.is_file() && is_gguf(&to)) {
        fetch(&client()?, &url, &to, 1, 1, &on).await?;
    }
    if !is_gguf(&to) {
        let _ = fs::remove_file(&to);
        return Err("that download isn't a GGUF model".into());
    }
    choose(&app, &kind, to)
}

/// Picks a model file already on this PC for the narrator or the embedder (`kind`). None when
/// the picker was closed.
#[tauri::command]
pub async fn setup_model_pick(app: AppHandle, kind: String) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    if !matches!(kind.as_str(), "narrator" | "embed") {
        return Err("no such model".into());
    }
    let a = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || a.dialog().file().set_title("Choose a GGUF Model").add_filter("GGUF Model", &["gguf"]).blocking_pick_file())
        .await
        .map_err(|e| e.to_string())?;
    let Some(p) = picked.and_then(|f| f.into_path().ok()) else { return Ok(None) };
    if !is_gguf(&p) {
        return Err("that file isn't a GGUF model".into());
    }
    choose(&app, &kind, p).map(Some)
}

fn choose(app: &AppHandle, kind: &str, path: PathBuf) -> Result<String, String> {
    let mut s = Setup::load(app);
    if kind == "narrator" {
        s.narrator = Some(path.clone());
    } else {
        s.embed = Some(path.clone());
    }
    s.save(app)?;
    Ok(path.display().to_string())
}

/// Stops the download in progress (its `.part` stays, so trying again picks up from there).
#[tauri::command]
pub fn setup_cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// Saves how WUPI runs its AI (local, both or online) and, with `done`, that the first-run
/// setup is over. Call ai_reload after for it to take effect.
#[tauri::command]
pub fn setup_save(app: AppHandle, mode: String, done: bool) -> Result<(), String> {
    if !matches!(mode.as_str(), "local" | "both" | "online") {
        return Err("no such mode".into());
    }
    let mut s = Setup::load(&app);
    s.mode = mode;
    s.done = s.done || done;
    s.save(&app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_links_become_direct_downloads() {
        assert_eq!(
            direct_link("https://huggingface.co/ggml-org/embeddinggemma-300M-GGUF/blob/main/embeddinggemma-300M-Q8_0.gguf").unwrap(),
            ("https://huggingface.co/ggml-org/embeddinggemma-300M-GGUF/resolve/main/embeddinggemma-300M-Q8_0.gguf".into(), "embeddinggemma-300M-Q8_0.gguf".into())
        );
        assert_eq!(direct_link("https://example.com/m/model.gguf?download=true").unwrap().1, "model.gguf");
        assert!(direct_link("https://huggingface.co/some/repo").is_err(), "a page, not a file");
        assert!(direct_link("C:\\models\\model.gguf").is_err());
        assert_eq!(engine_assets("cuda").unwrap().len(), 2, "the build and its CUDA runtime");
        assert!(engine_assets("metal").is_err());
    }
}
