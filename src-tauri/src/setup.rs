//! The first-run setup and Settings > Local: the local model WUPI always runs (it keeps track of
//! everything, and tells the story unless an online storyteller does), and which engine builds
//! and model files it runs on. Kept in the WUPI folder's `Data\Settings\setup.json` (folder.rs).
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
//! no setup at all (ai::engine::Paths::locate).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tauri::{ipc::Channel, AppHandle, Manager};

/// The llama.cpp release WUPI is built against: the first with Qwen 4 and the MoE cache's
/// `--moe-cache-fit` (engine.rs). An engine fetched for an older release is fetched again.
pub const ENGINE_BUILD: &str = "b13435";
const RELEASES: &str = "https://github.com/ggml-org/llama.cpp/releases/download";

/// The stable-diffusion.cpp release WUPI fetches for images, and what its files are named after.
pub const SD_BUILD: &str = "master-1248-c48ce01";
const SD_NAME: &str = "sd-master-c48ce01";
const SD_RELEASES: &str = "https://github.com/leejet/stable-diffusion.cpp/releases/download";
/// The image engine's folder inside Engine, apart from llama.cpp's: both bring their own ggml DLLs.
const SD_DIR: &str = "Stable Diffusion";

/// The version whose What's New popup asks an older install to set up the local model again.
pub const NOTES: &str = "0.2.1";

mod models;
use models::{HIGH, LOW, MEMORY, OLD_MEMORY};

fn named(p: &Path, name: &str) -> bool {
    p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name))
}

/// Runs before llama.cpp opens any files. Persist the selection with each move.
pub fn tidy_models(app: &AppHandle) -> Vec<String> {
    let models = crate::folder::models();
    let mut setup = Setup::read();
    // Left by a WUPI that crashed, they'd hold on to a deleted model's space.
    let cache = crate::folder::data().join("Cache");
    SplitLinks::clear(&cache);
    let mut notes = models::migrate(&models, &mut setup, |next| next.save(app), |p| can_link(p, &cache));
    // Any Gemma, the player's own too: they all share the same defaults.
    if setup.narrator.as_ref().and_then(|p| crate::ai::gguf::read_meta(p).ok()).is_some_and(|m| m.family() == crate::ai::gguf::Family::Gemma)
        && let Err(e) = crate::ai::local::upgrade_gemma(&crate::folder::data())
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
            link(&from, &to).map_err(|e| format!("couldn't link {} for llama.cpp. Split models need a drive supporting file links: {e}", from.display()))?;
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
    /// was copied into Data's folders (store.rs). The old copy is left where it was.
    pub imported: bool,
}

impl Setup {
    /// Paths inside the WUPI folder are kept relative to it, so the folder can move.
    fn read() -> Setup {
        let mut s: Setup = fs::read_to_string(file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        for p in [&mut s.engine, &mut s.narrator, &mut s.custom, &mut s.embed, &mut s.stable].into_iter().flatten() {
            *p = crate::folder::load(p);
        }
        s
    }

    pub fn load(_app: &AppHandle) -> Setup {
        let mut s = Self::read();
        s.settle(&crate::folder::models());
        s
    }

    /// Remember the last custom file even for settings from before that field existed.
    fn settle(&mut self, models: &Path) {
        self.custom = self.custom.take().or_else(|| self.narrator.clone()).filter(|p| !self.own_preset(models, p));
    }

    pub fn save(&self, _app: &AppHandle) -> Result<(), String> {
        let f = file();
        if let Some(d) = f.parent() {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let mut s = self.clone();
        for p in [&mut s.engine, &mut s.narrator, &mut s.custom, &mut s.embed, &mut s.stable].into_iter().flatten() {
            *p = crate::folder::store(p);
        }
        let tmp = f.with_extension("tmp");
        fs::write(&tmp, serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &f).map_err(|e| e.to_string())?;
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

fn file() -> PathBuf {
    crate::folder::data().join("Settings").join("setup.json")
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
        Ok(bytes) => crate::logs::line(&format!("[download] {name}: done, {:.1} MB in {secs:.0} s ({:.1} MB/s)", *bytes as f64 / 1e6, *bytes as f64 / 1e6 / secs.max(0.001))),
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
        crate::logs::line(&format!("[download] {url} to {}{}", to.display(), if have > 0 { format!(", picking up at {have} bytes") } else { String::new() }));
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
    let file = if resumed {
        OpenOptions::new().append(true).open(&partial)
    } else {
        File::create(&partial)
    }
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
    // An engine the setup fetched for an older llama.cpp release counts as missing, so it's fetched
    // again (it can't run Qwen 4 or the MoE cache). A WUPI folder's own engine is left as it is.
    let current = s.engine.is_none() || s.engine_build == ENGINE_BUILD;
    let models = crate::folder::models();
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
    let dir = crate::folder::engine().join(&backend);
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
    let dir = crate::folder::engine().join(SD_DIR);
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

/// Fetches a release's zips into Engine's downloads folder (`release` is the address they're
/// under), then unpacks them into a fresh `dir`. Returns the program WUPI runs from it.
async fn install(app: &AppHandle, release: &str, assets: &[String], dir: PathBuf, on: &Channel<Progress>, kind: Unpack) -> Result<PathBuf, String> {
    let downloads = crate::folder::engine().join("downloads");
    fs::create_dir_all(&downloads).map_err(|e| e.to_string())?;
    let http = client()?;
    let parts = assets.len();
    let mut zips = Vec::new();
    for (i, name) in assets.iter().enumerate() {
        let to = downloads.join(name);
        if !to.is_file() {
            fetch(&http, &format!("{release}/{name}"), &to, i + 1, parts, on).await?;
        }
        zips.push(to);
    }
    // A fresh folder, so files from an older build never mix in. The engine running from it (a
    // re-download) is stopped first: Windows won't delete files a running program holds.
    let _ = on.send(Progress { stage: "unpack".into(), part: parts, parts, done: 0, total: 0 });
    if let Some(state) = app.try_state::<crate::ai::AiState>() && let Ok(a) = state.get() && a.runs_from(&dir) {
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
    // The zips are gone; their folder goes too, so Engine holds only the builds.
    let _ = fs::remove_dir(&downloads);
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
    let models = crate::folder::models();
    let files = targets(&models, &place, &urls)?;
    let first = files.first().ok_or("no model links")?.1.clone();
    let source = first.file_name().unwrap().to_string_lossy();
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
    if place == "memory" {
        choose(&app, "embed", first)
    } else {
        activate(&app, &source).await
    }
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
    if kind == "narrator" && path.parent().is_some_and(|d| crate::folder::same(d, &crate::folder::models()))
        && let Some(name) = path.file_name().and_then(|n| n.to_str()) && models::valid_source(name)
    {
        return activate(app, name).await;
    }
    choose(app, kind, path)
}

/// Windows locks a mapped model. Stop the engine just before a swap. The
/// setup flow reloads it on success. On failure restore the previous engine.
async fn activate(app: &AppHandle, source: &str) -> Result<String, String> {
    let models = crate::folder::models();
    let mut s = Setup::load(app);
    if !models::valid_source(source) {
        return Err("invalid model filename".into());
    }
    if !is_whole(&s.model_path(&models, source)) && !is_whole(&models.join(source)) {
        return Err("that model isn't on this PC anymore".into());
    }
    let kept = models.join(source);
    if split_name(source).is_some() && is_whole(&kept) && !can_link(&kept, &crate::folder::data().join("Cache")) {
        return choose(app, "narrator", kept);
    }
    let swapping = s.local_source.as_deref().is_some_and(|old| old != source)
        || s.narrator.as_ref().is_some_and(|p| crate::folder::same(p, &models.join(source)));
    if swapping && let Ok(old) = app.state::<crate::ai::AiState>().replace(Err("Switching models".into())) {
        old.shutdown().await;
    }
    // Read now: the swap renames the file.
    let before = s.narrator.as_deref().and_then(family_of);
    let result = s.activate(&models, source, |next, changed| {
        next.save(app)?;
        let path = next.narrator.as_ref().unwrap();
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
pub fn setup_sampler_defaults(app: AppHandle) -> crate::ai::local::LocalConfig {
    crate::ai::local::defaults_for(narrator_family(&app))
}

/// Which prompt format the local model chosen now reads: the setup's choice, else a WUPI folder's.
fn narrator_family(app: &AppHandle) -> crate::ai::gguf::Family {
    let s = Setup::load(app);
    let path = s.narrator.or_else(|| crate::ai::engine::Paths::find_root(app.path().resource_dir().ok()).map(|r| r.join("models").join("model.gguf")));
    path.and_then(|p| crate::ai::gguf::read_meta(&p).ok()).map(|m| m.family()).unwrap_or(crate::ai::gguf::Family::Gemma)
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
    let from = Setup::load(&app).custom.and_then(|p| p.parent().map(Path::to_path_buf)).filter(|d| d.is_dir()).unwrap_or_else(crate::folder::models);
    let picked = tauri::async_runtime::spawn_blocking(move || a.dialog().file().set_title("Choose a GGUF Model").add_filter("GGUF Model", &["gguf"]).set_directory(from).blocking_pick_file())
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
        if !s.own_preset(&crate::folder::models(), &path) {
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
fn family_of(path: &Path) -> Option<crate::ai::gguf::Family> {
    crate::ai::gguf::read_meta(path).ok().map(|m| m.family())
}

/// The family whose sampler a new local model starts on, or None to keep the sliders as they are:
/// two models of one family share their defaults, so what the player set still fits.
fn fresh_sampler(before: Option<crate::ai::gguf::Family>, path: &Path) -> Option<crate::ai::gguf::Family> {
    let now = family_of(path).unwrap_or(crate::ai::gguf::Family::Gemma);
    (before != Some(now)).then_some(now)
}

/// A new local model, after one of the family `before` (Settings > Local shows its sampler). The
/// stories' saved caches it can't use are cleared when the engine starts on it (engine.rs).
fn new_narrator(before: Option<crate::ai::gguf::Family>, path: &Path) {
    let Some(family) = fresh_sampler(before, path) else {
        crate::logs::line(&format!("[setup] new local model {}: same family, sampler kept", path.display()));
        return;
    };
    if let Err(e) = crate::ai::local::reset_for(family, &crate::folder::data()) {
        crate::logs::line(&format!("[setup] couldn't set the new model's sampler: {e}"));
    }
    crate::logs::line(&format!("[setup] new local model {} ({family:?}): sampler set to its own", path.display()));
}

/// Stops the download in progress (its `.part` stays, so trying again picks up from there).
#[tauri::command]
pub fn setup_cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// Deletes what stopped downloads left behind: the models' `.part` files and the engine's
/// downloads folder (its zips, whole or part fetched). Finished engines and models stay. Refused
/// while a download runs, since its file is still open; holding the slot keeps one from starting.
#[tauri::command]
pub fn setup_discard() -> Result<(), String> {
    let _slot = Slot::take()?;
    discard_partials(&crate::folder::models(), &crate::folder::engine().join("downloads"))
}

fn discard_partials(models: &Path, downloads: &Path) -> Result<(), String> {
    for dir in [models.to_path_buf(), models.join("Low"), models.join("High"), models.join("Custom")] {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("part")) {
                fs::remove_file(&p).map_err(|e| format!("couldn't delete {}: {e}", p.display()))?;
            }
        }
    }
    if downloads.exists() {
        fs::remove_dir_all(downloads).map_err(|e| format!("couldn't delete the engine's downloads: {e}"))?;
    }
    Ok(())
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
    let dir = crate::folder::root();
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
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_ANY};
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
            if RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), RRF_RT_ANY, std::ptr::null_mut(), std::ptr::null_mut(), &mut len) != 0 || len == 0 {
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
        text(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default()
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
        assert_eq!(stable_assets("cuda").unwrap().len(), 2, "the image engine and its CUDA runtime");
        assert_eq!(stable_assets("vulkan").unwrap(), vec![format!("{SD_NAME}-bin-win-vulkan-x64.zip")]);
        assert!(stable_assets("metal").is_err());
    }

    /// A Models folder of its own for a test, gone when it ends.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Folder {
            let dir = std::env::temp_dir().join(format!("wupi-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }
        fn put(&self, name: &str) -> PathBuf {
            let p = self.0.join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, format!("GGUF {name}")).unwrap();
            p
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn migrate(f: &Folder, s: &mut Setup) {
        models::migrate(&f.0, s, |_| Ok(()), |_| true);
        s.settle(&f.0);
    }

    #[test]
    fn old_low_and_memory_are_renamed_and_still_found() {
        for (id, old) in [("flat", LOW), ("nested", "Low/model.gguf")] {
            let f = Folder::new(id);
            let mut s = Setup { narrator: Some(f.put(old)), embed: Some(f.put(OLD_MEMORY)), ..Setup::default() };
            migrate(&f, &mut s);
            let local = f.0.join("local.gguf");
            assert_eq!(s.narrator.as_ref(), Some(&local));
            assert_eq!(fs::read_to_string(&local).unwrap(), format!("GGUF {old}"));
            assert_eq!(s.embed, Some(f.0.join(MEMORY)));
            assert_eq!(memory_name(s.embed.as_ref().unwrap()), OLD_MEMORY);
            assert!(!f.0.join("Low").exists());
            assert_eq!(s.pick_of(&f.0, &local), "low");
            assert_eq!(s.custom, None);
            assert!(models::migrate(&f.0, &mut s, |_| Ok(()), |_| true).is_empty());
        }
    }

    #[test]
    fn old_split_high_is_preserved_as_custom_and_swaps_with_new_high() {
        let f = Folder::new("old-high");
        let one = f.put("High/model-00001-of-00002.gguf");
        f.put("High/model-00002-of-00002.gguf");
        f.put("Low/model.gguf");
        let mut s = Setup { narrator: Some(one), ..Setup::default() };
        migrate(&f, &mut s);
        let local = f.0.join("local-1-of-2.gguf");
        assert_eq!(s.narrator.as_ref(), Some(&local));
        assert!(is_whole(&local));
        assert_eq!(s.pick_of(&f.0, &local), "custom");
        assert_eq!(s.custom, s.narrator);
        assert!(!s.model_path(&f.0, HIGH).exists());
        assert!(s.model_path(&f.0, LOW).is_file());
        assert!(fs::read_dir(&f.0).unwrap().all(|e| e.unwrap().path().is_file()));
        assert!(models::migrate(&f.0, &mut s, |_| Ok(()), |_| true).is_empty());
        f.put(HIGH);
        s.activate(&f.0, HIGH, |_, _| Ok(())).unwrap();
        assert_eq!(s.narrator, Some(f.0.join("local.gguf")));
        let previous = s.custom.clone().unwrap();
        assert!(is_whole(&previous));
        s.activate(&f.0, previous.file_name().unwrap().to_str().unwrap(), |_, _| Ok(())).unwrap();
        assert!(is_whole(&local) && is_whole(&f.0.join(HIGH)));
        assert_eq!(s.narrator, Some(local));
    }

    #[test]
    fn custom_downloads_are_flat_even_when_the_remote_name_is_reserved() {
        for (id, name) in [("one", "mine.gguf"), ("reserved", "local.gguf"), ("dev", "model.gguf"), ("memory-name", "memory.gguf")] {
            let f = Folder::new(id);
            let memory = f.put(MEMORY);
            let mut s = Setup { narrator: Some(f.put(&format!("Custom/{name}"))), ..Setup::default() };
            f.put("Custom/other.gguf");
            migrate(&f, &mut s);
            assert_eq!(fs::read_to_string(memory).unwrap(), "GGUF memory.gguf");
            assert!(f.0.join("other.gguf").is_file() && !f.0.join("Custom").exists());
            assert_eq!(s.narrator, Some(f.0.join("local.gguf")));
            assert_eq!(s.custom, s.narrator);
            assert_eq!(fs::read_to_string(s.narrator.unwrap()).unwrap(), format!("GGUF Custom/{name}"));
        }
    }

    #[test]
    fn migration_keeps_unrelated_files_and_partial_downloads() {
        let f = Folder::new("migration-part");
        let keep = f.put("High/notes.txt");
        f.put("Low/model.gguf.part");
        let one = f.put("High/model-00001-of-00002.gguf");
        f.put("High/model-00002-of-00002.gguf.part");
        f.put("Custom/mine.gguf.part");
        let mut s = Setup { narrator: Some(one), ..Setup::default() };
        migrate(&f, &mut s);
        assert!(keep.is_file() && !f.0.join("Low").exists());
        assert!(f.0.join(format!("{LOW}.part")).is_file());
        assert!(f.0.join("mine.gguf.part").is_file());
        assert!(!f.0.join(format!("{HIGH}.part")).exists());
        let one = s.narrator.unwrap();
        assert!(one.is_file() && !is_whole(&one));
        assert!(one.with_file_name(parts_of(one.file_name().unwrap().to_str().unwrap())[1].clone()).with_extension("gguf.part").is_file());
    }

    #[test]
    fn migration_does_not_overwrite_existing_files_or_split_a_pair() {
        let f = Folder::new("blocked");
        let one = f.put("High/model-00001-of-00002.gguf");
        f.put("High/model-00002-of-00002.gguf");
        let other = f.put("Qwen4-35B-A3B-Uncensored-Heretic-v3-UD-Q4_K_XL-00002-of-00002.gguf");
        let local = f.put("local.gguf");
        let before = fs::read(&other).unwrap();
        f.put("Low/model.gguf");
        let mut s = Setup::default();
        migrate(&f, &mut s);
        assert!(is_whole(&one));
        assert_eq!(fs::read(other).unwrap(), before);
        // The local.gguf nobody wrote down is the player's own: kept, and out of the way of a swap.
        assert_eq!((s.narrator.as_ref(), s.custom.as_ref()), (Some(&local), Some(&local)));
        s.activate(&f.0, LOW, |_, _| Ok(())).unwrap();
        assert_eq!(s.custom, Some(f.0.join("linked-local.gguf")));
        assert_eq!(fs::read(s.custom.unwrap()).unwrap(), b"GGUF local.gguf");
        assert_eq!(fs::read(local).unwrap(), b"GGUF Low/model.gguf");
    }

    #[test]
    fn an_installed_model_is_recognized_without_its_settings() {
        assert_eq!(models::recognize("local.gguf", 6_249_794_528), LOW);
        assert_eq!(models::recognize("local.gguf", 17_724_664_928), HIGH);
        assert_eq!(models::recognize("local.gguf", 5), "linked-local.gguf");
        let f = Folder::new("lost-settings");
        let one = f.put("local-1-of-2.gguf");
        f.put("local-2-of-2.gguf");
        let mut s = Setup::default();
        migrate(&f, &mut s);
        assert_eq!((s.narrator.as_ref(), s.pick_of(&f.0, &one)), (Some(&one), "custom"));
        f.put(HIGH);
        s.activate(&f.0, HIGH, |_, _| Ok(())).unwrap();
        let mine = s.custom.clone().unwrap();
        assert!(mine != one && is_whole(&mine), "its files move out of the way together");
        s.activate(&f.0, mine.file_name().unwrap().to_str().unwrap(), |_, _| Ok(())).unwrap();
        assert!(is_whole(&one) && f.0.join(HIGH).is_file());
    }

    #[test]
    fn the_sliders_stay_between_models_of_one_family() {
        use crate::ai::gguf::Family;
        let f = Folder::new("families");
        // The smallest GGUF that says what it is: a header and its architecture.
        let model = |name: &str, arch: &str| {
            let mut b = b"GGUF".to_vec();
            b.extend(3u32.to_le_bytes());
            b.extend(0u64.to_le_bytes());
            b.extend(1u64.to_le_bytes());
            for (text, kind) in [("general.architecture", Some(8u32)), (arch, None)] {
                b.extend((text.len() as u64).to_le_bytes());
                b.extend(text.as_bytes());
                b.extend(kind.map(u32::to_le_bytes).into_iter().flatten());
            }
            let p = f.0.join(name);
            fs::write(&p, b).unwrap();
            p
        };
        let (low, high, qwen) = (model("low.gguf", "gemma4"), model("high.gguf", "gemma4"), model("qwen.gguf", "qwen4exp"));
        assert_eq!((family_of(&low), family_of(&qwen)), (Some(Family::Gemma), Some(Family::Qwen)));
        assert_eq!(fresh_sampler(family_of(&low), &high), None, "Low to High keeps them");
        assert_eq!(fresh_sampler(family_of(&low), &qwen), Some(Family::Qwen));
        assert_eq!(fresh_sampler(family_of(&qwen), &high), Some(Family::Gemma));
        assert_eq!(fresh_sampler(family_of(&f.0.join("gone.gguf")), &high), Some(Family::Gemma), "nothing known of the one before");
    }

    #[test]
    fn a_swap_cut_off_before_its_save_is_put_right() {
        // Low was installed. Its file has moved back, the new one hasn't moved in yet.
        let f = Folder::new("cut-first");
        let local = f.0.join("local.gguf");
        f.put(LOW);
        f.put(HIGH);
        let was = Setup { narrator: Some(local.clone()), local_source: Some(LOW.into()), ..Setup::default() };
        let mut s = was.clone();
        migrate(&f, &mut s);
        assert_eq!((s.narrator.as_ref(), s.pick_of(&f.0, &local)), (Some(&local), "low"));
        assert!(!f.0.join(LOW).exists() && f.0.join(HIGH).is_file());
        // Both have moved: what's installed isn't Low anymore, and Low is found under its own name.
        let f = Folder::new("cut-second");
        f.put(LOW);
        let local = f.put("local.gguf");
        let mut s = Setup { narrator: Some(local.clone()), ..was };
        migrate(&f, &mut s);
        assert_ne!(s.local_source.as_deref(), Some(LOW));
        assert_eq!(s.narrator.as_ref(), Some(&local));
        assert_eq!(s.model_path(&f.0, LOW), f.0.join(LOW));
        s.activate(&f.0, LOW, |_, _| Ok(())).unwrap();
        assert_eq!(fs::read_to_string(local).unwrap(), format!("GGUF {LOW}"));
    }

    #[test]
    fn without_links_a_split_model_keeps_names_llama_cpp_can_read() {
        let f = Folder::new("no-links");
        let mut s = Setup { narrator: Some(f.put("High/model-00001-of-00002.gguf")), ..Setup::default() };
        f.put("High/model-00002-of-00002.gguf");
        models::migrate(&f.0, &mut s, |_| Ok(()), |_| false);
        s.settle(&f.0);
        let one = s.narrator.clone().unwrap();
        assert!(is_whole(&one) && one.to_string_lossy().ends_with("-00001-of-00002.gguf"));
        assert_eq!((s.local_source.as_ref(), s.custom.as_ref()), (None, Some(&one)));
        assert!(SplitLinks::make(&one, &f.0, |_, _| Err(std::io::Error::other("unavailable"))).unwrap().first().is_none());
        let cache = f.0.join("Cache");
        assert!(can_link(&one, &cache) && !cache.join("wupi-link-check").exists());
    }

    #[test]
    fn an_old_high_that_wasnt_in_use_is_kept_under_custom() {
        let f = Folder::new("idle-high");
        f.put("High/model-00001-of-00002.gguf");
        f.put("High/model-00002-of-00002.gguf");
        let mut s = Setup { narrator: Some(f.put("Low/model.gguf")), ..Setup::default() };
        migrate(&f, &mut s);
        assert_eq!(s.pick_of(&f.0, s.narrator.as_ref().unwrap()), "low");
        let old = s.custom.clone().unwrap();
        assert!(is_whole(&old) && old.to_string_lossy().contains("Qwen4"));
        assert!(models::migrate(&f.0, &mut s, |_| Ok(()), |_| true).is_empty(), "once");
        s.activate(&f.0, old.file_name().unwrap().to_str().unwrap(), |_, _| Ok(())).unwrap();
        assert!(is_whole(s.narrator.as_ref().unwrap()) && f.0.join(LOW).is_file());
        // One of the player's own, in use or used last, stays what Custom goes back to.
        for in_use in [true, false] {
            let f = Folder::new(if in_use { "own-in-use" } else { "own-last" });
            f.put("High/model-00001-of-00002.gguf");
            f.put("High/model-00002-of-00002.gguf");
            let mine = f.put("Elsewhere/mine.gguf");
            let mut s = if in_use {
                Setup { narrator: Some(mine.clone()), ..Setup::default() }
            } else {
                Setup { narrator: Some(f.put("Low/model.gguf")), custom: Some(mine.clone()), ..Setup::default() }
            };
            migrate(&f, &mut s);
            assert_eq!(s.custom, Some(mine));
        }
    }

    #[test]
    fn switching_presets_keeps_the_other_download_and_rolls_back_on_save_failure() {
        let f = Folder::new("swap");
        let active = f.0.join("local.gguf");
        let mut s = Setup::default();
        for (place, source) in [("high", HIGH), ("low", LOW)] {
            let links = [format!("https://example.com/{source}")];
            let dest = targets(&f.0, place, &links).unwrap()[0].1.clone();
            assert_eq!(dest.parent(), Some(f.0.as_path()));
            f.put(source);
            s.activate(&f.0, source, |next, changed| {
                assert!(changed && next.narrator.as_ref() == Some(&active));
                Ok(())
            }).unwrap();
            assert_eq!(s.pick_of(&f.0, &active), place);
            assert_eq!(s.model_path(&f.0, source), active);
        }
        assert!(s.activate(&f.0, HIGH, |_, _| Err::<(), _>("failed".into())).is_err());
        assert_eq!(fs::read_to_string(&active).unwrap(), format!("GGUF {LOW}"));
        assert_eq!(s.local_source.as_deref(), Some(LOW));
        s.activate(&f.0, HIGH, |_, _| Ok(())).unwrap();
        assert_eq!(fs::read_to_string(&active).unwrap(), format!("GGUF {HIGH}"));
        assert_eq!(fs::read_to_string(f.0.join(LOW)).unwrap(), format!("GGUF {LOW}"));
        assert!(!f.0.join("High").exists() && !f.0.join("Low").exists());
    }

    #[test]
    fn old_single_high_keeps_its_selection_and_external_custom_history() {
        let f = Folder::new("old-both");
        let mine = f.put("Elsewhere/mine.gguf");
        let mut s = Setup { narrator: Some(f.put("High/model.gguf")), custom: Some(mine.clone()), ..Setup::default() };
        f.put("Low/model.gguf");
        migrate(&f, &mut s);
        assert_eq!(s.narrator, Some(f.0.join("local.gguf")));
        assert_eq!(s.local_source.as_deref(), Some(HIGH));
        assert!(s.model_path(&f.0, LOW).is_file());
        assert_eq!(s.custom, Some(mine));
    }

    #[test]
    fn a_lone_linked_download_without_settings_is_recovered() {
        let f = Folder::new("recover-linked");
        f.put("Custom/story.gguf");
        let mut s = Setup::default();
        migrate(&f, &mut s);
        assert_eq!(s.narrator, Some(f.0.join("local.gguf")));
        assert_eq!(s.local_source.as_deref(), Some("story.gguf"));
        assert!(!f.0.join("Custom").exists());
    }

    #[test]
    fn the_engine_can_open_short_names_through_real_filesystem_links() {
        let f = Folder::new("real-split-links");
        let first = f.put("local-1-of-2.gguf");
        let second = f.put("local-2-of-2.gguf");
        let cache = f.0.join("Cache");
        fs::create_dir(&cache).unwrap();
        let links = SplitLinks::prepare(&first, &cache).unwrap();
        assert!(is_whole(links.first().unwrap()));
        fs::write(&second, b"GGUF second").unwrap();
        assert_eq!(fs::read(&links.0[1]).unwrap(), b"GGUF second");
        drop(links);
        assert!(is_whole(&first) && fs::read_dir(&cache).unwrap().next().is_none());
        // A crash leaves them behind: the next start clears them, whatever model it runs.
        std::mem::forget(SplitLinks::prepare(&first, &cache).unwrap());
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 2);
        assert!(SplitLinks::prepare(&f.put("local.gguf"), &cache).unwrap().first().is_none());
        assert!(is_whole(&first) && fs::read_dir(cache).unwrap().next().is_none());
    }

    #[test]
    fn short_shard_names_survive_settings_reload_and_server_restarts() {
        let f = Folder::new("short-shards");
        let first = f.put("Custom/Story-00001-of-00003.gguf");
        f.put("Custom/Story-00002-of-00003.gguf");
        f.put("Custom/Story-00003-of-00003.gguf");
        let mut s = Setup { narrator: Some(first), ..Setup::default() };
        migrate(&f, &mut s);
        let s: Setup = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        let model = s.narrator.unwrap();
        assert_eq!(model, f.0.join("local-1-of-3.gguf"));
        assert_eq!(parts_of("local-3-of-3.gguf"), ["local-1-of-3.gguf", "local-2-of-3.gguf", "local-3-of-3.gguf"]);
        assert!(is_whole(&model) && !f.0.join("Custom").exists());
        let cache = f.0.join("cache");
        fs::create_dir(&cache).unwrap();
        // Use tiny fixtures to test link naming and lifetime even on filesystems
        // which don't allow the test process to create links.
        for _ in 0..2 {
            let aliases = SplitLinks::make(&model, &cache, |from, to| fs::copy(from, to).map(|_| ())).unwrap();
            assert_eq!(aliases.first(), Some(&cache.join("wupi-split-00001-of-00003.gguf")));
            assert!(is_whole(aliases.first().unwrap()));
            assert_eq!(fs::read(&aliases.0[2]).unwrap(), fs::read(f.0.join("local-3-of-3.gguf")).unwrap());
            drop(aliases);
            assert!(is_whole(&model) && fs::read_dir(&cache).unwrap().next().is_none());
        }
        let failed = SplitLinks::make(&model, &cache, |from, to| {
            if named(from, "local-2-of-3.gguf") {
                return Err(std::io::Error::other("unavailable"));
            }
            fs::copy(from, to).map(|_| ())
        });
        assert!(failed.is_err() && fs::read_dir(cache).unwrap().next().is_none());
    }

    #[test]
    fn a_model_in_several_files_is_fetched_and_checked_whole() {
        let f = Folder::new("split");
        let link = |s: &str| vec![s.to_string()];
        let got = targets(&f.0, "custom", &link("https://huggingface.co/a/b/blob/main/Q4/Big%20One-00002-of-00003.gguf?download=true")).unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].0, "https://huggingface.co/a/b/resolve/main/Q4/Big%20One-00001-of-00003.gguf?download=true");
        assert_eq!(got[2].1, f.0.join("Big One-00003-of-00003.gguf"));
        let one = targets(&f.0, "custom", &link("https://example.com/m/mine.gguf")).unwrap();
        assert_eq!(one, vec![("https://example.com/m/mine.gguf".to_string(), f.0.join("mine.gguf"))]);
        assert!(targets(&f.0, "low", &link("https://example.com/long-name.gguf")).is_err());
        assert_eq!(targets(&f.0, "memory", &link("https://example.com/long-name.gguf")).unwrap()[0].1, f.0.join("memory.gguf"));
        assert!(targets(&f.0, "high", &link("https://example.com/x.gguf")).is_err());
        assert!(targets(&f.0, "elsewhere", &link("https://example.com/x.gguf")).is_err());
        assert_eq!(split_name("model-00000-of-00002.gguf"), None);
        assert_eq!(split_name("é.gguf"), None);

        let first = f.put("High/model-00001-of-00002.gguf");
        assert!(!is_whole(&first), "the second file is missing");
        f.put("High/model-00002-of-00002.gguf");
        assert!(is_whole(&first));
        assert!(is_whole(&f.put("mine.gguf")));
        // An older version kept a linked model in Models itself.
        assert_eq!(targets(&f.0, "custom", &link("https://example.com/m/mine.gguf")).unwrap()[0].1, f.0.join("mine.gguf"));
    }

    #[test]
    fn discarding_deletes_only_partial_downloads() {
        let root = std::env::temp_dir().join(format!("wupi-discard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let models = root.join("Models");
        let downloads = root.join("Engine").join("downloads");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&downloads).unwrap();
        fs::write(models.join("story.gguf"), b"GGUF").unwrap();
        fs::write(models.join("big.gguf.part"), b"GG").unwrap();
        fs::create_dir_all(models.join("High")).unwrap();
        fs::write(models.join("High").join("model-00001-of-00002.gguf.part"), b"GG").unwrap();
        fs::write(downloads.join("llama.zip.part"), b"PK").unwrap();
        discard_partials(&models, &downloads).unwrap();
        assert!(models.join("story.gguf").is_file(), "finished models stay");
        assert!(!models.join("big.gguf.part").exists() && fs::read_dir(models.join("High")).unwrap().next().is_none());
        assert!(!downloads.exists());
        // Nothing left to delete is fine too.
        discard_partials(&models, &downloads).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn graphics_cards_pick_their_engine() {
        let nvidia = backend_for("NVIDIA GeForce RTX 4090");
        assert!(nvidia == "cuda" || nvidia == detect_gpu(), "CUDA, when NVIDIA's driver is there");
        assert_ne!(backend_for("AMD Radeon RX 7900 XTX"), "cuda");
        assert_ne!(backend_for("Intel(R) Arc(TM) A770 Graphics"), "cuda");
    }

    #[cfg(windows)]
    #[test]
    fn this_pc_can_be_read() {
        assert!(machine::ram() > 0, "installed memory");
        assert!(machine::free(&std::env::temp_dir()) > 0, "free disk space");
        // Graphics cards and the processor name depend on the PC; reading them mustn't fail.
        eprintln!("graphics {:?}, processor {:?}, memory {}", machine::gpus(), machine::cpu(), machine::ram());
    }
}
