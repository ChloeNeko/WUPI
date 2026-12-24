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
    let mut old: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "log") && p != current).collect();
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
    if let Some(s) = SESSION.get() && let Ok(mut f) = s.file.lock() {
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

/// The job a slot belongs to (engine.rs keeps the slots).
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
    let what = format!("{}{}", if warmup { " warmup" } else if streamed { " stream" } else { "" }, api.map(|m| format!(" via API ({m})")).unwrap_or_default());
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
    let prompt = settings.as_object_mut().and_then(|o| o.remove("prompt")).map(|p| p.as_str().map(str::to_string).unwrap_or_else(|| p.to_string())).unwrap_or_default();
    // The banned token ids are the same thousands of numbers on every call (most of a long
    // session's log once): how many there are says all a reader needs.
    if let Some(bans) = settings.get("logit_bias").and_then(crate::ai::profiles::ban_count) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_writes_one_file_with_everything_and_keeps_only_the_newest() {
        let root = std::env::temp_dir().join(format!("wupi-logs-{}", std::process::id()));
        let logs = root.join("Logs");
        fs::create_dir_all(&logs).unwrap();
        for i in 0..KEEP + 3 {
            fs::write(logs.join(format!("2000-01-01 00-00-{i:02}.log")), "old").unwrap();
        }
        init(&root);
        line("[test] hello");
        block("[chat] PLAYER", "I open the door.\nThen I wait.");
        quiet("[narrator server] slot 0 ready");
        call(&serde_json::json!({ "id_slot": 2, "prompt": "the prompt", "n_predict": 50, "logit_bias": [[11, false], [12, false]] }), "the answer", Some(&serde_json::json!({ "prompt_n": 10, "cache_n": 5, "prompt_per_second": 900.0, "predicted_n": 3, "predicted_per_second": 30.0 })), 120, false, None, None);
        let files: Vec<PathBuf> = fs::read_dir(&logs).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!(files.len(), KEEP);
        assert!(files.iter().all(|p| p.is_file()));
        let newest = files.iter().max().unwrap();
        let text = fs::read_to_string(newest).unwrap();
        for want in ["[test] hello", "    Then I wait.", "slot 0 ready", "tracker: read 10 new (5 cached)", "the prompt", "the answer", "\"logit_bias\":\"2 tokens banned\""] {
            assert!(text.contains(want), "missing {want}");
        }
        let _ = fs::remove_dir_all(&root);
    }
}
