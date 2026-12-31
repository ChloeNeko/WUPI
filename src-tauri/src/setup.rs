//! The first-run setup and Settings > Local: the local model WUPI always runs (it keeps track of
//! everything, and tells the story unless an online storyteller does), and which engine builds
//! and model files it runs on. Kept in the engine section of Data\Settings\config.json.
//!
//! The engines are llama.cpp's own release, the build WUPI is made for ([`ENGINE_BUILD`]), and
//! stable-diffusion.cpp's ([`SD_BUILD`]), both fetched for the graphics card this PC has. Models
//! come from a link (Hugging Face or any direct address) or files the player already has.
//! Everything fetched goes in the WUPI folder (Engine, Models), where updates to WUPI never touch it.
//!
//! Online Only (no local model) was an option before 0.2.1. It can't be chosen anymore, but a
//! WUPI set up that way keeps running on it until its local model is in (the 0.2.1 popup).
//!
//! A dev checkout (`engine/` and `models/` beside or above the exe, as in C:\WUPI) still runs with
//! no setup at all (narration::engine::Paths::locate).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::storage::settings::ENGINE;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, ipc::Channel};

/// The llama.cpp release WUPI is built against: the first with Qwen 4 and the MoE cache's
/// `--moe-cache-fit` (ai.rs). An engine fetched for an older release is fetched again.
pub const ENGINE_BUILD: &str = "b13435";
const RELEASES: &str = "https://github.com/ggml-org/llama.cpp/releases/download";

/// The stable-diffusion.cpp release WUPI fetches for images, and what its files are named after.
pub const SD_BUILD: &str = "master-1248-c48ce01";
const SD_NAME: &str = "sd-master-c48ce01";
const SD_RELEASES: &str = "https://github.com/leejet/stable-diffusion.cpp/releases/download";
/// The image engine's folder inside Engine, apart from llama.cpp's: both bring their own ggml DLLs.
const SD_DIR: &str = "stable";

/// The version whose What's New popup asks an older install to set up the local model again.
pub const NOTES: &str = "0.2.1";

use models::{HIGH, LOW, MEMORY, OLD_MEMORY};

fn named(p: &Path, name: &str) -> bool {
    p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name))
}

/// Runs before llama.cpp opens any files. Persist the selection with each move.
pub fn tidy_models(app: &AppHandle) -> Vec<String> {
    let models = crate::paths::models();
    let cache = crate::paths::data().join("Cache");
    let mut notes = Vec::new();
    if let Err(e) = tidy_stable() {
        notes.push(format!("[setup] couldn't update the image engine path: {e}"));
    }
    if let Err(e) = tidy_downloads(&crate::paths::engine(), &cache, false) {
        notes.push(format!("[setup] couldn't organize engine downloads: {e}"));
    }
    let mut setup = Setup::read();
    // Left by a WUPI that crashed, they'd hold on to a deleted model's space.
    SplitLinks::clear(&cache);
    notes.extend(models::migrate(&models, &mut setup, |next| next.save(app), |p| can_link(p, &cache)));
    // Any Gemma, the player's own too: they all share the same defaults.
    if setup
        .narrator
        .as_ref()
        .and_then(|p| crate::narration::gguf::read_meta(p).ok())
        .is_some_and(|m| m.family() == crate::narration::gguf::Family::Gemma)
        && let Err(e) = crate::narration::local::upgrade_gemma(&crate::paths::data())
    {
        notes.push(format!("[setup] couldn't refresh Gemma narration defaults: {e}"));
    }
    notes
}

/// The memory model's name as the stories know it. Their memories are tied to the model that made
/// them by its name, so its plain name must not look like another model (every memory would be
/// made again).
pub fn memory_name(p: &Path) -> String {
    if named(p, MEMORY) { OLD_MEMORY.into() } else { p.file_name().unwrap_or_default().to_string_lossy().into_owned() }
}

/// Both upstream padded shard names and WUPI's local-1-of-2.gguf are valid.
fn split_name(name: &str) -> Option<(&str, usize)> {
    let base = name.get(..name.len().checked_sub(5)?)?;
    if !name[base.len()..].eq_ignore_ascii_case(".gguf") {
        return None;
    }
    let (start, of) = base.rsplit_once("-of-")?;
    let (stem, at) = start.rsplit_once('-')?;
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<usize>().ok()).flatten();
    let (i, n) = (digits(at)?, digits(of)?);
    let padded = at.len() == 5 && of.len() == 5;
    let plain = !at.starts_with('0') && !of.starts_with('0');
    ((padded || plain) && !stem.is_empty() && (1..=n).contains(&i) && n <= 99).then_some((stem, n))
}

/// Every file of the model in order, preserving its naming convention.
fn parts_of(name: &str) -> Vec<String> {
    match split_name(name) {
        Some((stem, n)) if name.len() - stem.len() == "-00001-of-00002.gguf".len() => {
            (1..=n).map(|i| format!("{stem}-{i:05}-of-{n:05}.gguf")).collect()
        }
        Some((stem, n)) => (1..=n).map(|i| format!("{stem}-{i}-of-{n}.gguf")).collect(),
        None => vec![name.to_string()],
    }
}

/// Another name for the same file, never a copy.
fn link_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let result = fs::hard_link(from, to);
    #[cfg(windows)]
    let result = result.or_else(|_| std::os::windows::fs::symlink_file(from, to));
    result
}

/// Whether a model can be linked from the cache, where SplitLinks puts its links (exFAT takes none,
/// and Models can be on another drive than Data). Without them a model in several files keeps its own
/// names, which llama.cpp reads as they are.
fn can_link(file: &Path, cache: &Path) -> bool {
    let _ = fs::create_dir_all(cache);
    let to = cache.join("wupi-link-check");
    let _ = fs::remove_file(&to);
    let ok = link_file(file, &to).is_ok();
    let _ = fs::remove_file(&to);
    ok
}

const LINK_NAME: &str = "wupi-split-";

/// llama-server discovers siblings only with five-digit indices. Give it
/// temporary directory entries in the existing cache, never extra model copies.
/// Keep them through server restarts, and release them after shutdown.
#[derive(Default)]
pub(crate) struct SplitLinks(Vec<PathBuf>);

impl SplitLinks {
    pub(crate) fn prepare(model: &Path, cache: &Path) -> Result<Self, String> {
        Self::make(model, cache, link_file)
    }

    /// Deletes links an earlier session left. Only for when no server runs on them.
    fn clear(cache: &Path) {
        for e in fs::read_dir(cache).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with(LINK_NAME) {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    fn make(model: &Path, cache: &Path, link: impl Fn(&Path, &Path) -> std::io::Result<()>) -> Result<Self, String> {
        Self::clear(cache);
        let mut links = Self::default();
        let name = model.file_name().unwrap_or_default().to_string_lossy();
        let Some((stem, n)) = split_name(&name) else { return Ok(links) };
        if name.len() - stem.len() == "-00001-of-00002.gguf".len() {
            return Ok(links);
        }
        for (i, part) in parts_of(&name).iter().enumerate() {
            let from = model.with_file_name(part);
            let to = cache.join(format!("{LINK_NAME}{:05}-of-{n:05}.gguf", i + 1));
            // A crash can leave the previous session's cache entries behind.
            if to.symlink_metadata().is_ok() {
                fs::remove_file(&to).map_err(|e| format!("couldn't clear a cached model link: {e}"))?;
            }
            link(&from, &to)
                .map_err(|e| format!("couldn't link {} for llama.cpp. Split models need a drive supporting file links: {e}", from.display()))?;
            links.0.push(to);
        }
        Ok(links)
    }

    pub(crate) fn first(&self) -> Option<&PathBuf> {
        self.0.first()
    }
}

impl Drop for SplitLinks {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

/// Whether a model is all there: every one of its files, and each a GGUF.
fn is_whole(p: &Path) -> bool {
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    parts_of(&name).iter().all(|n| is_gguf(&p.with_file_name(n)))
}

/// Set to stop the download in progress.
static CANCEL: AtomicBool = AtomicBool::new(false);
/// A download is running (only one at a time).
static BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Setup {
    /// The first-run setup was finished or closed.
    pub done: bool,
    /// "local" (the local model does everything) or "both" (an online storyteller narrates, the
    /// local model does the rest). "online" (no local model at all) only from before 0.2.1.
    /// Empty until chosen: local.
    pub mode: String,
    /// llama-server.exe.
    pub engine: Option<PathBuf>,
    /// The llama.cpp release that engine was fetched for. Empty when an older WUPI fetched it.
    pub engine_build: String,
    pub narrator: Option<PathBuf>,
    /// Original first filename of the download currently named local.gguf (or local-1-of-N).
    pub local_source: Option<String>,
    /// The player's own local model used last, so Custom goes back to it.
    pub custom: Option<PathBuf>,
    pub embed: Option<PathBuf>,
    /// stable-diffusion.cpp's sd-server.exe (or sd-cli.exe), for images.
    pub stable: Option<PathBuf>,
    /// The newest version whose What's New was seen (or that set WUPI up), so an update shows it once.
    pub notes: String,
    /// The tour of the app that follows the setup was finished or skipped.
    pub tour: bool,
    /// The library kept by older versions inside the WebView (cards, Codex, Player Cards, stories)
    /// was copied into Data's folders (storage.rs). The old copy is left where it was.
    pub imported: bool,
}

impl Setup {
    /// Paths inside the WUPI folder are kept relative to it, so the folder can move.
    fn read() -> Setup {
        let mut s: Setup = ENGINE.read(&crate::paths::data()).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        for p in [&mut s.engine, &mut s.narrator, &mut s.custom, &mut s.embed, &mut s.stable].into_iter().flatten() {
            *p = crate::paths::load(p);
        }
        s
    }

    pub fn load(_app: &AppHandle) -> Setup {
        let mut s = Self::read();
        s.settle(&crate::paths::models());
        s
    }

    /// Remember the last custom file even for settings from before that field existed.
    fn settle(&mut self, models: &Path) {
        self.custom = self.custom.take().or_else(|| self.narrator.clone()).filter(|p| !self.own_preset(models, p));
    }

    pub fn save(&self, _app: &AppHandle) -> Result<(), String> {
        let mut s = self.clone();
        for p in [&mut s.engine, &mut s.narrator, &mut s.custom, &mut s.embed, &mut s.stable].into_iter().flatten() {
            *p = crate::paths::store(p);
        }
        ENGINE.save(&crate::paths::data(), serde_json::to_value(&s).map_err(|e| e.to_string())?)?;
        let shown = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none".into());
        crate::logs::line(&format!(
            "[setup] saved: mode {}, engine {}, local model {}, memory {}, image engine {}, setup {}, tour {}",
            if self.mode.is_empty() { "local" } else { &self.mode },
            shown(&self.engine),
            shown(&self.narrator),
            shown(&self.embed),
            shown(&self.stable),
            if self.done { "done" } else { "not done" },
            if self.tour { "done" } else { "not done" }
        ));
        Ok(())
    }

    /// Only a WUPI set up before 0.2.1, until its local model is in.
    pub fn online_only(&self) -> bool {
        self.mode == "online"
    }

    /// The engine and models chosen here, when all three are set.
    pub fn chosen(&self) -> Option<(PathBuf, PathBuf, PathBuf)> {
        Some((self.engine.clone()?, self.narrator.clone()?, self.embed.clone()?))
    }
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
        "cuda" => vec![format!("llama-{ENGINE_BUILD}-bin-win-cuda-13.5-x64.zip"), "cudart-llama-bin-win-cuda-13.5-x64.zip".into()],
        "vulkan" => vec![format!("llama-{ENGINE_BUILD}-bin-win-vulkan-x64.zip")],
        "cpu" => vec![format!("llama-{ENGINE_BUILD}-bin-win-cpu-x64.zip")],
        other => return Err(format!("there's no {other} build of the engine")),
    })
}

/// The release files each image engine build needs (CUDA also takes its runtime).
fn stable_assets(backend: &str) -> Result<Vec<String>, String> {
    Ok(match backend {
        "cuda" => vec![format!("{SD_NAME}-bin-win-cuda12-x64.zip"), "cudart-sd-bin-win-cu12-x64.zip".into()],
        "vulkan" => vec![format!("{SD_NAME}-bin-win-vulkan-x64.zip")],
        "cpu" => vec![format!("{SD_NAME}-bin-win-cpu-x64.zip")],
        other => return Err(format!("there's no {other} build of the image engine")),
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

/// How long a download may go without a single byte before it counts as stalled.
const STALL: Duration = Duration::from_secs(60);

/// One file, with progress, picking up a `.part` left by an earlier try. The finished file is
/// only put in place once all of it has arrived. Everything about it goes in the session log.
async fn fetch(http: &reqwest::Client, url: &str, to: &Path, part: usize, parts: usize, on: &Channel<Progress>) -> Result<(), String> {
    let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let started = Instant::now();
    let r = fetch_into(http, url, to, part, parts, on).await;
    let secs = started.elapsed().as_secs_f64();
    match &r {
        Ok(bytes) => crate::logs::line(&format!(
            "[download] {name}: done, {:.1} MB in {secs:.0} s ({:.1} MB/s)",
            *bytes as f64 / 1e6,
            *bytes as f64 / 1e6 / secs.max(0.001)
        )),
        Err(e) => crate::logs::line(&format!("[download] {name}: stopped after {secs:.0} s: {e}")),
    }
    r.map(|_| ())
}

/// The download itself. Returns how many bytes arrived this time.
async fn fetch_into(http: &reqwest::Client, url: &str, to: &Path, part: usize, parts: usize, on: &Channel<Progress>) -> Result<u64, String> {
    let partial = to.with_extension(format!("{}.part", to.extension().and_then(|e| e.to_str()).unwrap_or("")));
    let mut have = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
    let r = loop {
        let mut req = http.get(url).header("User-Agent", "WUPI");
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"));
        }
        crate::logs::line(&format!(
            "[download] {url} to {}{}",
            to.display(),
            if have > 0 { format!(", picking up at {have} bytes") } else { String::new() }
        ));
        let r = req.send().await.map_err(|e| format!("couldn't reach the download: {e}"))?;
        // 416: the `.part` already holds the whole file (or more than the file now is). Starting
        // over is the only way forward; asking for the same range again would fail forever.
        if r.status().as_u16() == 416 && have > 0 {
            crate::logs::line("[download] the server refused the range of the part already fetched; starting over");
            fs::remove_file(&partial).map_err(|e| format!("couldn't clear the old part of the download: {e}"))?;
            have = 0;
            continue;
        }
        break r;
    };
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
    let file = if resumed { OpenOptions::new().append(true).open(&partial) } else { File::create(&partial) }
        .map_err(|e| format!("couldn't write the download: {e}"))?;
    // Written a megabyte at a time rather than once per network chunk.
    let mut out = std::io::BufWriter::with_capacity(1 << 20, file);
    let mut stream = r.bytes_stream();
    let mut told = Instant::now() - Duration::from_secs(1);
    let mut quiet = Duration::ZERO;
    let arrived_from = done;
    loop {
        if CANCEL.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        // A second at a time, so Cancel works and a stalled connection ends even while no bytes
        // arrive. Waiting on the stream again loses nothing.
        let chunk = match tokio::time::timeout(Duration::from_secs(1), stream.next()).await {
            Ok(Some(chunk)) => chunk.map_err(|e| format!("the download broke off: {e}"))?,
            Ok(None) => break,
            Err(_) => {
                quiet += Duration::from_secs(1);
                if quiet >= STALL {
                    return Err("the download stalled; try again to pick up where it stopped".into());
                }
                continue;
            }
        };
        quiet = Duration::ZERO;
        out.write_all(&chunk).map_err(|e| format!("couldn't write the download (is the disk full?): {e}"))?;
        done += chunk.len() as u64;
        if told.elapsed() >= Duration::from_millis(200) {
            told = Instant::now();
            let _ = on.send(Progress { stage: "download".into(), part, parts, done, total });
        }
    }
    out.flush().map_err(|e| format!("couldn't write the download (is the disk full?): {e}"))?;
    drop(out);
    if total > 0 && done < total {
        return Err("the download broke off; try again to pick up where it stopped".into());
    }
    let _ = on.send(Progress { stage: "download".into(), part, parts, done, total: total.max(done) });
    fs::rename(&partial, to).map_err(|e| format!("couldn't put the finished download in place: {e}"))?;
    Ok(done - arrived_from)
}

/// Unpacks a zip into a folder, flat or not, as it was made.
fn unzip(zip: &Path, into: &Path) -> Result<(), String> {
    let f = File::open(zip).map_err(|e| e.to_string())?;
    let mut a = zip::ZipArchive::new(f).map_err(|e| format!("the engine download is damaged: {e}"))?;
    a.extract(into).map_err(|e| format!("couldn't unpack the engine: {e}"))
}

/// A program by its file name somewhere in a folder.
fn find_exe(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    fs::read_dir(dir).ok()?.flatten().filter(|e| e.path().is_dir()).find_map(|e| find_exe(&e.path(), name))
}

/// llama-server.exe somewhere in a folder.
fn find_server(dir: &Path) -> Option<PathBuf> {
    find_exe(dir, "llama-server.exe")
}

/// The image engine's program: its server, else its command line tool (older builds: sd.exe).
fn find_stable(dir: &Path) -> Option<PathBuf> {
    ["sd-server.exe", "sd-cli.exe", "sd.exe"].iter().find_map(|n| find_exe(dir, n))
}

/// Keep the image engine's DLLs together. Repair a stale path even when the
/// player has already renamed the folder. Leave custom locations alone.
fn tidy_stable() -> Result<(), String> {
    let data = crate::paths::data();
    let engine = crate::paths::engine();
    let old = engine.join("Stable Diffusion");
    let new = engine.join(SD_DIR);
    let mut settings = ENGINE.read(&data).unwrap_or_else(|| serde_json::json!({}));
    let saved = settings.get("stable").and_then(|v| v.as_str()).map(|p| crate::paths::load(Path::new(p)));
    let moved = old.is_dir() && !new.try_exists().map_err(|e| e.to_string())?;
    if moved {
        fs::rename(&old, &new).map_err(|e| e.to_string())?;
    }
    if !new.is_dir() || saved.as_ref().is_some_and(|p| p.is_file() || !(crate::paths::within(p, &old) || crate::paths::within(p, &new))) {
        return Ok(());
    }
    let Some(program) = find_stable(&new) else { return Ok(()) };
    settings["stable"] = serde_json::json!(crate::paths::store(&program));
    if let Err(e) = ENGINE.save(&data, settings) {
        if moved {
            fs::rename(&new, &old).map_err(|undo| format!("{e}, couldn't restore the original folder: {undo}"))?;
        }
        return Err(e);
    }
    Ok(())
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
    /// The tour that follows the setup was finished or skipped.
    pub tour: bool,
    pub mode: String,
    /// The engine build this PC should use: cuda, vulkan or cpu.
    pub gpu: String,
    pub engine: Item,
    pub narrator: Item,
    /// Which choice the local model is: low, high or custom. None when there's none.
    pub pick: Option<String>,
    /// The choices already on this PC.
    pub low: Item,
    pub high: Item,
    pub custom: Item,
    pub embed: Item,
    /// The image engine.
    pub stable: Item,
    /// Whether this version's What's New still has to be shown (an older install, set up before).
    pub news: bool,
    /// Running from a WUPI folder with its own engine/ and models/ (a dev checkout).
    pub folder: Option<String>,
    /// The AI engine is up (or, online only, set up to answer).
    pub running: bool,
    pub error: Option<String>,
}

/// What's set up, and whether the AI is running on it. Async (off the window's thread): it reads
/// files, and the setup asks for it every second and a half.
#[tauri::command]
pub async fn setup_status(app: AppHandle) -> Status {
    let s = Setup::load(&app);
    let folder = crate::narration::engine::Paths::find_root(app.path().resource_dir().ok());
    // What actually runs: the setup's choice, else the WUPI folder's own files.
    let from_folder = |sub: &[&str]| folder.as_ref().map(|r| sub.iter().fold(r.clone(), |p, s| p.join(s)));
    let engine = s.engine.clone().or_else(|| {
        folder
            .as_ref()
            .and_then(|r| ["cuda", "vulkan", "cpu"].iter().map(|b| r.join("engine").join(b).join("llama-server.exe")).find(|p| p.is_file()))
    });
    let narrator = s.narrator.clone().or_else(|| from_folder(&["models", "model.gguf"]));
    let embed = s.embed.clone().or_else(|| from_folder(&["models", "embed.gguf"]));
    let (running, error) = match app.try_state::<crate::narration::AiState>().map(|st| st.get()) {
        Some(Ok(_)) => (true, None),
        Some(Err(e)) => (false, Some(e)),
        None => (false, None),
    };
    // An engine the setup fetched for an older llama.cpp release counts as missing, so it's fetched
    // again (it can't run Qwen 4 or the MoE cache). A WUPI folder's own engine is left as it is.
    let current = s.engine.is_none() || s.engine_build == ENGINE_BUILD;
    let models = crate::paths::models();
    let narrator = item(narrator.as_deref(), is_whole);
    let pick = narrator.path.as_ref().filter(|_| narrator.ok).map(|p| s.pick_of(&models, Path::new(p)).to_string());
    let own = |name: &str| item(Some(&s.model_path(&models, name)), is_whole);
    let (low, high) = (own(LOW), own(HIGH));
    Status {
        done: s.done,
        tour: s.tour,
        mode: if s.mode.is_empty() { "local".into() } else { s.mode.clone() },
        gpu: detect_gpu().into(),
        engine: item(engine.as_deref(), |_| current),
        narrator,
        pick,
        low,
        high,
        custom: item(s.custom.as_deref(), is_whole),
        embed: item(embed.as_deref(), is_gguf),
        stable: item(s.stable.as_deref(), |_| true),
        news: s.done && s.notes != NOTES,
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
    let dir = crate::paths::engine().join(&backend);
    let server = install(&app, &format!("{RELEASES}/{ENGINE_BUILD}"), &assets, dir, &on, Unpack::Llama).await?;
    let mut s = Setup::load(&app);
    s.engine = Some(server.clone());
    s.engine_build = ENGINE_BUILD.into();
    s.save(&app)?;
    Ok(server.display().to_string())
}

/// Fetches the image engine (stable-diffusion.cpp) for `backend` (cuda, vulkan or cpu). Returns
/// where its program is.
#[tauri::command]
pub async fn setup_stable(app: AppHandle, backend: String, on: Channel<Progress>) -> Result<String, String> {
    let _slot = Slot::take()?;
    let assets = stable_assets(&backend)?;
    let dir = crate::paths::engine().join(SD_DIR);
    let program = install(&app, &format!("{SD_RELEASES}/{SD_BUILD}"), &assets, dir, &on, Unpack::Stable).await?;
    let mut s = Setup::load(&app);
    s.stable = Some(program.clone());
    s.save(&app)?;
    Ok(program.display().to_string())
}

/// Which engine a release is, for what to look for in it once unpacked.
#[derive(Clone, Copy)]
enum Unpack {
    /// llama.cpp: only llama-server.exe is kept of its programs.
    Llama,
    /// stable-diffusion.cpp: its server and command line tool both stay.
    Stable,
}

/// Cache unfinished archives alongside the other temporary files until installation succeeds.
async fn install(app: &AppHandle, release: &str, assets: &[String], dir: PathBuf, on: &Channel<Progress>, kind: Unpack) -> Result<PathBuf, String> {
    let cache = crate::paths::data().join("Cache");
    fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let http = client()?;
    let parts = assets.len();
    let mut zips = Vec::new();
    for (i, name) in assets.iter().enumerate() {
        let to = cache.join(name);
        if !to.is_file() {
            fetch(&http, &format!("{release}/{name}"), &to, i + 1, parts, on).await?;
        }
        zips.push(to);
    }
    // A fresh folder, so files from an older build never mix in. The engine running from it (a
    // re-download) is stopped first: Windows won't delete files a running program holds.
    let _ = on.send(Progress { stage: "unpack".into(), part: parts, parts, done: 0, total: 0 });
    if let Some(state) = app.try_state::<crate::narration::AiState>()
        && let Ok(a) = state.get()
        && a.runs_from(&dir)
    {
        let _ = state.replace(Err("WUPI's engine is being replaced".into()));
        a.shutdown().await;
    }
    let unpack_dir = dir.clone();
    let program = tauri::async_runtime::spawn_blocking(move || -> Result<PathBuf, String> {
        if unpack_dir.exists() {
            // Windows can hold a stopped program's files (or a virus scan a fresh one's) for a
            // moment longer: a few tries before giving up.
            let mut tries = 0;
            while let Err(e) = fs::remove_dir_all(&unpack_dir).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) {
                tries += 1;
                if tries == 5 {
                    return Err(format!("couldn't clear the old engine (is WUPI's engine still running?): {e}"));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        fs::create_dir_all(&unpack_dir).map_err(|e| e.to_string())?;
        for z in &zips {
            if let Err(e) = unzip(z, &unpack_dir) {
                // A damaged zip would be found and reused on every try: the next one fetches it again.
                let _ = fs::remove_file(z);
                return Err(e);
            }
        }
        let program = match kind {
            Unpack::Llama => {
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
                server
            }
            Unpack::Stable => find_stable(&unpack_dir).ok_or("the image engine download has no sd-server.exe")?,
        };
        for z in &zips {
            let _ = fs::remove_file(z);
        }
        Ok(program)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(program)
}

/// Resolve the remote names separately from the local ones. Partials use their
/// source names so switching the selected preset can never splice two downloads.
fn targets(models: &Path, place: &str, urls: &[String]) -> Result<Vec<(String, PathBuf)>, String> {
    let [link] = urls else { return Err("one link at a time".into()) };
    let (url, name) = direct_link(link)?;
    match place {
        "memory" => return Ok(vec![(url, models.join(MEMORY))]),
        "low" if name == LOW => {}
        "high" if name == HIGH => {}
        "custom" => {}
        _ => return Err("wrong download for this preset".into()),
    }
    let names = parts_of(&name);
    let split = split_name(&name);
    let mut files = Vec::new();
    for n in names {
        let mut link = url.clone();
        if let Some((stem, _)) = split {
            let suffix = &name[stem.len()..];
            let i = url.rfind(suffix).ok_or("can't find the split filename in the link")?;
            link.replace_range(i..i + suffix.len(), &n[stem.len()..]);
        }
        files.push((link, models.join(models::archive_name(&n))));
    }
    Ok(files)
}

/// Fetches a model and makes it the one WUPI runs. Keep the current model
/// available until every incoming file is complete.
#[tauri::command]
pub async fn setup_model(app: AppHandle, place: String, urls: Vec<String>, on: Channel<Progress>) -> Result<String, String> {
    let _slot = Slot::take()?;
    let models = crate::paths::models();
    let files = targets(&models, &place, &urls)?;
    let first = files.first().ok_or("no model links")?.1.clone();
    let source = first.file_name().ok_or("invalid model filename")?.to_string_lossy();
    if place != "memory" && is_whole(&Setup::load(&app).model_path(&models, &source)) {
        return activate(&app, &source).await;
    }
    fs::create_dir_all(&models).map_err(|e| e.to_string())?;
    let http = client()?;
    for (i, (url, to)) in files.iter().enumerate() {
        if to.exists() {
            if !is_gguf(to) {
                return Err(format!("{} is already in use", to.display()));
            }
            continue;
        }
        fetch(&http, url, to, i + 1, files.len(), &on).await?;
        if !is_gguf(to) {
            let _ = fs::remove_file(to);
            return Err("that download isn't a GGUF model".into());
        }
    }
    if place == "memory" { choose(&app, "embed", first) } else { activate(&app, &source).await }
}

/// Goes back to a model already on this PC.
#[tauri::command]
pub async fn setup_model_use(app: AppHandle, place: String) -> Result<String, String> {
    let _slot = Slot::take()?;
    match place.as_str() {
        "low" => activate(&app, LOW).await,
        "high" => activate(&app, HIGH).await,
        "custom" => {
            let path = Setup::load(&app).custom.ok_or("no model of your own was chosen yet")?;
            select_file(&app, "narrator", path).await
        }
        _ => Err("no such model".into()),
    }
}

/// External files stay where the player keeps them.
async fn select_file(app: &AppHandle, kind: &str, path: PathBuf) -> Result<String, String> {
    if !is_whole(&path) {
        return Err("some of that model's files are missing beside it".into());
    }
    if kind == "narrator"
        && path.parent().is_some_and(|d| crate::paths::same(d, &crate::paths::models()))
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
        && models::valid_source(name)
    {
        return activate(app, name).await;
    }
    choose(app, kind, path)
}

/// Windows locks a mapped model. Stop the engine just before a swap. The
/// setup flow reloads it on success. On failure restore the previous engine.
async fn activate(app: &AppHandle, source: &str) -> Result<String, String> {
    let models = crate::paths::models();
    let mut s = Setup::load(app);
    if !models::valid_source(source) {
        return Err("invalid model filename".into());
    }
    if !is_whole(&s.model_path(&models, source)) && !is_whole(&models.join(source)) {
        return Err("that model isn't on this PC anymore".into());
    }
    let kept = models.join(source);
    if split_name(source).is_some() && is_whole(&kept) && !can_link(&kept, &crate::paths::data().join("Cache")) {
        return choose(app, "narrator", kept);
    }
    let swapping = s.local_source.as_deref().is_some_and(|old| old != source)
        || s.narrator.as_ref().is_some_and(|p| crate::paths::same(p, &models.join(source)));
    if swapping && let Ok(old) = app.state::<crate::narration::AiState>().replace(Err("Switching models".into())) {
        old.shutdown().await;
    }
    // Read now: the swap renames the file.
    let before = s.narrator.as_deref().and_then(family_of);
    let result = s.activate(&models, source, |next, changed| {
        let path = next.narrator.as_ref().ok_or("missing narrator model")?;
        next.save(app)?;
        if changed {
            new_narrator(before, path);
        }
        Ok(path.display().to_string())
    });
    if result.is_err() && swapping {
        let _ = crate::ai_reload(app.clone()).await;
    }
    result
}

/// The sampler the local model chosen now was made to write with, for Settings' Reset.
#[tauri::command]
pub fn setup_sampler_defaults(app: AppHandle) -> crate::narration::local::LocalConfig {
    crate::narration::local::defaults_for(narrator_family(&app))
}

/// Which prompt format the local model chosen now reads: the setup's choice, else a WUPI folder's.
fn narrator_family(app: &AppHandle) -> crate::narration::gguf::Family {
    let s = Setup::load(app);
    let path = s
        .narrator
        .or_else(|| crate::narration::engine::Paths::find_root(app.path().resource_dir().ok()).map(|r| r.join("models").join("model.gguf")));
    path.and_then(|p| crate::narration::gguf::read_meta(&p).ok()).map(|m| m.family()).unwrap_or(crate::narration::gguf::Family::Gemma)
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
    // It opens beside the custom model used last, so the others there are one click away.
    let from = Setup::load(&app).custom.and_then(|p| p.parent().map(Path::to_path_buf)).filter(|d| d.is_dir()).unwrap_or_else(crate::paths::models);
    let picked = tauri::async_runtime::spawn_blocking(move || {
        a.dialog().file().set_title("Choose a GGUF Model").add_filter("GGUF Model", &["gguf"]).set_directory(from).blocking_pick_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(p) = picked.and_then(|f| f.into_path().ok()) else { return Ok(None) };
    if !is_gguf(&p) {
        return Err("that file isn't a GGUF model".into());
    }
    // Any file of a model that comes as several means the whole model, which starts from the first.
    let first = parts_of(&p.file_name().unwrap_or_default().to_string_lossy()).swap_remove(0);
    let p = p.with_file_name(first);
    let _slot = Slot::take()?;
    select_file(&app, &kind, p).await.map(Some)
}

fn choose(app: &AppHandle, kind: &str, path: PathBuf) -> Result<String, String> {
    let mut s = Setup::load(app);
    let changed = kind == "narrator" && s.narrator.as_deref() != Some(path.as_path());
    let before = s.narrator.as_deref().and_then(family_of);
    if kind == "narrator" {
        if !s.own_preset(&crate::paths::models(), &path) {
            s.custom = Some(path.clone());
        }
        s.narrator = Some(path.clone());
    } else {
        s.embed = Some(path.clone());
    }
    s.save(app)?;
    if changed {
        new_narrator(before, &path);
    }
    Ok(path.display().to_string())
}

/// The kind of model a file holds, when it can be read.
fn family_of(path: &Path) -> Option<crate::narration::gguf::Family> {
    crate::narration::gguf::read_meta(path).ok().map(|m| m.family())
}

/// The family whose sampler a new local model starts on, or None to keep the sliders as they are:
/// two models of one family share their defaults, so what the player set still fits.
fn fresh_sampler(before: Option<crate::narration::gguf::Family>, path: &Path) -> Option<crate::narration::gguf::Family> {
    let now = family_of(path).unwrap_or(crate::narration::gguf::Family::Gemma);
    (before != Some(now)).then_some(now)
}

/// A new local model, after one of the family `before` (Settings > Local shows its sampler). The
/// stories' saved caches it can't use are cleared when the engine starts on it (ai.rs).
fn new_narrator(before: Option<crate::narration::gguf::Family>, path: &Path) {
    let Some(family) = fresh_sampler(before, path) else {
        crate::logs::line(&format!("[setup] new local model {}: same family, sampler kept", path.display()));
        return;
    };
    if let Err(e) = crate::narration::local::reset_for(family, &crate::paths::data()) {
        crate::logs::line(&format!("[setup] couldn't set the new model's sampler: {e}"));
    }
    crate::logs::line(&format!("[setup] new local model {} ({family:?}): sampler set to its own", path.display()));
}

/// Stops the download in progress (its `.part` stays, so trying again picks up from there).
#[tauri::command]
pub fn setup_cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// Keep resumable engine archives in Cache. Only retire files that follow
/// WUPI's release naming scheme, never the cache or unrelated downloads.
fn tidy_downloads(engine: &Path, cache: &Path, discard: bool) -> Result<(), String> {
    let old = engine.join("downloads");
    let mut assets = Vec::new();
    for backend in ["cuda", "vulkan", "cpu"] {
        assets.extend(engine_assets(backend)?);
        assets.extend(stable_assets(backend)?);
    }
    for dir in [old.as_path(), cache] {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            if !entry.file_type().map_err(|e| e.to_string())?.is_file() {
                continue;
            }
            let file = entry.file_name();
            let Some(name) = file.to_str() else { continue };
            let asset = name.strip_suffix(".part").unwrap_or(name);
            let current = assets.iter().any(|a| a == asset);
            let known = ["llama-b", "cudart-llama-", "sd-master-", "cudart-sd-"].iter().any(|prefix| asset.starts_with(prefix))
                && asset.contains("-bin-win-")
                && asset.ends_with("-x64.zip");
            if !current && !known {
                continue;
            }
            let path = entry.path();
            if discard || !current {
                fs::remove_file(&path).map_err(|e| format!("couldn't delete {}: {e}", path.display()))?;
            } else if dir == old {
                fs::create_dir_all(cache).map_err(|e| e.to_string())?;
                let dest = cache.join(name);
                if !dest.try_exists().map_err(|e| e.to_string())? {
                    fs::rename(&path, dest).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    // Unknown files and conflicting copies stay where they are.
    let _ = fs::remove_dir(old);
    Ok(())
}

/// Cancelled model files and cached engine archives can be discarded while the slot is idle.
#[tauri::command]
pub fn setup_discard() -> Result<(), String> {
    let _slot = Slot::take()?;
    let models = crate::paths::models();
    for dir in [models.clone(), models.join("Low"), models.join("High"), models.join("Custom")] {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("part")) {
                fs::remove_file(&p).map_err(|e| format!("couldn't delete {}: {e}", p.display()))?;
            }
        }
    }
    tidy_downloads(&crate::paths::engine(), &crate::paths::data().join("Cache"), true)
}

/// Saves how WUPI runs its AI (local, or both with an online storyteller) and, with `done`, that
/// the first-run setup (or this version's What's New) is over. Online Only can't be chosen
/// anymore. Call ai_reload after for it to take effect.
#[tauri::command]
pub fn setup_save(app: AppHandle, mode: String, done: bool) -> Result<(), String> {
    if !matches!(mode.as_str(), "local" | "both") {
        return Err("no such mode".into());
    }
    let mut s = Setup::load(&app);
    s.mode = mode;
    s.done = s.done || done;
    if done {
        s.notes = NOTES.into();
    }
    s.save(&app)
}

/// The tour of the app was finished or skipped, so it isn't shown again.
#[tauri::command]
pub fn setup_tour_done(app: AppHandle) -> Result<(), String> {
    let mut s = Setup::load(&app);
    s.tour = true;
    s.save(&app)
}

/// Whether the old library was brought into Data's folders yet; `done` marks it brought.
#[tauri::command]
pub fn setup_imported(app: AppHandle, done: bool) -> Result<bool, String> {
    let mut s = Setup::load(&app);
    if done && !s.imported {
        s.imported = true;
        s.save(&app)?;
    }
    Ok(s.imported)
}

/* This PC, for the setup's suggestions */

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gpu {
    pub name: String,
    /// Its own memory in bytes (0 when Windows doesn't say).
    pub vram: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct System {
    /// The graphics card with the most memory of its own, when there is one.
    pub gpu: Option<Gpu>,
    pub cpu: String,
    /// Logical processors.
    pub threads: u32,
    /// Installed memory in bytes.
    pub ram: u64,
    /// Free space where downloads go, in bytes.
    pub free: u64,
    /// The engine build that fits: cuda, vulkan or cpu.
    pub backend: String,
}

/// The graphics card, processor, memory and free disk space, so the setup can suggest how to run.
#[tauri::command]
pub async fn setup_system() -> System {
    let dir = crate::paths::root();
    let gpu = machine::gpus().into_iter().max_by_key(|g| g.vram);
    let backend = match &gpu {
        Some(g) => backend_for(&g.name),
        None => detect_gpu(),
    };
    System {
        gpu,
        cpu: machine::cpu(),
        threads: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0),
        ram: machine::ram(),
        free: machine::free(dir),
        backend: backend.into(),
    }
}

/// The engine build for a graphics card by its name, falling back to what drivers are installed.
fn backend_for(name: &str) -> &'static str {
    let n = name.to_lowercase();
    let installed = detect_gpu();
    if n.contains("nvidia") || n.contains("geforce") || n.contains("rtx") || n.contains("quadro") {
        if installed == "cuda" { "cuda" } else { installed }
    } else if n.contains("amd") || n.contains("radeon") || n.contains("intel") || n.contains(" arc") {
        if installed == "cpu" { "cpu" } else { "vulkan" }
    } else {
        installed
    }
}

/// Free space on the disk this folder is on, or 0 when Windows won't say.
pub fn free_space(dir: &std::path::Path) -> u64 {
    machine::free(dir)
}

#[cfg(windows)]
mod machine {
    use std::path::Path;

    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_ANY, RegGetValueW};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    use super::Gpu;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// A value under HKEY_LOCAL_MACHINE, as its raw bytes.
    fn value(key: &str, name: &str) -> Option<Vec<u8>> {
        let (k, n) = (wide(key), wide(name));
        let mut len: u32 = 0;
        // SAFETY: the strings are NUL terminated and outlive the calls; the second call writes at
        // most `len` bytes, the size the first call reported.
        unsafe {
            if RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), RRF_RT_ANY, std::ptr::null_mut(), std::ptr::null_mut(), &mut len) != 0
                || len == 0
            {
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            if RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), RRF_RT_ANY, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) != 0 {
                return None;
            }
            buf.truncate(len as usize);
            Some(buf)
        }
    }

    fn text(key: &str, name: &str) -> Option<String> {
        let b = value(key, name)?;
        let w: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        Some(String::from_utf16_lossy(&w).trim().to_string()).filter(|s| !s.is_empty())
    }

    fn number(key: &str, name: &str) -> Option<u64> {
        let b = value(key, name)?;
        match b.len() {
            8 => Some(u64::from_le_bytes(b[..8].try_into().ok()?)),
            4 => Some(u32::from_le_bytes(b[..4].try_into().ok()?) as u64),
            _ => None,
        }
    }

    /// Every display adapter the drivers list, with its own memory. The 64 bit size is the true
    /// one (the older 32 bit value stops at 4 GB).
    pub fn gpus() -> Vec<Gpu> {
        const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
        (0..32)
            .filter_map(|i| {
                let key = format!(r"{CLASS}\{i:04}");
                let name = text(&key, "DriverDesc")?;
                let lower = name.to_lowercase();
                if ["basic display", "basic render", "remote", "virtual", "parsec", "idd"].iter().any(|s| lower.contains(s)) {
                    return None;
                }
                let vram = number(&key, "HardwareInformation.qwMemorySize").or_else(|| number(&key, "HardwareInformation.MemorySize")).unwrap_or(0);
                Some(Gpu { name, vram })
            })
            .collect()
    }

    pub fn cpu() -> String {
        text(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString")
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    }

    pub fn ram() -> u64 {
        // SAFETY: a zeroed MEMORYSTATUSEX with its length set is what the call expects.
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut m) != 0 { m.ullTotalPhys } else { 0 }
        }
    }

    pub fn free(dir: &Path) -> u64 {
        let w = wide(&dir.display().to_string());
        let mut free: u64 = 0;
        // SAFETY: the path is NUL terminated; the other two outputs are optional.
        let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        if ok != 0 { free } else { 0 }
    }
}

#[cfg(not(windows))]
mod machine {
    use std::path::Path;

    use super::Gpu;

    pub fn gpus() -> Vec<Gpu> {
        Vec::new()
    }
    pub fn cpu() -> String {
        String::new()
    }
    pub fn ram() -> u64 {
        0
    }
    pub fn free(_: &Path) -> u64 {
        0
    }
}

pub(crate) mod models {
    //! Downloads live directly in Models. The installed model has the short local
    //! name(s). Keep its source filename in the engine settings so switching can restore
    //! the other download without guessing its identity from GGUF metadata.
    use super::{Setup, is_whole, parts_of, split_name};
    use crate::paths::same;
    use std::fs;
    use std::path::{Path, PathBuf};

    pub(super) const LOW: &str = "Gemma-4-E4B-Uncensored-HauhauCS-Aggressive-Q6_K_P.gguf";
    pub(super) const HIGH: &str = "gemma-4-26B-A4B-it-heretic-ara-v2-Q4_K_M.gguf";
    pub(super) const MEMORY: &str = "memory.gguf";
    pub(super) const OLD_MEMORY: &str = "embeddinggemma-2-Q8_0.gguf";
    /// High up to 0.5.5. It stays on the PC of anyone who has it, as a model of their own.
    const QWEN: &str = "Qwen4-35B-A3B-Uncensored-Heretic-v3-UD-Q4_K_XL-00001-of-00002.gguf";
    /// Exact file sizes identify a preset when its original name is missing.
    const SIZES: [(&str, u64); 2] = [(LOW, 6_249_794_528), (HIGH, 17_724_664_928)];

    fn local_names(source: &str) -> Vec<String> {
        match split_name(source) {
            Some((_, n)) => (1..=n).map(|i| format!("local-{i}-of-{n}.gguf")).collect(),
            None => vec!["local.gguf".into()],
        }
    }

    pub(super) fn valid_source(name: &str) -> bool {
        Path::new(name).file_name().is_some_and(|n| n == name)
            && !name.contains(['/', '\\', ':'])
            && name.to_ascii_lowercase().ends_with(".gguf")
            && ![MEMORY, OLD_MEMORY, "model.gguf", "embed.gguf"].iter().any(|reserved| name.eq_ignore_ascii_case(reserved))
            && !name.eq_ignore_ascii_case("local.gguf")
            && !split_name(name).is_some_and(|(stem, _)| stem.eq_ignore_ascii_case("local"))
    }

    /// Reserve the installed and memory names even for a custom URL ending in local.gguf.
    pub(super) fn archive_name(name: &str) -> String {
        if valid_source(name) { name.to_string() } else { format!("linked-{name}") }
    }

    /// What an installed model nobody wrote down is: a preset by its size, else one of the player's own.
    pub(super) fn recognize(name: &str, size: u64) -> String {
        SIZES.iter().find(|(_, n)| *n == size).map_or_else(|| archive_name(name), |(source, _)| source.to_string())
    }

    /// The installed model by its local name(s), whole.
    fn installed_file(models: &Path) -> Option<PathBuf> {
        std::iter::once("local.gguf".to_string())
            .chain((1..=99).map(|n| format!("local-1-of-{n}.gguf")))
            .map(|n| models.join(n))
            .find(|p| is_whole(p))
    }

    fn size(p: &Path) -> u64 {
        fs::metadata(p).map(|m| m.len()).unwrap_or(0)
    }

    fn preset(source: &str) -> &'static str {
        if source.eq_ignore_ascii_case(LOW) {
            "low"
        } else if source.eq_ignore_ascii_case(HIGH) {
            "high"
        } else {
            "custom"
        }
    }

    impl Setup {
        fn installed(&self) -> Option<&str> {
            self.local_source.as_deref().filter(|s| valid_source(s))
        }

        pub(super) fn model_path(&self, models: &Path, source: &str) -> PathBuf {
            if self.installed().is_some_and(|s| s.eq_ignore_ascii_case(source)) { models.join(&local_names(source)[0]) } else { models.join(source) }
        }

        pub(super) fn pick_of(&self, models: &Path, p: &Path) -> &'static str {
            if let Some(source) = self.installed()
                && same(p, &self.model_path(models, source))
            {
                return preset(source);
            }
            preset(&p.file_name().unwrap_or_default().to_string_lossy())
        }

        pub(super) fn own_preset(&self, models: &Path, p: &Path) -> bool {
            [LOW, HIGH].iter().any(|source| same(p, &self.model_path(models, source)))
        }

        /// Transfer the local name to a completed download. A failed rename or save
        /// unwinds the entire swap, even if the two models have different part counts.
        pub(super) fn activate<T>(&mut self, models: &Path, source: &str, save: impl FnOnce(&Setup, bool) -> Result<T, String>) -> Result<T, String> {
            let current = self.model_path(models, source);
            let already_installed = current != models.join(source) && is_whole(&current);
            if !valid_source(source) || !(already_installed || is_whole(&models.join(source))) {
                return Err("that model isn't complete on this PC".into());
            }
            let mut next = self.clone();
            let mut moves = Vec::new();
            let local = models.join(&local_names(source)[0]);
            if !already_installed {
                if let Some(old) = self.installed().filter(|old| !old.eq_ignore_ascii_case(source)) {
                    for (short, original) in local_names(old).iter().zip(parts_of(old)) {
                        let from = models.join(short);
                        if next.custom.as_ref().is_some_and(|p| same(p, &from)) {
                            next.custom = Some(models.join(&original));
                        }
                        if from.is_file() {
                            moves.push((from, models.join(original)));
                        }
                    }
                }
                for (original, short) in parts_of(source).iter().zip(local_names(source)) {
                    moves.push((models.join(original), models.join(short)));
                }
            }
            let changed = !moves.is_empty() || self.narrator.as_ref() != Some(&local);
            next.local_source = Some(source.into());
            next.narrator = Some(local.clone());
            if preset(source) == "custom" {
                next.custom = Some(local);
            }
            let result = relocate(&moves, || save(&next, changed))?;
            *self = next;
            Ok(result)
        }
    }

    fn relocate<T>(moves: &[(PathBuf, PathBuf)], finish: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        fn move_one(from: &Path, to: &Path) -> Result<(), String> {
            if to.symlink_metadata().is_ok() {
                return Err(format!("{} is already in use", to.display()));
            }
            fs::rename(from, to).map_err(|e| format!("couldn't move {} to {}: {e}", from.display(), to.display()))
        }
        let mut done = 0;
        let result = moves
            .iter()
            .try_for_each(|(from, to)| {
                move_one(from, to)?;
                done += 1;
                Ok(())
            })
            .and_then(|_| finish());
        if result.is_err() {
            for (from, to) in moves[..done].iter().rev() {
                if let Err(e) = move_one(to, from) {
                    crate::logs::line(&format!("[setup] couldn't undo a model move: {e}"));
                }
            }
        }
        result
    }

    /// Move each legacy group as a unit, including any resumable partial files.
    /// Only exact model paths below Models are touched, never an external file picked by hand.
    /// `can_link` says whether a model in several files can run under the short names (SplitLinks).
    pub(super) fn migrate(
        models: &Path,
        setup: &mut Setup,
        save: impl Fn(&Setup) -> Result<(), String>,
        can_link: impl Fn(&Path) -> bool,
    ) -> Vec<String> {
        let mut notes = Vec::new();
        let custom = models.join("Custom");
        let mut groups = vec![
            (models.join(OLD_MEMORY), MEMORY.to_string()),
            (models.join("Low").join("model.gguf"), LOW.to_string()),
            (models.join("High").join("model.gguf"), HIGH.to_string()),
            (models.join("High").join("model-00001-of-00002.gguf"), QWEN.to_string()),
        ];
        let directory = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_dir() && !m.is_symlink());
        let entries = directory(&custom).then(|| fs::read_dir(&custom).ok()).flatten();
        for entry in entries.into_iter().flatten().flatten() {
            let file = entry.file_name();
            let Some(name) = file.to_str() else { continue };
            let name = name.strip_suffix(".part").unwrap_or(name);
            if !name.to_ascii_lowercase().ends_with(".gguf") {
                continue;
            }
            let first = parts_of(name).remove(0);
            let source = custom.join(&first);
            if !groups.iter().any(|(p, _)| *p == source) {
                groups.push((source, archive_name(&first)));
            }
        }
        let mut linked = Vec::new();
        for (old, target) in groups {
            if let Some(parent) = old.parent()
                && parent != models
                && !directory(parent)
            {
                continue;
            }
            let mut moves = Vec::new();
            let mut next = setup.clone();
            let Some(name) = old.file_name() else { continue };
            let old_names = parts_of(&name.to_string_lossy());
            for (src, dest) in old_names.iter().zip(parts_of(&target)) {
                let from = old.with_file_name(src);
                let to = models.join(dest);
                if from.is_file() {
                    moves.push((from.clone(), to.clone()));
                }
                if from.with_extension("gguf.part").is_file() {
                    moves.push((from.with_extension("gguf.part"), to.with_extension("gguf.part")));
                }
                for p in [&mut next.narrator, &mut next.custom, &mut next.embed].into_iter().flatten() {
                    if same(p, &from) && (from.is_file() || to.is_file()) {
                        *p = to.clone();
                    }
                }
            }
            let changed = next.narrator != setup.narrator || next.custom != setup.custom || next.embed != setup.embed;
            if moves.is_empty() && !changed {
                continue;
            }
            match relocate(&moves, || if changed { save(&next) } else { Ok(()) }) {
                Ok(()) => {
                    *setup = next;
                    if old.parent() == Some(custom.as_path()) && is_whole(&models.join(&target)) {
                        linked.push(models.join(&target));
                    }
                    notes.push(format!("[setup] moved {} into Models", old.display()));
                }
                Err(e) => notes.push(format!("[setup] kept {}: {e}", old.display())),
            }
        }
        // Closed between a swap's moves and its save: the configured model is back under
        // its own name, and the local name is gone or already another model's.
        if let Some(source) = setup.installed() {
            let (local, kept) = (setup.model_path(models, source), models.join(source));
            if is_whole(&kept) && size(&kept) != size(&local) {
                setup.local_source = None;
                let gone = !is_whole(&local);
                if let Some(p) = setup.narrator.as_mut()
                    && gone
                    && same(p, &local)
                {
                    *p = kept.clone();
                }
                if let Some(p) = setup.custom.as_mut()
                    && same(p, &local)
                {
                    *p = kept;
                }
            }
        }
        let unnamed = setup.installed().is_none();
        // An installed model with nothing written down about it (the settings were lost, or Models came from
        // another PC). Left unknown, it would block its own name for every other model.
        if unnamed && let Some(p) = installed_file(models) {
            let mut next = setup.clone();
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            let source = Some(recognize(&name, size(&p))).filter(|s| !models.join(s).exists()).unwrap_or_else(|| archive_name(&name));
            if !next.narrator.as_ref().is_some_and(|n| is_whole(n)) {
                next.narrator = Some(p.clone());
            }
            if preset(&source) == "custom" && !next.custom.as_ref().is_some_and(|c| is_whole(c)) {
                next.custom = Some(p.clone());
            }
            notes.push(format!("[setup] {} is taken for {source}", p.display()));
            next.local_source = Some(source);
            match save(&next) {
                Ok(()) => *setup = next,
                Err(e) => notes.push(format!("[setup] couldn't save that: {e}")),
            }
        }
        // Also cover downloads from before WUPI used subfolders. Leave arbitrary files
        // in Models alone unless they were explicitly selected in the engine settings.
        if unnamed {
            let selected = setup
                .narrator
                .clone()
                .or_else(|| [HIGH, LOW, QWEN].into_iter().map(|n| models.join(n)).find(|p| is_whole(p)))
                .or_else(|| setup.custom.clone())
                .or_else(|| (linked.len() == 1).then(|| linked.remove(0)));
            if let Some(p) = selected
                && p.parent().is_some_and(|dir| same(dir, models))
                && is_whole(&p)
                && let Some(name) = p.file_name().and_then(|n| n.to_str())
                && valid_source(name)
                && (split_name(name).is_none() || can_link(&p))
            {
                match setup.activate(models, name, |next, _| save(next)) {
                    Ok(()) => notes.push(format!("[setup] {} now uses the local model name", p.display())),
                    Err(e) => notes.push(format!("[setup] kept {}: {e}", p.display())),
                }
            }
        }
        // The High from before, downloaded but not in use: Custom offers it, unless the player has one of
        // their own there.
        let old = models.join(QWEN);
        let mut next = setup.clone();
        next.settle(models);
        if next.custom.is_none() && is_whole(&old) {
            next.custom = Some(old);
            match save(&next) {
                Ok(()) => {
                    *setup = next;
                    notes.push("[setup] the High from before is kept under Custom".into());
                }
                Err(e) => notes.push(format!("[setup] couldn't save that: {e}")),
            }
        }
        for folder in ["Low", "High", "Custom"] {
            // Never remove unrelated files, or an old download that couldn't be moved.
            let dir = models.join(folder);
            if directory(&dir) {
                let _ = fs::remove_dir(dir);
            }
        }
        notes
    }
}
