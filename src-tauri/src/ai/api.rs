//! An online model (any OpenAI compatible chat API: OpenRouter, OpenAI, DeepSeek, Z.ai, or a
//! custom address) taking over narration, set in Settings > Online. Tracking always stays on the
//! local model (since 0.2.1; older settings saved with it on are read with it off).
//!
//! WUPI uses the local model unless an API is set up (address, key and model) and narration is
//! switched on for it. Every call goes through llama.rs, which asks `route` first: a call the API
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
use serde_json::{json, Map, Value};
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
/// resolveThinking in src/lib/api.ts.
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
    /// The local narrator's own settings (profiles.rs), so switching to an API changes as little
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
    let http = reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).pool_idle_timeout(Duration::from_secs(90)).build().unwrap_or_default();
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
        if let Err(e) = super::story::write_atomic(&a.file, &t) {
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
    let reconnect = before.target() != c.target() || before.key != c.key || before.provider != c.provider || (before.narration || before.tracking) != (c.narration || c.tracking);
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
    if let Some(a) = api() && let Ok(mut s) = a.status.lock() {
        *s = (state.into(), error);
    }
}

fn bench(why: &str) {
    if switched_off() {
        return;
    }
    if let Some(a) = api() && let Ok(mut b) = a.benched.lock() {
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
                if let Some(a) = api() && let Ok(mut cur) = a.caps.write() {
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
    crate::logs::line(&format!("[api] told the player: {} ({})", n.reason, if local { "the local model writes instead" } else { "nothing written, asked whether the local model takes over" }));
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
    } else if code("404") || l.contains("model not found") || l.contains("no endpoints") || l.contains("model_not_supported") || l.contains("model_not_found") {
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
        "messages": [{ "role": "user", "content": "Answer with a JSON object with one key, ok, set to true." }],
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
    k.json = if has("json:schema") { "schema" } else if has("json:object") { "object" } else { "none" }.into();
    Ok(k)
}

/// OpenRouter lists what each model takes: `supported_parameters`, and a `reasoning` object
/// with the efforts it accepts and whether thinking can be turned off.
async fn published(c: &ApiConfig, k: &mut Caps) -> Result<(), String> {
    let a = api().ok_or("not loaded")?;
    let r = a.http.get(c.url("models")).bearer_auth(c.key.trim()).timeout(Duration::from_secs(60)).send().await.map_err(|e| e.to_string())?;
    let v: Value = r.json().await.map_err(|e| e.to_string())?;
    let model = v["data"].as_array().and_then(|list| list.iter().find(|m| m["id"].as_str() == Some(c.model.trim()))).ok_or("the model isn't in the list")?;
    let supported: Vec<&str> = model["supported_parameters"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    k.params = SAMPLERS.iter().chain(["seed", "reasoning"].iter()).filter(|p| supported.contains(p)).map(|p| p.to_string()).collect();
    k.json = if supported.contains(&"structured_outputs") { "schema" } else if supported.contains(&"response_format") { "object" } else { "none" }.into();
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
            Some(Value::Array(e)) => levels.extend(LEVELS[1..].iter().filter(|l| e.iter().any(|x| x.as_str() == Some(**l))).map(|l| l.to_string())),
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
        let body = super::compose::strip_markers(body).trim().to_string();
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
    let story = super::story::hash(&msgs[0].to_string());
    r["session_id"] = json!(format!("wupi-{story:016x}"));
}

/// The chat request for a local request body, with only what the model takes.
fn request(c: &ApiConfig, k: &Caps, body: &Value, stream: bool) -> Value {
    let narration = body["id_slot"].as_u64() == Some(0);
    let mut msgs = messages(body["prompt"].as_str().unwrap_or(""));
    let schema = body.get("json_schema").cloned();
    if let Some(s) = &schema {
        // JSON mode without a schema needs the shape in the request, and the word JSON.
        let ask = format!("Answer with only a JSON object that matches this JSON schema:\n{s}");
        match msgs.iter_mut().rev().find(|m| m["role"] == "user") {
            Some(m) => m["content"] = json!(format!("{}\n\n{ask}", m["content"].as_str().unwrap_or(""))),
            None => msgs.push(json!({ "role": "user", "content": ask })),
        }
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
    if k.takes("seed") && let Some(s) = body.get("seed") {
        r["seed"] = s.clone();
    }
    if let Some(s) = schema {
        match k.json.as_str() {
            "schema" => r["response_format"] = json!({ "type": "json_schema", "json_schema": { "name": "answer", "strict": false, "schema": s } }),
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
    let r = auth(http, c, &c.url("chat/completions"), body).timeout(limit).send().await.map_err(|e| format!("couldn't reach {}: {e}", c.base_url))?;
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
    if let Err(e) = &r && body.get("json_schema").is_some() && k.json != "none" && schema_refused(e) && let Some(d) = downgrade_json() {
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
pub async fn stream(c: &ApiConfig, body: &Value, cancel: &mut oneshot::Receiver<()>, limited: &mut bool, piece: impl FnMut(&str) -> bool) -> Result<StreamEnd, (String, String)> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::compose::{turn, BOS, MODEL_OPEN};

    #[test]
    fn a_prompt_reads_back_into_chat_messages_with_nothing_of_gemma_left() {
        let p = format!("{BOS}{}{}{MODEL_OPEN}The door creaks.<turn|>\n{}{}{MODEL_OPEN}", turn("system", "Be a narrator."), turn("user", "<story_start/>"), turn("user", "<player>\nI enter.\n</player>"), turn("user", "<gm>\nnote\n</gm>"));
        let m = messages(&p);
        assert_eq!(m.len(), 4);
        assert_eq!((m[0]["role"].as_str(), m[0]["content"].as_str()), (Some("system"), Some("Be a narrator.")));
        assert_eq!((m[2]["role"].as_str(), m[2]["content"].as_str()), (Some("assistant"), Some("The door creaks.")));
        assert_eq!(m[3]["content"].as_str(), Some("<player>\nI enter.\n</player>\n\n<gm>\nnote\n</gm>"));
        let all = serde_json::to_string(&m).unwrap();
        for marker in ["<|turn>", "<turn|>", "<|channel>", "<channel|>", "<bos>", "thought"] {
            assert!(!all.contains(marker), "{marker} reached the API");
        }
    }

    #[tokio::test]
    async fn an_answer_cut_off_online_keeps_only_its_whole_sentences() {
        let text = |t: &str| format!("data: {}\n\n", json!({ "choices": [{ "delta": { "content": t } }] }));
        let end = |why: &str| format!("data: {}\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": why }] }));
        let last = "data: [DONE]\n\n".to_string();
        for (ending, cut) in [(vec![end("stop"), last.clone()], false), (vec![last.clone()], false), (vec![end("length"), last], true), (vec![], true)] {
            let mut sent = vec![text("The bell ri"), text("ngs twice. Then the do")];
            sent.extend(ending);
            let (_keep, mut cancel) = oneshot::channel();
            let (mut limited, mut shown, mut sentences) = (false, String::new(), super::super::prose::Sentences::default());
            let bytes = futures_util::stream::iter(sent.into_iter().map(Ok::<_, String>));
            let (written, _) = read(bytes, &mut cancel, &mut limited, |t| {
                shown += &sentences.push(t);
                true
            })
            .await
            .unwrap()
            .unwrap();
            shown += &sentences.finish(limited);
            assert_eq!(written, "The bell rings twice. Then the do");
            assert_eq!(limited, cut);
            assert_eq!(shown, if cut { "The bell rings twice." } else { &written });
        }
    }

    #[test]
    fn what_went_wrong_reads_as_something_to_do() {
        assert!(plain("401 Unauthorized: {\"error\":{\"message\":\"not an OpenRouter API key\"}}").contains("API key"));
        assert!(plain("402 Payment Required: Insufficient credits").contains("out of credits"));
        assert!(plain("404 Not Found: model not found").contains("doesn't have that model"));
        assert!(plain("429 Too Many Requests").contains("limiting"));
        assert!(plain("couldn't reach https://x: error sending request").contains("internet"));
        assert!(plain("the API took too long to start").contains("too long"));
        assert!(plain("503 Service Unavailable").contains("its end"));
        assert!(plain("the API isn't connected").contains("isn't connected"));
        assert_eq!(plain("418 I'm a teapot"), "The provider sent back an error.");
    }

    #[test]
    fn only_narration_and_tracking_go_to_the_api_and_warmups_stay_local() {
        let c = ApiConfig { base_url: "https://x".into(), key: "k".into(), model: "m".into(), narration: true, tracking: false, ..Default::default() };
        let take = |slot: u32, n: i64| takes(&c, &json!({ "id_slot": slot, "n_predict": n }), false);
        assert!(take(0, 500) && !take(0, 0) && !take(2, 700) && !take(1, 400));
        assert!(!takes(&ApiConfig { key: String::new(), ..c.clone() }, &json!({ "id_slot": 0, "n_predict": 500 }), false));
        // Online Only: every call that writes, whatever the job; warmups still go nowhere.
        let all = |slot: u32, n: i64| takes(&c, &json!({ "id_slot": slot, "n_predict": n }), true);
        assert!(all(2, 700) && all(1, 400) && all(9, 900) && !all(0, 0));
        assert_eq!(strip_fences("```json\n{\"a\":1}\n```"), "{\"a\":1}");
        assert!(schema_refused("400 Bad Request: response_format json_schema is not supported"));
    }

    #[test]
    fn a_check_ends_when_its_connection_is_switched_off_or_changed() {
        let c = ApiConfig { base_url: "https://x/".into(), key: "k".into(), model: "m".into(), narration: true, ..Default::default() };
        // A setting, or a slash, is still the same connection.
        assert!(same_connection(&c, &ApiConfig { base_url: "https://x".into(), temperature: 0.4, ..c.clone() }));
        for now in [ApiConfig { narration: false, ..c.clone() }, ApiConfig { key: "other".into(), ..c.clone() }, ApiConfig { model: "n".into(), ..c.clone() }] {
            assert!(!same_connection(&c, &now));
        }
    }

    #[test]
    fn only_what_the_model_takes_is_sent() {
        let c = ApiConfig { provider: "zai".into(), base_url: "https://x".into(), key: "k".into(), model: "m".into(), thinking: "off".into(), temperature: 0.8, ..Default::default() };
        let body = json!({ "id_slot": 0, "n_predict": 500, "temperature": 1.05, "seed": 7, "logit_bias": [[1, false]], "min_p": 0.1, "dry_multiplier": 0.8, "prompt": turn("user", "hi") });
        // A model that takes nothing optional: just the messages and the length.
        let bare = Caps { json: "none".into(), max_key: "max_tokens".into(), ..Default::default() };
        let r = request(&c, &bare, &body, true);
        let keys: Vec<&String> = r.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "messages", "stream", "max_tokens"]);
        assert_eq!(r["max_tokens"], json!(500 + THINKING_ROOM));
        // One that takes temperature, top_k and turning thinking off.
        let some = Caps { params: vec!["temperature".into(), "top_k".into()], thinking: vec!["off".into()], max_key: "max_completion_tokens".into(), ..bare };
        let r = request(&c, &some, &body, true);
        assert!((r["temperature"].as_f64().unwrap() - 0.85).abs() < 1e-9, "the setting plus the reroll heat");
        assert_eq!((r["top_k"].clone(), r["thinking"].clone(), r["max_completion_tokens"].clone()), (json!(64), json!({ "type": "disabled" }), json!(500)));
        assert!(r.get("top_p").is_none() && r.get("logit_bias").is_none() && r.get("seed").is_none() && r.get("max_tokens").is_none());
        // Tracking keeps its own temperature and none of narration's sampler.
        let track = request(&c, &some, &json!({ "id_slot": 2, "n_predict": 700, "temperature": 0.1, "prompt": turn("user", "x") }), false);
        assert_eq!((track["temperature"].clone(), track.get("top_k").is_none()), (json!(0.1), true));
    }

    #[test]
    fn claude_on_openrouter_keeps_the_story_up_to_the_newest_message() {
        let c = |provider: &str, model: &str| ApiConfig { provider: provider.into(), base_url: "https://x".into(), key: "k".into(), model: model.into(), ..Default::default() };
        let k = Caps { json: "none".into(), max_key: "max_tokens".into(), ..Default::default() };
        let model = |t: &str| format!("{MODEL_OPEN}{t}<turn|>\n");
        let so_far = format!("{BOS}{}{}{}", turn("system", "Be a narrator."), turn("user", "<story_start/>"), model("The door creaks."));
        let ask = |c: &ApiConfig, prompt: String| request(c, &k, &json!({ "id_slot": 0, "n_predict": 500, "prompt": prompt }), true);
        let claude = c("openrouter", "anthropic/claude-sonnet-5.6");
        let one = ask(&claude, format!("{so_far}{}{MODEL_OPEN}", turn("user", "I enter. <views>secret</views>")));
        let two = ask(&claude, format!("{so_far}{}{}{}{MODEL_OPEN}", turn("user", "I enter."), model("It is dark."), turn("user", "I wait.")));
        let marked = |r: &Value| -> Vec<usize> { r["messages"].as_array().unwrap().iter().enumerate().filter(|(_, m)| m["content"].is_array()).map(|(i, _)| i).collect() };
        assert_eq!((marked(&one), marked(&two)), (vec![0, 2], vec![0, 4]));
        assert_eq!(one["messages"][2]["content"], json!([{ "type": "text", "text": "The door creaks.", "cache_control": { "type": "ephemeral", "ttl": "1h" } }]));
        // What the first turn had kept is where the second begins.
        let words = |m: &Value| m["content"].as_str().map(str::to_string).unwrap_or_else(|| m["content"][0]["text"].as_str().unwrap().to_string());
        for i in 0..3 {
            assert_eq!(words(&one["messages"][i]), words(&two["messages"][i]));
        }
        assert!(one["session_id"].as_str().unwrap().len() == 21 && one["session_id"] == two["session_id"]);
        // Someone's single line, another model, or another provider: sent as it always was.
        for r in [ask(&claude, format!("{BOS}{}{}{MODEL_OPEN}", turn("system", "One line."), turn("user", "Hello?"))), ask(&c("openrouter", "openai/gpt-5"), so_far.clone() + &turn("user", "I enter.")), ask(&c("claude", "claude-sonnet-5-6"), so_far.clone() + &turn("user", "I enter."))] {
            assert!(marked(&r).is_empty() && r.get("session_id").is_none());
        }
    }

    #[test]
    fn each_provider_spells_thinking_its_own_way() {
        assert_eq!(Value::Object(thinking_fields("openrouter", "off")), json!({ "reasoning": { "effort": "none" } }));
        assert_eq!(Value::Object(thinking_fields("zai", "off")), json!({ "thinking": { "type": "disabled" } }));
        assert_eq!(Value::Object(thinking_fields("deepseek", "high")), json!({ "reasoning_effort": "high" }));
        assert_eq!(Value::Object(thinking_fields("openai", "off")), json!({ "reasoning_effort": "none" }));
        assert!(thinking_fields("custom", "default").is_empty());
    }

    #[test]
    fn low_and_high_are_the_least_and_most_the_model_takes() {
        let levels = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let all = levels(&LEVELS);
        assert_eq!([thinking_level("low", &all), thinking_level("medium", &all), thinking_level("high", &all)], ["minimal", "medium", "max"]);
        let some = levels(&["low", "high"]);
        assert_eq!([thinking_level("low", &some), thinking_level("high", &some)], ["low", "high"]);
        // Medium it doesn't have, and Off it can't do, fall back to its lowest.
        assert_eq!([thinking_level("medium", &some), thinking_level("off", &some)], ["low", "low"]);
        // Older settings: Default, Minimal and Max.
        assert_eq!([thinking_level("default", &all), thinking_level("minimal", &all), thinking_level("max", &some)], ["off", "minimal", "high"]);
        // A model that takes no level at all gets nothing sent.
        assert_eq!(thinking_level("high", &[]), "default");
    }

    #[test]
    fn a_structured_answer_is_found_inside_thinking_fences_and_chatter() {
        assert_eq!(json_answer("{\"a\":1}").as_deref(), Some("{\"a\":1}"));
        assert_eq!(json_answer("```json\n{\"a\":1}\n```").as_deref(), Some("{\"a\":1}"));
        assert_eq!(json_answer("<think>\nhmm {not json}\n</think>\n{\"a\":1}").as_deref(), Some("{\"a\":1}"));
        assert_eq!(json_answer("Here it is: {\"a\":{\"b\":2}} done.").as_deref(), Some("{\"a\":{\"b\":2}}"));
        for bad in ["", "no json here", "} backwards {", "{\"a\":"] {
            assert_eq!(json_answer(bad), None, "{bad}");
        }
    }
}

#[cfg(test)]
mod model_list_tests {
    use super::*;

    #[test]
    fn model_lists_are_read_in_every_shape_and_non_chat_models_go() {
        let openai = json!({ "object": "list", "data": [
            { "id": "gpt-5", "object": "model" },
            { "id": "text-embedding-3-large" },
            { "id": "whisper-1" },
            { "id": "gpt-5" },
        ]});
        assert_eq!(read_models(&openai), vec![ModelInfo { id: "gpt-5".into(), name: "gpt-5".into() }]);
        let openrouter = json!({ "data": [
            { "id": "z/zeta", "name": "Zeta", "architecture": { "output_modalities": ["text"] } },
            { "id": "a/alpha", "name": "Alpha" },
            { "id": "p/painter", "name": "Painter", "architecture": { "output_modalities": ["image"] } },
        ]});
        let names: Vec<String> = read_models(&openrouter).into_iter().map(|m| m.name).collect();
        assert_eq!(names, ["Alpha", "Zeta"], "sorted by name, image only models out");
        assert_eq!(read_models(&json!({ "models": ["b", "a"] })).len(), 2);
        let claude = read_models(&json!({ "data": [{ "id": "claude-opus-5-5", "display_name": "Claude Opus 5.5" }] }));
        assert_eq!(claude[0].name, "Claude Opus 5.5");
        let gemini = read_models(&json!({ "data": [{ "id": "models/gemini-3.8-flash" }, { "id": "models/imagen-5" }] }));
        assert_eq!(gemini, vec![ModelInfo { id: "gemini-3.8-flash".into(), name: "gemini-3.8-flash".into() }]);
        assert_eq!(read_models(&json!(["x"]))[0].id, "x");
        assert!(read_models(&json!({ "error": "nope" })).is_empty());
    }

    #[test]
    fn an_unknown_model_reads_as_one() {
        let e = r#"400: {"error":{"message":"Model Test is not supported on /v1/chat/completions.","code":"model_not_supported"}}"#;
        assert!(plain(e).contains("doesn't have that model"));
    }
}
