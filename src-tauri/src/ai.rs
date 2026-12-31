//! Local and online model execution.
//! - Local servers, model files and sampling settings
//! - Request formatting, streaming and scheduling
//! - Online providers, connection checks and fallback routing

// region: Local servers and model files

pub(crate) mod engine {
    //! Runs llama.cpp as two background processes:
    //! - the narrator server (local.gguf): every text job, one pinned slot per job
    //! - the embedder server (memory.gguf): memory and Codex search, on the CPU to keep VRAM for the narrator
    //!
    //! Both are tied to a Windows job object, so they die with WUPI even if it crashes. Their output
    //! goes into the session log (lib.rs).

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
    /// Independent context caches for narration, structured jobs, and parallel background work.
    pub const SLOTS: u32 = 11;
    /// Shared KV pool: 40K in all (decided 2026-12-19; never past 50K, which costs local models too
    /// much VRAM). 32K was the narrator's whole window, so when the narrator filled it every other
    /// slot was purged: 50 purges and 48 cold calls in one evening (friend's logs, Dec 2026). The
    /// narrator's window now stays under 18K (narration::SOFT_LIMIT), which leaves the utility slots room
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
    /// third shares the miscellaneous slot.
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
        pub(in crate::narration) local_key: Option<Arc<str>>,
        state: watch::Receiver<State>,
        child: Arc<Mutex<Option<Child>>>,
        /// Set when WUPI is shutting the server down on purpose, so it isn't restarted.
        stopping: Arc<AtomicBool>,
        /// Counts the times it was started over after a crash: its slots start empty each time.
        relaunches: Arc<AtomicU64>,
        /// Online Only: there is no local server; every call it would answer goes to the online API
        /// (ai.rs) or fails at once.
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
            Server {
                name,
                port: 0,
                local_key: None,
                state: rx,
                child: Arc::new(Mutex::new(None)),
                stopping: Arc::new(AtomicBool::new(true)),
                relaunches: Arc::new(AtomicU64::new(0)),
                offline: true,
                _state: Some(Arc::new(tx)),
            }
        }

        /// Whether this is the stand in for a local server that isn't running (Online Only).
        pub fn is_offline(&self) -> bool {
            self.offline
        }

        pub fn state(&self) -> State {
            self.state.borrow().clone()
        }

        /// How many times it was started over after a crash. A restart clears the server's cached story data.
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
            if let Ok(mut c) = self.child.lock()
                && let Some(mut child) = c.take()
            {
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
        /// The WUPI folder's Data (storage.rs): Cache, Saves and the rest. Logs sit beside it.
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
        /// through storage.rs) and the engine's notes on it (state.json, npc.rs).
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
        let libs: Vec<String> = exe
            .parent()
            .and_then(|d| fs::read_dir(d).ok())
            .map(|e| e.flatten().map(|f| f.file_name().to_string_lossy().to_lowercase()).collect())
            .unwrap_or_default();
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

    /// Starts the process. Its output goes to the session log (lib.rs).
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
        let server = Server {
            name,
            port,
            local_key: Some(key.clone()),
            state: rx,
            child: child.clone(),
            stopping: stopping.clone(),
            relaunches: relaunches.clone(),
            offline: false,
            _state: None,
        };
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
                                if stopping.load(Ordering::SeqCst)
                                    && let Some(mut c) = slot.take()
                                {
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
                if ready_since.is_none()
                    && let Ok(r) = http.get(&health).bearer_auth(key.as_ref()).timeout(Duration::from_secs(2)).send().await
                    && r.status().is_success()
                {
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
        let mtime = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let this = format!("{}\n{}\n{mtime}", p.narrator_model.display(), meta.map(|m| m.len()).unwrap_or(0));
        let note = dir.join("model.txt");
        let which = |note: &str| note.split_once('\n').map(|(_, model)| model.to_string());
        if let Ok(before) = fs::read_to_string(&note)
            && which(&before) != which(&this)
        {
            let mut gone = 0;
            for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let f = e.path();
                if f.is_file() && f.extension().is_some_and(|x| x.eq_ignore_ascii_case("bin")) && fs::remove_file(&f).is_ok() {
                    gone += 1;
                }
            }
            crate::logs::line(&format!(
                "[ai] another local model: {gone} story cache{} from the one before cleared",
                if gone == 1 { "" } else { "s" }
            ));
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
}

pub(crate) mod gguf {
    //! Just enough of a GGUF reader to pull the token list out of a model file, so we can find
    //! every token that contains a dash and hard ban it. Gemma has a 262K vocab with lots of
    //! merged tokens like " —" or ".—", so banning the lone "—" token is not enough.

    use std::fs::File;
    use std::io::{self, BufReader, Read};
    use std::path::Path;

    /// Characters the narrator must never write.
    const BANNED_CHARS: [char; 6] = ['\u{2014}', '\u{2013}', '\u{2012}', '\u{2015}', '\u{2E3A}', '\u{2E3B}'];

    fn bad(msg: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
    }

    fn u32le(r: &mut impl Read) -> io::Result<u32> {
        let mut b = [0u8; 4];
        r.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn u64le(r: &mut impl Read) -> io::Result<u64> {
        let mut b = [0u8; 8];
        r.read_exact(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn string(r: &mut impl Read) -> io::Result<String> {
        let n = usize::try_from(u64le(r)?).map_err(|_| bad("gguf string too long"))?;
        if n > 64 * 1024 * 1024 {
            return Err(bad("gguf string too long"));
        }
        let mut buf = vec![0u8; n];
        r.read_exact(&mut buf)?;
        Ok(String::from_utf8(buf).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }

    fn skip(r: &mut BufReader<File>, n: u64) -> io::Result<()> {
        r.seek_relative(i64::try_from(n).map_err(|_| bad("gguf offset too large"))?)
    }

    /// Fixed size in bytes of a scalar GGUF value type, or None for strings and arrays.
    fn scalar_size(ty: u32) -> Option<u64> {
        match ty {
            0 | 1 | 7 => Some(1),
            2 | 3 => Some(2),
            4..=6 => Some(4),
            10..=12 => Some(8),
            _ => None,
        }
    }

    fn skip_value(r: &mut BufReader<File>, ty: u32) -> io::Result<()> {
        if let Some(n) = scalar_size(ty) {
            return skip(r, n);
        }
        match ty {
            8 => {
                let n = u64le(r)?;
                skip(r, n)
            }
            9 => {
                let et = u32le(r)?;
                let count = u64le(r)?;
                if let Some(n) = scalar_size(et) {
                    return skip(r, n.checked_mul(count).ok_or_else(|| bad("gguf array too large"))?);
                }
                for _ in 0..count {
                    skip_value(r, et)?;
                }
                Ok(())
            }
            _ => Err(bad("unknown gguf value type")),
        }
    }

    fn header(path: &Path, capacity: usize) -> io::Result<(BufReader<File>, u64)> {
        let mut r = BufReader::with_capacity(capacity, File::open(path)?);
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic)?;
        if &magic != b"GGUF" {
            return Err(bad("not a gguf file"));
        }
        if u32le(&mut r)? < 2 {
            return Err(bad("gguf version too old"));
        }
        let _tensors = u64le(&mut r)?;
        let kv_count = u64le(&mut r)?;
        Ok((r, kv_count))
    }

    /// Reads `tokenizer.ggml.tokens` from a GGUF file.
    pub fn read_tokens(path: &Path) -> io::Result<Vec<String>> {
        let (mut r, kv_count) = header(path, 1 << 20)?;
        for _ in 0..kv_count {
            let key = string(&mut r)?;
            let ty = u32le(&mut r)?;
            if key == "tokenizer.ggml.tokens" {
                if ty != 9 || u32le(&mut r)? != 8 {
                    return Err(bad("tokenizer.ggml.tokens is not a string array"));
                }
                let count = u64le(&mut r)?;
                // Each token needs at least its length field. A truncated file must not
                // force a huge allocation before the first token is read.
                if count > r.get_ref().metadata()?.len() / 8 {
                    return Err(bad("invalid gguf token count"));
                }
                let mut tokens = Vec::with_capacity(count.min(262_144) as usize);
                for _ in 0..count {
                    tokens.push(string(&mut r)?);
                }
                return Ok(tokens);
            }
            skip_value(&mut r, ty)?;
        }
        Err(bad("tokenizer.ggml.tokens not found"))
    }

    /// The model's own name (`general.name`), for Settings. It sits near the top of the file, long
    /// before the vocab, so this reads a few hundred bytes.
    pub fn read_name(path: &Path) -> io::Result<String> {
        let (mut r, kv_count) = header(path, 1 << 16)?;
        for _ in 0..kv_count.min(64) {
            let key = string(&mut r)?;
            let ty = u32le(&mut r)?;
            if key == "general.name" && ty == 8 {
                return string(&mut r);
            }
            // The vocab is hundreds of thousands of strings; the name is never past it.
            if key.starts_with("tokenizer.") {
                break;
            }
            skip_value(&mut r, ty)?;
        }
        Err(bad("general.name not found"))
    }

    /// Which prompt format a model reads. WUPI writes every prompt in Gemma 4's (compose.rs); a Qwen
    /// model gets it turned into ChatML on the way to the server (ai.rs).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Family {
        Gemma,
        Qwen,
    }

    /// What WUPI needs to know about a model before running it: its architecture (which prompt
    /// format it reads) and how many experts it has (a mixture of experts gets llama.cpp's MoE cache).
    #[derive(Clone, Debug, Default)]
    pub struct Meta {
        pub arch: String,
        pub experts: u64,
        /// The size of its per-layer embeddings: only Gemma's small models (E2B, E4B) have them.
        pub per_layer: u64,
    }

    impl Meta {
        pub fn family(&self) -> Family {
            if self.arch.to_lowercase().starts_with("qwen") { Family::Qwen } else { Family::Gemma }
        }

        /// Whether a reply with thinking off opens on an empty thought block. Google adds one for the
        /// 26B and 31B Gemma 4 models only. An E4B reads it as a thought still going: it drafted the
        /// reply, closed the thought and only then wrote it, in 26 of 41 replies (friend's log, Dec 2026).
        pub fn empty_thought(&self) -> bool {
            self.per_layer == 0
        }

        pub fn moe(&self) -> bool {
            self.experts > 1
        }
    }

    /// An unsigned or signed integer value, of any width.
    fn read_int(r: &mut impl Read, ty: u32) -> io::Result<Option<u64>> {
        Ok(match ty {
            0 | 1 => {
                let mut b = [0u8; 1];
                r.read_exact(&mut b)?;
                Some(b[0] as u64)
            }
            2 | 3 => {
                let mut b = [0u8; 2];
                r.read_exact(&mut b)?;
                Some(u16::from_le_bytes(b) as u64)
            }
            4 | 5 => Some(u32le(r)? as u64),
            10 | 11 => Some(u64le(r)?),
            _ => None,
        })
    }

    /// The architecture and expert count. Both sit among the first keys, long before the vocab, so
    /// this reads a few kilobytes even of a split model's first file.
    pub fn read_meta(path: &Path) -> io::Result<Meta> {
        let (mut r, kv_count) = header(path, 1 << 16)?;
        let mut meta = Meta::default();
        for _ in 0..kv_count.min(512) {
            let key = string(&mut r)?;
            let ty = u32le(&mut r)?;
            if key.starts_with("tokenizer.") {
                break;
            }
            if key == "general.architecture" && ty == 8 {
                meta.arch = string(&mut r)?;
                continue;
            }
            if key.ends_with(".expert_count")
                && scalar_size(ty).is_some()
                && let Some(n) = read_int(&mut r, ty)?
            {
                meta.experts = n;
                continue;
            }
            if key.ends_with(".embedding_length_per_layer_input")
                && scalar_size(ty).is_some()
                && let Some(n) = read_int(&mut r, ty)?
            {
                meta.per_layer = n;
                continue;
            }
            skip_value(&mut r, ty)?;
        }
        if meta.arch.is_empty() {
            return Err(bad("general.architecture not found"));
        }
        Ok(meta)
    }

    /// Ids of every token prose must never contain: a banned dash or a double hyphen, and any "<",
    /// so the narrator can't write tags (it sometimes imitates the <system> notes it reads). Whole
    /// special tokens like <turn|> and <eos> are left alone: the model needs them to end its turn.
    /// A byte-level vocab (Qwen's, GPT-2 style) writes every token as its bytes, one character per
    /// byte, so an em dash is "âĢĶ" in it: the dash check never matched one, and Qwen 4 kept all 62
    /// of its dash tokens (checked on its GGUF, Dec 2026). Those tokens are read back to their text
    /// first. A token holding only part of a dash's bytes stays: the same bytes start other
    /// characters too (’ and …), and the dash filter cleans whatever slips through that way.
    pub fn banned_token_ids(tokens: &[String]) -> Vec<u32> {
        let special = |t: &str| t.len() > 2 && t.starts_with('<') && t.ends_with('>') && !t.contains(char::is_whitespace);
        let bytes = byte_level(tokens).then(byte_decoder);
        tokens
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                let text =
                    bytes.as_ref().and_then(|d| decode_bytes(t, d)).map(std::borrow::Cow::Owned).unwrap_or(std::borrow::Cow::Borrowed(t.as_str()));
                // A SentencePiece byte token reads as special, but <0x3C> writes a "<" all the same.
                text.contains(&BANNED_CHARS[..])
                    || text.contains("--")
                    || (t.contains('<') && !special(t))
                    || (bytes.is_none() && t.as_str() == "<0x3C>")
                    || foreign_token(t, bytes.as_ref())
            })
            .map(|(i, _)| i as u32)
            .collect()
    }

    /// UTF-8 lead bytes of the scripts sanitize::foreign keeps out (Greek, Cyrillic to N'Ko, the Indic
    /// scripts, CJK and Hangul, private use and fullwidth forms), for a token that's only part of a
    /// character: a byte-level vocab spells a rare character out byte by byte, and a SentencePiece
    /// one falls back to <0xHH> tokens. Not 0xE1 or 0xE2: those also start Vietnamese letters and
    /// the punctuation English uses (curly quotes, the ellipsis).
    fn foreign_lead(b: u8) -> bool {
        matches!(b, 0xCE..=0xDF | 0xE0 | 0xE3..=0xEF)
    }

    /// A token's bytes: through the byte map for a byte-level vocab, the byte itself for a
    /// SentencePiece <0xHH> fallback, else the text as written. None for a special token.
    fn token_bytes(t: &str, bytes: Option<&std::collections::HashMap<char, u8>>) -> Option<Vec<u8>> {
        if let Some(map) = bytes {
            return t.chars().map(|c| map.get(&c).copied()).collect();
        }
        if t.len() == 6 && t.starts_with("<0x") && t.ends_with('>') {
            return u8::from_str_radix(&t[3..5], 16).ok().map(|b| vec![b]);
        }
        Some(t.as_bytes().to_vec())
    }

    /// Whether a token writes, or starts writing, a character of another script (sanitize::foreign).
    fn foreign_token(t: &str, bytes: Option<&std::collections::HashMap<char, u8>>) -> bool {
        let Some(b) = token_bytes(t, bytes) else { return false };
        match std::str::from_utf8(&b) {
            Ok(s) => s.chars().any(crate::narration::sanitize::foreign),
            Err(_) => {
                b.iter().any(|&x| foreign_lead(x))
                    || String::from_utf8_lossy(&b).chars().any(|c| c != '\u{FFFD}' && crate::narration::sanitize::foreign(c))
            }
        }
    }

    /// Whether a vocab is byte-level: most of its words start with Ġ, its space.
    fn byte_level(tokens: &[String]) -> bool {
        tokens.iter().filter(|t| t.starts_with('\u{0120}')).take(1000).count() == 1000
    }

    /// GPT-2's map from the characters a byte-level vocab writes back to the bytes they stand for.
    fn byte_decoder() -> std::collections::HashMap<char, u8> {
        let printable = |b: u32| (0x21..=0x7E).contains(&b) || (0xA1..=0xAC).contains(&b) || (0xAE..=0xFF).contains(&b);
        let mut map = std::collections::HashMap::with_capacity(256);
        let mut next = 0u32;
        for b in 0u32..256 {
            let c = if printable(b) {
                b
            } else {
                next += 1;
                255 + next
            };
            map.insert(char::from_u32(c).expect("a valid character"), b as u8);
        }
        map
    }

    /// A byte-level token as the text it writes, or None when it isn't one (a special token).
    fn decode_bytes(token: &str, map: &std::collections::HashMap<char, u8>) -> Option<String> {
        let bytes: Option<Vec<u8>> = token.chars().map(|c| map.get(&c).copied()).collect();
        Some(String::from_utf8_lossy(&bytes?).into_owned())
    }

    /// Ids of every token that holds a line break or a tab. Structured jobs write JSON under a
    /// grammar that keeps both out of every string, so the only place they fit is the layout
    /// between keys: the model wrote its answers indented, one key per line, despite "compact
    /// single-line JSON", and the padding alone (a newline and its indent before every key) ran
    /// the Performer and the Cartographer's opening out of room again and again (friend's logs,
    /// Dec 2026). Without these tokens the same answer is written on one line.
    /// A byte-level vocab (Qwen's) spells those bytes as Ċ, č and ĉ; SentencePiece (Gemma's) as
    /// the characters themselves, and as its byte tokens (<0x0A>, <0x0D>, <0x09>), which read as
    /// special tokens and so aren't among the "<" bans.
    pub fn layout_token_ids(tokens: &[String]) -> Vec<u32> {
        let byte = byte_level(tokens);
        let breaks: &[char] = if byte { &['\u{010A}', '\u{010D}', '\u{0109}'] } else { &['\n', '\r', '\t'] };
        tokens
            .iter()
            .enumerate()
            .filter(|(_, t)| t.contains(breaks) || (!byte && matches!(t.as_str(), "<0x0A>" | "<0x0D>" | "<0x09>")))
            .map(|(i, _)| i as u32)
            .collect()
    }
}

// endregion

// region: Local settings, model formats and sampling

pub(crate) mod local {
    //! The local narrator's own settings (Settings > Local): its sampler, and words it may
    //! never write. Kept in the sampler section of config.json and read at every turn, so a change takes effect
    //! from the next reply. These settings apply only to the local narrator.
    //!
    //! Banned words are caught the way overused names are (narration.rs): the stream is watched word by
    //! word and steered past one before any of it shows. That needs the local model's tokens, so it
    //! only applies while the local model narrates.

    use std::path::{Path, PathBuf};
    use std::sync::{OnceLock, RwLock};

    use serde::{Deserialize, Serialize};

    use super::gguf::Family;
    use crate::storage::settings::SAMPLER;

    /// How many banned words are kept.
    const MAX_WORDS: usize = 300;

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct LocalConfig {
        pub temperature: f64,
        pub top_k: u32,
        pub top_p: f64,
        pub min_p: f64,
        pub repeat_penalty: f64,
        /// DRY's multiplier: how hard repeated runs of words are pushed away. 0 is off.
        pub dry: f64,
        /// How much a token already written is pushed away, once, however often it came. Qwen asks
        /// for it with thinking off; Gemma doesn't use it.
        pub presence_penalty: f64,
        /// Single words, lowercase.
        pub banned_words: Vec<String>,
    }

    impl Default for LocalConfig {
        fn default() -> Self {
            defaults_for(Family::Gemma)
        }
    }

    /// Both HauhauCS E4B and DavCd 26B-A4B specify temperature 1, top_k 64 and
    /// top_p 0.95. WUPI adds a light relative cutoff for narration and uses DRY
    /// to discourage repeated phrases without penalizing individual names.
    pub fn defaults_for(f: Family) -> LocalConfig {
        match f {
            Family::Gemma => LocalConfig {
                temperature: 1.0,
                top_k: 64,
                top_p: 0.95,
                min_p: 0.05,
                repeat_penalty: 1.0,
                dry: 0.8,
                presence_penalty: 0.0,
                banned_words: Vec::new(),
            },
            Family::Qwen => LocalConfig {
                temperature: 0.7,
                top_k: 20,
                top_p: 0.8,
                min_p: 0.0,
                repeat_penalty: 1.0,
                dry: 0.8,
                presence_penalty: 1.5,
                banned_words: Vec::new(),
            },
        }
    }

    /// Mark new saves on disk only. Someone who deliberately sets the former
    /// defaults again should keep those values when the app restarts.
    fn save(data: &Path, config: &LocalConfig) -> Result<(), String> {
        let mut value = serde_json::to_value(config).map_err(|e| e.to_string())?;
        value["samplerVersion"] = 3.into();
        SAMPLER.save(data, value)
    }

    /// Before the first load, moves a Gemma's saved sampler to today's defaults, only when it still
    /// is exactly an older version's. Banned words are independent of how the model samples.
    pub fn upgrade_gemma(data: &Path) -> Result<(), String> {
        let Some(value) = SAMPLER.read(data) else {
            return Ok(());
        };
        let (top_p, min_p) = match value.get("samplerVersion") {
            None => (1.0, 0.1),
            Some(version) if version == 2 => (0.95, 0.0),
            _ => return Ok(()),
        };
        let Ok(saved) = serde_json::from_value::<LocalConfig>(value) else { return Ok(()) };
        let fresh = LocalConfig { banned_words: saved.banned_words.clone(), ..defaults_for(Family::Gemma) };
        let old = LocalConfig { top_p, min_p, ..fresh.clone() };
        if saved == old {
            save(data, &fresh)?;
        }
        Ok(())
    }

    /// The local model changed to another family (setup.rs): its sampler goes back to that family's own,
    /// and the banned words stay. Works before the engine has loaded these settings too.
    pub fn reset_for(f: Family, data: &Path) -> Result<(), String> {
        let mut fresh = defaults_for(f);
        match LOCAL.get() {
            Some(_) => {
                fresh.banned_words = config().banned_words;
                set_config(fresh)
            }
            None => {
                let saved: LocalConfig = SAMPLER.read(data).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
                fresh.banned_words = saved.banned_words;
                save(data, &fresh.checked())?;
                crate::logs::line("[local] sampler set to the new local model's own");
                Ok(())
            }
        }
    }

    /// A banned word as it's kept: one word (letters, digits and apostrophes), lowercase.
    fn word(w: &str) -> Option<String> {
        let w = w.trim().trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        (!w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || c == '\'') && w.chars().count() <= 40).then_some(w)
    }

    impl LocalConfig {
        /// Inside the ranges Settings offers, whatever the file says.
        fn checked(mut self) -> LocalConfig {
            let d = LocalConfig::default();
            let fix = |v: f64, lo: f64, hi: f64, fallback: f64| if v.is_finite() { v.clamp(lo, hi) } else { fallback };
            self.temperature = fix(self.temperature, 0.0, 2.0, d.temperature);
            self.top_k = self.top_k.min(200);
            self.top_p = fix(self.top_p, 0.0, 1.0, d.top_p);
            self.min_p = fix(self.min_p, 0.0, 1.0, d.min_p);
            self.repeat_penalty = fix(self.repeat_penalty, 1.0, 2.0, d.repeat_penalty);
            self.dry = fix(self.dry, 0.0, 2.0, d.dry);
            self.presence_penalty = fix(self.presence_penalty, 0.0, 2.0, d.presence_penalty);
            let mut words: Vec<String> = Vec::new();
            for w in self.banned_words.iter().filter_map(|w| word(w)) {
                if !words.contains(&w) {
                    words.push(w);
                }
            }
            words.truncate(MAX_WORDS);
            self.banned_words = words;
            self
        }
    }

    struct Local {
        data: PathBuf,
        config: RwLock<LocalConfig>,
        /// Whether these settings were ever saved. Until they are, the sampler is the running model's
        /// own, so a new install uses the right defaults for the selected model.
        saved: std::sync::atomic::AtomicBool,
    }

    static LOCAL: OnceLock<Local> = OnceLock::new();

    /// Loads the saved settings, once (later calls, from an engine restart, keep what's loaded).
    pub fn init(data: &Path) {
        let saved: Option<LocalConfig> = SAMPLER.read(data).and_then(|v| serde_json::from_value(v).ok());
        let was = saved.is_some();
        let _ = LOCAL.set(Local {
            data: data.to_owned(),
            config: RwLock::new(saved.unwrap_or_default().checked()),
            saved: std::sync::atomic::AtomicBool::new(was),
        });
    }

    pub fn config() -> LocalConfig {
        let Some(l) = LOCAL.get() else { return defaults_for(super::format::family()) };
        let c = l.config.read().map(|c| c.clone()).unwrap_or_default();
        if l.saved.load(std::sync::atomic::Ordering::SeqCst) {
            c
        } else {
            LocalConfig { banned_words: c.banned_words, ..defaults_for(super::format::family()) }
        }
    }

    pub fn set_config(c: LocalConfig) -> Result<(), String> {
        let l = LOCAL.get().ok_or("the local settings aren't loaded")?;
        let c = c.checked();
        crate::logs::line(&format!(
            "[local] narrator sampler t {} top_k {} top_p {} min_p {} rep {} dry {} presence {}; {} banned word{}",
            c.temperature,
            c.top_k,
            c.top_p,
            c.min_p,
            c.repeat_penalty,
            c.dry,
            c.presence_penalty,
            c.banned_words.len(),
            if c.banned_words.len() == 1 { "" } else { "s" }
        ));
        save(&l.data, &c)?;
        if let Ok(mut cur) = l.config.write() {
            *cur = c;
        }
        l.saved.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

pub(crate) mod format {
    //! The local model's prompt format. WUPI writes every prompt in Gemma 4's turn format
    //! (compose.rs), and the online API's converter reads that format too (ai.rs). A Qwen model reads
    //! ChatML instead, so its requests are turned into it right before they reach llama-server
    //! (ai.rs `for_local`): every job, the warmups and the token counts alike, with nothing else
    //! in WUPI changed.
    //!
    //! Qwen 4's own encoder (encoding_qwen4.py) writes `<|im_start|>role\n...<|im_end|>\n` turns, and
    //! every assistant turn holds one tight think block: `<think></think>` when it didn't think. With
    //! thinking off, the reply opens on that empty block; with thinking on, on `<think>` alone.

    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

    use serde_json::{Value, json};

    use super::gguf::Family;

    /// The running narrator model's family: 0 Gemma, 1 Qwen.
    static FAMILY: AtomicU8 = AtomicU8::new(0);

    /// Whether the running Gemma opens a reply on an empty thought block (gguf::Meta::empty_thought).
    static EMPTY_THOUGHT: AtomicBool = AtomicBool::new(true);

    /// Local replies in a row that came without a stray draft (output::Gate::drafted).
    static CLEAN: AtomicU8 = AtomicU8::new(0);

    /// Set when the engine starts on a model (ai.rs).
    pub fn set(f: Family, empty_thought: bool) {
        FAMILY.store(if f == Family::Qwen { 1 } else { 0 }, Ordering::SeqCst);
        EMPTY_THOUGHT.store(empty_thought, Ordering::SeqCst);
        // One clean reply shows the model can be read as it writes.
        CLEAN.store(CLEAN_REPLIES - 1, Ordering::SeqCst);
    }

    /// How many clean replies it takes, after a stray draft, to show words as they're written again.
    const CLEAN_REPLIES: u8 = 3;

    /// Whether a reply has to be held until it's clear it isn't a draft. A draft that reads like prose
    /// can't be told from the reply until the marker after it, so a model that has just written one is
    /// held; any other streams.
    pub fn hold_reply() -> bool {
        !qwen() && CLEAN.load(Ordering::SeqCst) < CLEAN_REPLIES
    }

    pub fn note_reply(drafted: bool) {
        let n = if drafted { 0 } else { CLEAN.load(Ordering::SeqCst).saturating_add(1).min(CLEAN_REPLIES) };
        CLEAN.store(n, Ordering::SeqCst);
    }

    pub fn family() -> Family {
        if FAMILY.load(Ordering::SeqCst) == 1 { Family::Qwen } else { Family::Gemma }
    }

    pub fn qwen() -> bool {
        family() == Family::Qwen
    }

    /// Gemma's markers and what each is in Qwen's format, in the order they're replaced: the longer
    /// ones first, so an empty thought block is one whole replacement.
    const TO_QWEN: [(&str, &str); 10] = [
        (crate::npc::compose::BOS, ""),
        // A reply opening with no thinking (compose::MODEL_OPEN).
        ("<|turn>model\n<|channel>thought\n<channel|>", "<|im_start|>assistant\n<think></think>"),
        // A reply opening on its thinking (the WUPI assistant).
        ("<|turn>model\n<|channel>thought\n", "<|im_start|>assistant\n<think>"),
        // A thought ending: tools.rs writes the thought, a newline, then the marker.
        ("\n<channel|>", "</think>"),
        ("<channel|>", "</think>"),
        ("<|channel>thought\n", "<think>"),
        // A model turn written without a thought block still gets the empty one Qwen expects.
        ("<|turn>model\n", "<|im_start|>assistant\n<think></think>"),
        ("<|turn>", "<|im_start|>"),
        ("<turn|>", "<|im_end|>"),
        // Gemma's switch for thinking, in a system turn: Qwen thinks when its reply opens on <think>.
        ("<|think|>\n", ""),
    ];

    /// Qwen's own markers. WUPI's prompts never write them, so any found before the turn into
    /// ChatML came from typed or written text, and go: they would break the prompt's structure.
    const QWEN_MARKERS: [&str; 4] = ["<|im_start|>", "<|im_end|>", "<think>", "</think>"];

    /// A Gemma format prompt in Qwen's format.
    pub fn to_qwen(prompt: &str) -> String {
        let mut p = prompt.to_string();
        for m in QWEN_MARKERS {
            if p.contains(m) {
                p = p.replace(m, "");
            }
        }
        for (from, to) in TO_QWEN {
            if p.contains(from) {
                p = p.replace(from, to);
            }
        }
        p.replace("<|think|>", "")
    }

    /// Stop strings in Qwen's format. Others (like "</rewrite>") stay as they are.
    fn stop_to_qwen(stop: &Value) -> Value {
        let Some(list) = stop.as_array() else { return stop.clone() };
        let mut out: Vec<String> = Vec::new();
        for s in list.iter().filter_map(Value::as_str) {
            let q = match s {
                "<turn|>" => "<|im_end|>",
                "<|turn>" => "<|im_start|>",
                "<channel|>" => "</think>",
                other => other,
            };
            if !out.iter().any(|o| o == q) {
                out.push(q.to_string());
            }
        }
        json!(out)
    }

    /// A prompt for Gemma's small models: their replies open with nothing after the turn's own marker.
    fn to_small_gemma(prompt: &str) -> String {
        prompt.replace(crate::npc::compose::MODEL_OPEN, "<|turn>model\n")
    }

    /// A local request in the running model's format: ChatML for Qwen, no empty thoughts for a small
    /// Gemma, unchanged for the others.
    pub fn local_body(body: &mut Value) {
        if !qwen() {
            // The interpreter's adapter learned the prompts as compose.rs writes them.
            if !EMPTY_THOUGHT.load(Ordering::SeqCst)
                && body.get("lora").is_none()
                && let Some(p) = body.get("prompt").and_then(Value::as_str)
            {
                body["prompt"] = json!(to_small_gemma(p));
            }
            return;
        }
        if let Some(p) = body.get("prompt").and_then(Value::as_str) {
            body["prompt"] = json!(to_qwen(p));
        }
        if let Some(s) = body.get("stop") {
            body["stop"] = stop_to_qwen(s);
        }
    }

    /// Text to count tokens of, in the running model's format.
    pub fn local_text(text: &str) -> String {
        if qwen() {
            to_qwen(text)
        } else if !EMPTY_THOUGHT.load(Ordering::SeqCst) {
            to_small_gemma(text)
        } else {
            text.to_string()
        }
    }
}

pub(crate) mod profiles {
    //! Sampler profiles, one per job. Same model, different settings: prose jobs get the creative
    //! profile with dash bans and DRY, data jobs get near greedy sampling and a JSON schema.

    use serde_json::{Value, json};
    use std::fmt::Write;
    use std::hash::{Hash, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, RwLock};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// A fresh random seed per call, picked here so it can be logged and replayed.
    pub fn seed() -> u32 {
        static N: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
        let mut x = t ^ N.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
        // splitmix64
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((x ^ (x >> 31)) & 0xFFFF_FFFE) as u32
    }

    /// The dash and "<" token bans, read from the running model's vocab, so structured jobs get them
    /// too: no prompt has to ask for them, and neither JSON nor any text field needs those tokens.
    /// Replaced whenever the engine starts on a model (narration::Ai::start): token ids belong to one vocab,
    /// and another model's would ban the wrong tokens.
    static BANS: RwLock<Vec<u32>> = RwLock::new(Vec::new());

    pub fn set_bans(bans: &[u32]) {
        *BANS.write().unwrap_or_else(|e| e.into_inner()) = bans.to_vec();
    }

    /// The line break and tab tokens, read from the running model's vocab (gguf::layout_token_ids):
    /// structured jobs never get them, so their JSON comes out on one line.
    static LAYOUT: RwLock<Vec<u32>> = RwLock::new(Vec::new());

    pub fn set_layout(layout: &[u32]) {
        *LAYOUT.write().unwrap_or_else(|e| e.into_inner()) = layout.to_vec();
    }

    /// Ban lists already spelled out as llama-server reads them, by `bans_json`'s tag. A model has
    /// two (prose and structured jobs); a few more are kept so a request made just before the model
    /// was changed still finds its own.
    static SPELLED: Mutex<Vec<(String, Arc<str>)>> = Mutex::new(Vec::new());
    const SPELLED_MAX: usize = 8;
    const BANS_TAG: &str = "@bans:";

    /// A request's banned tokens. The list is about 107,000 ids and a megabyte and a half of JSON, the
    /// same on every call, and each request is copied several times on its way (the queue, the log,
    /// the server's own format). So the request carries a short tag, and ai.rs puts the list, spelled
    /// out once, in its place as the request is sent.
    fn bans_json(bans: &[u32]) -> Value {
        if bans.is_empty() {
            return json!([]);
        }
        let mut h = std::hash::DefaultHasher::new();
        bans.hash(&mut h);
        let tag = format!("{BANS_TAG}{:016x}:{}", h.finish(), bans.len());
        let mut kept = SPELLED.lock().unwrap_or_else(|e| e.into_inner());
        if !kept.iter().any(|(t, _)| *t == tag) {
            let mut list = String::with_capacity(bans.len() * 16);
            for (i, id) in bans.iter().enumerate() {
                let _ = write!(list, "{}[{id},false]", if i == 0 { "[" } else { "," });
            }
            list.push(']');
            if kept.len() >= SPELLED_MAX {
                kept.remove(0);
            }
            kept.push((tag.clone(), list.into()));
        }
        Value::String(tag)
    }

    /// The list a tag from `bans_json` stands for, as JSON.
    pub fn spelled_bans(tag: &str) -> Option<Arc<str>> {
        SPELLED.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(t, _)| t == tag).map(|(_, l)| l.clone())
    }

    /// How many tokens a request's bans hold, whichever way they're written (for the session log).
    pub fn ban_count(bias: &Value) -> Option<usize> {
        match bias {
            Value::Array(a) => Some(a.len()),
            Value::String(tag) => tag.strip_prefix(BANS_TAG)?.rsplit(':').next()?.parse().ok(),
            _ => None,
        }
    }

    /// A structured job's bans: `bans`, then every layout token.
    fn data_bans(bans: &[u32]) -> Vec<u32> {
        let mut all = bans.to_vec();
        all.extend(LAYOUT.read().unwrap_or_else(|e| e.into_inner()).iter());
        all
    }

    /// The order the samplers run in, llama.cpp's own.
    const SAMPLERS: [&str; 9] = ["penalties", "dry", "top_n_sigma", "top_k", "typ_p", "top_p", "min_p", "xtc", "temperature"];

    /// Shared base: caching on, the job pinned to its own slot, stop at the end of the model turn.
    /// The stops are Gemma's; a Qwen model gets its own on the way out (ai.rs).
    /// A model's file can carry sampler settings of its own (general.sampling.*), and llama-server
    /// uses them for whatever a request leaves out. So every one it could set is spelled out here or in
    /// the profiles below: no model of the player's own changes how WUPI keeps track.
    fn base(slot: u32, prompt: &str, n_predict: u32) -> Value {
        json!({
            "prompt": prompt,
            "id_slot": slot,
            "cache_prompt": true,
            "n_predict": n_predict,
            "stop": ["<turn|>", "<|turn>"],
            "repeat_penalty": 1.0,
            "presence_penalty": 0.0,
            "frequency_penalty": 0.0,
            "repeat_last_n": 64,
            "xtc_probability": 0.0,
            "mirostat": 0,
            "samplers": SAMPLERS,
        })
    }

    /// How far back DRY looks for repeated runs, in tokens: about the last three replies.
    pub const DRY_WINDOW: u32 = 2048;

    /// Auxiliary prose keeps its original sampling. The narrator applies the
    /// player's own settings below. Neither profile is used for tracking.
    pub fn prose(slot: u32, prompt: &str, n_predict: u32, temperature: f32, bans: &[u32]) -> Value {
        let family = super::format::family();
        let mut own = super::local::defaults_for(family);
        if family == super::gguf::Family::Gemma {
            own.top_p = 1.0;
            own.min_p = 0.1;
        }
        let gemma = super::local::defaults_for(super::gguf::Family::Gemma);
        let temperature = temperature as f64 * own.temperature / gemma.temperature;
        let mut b = base(slot, prompt, n_predict);
        let o = b.as_object_mut().unwrap();
        o.insert("seed".into(), json!(seed()));
        o.insert("temperature".into(), json!(temperature));
        o.insert("top_k".into(), json!(own.top_k));
        o.insert("top_p".into(), json!(own.top_p));
        o.insert("min_p".into(), json!(own.min_p));
        o.insert("presence_penalty".into(), json!(own.presence_penalty));
        // Default sequence breakers (\n : " *) stay as they are.
        o.insert("dry_multiplier".into(), json!(0.8));
        o.insert("dry_base".into(), json!(1.75));
        // Only the last few replies, and only runs longer than a name or a long word: over the whole
        // slot, any three tokens seen anywhere before (the card, the Codex, a name) get pushed off
        // course mid-word, which spells "suffocating" as "suffocous".
        o.insert("dry_allowed_length".into(), json!(4));
        o.insert("dry_penalty_last_n".into(), json!(DRY_WINDOW));
        o.insert("logit_bias".into(), bans_json(bans));
        b
    }

    /// The narrator uses Settings > Local, including its own probability cutoffs.
    pub fn narrator(slot: u32, prompt: &str, n_predict: u32, temperature: f32, bans: &[u32], tuned: &super::local::LocalConfig) -> Value {
        let mut b = prose(slot, prompt, n_predict, temperature, bans);
        // Settings' temperature is already the model's own (local::reset_for): not scaled again.
        b["temperature"] = json!(temperature);
        b["presence_penalty"] = json!(tuned.presence_penalty);
        b["top_k"] = json!(tuned.top_k);
        b["top_p"] = json!(tuned.top_p);
        b["min_p"] = json!(tuned.min_p);
        b["repeat_penalty"] = json!(tuned.repeat_penalty);
        b["dry_multiplier"] = json!(tuned.dry);
        b
    }

    /// Structured jobs: JSON schema enforced by grammar, no DRY (JSON repeats keys on purpose), and
    /// no presence penalty, Qwen's included (it would push the model off every key it has already
    /// written). Each job keeps its own low temperature; the trimming is the model's own: Gemma 4's
    /// generation config (top_k 64, top_p 0.95), or Qwen 4's for replies without thinking (top_k
    /// 20, top_p 0.8). min_p goes on top, so a small model like E4B, tracking while an online
    /// storyteller narrates, never picks from the long tail of a warmer job (the Cartographer's 0.6).
    pub fn data(slot: u32, prompt: &str, n_predict: u32, temperature: f32, schema: Value) -> Value {
        let mut b = base(slot, prompt, n_predict);
        let o = b.as_object_mut().unwrap();
        o.insert("seed".into(), json!(seed()));
        o.insert("temperature".into(), json!(temperature));
        let qwen = super::format::qwen();
        o.insert("top_k".into(), json!(if qwen { 20 } else { 64 }));
        o.insert("top_p".into(), json!(if qwen { 0.8 } else { 0.95 }));
        o.insert("min_p".into(), json!(0.05));
        o.insert("dry_multiplier".into(), json!(0.0));
        o.insert("json_schema".into(), schema);
        let bans = data_bans(&BANS.read().unwrap_or_else(|e| e.into_inner()));
        if !bans.is_empty() {
            o.insert("logit_bias".into(), bans_json(&bans));
        }
        b
    }

    /// The interpreter's requests: structured, on its own slot, and with its own adapter when the
    /// server has one loaded (engine::INTERPRETER_LORA). Every request to its slot goes through
    /// here, the warmup included, so the slot's cache is always made the same way.
    pub fn interpreter(prompt: &str, n_predict: u32, temperature: f32, schema: Value) -> Value {
        let mut b = data(super::engine::SLOT_INTERPRETER, prompt, n_predict, temperature, schema);
        with_lora(&mut b);
        b
    }

    /// Reads a request's unchanging start into its slot ahead of time, writing nothing.
    pub fn warm(slot: u32, prefix: &str) -> Value {
        let mut b = json!({ "prompt": prefix, "id_slot": slot, "cache_prompt": true, "n_predict": 0 });
        if slot == super::engine::SLOT_INTERPRETER {
            with_lora(&mut b);
        }
        b
    }

    /// Asks for the interpreter's adapter, when it's loaded.
    pub fn with_lora(b: &mut Value) {
        if super::engine::INTERPRETER_LORA.load(Ordering::SeqCst) {
            b["lora"] = json!([{ "id": 0, "scale": 1.0 }]);
        }
    }

    /// Creative structured output (choices, the WUPI assistant): JSON schema plus the prose bans.
    /// Its temperature was set for Gemma's 1.0, so it's scaled to the running model's own, as
    /// `prose` does: Qwen 4 writes at 0.7 without thinking.
    pub fn data_prose(slot: u32, prompt: &str, n_predict: u32, temperature: f32, schema: Value, bans: &[u32]) -> Value {
        let own = super::local::defaults_for(super::format::family());
        let gemma = super::local::defaults_for(super::gguf::Family::Gemma);
        let temperature = (temperature as f64 * own.temperature / gemma.temperature) as f32;
        let mut b = data(slot, prompt, n_predict, temperature, schema);
        b["min_p"] = json!(0.1);
        b["logit_bias"] = bans_json(&data_bans(bans));
        b
    }

    /// The most a reply may run to, cut off past that. The moment decides how much of it is used.
    pub const REPLY_TOKENS: u32 = 900;
}

// endregion

// region: Model requests and scheduling

pub(crate) mod llama {
    //! Thin HTTP client for llama-server: completions (streamed or whole), tokenize, slot save/restore,
    //! and embeddings.

    use std::time::Duration;

    use futures_util::StreamExt;
    use serde_json::{Value, json};
    use tokio::sync::oneshot;

    use super::engine::Server;

    /// How a streamed completion ended.
    pub struct StreamEnd {
        pub timings: Option<Value>,
    }

    /// How long to wait for the first streamed token (a long prompt being processed).
    const FIRST: Duration = Duration::from_secs(300);
    /// How long a stream may go quiet between tokens before it counts as stuck.
    const QUIET: Duration = Duration::from_secs(60);
    /// How long a whole (unstreamed) answer may take. The longest, a place's people at 1600
    /// tokens beside another background job, is about a minute; a call that hasn't answered in
    /// four is stuck, and the caller's retries take over instead of everything behind it waiting.
    const WHOLE: Duration = Duration::from_secs(240);
    /// Tokenizing, embedding and slot files: quick calls.
    const QUICK: Duration = Duration::from_secs(120);

    fn err(e: impl std::fmt::Display) -> String {
        e.to_string()
    }

    /// Servers (by port) known to put the model's BOS token in front of every prompt themselves.
    static ADDS_BOS: std::sync::Mutex<Vec<(u16, bool)>> = std::sync::Mutex::new(Vec::new());

    /// Whether this llama-server adds the BOS token to a prompt on its own, as it does for Gemma:
    /// tokenizing with special tokens gives one more token than without. Asked once per server; a
    /// server that can't be asked counts as not adding it, so the prompt keeps its own.
    async fn adds_bos(http: &reqwest::Client, s: &Server) -> bool {
        if let Some(b) = ADDS_BOS.lock().ok().and_then(|l| l.iter().find(|(p, _)| *p == s.port).map(|&(_, b)| b)) {
            return b;
        }
        let count = |special: bool| {
            let body = json!({ "content": "a", "add_special": special });
            async move { post(http, s, s.url("/tokenize"), &body, QUICK).await.ok().and_then(|v| v.get("tokens").and_then(Value::as_array).map(Vec::len)) }
        };
        let (Some(with), Some(without)) = (count(true).await, count(false).await) else { return false };
        let adds = with > without;
        if let Ok(mut l) = ADDS_BOS.lock() {
            l.retain(|(p, _)| *p != s.port);
            l.push((s.port, adds));
        }
        adds
    }

    /// The request as the local server should get it. Every prompt opens with a literal <bos>
    /// (compose::BOS), so it reads the same to the online API's converter and to a server that
    /// doesn't add one; a server that adds its own gets the prompt without it, or the model reads
    /// two BOS tokens in a row on every call (the session logs' "Added a BOS token to the prompt as
    /// specified by the model but the prompt also starts with a BOS token").
    async fn for_local(http: &reqwest::Client, s: &Server, body: &Value) -> Value {
        let mut body = body.clone();
        // Keep the long narrator cache intact for the next prewarm. This happens
        // after API routing so these are still narration requests when online.
        let isolated = body.as_object_mut().is_some_and(|b| b.remove("isolated").is_some());
        let voice = body["prompt"].as_str().is_some_and(|p| p.contains("<|turn>user\n<speaker>"));
        if body["id_slot"] == super::engine::SLOT_NARRATOR && (isolated || voice) {
            body["id_slot"] = json!(super::engine::SLOT_MISC);
            // The game owns the speaker label for independent voices. Constrain
            // only a fresh local generation, not a name guard's partial retry.
            if voice && body["prompt"].as_str().is_some_and(|p| p.ends_with(crate::npc::compose::MODEL_OPEN)) {
                body["grammar"] = json!(r#"root ::= "\"" [^"\r\n\x5B\x5D]+ "\"""#);
            }
        }
        super::format::local_body(&mut body);
        // A Qwen model reads ChatML (ai.rs): its prompt has no literal <bos> to take off.
        if super::format::qwen() {
            return body;
        }
        let starts = body.get("prompt").and_then(Value::as_str).is_some_and(|p| p.starts_with(crate::npc::compose::BOS));
        if starts && adds_bos(http, s).await {
            let p = body["prompt"].as_str().unwrap_or("")[crate::npc::compose::BOS.len()..].to_string();
            body["prompt"] = json!(p);
        }
        body
    }

    /// The request as it's sent: JSON, with the banned tokens put in where the request only carries
    /// their tag (profiles::bans_json). Quotes inside a prompt are escaped, so the tag's own field is
    /// the only place it can match.
    fn wire(body: &Value) -> Result<String, String> {
        let text = serde_json::to_string(body).map_err(err)?;
        let Some(tag) = body.get("logit_bias").and_then(Value::as_str) else { return Ok(text) };
        let list = super::profiles::spelled_bans(tag).ok_or("the banned tokens for this request are gone")?;
        let field = format!("\"logit_bias\":\"{tag}\"");
        let at = text.find(&field).ok_or("the request lost its banned tokens")?;
        let mut out = String::with_capacity(text.len() + list.len());
        out.push_str(&text[..at]);
        out.push_str("\"logit_bias\":");
        out.push_str(&list);
        out.push_str(&text[at + field.len()..]);
        Ok(out)
    }

    fn send(http: &reqwest::Client, s: &Server, url: String, body: &Value) -> Result<reqwest::RequestBuilder, String> {
        let req = http.post(url);
        let req = match s.local_key.as_deref() {
            Some(key) => req.bearer_auth(key),
            None => req,
        };
        Ok(req.header(reqwest::header::CONTENT_TYPE, "application/json").body(wire(body)?))
    }

    /// Whether a whole answer comes from /v1/completions rather than /completion. Both run the same
    /// request the same way and write the same text, but /completion sends every setting back with the
    /// answer, the 107,000 banned tokens included: three megabytes and about 0.2 seconds on every
    /// structured call, several of them a turn (measured Dec 2026). The token ids of the answer only come
    /// from /completion.
    fn lean(body: &Value) -> bool {
        body.get("logit_bias").is_some_and(Value::is_string) && body["n_predict"].as_i64().is_some_and(|n| n > 0) && body["return_tokens"] != true
    }

    /// An answer from /v1/completions, in the shape of one from /completion.
    fn as_completion(v: &Value) -> Result<Value, String> {
        let c = v.pointer("/choices/0").ok_or("llama-server's answer had nothing in it")?;
        let mut out = json!({
            "content": c.get("text").and_then(Value::as_str).unwrap_or(""),
            "stop": true,
            "stop_type": if c["finish_reason"] == "length" { "limit" } else { "eos" },
        });
        if let Some(t) = v.get("timings") {
            out["timings"] = t.clone();
        }
        if let Some(p) = c.pointer("/logprobs/content") {
            out["completion_probabilities"] = p.clone();
        }
        Ok(out)
    }

    async fn post(http: &reqwest::Client, s: &Server, url: String, body: &Value, limit: Duration) -> Result<Value, String> {
        let r = send(http, s, url, body)?.timeout(limit).send().await.map_err(err)?;
        let status = r.status();
        let v: Value = r.json().await.map_err(err)?;
        if !status.is_success() {
            let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("request failed");
            return Err(format!("llama-server {status}: {msg}"));
        }
        Ok(v)
    }

    use super::api::{TRIES as API_TRIES, backoff, retryable};

    /// What a turn fails with once the online storyteller gave up. The play screen knows it by
    /// "didn't answer after" and doesn't ask again itself (ChatScreen); the popup asks the player
    /// whether the local model takes over (ApiNotice).
    fn gave_up(e: &str, tries: u32) -> String {
        let times = if tries == 1 { "1 try".to_string() } else { format!("{tries} tries") };
        format!("The online storyteller didn't answer after {times}. {}", super::api::plain(e))
    }

    /// Every whole completion goes through here, so each one is in the session log (lib.rs). A
    /// job the online API takes (ai.rs) goes there first, up to API_TRIES times; when it never
    /// answers, narration fails and the player is asked whether the local model takes over. With no
    /// online storyteller connected, the local model answers.
    /// A whole completion, local or online, with any character of another script taken out of what
    /// it wrote (sanitize::foreign). The local model's tokens for them are banned already; this
    /// catches the rest (an online model, a character spelled out byte by byte). The session log
    /// keeps what it really wrote.
    pub(in crate::narration) async fn completion(http: &reqwest::Client, s: &Server, body: &Value) -> Result<Value, String> {
        let mut v = completion_raw(http, s, body).await?;
        if let Some(t) = v.get("content").and_then(Value::as_str)
            && t.chars().any(crate::narration::sanitize::foreign)
        {
            let kept = crate::narration::sanitize::without_foreign(t);
            crate::logs::line("[ai] took another script's characters out of an answer");
            v["content"] = json!(kept);
        }
        Ok(v)
    }

    async fn completion_raw(http: &reqwest::Client, s: &Server, body: &Value) -> Result<Value, String> {
        let wanted = super::api::wanted(body);
        let routed = super::api::route(body);
        if routed.is_none() && wanted {
            crate::logs::line(&format!("[api] not connected, the local model takes this call ({})", super::api::why_not()));
        }
        if let Some(c) = routed {
            let mut last = String::new();
            let mut tries = 0;
            for n in 1..=API_TRIES {
                if n > 1 {
                    tokio::time::sleep(backoff(n)).await;
                    if super::api::switched_off() {
                        break;
                    }
                }
                tries = n;
                let started = std::time::Instant::now();
                let r = super::api::complete(&c, body).await;
                let ms = started.elapsed().as_millis();
                match r {
                    Ok(v) => {
                        crate::logs::call(
                            &super::api::as_sent(body, false),
                            v["content"].as_str().unwrap_or(""),
                            v.get("timings"),
                            ms,
                            false,
                            None,
                            Some(&c.model),
                        );
                        return Ok(v);
                    }
                    Err(e) => {
                        crate::logs::call(&super::api::as_sent(body, false), "", None, ms, false, Some(&e), Some(&c.model));
                        crate::logs::line(&format!("[api] try {n} of {API_TRIES} failed: {e}"));
                        let again = retryable(&e);
                        last = e;
                        if !again {
                            break;
                        }
                    }
                }
            }
            if s.is_offline() {
                // Online Only (from before 0.2.1): there's no local model to take over.
                return Err(last);
            }
            // Switched to the local model meanwhile: that already answers what the popup would ask.
            if wanted && !super::api::switched_off() {
                super::api::notify("turn", &last, false);
                return Err(gave_up(&last, tries));
            }
            crate::logs::line("[api] the local model takes this call");
        }
        if s.is_offline() {
            return Err(super::engine::OFFLINE.into());
        }
        let started = std::time::Instant::now();
        let local = for_local(http, s, body).await;
        let r = if lean(&local) {
            post(http, s, s.url("/v1/completions"), &local, WHOLE).await.and_then(|v| as_completion(&v))
        } else {
            post(http, s, s.url("/completion"), &local, WHOLE).await
        };
        let ms = started.elapsed().as_millis();
        match &r {
            Ok(v) => {
                crate::logs::call(body, v.get("content").and_then(Value::as_str).unwrap_or(""), v.get("timings"), ms, false, None, None);
                note_speed(body, v.get("timings"));
            }
            Err(e) => crate::logs::call(body, "", None, ms, false, Some(e), None),
        }
        r
    }

    /// How fast the local model wrote an answer, for the queue's busy GPU guard (ai.rs).
    fn note_speed(body: &Value, timings: Option<&Value>) {
        let Some(t) = timings else { return };
        let slot = body.get("id_slot").and_then(Value::as_u64).unwrap_or(u64::MAX);
        let tokens = t.get("predicted_n").and_then(Value::as_u64).unwrap_or(0);
        let speed = t.get("predicted_per_second").and_then(Value::as_f64).unwrap_or(0.0);
        super::queue::global().note(slot, tokens, speed);
    }

    /// One whole completion. Returns the generated text.
    pub async fn complete(http: &reqwest::Client, s: &Server, body: Value) -> Result<String, String> {
        let v = completion(http, s, &body).await?;
        Ok(v.get("content").and_then(Value::as_str).unwrap_or("").to_string())
    }

    /// One whole completion, and whether it stopped because it ran out of tokens rather than
    /// finishing. A structured answer cut off that way is never valid JSON, so the caller can ask
    /// again with more room instead of repeating the same doomed call.
    pub async fn complete_full(http: &reqwest::Client, s: &Server, body: Value) -> Result<(String, bool), String> {
        let v = completion(http, s, &body).await?;
        let text = v.get("content").and_then(Value::as_str).unwrap_or("").to_string();
        let cut = v.get("stop_type").and_then(Value::as_str) == Some("limit") || v.get("stopped_limit").and_then(Value::as_bool) == Some(true);
        Ok((text, cut))
    }

    /// One whole completion, whether it was cut off, and each token it wrote with the probability
    /// the model gave it (before any sampler or the grammar narrowed the choice: how sure the model
    /// itself was). The tokens are empty when the answer came without them (the online API, an
    /// older llama-server): then nothing is known about how sure it was.
    pub async fn complete_scored(http: &reqwest::Client, s: &Server, mut body: Value) -> Result<(String, bool, Vec<(String, f64)>), String> {
        body["n_probs"] = json!(1);
        let v = completion(http, s, &body).await?;
        let text = v.get("content").and_then(Value::as_str).unwrap_or("").to_string();
        let cut = v.get("stop_type").and_then(Value::as_str) == Some("limit") || v.get("stopped_limit").and_then(Value::as_bool) == Some(true);
        Ok((text, cut, token_probs(&v)))
    }

    /// The written tokens and their probabilities from a completion, in either shape llama-server
    /// has used: `{token, logprob}` (current) or `{content, probs: [{tok_str, prob}]}` (older).
    pub fn token_probs(v: &Value) -> Vec<(String, f64)> {
        let Some(list) = v.get("completion_probabilities").and_then(Value::as_array) else { return Vec::new() };
        let mut out = Vec::with_capacity(list.len());
        for t in list {
            if let (Some(tok), Some(lp)) = (t.get("token").and_then(Value::as_str), t.get("logprob").and_then(Value::as_f64)) {
                out.push((tok.to_string(), lp.exp()));
            } else if let Some(tok) = t.get("content").and_then(Value::as_str) {
                let p = t
                    .get("probs")
                    .and_then(Value::as_array)
                    .and_then(|ps| ps.iter().find(|p| p.get("tok_str").and_then(Value::as_str) == Some(tok)))
                    .and_then(|p| p.get("prob").and_then(Value::as_f64));
                match p {
                    Some(p) => out.push((tok.to_string(), p)),
                    // The chosen token isn't among those listed: its probability is unknown.
                    None => return Vec::new(),
                }
            } else {
                return Vec::new();
            }
        }
        out
    }

    /// One whole completion with the ids of the tokens it wrote.
    pub async fn complete_tokens(http: &reqwest::Client, s: &Server, mut body: Value) -> Result<(String, Vec<u32>), String> {
        body["return_tokens"] = json!(true);
        body["stream"] = json!(false);
        let v = completion(http, s, &body).await?;
        let text = v.get("content").and_then(Value::as_str).unwrap_or("").to_string();
        let ids =
            v.get("tokens").and_then(Value::as_array).map(|a| a.iter().filter_map(|t| t.as_u64().map(|n| n as u32)).collect()).unwrap_or_default();
        Ok((text, ids))
    }

    /// Token ids of a piece of text, without special tokens.
    pub async fn tokenize(http: &reqwest::Client, s: &Server, text: &str) -> Result<Vec<u32>, String> {
        if s.is_offline() {
            return Err(super::engine::OFFLINE.into());
        }
        let v = post(http, s, s.url("/tokenize"), &json!({ "content": text, "add_special": false }), QUICK).await?;
        Ok(v.get("tokens").and_then(Value::as_array).map(|a| a.iter().filter_map(|t| t.as_u64().map(|n| n as u32)).collect()).unwrap_or_default())
    }

    /// Streams a completion, calling `piece` with each chunk of text; `piece` returns false to stop
    /// it early. Dropping the request (cancel, or an early stop) makes llama-server stop generating.
    /// The whole answer, however it ended, goes in the session log.
    pub async fn stream(
        http: &reqwest::Client,
        s: &Server,
        mut body: Value,
        cancel: &mut oneshot::Receiver<()>,
        mut piece: impl FnMut(&str) -> bool,
    ) -> Result<StreamEnd, String> {
        body["stream"] = json!(true);
        let wanted = super::api::wanted(&body);
        let routed = super::api::route(&body);
        if routed.is_none() && wanted {
            crate::logs::line(&format!("[api] not connected, the local model takes this call ({})", super::api::why_not()));
        }
        let mut carried = false;
        // The online API first, when it takes this job, up to API_TRIES times while it fails before
        // writing anything. If it never answers, narration fails and the player is asked whether the
        // local model takes over (api::notify). If it fails partway, the local model carries on from
        // the words already shown (the prompt ends inside the model's turn, so they continue it):
        // whole sentences, so a reply that breaks off or hits its limit never leaves half of one. The
        // opening is held back until it's clear it isn't a refusal (narration.rs): a reply that is one
        // is dropped unseen and the local model writes the turn.
        if let Some(c) = routed {
            use crate::narration::refusal::{Gate, Step};
            let mut partial = String::new();
            let mut refused = false;
            let mut last = String::new();
            let mut tries = 0;
            for n in 1..=API_TRIES {
                if n > 1 {
                    tokio::select! {
                        _ = tokio::time::sleep(backoff(n)) => {}
                        _ = &mut *cancel => return Ok(StreamEnd { timings: None }),
                    }
                    if super::api::switched_off() {
                        break;
                    }
                }
                tries = n;
                let started = std::time::Instant::now();
                // Everything the API wrote, for the log, and what of it reached the player.
                let mut text = String::new();
                let mut shown = String::new();
                let mut gate = Gate::default();
                let mut prose = crate::narration::output::Gate::new(false);
                let mut sentences = crate::narration::output::Sentences::default();
                let mut limited = false;
                let mut refused_now = false;
                let mut stopped = false;
                let mut pass = |t: &str| match gate.push(t) {
                    Step::Hold => true,
                    Step::Pass(p) => {
                        let p = sentences.push(&p);
                        if p.is_empty() {
                            return true;
                        }
                        shown.push_str(&p);
                        let go = piece(&p);
                        stopped |= !go;
                        go
                    }
                    Step::Refused => {
                        refused_now = true;
                        false
                    }
                };
                let r = super::api::stream(&c, &body, cancel, &mut limited, |t| {
                    text.push_str(t);
                    let visible = prose.push(t);
                    visible.is_empty() || pass(&visible)
                })
                .await;
                if r.as_ref().is_ok_and(|end| end.timings.is_some()) {
                    let rest = prose.finish();
                    if !rest.is_empty() {
                        pass(&rest);
                    }
                }
                let ms = started.elapsed().as_millis();
                // Whatever is still held back once the API is done (or broke off) is shown now, unless
                // it's a refusal. Not after a cancel: the player stopped the reply.
                let ended = match &r {
                    Ok(end) => end.timings.is_some(),
                    Err(_) => true,
                };
                if ended && !refused_now && !stopped {
                    match gate.finish() {
                        Step::Refused => refused_now = true,
                        Step::Pass(p) => {
                            let mut p = sentences.push(&p);
                            // Broken off: the local model, or the next try, writes that sentence.
                            if r.is_ok() {
                                p += &sentences.finish(limited);
                            }
                            if !p.is_empty() {
                                shown.push_str(&p);
                                let _ = piece(&p);
                            }
                        }
                        Step::Hold => {}
                    }
                }
                match r {
                    Ok(end) if !refused_now => {
                        let note = if end.timings.is_none() { "\n[stopped early or cancelled]" } else { "" };
                        crate::logs::call(
                            &super::api::as_sent(&body, true),
                            &format!("{text}{note}"),
                            end.timings.as_ref(),
                            ms,
                            true,
                            None,
                            Some(&c.model),
                        );
                        return Ok(end);
                    }
                    Ok(_) => {
                        crate::logs::call(
                            &super::api::as_sent(&body, true),
                            &format!("{text}\n[refused in its reply, dropped unseen]"),
                            None,
                            ms,
                            true,
                            None,
                            Some(&c.model),
                        );
                        refused = true;
                        break;
                    }
                    Err((_, e)) => {
                        crate::logs::call(&super::api::as_sent(&body, true), &text, None, ms, true, Some(&e), Some(&c.model));
                        crate::logs::line(&format!("[api] try {n} of {API_TRIES} failed: {e}"));
                        let again = retryable(&e) && !refused_now;
                        refused = refused_now;
                        last = e;
                        if refused {
                            break;
                        }
                        // Words already shown: the turn is underway, so the local model finishes it.
                        if !shown.is_empty() {
                            partial = shown;
                            break;
                        }
                        if !again {
                            break;
                        }
                    }
                }
            }
            // Online Only (from before 0.2.1): there's no local model to take over.
            if s.is_offline() {
                return Err(if refused { "the online model refused to write this turn".into() } else { last });
            }
            if refused {
                crate::logs::line("[api] the online model refused this turn in its reply; the local model writes it");
            } else if !partial.is_empty() {
                if wanted && !super::api::switched_off() {
                    super::api::notify("turn", &last, true);
                }
                crate::logs::line("[api] the local model carries on from where the API stopped");
                carried = true;
                let prompt = body["prompt"].as_str().unwrap_or("").to_string();
                body["prompt"] = json!(format!("{prompt}{partial}"));
                let left = body["n_predict"].as_u64().unwrap_or(512).saturating_sub((partial.chars().count() / 4) as u64).max(32);
                body["n_predict"] = json!(left);
            } else if wanted && !super::api::switched_off() {
                super::api::notify("turn", &last, false);
                return Err(gave_up(&last, tries));
            } else {
                crate::logs::line("[api] the local model takes this call");
            }
        }
        if s.is_offline() {
            return Err(super::engine::OFFLINE.into());
        }
        let started = std::time::Instant::now();
        let mut text = String::new();
        let mut how = "";
        let gemma = !super::format::qwen();
        // After the online API's words, there's no taking anything back: they weren't a draft.
        let mut prose =
            if carried { crate::narration::output::Gate::new(gemma) } else { crate::narration::output::Gate::local(super::format::hold_reply()) };
        // Picking a reply up partway (narration.rs): what came before it is on screen already.
        if !body["prompt"].as_str().unwrap_or("").ends_with(crate::npc::compose::MODEL_OPEN) {
            prose.resume();
        }
        let mut sentences = crate::narration::output::Sentences::default();
        let mut limited = false;
        // Tokens written up to the end of the last thought or draft: none of them are in the reply.
        let (mut wrote, mut lost, mut closed) = (0u64, 0u64, 0);
        let mut again = false;
        let r = loop {
            let r = stream_inner(http, s, &body, cancel, &mut limited, |t| {
                text.push_str(t);
                wrote += 1;
                let visible = prose.push(t);
                if prose.closed() > closed {
                    closed = prose.closed();
                    lost = wrote;
                }
                let visible = if gemma { sentences.push(&visible) } else { visible };
                let go = visible.is_empty() || piece(&visible);
                if !go {
                    how = "\n[stopped early]";
                }
                go
            })
            .await;
            // A thought or a draft took part of the reply's room, and the reply was cut off for it:
            // it gets that room back, once. The model carries on from its own words, which its slot
            // still holds.
            let Some(timings) = r.as_ref().ok().and_then(|end| end.timings.as_ref()).filter(|_| limited && lost > 0 && !again) else { break r };
            again = true;
            limited = false;
            crate::logs::call(
                &body,
                &format!("{text}\n[{lost} tokens of it were a draft; the next call carries on]"),
                Some(timings),
                started.elapsed().as_millis(),
                true,
                None,
                None,
            );
            note_speed(&body, Some(timings));
            let prompt = body["prompt"].as_str().unwrap_or("").to_string();
            body["prompt"] = json!(format!("{prompt}{text}"));
            body["n_predict"] = json!(lost);
        };
        let ended = r.as_ref().is_ok_and(|end| end.timings.is_some());
        if prose.drafted() || (ended && text.len() >= 200) {
            super::format::note_reply(prose.drafted());
        }
        if ended {
            let rest = prose.finish();
            let rest = if gemma { sentences.push(&rest) + &sentences.finish(limited) } else { rest };
            if !rest.is_empty() {
                piece(&rest);
            }
        }
        let ms = started.elapsed().as_millis();
        match &r {
            Ok(end) => {
                let note = if end.timings.is_none() && how.is_empty() { "\n[cancelled]" } else { how };
                crate::logs::call(&body, &format!("{text}{note}"), end.timings.as_ref(), ms, true, None, None);
                note_speed(&body, end.timings.as_ref());
            }
            Err(e) => crate::logs::call(&body, &text, None, ms, true, Some(e), None),
        }
        r
    }

    async fn stream_inner(
        http: &reqwest::Client,
        s: &Server,
        body: &Value,
        cancel: &mut oneshot::Receiver<()>,
        limited: &mut bool,
        mut piece: impl FnMut(&str) -> bool,
    ) -> Result<StreamEnd, String> {
        let body = for_local(http, s, body).await;
        let sent = send(http, s, s.url("/completion"), &body)?.send();
        let r = tokio::select! {
            r = tokio::time::timeout(FIRST, sent) => r.map_err(|_| "the model took too long to start".to_string())?.map_err(err)?,
            _ = &mut *cancel => return Ok(StreamEnd { timings: None }),
        };
        if !r.status().is_success() {
            let status = r.status();
            let text = r.text().await.unwrap_or_default();
            return Err(format!("llama-server {status}: {text}"));
        }
        let mut bytes = r.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        let mut timings = None;
        let mut wait = FIRST;
        loop {
            let chunk = tokio::select! {
                c = tokio::time::timeout(wait, bytes.next()) => c.map_err(|_| "the model stopped responding".to_string())?,
                _ = &mut *cancel => return Ok(StreamEnd { timings: None }),
            };
            let Some(chunk) = chunk else { break };
            wait = QUIET;
            buf.extend_from_slice(&chunk.map_err(err)?);
            // Server-sent events: one `data: {json}` per line.
            while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buf.drain(..=nl).collect();
                let line = String::from_utf8_lossy(&line);
                let Some(data) = line.trim().strip_prefix("data:") else { continue };
                let Ok(v) = serde_json::from_str::<Value>(data.trim()) else { continue };
                if let Some(e) = v.get("error") {
                    return Err(format!("llama-server: {e}"));
                }
                if let Some(t) = v.get("content").and_then(Value::as_str)
                    && !t.is_empty()
                    && !piece(t)
                {
                    return Ok(StreamEnd { timings: None });
                }
                if v.get("stop").and_then(Value::as_bool) == Some(true) {
                    *limited = v["stop_type"] == "limit" || v["stopped_limit"] == true;
                    timings = v.get("timings").cloned();
                }
            }
        }
        Ok(StreamEnd { timings })
    }

    /// Token count of a piece of prompt text, special tokens included.
    pub async fn count_tokens(http: &reqwest::Client, s: &Server, text: &str) -> Result<usize, String> {
        if s.is_offline() {
            return Err(super::engine::OFFLINE.into());
        }
        let text = super::format::local_text(text);
        let v = post(http, s, s.url("/tokenize"), &json!({ "content": text, "add_special": false, "parse_special": true }), QUICK).await?;
        Ok(v.get("tokens").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0))
    }

    /// Saves or restores a slot's KV cache to `--slot-save-path/<file>`.
    /// Saves or restores a slot's cache file. Returns how many tokens it held: llama-server's
    /// n_saved or n_restored (0 when it doesn't say).
    pub async fn slot_file(http: &reqwest::Client, s: &Server, slot: u32, action: &str, file: &str) -> Result<u64, String> {
        if s.is_offline() {
            return Err(super::engine::OFFLINE.into());
        }
        let started = std::time::Instant::now();
        let r = post(http, s, s.url(&format!("/slots/{slot}?action={action}")), &json!({ "filename": file }), QUICK).await;
        let tokens = r.as_ref().ok().and_then(|v| v.get("n_saved").or_else(|| v.get("n_restored"))).and_then(Value::as_u64).unwrap_or(0);
        crate::logs::line(&format!(
            "[cache] {action} {} slot ({file}): {} in {} ms",
            crate::logs::job(Some(slot as u64)),
            if r.is_ok() { format!("{tokens} tokens") } else { "failed".into() },
            started.elapsed().as_millis()
        ));
        r.map(|_| tokens)
    }

    /// Embeds a batch of already prefixed texts. Vectors come back L2 normalized.
    pub async fn embed(http: &reqwest::Client, s: &Server, input: &[String]) -> Result<Vec<Vec<f32>>, String> {
        if s.is_offline() {
            return Err(super::engine::OFFLINE.into());
        }
        let started = std::time::Instant::now();
        let r = post(http, s, s.url("/v1/embeddings"), &json!({ "input": input }), QUICK).await;
        let chars: usize = input.iter().map(String::len).sum();
        crate::logs::line(&format!(
            "[embed] {} text(s), {chars} characters: {} in {} ms",
            input.len(),
            if r.is_ok() { "done" } else { "failed" },
            started.elapsed().as_millis()
        ));
        let v = r?;
        let data = v.get("data").and_then(Value::as_array).ok_or("no embeddings returned")?;
        if data.len() != input.len() {
            return Err("incomplete embedding batch".into());
        }
        let mut out = vec![Vec::new(); input.len()];
        for d in data {
            let i = d.get("index").and_then(Value::as_u64).ok_or("missing embedding index")? as usize;
            if i >= out.len() || !out[i].is_empty() {
                return Err("invalid embedding index".into());
            }
            let e: Vec<f32> = d
                .get("embedding")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|x| x.as_f64().unwrap_or(f64::NAN) as f32).collect())
                .unwrap_or_default();
            out[i] = e;
        }
        Ok(out)
    }
}

pub(crate) mod queue {
    //! One GPU, many jobs. Every model call says how urgent it is, and this decides who runs:
    //!
    //! - TURN: the player is waiting (interpreter, narrator, Author, a place built on arrival). Runs at
    //!   once, and the moment the player hits Send, anything in the background gets out of the way.
    //! - PREP: the next turn needs it (tracker, story setup, narrator prewarm). Runs at once and is
    //!   never interrupted; the next turn waits for it rather than racing it.
    //! - IDLE (Director, then the Archivist, then places built ahead, then offscreen lives, then
    //!   warming caches): only while nothing more urgent is running or waiting, one at a time, most
    //!   urgent first. If something more urgent shows up mid-generation, the call is dropped
    //!   (llama-server stops when the request goes away) and started again once the GPU is free. Its
    //!   slot keeps the cached prompt, so starting over only costs the tokens it had written. That
    //!   cost is why long idle jobs are cut into stages (a place is three calls, see
    //!   Ai::build_place): a dropped call loses one stage, never the whole job. Measured on the
    //!   2026-11-08 playtest, whole-place calls were dropped twice a turn and took up to 12 minutes
    //!   to land, so most arrivals built their place while the player waited.
    //!
    //! Nothing here knows what the jobs are; they just wrap their requests in `run` or hold a lane
    //! open with `hold` for a stretch of work.
    //!
    //! **When something else needs the GPU** (a game, another model), every answer comes back slow.
    //! Each local answer's writing speed is noted (`Pause::note`, from ai.rs) against what's usual
    //! for its kind: the narrator, a job alone, or two side by side. Two answers in a row under 40% of
    //! usual pause the background work for ten minutes: it waits, and what's running is dropped to
    //! start over later, so the other program gets the GPU and nothing piles up. The player's own
    //! turns still run. A turn back at 70% of usual ends the pause early; otherwise the background
    //! tries again when it's up, and pauses again if it's still slow. Slow answers never become the
    //! usual, so a long game can't wear the measure down. If WUPI starts while the GPU is already
    //! busy, slow is all it knows and it never pauses: the guard only ever holds work back.

    use std::collections::{BTreeSet, HashMap, VecDeque};
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use tokio::sync::watch;

    pub const TURN: u8 = 0;
    pub const PREP: u8 = 1;
    pub const DIRECTOR: u8 = 2;
    /// The Archivist: a few tokens most turns, and the narrator's threads go stale without it, so it
    /// never waits behind a queue of places being built.
    pub const THREADS: u8 = 3;
    /// Places built ahead of the player, a stage at a time.
    pub const PREFETCH: u8 = 4;
    /// Offscreen lives and the wider world: worth doing, never worth holding a place up for.
    pub const LIVES: u8 = 5;
    pub const WARM: u8 = 6;

    /// Idle work gets out of the way; urgent work doesn't.
    fn yields(prio: u8) -> bool {
        prio >= DIRECTOR
    }

    /// Background work nobody is watching for. The Director isn't one of them: the player may be
    /// looking at its shimmer, so it runs alone.
    fn background(prio: u8) -> bool {
        prio >= THREADS
    }

    /// How many background jobs may write at once. Measured on the dev machine (2026-11-14, Fenrir
    /// on a 12 GB card): one job alone writes about 42 tokens a second, two side by side 29 and 28
    /// each, a third more work in the same idle time. Each has its own slot, so they never share a
    /// cache. Anything the player waits on still gets the GPU to itself.
    const LANES: usize = 2;

    /// Under this share of the usual speed, an answer is slow...
    const SLOW_SHARE: f64 = 0.4;
    /// ...and this many slow ones in a row pause the background...
    const STRIKES: u32 = 2;
    /// ...for this long.
    const PAUSE: Duration = Duration::from_secs(10 * 60);
    /// A turn at this share of the usual speed ends a pause early.
    const RECOVERED_SHARE: f64 = 0.7;
    /// Only answers at this share or better count toward the usual speed.
    const USUAL_SHARE: f64 = 0.6;
    /// Speeds remembered for each kind of answer, and how many make a usual speed.
    const KEEP: usize = 12;
    const MIN_SAMPLES: usize = 4;
    /// A shorter answer's speed says little.
    const MIN_TOKENS: u64 = 24;

    /// What kind of answer a speed came from: each has its own usual.
    #[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
    enum Kind {
        Narrator,
        Alone,
        Paired,
    }

    /// What noting a speed did to the pause.
    #[derive(Debug, PartialEq)]
    enum Change {
        None,
        Paused { speed: f64, usual: f64 },
        Resumed,
    }

    #[derive(Default)]
    struct Speeds {
        usual: HashMap<Kind, VecDeque<f64>>,
        strikes: u32,
        until: Option<Instant>,
    }

    impl Speeds {
        fn usual(&self, kind: Kind) -> Option<f64> {
            let v = self.usual.get(&kind).filter(|v| v.len() >= MIN_SAMPLES)?;
            let mut s: Vec<f64> = v.iter().copied().collect();
            s.sort_by(f64::total_cmp);
            Some(s[s.len() / 2])
        }

        /// Ends a pause that has run its time.
        fn expire(&mut self, now: Instant) -> bool {
            if self.until.is_some_and(|u| now >= u) {
                self.until = None;
                self.strikes = 0;
                return true;
            }
            false
        }

        fn note(&mut self, kind: Kind, speed: f64, now: Instant) -> Change {
            let expired = self.expire(now);
            let Some(usual) = self.usual(kind) else {
                let v = self.usual.entry(kind).or_default();
                v.push_back(speed);
                return if expired { Change::Resumed } else { Change::None };
            };
            if speed < usual * SLOW_SHARE {
                self.strikes += 1;
                if self.strikes >= STRIKES && self.until.is_none() {
                    self.until = Some(now + PAUSE);
                    return Change::Paused { speed, usual };
                }
                return if expired { Change::Resumed } else { Change::None };
            }
            self.strikes = 0;
            if speed >= usual * USUAL_SHARE {
                let v = self.usual.entry(kind).or_default();
                v.push_back(speed);
                while v.len() > KEEP {
                    v.pop_front();
                }
            }
            if self.until.is_some() && speed >= usual * RECOVERED_SHARE {
                self.until = None;
                return Change::Resumed;
            }
            if expired { Change::Resumed } else { Change::None }
        }
    }

    /// Whether background work is paused because the GPU is busy with something else.
    pub struct Pause {
        speeds: Mutex<Speeds>,
        /// Background jobs running now, to tell which kind of answer a speed came from.
        background: AtomicUsize,
        /// Bumped when a pause starts or ends, so waiting jobs look again.
        wake: watch::Sender<u64>,
    }

    impl Default for Pause {
        fn default() -> Self {
            Pause { speeds: Mutex::new(Speeds::default()), background: AtomicUsize::new(0), wake: watch::channel(0).0 }
        }
    }

    static GLOBAL: OnceLock<Arc<Pause>> = OnceLock::new();

    /// The one every engine shares.
    pub fn global() -> Arc<Pause> {
        GLOBAL.get_or_init(|| Arc::new(Pause::default())).clone()
    }

    impl Pause {
        fn bump(&self) {
            self.wake.send_modify(|t| *t = t.wrapping_add(1));
        }

        /// When the pause ends, if background work is paused now.
        fn until(&self) -> Option<Instant> {
            let mut s = self.speeds.lock().unwrap_or_else(|e| e.into_inner());
            if s.expire(Instant::now()) {
                drop(s);
                crate::logs::line("[gpu] background work picks up again");
                self.bump();
                return None;
            }
            s.until
        }

        /// A local answer finished: `slot` it was written in, how many tokens and how fast.
        pub fn note(&self, slot: u64, tokens: u64, speed: f64) {
            // The Performer's answers are written side by side, as many as there are people: slow
            // because they share, not because something else has the GPU.
            if tokens < MIN_TOKENS || !speed.is_finite() || speed <= 0.0 || super::engine::PERFORMERS.iter().any(|s| *s as u64 == slot) {
                return;
            }
            let kind = if slot == super::engine::SLOT_NARRATOR as u64 {
                Kind::Narrator
            } else if self.background.load(Ordering::SeqCst) >= 2 {
                Kind::Paired
            } else {
                Kind::Alone
            };
            let change = self.speeds.lock().unwrap_or_else(|e| e.into_inner()).note(kind, speed, Instant::now());
            match change {
                Change::None => return,
                Change::Paused { speed, usual } => crate::logs::line(&format!(
                    "[gpu] background work paused for {} minutes: the GPU seems busy with something else ({speed:.1} tokens/s against a usual {usual:.1})",
                    PAUSE.as_secs() / 60
                )),
                Change::Resumed => crate::logs::line("[gpu] background work picks up again"),
            }
            self.bump();
        }
    }

    /// Waits until `until`, or forever when there's nothing to wait for.
    async fn sleep_until(until: Option<Instant>) {
        match until {
            Some(u) => tokio::time::sleep_until(tokio::time::Instant::from_std(u)).await,
            None => std::future::pending::<()>().await,
        }
    }

    #[derive(Default)]
    struct Inner {
        next: u64,
        /// Running, by id.
        active: HashMap<u64, u8>,
        /// Waiting for their turn: (priority, id), so the set is in the order they should run.
        waiting: BTreeSet<(u8, u64)>,
    }

    pub struct Gpu {
        inner: Mutex<Inner>,
        /// Bumped on every change, so waiters re-check.
        tick: watch::Sender<u64>,
        /// Background work holds back while the GPU is busy with something else.
        pause: Arc<Pause>,
    }

    /// Keeps a job registered as running until it's dropped, however its future ends.
    pub struct Hold<'a> {
        gpu: &'a Gpu,
        id: u64,
    }

    impl Drop for Hold<'_> {
        fn drop(&mut self) {
            self.gpu.change(|i| {
                i.active.remove(&self.id);
            });
        }
    }

    impl Default for Gpu {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Gpu {
        pub fn new() -> Self {
            Self::with_pause(global())
        }

        fn with_pause(pause: Arc<Pause>) -> Self {
            Gpu { inner: Mutex::new(Inner::default()), tick: watch::channel(0).0, pause }
        }

        fn change(&self, f: impl FnOnce(&mut Inner)) {
            {
                let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                f(&mut i);
                self.pause.background.store(i.active.values().filter(|p| background(**p)).count(), Ordering::SeqCst);
            }
            self.tick.send_modify(|t| *t = t.wrapping_add(1));
        }

        /// When background work may go again, while the GPU is busy with something else.
        fn paused_until(&self, prio: u8) -> Option<Instant> {
            if background(prio) { self.pause.until() } else { None }
        }

        fn id(&self) -> u64 {
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            i.next += 1;
            i.next
        }

        /// May this waiting job start?
        fn free_for(&self, prio: u8, id: u64) -> bool {
            if !yields(prio) {
                return true;
            }
            if self.paused_until(prio).is_some() {
                return false;
            }
            let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            // Nothing more urgent (or the same, but earlier) is waiting.
            let first_in_line = !i.waiting.iter().any(|&(p, other)| (p, other) < (prio, id));
            if background(prio) {
                // Nothing the player waits on is running, and a lane is free.
                let urgent = i.active.iter().any(|(other, p)| *other != id && !background(*p));
                let running = i.active.iter().filter(|(other, p)| **other != id && background(**p)).count();
                return first_in_line && !urgent && running < LANES;
            }
            // Nothing as urgent or more is running.
            first_in_line && !i.active.iter().any(|(other, p)| *other != id && *p <= prio)
        }

        /// Should this running job get out of the way?
        fn outranked(&self, prio: u8, id: u64) -> bool {
            if !yields(prio) {
                return false;
            }
            // The GPU is busy with something else: background work gets out of its way too.
            if self.paused_until(prio).is_some() {
                return true;
            }
            let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if background(prio) {
                // Background jobs share the lanes and never push each other out: a place half
                // written isn't dropped for the Archivist, which takes the other lane or waits a few
                // seconds. Only work the player waits on clears them.
                return i.active.iter().any(|(other, p)| *other != id && !background(*p)) || i.waiting.iter().any(|&(p, _)| !background(p));
            }
            i.active.iter().any(|(other, p)| *other != id && *p < prio) || i.waiting.iter().any(|&(p, _)| p < prio)
        }

        /// Registers urgent work (TURN or PREP) for as long as the guard lives. Idle work yields the
        /// moment this is called.
        pub fn hold(&self, prio: u8) -> Hold<'_> {
            let id = self.id();
            self.change(|i| {
                i.active.insert(id, prio);
            });
            Hold { gpu: self, id }
        }

        /// Waits until a job of this priority may start, then registers it as running.
        async fn admit(&self, prio: u8, id: u64) -> Hold<'_> {
            let mut rx = self.tick.subscribe();
            self.change(|i| {
                i.waiting.insert((prio, id));
            });
            // If the waiting job is dropped while waiting, take it off the list.
            struct Leave<'a>(&'a Gpu, u8, u64, bool);
            impl Drop for Leave<'_> {
                fn drop(&mut self) {
                    if !self.3 {
                        let (p, id) = (self.1, self.2);
                        self.0.change(|i| {
                            i.waiting.remove(&(p, id));
                        });
                    }
                }
            }
            let mut leave = Leave(self, prio, id, false);
            let mut wake = self.pause.wake.subscribe();
            loop {
                if self.free_for(prio, id) {
                    break;
                }
                tokio::select! {
                    r = rx.changed() => if r.is_err() { break },
                    _ = wake.changed() => {}
                    _ = sleep_until(self.paused_until(prio)) => {}
                }
            }
            leave.3 = true;
            drop(leave);
            self.change(|i| {
                i.waiting.remove(&(prio, id));
                i.active.insert(id, prio);
            });
            Hold { gpu: self, id }
        }

        /// Resolves once this running job has been outranked.
        async fn outranked_wait(&self, prio: u8, id: u64) {
            let mut rx = self.tick.subscribe();
            let mut wake = self.pause.wake.subscribe();
            loop {
                if self.outranked(prio, id) {
                    return;
                }
                tokio::select! {
                    r = rx.changed() => if r.is_err() { std::future::pending::<()>().await },
                    _ = wake.changed() => {}
                }
            }
        }

        /// Runs one model call at this priority. Idle calls wait their turn, and if something more
        /// urgent arrives while they run, the call is dropped and made again once it's their turn.
        pub async fn run<T, F, Fut>(&self, prio: u8, label: &str, mut call: F) -> Result<T, String>
        where
            F: FnMut() -> Fut,
            Fut: Future<Output = Result<T, String>>,
        {
            let id = self.id();
            loop {
                let hold = self.admit(prio, id).await;
                if !yields(prio) {
                    let r = call().await;
                    drop(hold);
                    return r;
                }
                let outcome = tokio::select! {
                    r = call() => Some(r),
                    _ = self.outranked_wait(prio, id) => None,
                };
                drop(hold);
                match outcome {
                    Some(r) => return r,
                    None if self.paused_until(prio).is_some() => {
                        eprintln!("[ai] {label} paused while the GPU is busy with something else, will pick up after")
                    }
                    None => eprintln!("[ai] {label} paused for the player's turn, will pick up after"),
                }
            }
        }

        /// Runs one idle call the player's turn may take over. Waits its turn like any idle call. Once
        /// outranked it goes on for `wait`, and is dropped unless it's claimed by then; claimed, it
        /// runs to its end, since whoever claimed it is waiting for it. None when it was dropped, or
        /// claimed before it had started.
        pub(in crate::narration) async fn run_claimed<T>(
            &self,
            prio: u8,
            claim: &mut watch::Receiver<crate::narration::Claim>,
            wait: Duration,
            call: impl Future<Output = T>,
        ) -> Option<T> {
            use crate::narration::Claim;
            let id = self.id();
            let _hold = tokio::select! {
                h = self.admit(prio, id) => h,
                _ = claim.wait_for(|c| *c != Claim::Open) => return None,
            };
            tokio::pin!(call);
            let mut claim = claim.clone();
            let given_up = async {
                let decided = async { claim.wait_for(|c| *c != Claim::Open).await.is_ok_and(|c| *c == Claim::Taken) };
                tokio::pin!(decided);
                let taken = tokio::select! {
                    t = &mut decided => t,
                    _ = self.outranked_wait(prio, id) => tokio::time::timeout(wait, &mut decided).await.unwrap_or(false),
                };
                if taken {
                    std::future::pending::<()>().await
                }
            };
            tokio::select! {
                r = &mut call => Some(r),
                _ = given_up => None,
            }
        }
    }
}

// endregion

// region: Online providers and API connections

pub(crate) mod api {
    //! An online model (any OpenAI compatible chat API: OpenRouter, OpenAI, DeepSeek, Z.ai, or a
    //! custom address) taking over narration, set in Settings > Online. Tracking always stays on the
    //! local model (since 0.2.1; older settings saved with it on are read with it off).
    //!
    //! WUPI uses the local model unless an API is set up (address, key and model) and narration is
    //! switched on for it. Every call goes through ai.rs, which asks `route` first: a call the API
    //! takes is sent here, and if the API can't be reached, refuses it or answers a structured job
    //! with something that isn't JSON, the local model takes that call instead. A connection failure
    //! also benches the API for a minute, so the turns after it don't each wait on a dead connection.
    //!
    //! Chat template: the API gets chat messages, and the provider lays them out in its own model's
    //! template. The Gemma turns Rust builds for the local model are read back into messages here
    //! (`messages`), and nothing of Gemma's (markers, the empty thought block, stop strings, token
    //! bans) is sent.
    //!
    //! What a model takes differs by provider and by model, and a parameter it doesn't know can fail
    //! the whole request. So on connecting, `detect` finds out (`Caps`): OpenRouter publishes it per
    //! model; anywhere else, tiny test requests try each setting and keep the ones that weren't
    //! refused. Only settings the model takes are ever sent, and Settings grays out the rest.

    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock, RwLock};
    use std::time::{Duration, Instant};

    use futures_util::StreamExt;
    use serde::{Deserialize, Serialize};
    use serde_json::{Map, Value, json};
    use tokio::sync::oneshot;

    use super::llama::StreamEnd;

    /// How long a failed connection keeps the API benched before it's tried again.
    const BENCH: Duration = Duration::from_secs(60);
    /// Room for a thinking model's thoughts on top of the job's own budget.
    const THINKING_ROOM: u64 = 4096;
    const WHOLE: Duration = Duration::from_secs(300);
    const FIRST: Duration = Duration::from_secs(300);
    const QUIET: Duration = Duration::from_secs(90);
    /// What a test request may write: enough for a model that always thinks to get to an answer.
    const PROBE_TOKENS: u64 = 256;

    /// The sampler settings Settings offers, by their API name.
    pub const SAMPLERS: [&str; 7] = ["temperature", "top_p", "top_k", "min_p", "repetition_penalty", "frequency_penalty", "presence_penalty"];
    /// Thinking levels a model can take, as providers spell them, least first. Settings offers only
    /// Off, Low, Medium and High (`thinking_level` turns those into one of these).
    pub const LEVELS: [&str; 6] = ["off", "minimal", "low", "medium", "high", "max"];

    /// The level sent for the one picked in Settings, from those the model takes (`offered`): Low
    /// is the least it takes above off (minimal, where that's the lowest), High the most (max, where
    /// it has one), Medium medium. A pick the model can't do, or a setting older versions saved
    /// (Default), falls back to Off, or to Low when thinking can't be turned off. "default" (send
    /// nothing, the model's own default) only when it takes no level at all. Mirrors
    /// resolveThinking in src/lib/app/api.ts.
    pub fn thinking_level(chosen: &str, offered: &[String]) -> String {
        let has = |l: &str| offered.iter().any(|x| x == l);
        let efforts: Vec<&str> = LEVELS[1..].iter().copied().filter(|l| has(l)).collect();
        let pick = match chosen {
            "off" => has("off").then_some("off"),
            "low" | "minimal" => efforts.first().copied(),
            "medium" => has("medium").then_some("medium"),
            "high" | "max" => efforts.last().copied(),
            _ => None,
        };
        pick.or_else(|| if has("off") { Some("off") } else { efforts.first().copied() }).unwrap_or("default").to_string()
    }

    /// One online storyteller the player has set up: a profile (Settings > Online), named so several
    /// can be kept and switched between. The one in use is `config()`; `narration` on means a profile
    /// is in use, off means none is and the local model tells the story.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct ApiConfig {
        /// The profile's own id, made when it's first saved.
        pub id: String,
        /// What the player calls it. Left empty, the provider's name.
        pub name: String,
        /// claude, custom, deepseek, gemini, nanogpt, openai, openrouter or zai.
        pub provider: String,
        pub base_url: String,
        pub key: String,
        pub model: String,
        pub narration: bool,
        pub tracking: bool,
        /// Always on since 0.2.3 (the switch was too confusing); kept so older settings read. A turn
        /// the online storyteller never answers isn't written: the player is asked whether the local
        /// model takes over (`notify`, ApiNotice). One it broke off partway, the local model finishes.
        pub local_backup: bool,
        /// off, low, medium or high (see `thinking_level`). Older versions also saved default,
        /// minimal and max.
        pub thinking: String,
        /// Narration's sampler. Tracking keeps its own near greedy settings.
        pub temperature: f64,
        pub top_p: f64,
        pub top_k: u32,
        pub min_p: f64,
        pub repetition_penalty: f64,
        pub frequency_penalty: f64,
        pub presence_penalty: f64,
    }

    impl Default for ApiConfig {
        /// The local narrator's own settings (ai.rs), so switching to an API changes as little
        /// as it can.
        fn default() -> Self {
            ApiConfig {
                id: String::new(),
                name: String::new(),
                provider: "openrouter".into(),
                base_url: "https://openrouter.ai/api/v1".into(),
                key: String::new(),
                model: String::new(),
                narration: true,
                tracking: false,
                local_backup: true,
                thinking: "off".into(),
                temperature: 1.0,
                top_p: 1.0,
                top_k: 64,
                min_p: 0.1,
                repetition_penalty: 1.0,
                frequency_penalty: 0.0,
                presence_penalty: 0.0,
            }
        }
    }

    impl ApiConfig {
        /// Address, key and model are all there.
        pub fn ready(&self) -> bool {
            !self.base_url.trim().is_empty() && !self.key.trim().is_empty() && !self.model.trim().is_empty()
        }

        fn url(&self, path: &str) -> String {
            format!("{}/{path}", self.base_url.trim().trim_end_matches('/'))
        }

        /// What `Caps` were found for: a different address or model is a different model.
        fn target(&self) -> String {
            format!("{}|{}", self.base_url.trim().trim_end_matches('/'), self.model.trim())
        }
    }

    /// What the connected model takes, found by `detect`.
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Caps {
        /// The address and model these are for.
        pub target: String,
        /// Sampler settings it takes, from SAMPLERS, plus "seed" (and "reasoning" on OpenRouter).
        pub params: Vec<String>,
        /// Thinking levels it takes, from LEVELS. Empty: only Default.
        pub thinking: Vec<String>,
        /// How it does structured answers: schema (`json_schema`), object (plain JSON mode) or none.
        pub json: String,
        /// The name it wants the answer's length under: max_tokens or max_completion_tokens.
        pub max_key: String,
    }

    impl Caps {
        fn takes(&self, p: &str) -> bool {
            self.params.iter().any(|x| x == p)
        }
    }

    #[derive(Clone, Debug, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ApiStatus {
        /// off, checking, connected or failed.
        pub state: String,
        pub error: Option<String>,
        /// What the connected model takes, once known.
        pub caps: Option<Caps>,
    }

    #[derive(Default, Serialize, Deserialize)]
    #[serde(default)]
    struct Saved {
        config: ApiConfig,
        caps: Option<Caps>,
        /// Every profile kept, the one in use among them.
        profiles: Vec<ApiConfig>,
    }

    /// The provider's own name, for a profile left unnamed.
    pub fn provider_name(p: &str) -> &'static str {
        match p {
            "claude" => "Claude",
            "deepseek" => "DeepSeek",
            "gemini" => "Gemini",
            "nanogpt" => "NanoGPT",
            "openai" => "OpenAI",
            "openrouter" => "OpenRouter",
            "zai" => "Z.ai",
            _ => "Custom",
        }
    }

    /// A fresh profile id.
    fn new_id() -> String {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        format!("p{t:x}")
    }

    /// Gives a profile an id and a name when it has none: the provider's name, numbered past any
    /// other profile already called that.
    fn fill_profile(c: &mut ApiConfig, others: &[ApiConfig]) {
        if c.id.trim().is_empty() {
            c.id = new_id();
        }
        if c.name.trim().is_empty() {
            let base = provider_name(&c.provider);
            let taken = |n: &str| others.iter().any(|o| o.id != c.id && o.name.trim().eq_ignore_ascii_case(n));
            let mut name = base.to_string();
            let mut i = 2;
            while taken(&name) {
                name = format!("{base} {i}");
                i += 1;
            }
            c.name = name;
        }
        c.name = c.name.trim().chars().take(60).collect();
    }

    struct Api {
        file: PathBuf,
        profiles: RwLock<Vec<ApiConfig>>,
        config: RwLock<ApiConfig>,
        caps: RwLock<Option<Caps>>,
        status: Mutex<(String, Option<String>)>,
        benched: Mutex<Option<Instant>>,
        http: reqwest::Client,
    }

    static API: OnceLock<Api> = OnceLock::new();

    /// Loads the saved settings and checks the connection in the background.
    pub fn init(data: &Path) {
        let file = data.join("Settings").join("api.json");
        let mut saved: Saved = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        // Since 0.2.1 tracking always stays on the local model; older settings may still hand it over.
        saved.config.tracking = false;
        saved.config.local_backup = true;
        // Settings from before profiles: the one set up becomes the first profile.
        let had = saved.config.ready() || !saved.config.key.trim().is_empty();
        if saved.profiles.is_empty() && had {
            let others = saved.profiles.clone();
            fill_profile(&mut saved.config, &others);
            saved.profiles.push(saved.config.clone());
        }
        for p in &mut saved.profiles {
            p.tracking = false;
            p.local_backup = true;
        }
        // A dead address fails in seconds, so the local model takes over without a long wait.
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_default();
        let loaded = API.set(Api {
            file,
            profiles: RwLock::new(saved.profiles),
            config: RwLock::new(saved.config),
            caps: RwLock::new(saved.caps),
            status: Mutex::new(("off".into(), None)),
            benched: Mutex::new(None),
            http,
        });
        // Only on the first load: an engine restart (ai_reload) asks for its own check.
        if loaded.is_ok() {
            recheck(false);
        }
    }

    fn api() -> Option<&'static Api> {
        API.get()
    }

    pub fn config() -> ApiConfig {
        api().and_then(|a| a.config.read().ok().map(|c| c.clone())).unwrap_or_default()
    }

    /// The caps found for the model set now, if they're known.
    fn caps() -> Option<Caps> {
        let target = config().target();
        api().and_then(|a| a.caps.read().ok().and_then(|c| c.clone())).filter(|c| c.target == target)
    }

    fn save() {
        let Some(a) = api() else { return };
        let saved = Saved { config: config(), caps: a.caps.read().ok().and_then(|c| c.clone()), profiles: profiles() };
        if let Ok(t) = serde_json::to_string_pretty(&saved) {
            // Whole or not at all: a crash halfway through mustn't lose the key and settings.
            if let Err(e) = crate::npc::story::write_atomic(&a.file, &t) {
                crate::logs::line(&format!("[api] couldn't save the API settings: {e}"));
            }
        }
    }

    /// Every profile kept.
    pub fn profiles() -> Vec<ApiConfig> {
        api().and_then(|a| a.profiles.read().ok().map(|p| p.clone())).unwrap_or_default()
    }

    /// The profile in use, if one is (its narration on and it's still kept).
    pub fn active_profile() -> Option<String> {
        let c = config();
        (c.narration && profiles().iter().any(|p| p.id == c.id)).then_some(c.id)
    }

    /// Puts a profile to use, or none (`None`: the local model tells the story). The settings of the
    /// one left stay in its profile.
    pub fn use_profile(id: Option<&str>) -> Result<(), String> {
        match id {
            Some(id) => {
                let mut p = profiles().into_iter().find(|p| p.id == id).ok_or("there's no such profile")?;
                p.narration = true;
                crate::logs::line(&format!("[api] using the profile \"{}\"", p.name));
                set_config(p).map(|_| ())
            }
            None => {
                let mut c = config();
                c.narration = false;
                crate::logs::line("[api] no profile in use: the local model tells the story");
                // Its profile, if it has one, keeps its own settings untouched.
                set_config_only(c)
            }
        }
    }

    /// Deletes a profile. The one in use goes out of use first, and its key with it.
    pub fn delete_profile(id: &str) -> Result<(), String> {
        let a = api().ok_or("the API settings aren't loaded")?;
        let name = profiles().into_iter().find(|p| p.id == id).map(|p| p.name).unwrap_or_default();
        if let Ok(mut list) = a.profiles.write() {
            list.retain(|p| p.id != id);
        }
        crate::logs::line(&format!("[api] deleted the profile \"{name}\""));
        if config().id == id {
            // Out of use, and nothing of it kept: not even as the settings last in use.
            let mut blank = ApiConfig { narration: false, ..ApiConfig::default() };
            blank.id.clear();
            set_config_only(blank)
        } else {
            save();
            Ok(())
        }
    }

    /// Saves the profile being set up or edited and puts it in use (`narration` says whether it's in
    /// use). One with no id yet is a new profile. Returns it as saved, with its id and name.
    pub fn set_config(mut c: ApiConfig) -> Result<ApiConfig, String> {
        let a = api().ok_or("the API settings aren't loaded")?;
        let others = profiles();
        fill_profile(&mut c, &others);
        c.tracking = false;
        c.local_backup = true;
        if let Ok(mut list) = a.profiles.write() {
            match list.iter_mut().find(|p| p.id == c.id) {
                Some(p) => *p = c.clone(),
                None => list.push(c.clone()),
            }
        }
        set_config_only(c.clone())?;
        Ok(c)
    }

    /// Makes `c` the settings in use, without touching the profiles.
    fn set_config_only(mut c: ApiConfig) -> Result<(), String> {
        let a = api().ok_or("the API settings aren't loaded")?;
        // The local model always does the tracking: the online model only ever narrates.
        c.tracking = false;
        c.local_backup = true;
        let before = config();
        // A new address, key or model is a new connection; a new setting is just a setting.
        let reconnect = before.target() != c.target()
            || before.key != c.key
            || before.provider != c.provider
            || (before.narration || before.tracking) != (c.narration || c.tracking);
        // Never the key itself: session logs get sent around.
        let on = |b: bool| if b { "on" } else { "off" };
        crate::logs::line(&format!(
            "[api] settings: profile \"{}\", {} at {}, model {}, key {}, narration {}, local backup {}, tracking {}, thinking {}, sampler t {} top_p {} top_k {} min_p {} rep {} freq {} pres {}",
            c.name,
            c.provider,
            c.base_url.trim(),
            if c.model.trim().is_empty() { "not set" } else { c.model.trim() },
            if c.key.trim().is_empty() { "not set" } else { "set" },
            on(c.narration),
            on(c.local_backup),
            on(c.tracking),
            c.thinking,
            c.temperature,
            c.top_p,
            c.top_k,
            c.min_p,
            c.repetition_penalty,
            c.frequency_penalty,
            c.presence_penalty
        ));
        if let Ok(mut cur) = a.config.write() {
            *cur = c;
        }
        save();
        if reconnect {
            if let Ok(mut b) = a.benched.lock() {
                *b = None;
            }
            // Settings shows how it went: no popup while a key is being typed in.
            check(false, false);
        }
        Ok(())
    }

    pub fn status() -> ApiStatus {
        let (state, error) = api().and_then(|a| a.status.lock().ok().map(|s| s.clone())).unwrap_or(("off".into(), None));
        ApiStatus { state, error, caps: caps() }
    }

    fn set_status(state: &str, error: Option<String>) {
        // A call that was still out when the player switched to the local model ends after it: how it
        // went says nothing about now.
        if state != "off" && switched_off() {
            return;
        }
        if let Some(a) = api()
            && let Ok(mut s) = a.status.lock()
        {
            *s = (state.into(), error);
        }
    }

    fn bench(why: &str) {
        if switched_off() {
            return;
        }
        if let Some(a) = api()
            && let Ok(mut b) = a.benched.lock()
        {
            *b = Some(Instant::now() + BENCH);
        }
        set_status("failed", Some(why.to_string()));
        crate::logs::line(&format!("[api] can't use the API for the next {}s: {why}", BENCH.as_secs()));
    }

    fn benched() -> bool {
        api().and_then(|a| a.benched.lock().ok().map(|b| b.is_some_and(|t| Instant::now() < t))).unwrap_or(false)
    }

    /// Checks the connection in the background, finding out what the model takes when that isn't
    /// known yet for this address and model, or when `fresh` (the reconnect button). A failure pops
    /// up a notice (at launch, or when the engine starts again).
    pub fn recheck(fresh: bool) {
        check(fresh, true);
    }

    /// `recheck` from Settings > Online, whose status line already shows how it went.
    pub fn recheck_in_settings(fresh: bool) {
        check(fresh, false);
    }

    /// Whether a check started for `was` is still about the connection in use: the same address,
    /// model and key, and still switched on (Online Only counts as on).
    fn same_connection(was: &ApiConfig, now: &ApiConfig) -> bool {
        now.target() == was.target() && now.key == was.key && (now.narration || now.tracking || online_only())
    }

    fn check(fresh: bool, tell: bool) {
        let c = config();
        if !c.ready() || !(c.narration || c.tracking || online_only()) {
            set_status("off", None);
            return;
        }
        set_status("checking", None);
        let known = caps().filter(|_| !fresh);
        tauri::async_runtime::spawn(async move {
            // Up to TRIES times while it fails in a way trying again can fix. Settings changed
            // meanwhile start their own check, so this one stops.
            let mut r = Err(String::new());
            for n in 1..=TRIES {
                if n > 1 {
                    tokio::time::sleep(backoff(n)).await;
                }
                let now = config();
                if !same_connection(&c, &now) {
                    return;
                }
                r = match &known {
                    Some(k) => probe(&c, k, Map::new()).await.map(|_| k.clone()).map_err(Miss::text),
                    None => detect(&c).await,
                };
                match &r {
                    Err(e) if retryable(e) && n < TRIES => crate::logs::line(&format!("[api] connecting, try {n} of {TRIES} failed: {e}")),
                    _ => break,
                }
            }
            // Switched off or changed while the last try was under way: its answer is about a
            // connection that isn't in use, so it mustn't light the status or pop up a notice.
            if !same_connection(&c, &config()) {
                return;
            }
            match r {
                Ok(k) => {
                    crate::logs::line(&format!(
                        "[api] connected to {} ({}). Sampler: {}. Thinking: {}. JSON: {}. Length as {}.",
                        c.model,
                        c.base_url,
                        if k.params.is_empty() { "none".into() } else { k.params.join(", ") },
                        if k.thinking.is_empty() { "default only".into() } else { k.thinking.join(", ") },
                        k.json,
                        k.max_key
                    ));
                    if let Some(a) = api()
                        && let Ok(mut cur) = a.caps.write()
                    {
                        *cur = Some(k);
                    }
                    save();
                    set_status("connected", None);
                }
                Err(e) => {
                    bench(&e);
                    // Narration was meant to go online and can't: say so now, not only in Settings.
                    if tell && c.narration && !online_only() {
                        notify("connect", &e, true);
                    }
                }
            }
        });
    }

    /* Telling the player */

    /// Something the player should know about the online storyteller, shown as a popup
    /// (src/components/shell/ApiNotice.tsx): it couldn't connect, or a turn meant for it didn't
    /// reach it.
    #[derive(Clone, Debug, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct Notice {
        /// Counts up, so the page knows a notice it hasn't shown.
        pub seq: u64,
        /// connect (the connection check failed) or turn (narration went elsewhere, or nowhere).
        pub kind: String,
        /// What went wrong, in plain words.
        pub reason: String,
        /// What the provider said, for the curious.
        pub detail: String,
        /// The local model wrote (or will write) the turn instead; false: nothing was written.
        pub local: bool,
    }

    static NOTICE: Mutex<Option<Notice>> = Mutex::new(None);
    static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

    /// The app, so notices reach the page the moment they happen (lib.rs, at launch).
    pub fn set_app(app: tauri::AppHandle) {
        let _ = APP.set(app);
    }

    /// The newest notice, for a page that opened after it was sent.
    pub fn last_notice() -> Option<Notice> {
        NOTICE.lock().ok().and_then(|n| n.clone())
    }

    pub fn notify(kind: &str, error: &str, local: bool) {
        use tauri::Emitter;
        let Ok(mut slot) = NOTICE.lock() else { return };
        let seq = slot.as_ref().map(|n| n.seq + 1).unwrap_or(1);
        let n = Notice { seq, kind: kind.into(), reason: plain(error), detail: error.chars().take(300).collect(), local };
        crate::logs::line(&format!(
            "[api] told the player: {} ({})",
            n.reason,
            if local { "the local model writes instead" } else { "nothing written, asked whether the local model takes over" }
        ));
        *slot = Some(n.clone());
        drop(slot);
        if let Some(app) = APP.get() {
            let _ = app.emit("api-notice", n);
        }
    }

    /// How many times a turn, or the connection check, asks the online storyteller before giving up.
    pub const TRIES: u32 = 10;

    /// Whether trying again can help: a refused key, no credits, a model the provider doesn't have
    /// or one this key may not use fail the same way every time.
    pub fn retryable(e: &str) -> bool {
        let p = plain(e);
        !(p.contains("API key") || p.contains("out of credits") || p.contains("won't let") || p.contains("doesn't have that model"))
    }

    /// The wait before try `n` (from 2): half a second more each time, at most four.
    pub fn backoff(n: u32) -> Duration {
        Duration::from_millis((500 * (n.saturating_sub(1)) as u64).min(4000))
    }

    /// What an API error means, in a sentence the player can act on.
    pub fn plain(e: &str) -> String {
        let l = e.to_lowercase();
        let code = |c: &str| l.starts_with(c);
        if code("401") || l.contains("api key") || l.contains("unauthorized") || l.contains("invalid_api_key") || l.contains("authentication") {
            "The provider turned down your API key. Check it in Settings > Online.".into()
        } else if code("402") || l.contains("credits") || l.contains("insufficient") || l.contains("quota") || l.contains("billing") {
            "Your account with the provider is out of credits.".into()
        } else if code("403") {
            "The provider won't let this key use that model.".into()
        } else if code("404")
            || l.contains("model not found")
            || l.contains("no endpoints")
            || l.contains("model_not_supported")
            || l.contains("model_not_found")
        {
            "The provider doesn't have that model. Pick another in Settings > Online.".into()
        } else if code("429") || l.contains("rate limit") {
            "The provider is limiting how often you can ask right now.".into()
        } else if l.starts_with("couldn't reach") || l.contains("dns") || l.contains("connection") {
            "Couldn't reach the provider. Check your internet connection.".into()
        } else if l.contains("too long") || l.contains("stopped responding") || l.contains("timed out") || code("408") || code("504") {
            "The provider took too long to answer.".into()
        } else if code("5") {
            "The provider is having trouble on its end.".into()
        } else if l.contains("isn't connected") || l.contains("still connecting") {
            "The online storyteller isn't connected.".into()
        } else {
            "The provider sent back an error.".into()
        }
    }

    /// Whether this call is narration the player set to go online (Online Only aside, where there's
    /// no local model to fall back on and every failure is already an error).
    pub fn wanted(body: &Value) -> bool {
        let c = config();
        c.ready() && c.narration && !online_only() && body["id_slot"].as_u64() == Some(0) && body["n_predict"].as_i64() != Some(0)
    }

    /// Whether the player switched narration to the local model (Settings > Online) since a call set
    /// out for the API: it stops asking there, and the local model takes it without a question.
    pub fn switched_off() -> bool {
        !config().narration && !online_only()
    }

    /// Why `route` passed a call over: the last connection error, or that it isn't connected yet.
    pub fn why_not() -> String {
        match status() {
            ApiStatus { state, error: Some(e), .. } if state == "failed" => e,
            ApiStatus { state, .. } if state == "checking" => "the API is still connecting".into(),
            _ => "the API isn't connected".into(),
        }
    }

    /* Finding out what the model takes */

    /// The fields that ask for a thinking level, the way this provider spells them.
    fn thinking_fields(provider: &str, level: &str) -> Map<String, Value> {
        let mut m = Map::new();
        match (provider, level) {
            (_, "default") => {}
            ("openrouter", l) => {
                m.insert("reasoning".into(), json!({ "effort": if l == "off" { "none" } else { l } }));
            }
            // Claude's OpenAI layer takes Claude's own switch, as Z.ai and DeepSeek do.
            ("zai" | "deepseek" | "claude", "off") => {
                m.insert("thinking".into(), json!({ "type": "disabled" }));
            }
            (_, l) => {
                m.insert("reasoning_effort".into(), json!(if l == "off" { "none" } else { l }));
            }
        }
        m
    }

    /// A value to try each sampler setting with: inside every provider's range, away from neutral.
    fn probe_value(p: &str) -> Value {
        match p {
            "temperature" => json!(0.7),
            "top_p" => json!(0.9),
            "top_k" => json!(40),
            "min_p" => json!(0.05),
            "repetition_penalty" => json!(1.05),
            "frequency_penalty" | "presence_penalty" => json!(0.1),
            _ => json!(1234),
        }
    }

    /// Why a test request didn't pass: refused (the model doesn't take what was tried) or broken
    /// (the connection, the key, the provider having a bad moment).
    enum Miss {
        Refused(String),
        Broken(String),
    }

    impl Miss {
        fn text(self) -> String {
            match self {
                Miss::Refused(e) | Miss::Broken(e) => e,
            }
        }
    }

    async fn probe(c: &ApiConfig, k: &Caps, extra: Map<String, Value>) -> Result<(), Miss> {
        let a = api().ok_or(Miss::Broken("not loaded".into()))?;
        let mut body = json!({
            "model": c.model.trim(),
            "messages": [{ "role": "user", "content": r#"{"json":true}"# }],
        });
        body[if k.max_key.is_empty() { "max_tokens" } else { k.max_key.as_str() }] = json!(PROBE_TOKENS);
        for (key, v) in extra {
            body[key] = v;
        }
        for attempt in 0..2 {
            let r = auth(&a.http, c, &c.url("chat/completions"), &body).timeout(Duration::from_secs(90)).send().await;
            let r = match r {
                Ok(r) => r,
                Err(e) => return Err(Miss::Broken(format!("couldn't reach {}: {e}", c.base_url))),
            };
            let status = r.status().as_u16();
            let text = r.text().await.unwrap_or_default();
            let why = format!("{status}: {}", text.chars().take(300).collect::<String>());
            match status {
                200..=299 => return Ok(()),
                // Too many at once: once more, a moment later.
                429 if attempt == 0 => tokio::time::sleep(Duration::from_secs(3)).await,
                400 | 404 | 422 => return Err(Miss::Refused(why)),
                _ => return Err(Miss::Broken(why)),
            }
        }
        Err(Miss::Broken("rate limited".into()))
    }

    /// Finds out what the model takes. The plain request has to pass, or there's no connection.
    async fn detect(c: &ApiConfig) -> Result<Caps, String> {
        crate::logs::line(&format!("[api] finding out what {} takes", c.model));
        let mut k = Caps { target: c.target(), json: "none".into(), max_key: "max_tokens".into(), ..Default::default() };
        match probe(c, &k, Map::new()).await {
            Ok(()) => {}
            // Newer reasoning models only take the answer's length as max_completion_tokens.
            Err(Miss::Refused(e)) if e.contains("max_tokens") || e.contains("max_completion_tokens") => {
                k.max_key = "max_completion_tokens".into();
                match probe(c, &k, Map::new()).await {
                    Ok(()) => {}
                    Err(Miss::Refused(e) | Miss::Broken(e)) => return Err(e),
                }
            }
            Err(Miss::Refused(e) | Miss::Broken(e)) => return Err(e),
        }
        if c.provider == "openrouter" {
            match published(c, &mut k).await {
                Ok(()) => return Ok(k),
                Err(e) => crate::logs::line(&format!("[api] OpenRouter's model list didn't say ({e}); trying each setting instead")),
            }
        }
        // Every setting on its own, three at a time.
        let mut tries: Vec<(String, Map<String, Value>)> = Vec::new();
        for p in SAMPLERS.iter().chain(["seed"].iter()) {
            let mut m = Map::new();
            m.insert((*p).into(), probe_value(p));
            tries.push((format!("param:{p}"), m));
        }
        for l in LEVELS {
            tries.push((format!("thinking:{l}"), thinking_fields(&c.provider, l)));
        }
        let mut schema = Map::new();
        schema.insert("response_format".into(), json!({ "type": "json_schema", "json_schema": { "name": "answer", "strict": false, "schema": { "type": "object", "properties": { "ok": { "type": "boolean" } }, "required": ["ok"] } } }));
        tries.push(("json:schema".into(), schema));
        let mut object = Map::new();
        object.insert("response_format".into(), json!({ "type": "json_object" }));
        tries.push(("json:object".into(), object));
        let mut passed: Vec<String> = Vec::new();
        for group in tries.chunks(3) {
            let results = futures_util::future::join_all(group.iter().map(|(name, m)| {
                let k = k.clone();
                async move { (name.clone(), probe(c, &k, m.clone()).await) }
            }))
            .await;
            for (name, r) in results {
                match r {
                    Ok(()) => passed.push(name),
                    Err(Miss::Refused(e)) => crate::logs::line(&format!("[api] {} doesn't take {name}: {e}", c.model)),
                    Err(Miss::Broken(e)) => crate::logs::line(&format!("[api] couldn't try {name} ({e}); left off")),
                }
            }
        }
        let has = |n: &str| passed.iter().any(|p| p == n);
        k.params = SAMPLERS.iter().chain(["seed"].iter()).filter(|p| has(&format!("param:{p}"))).map(|p| p.to_string()).collect();
        k.thinking = LEVELS.iter().filter(|l| has(&format!("thinking:{l}"))).map(|l| l.to_string()).collect();
        k.json = if has("json:schema") {
            "schema"
        } else if has("json:object") {
            "object"
        } else {
            "none"
        }
        .into();
        Ok(k)
    }

    /// OpenRouter lists what each model takes: `supported_parameters`, and a `reasoning` object
    /// with the efforts it accepts and whether thinking can be turned off.
    async fn published(c: &ApiConfig, k: &mut Caps) -> Result<(), String> {
        let a = api().ok_or("not loaded")?;
        let r = a.http.get(c.url("models")).bearer_auth(c.key.trim()).timeout(Duration::from_secs(60)).send().await.map_err(|e| e.to_string())?;
        let v: Value = r.json().await.map_err(|e| e.to_string())?;
        let model = v["data"]
            .as_array()
            .and_then(|list| list.iter().find(|m| m["id"].as_str() == Some(c.model.trim())))
            .ok_or("the model isn't in the list")?;
        let supported: Vec<&str> = model["supported_parameters"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        k.params = SAMPLERS.iter().chain(["seed", "reasoning"].iter()).filter(|p| supported.contains(p)).map(|p| p.to_string()).collect();
        k.json = if supported.contains(&"structured_outputs") {
            "schema"
        } else if supported.contains(&"response_format") {
            "object"
        } else {
            "none"
        }
        .into();
        let r = &model["reasoning"];
        k.thinking = if !supported.contains(&"reasoning") || r.is_null() {
            Vec::new()
        } else {
            let mut levels: Vec<String> = Vec::new();
            if r["mandatory"].as_bool() != Some(true) {
                levels.push("off".into());
            }
            match r.get("supported_efforts") {
                // Present but null: every effort is taken.
                Some(Value::Null) => levels.extend(LEVELS[1..].iter().map(|l| l.to_string())),
                Some(Value::Array(e)) => {
                    levels.extend(LEVELS[1..].iter().filter(|l| e.iter().any(|x| x.as_str() == Some(**l))).map(|l| l.to_string()))
                }
                // Left out: no effort to pick, only on or off.
                _ => {}
            }
            levels
        };
        Ok(())
    }

    /* Routing */

    /// Online Only (only from before 0.2.1): there's no local model, so every call
    /// that writes goes to the API, whatever Narration and Tracking say.
    static ONLINE_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    pub fn set_online_only(on: bool) {
        ONLINE_ONLY.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn online_only() -> bool {
        ONLINE_ONLY.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The API's settings when it should take this call: narration (the narrator slot, anything
    /// that writes) or tracking (the tracker slot), with the API set up, connected and not benched.
    /// Online Only, every call that writes, benched or not: there is no local model to take it, so
    /// a bench would only fail every call (and its retries) for a minute after one bad moment.
    pub fn route(body: &Value) -> Option<ApiConfig> {
        let c = config();
        let everything = online_only();
        ((everything || !benched()) && caps().is_some() && takes(&c, body, everything)).then_some(c)
    }

    fn takes(c: &ApiConfig, body: &Value, everything: bool) -> bool {
        let writes = body["n_predict"].as_i64() != Some(0);
        c.ready()
            && match body["id_slot"].as_u64() {
                _ if everything => writes,
                Some(0) => c.narration && writes,
                Some(2) => c.tracking && writes,
                _ => false,
            }
    }

    /// Whether narration is going to the API right now (the name guard stands down).
    pub fn narrating() -> bool {
        let c = config();
        let everything = online_only();
        c.ready() && (c.narration || everything) && (everything || !benched()) && caps().is_some()
    }

    /* Prompts into messages */

    /// Reads the Gemma turns of a prompt back into chat messages: system, user and model (as
    /// assistant), with the empty thought block and template markers taken out, neighbouring turns
    /// of the same role joined. A model turn left open at the end with nothing in it is the place
    /// the answer goes, so it's dropped; one with text is kept as the start of the answer.
    pub fn messages(prompt: &str) -> Vec<Value> {
        let mut out: Vec<(String, String)> = Vec::new();
        for piece in prompt.split("<|turn>").skip(1) {
            let (role, rest) = piece.split_once('\n').unwrap_or((piece, ""));
            let role = match role.trim() {
                "model" => "assistant",
                "system" => "system",
                _ => "user",
            };
            let body = rest.split("<turn|>").next().unwrap_or("");
            let body = body.strip_prefix("<|channel>thought\n<channel|>").unwrap_or(body);
            let body = crate::npc::compose::strip_markers(body).trim().to_string();
            if body.is_empty() {
                continue;
            }
            match out.last_mut() {
                Some((r, t)) if r == role => {
                    t.push_str("\n\n");
                    t.push_str(&body);
                }
                _ => out.push((role.to_string(), body)),
            }
        }
        out.into_iter().map(|(role, content)| json!({ "role": role, "content": content })).collect()
    }

    /// A request body as the session log shows an API call: the settings that really went to the
    /// provider (request), with the prompt and the slot kept for the log's own use. Shown the local
    /// body, the log listed DRY and a 95K-token ban the provider never got (friend's logs, Dec 2026).
    pub fn as_sent(body: &Value, stream: bool) -> Value {
        let Some(k) = caps() else { return body.clone() };
        let mut r = request(&config(), &k, body, stream);
        if let Some(o) = r.as_object_mut() {
            o.remove("messages");
        }
        for key in ["prompt", "id_slot", "n_predict"] {
            if let Some(v) = body.get(key) {
                r[key] = v.clone();
            }
        }
        r
    }

    /// Claude on OpenRouter keeps the start of a request it's asked to, and reads it back at a tenth of
    /// the price; other models there do so by themselves. A story's start is the same from turn to turn
    /// but for the player's newest message, which loses its private notes once it's answered, so what's
    /// kept ends with the reply before it (OpenRouter's own automatic way would keep that message too,
    /// and never match). Kept for an hour: it costs a little more to store than five minutes, and far
    /// less than sending the story again because the player took their time. A request with no story in it (one
    /// line of someone's) isn't asked for twice, so it isn't kept.
    fn keep_start(r: &mut Value) {
        let Some(msgs) = r["messages"].as_array_mut() else { return };
        let Some(newest) = msgs.iter().rposition(|m| m["role"] == "user") else { return };
        if newest == 0 || msgs[newest - 1]["role"] != "assistant" {
            return;
        }
        let first = (msgs[0]["role"] == "system").then_some(0);
        for i in first.into_iter().chain([newest - 1]) {
            let text = msgs[i]["content"].take();
            msgs[i]["content"] = json!([{ "type": "text", "text": text, "cache_control": { "type": "ephemeral", "ttl": "1h" } }]);
        }
        // The same provider each turn: another one doesn't have it.
        let story = crate::stable_hash(&msgs[0].to_string());
        r["session_id"] = json!(format!("wupi-{story:016x}"));
    }

    /// The chat request for a local request body, with only what the model takes.
    fn request(c: &ApiConfig, k: &Caps, body: &Value, stream: bool) -> Value {
        let narration = body["id_slot"].as_u64() == Some(0);
        let mut msgs = messages(body["prompt"].as_str().unwrap_or(""));
        let schema = body.get("json_schema").cloned();
        // Only providers without native schema support need the response shape in the message.
        if k.json != "schema"
            && let Some(s) = &schema
            && let Some(m) = msgs.iter_mut().rev().find(|m| m["role"] == "user")
        {
            m["content"] = json!(format!("{}\n\n<json_schema>{s}</json_schema>", m["content"].as_str().unwrap_or("")));
        }
        let thinking = thinking_level(&c.thinking, &k.thinking);
        let thinking = thinking.as_str();
        let room = if thinking == "off" { 0 } else { THINKING_ROOM };
        let mut r = json!({ "model": c.model.trim(), "messages": msgs, "stream": stream });
        if stream && matches!(c.provider.as_str(), "openai" | "deepseek") {
            // These only send a streamed answer's token counts (for the session log) when asked.
            r["stream_options"] = json!({ "include_usage": true });
        }
        r[if k.max_key.is_empty() { "max_tokens" } else { k.max_key.as_str() }] = json!(body["n_predict"].as_u64().unwrap_or(1024) + room);
        if k.takes("temperature") {
            let t = body["temperature"].as_f64().unwrap_or(1.0);
            // Narration: the setting, plus the little extra heat rerolls get (narrate_job, on top of
            // the local narrator's own temperature).
            let heat = (t - super::local::config().temperature).max(0.0);
            r["temperature"] = json!(if narration { (c.temperature + heat).clamp(0.0, 2.0) } else { t });
        }
        if narration {
            let values: [(&str, Value); 6] = [
                ("top_p", json!(c.top_p)),
                ("top_k", json!(c.top_k)),
                ("min_p", json!(c.min_p)),
                ("repetition_penalty", json!(c.repetition_penalty)),
                ("frequency_penalty", json!(c.frequency_penalty)),
                ("presence_penalty", json!(c.presence_penalty)),
            ];
            for (p, v) in values {
                if k.takes(p) {
                    r[p] = v;
                }
            }
        }
        if k.takes("seed")
            && let Some(s) = body.get("seed")
        {
            r["seed"] = s.clone();
        }
        if let Some(s) = schema {
            match k.json.as_str() {
                "schema" => {
                    r["response_format"] = json!({ "type": "json_schema", "json_schema": { "name": "answer", "strict": false, "schema": s } })
                }
                "object" => r["response_format"] = json!({ "type": "json_object" }),
                _ => {}
            }
        }
        for (key, v) in thinking_fields(&c.provider, thinking) {
            r[key] = v;
        }
        if c.provider == "openrouter" && k.takes("reasoning") {
            // Only the answer comes back, whatever the thinking level.
            let mut reasoning = r.get("reasoning").cloned().unwrap_or_else(|| json!({}));
            reasoning["exclude"] = json!(true);
            r["reasoning"] = reasoning;
        }
        if narration && c.provider == "openrouter" && c.model.trim().trim_start_matches('~').starts_with("anthropic/") {
            keep_start(&mut r);
        }
        r
    }

    /// One model an API offers, for Settings' model list: its id (what requests send) and the name
    /// the provider gives it, when it gives one.
    #[derive(Clone, Debug, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ModelInfo {
        pub id: String,
        pub name: String,
    }

    /// Ids that are never chat models, in providers that list everything together (OpenAI's list
    /// has its voices, image and embedding models beside the chat ones).
    const NOT_CHAT: [&str; 11] = ["embed", "whisper", "tts", "dall-e", "moderation", "transcribe", "speech", "rerank", "gpt-image", "imagen", "veo-"];

    /// The models an OpenAI compatible API lists at `/models`, read from any of the shapes providers
    /// use (`{data: [...]}`, `{models: [...]}` or a bare list). Models that say they don't write text
    /// (OpenRouter's `architecture.output_modalities`) and plainly non-chat ids are left out. Sorted by
    /// name, each id once.
    pub fn read_models(v: &Value) -> Vec<ModelInfo> {
        let list = v.get("data").or_else(|| v.get("models")).unwrap_or(v).as_array().cloned().unwrap_or_default();
        let mut out: Vec<ModelInfo> = Vec::new();
        for m in &list {
            let id = match m {
                Value::String(s) => s.clone(),
                _ => m.get("id").or_else(|| m.get("name")).and_then(Value::as_str).unwrap_or("").to_string(),
            };
            // Gemini lists "models/gemini-...", and takes the name without it.
            let id = id.trim().trim_start_matches("models/").to_string();
            if id.is_empty() || out.iter().any(|o| o.id == id) {
                continue;
            }
            let lower = id.to_lowercase();
            if NOT_CHAT.iter().any(|n| lower.contains(n)) {
                continue;
            }
            if let Some(outputs) = m.pointer("/architecture/output_modalities").and_then(Value::as_array)
                && !outputs.iter().any(|o| o.as_str() == Some("text"))
            {
                continue;
            }
            // Claude calls it display_name, the others name.
            let name = m
                .get("display_name")
                .or_else(|| m.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty() && n.trim_start_matches("models/") != id)
                .unwrap_or(&id)
                .to_string();
            out.push(ModelInfo { id, name });
        }
        out.sort_by_key(|m| m.name.to_lowercase());
        out
    }

    /// Asks an API for its models (Settings > Online's model list). The address and key are the ones
    /// being typed, not yet saved; a key isn't sent when there's none (some providers list models to
    /// anyone).
    pub async fn models(base_url: &str, key: &str, provider: &str) -> Result<Vec<ModelInfo>, String> {
        let base = base_url.trim().trim_end_matches('/');
        if !(base.starts_with("https://") || base.starts_with("http://")) {
            return Err("the address isn't a web address".into());
        }
        let http = match api() {
            Some(a) => a.http.clone(),
            None => reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?,
        };
        let mut rb = http.get(format!("{base}/models")).timeout(Duration::from_secs(30));
        if !key.trim().is_empty() {
            rb = rb.bearer_auth(key.trim());
        }
        if provider == "openrouter" {
            rb = rb.header("HTTP-Referer", "https://github.com/wupi").header("X-Title", "WUPI");
        }
        // Claude's own model list wants its key and version headers; its chat answers to the bearer key.
        if provider == "claude" {
            rb = rb.header("x-api-key", key.trim()).header("anthropic-version", "2023-06-01");
        }
        let r = rb.send().await.map_err(|e| format!("couldn't reach {base}: {e}"))?;
        let status = r.status();
        let text = r.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            crate::logs::line(&format!("[api] model list at {base}: {status}: {}", text.chars().take(300).collect::<String>()));
            return Err(match status.as_u16() {
                404 | 405 => "That address doesn't list its models.".into(),
                code => plain(&format!("{code}: {text}")),
            });
        }
        let v: Value = serde_json::from_str(&text).map_err(|_| "That address doesn't list its models.".to_string())?;
        let list = read_models(&v);
        crate::logs::line(&format!("[api] {} model{} listed at {base}", list.len(), if list.len() == 1 { "" } else { "s" }));
        if list.is_empty() {
            return Err("That address lists no chat models.".into());
        }
        Ok(list)
    }

    fn auth(http: &reqwest::Client, c: &ApiConfig, url: &str, body: &Value) -> reqwest::RequestBuilder {
        let mut rb = http.post(url).bearer_auth(c.key.trim()).json(body);
        if c.provider == "openrouter" {
            rb = rb.header("HTTP-Referer", "https://github.com/wupi").header("X-Title", "WUPI");
        }
        rb
    }

    async fn send(http: &reqwest::Client, c: &ApiConfig, body: &Value, limit: Duration) -> Result<Value, String> {
        let r =
            auth(http, c, &c.url("chat/completions"), body).timeout(limit).send().await.map_err(|e| format!("couldn't reach {}: {e}", c.base_url))?;
        let status = r.status();
        let text = r.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("{status}: {}", text.chars().take(400).collect::<String>()));
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("not a chat answer ({e}): {}", text.chars().take(200).collect::<String>()))?;
        // Some providers (OpenRouter's upstream failures among them) answer 200 with an error inside.
        if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
            return Err(format!("the API: {e}"));
        }
        Ok(v)
    }

    fn content(v: &Value) -> String {
        v.pointer("/choices/0/message/content").and_then(Value::as_str).unwrap_or("").to_string()
    }

    /// Timings in llama.cpp's shape, so the log reads the same either way.
    fn timings(usage: Option<&Value>, written_chars: usize, ms: u128) -> Value {
        let u = usage.cloned().unwrap_or(Value::Null);
        let wrote = u["completion_tokens"].as_u64().unwrap_or((written_chars / 4) as u64);
        let read = u["prompt_tokens"].as_u64().unwrap_or(0);
        let cached = u.pointer("/prompt_tokens_details/cached_tokens").and_then(Value::as_u64).unwrap_or(0);
        let secs = (ms as f64 / 1000.0).max(0.001);
        json!({ "prompt_n": read.saturating_sub(cached), "cache_n": cached, "prompt_per_second": 0.0, "predicted_n": wrote, "predicted_per_second": wrote as f64 / secs, "api": true })
    }

    fn strip_fences(t: &str) -> &str {
        let t = t.trim();
        let t = t.strip_prefix("```json").or_else(|| t.strip_prefix("```")).unwrap_or(t);
        t.strip_suffix("```").unwrap_or(t).trim()
    }

    /// The JSON object in a structured answer. Some models (or the providers serving them) put their
    /// thinking in the answer as a `<think>` block, fence the JSON, or say a few words around it.
    fn json_answer(t: &str) -> Option<String> {
        let t = match t.find("</think>") {
            Some(end) if t.trim_start().starts_with("<think>") => &t[end + "</think>".len()..],
            _ => t,
        };
        let fenced = strip_fences(t);
        if serde_json::from_str::<Value>(fenced).is_ok() {
            return Some(fenced.to_string());
        }
        let inner = t.get(t.find('{')?..=t.rfind('}')?)?;
        serde_json::from_str::<Value>(inner).is_ok().then(|| inner.to_string())
    }

    /// A request the provider turned down over `response_format`.
    fn schema_refused(e: &str) -> bool {
        let e = e.to_lowercase();
        (e.starts_with("400") || e.starts_with("422")) && (e.contains("json_schema") || e.contains("response_format"))
    }

    /// The provider stopped taking a schema it took before: plain JSON mode, or none, from now on.
    fn downgrade_json() -> Option<Caps> {
        let a = api()?;
        let mut k = caps()?;
        k.json = if k.json == "schema" { "object".into() } else { "none".into() };
        crate::logs::line(&format!("[api] the provider refused its JSON mode; using {} from now on", k.json));
        if let Ok(mut cur) = a.caps.write() {
            *cur = Some(k.clone());
        }
        save();
        Some(k)
    }

    /// One whole answer, in llama.cpp's shape ({content, timings, stop_type}). A connection
    /// failure benches the API; a structured job whose answer isn't JSON is an error but not one.
    pub async fn complete(c: &ApiConfig, body: &Value) -> Result<Value, String> {
        let a = api().ok_or("not loaded")?;
        let mut k = caps().ok_or("the API isn't connected")?;
        let started = Instant::now();
        let mut r = send(&a.http, c, &request(c, &k, body, false), WHOLE).await;
        if let Err(e) = &r
            && body.get("json_schema").is_some()
            && k.json != "none"
            && schema_refused(e)
            && let Some(d) = downgrade_json()
        {
            k = d;
            r = send(&a.http, c, &request(c, &k, body, false), WHOLE).await;
        }
        let v = r.inspect_err(|e| bench(e))?;
        set_status("connected", None);
        let mut text = content(&v);
        let cut = v.pointer("/choices/0/finish_reason").and_then(Value::as_str) == Some("length");
        // Cut off with nothing written (a thinking model that used its whole budget): the caller asks
        // again with more room. Empty for any other reason is no answer at all.
        if text.trim().is_empty() && !cut {
            return Err("the API's answer was empty".into());
        }
        if body.get("json_schema").is_some() {
            text = json_answer(&text).ok_or_else(|| format!("the answer wasn't JSON: {}", text.chars().take(200).collect::<String>()))?;
        }
        let ms = started.elapsed().as_millis();
        Ok(json!({ "content": text, "timings": timings(v.get("usage"), text.len(), ms), "stop_type": if cut { "limit" } else { "eos" } }))
    }

    /// Streams an answer, calling `piece` with each chunk (false stops it). Returns what was
    /// written so far with an error, so the caller can carry on locally from there. `limited` is set
    /// when the answer was cut off rather than finished.
    pub async fn stream(
        c: &ApiConfig,
        body: &Value,
        cancel: &mut oneshot::Receiver<()>,
        limited: &mut bool,
        piece: impl FnMut(&str) -> bool,
    ) -> Result<StreamEnd, (String, String)> {
        let Some(a) = api() else { return Err((String::new(), "not loaded".into())) };
        let Some(k) = caps() else { return Err((String::new(), "the API isn't connected".into())) };
        let started = Instant::now();
        let req = request(c, &k, body, true);
        let fail = |written: &str, e: String| {
            bench(&e);
            Err((written.to_string(), e))
        };
        let r = tokio::select! {
            r = tokio::time::timeout(FIRST, auth(&a.http, c, &c.url("chat/completions"), &req).send()) => match r {
                Err(_) => return fail("", "the API took too long to start".into()),
                Ok(Err(e)) => return fail("", format!("couldn't reach {}: {e}", c.base_url)),
                Ok(Ok(r)) => r,
            },
            _ = &mut *cancel => return Ok(StreamEnd { timings: None }),
        };
        if !r.status().is_success() {
            let status = r.status();
            let text = r.text().await.unwrap_or_default();
            return fail("", format!("{status}: {}", text.chars().take(400).collect::<String>()));
        }
        let (written, usage) = match read(r.bytes_stream(), cancel, limited, piece).await {
            Ok(Some(all)) => all,
            Ok(None) => return Ok(StreamEnd { timings: None }),
            Err((written, e)) => return fail(&written, e),
        };
        if written.trim().is_empty() {
            return fail("", "the API's answer was empty".into());
        }
        set_status("connected", None);
        Ok(StreamEnd { timings: Some(timings(usage.as_ref(), written.len(), started.elapsed().as_millis())) })
    }

    /// Reads a streamed answer to its end: all it wrote and its token counts, or None when the
    /// player or `piece` stopped it.
    async fn read<B: AsRef<[u8]>, E: std::fmt::Display>(
        mut bytes: impl futures_util::Stream<Item = Result<B, E>> + Unpin,
        cancel: &mut oneshot::Receiver<()>,
        limited: &mut bool,
        mut piece: impl FnMut(&str) -> bool,
    ) -> Result<Option<(String, Option<Value>)>, (String, String)> {
        let mut written = String::new();
        let mut buf: Vec<u8> = Vec::new();
        let mut usage: Option<Value> = None;
        // Why it ended. A connection that closes without saying so broke off partway.
        let mut done = false;
        let mut cut = false;
        let mut wait = FIRST;
        loop {
            let chunk = tokio::select! {
                c = tokio::time::timeout(wait, bytes.next()) => match c {
                    Err(_) => return Err((written, "the API stopped responding".into())),
                    Ok(c) => c,
                },
                _ = &mut *cancel => return Ok(None),
            };
            let Some(chunk) = chunk else { break };
            wait = QUIET;
            match chunk {
                Ok(b) => buf.extend_from_slice(b.as_ref()),
                Err(e) => return Err((written, e.to_string())),
            }
            while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buf.drain(..=nl).collect();
                let line = String::from_utf8_lossy(&line);
                let Some(data) = line.trim().strip_prefix("data:") else { continue };
                let data = data.trim();
                if data == "[DONE]" {
                    done = true;
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
                if let Some(e) = v.get("error") {
                    return Err((written, format!("the API: {e}")));
                }
                if let Some(why) = v.pointer("/choices/0/finish_reason").and_then(Value::as_str) {
                    done = true;
                    cut = why == "length";
                }
                if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
                    usage = Some(u.clone());
                }
                if let Some(t) = v.pointer("/choices/0/delta/content").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                    written.push_str(t);
                    if !piece(t) {
                        return Ok(None);
                    }
                }
            }
        }
        *limited = cut || !done;
        Ok(Some((written, usage)))
    }
}

// endregion
