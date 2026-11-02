//! Runs llama.cpp as two background processes:
//! - the narrator server (model.gguf): every text job, one pinned slot per job
//! - the embedder server (embed.gguf): memory and Codex search, on the CPU to keep VRAM for the narrator
//!
//! Both are tied to a Windows job object, so they die with WUPI even if it crashes.

use std::fs::{self, File};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;

/// Narrator context per slot. The narrator owns slot 0 and can use all of it.
pub const SLOT_CTX: u32 = 32768;
/// Slots: 0 narrator, 1 interpreter, 2 tracker, 3 misc (Director, Author, Crafter, time skip),
/// 4 Cartographer. Each keeps its own cache; an idle slot costs nothing.
pub const SLOTS: u32 = 5;
/// Shared KV pool. The utility slots stay small, so two full slots worth is plenty.
pub const POOL_CTX: u32 = SLOT_CTX * 2;

pub const SLOT_NARRATOR: u32 = 0;
pub const SLOT_INTERPRETER: u32 = 1;
pub const SLOT_TRACKER: u32 = 2;
pub const SLOT_MISC: u32 = 3;
pub const SLOT_BUILDER: u32 = 4;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Starting,
    Ready,
    Failed(String),
}

pub struct Server {
    pub name: &'static str,
    pub port: u16,
    state: watch::Receiver<State>,
    child: Arc<Mutex<Option<Child>>>,
    /// Set when WUPI is shutting the server down on purpose, so it isn't restarted.
    stopping: Arc<AtomicBool>,
}

impl Server {
    pub fn state(&self) -> State {
        self.state.borrow().clone()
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
        if let Ok(mut c) = self.child.lock() {
            if let Some(mut child) = c.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// Where the engine, models and runtime files live.
#[derive(Clone)]
pub struct Paths {
    pub server_exe: PathBuf,
    pub narrator_model: PathBuf,
    pub embed_model: PathBuf,
    /// App data: logs, saved KV caches, story bookkeeping, cached token bans.
    pub data: PathBuf,
}

impl Paths {
    pub fn kv_dir(&self) -> PathBuf {
        self.data.join("kv")
    }
    pub fn stories_dir(&self) -> PathBuf {
        self.data.join("stories")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.data.join("logs")
    }
    /// One world database per story.
    pub fn saves_dir(&self) -> PathBuf {
        self.data.parent().map(|p| p.join("saves")).unwrap_or_else(|| self.data.join("saves"))
    }

    /// Finds `engine/` and `models/`: env overrides first, then any folder above the exe (dev builds
    /// run from src-tauri/target), then the bundled resources.
    pub fn locate(data: PathBuf, resources: Option<PathBuf>) -> Result<Paths, String> {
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
        let root = roots
            .into_iter()
            .find(|r| r.join("models").join("model.gguf").is_file() && r.join("engine").is_dir())
            .ok_or("could not find the engine and models folders")?;
        let engine = ["cuda", "vulkan", "cpu"]
            .iter()
            .map(|b| root.join("engine").join(b).join("llama-server.exe"))
            .find(|p| p.is_file())
            .ok_or("llama-server.exe is missing from the engine folder")?;
        Ok(Paths {
            server_exe: engine,
            narrator_model: root.join("models").join("model.gguf"),
            embed_model: root.join("models").join("embed.gguf"),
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

fn narrator_args(p: &Paths, port: u16) -> Vec<String> {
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
    // Layers and MoE experts are placed by llama.cpp's --fit (on by default), so this adapts to any GPU.
    if std::env::var("WUPI_LLAMA_VERBOSE").is_ok() {
        a.extend(["-lv".into(), "4".into()]);
    }
    a
}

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

/// Starts the process. The log is appended to on restarts, so a crash's reason stays readable.
fn launch(name: &str, exe: &Path, args: &[String], logs: &Path, fresh: bool) -> Result<Child, String> {
    fs::create_dir_all(logs).map_err(|e| e.to_string())?;
    let path = logs.join(format!("{name}.log"));
    let log = if fresh { File::create(&path) } else { fs::OpenOptions::new().append(true).create(true).open(&path) }.map_err(|e| e.to_string())?;
    let log2 = log.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.args(args).stdin(Stdio::null()).stdout(log).stderr(log2);
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd.spawn().map_err(|e| format!("could not start {name}: {e}"))?;
    job::adopt(&child);
    Ok(child)
}

/// How many crashes in a row before giving up.
const MAX_RESTARTS: u32 = 3;

/// Starts a server and watches it. If it crashes (a GPU hiccup, a driver reset), it's restarted
/// automatically, a few times, with requests waiting until it's back.
fn spawn(name: &'static str, exe: &Path, args: Vec<String>, port: u16, logs: &Path) -> Result<Server, String> {
    let child = launch(name, exe, &args, logs, true)?;
    let (tx, rx) = watch::channel(State::Starting);
    let child = Arc::new(Mutex::new(Some(child)));
    let stopping = Arc::new(AtomicBool::new(false));
    let server = Server { name, port, state: rx, child: child.clone(), stopping: stopping.clone() };
    let health = server.url("/health");
    let log_path = logs.join(format!("{name}.log"));
    let (exe, logs) = (exe.to_path_buf(), logs.to_path_buf());
    tauri::async_runtime::spawn(async move {
        let http = reqwest::Client::new();
        let mut ready_since: Option<std::time::Instant> = None;
        let mut restarts = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(if ready_since.is_some() { 2000 } else { 250 })).await;
            let exited = child.lock().ok().and_then(|mut c| c.as_mut().map(|c| c.try_wait())).map(|r| matches!(r, Ok(Some(_))));
            if exited != Some(false) {
                if stopping.load(Ordering::SeqCst) {
                    let _ = tx.send(State::Failed(format!("{name} stopped")));
                    return;
                }
                let tail = fs::read_to_string(&log_path).unwrap_or_default();
                let why = tail.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
                // A long healthy run earns a fresh set of restarts.
                if ready_since.is_some_and(|t| t.elapsed() > Duration::from_secs(120)) {
                    restarts = 0;
                }
                ready_since = None;
                if restarts >= MAX_RESTARTS {
                    // Out of quick restarts: report it, but keep trying slowly in the background,
                    // so the engine comes back by itself once the GPU frees up (another app
                    // holding it is the usual cause) and the error card's Retry works.
                    let _ = tx.send(State::Failed(format!("{name} keeps crashing: {why}")));
                    eprintln!("[ai] {name} crashed ({why}), trying again in 60s");
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    if stopping.load(Ordering::SeqCst) {
                        return;
                    }
                    let _ = tx.send(State::Starting);
                } else {
                    restarts += 1;
                    eprintln!("[ai] {name} crashed ({why}), restarting ({restarts}/{MAX_RESTARTS})");
                    let _ = tx.send(State::Starting);
                    // Backs off: crashes like this tend to come in bursts while the GPU is busy.
                    tokio::time::sleep(Duration::from_secs([3, 10, 25][(restarts - 1) as usize])).await;
                }
                match launch(name, &exe, &args, &logs, false) {
                    Ok(c) => {
                        if let Ok(mut slot) = child.lock() {
                            *slot = Some(c);
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(State::Failed(e));
                        return;
                    }
                }
                continue;
            }
            if ready_since.is_none() {
                if let Ok(r) = http.get(&health).timeout(Duration::from_secs(2)).send().await {
                    if r.status().is_success() {
                        ready_since = Some(std::time::Instant::now());
                        let _ = tx.send(State::Ready);
                    }
                }
            }
        }
    });
    Ok(server)
}

pub struct Engine {
    pub narrator: Server,
    pub embedder: Server,
}

impl Engine {
    pub fn start(p: &Paths) -> Result<Engine, String> {
        for d in [p.kv_dir(), p.stories_dir(), p.logs_dir()] {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let np = free_port()?;
        let narrator = spawn("narrator", &p.server_exe, narrator_args(p, np), np, &p.logs_dir())?;
        let ep = free_port()?;
        let embedder = spawn("embedder", &p.server_exe, embed_args(p, ep), ep, &p.logs_dir())?;
        Ok(Engine { narrator, embedder })
    }

    pub fn stop(&self) {
        self.narrator.kill();
        self.embedder.kill();
    }
}
