//! Runs llama.cpp as two background processes:
//! - the narrator server (local.gguf): every text job, one pinned slot per job
//! - the embedder server (memory.gguf): memory and Codex search, on the CPU to keep VRAM for the narrator
//!
//! Both are tied to a Windows job object, so they die with WUPI even if it crashes. Their output
//! goes into the session log (logs.rs).

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;

/// Narrator context per slot. The narrator owns slot 0 and can use all of it.
pub const SLOT_CTX: u32 = 32768;
/// Slots: 0 narrator, 1 interpreter, 2 tracker, 3 misc (Author, Crafter, Scenarist, Developer,
/// recap, time skip), 4 Cartographer, 5 Performer, 6 Director, 7 Archivist. Each keeps its own
/// cache; an idle slot costs nothing. The Director and the Archivist both run after every
/// narrator message, each with its own system turn: sharing a slot, each one threw the other's
/// cached instructions out and read its own again from the top, every turn. Slot 8 is a second
/// Cartographer for places built ahead: two background jobs may write at once (queue.rs), so two
/// places are built side by side, each keeping its own conversation. Slot 9 is WUPI, the assistant:
/// its long instructions and tool list stay cached between questions. Slot 10 is a second
/// Performer (PERFORMERS); a slot costs about 60 MB of VRAM on Qwen 4 35B-A3B.
pub const SLOTS: u32 = 11;
/// Shared KV pool: 40K in all (decided 2026-12-19; never past 50K, which costs local models too
/// much VRAM). 32K was the narrator's whole window, so when the narrator filled it every other
/// slot was purged: 50 purges and 48 cold calls in one evening (friend's logs, Dec 2026). The
/// narrator's window now stays under 18K (ai::SOFT_LIMIT), which leaves the utility slots room
/// to keep their caches.
pub const POOL_CTX: u32 = 40_960;

pub const SLOT_NARRATOR: u32 = 0;
pub const SLOT_INTERPRETER: u32 = 1;
pub const SLOT_TRACKER: u32 = 2;
pub const SLOT_MISC: u32 = 3;
pub const SLOT_BUILDER: u32 = 4;
pub const SLOT_PERFORMER: u32 = 5;
pub const SLOT_DIRECTOR: u32 = 6;
pub const SLOT_ARCHIVIST: u32 = 7;
pub const SLOT_BUILDER_B: u32 = 8;
pub const SLOT_WUPI: u32 = 9;
pub const SLOT_PERFORMER_B: u32 = 10;
/// Where the people in a scene react, side by side: each is asked alone, with only what they know,
/// and the next turn waits for all of them. Three reactions took 5.3 s one after another, 4.4 s
/// two at a time and 2.6 s three at a time (Qwen 4 35B-A3B, RTX 5070 Ti laptop, 2026-12-22). The
/// third shares the misc slot, whose jobs have no instructions of their own worth keeping.
pub const PERFORMERS: [u32; 3] = [SLOT_PERFORMER, SLOT_PERFORMER_B, SLOT_MISC];

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Starting,
    Ready,
    Failed(String),
}

pub struct Server {
    pub name: &'static str,
    pub port: u16,
    pub(super) local_key: Option<Arc<str>>,
    state: watch::Receiver<State>,
    child: Arc<Mutex<Option<Child>>>,
    /// Set when WUPI is shutting the server down on purpose, so it isn't restarted.
    stopping: Arc<AtomicBool>,
    /// Counts the times it was started over after a crash: its slots start empty each time.
    relaunches: Arc<AtomicU64>,
    /// Online Only: there is no local server; every call it would answer goes to the online API
    /// (api.rs) or fails at once.
    offline: bool,
    /// Keeps an offline server's state channel open, so waiting for it is never an error.
    _state: Option<Arc<watch::Sender<State>>>,
}

/// What a call the local model would answer gets when there is none (Online Only).
pub const OFFLINE: &str = "WUPI is running online only, and this needs the local model";

impl Server {
    /// A stand in for a server that isn't running (Online Only): always ready, answers nothing.
    pub fn offline(name: &'static str) -> Server {
        let (tx, rx) = watch::channel(State::Ready);
        Server { name, port: 0, local_key: None, state: rx, child: Arc::new(Mutex::new(None)), stopping: Arc::new(AtomicBool::new(true)), relaunches: Arc::new(AtomicU64::new(0)), offline: true, _state: Some(Arc::new(tx)) }
    }

    /// A llama-server someone else started on this port, for the live tests.
    #[cfg(test)]
    pub fn at(port: u16) -> Server {
        Server { name: "test", port, offline: false, ..Self::offline("test") }
    }

    /// Whether this is the stand in for a local server that isn't running (Online Only).
    pub fn is_offline(&self) -> bool {
        self.offline
    }

    pub fn state(&self) -> State {
        self.state.borrow().clone()
    }

    /// How many times it was started over after a crash. Anything kept in its slots (a story's
    /// cache, the interpreter's warmed instructions) went with the old process.
    pub fn relaunches(&self) -> u64 {
        self.relaunches.load(Ordering::SeqCst)
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{}", self.port, path)
    }

    /// Waits until the server is loaded. Loading the narrator takes a few seconds.
    pub async fn ready(&self) -> Result<(), String> {
        let mut rx = self.state.clone();
        let wait = rx.wait_for(|s| *s != State::Starting);
        match tokio::time::timeout(Duration::from_secs(300), wait).await {
            Err(_) => Err(format!("{} took too long to start", self.name)),
            Ok(Err(_)) => Err(format!("{} stopped", self.name)),
            Ok(Ok(s)) => match &*s {
                State::Ready => Ok(()),
                State::Failed(e) => Err(e.clone()),
                State::Starting => unreachable!(),
            },
        }
    }

    pub fn kill(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        if let Ok(mut c) = self.child.lock() && let Some(mut child) = c.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A story's id as a folder name: letters, digits and dashes only.
pub fn story_id(chat: &str) -> String {
    chat.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

/// Where the engine, models and runtime files live.
#[derive(Clone)]
pub struct Paths {
    pub server_exe: PathBuf,
    pub narrator_model: PathBuf,
    pub embed_model: PathBuf,
    /// The interpreter's own adapter, when there is one (interpreter-lora.gguf beside the model).
    pub interpreter_lora: Option<PathBuf>,
    /// The WUPI folder's Data (folder.rs): Cache, Saves and the rest. Logs sit beside it.
    pub data: PathBuf,
}

impl Paths {
    /// The narrator's saved caches, and the cached token bans.
    pub fn kv_dir(&self) -> PathBuf {
        self.data.join("Cache")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.data.parent().map(|p| p.join("Logs")).unwrap_or_else(|| self.data.join("Logs"))
    }
    /// A folder per story.
    pub fn saves_dir(&self) -> PathBuf {
        self.data.join("Saves")
    }
    /// One story's folder: its world (world.db), its chat (chat.json, written by the frontend
    /// through store.rs) and the engine's notes on it (state.json, story.rs).
    pub fn story_dir(&self, chat: &str) -> PathBuf {
        self.saves_dir().join(story_id(chat))
    }
    /// One story's world.
    pub fn world_db(&self, chat: &str) -> PathBuf {
        self.story_dir(chat).join("world.db")
    }

    /// Online Only: no engine and no model files, only the app data.
    pub fn online(data: PathBuf) -> Paths {
        Paths { server_exe: PathBuf::new(), narrator_model: PathBuf::new(), embed_model: PathBuf::new(), interpreter_lora: None, data }
    }

    /// Whether there are no local files at all (Online Only).
    pub fn is_online(&self) -> bool {
        self.server_exe.as_os_str().is_empty()
    }

    /// The engine and models the first-run setup or Settings > Local chose (`chosen`: the
    /// llama-server.exe, the narrator model, the embedder), when all three are there. Otherwise
    /// a WUPI folder laid out the old way (see `find_root`).
    pub fn resolve(data: PathBuf, resources: Option<PathBuf>, chosen: Option<(PathBuf, PathBuf, PathBuf)>) -> Result<Paths, String> {
        if let Some((exe, narrator, embed)) = chosen.filter(|(e, n, m)| e.is_file() && n.is_file() && m.is_file()) {
            // Beside the model, or in Models itself for one in a folder of its own there (setup.rs).
            let lora = narrator.ancestors().skip(1).take(2).map(|d| d.join("interpreter-lora.gguf")).find(|p| p.is_file());
            return Ok(Paths { server_exe: exe, narrator_model: narrator, embed_model: embed, interpreter_lora: lora, data });
        }
        Self::locate(data, resources)
    }

    /// The WUPI folder a dev checkout runs from (`engine/` and `models/model.gguf` in it), if
    /// there is one above the exe or the working folder.
    pub fn find_root(resources: Option<PathBuf>) -> Option<PathBuf> {
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Ok(r) = std::env::var("WUPI_ROOT") {
            roots.push(PathBuf::from(r));
        }
        if let Ok(exe) = std::env::current_exe() {
            roots.extend(exe.ancestors().skip(1).map(Path::to_path_buf));
        }
        if let Ok(cwd) = std::env::current_dir() {
            roots.extend(cwd.ancestors().map(Path::to_path_buf));
        }
        if let Some(r) = resources {
            roots.push(r);
        }
        roots.into_iter().find(|r| r.join("models").join("model.gguf").is_file() && r.join("engine").is_dir())
    }

    /// Finds `engine/` and `models/`: env overrides first, then any folder above the exe (dev builds
    /// run from src-tauri/target), then the bundled resources.
    pub fn locate(data: PathBuf, resources: Option<PathBuf>) -> Result<Paths, String> {
        let root = Self::find_root(resources).ok_or("WUPI isn't set up yet: no engine and models were chosen")?;
        let engine = ["cuda", "vulkan", "cpu"]
            .iter()
            .map(|b| root.join("engine").join(b).join("llama-server.exe"))
            .find(|p| p.is_file())
            .ok_or("llama-server.exe is missing from the engine folder")?;
        Ok(Paths {
            server_exe: engine,
            narrator_model: root.join("models").join("model.gguf"),
            embed_model: root.join("models").join("embed.gguf"),
            interpreter_lora: Some(root.join("models").join("interpreter-lora.gguf")).filter(|p| p.is_file()),
            data,
        })
    }
}

fn free_port() -> Result<u16, String> {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    Ok(l.local_addr().map_err(|e| e.to_string())?.port())
}

fn threads() -> u32 {
    let n = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(8);
    (n / 2).clamp(4, 8)
}

/// The first llama.cpp build with `--moe-cache-fit` (and Qwen 4).
pub const MOE_FIT_BUILD: u32 = 13435;

/// The build number of a llama-server.exe (`--version` prints "build 13435"), when it says.
fn build_of(exe: &Path) -> Option<u32> {
    let mut cmd = Command::new(exe);
    cmd.arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let at = text.find("build ")? + "build ".len();
    text[at..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
}

/// How the narrator server runs on this model and engine.
#[derive(Clone, Copy, Debug, Default)]
pub struct Plan {
    /// A mixture of experts on an engine with the MoE cache: every expert starts in RAM (-cmoe)
    /// and llama.cpp keeps the busiest ones on the GPU, picking the cache size, threads and load
    /// mode for this PC by itself (--moe-cache-fit).
    pub moe_fit: bool,
    /// The most the MoE cache may take, in MiB, when the backend can't hold one big buffer.
    pub moe_cap_mib: Option<u32>,
    /// Multi-token prediction from the model's own MTP head: a few tokens drafted per step and
    /// checked at once. A model without one fails to load with it, and is started again without.
    pub mtp: bool,
}

/// Which build of the engine runs: what the GPU code is written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Cuda,
    Vulkan,
    Cpu,
}

/// The MoE cache's limit on Vulkan, in MiB. Left to size itself there it asked one buffer of 7 GB
/// and the driver refused it, so the model never loaded (a tester's AMD card, 2026-12-18); Vulkan
/// drivers commonly allow about 4 GB in one buffer.
pub const VULKAN_MOE_CACHE_MIB: u32 = 3072;

impl Plan {
    /// The MoE cache is for CUDA and, capped, Vulkan; on the CPU there's no GPU to cache on.
    pub fn for_model(meta: &super::gguf::Meta, build: Option<u32>, backend: Backend) -> Plan {
        let new_engine = build.is_some_and(|b| b >= MOE_FIT_BUILD);
        let moe_fit = new_engine && meta.moe() && backend != Backend::Cpu;
        Plan {
            moe_fit,
            moe_cap_mib: (moe_fit && backend == Backend::Vulkan).then_some(VULKAN_MOE_CACHE_MIB),
            // Not for a mixture of experts, whose experts live in RAM: checking a draft wakes the
            // experts of every drafted token at once, and only about a third of prose drafts
            // were kept. Measured on Qwen 4 35B-A3B (2026-12-18, RTX 5070 Ti laptop, 31 GB RAM):
            // narration 47 to 57 tokens a second with drafts, 66 to 75 without, every JSON job as
            // fast or faster, and the MTP head's VRAM went to the MoE cache (5.8 to 6.5 GB).
            mtp: new_engine && meta.family() == super::gguf::Family::Qwen && !meta.moe(),
        }
    }
}

/// The build of a llama-server.exe: by the folder it sits in (Engine\cuda, a dev checkout's
/// engine\vulkan), else by the backend libraries beside it.
fn backend_of(exe: &Path) -> Backend {
    for d in exe.ancestors().skip(1).take(3) {
        match d.file_name().map(|n| n.to_string_lossy().to_lowercase()).as_deref() {
            Some("cuda") => return Backend::Cuda,
            Some("vulkan") => return Backend::Vulkan,
            Some("cpu") => return Backend::Cpu,
            _ => {}
        }
    }
    let libs: Vec<String> = exe.parent().and_then(|d| fs::read_dir(d).ok()).map(|e| e.flatten().map(|f| f.file_name().to_string_lossy().to_lowercase()).collect()).unwrap_or_default();
    if libs.iter().any(|f| f.starts_with("ggml-cuda")) {
        Backend::Cuda
    } else if libs.iter().any(|f| f.starts_with("ggml-vulkan")) {
        Backend::Vulkan
    } else {
        Backend::Cpu
    }
}

fn narrator_args(p: &Paths, port: u16, plan: Plan) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "-m".into(),
        p.narrator_model.display().to_string(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "--no-webui".into(),
        // One slot per job, all sharing one KV pool. Each slot keeps its own cache.
        "-c".into(),
        POOL_CTX.to_string(),
        "-np".into(),
        SLOTS.to_string(),
        "--kv-unified".into(),
        "--kv-unified-per-slot".into(),
        SLOT_CTX.to_string(),
        // q8 KV is basically lossless. Quantized V needs flash attention.
        "-fa".into(),
        "on".into(),
        "-ctk".into(),
        "q8_0".into(),
        "-ctv".into(),
        "q8_0".into(),
        // Big batches: ~2.8K tok/s prompt processing with experts on the CPU.
        "-b".into(),
        "2048".into(),
        "-ub".into(),
        "2048".into(),
        "--load-mode".into(),
        "none".into(),
        // Slots are pinned, so no RAM prompt cache (buggy with Gemma 4 SWA anyway).
        // A few close checkpoints make rerolls and edits cheap.
        "--cache-ram".into(),
        "0".into(),
        "--ctx-checkpoints".into(),
        "3".into(),
        "--checkpoint-min-step".into(),
        "256".into(),
        "--slot-save-path".into(),
        p.kv_dir().display().to_string(),
        "-t".into(),
        threads().to_string(),
    ];
    // The interpreter's adapter is loaded but applied to nothing by default: only requests that
    // ask for it (profiles::interpreter) use it, so every other job is the plain model.
    if let Some(l) = &p.interpreter_lora {
        a.extend(["--lora".into(), l.display().to_string(), "--lora-init-without-apply".into()]);
    }
    // Layers and MoE experts are placed by llama.cpp's --fit (on by default), so this adapts to any GPU.
    if plan.moe_fit {
        // The MoE cache picks the threads and load mode itself; the big batches stay, since
        // every job reads a long prompt (they halve prompt reading for the cost of ~0.6 GB).
        // A wider margin than fit's default 1 GB leaves more for the cache.
        // On Vulkan (the capped cache) the load mode stays none: fit's own pick, auto, maps the
        // experts, and llama.cpp itself says none is faster there (pinned memory only helps CUDA).
        if plan.moe_cap_mib.is_none() {
            let i = a.iter().position(|x| x == "--load-mode").expect("load mode is always set");
            a.drain(i..i + 2);
        }
        let i = a.iter().position(|x| x == "-t").expect("threads are always set");
        a.drain(i..i + 2);
        a.extend(["-cmoe".into(), "--moe-cache-fit".into(), "-fitt".into(), "512".into()]);
        // Given, the cache size is kept and fit picks only the rest.
        if let Some(mib) = plan.moe_cap_mib {
            a.extend(["--moe-cache-mib".into(), mib.to_string()]);
        }
    }
    // Dev knob for comparing draft lengths (the lab): WUPI_MTP_DRAFT=2, or 0 for none.
    let draft = std::env::var("WUPI_MTP_DRAFT").ok().and_then(|v| v.parse::<u32>().ok()).filter(|n| *n <= 8).unwrap_or(MTP_DRAFT);
    if plan.mtp && draft > 0 {
        a.extend(["--spec-type".into(), "draft-mtp".into(), "--spec-draft-n-max".into(), draft.to_string()]);
    }
    if std::env::var("WUPI_LLAMA_VERBOSE").is_ok() {
        a.extend(["-lv".into(), "4".into()]);
    }
    // Dev knob for trying llama.cpp options (the lab): WUPI_LLAMA_EXTRA="--flag value ...".
    if let Ok(extra) = std::env::var("WUPI_LLAMA_EXTRA") {
        a.extend(extra.split_whitespace().map(String::from));
    }
    a
}

/// Tokens the MTP head drafts ahead per step.
const MTP_DRAFT: u32 = 3;

fn embed_args(p: &Paths, port: u16) -> Vec<String> {
    vec![
        "-m".into(),
        p.embed_model.display().to_string(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "--no-webui".into(),
        "--embeddings".into(),
        "--pooling".into(),
        "mean".into(),
        // CPU only: no CUDA context at all, every MB of VRAM goes to the narrator.
        "--device".into(),
        "none".into(),
        "-ngl".into(),
        "0".into(),
        "-c".into(),
        "2048".into(),
        "-b".into(),
        "2048".into(),
        "-ub".into(),
        "2048".into(),
        "-np".into(),
        "1".into(),
        "-t".into(),
        "4".into(),
    ]
}

#[cfg(windows)]
mod job {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::*;

    static JOB: OnceLock<usize> = OnceLock::new();

    fn job() -> usize {
        *JOB.get_or_init(|| unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return 0;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            h as usize
        })
    }

    /// Ties the child to WUPI's lifetime: when WUPI exits for any reason, Windows kills it.
    pub fn adopt(child: &Child) {
        let j = job();
        if j != 0 {
            unsafe {
                AssignProcessToJobObject(j as _, child.as_raw_handle() as _);
            }
        }
    }
}

#[cfg(not(windows))]
mod job {
    pub fn adopt(_child: &std::process::Child) {}
}

/// Reads one of the server's output pipes into the session log, line by line, and keeps the
/// newest line as the reason to give if it crashes.
fn relay(name: &'static str, key: String, pipe: impl std::io::Read + Send + 'static, last: Arc<Mutex<String>>) {
    std::thread::spawn(move || {
        use std::io::BufRead;
        let mut r = std::io::BufReader::new(pipe);
        let mut buf = Vec::new();
        while matches!(r.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
            let l = String::from_utf8_lossy(&buf).trim_end().replace(&key, "[redacted]");
            buf.clear();
            if l.trim().is_empty() {
                continue;
            }
            crate::logs::quiet(&format!("[{name} server] {l}"));
            if let Ok(mut s) = last.lock() {
                *s = l;
            }
        }
    });
}

/// Starts the process. Its output goes to the session log (logs.rs).
fn launch(name: &'static str, exe: &Path, args: &[String], key: &str, last: &Arc<Mutex<String>>) -> Result<Child, String> {
    // The exact build, model and settings, so any session log shows what ran.
    crate::logs::line(&format!("[ai] starting the {name}: \"{}\" {}", exe.display(), args.join(" ")));
    let mut cmd = Command::new(exe);
    // Only app-owned servers receive the per-launch credential. Never
    // include it in the diagnostic command above or the model request body.
    cmd.args(args).arg("--api-key").arg(key).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not start {name}: {e}"))?;
    job::adopt(&child);
    if let Some(out) = child.stdout.take() {
        relay(name, key.into(), out, last.clone());
    }
    if let Some(err) = child.stderr.take() {
        relay(name, key.into(), err, last.clone());
    }
    Ok(child)
}

/// How many crashes in a row before giving up.
const MAX_RESTARTS: u32 = 3;

/// Whether the narrator server has the interpreter's adapter loaded, so its requests may ask
/// for it. Cleared if the server crashes with it (a broken adapter, or one made for another
/// model): it's restarted without the adapter, and the interpreter goes on with the plain model.
pub static INTERPRETER_LORA: AtomicBool = AtomicBool::new(false);

/// Takes the adapter out of a server's arguments. True when it was there.
fn drop_lora(args: &mut Vec<String>) -> bool {
    let Some(i) = args.iter().position(|a| a == "--lora") else { return false };
    args.drain(i..(i + 2).min(args.len()));
    args.retain(|a| a != "--lora-init-without-apply");
    true
}

/// Takes multi-token prediction out of a server's arguments. True when it was there.
fn drop_spec(args: &mut Vec<String>) -> bool {
    let mut found = false;
    for flag in ["--spec-type", "--spec-draft-n-max"] {
        if let Some(i) = args.iter().position(|a| a == flag) {
            args.drain(i..(i + 2).min(args.len()));
            found = true;
        }
    }
    found
}

/// Takes the MoE cache out of a server's arguments, putting back the threads and load mode it
/// would have picked, so the model loads the way it did before the cache. True when it was there.
fn drop_moe_cache(args: &mut Vec<String>) -> bool {
    let Some(i) = args.iter().position(|a| a == "--moe-cache-fit") else { return false };
    args.remove(i);
    args.retain(|a| a != "-cmoe");
    for flag in ["-fitt", "--moe-cache-mib"] {
        if let Some(i) = args.iter().position(|a| a == flag) {
            args.drain(i..(i + 2).min(args.len()));
        }
    }
    if !args.iter().any(|a| a == "--load-mode") {
        args.extend(["--load-mode".into(), "none".into()]);
    }
    args.extend(["-t".into(), threads().to_string()]);
    true
}

/// Starts a server and watches it. If it crashes (a GPU hiccup, a driver reset), it's restarted
/// automatically, a few times, with requests waiting until it's back.
fn spawn(name: &'static str, exe: &Path, args: Vec<String>, port: u16) -> Result<Server, String> {
    let last = Arc::new(Mutex::new(String::new()));
    let key: Arc<str> = format!("{:032x}{:032x}", rand::random::<u128>(), rand::random::<u128>()).into();
    let child = launch(name, exe, &args, &key, &last)?;
    let (tx, rx) = watch::channel(State::Starting);
    let child = Arc::new(Mutex::new(Some(child)));
    let stopping = Arc::new(AtomicBool::new(false));
    let relaunches = Arc::new(AtomicU64::new(0));
    let server = Server { name, port, local_key: Some(key.clone()), state: rx, child: child.clone(), stopping: stopping.clone(), relaunches: relaunches.clone(), offline: false, _state: None };
    let health = server.url("/health");
    let exe = exe.to_path_buf();
    tauri::async_runtime::spawn(async move {
        let mut args = args;
        let http = reqwest::Client::new();
        let mut ready_since: Option<std::time::Instant> = None;
        let mut launched = std::time::Instant::now();
        let mut restarts = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(if ready_since.is_some() { 2000 } else { 250 })).await;
            let exited = child.lock().ok().and_then(|mut c| c.as_mut().map(|c| c.try_wait())).map(|r| matches!(r, Ok(Some(_))));
            if exited != Some(false) {
                if stopping.load(Ordering::SeqCst) {
                    let _ = tx.send(State::Failed(format!("{name} stopped")));
                    return;
                }
                // Its pipes close as it goes; a moment lets the last line arrive.
                tokio::time::sleep(Duration::from_millis(200)).await;
                let why = last.lock().map(|s| s.trim().to_string()).unwrap_or_default();
                // A long healthy run earns a fresh set of restarts.
                if ready_since.is_some_and(|t| t.elapsed() > Duration::from_secs(120)) {
                    restarts = 0;
                }
                // Died before it ever answered: a load failure, which an adapter can cause.
                let never_up = ready_since.is_none();
                ready_since = None;
                if restarts >= MAX_RESTARTS {
                    // Out of quick restarts: report it, but keep trying slowly in the background,
                    // so the engine comes back by itself once the GPU frees up (another app
                    // holding it is the usual cause) and the error card's Retry works.
                    let _ = tx.send(State::Failed(format!("{name} keeps crashing: {why}")));
                    eprintln!("[ai] {name} crashed ({why}), trying again in 60s");
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    if stopping.load(Ordering::SeqCst) {
                        let _ = tx.send(State::Failed(format!("{name} stopped")));
                        return;
                    }
                    let _ = tx.send(State::Starting);
                } else {
                    restarts += 1;
                    eprintln!("[ai] {name} crashed ({why}), restarting ({restarts}/{MAX_RESTARTS})");
                    let _ = tx.send(State::Starting);
                    // Backs off: crashes like this tend to come in bursts while the GPU is busy.
                    tokio::time::sleep(Duration::from_secs([3, 10, 25][(restarts - 1) as usize])).await;
                    // Stopped while waiting (WUPI closed, or another model was picked): starting
                    // it now would leave a server nobody uses holding the GPU.
                    if stopping.load(Ordering::SeqCst) {
                        let _ = tx.send(State::Failed(format!("{name} stopped")));
                        return;
                    }
                }
                // Died before it ever answered: multi-token prediction goes first (a model with
                // no MTP head can't load with it), then the MoE cache (a GPU that can't hold it),
                // then the adapter.
                if never_up && drop_spec(&mut args) {
                    eprintln!("[ai] {name} crashed with multi-token prediction on; starting it without");
                } else if never_up && drop_moe_cache(&mut args) {
                    eprintln!("[ai] {name} crashed with the MoE cache on; starting it without");
                } else if never_up && drop_lora(&mut args) {
                    INTERPRETER_LORA.store(false, Ordering::SeqCst);
                    eprintln!("[ai] {name} crashed with the interpreter's adapter loaded; starting it without the adapter");
                }
                match launch(name, &exe, &args, &key, &last) {
                    Ok(c) => {
                        if let Ok(mut slot) = child.lock() {
                            *slot = Some(c);
                            // Stopped while it was starting: `kill` found nothing to end.
                            if stopping.load(Ordering::SeqCst) && let Some(mut c) = slot.take() {
                                let _ = c.kill();
                                let _ = c.wait();
                            }
                        }
                        launched = std::time::Instant::now();
                        relaunches.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(e) => {
                        let _ = tx.send(State::Failed(e));
                        return;
                    }
                }
                continue;
            }
            if ready_since.is_none() && let Ok(r) = http.get(&health).bearer_auth(key.as_ref()).timeout(Duration::from_secs(2)).send().await && r.status().is_success() {
                ready_since = Some(std::time::Instant::now());
                eprintln!("[ai] the {name} is ready on port {port} after {:.1} s", launched.elapsed().as_secs_f64());
                let _ = tx.send(State::Ready);
            }
        }
    });
    Ok(server)
}

pub struct Engine {
    pub narrator: Server,
    pub embedder: Server,
    split_links: Mutex<Option<crate::setup::SplitLinks>>,
}

/// The stories' saved caches (`<story>.bin`) belong to the model that made them. Cache\model.txt
/// says which that was; started on another, they go, so none is ever read by the wrong model.
/// With no note yet (an older WUPI), the caches are kept and the note written. A model that was only
/// moved or renamed is still the same one: its size and date tell, not its path.
fn forget_other_models_caches(p: &Paths) {
    let dir = p.kv_dir();
    let meta = fs::metadata(&p.narrator_model).ok();
    let mtime = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    let this = format!("{}\n{}\n{mtime}", p.narrator_model.display(), meta.map(|m| m.len()).unwrap_or(0));
    let note = dir.join("model.txt");
    let which = |note: &str| note.split_once('\n').map(|(_, model)| model.to_string());
    if let Ok(before) = fs::read_to_string(&note) && which(&before) != which(&this) {
        let mut gone = 0;
        for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let f = e.path();
            if f.is_file() && f.extension().is_some_and(|x| x.eq_ignore_ascii_case("bin")) && fs::remove_file(&f).is_ok() {
                gone += 1;
            }
        }
        crate::logs::line(&format!("[ai] another local model: {gone} story cache{} from the one before cleared", if gone == 1 { "" } else { "s" }));
    }
    let _ = fs::write(&note, this);
}

impl Engine {
    pub fn start(p: &Paths) -> Result<Engine, String> {
        for d in [p.kv_dir(), p.saves_dir()] {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        forget_other_models_caches(p);
        let np = free_port()?;
        // Which format the model reads and whether it's a mixture of experts, from its file.
        let meta = super::gguf::read_meta(&p.narrator_model).unwrap_or_default();
        let family = meta.family();
        super::format::set(family, meta.empty_thought());
        let build = build_of(&p.server_exe);
        let backend = backend_of(&p.server_exe);
        let plan = Plan::for_model(&meta, build, backend);
        crate::logs::line(&format!(
            "[ai] local model: {} ({}), {} experts; engine build {} ({backend:?}); MoE cache {}, multi-token prediction {}",
            meta.arch,
            match (family, meta.empty_thought()) {
                (super::gguf::Family::Qwen, _) => "ChatML",
                (_, true) => "Gemma format",
                (_, false) => "Gemma format, small model",
            },
            meta.experts,
            build.map(|b| b.to_string()).unwrap_or_else(|| "unknown".into()),
            match (plan.moe_fit, plan.moe_cap_mib) {
                (false, _) => "off".to_string(),
                (true, None) => "on".to_string(),
                (true, Some(mib)) => format!("on, at most {mib} MiB"),
            },
            if plan.mtp { "on" } else { "off" },
        ));
        // The interpreter's adapter was trained on Gemma: another model can't load it.
        let mut p = p.clone();
        if family != super::gguf::Family::Gemma {
            p.interpreter_lora = None;
        }
        let links = crate::setup::SplitLinks::prepare(&p.narrator_model, &p.kv_dir())?;
        if let Some(first) = links.first() {
            p.narrator_model = first.clone();
        }
        let p = &p;
        INTERPRETER_LORA.store(p.interpreter_lora.is_some(), Ordering::SeqCst);
        if let Some(l) = &p.interpreter_lora {
            eprintln!("[ai] the interpreter's adapter is loaded: {}", l.display());
        }
        let narrator = spawn("narrator", &p.server_exe, narrator_args(p, np, plan), np)?;
        let ep = free_port()?;
        let embedder = spawn("embedder", &p.server_exe, embed_args(p, ep), ep)?;
        Ok(Engine { narrator, embedder, split_links: Mutex::new(Some(links)) })
    }

    /// Online Only: no local servers at all. Narration and everything else that writes goes to
    /// the online API (api::route); what only the local model can do is switched off.
    pub fn online(p: &Paths) -> Result<Engine, String> {
        for d in [p.kv_dir(), p.saves_dir()] {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        INTERPRETER_LORA.store(false, Ordering::SeqCst);
        eprintln!("[ai] online only: no local engine, every call that writes goes to the API");
        Ok(Engine { narrator: Server::offline("narrator"), embedder: Server::offline("embedder"), split_links: Mutex::new(None) })
    }

    pub fn stop(&self) {
        self.narrator.kill();
        self.embedder.kill();
        if let Ok(mut links) = self.split_links.lock() {
            links.take();
        }
    }
}

#[cfg(test)]
mod lora_tests {
    use super::*;

    #[test]
    fn the_adapter_comes_out_of_the_arguments_cleanly() {
        let mut a: Vec<String> = ["-m", "model.gguf", "--lora", "lora.gguf", "--lora-init-without-apply", "-t", "8"].iter().map(|s| s.to_string()).collect();
        assert!(drop_lora(&mut a));
        assert_eq!(a, ["-m", "model.gguf", "-t", "8"]);
        assert!(!drop_lora(&mut a), "nothing left to take out");
    }

    #[test]
    fn multi_token_prediction_comes_out_of_the_arguments_cleanly() {
        let mut a: Vec<String> = ["-m", "m.gguf", "--spec-type", "draft-mtp", "--spec-draft-n-max", "3", "-fa", "on"].iter().map(|s| s.to_string()).collect();
        assert!(drop_spec(&mut a));
        assert_eq!(a, ["-m", "m.gguf", "-fa", "on"]);
        assert!(!drop_spec(&mut a));
    }

    #[test]
    fn the_moe_cache_needs_a_new_engine_and_experts() {
        use super::super::gguf::Meta;
        let qwen = Meta { arch: "qwen4exp".into(), experts: 256, ..Default::default() };
        let dense = Meta { arch: "gemma4".into(), ..Default::default() };
        let p = Plan::for_model(&qwen, Some(13435), Backend::Cuda);
        assert!(p.moe_fit && !p.mtp && p.moe_cap_mib.is_none(), "no drafts with experts in RAM");
        assert!(!Plan::for_model(&qwen, Some(13435), Backend::Cpu).mtp, "nor on the CPU, where every expert is in RAM");
        let dense_qwen = Meta { arch: "qwen4".into(), ..Default::default() };
        assert!(Plan::for_model(&dense_qwen, Some(13435), Backend::Cuda).mtp, "a dense Qwen still drafts");
        let old = Plan::for_model(&qwen, Some(12024), Backend::Cuda);
        assert!(!old.moe_fit && !old.mtp, "an older engine doesn't know the flags");
        let d = Plan::for_model(&dense, Some(13435), Backend::Cuda);
        assert!(!d.moe_fit && !d.mtp);
        let vulkan = Plan::for_model(&qwen, Some(13435), Backend::Vulkan);
        assert!(vulkan.moe_fit && vulkan.moe_cap_mib == Some(VULKAN_MOE_CACHE_MIB), "capped on Vulkan");
        assert!(!Plan::for_model(&qwen, Some(13435), Backend::Cpu).moe_fit, "no GPU to cache on");
        assert_eq!(backend_of(Path::new(r"C:\WUPI\Engine\cuda\llama-b13435\llama-server.exe")), Backend::Cuda);
        assert_eq!(backend_of(Path::new(r"C:\WUPI\Engine\vulkan\llama-server.exe")), Backend::Vulkan);
        let vargs = narrator_args(&Paths { server_exe: "s.exe".into(), narrator_model: "m.gguf".into(), embed_model: "e.gguf".into(), interpreter_lora: None, data: "D".into() }, 1, vulkan);
        assert!(vargs.windows(2).any(|w| w[0] == "--moe-cache-mib" && w[1] == "3072"));
        let mut vback = vargs.clone();
        assert!(drop_moe_cache(&mut vback) && !vback.iter().any(|x| x == "--moe-cache-mib"));
        let paths = Paths { server_exe: "s.exe".into(), narrator_model: "m.gguf".into(), embed_model: "e.gguf".into(), interpreter_lora: None, data: "D".into() };
        let args = narrator_args(&paths, 1, p);
        assert!(args.iter().any(|x| x == "--moe-cache-fit") && args.iter().any(|x| x == "-cmoe"));
        assert!(!args.iter().any(|x| x == "-t" || x == "--load-mode"), "the MoE cache picks those");
        assert!(args.windows(2).any(|w| w[0] == "-ub" && w[1] == "2048"), "big batches stay");
        let mut back = args.clone();
        assert!(drop_moe_cache(&mut back));
        assert!(!back.iter().any(|x| x == "--moe-cache-fit" || x == "-cmoe" || x == "-fitt"));
        assert!(back.iter().any(|x| x == "--load-mode") && back.iter().any(|x| x == "-t"), "loads as it did before the cache");
        assert!(!drop_moe_cache(&mut back));
    }
}
