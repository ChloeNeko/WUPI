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

/* Where the models go. WUPI's own have plain names, a folder per choice, so both can stay on the PC
   and changing between them is instant:

     Models\Low\model.gguf                   the small one
     Models\High\model-00001-of-00002.gguf   the big one, which comes as two files
     Models\Custom\                          what came from a link, each under its own name
     Models\memory.gguf                      the memory

   llama.cpp finds the second file of a model by the "-00001-of-00002" in the first one's name, so
   that part has to stay. Never put a model.gguf in Models itself: with Engine beside it, WUPI would
   take its own folder for a dev checkout (ai::engine::Paths::find_root). And when Low, High or the
   memory becomes another model one day, it needs new names here: a file already under these would be
   taken for it. */

/// One of the models WUPI picks itself: its folder in Models, then each file's name now and the one
/// older versions saved it under.
struct Own {
    dir: &'static str,
    files: &'static [(&'static str, &'static str)],
}

const LOW: Own = Own { dir: "Low", files: &[("model.gguf", "Gemma-4-E4B-Uncensored-HauhauCS-Aggressive-Q6_K_P.gguf")] };
const HIGH: Own = Own {
    dir: "High",
    files: &[
        ("model-00001-of-00002.gguf", "Qwen4-35B-A3B-Uncensored-Heretic-v3-UD-Q4_K_XL-00001-of-00002.gguf"),
        ("model-00002-of-00002.gguf", "Qwen4-35B-A3B-Uncensored-Heretic-v3-UD-Q4_K_XL-00002-of-00002.gguf"),
    ],
};
const MEMORY: Own = Own { dir: "", files: &[("memory.gguf", "embeddinggemma-2-Q8_0.gguf")] };
const CUSTOM_DIR: &str = "Custom";

fn named(p: &Path, name: &str) -> bool {
    p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name))
}

impl Own {
    fn paths(&self, models: &Path) -> Vec<PathBuf> {
        let dir = if self.dir.is_empty() { models.to_path_buf() } else { models.join(self.dir) };
        self.files.iter().map(|(now, _)| dir.join(now)).collect()
    }

    /// Whether `p` is this model, in its own place or, under its old name, anywhere on the PC.
    fn is(&self, models: &Path, p: &Path) -> bool {
        named(p, self.files[0].1) || crate::folder::same(p, &self.paths(models)[0])
    }

    /// Gives files saved under their old names the ones they have now, half downloaded ones too, so
    /// an update never fetches them again. All of a model's files move, or none do.
    fn rename(&self, models: &Path) -> Option<String> {
        let mut moves = Vec::new();
        for (to, (_, before)) in self.paths(models).into_iter().zip(self.files) {
            for end in ["", ".part"] {
                let from = models.join(format!("{before}{end}"));
                let to = PathBuf::from(format!("{}{end}", to.display()));
                if from.is_file() && !to.exists() {
                    moves.push((from, to));
                }
            }
        }
        if moves.is_empty() {
            return None;
        }
        for (i, (from, to)) in moves.iter().enumerate() {
            let made = to.parent().map_or(Ok(()), fs::create_dir_all);
            if let Err(e) = made.and_then(|_| fs::rename(from, to)) {
                for (from, to) in &moves[..i] {
                    let _ = fs::rename(to, from);
                }
                return Some(format!("[setup] {} keeps its old name for now: {e}", from.display()));
            }
        }
        Some(format!("[setup] {} is now {}", moves[0].0.display(), moves[0].1.display()))
    }
}

/// Renames what older versions downloaded (once, before the AI starts). Returns what it did.
pub fn tidy_models() -> Vec<String> {
    let models = crate::folder::models();
    [LOW, HIGH, MEMORY].iter().filter_map(|m| m.rename(&models)).collect()
}

/// A model's path as the setup wrote it down, or where the file is since it was renamed.
fn settled(models: &Path, p: PathBuf) -> PathBuf {
    if p.is_file() || !p.parent().is_some_and(|d| crate::folder::same(d, models)) {
        return p;
    }
    [LOW, HIGH, MEMORY].iter().find(|m| named(&p, m.files[0].1)).map(|m| m.paths(models).swap_remove(0)).filter(|now| now.is_file()).unwrap_or(p)
}

/// Which choice in Settings > Local a local model is.
fn pick_of(models: &Path, p: &Path) -> &'static str {
    if LOW.is(models, p) {
        "low"
    } else if HIGH.is(models, p) {
        "high"
    } else {
        "custom"
    }
}

/// Whether a local model is where Low or High is kept, so its choice finds it again. Any other,
/// Low's or High's own file kept somewhere else included, is remembered as the player's.
fn in_place(models: &Path, p: &Path) -> bool {
    [LOW, HIGH].iter().any(|m| crate::folder::same(p, &m.paths(models)[0]))
}

/// The memory model's name as the stories know it. Their memories are tied to the model that made
/// them by its name, so its plain name must not look like another model (every memory would be
/// made again).
pub fn memory_name(p: &Path) -> String {
    let (now, before) = MEMORY.files[0];
    if named(p, now) { before.into() } else { p.file_name().unwrap_or_default().to_string_lossy().into_owned() }
}

/// A file of a model that comes as several: "x-00002-of-00003.gguf" is ("x", 3).
fn split_name(name: &str) -> Option<(&str, usize)> {
    let end = name.len().checked_sub("-00001-of-00002.gguf".len())?;
    let (stem, tail) = (name.get(..end)?, name.get(end..)?.to_ascii_lowercase());
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<usize>().ok()).flatten();
    let (at, of) = tail.strip_prefix('-')?.strip_suffix(".gguf")?.split_once("-of-")?;
    let (at, of) = (digits(at)?, digits(of)?);
    ((1..=of).contains(&at) && of <= 99).then_some((stem, of))
}

/// Every file of the model `name` belongs to, the first one first.
fn parts_of(name: &str) -> Vec<String> {
    match split_name(name) {
        Some((stem, of)) => (1..=of).map(|i| format!("{stem}-{i:05}-of-{of:05}.gguf")).collect(),
        None => vec![name.to_string()],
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
    pub fn load(_app: &AppHandle) -> Setup {
        let mut s: Setup = fs::read_to_string(file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        for p in [&mut s.engine, &mut s.narrator, &mut s.custom, &mut s.embed, &mut s.stable].into_iter().flatten() {
            *p = crate::folder::load(p);
        }
        s.settle(&crate::folder::models());
        s
    }

    /// Follows the models to where they are now, and remembers one of the player's own from before
    /// WUPI kept it.
    fn settle(&mut self, models: &Path) {
        for p in [&mut self.narrator, &mut self.custom, &mut self.embed].into_iter().flatten() {
            *p = settled(models, std::mem::take(p));
        }
        self.custom = self.custom.take().or_else(|| self.narrator.clone()).filter(|p| !in_place(models, p));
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
    let pick = narrator.path.as_ref().filter(|_| narrator.ok).map(|p| pick_of(&models, Path::new(p)).to_string());
    let own = |m: &Own| item(m.paths(&models).first().map(PathBuf::as_path), is_whole);
    Status {
        done: s.done,
        tour: s.tour,
        mode: if s.mode.is_empty() { "local".into() } else { s.mode.clone() },
        gpu: detect_gpu().into(),
        engine: item(engine.as_deref(), |_| current),
        narrator,
        pick,
        low: own(&LOW),
        high: own(&HIGH),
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

/// Where a download goes: its links with the file each becomes. `place` is low, high, memory, or
/// custom, where one link to a model that comes as several files stands for all of them.
fn targets(models: &Path, place: &str, urls: &[String]) -> Result<Vec<(String, PathBuf)>, String> {
    let links = urls.iter().map(|u| direct_link(u)).collect::<Result<Vec<_>, _>>()?;
    let own = match place {
        "low" => LOW,
        "high" => HIGH,
        "memory" => MEMORY,
        "custom" => {
            let [(url, name)] = links.as_slice() else { return Err("one link at a time".into()) };
            let names = parts_of(name);
            // One an older version saved in Models itself is used from there.
            let dir = if names.iter().all(|n| models.join(n).is_file()) { models.to_path_buf() } else { models.join(CUSTOM_DIR) };
            let end = split_name(name).map(|(stem, _)| &name[stem.len()..]);
            return Ok(names
                .iter()
                .map(|n| {
                    let link = match end.and_then(|end| url.rfind(end).map(|at| (at, end.len()))) {
                        Some((at, len)) => format!("{}{}{}", &url[..at], &n[n.len() - len..], &url[at + len..]),
                        None => url.clone(),
                    };
                    (link, dir.join(n))
                })
                .collect());
        }
        _ => return Err("no such model".into()),
    };
    let files = own.paths(models);
    if links.len() != files.len() {
        return Err("that isn't every file of the model".into());
    }
    Ok(links.into_iter().map(|(url, _)| url).zip(files).collect())
}

/// Fetches a model from its links (each file is one part of the progress) and makes it the one WUPI
/// runs. `place` says which it is (see [`targets`]). Files already here aren't fetched again.
#[tauri::command]
pub async fn setup_model(app: AppHandle, place: String, urls: Vec<String>, on: Channel<Progress>) -> Result<String, String> {
    let files = targets(&crate::folder::models(), &place, &urls)?;
    let _slot = Slot::take()?;
    let http = client()?;
    for (i, (url, to)) in files.iter().enumerate() {
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        if !(to.is_file() && is_gguf(to)) {
            fetch(&http, url, to, i + 1, files.len(), &on).await?;
        }
        if !is_gguf(to) {
            let _ = fs::remove_file(to);
            return Err("that download isn't a GGUF model".into());
        }
    }
    let first = files.into_iter().next().map(|(_, to)| to).ok_or("no model links")?;
    choose(&app, if place == "memory" { "embed" } else { "narrator" }, first)
}

/// Goes back to a local model already on this PC: low, high, or the player's own used last.
#[tauri::command]
pub fn setup_model_use(app: AppHandle, place: String) -> Result<String, String> {
    let models = crate::folder::models();
    let path = match place.as_str() {
        "low" => LOW.paths(&models).swap_remove(0),
        "high" => HIGH.paths(&models).swap_remove(0),
        "custom" => Setup::load(&app).custom.ok_or("no model of your own was chosen yet")?,
        _ => return Err("no such model".into()),
    };
    if !is_whole(&path) {
        return Err("that model isn't on this PC anymore".into());
    }
    choose(&app, "narrator", path)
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
    if !is_whole(&p) {
        return Err("some of that model's files are missing beside it".into());
    }
    choose(&app, &kind, p).map(Some)
}

fn choose(app: &AppHandle, kind: &str, path: PathBuf) -> Result<String, String> {
    let mut s = Setup::load(app);
    let changed = kind == "narrator" && s.narrator.as_deref() != Some(path.as_path());
    if kind == "narrator" {
        if !in_place(&crate::folder::models(), &path) {
            s.custom = Some(path.clone());
        }
        s.narrator = Some(path.clone());
    } else {
        s.embed = Some(path.clone());
    }
    s.save(app)?;
    if changed {
        new_narrator(&path);
    }
    Ok(path.display().to_string())
}

/// A new local model: its sampler becomes that model's own (Settings > Local shows it). The
/// stories' saved caches it can't use are cleared when the engine starts on it (engine.rs).
fn new_narrator(path: &Path) {
    let family = crate::ai::gguf::read_meta(path).map(|m| m.family()).unwrap_or(crate::ai::gguf::Family::Gemma);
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
    for dir in [models.to_path_buf(), models.join(LOW.dir), models.join(HIGH.dir), models.join(CUSTOM_DIR)] {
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

    #[test]
    fn models_under_their_old_names_are_renamed_and_still_found() {
        let f = Folder::new("rename");
        let (low, one, two, memory) = (LOW.files[0].1, HIGH.files[0].1, HIGH.files[1].1, MEMORY.files[0].1);
        let old: Vec<PathBuf> = [low, one, memory].iter().map(|n| f.put(n)).collect();
        f.put(&format!("{two}.part"));
        let mine = f.put("Fenrir-X-26B.gguf");
        assert_eq!([LOW, HIGH, MEMORY].iter().filter_map(|m| m.rename(&f.0)).count(), 3);
        let now = |p: &Path| settled(&f.0, p.to_path_buf());
        assert_eq!(now(&old[0]), f.0.join("Low").join("model.gguf"));
        assert_eq!(now(&old[1]), f.0.join("High").join("model-00001-of-00002.gguf"));
        assert_eq!(now(&old[2]), f.0.join("memory.gguf"));
        assert_eq!(fs::read_to_string(now(&old[1])).unwrap(), format!("GGUF {one}"), "the same file");
        assert!(f.0.join("High").join("model-00002-of-00002.gguf.part").is_file(), "a half download picks up where it was");
        assert_eq!(now(&mine), mine, "the player's own keeps its name and place");
        assert!(mine.is_file());
        assert!([LOW, HIGH, MEMORY].iter().all(|m| m.rename(&f.0).is_none()), "nothing left to do the next time");
        // Not there under either name: left as it was written, for the setup to notice.
        let gone = Folder::new("gone");
        assert_eq!(settled(&gone.0, gone.0.join(low)), gone.0.join(low));
        assert_eq!((pick_of(&f.0, &now(&old[0])), pick_of(&f.0, &now(&old[1])), pick_of(&f.0, &mine)), ("low", "high", "custom"));
        assert_eq!(pick_of(&f.0, &Path::new("D:\\Models").join(one)), "high", "the same model kept somewhere else");
        assert_eq!(memory_name(&now(&old[2])), memory, "the stories' memories still belong to it");
        assert_eq!(memory_name(Path::new("other.gguf")), "other.gguf");
    }

    #[test]
    fn a_model_kept_somewhere_else_isnt_lost_when_another_is_picked() {
        let f = Folder::new("remember");
        let mut s = Setup { narrator: Some(f.put(&format!("Elsewhere/{}", HIGH.files[0].1))), ..Setup::default() };
        s.settle(&f.0);
        assert_eq!(s.custom, s.narrator, "WUPI's own model, but not where High looks for it");
        s.narrator = Some(f.put("Low/model.gguf"));
        let kept = s.custom.clone();
        s.settle(&f.0);
        assert_eq!(s.custom, kept);
        // One that couldn't be renamed the last time, and is now: Low finds it by itself.
        s.custom = Some(f.put(LOW.files[0].1));
        fs::remove_file(f.0.join("Low").join("model.gguf")).unwrap();
        LOW.rename(&f.0);
        s.settle(&f.0);
        assert_eq!(s.custom, None);
    }

    #[test]
    fn a_model_that_cant_be_renamed_stays_whole_under_its_old_name() {
        let f = Folder::new("stuck");
        let (one, two) = (f.put(HIGH.files[0].1), f.put(HIGH.files[1].1));
        // Something in the way: a file where the folder should go.
        fs::write(f.0.join("High"), "x").unwrap();
        assert!(HIGH.rename(&f.0).is_some_and(|n| n.contains("keeps its old name")));
        assert!(one.is_file() && two.is_file() && is_whole(&one));
        assert_eq!(settled(&f.0, one.clone()), one);
    }

    #[test]
    fn a_model_in_several_files_is_fetched_and_checked_whole() {
        let f = Folder::new("split");
        let link = |s: &str| vec![s.to_string()];
        let got = targets(&f.0, "custom", &link("https://huggingface.co/a/b/blob/main/Q4/Big%20One-00002-of-00003.gguf?download=true")).unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].0, "https://huggingface.co/a/b/resolve/main/Q4/Big%20One-00001-of-00003.gguf?download=true");
        assert_eq!(got[2].1, f.0.join("Custom").join("Big One-00003-of-00003.gguf"));
        let one = targets(&f.0, "custom", &link("https://example.com/m/mine.gguf")).unwrap();
        assert_eq!(one, vec![("https://example.com/m/mine.gguf".to_string(), f.0.join("Custom").join("mine.gguf"))]);
        assert_eq!(targets(&f.0, "low", &link("https://example.com/long-name.gguf")).unwrap()[0].1, f.0.join("Low").join("model.gguf"));
        assert_eq!(targets(&f.0, "memory", &link("https://example.com/long-name.gguf")).unwrap()[0].1, f.0.join("memory.gguf"));
        assert!(targets(&f.0, "high", &link("https://example.com/x.gguf")).is_err(), "it has two files");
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
