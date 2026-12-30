//! WUPI's AI: one local model doing several isolated jobs through llama.cpp.
//!
//! Every job gets its own prompt, its own sampler profile and its own pinned slot, so jobs never
//! see each other's work and never evict each other's cache. Rust builds every prompt.
//!
//! The narrator prompt is append-only between epoch boundaries (see story.rs), and after each
//! reply the next prompt's prefix is pre-warmed, so a new turn only processes the new tokens.
//!
//! Failsafes, so spamming rerolls, cycling versions or closing a story mid-reply can't corrupt
//! anything:
//! - Narrator slot jobs for a story are latest-wins: starting one cancels the one before it.
//! - World syncs only happen while holding the narrator slot lock, and stale prewarms (a newer
//!   request came in while they waited) skip their work entirely. Every sync is one transaction.
//! - Streams time out if the model stops responding; cancelling drops the request and llama.cpp
//!   stops generating.
//! - Story bookkeeping files are written atomically; locks recover from a panicked holder.
//!
//! One GPU runs every job, so queue.rs decides who goes when: the player's turn first, then what
//! the next turn needs, then idle work (choices, building places ahead of the player) that steps
//! aside the moment the player sends.

pub mod engine;
pub mod api;
mod compose;
mod cast;
mod character;
mod echo;
pub mod designer;
pub mod format;
pub mod gguf;
mod interpret;
mod llama;
pub mod local;
mod names;
mod nudge;
mod place_names;
pub mod phrases;
mod privacy;
pub(crate) mod profiles;
pub(crate) mod prompt;
pub mod prompts;
mod prose;
mod queue;
mod radar;
mod refusal;
mod sanitize;
mod story;
#[cfg(test)]
mod memory_tests;
#[cfg(test)]
mod turn_tests;
pub mod systems;
pub mod wupi;

use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::ipc::Channel;
use tauri::State;
use tokio::sync::{oneshot, watch, Mutex, OnceCell};

use crate::world::build::{self, SheetIn};
use crate::world::memory;
use crate::world::minds;
use crate::world::pressure::Lull;
use crate::world::referee::Referee;
use crate::world::resolve::{Intent, Kind};
use crate::world::speech;
use crate::world::undo::{Fate, Live, TrackedChanges};
use crate::world::World;
use engine::{Engine, Paths, SLOT_BUILDER, SLOT_MISC, SLOT_NARRATOR};
use compose::{StoryIn, BOS, MODEL_OPEN};
use story::note_key;

/// The history window is rebuilt once the narrator prompt passes this many tokens...
/// It shares the local KV pool (engine::POOL_CTX, 40K) with every other job's slot: at 28K the
/// narrator alone left the others 4K between them, and they were purged and read again from the
/// top turn after turn (friend's logs, Dec 2026). Older turns come back through memory recall.
const SOFT_LIMIT: usize = 18_000;
/// ...down to about this many, so the next rebuild is many turns away.
const TARGET: usize = 11_000;
/// Tokens of recent story a cut always keeps, however long the cards are.
const SCENE_ROOM: usize = 4_000;
/// EmbeddingGemma 2 output size.
const EMBED_DIMS: usize = 768;
/// Epilogues get room to breathe.
const EPILOGUE_TOKENS: u32 = 1600;
/// The longest an optional part of the prewarm (Performer reactions, fight plans) may hold the
/// narrator slot before it's skipped for this turn. The tracker gets twice as long.
const PREP_LIMIT: Duration = Duration::from_secs(120);

/// The answer to prompt::BONDS (minds::bonds_schema), kept in the world's meta.
#[derive(Deserialize, Serialize, Default)]
struct BondsRead {
    #[serde(default)]
    people: Vec<BondRead>,
}

#[derive(Deserialize, Serialize)]
struct BondRead {
    card: String,
    name: String,
    bond: String,
}
/// The "Previously" recap shows after this long away from a story (real time)...
const RECAP_AWAY_SECS: u64 = 30 * 60;
/// ...once the story has this many messages.
const RECAP_MIN_MESSAGES: usize = 6;

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/* Memory and Codex search. The cutoffs were measured on EmbeddingGemma 2 (Q8): it rates almost
   any two story sentences as fairly alike (0.6 to 0.75), so a fixed similarity cutoff can't tell
   a real match from noise. Instead every query is also compared with ANCHORS, plain empty story
   lines, and a result counts only if it sits clearly closer to the query than the closest of
   them. Relevant results came out 0.02 to 0.19 above that baseline, unrelated ones at most 0.014. */

/// How far above the baseline a result must be on meaning alone...
const MEANING_MARGIN: f32 = 0.025;
/// ...or when it also matched words of the query.
const KEYWORD_MARGIN: f32 = 0.0;
/// Memory passages a turn can bring back, and how much text they may add in all.
const MAX_MEMORIES: usize = 3;
const MEMORY_NOTE_CHARS: usize = 1800;
/// Codex entries a turn can bring in by meaning, on top of every exact keyword hit.
const MAX_CODEX_BY_MEANING: usize = 2;
/// The longest text sent to the embedder (it reads 2048 tokens at most).
const EMBED_CHARS: usize = 6000;
/// Texts per embedder request. Small, so a turn's search never waits long behind indexing.
const EMBED_BATCH: usize = 8;

const ANCHORS: [&str; 8] = [
    "The weather was mild and nothing much happened.",
    "Someone walked down the street.",
    "It was an ordinary day.",
    "A person said something and then left.",
    "There was a room with a table and a chair.",
    "Time passed quietly.",
    "People went about their business.",
    "The character looked around.",
];
static ANCHOR_VECS: StdMutex<Option<Vec<Vec<f32>>>> = StdMutex::new(None);
/// Stories whose Codex is being embedded right now, so two prewarms don't do it twice.
static CODEX_INDEXING: StdMutex<Option<std::collections::HashSet<String>>> = StdMutex::new(None);

/// True when a search result is worth putting in front of the narrator.
fn relevant(sim: Option<f32>, keyword: bool, base: Option<f32>) -> bool {
    match (sim, base) {
        (Some(s), Some(b)) => s - b >= MEANING_MARGIN || (keyword && s - b >= KEYWORD_MARGIN),
        _ => false,
    }
}

/// For a direct question, allow a single near-threshold paraphrase if it stands
/// apart from the rest of the campaign. Avoid relaxing the global cutoff for
/// ordinary actions or for several equally plausible guesses.
fn distinct_answer(question: &str, hits: &[memory::Hit], base: Option<f32>) -> Option<i64> {
    let first = question.trim_start_matches(|c: char| !c.is_alphanumeric()).split_whitespace().next()?.to_lowercase();
    if !matches!(first.as_str(), "who" | "which" | "where" | "when" | "what") {
        return None;
    }
    let base = base?;
    let mut scores: Vec<_> = hits.iter().filter_map(|h| h.sim.map(|s| (s,h.id))).collect();
    if scores.len() < 10 {
        return None;
    }
    scores.sort_unstable_by(|a,b| b.0.total_cmp(&a.0));
    let (best, id) = scores[0];
    (best >= base - 0.020 && best - scores[1].0 >= 0.020).then_some(id)
}

/// The card's Codex as (id, keywords joined, description) for the search index.
fn codex_rows(s: &StoryIn) -> Vec<(String, String, String)> {
    s.codex
        .iter()
        .map(|e| {
            let kws: Vec<&str> = e.keywords.iter().map(|k| k.trim()).filter(|k| !k.is_empty()).collect();
            (e.id.clone(), kws.join(", "), e.description.trim().to_string())
        })
        .collect()
}

/// What the newest player turn's meaning search looks for: their message, and when it's short
/// ("I ask her about it"), the end of the narration it answers, so "it" has something to mean.
fn query_text(s: &StoryIn) -> String {
    let Some(last) = s.history.len().checked_sub(1) else { return String::new() };
    query_at(s, last)
}

fn query_at(s: &StoryIn, last: usize) -> String {
    let mut q = compose::clean(&privacy::shared_text(&s.history, last));
    // A self-contained question about Aiko should not recall a tavern just because
    // the last reply was set there. Expand only short, referential follow-ups.
    let lower = q.to_lowercase();
    let refers = lower.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "he" | "she" | "him" | "her" | "them" | "they" | "it" | "that" | "there"));
    if refers && q.split_whitespace().count() <= 7 && let Some(prev) = compose::last_scene(&s.history[..last]) {
        let t = compose::clean(&prev.text);
        let tail: String = t.chars().rev().take(120).collect::<Vec<_>>().into_iter().rev().collect();
        q = format!("{q}\n{}", tail.trim());
    }
    q
}

/// The newest player turn's search vector and its baseline, made while the interpreter runs.
#[derive(Default)]
struct Query {
    vec: Option<Vec<f32>>,
    base: Option<f32>,
}
impl Query {
    fn personal(&self)->Option<(&[f32],f32)> {
        Some((self.vec.as_deref()?,self.base?+MEANING_MARGIN))
    }
}

/// What resolving the player's turn gives the narrator: the GM note so far, and the interpreter's
/// search terms for things from earlier in the story the turn refers to.
struct Resolved {
    note: String,
    recall: Vec<String>,
    /// What the turn's nudges add to the note (nudge::note), with what the world took left out.
    nudge: String,
    /// The player's word decided the turn: nothing was rolled.
    directed: bool,
}

/// The Performer's answers: {"cast": [...]}.
#[derive(Deserialize)]
struct CastOut<T> {
    #[serde(default = "Vec::new")]
    cast: Vec<T>,
}


/// A std mutex that keeps working even if a thread panicked while holding it.
fn lock<T>(m: &StdMutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Real work owns slot zero. An optional cache fill can borrow it only
/// while idle, and must give it back even to callers outside the GPU queue
/// (opening, closing, restoring or saving a story).
struct NarratorSlot {
    owner: Mutex<Option<String>>,
    dirty: std::sync::atomic::AtomicBool,
    interrupt: watch::Sender<()>,
}

impl NarratorSlot {
    fn new() -> Self {
        Self { owner: Mutex::new(None), dirty: Default::default(), interrupt: watch::channel(()).0 }
    }

    async fn lock(&self) -> tokio::sync::MutexGuard<'_, Option<String>> {
        // Interrupt a running fill before waiting. Invalidate any fill
        // scheduled by the previous owner while we were queued as well.
        self.interrupt.send_replace(());
        let guard = self.owner.lock().await;
        self.interrupt.send_replace(());
        guard
    }
}

pub struct Ai {
    paths: Paths,
    engine: Engine,
    http: reqwest::Client,
    bans: OnceCell<Vec<u32>>,
    stories: StdMutex<story::Stories>,
    tokens: StdMutex<HashMap<u64, usize>>,
    jobs: StdMutex<HashMap<String, oneshot::Sender<()>>>,
    /// Per story: the narrator slot job running now, so a new one can cancel it.
    active: StdMutex<HashMap<String, String>>,
    /// Per story: bumped by every narrator slot request, so queued prewarms know they're stale.
    seq: StdMutex<HashMap<String, u64>>,
    /// Per story: hash of the last narrator prompt and how many times in a row it was sent (rerolls).
    last_prompt: StdMutex<HashMap<String, (u64, u32)>>,
    /// The story whose cache sits in the narrator slot. Locked while the narrator slot is in use.
    slot0: NarratorSlot,
    /// Background jobs wait while the narrator is writing.
    narrating: watch::Sender<bool>,
    /// Open world databases, one per story.
    worlds: StdMutex<HashMap<String, Arc<StdMutex<World>>>>,
    /// Deleted stories. Their files are gone, so nothing may open (and so re-create) them.
    dead: StdMutex<std::collections::HashSet<String>>,
    /// Per story: the Director job running now, so a delete can stop it before it writes.
    directors: StdMutex<HashMap<String, String>>,
    /// Whether the interpreter's fixed instructions are already processed into its slot.
    interpreter_warm: std::sync::atomic::AtomicBool,
    // Bits for performer lanes that were actually used since the last sync.
    reaction_lanes: std::sync::atomic::AtomicUsize,
    /// Which start of the narrator server slot0 and interpreter_warm describe (Server::relaunches).
    slot0_launch: std::sync::atomic::AtomicU64,
    /// Who gets the GPU when.
    gpu: queue::Gpu,
    /// Places queued to be built ahead of the player, so each is only queued once.
    queued: StdMutex<HashMap<(String, i64), oneshot::Sender<()>>>,
    /// Places partway through being built, by story and place (see Building).
    building: StdMutex<HashMap<(String, i64), Building>>,
    /// Player sheets the Crafter wrote while the player read the introduction (read_ahead), by the
    /// exact request that asked for each, so one is only ever used for the very same words.
    sheets: StdMutex<HashMap<String, SheetIn>>,
    /// The place each story opens in, being built or built while its introduction is read
    /// (start_ahead), by chat.
    starts: StdMutex<HashMap<String, Arc<StartAhead>>>,
    /// The same, from the first turn the player is typing.
    drafts: StdMutex<HashMap<String, Arc<StartAhead>>>,
    /// Stories the Archivist is reading now, and the newest reading asked for meanwhile
    /// (keep_threads).
    reading: StdMutex<HashMap<String, Option<(Arc<StoryIn>, u64)>>>,
    /// Cartographer slots used since they were last put back to their unchanging start.
    used: StdMutex<HashMap<String, std::collections::HashSet<u32>>>,
    /// Document vectors already made this session, by the exact text the embedder read. Each
    /// story keeps its own Codex index, so every new chat with a card embedded its whole Codex
    /// again: 41 entries, half a minute of the CPU each time, four times in one session of the
    /// friend's logs (Dec 2026), with the player's own searches waiting behind it. A new engine
    /// (another memory model) starts with none.
    doc_vecs: StdMutex<HashMap<String, Vec<f32>>>,
}

/// The most sheets `sheets` holds before it starts over.
const SHEETS_MAX: usize = 16;
/// How long an introduction stays on screen before the work that doesn't depend on the player's
/// answer begins (read_ahead). Flipping through a card's introductions starts nothing.
const SETTLED: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 5000 });

/// The most document vectors `doc_vecs` holds before it starts over.
const DOC_VECS_MAX: usize = 4096;

/// One finished stage of a place being built: the request that asked for it, the answer as the
/// model wrote it (the next stage's request carries on from both), and the answer parsed.
type Stage = (String, String, build::BuildIn);

/// A place partway through being built. A place is three model calls (its ways on, its people,
/// what's in it); the finished ones are kept here, so a build interrupted for the player's turn,
/// or overtaken by the player walking in before it's done, carries on from where it was instead
/// of starting over.
#[derive(Clone)]
struct Building {
    /// The place's name when the build began: a world started over meanwhile has other places
    /// under the same ids.
    name: String,
    budget: build::Budget,
    place: Option<Stage>,
    people: Option<Stage>,
}

/// Managed by Tauri. The running engine, or why there isn't one. Replaced whole when the
/// first-run setup or Settings > Local changes what runs (lib.rs `ai_reload`).
pub struct AiState(std::sync::RwLock<Result<Arc<Ai>, String>>);

impl AiState {
    pub fn new(ai: Result<Arc<Ai>, String>) -> AiState {
        AiState(std::sync::RwLock::new(ai))
    }

    pub fn get(&self) -> Result<Arc<Ai>, String> {
        self.0.read().map(|a| a.clone()).unwrap_or_else(|p| p.into_inner().clone())
    }

    /// Puts a new engine in place and hands back the old one, for the caller to shut down.
    pub fn replace(&self, ai: Result<Arc<Ai>, String>) -> Result<Arc<Ai>, String> {
        match self.0.write() {
            Ok(mut cur) => std::mem::replace(&mut *cur, ai),
            Err(p) => std::mem::replace(&mut *p.into_inner(), ai),
        }
    }
}

/// Clears the narrating flag however the narrator call ends.
struct Busy<'a>(&'a watch::Sender<bool>);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.send_replace(false);
    }
}

fn kv_file(chat: &str) -> String {
    let id: String = chat.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    format!("{id}.bin")
}

/// Token ids prose may never use (dashes, "<"), and the ones structured jobs may never use (line
/// breaks and tabs, gguf::layout_token_ids), read from the model's vocab once and cached on disk.
fn load_bans(p: &Paths) -> (Vec<u32>, Vec<u32>) {
    // Online Only: no local vocab, and the API's own tokens are its business (the dash filter
    // still cleans what it writes).
    if p.is_online() {
        return (Vec::new(), Vec::new());
    }
    let meta = fs::metadata(&p.narrator_model).ok();
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // "bans5": dashes, "<" (a SentencePiece "<" byte token too), and other scripts' characters
    // (sanitize::foreign; bans4 missed the "<" byte token, bans3 had dashes and "<", v2 missed a
    // byte-level vocab's dashes, v1 was dashes only). "layout2": line breaks and tabs, a
    // SentencePiece vocab's byte tokens for them too (layout1 missed those).
    let cache = p.kv_dir().join(format!("bans5-{len}-{mtime}.json"));
    let layout_cache = p.kv_dir().join(format!("layout2-{len}-{mtime}.json"));
    let read = |path: &std::path::Path| fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<Vec<u32>>(&t).ok());
    if let (Some(bans), Some(layout)) = (read(&cache), read(&layout_cache)) {
        return (bans, layout);
    }
    match gguf::read_tokens(&p.narrator_model) {
        Ok(tokens) => {
            let ids = gguf::banned_token_ids(&tokens);
            let layout = gguf::layout_token_ids(&tokens);
            let _ = story::write_atomic(&cache, &serde_json::to_string(&ids).unwrap_or_default());
            let _ = story::write_atomic(&layout_cache, &serde_json::to_string(&layout).unwrap_or_default());
            (ids, layout)
        }
        Err(e) => {
            eprintln!("[ai] could not read the vocab for dash bans: {e}");
            (Vec::new(), Vec::new())
        }
    }
}

/// What the narrator turn ends with.
#[derive(Clone, Copy, PartialEq)]
enum Open {
    /// Just the history: the prefix the next turn will extend.
    None,
    /// The narrator answers the newest turn.
    Reply,
    /// The player gave up: the narrator writes the epilogue.
    Epilogue,
    /// The first message of a New Life.
    NewLife,
}

/// A story's opening place, built before the player answers: from its introduction, only used
/// when the answer leaves the introduction's place as it is (compose::answer_keeps_start), or
/// from the first turn they're still typing, only used when that's what they send.
struct StartAhead {
    /// The exact request it answers.
    prompt: String,
    /// What the first turn decided about it.
    claim: tokio::sync::watch::Sender<Claim>,
    /// None while it's on its way, then the answer read and as written, or nothing.
    done: tokio::sync::watch::Receiver<Option<Option<(build::StartIn, String)>>>,
    /// The same place with its details too, when there was time for them.
    whole: StdMutex<Option<build::StartIn>>,
}

/// The place a story opens in, as the Cartographer has it so far.
struct Opening {
    start: build::StartIn,
    /// The request it answers, and the answer its details carry on from.
    ask: String,
    answer: String,
    /// Its details are in it already.
    whole: bool,
}

/// An opening's details still to come (Ai::finish_opening), in the world's meta under BLANKS.
#[derive(Serialize, serde::Deserialize)]
struct Unfinished {
    /// The opening's request without its unchanging start, and its answer.
    ask: String,
    answer: String,
    blanks: build::Blanks,
}

const BLANKS: &str = "opening_blanks";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Claim {
    Open,
    /// The first turn is waiting for it: it carries on as the player's own work.
    Taken,
    Dropped,
}

/// How long the opening place keeps being written once the player does something, before the turn
/// says whether it wants it. The turn gets there in milliseconds.
const CLAIM_WAIT: Duration = Duration::from_millis(1500);

/// Whether two versions of an opening have the same people under the same names, so an answer
/// written for one still reads true for the other.
fn same_people(a: &build::StartIn, b: &build::StartIn) -> bool {
    a.people.iter().map(|p| &p.name).eq(b.people.iter().map(|p| &p.name))
}

/// Runs a job up to three times, with a short pause between tries. Returns the last error if
/// every try fails.
async fn retry3<T, F, Fut>(label: &str, mut f: F) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let mut last = String::new();
    for attempt in 1..=3u64 {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) => {
                eprintln!("[ai] {label} failed (try {attempt}/3): {e}");
                last = e;
                if attempt < 3 {
                    tokio::time::sleep(Duration::from_millis(400 * attempt)).await;
                }
            }
        }
    }
    Err(last)
}

/// Runs a piece of world work again, a moment later, when SQLite says the save is busy
/// (another program reading it, a New Life copying it). Anything else comes straight back.
/// The closure locks the world itself, so nothing is held while it waits.
async fn retry_busy<T>(mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    let mut last = String::new();
    for attempt in 1..=4u64 {
        match f() {
            Err(e) if crate::world::is_busy(&e) => {
                last = e;
                tokio::time::sleep(Duration::from_millis(250 * attempt)).await;
            }
            r => return r,
        }
    }
    Err(last)
}

/// `retry_busy` for a whole async job (story setup): busy means nothing was written, so the
/// job runs again from the start.
async fn retry_busy_job<T, F, Fut>(mut f: F) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let mut last = String::new();
    for attempt in 1..=3u64 {
        match f().await {
            Err(e) if crate::world::is_busy(&e) => {
                last = e;
                tokio::time::sleep(Duration::from_millis(400 * attempt)).await;
            }
            r => return r,
        }
    }
    Err(last)
}

impl Ai {
    pub fn start(paths: Paths) -> Result<Arc<Ai>, String> {
        let _ = fs::create_dir_all(&paths.data);
        api::init(&paths.data);
        local::init(&paths.data);
        phrases::init(&paths.data);
        let engine = if paths.is_online() { Engine::online(&paths)? } else { Engine::start(&paths)? };
        Self::with_engine(paths, engine)
    }

    fn with_engine(paths: Paths, engine: Engine) -> Result<Arc<Ai>, String> {
        let (narrating, _) = watch::channel(false);
        let ai = Arc::new(Ai {
            stories: StdMutex::new(story::Stories::new(paths.saves_dir())),
            paths,
            engine,
            http: reqwest::Client::builder().pool_idle_timeout(Duration::from_secs(90)).build().map_err(|e| e.to_string())?,
            bans: OnceCell::new(),
            tokens: StdMutex::new(HashMap::new()),
            jobs: StdMutex::new(HashMap::new()),
            active: StdMutex::new(HashMap::new()),
            seq: StdMutex::new(HashMap::new()),
            last_prompt: StdMutex::new(HashMap::new()),
            slot0: NarratorSlot::new(),
            narrating,
            worlds: StdMutex::new(HashMap::new()),
            dead: StdMutex::new(std::collections::HashSet::new()),
            directors: StdMutex::new(HashMap::new()),
            interpreter_warm: std::sync::atomic::AtomicBool::new(false),
            reaction_lanes: Default::default(),
            slot0_launch: std::sync::atomic::AtomicU64::new(0),
            gpu: queue::Gpu::new(),
            queued: StdMutex::new(HashMap::new()),
            building: StdMutex::new(HashMap::new()),
            sheets: StdMutex::new(HashMap::new()),
            starts: Default::default(),
            drafts: Default::default(),
            used: StdMutex::new(HashMap::new()),
            reading: StdMutex::new(HashMap::new()),
            doc_vecs: StdMutex::new(HashMap::new()),
        });
        // Read the vocab while the model loads. Until it's read, no other model's token ids
        // (a model switched in Settings) are banned in this one.
        profiles::set_bans(&[]);
        profiles::set_layout(&[]);
        let a = ai.clone();
        tauri::async_runtime::spawn(async move {
            a.bans().await;
        });
        Ok(ai)
    }

    /// Whether the engine running now is the one in this folder.
    pub fn runs_from(&self, dir: &std::path::Path) -> bool {
        !self.paths.is_online() && self.paths.server_exe.starts_with(dir)
    }

    async fn bans(&self) -> &Vec<u32> {
        self.bans
            .get_or_init(|| async {
                let p = self.paths.clone();
                let (bans, layout) = tauri::async_runtime::spawn_blocking(move || load_bans(&p)).await.unwrap_or_default();
                profiles::set_bans(&bans);
                profiles::set_layout(&layout);
                bans
            })
            .await
    }

    async fn tokens(&self, text: &str) -> usize {
        if self.engine.narrator.is_offline() {
            return text.len() / 3;
        }
        let h = story::hash(text);
        if let Some(n) = lock(&self.tokens).get(&h) {
            return *n;
        }
        self.count_uncached(h, text).await
    }

    async fn count_uncached(&self, h: u64, text: &str) -> usize {
        // An unavailable tokenizer can estimate this call, but an estimate
        // must not replace the exact count for the rest of the session.
        let Ok(n) = llama::count_tokens(&self.http, &self.engine.narrator, text).await else {
            return text.len() / 3;
        };
        let mut map = lock(&self.tokens);
        if map.len() > 50_000 {
            map.clear();
        }
        map.insert(h, n);
        n
    }

    /// Resolve each distinct cache miss once, even for repeated lines in
    /// the same batch. Count every occurrence in its original position.
    async fn segment_counts(&self, segs: &[String]) -> Vec<usize> {
        use futures_util::stream::{self, StreamExt};
        if self.engine.narrator.is_offline() {
            return segs.iter().map(|s| s.len() / 3).collect();
        }
        let mut counts = vec![0; segs.len()];
        let mut missing: HashMap<u64, Vec<usize>> = HashMap::new();
        {
            let map = lock(&self.tokens);
            for (i, s) in segs.iter().enumerate() {
                if s.is_empty() { continue; }
                let h = story::hash(s);
                if let Some(&n) = map.get(&h) {
                    counts[i] = n;
                } else {
                    missing.entry(h).or_default().push(i);
                }
            }
        }
        let mut jobs = stream::iter(missing).map(|(h, positions)| async move {
            let n = self.count_uncached(h, &segs[positions[0]]).await;
            (positions, n)
        }).buffer_unordered(8);
        while let Some((positions, n)) = jobs.next().await {
            for i in positions { counts[i] = n; }
        }
        counts
    }

    /* Jobs */

    fn job(&self, id: &str) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        lock(&self.jobs).insert(id.to_string(), tx);
        rx
    }

    fn done(&self, id: &str) {
        lock(&self.jobs).remove(id);
    }

    fn cancel(&self, id: &str) {
        if let Some(tx) = lock(&self.jobs).remove(id) {
            let _ = tx.send(());
        }
    }

    /// Registers a narrator slot job for a story, cancelling whichever one was running.
    fn take_over(&self, chat: &str, job: &str) {
        let old = lock(&self.active).insert(chat.to_string(), job.to_string());
        if let Some(old) = old.filter(|o| o != job) {
            self.cancel(&old);
        }
    }

    fn release(&self, chat: &str, job: &str) {
        let mut a = lock(&self.active);
        if a.get(chat).map(String::as_str) == Some(job) {
            a.remove(chat);
        }
    }

    /// A new narrator slot request for a story. Anything queued before it is now stale.
    fn bump(&self, chat: &str) -> u64 {
        let mut s = lock(&self.seq);
        let n = s.entry(chat.to_string()).or_insert(0);
        *n += 1;
        // Dropping the sender cancels even a paused model call, keeping completed stages.
        lock(&self.queued).retain(|(c, _), _| c != chat);
        *n
    }

    fn is_current(&self, chat: &str, seq: u64) -> bool {
        lock(&self.seq).get(chat).copied() == Some(seq)
    }

    async fn wait_narrator_idle(&self) {
        let mut rx = self.narrating.subscribe();
        let _ = rx.wait_for(|busy| !*busy).await;
    }

    /* Narrator prompt */

    /// Picks where the history window starts. Keeps the saved start until the prompt passes
    /// SOFT_LIMIT, then cuts back to about TARGET in one go (more with long cards), starting on a
    /// player turn.
    async fn window(&self, s: &StoryIn, sys_tokens: usize, shared: bool, sole: bool) -> usize {
        let h = &s.history;
        let n = h.len();
        if n == 0 {
            return 0;
        }
        // Count backwards in batches. A long campaign only renders the tail, including
        // on the first open when no epoch has been saved. Remember the smaller cut
        // while checking whether the current epoch can still be kept.
        let saved = lock(&self.stories).get(&s.chat_id).epoch_start.clone();
        let saved = saved.and_then(|id| h.iter().rposition(|m| m.id == id));
        let floor = saved.unwrap_or(0);
        let commentary = compose::ooc_turn(s);
        // With long cards the instructions alone come near TARGET, and cutting back to it left
        // the storyteller no earlier scene at all: a cut always keeps some of the story.
        let target = TARGET.max((sys_tokens + SCENE_ROOM).min(SOFT_LIMIT - 1500));
        let mut total = sys_tokens;
        let mut cursor = n;
        let mut cut = None;
        'scan: while cursor > floor {
            let from = cursor.saturating_sub(48).max(floor);
            let segments = {
                let mut st = lock(&self.stories);
                let state = st.get(&s.chat_id);
                (from..cursor).map(|i| {
                    if !commentary && compose::is_commentary(h,i) { String::new() }
                    else if sole { story::render_whole(h, i, state) }
                    else { story::render_scene(h, i, state, shared) }
                }).collect::<Vec<_>>()
            };
            for count in self.segment_counts(&segments).await.into_iter().rev() {
                total += count;
                if total > target && cursor < n {
                    cut.get_or_insert(cursor);
                    if saved.is_none() || total > SOFT_LIMIT {
                        break 'scan;
                    }
                }
                cursor -= 1;
            }
        }
        if let Some(i) = saved.filter(|_| total <= SOFT_LIMIT) {
            return i;
        }
        let mut start = cut.unwrap_or(cursor);
        if start > 0 && let Some(j) = (start..n).find(|&j| h[j].role == "player") {
            start = j;
        }
        let mut st = lock(&self.stories);
        st.get(&s.chat_id).epoch_start = Some(h[start].id.clone());
        start
    }

    /// The narrator prompt: instructions and card, the history window, then how it ends.
    /// `turn` is what the referee resolved for the newest player message; its outcome opens that
    /// turn's GM note the first time the note is made, followed by the Codex lore and memories
    /// the searches found (`query` is the turn's search vector).
    async fn narrator_prompt(&self, s: &StoryIn, open: Open, turn: Option<&Resolved>, query: &Query) -> String {
        if open == Open::Reply && let Some(answer) = self.personal_answer(s,turn,query) {
            return answer;
        }
        let (threads, taken_for) = {
            let mut st = lock(&self.stories);
            let state = st.get(&s.chat_id);
            (state.threads_block.clone(), state.threads_epoch.clone())
        };
        let archivist = s.systems.archivist;
        let threads = if archivist { threads } else { String::new() };
        let mut sys = compose::turn("system", &compose::narrator_system_with(s, &threads));
        let sys_t = self.tokens(&sys).await;
        let shared = s.systems.world && s.systems.performer && !(open==Open::Reply && compose::ooc_turn(s))
            && self.world(&s.chat_id).and_then(|w|lock(&w).shared_scene()).unwrap_or(true);
        // With nobody else ever met, there's no one a confidence could reach by mistake.
        let sole = !shared && s.systems.world && self.world(&s.chat_id).and_then(|w| lock(&w).sole_company()).unwrap_or(false);
        let start = self.window(s, sys_t, shared, sole).await;
        let h = &s.history;
        // A new epoch (the window was cut, or this is the story's first prompt): the system turn
        // is being rebuilt anyway, so the threads are retaken as they stand now. Between cuts
        // the block never changes; what changes rides in each turn's GM note instead.
        let epoch = h.get(start).map(|m| m.id.clone());
        if epoch != taken_for {
            let fresh = match self.world(&s.chat_id) {
                Ok(w) if archivist => lock(&w).threads_block().unwrap_or_default(),
                _ => String::new(),
            };
            {
                let mut st = lock(&self.stories);
                let state = st.get(&s.chat_id);
                state.threads_block = fresh.clone();
                state.threads_epoch = epoch;
            }
            if fresh != threads {
                sys = compose::turn("system", &compose::narrator_system_with(s, &fresh));
            }
        }
        if open == Open::Reply && let Some(last) = h.last().filter(|m| m.role == "player" && !m.afterword) {
            let key = note_key(last);
            let refresh = lock(&self.stories).get(&s.chat_id).notes.get(&key).map(|n| n.refresh_memory);
            if refresh == Some(true) {
                let found = self.recall_for(s, start, turn.map(|t| t.recall.as_slice()).unwrap_or(&[]), query);
                if let Some(note) = lock(&self.stories).get(&s.chat_id).notes.get_mut(&key) {
                    note.append_memories(found.memories.iter());
                    note.text.truncate(note.text.trim_end().len());
                }
            } else if refresh.is_none() {
                // The turn's nudges: as resolving the turn routed them, or, with no world to
                // route anything into, all as words to the storyteller.
                let (nudged, directed) = match turn {
                    Some(t) => (t.nudge.clone(), t.directed),
                    None => {
                        let (this, kept) = self.nudges(s, queue::TURN, false).await;
                        (nudge::note(this.as_ref(), &kept, false, false), nudge::directed(this.as_ref(), &kept))
                    }
                };
                let found = self.recall_for(s, start, turn.map(|t| t.recall.as_slice()).unwrap_or(&[]), query);
                let mut st = lock(&self.stories);
                let state = st.get(&s.chat_id);
                let mut note = story::make_note(s, state, start, h.len() - 1, &found);
                let head: Vec<&str> = [turn.map(|t| t.note.trim()).unwrap_or(""), nudged.trim()].into_iter().filter(|t| !t.is_empty()).collect();
                if !head.is_empty() {
                    let head = head.join("\n");
                    note.text = if note.text.is_empty() { head } else { format!("{head}\n{}", note.text) };
                }
                note.directed = directed;
                state.notes.insert(key, note);
            }
        }
        // Where the fallen hero lies, for the epilogue: playtest 3's had the body found on the
        // quay when she died at the inn.
        // An epilogue for a story that reached an ending, with the player character alive: the
        // ending's name.
        let finale: Option<String> = if open == Open::Epilogue {
            self.world(&s.chat_id).ok().and_then(|w| {
                let w = lock(&w);
                if w.fate().map(|f| f.dead).unwrap_or(false) {
                    return None;
                }
                w.meta("ending").ok().flatten().and_then(|j| serde_json::from_str::<Value>(&j).ok()).map(|v| v["name"].as_str().unwrap_or("").to_string())
            })
        } else {
            None
        };
        let died_at = if open == Open::Epilogue && finale.is_none() {
            self.player_at(&s.chat_id).and_then(|l| self.world(&s.chat_id).ok().and_then(|w| lock(&w).location_name(l).ok()))
        } else {
            None
        };
        // A current view is a read of the world. Do not freeze it into older GM
        // notes where it could conflict with a later correction or a changed bond.
        let mut views = String::new();
        if open == Open::Reply && s.systems.world && s.systems.performer
            && let Some(last) = h.last().filter(|m| m.role == "player" && !m.afterword && !speech::is_ooc(&m.text))
            && let Ok(w) = self.world(&s.chat_id) {
            let w=lock(&w);
            let view = if shared {w.public_cast()} else {w.viewpoints(&compose::clean(&s.player.name), &last.text, &last.cue, &last.id)};
            match view {
                Ok(block) => views = block,
                Err(e) => eprintln!("[ai] personal recall failed: {e}"),
            }
        }
        if open == Open::Reply && s.systems.world
            && let Some(last) = h.last().filter(|m| m.role == "player" && !m.afterword && !speech::is_ooc(&m.text))
            && let Ok(w) = self.world(&s.chat_id) {
            match lock(&w).current_continuity(&last.id, shared) {
                Ok(cue) if !cue.is_empty() => views += &format!("\n{cue}"),
                Err(e) => eprintln!("[ai] scene continuity unavailable: {e}"),
                _ => {}
            }
        }
        let mut st = lock(&self.stories);
        let state = st.get(&s.chat_id);
        let mut p = String::with_capacity(64 * 1024);
        p.push_str(BOS);
        p.push_str(&sys);
        let commentary = compose::ooc_turn(s) && open == Open::Reply;
        let mut visible = h.iter().enumerate().skip(start).filter(|(i,_)| commentary || !compose::is_commentary(h,*i)).peekable();
        if visible.peek().is_some_and(|(_,m)| m.role != "player" && !m.epilogue && !m.opening) {
            p.push_str(&compose::story_start());
        }
        // A long talk after the end pushes the epilogue out, and its rules with it.
        let mut unruled = h[start.min(h.len())..].iter().any(|m| m.afterword) && !h[start.min(h.len())..].iter().any(|m| m.epilogue);
        for (i,m) in visible {
            if unruled && m.afterword && m.role == "player" {
                unruled = false;
                p.push_str(&compose::afterword_opening(&m.text));
            } else if !views.is_empty() && i+1==h.len() {
                let note = state.notes.get(&note_key(m)).map(|n| n.text.as_str()).unwrap_or("");
                if shared {
                    let note=privacy::shared_note(note);
                    p.push_str(&compose::cued_turn(&privacy::shared_text(h,i),&m.cue,&format!("{note}\n{views}")));
                } else {
                    p.push_str(&compose::cued_turn(&m.text,&m.cue,&format!("{note}\n{views}")));
                }
            } else {
                p.push_str(&if sole { story::render_whole(h,i,state) } else { story::render_scene(h,i,state,shared) });
            }
        }
        match open {
            Open::None => {}
            Open::Reply => {
                if h.last().is_none_or(|m| m.role != "player") {
                    p.push_str(&compose::player_turn("", ""));
                } else if !commentary && !compose::has_cast(s) && let Some(m) = h.last()
                    && !m.afterword && m.cue.is_empty() && m.nudge.is_empty() && s.kept.is_empty() && !m.text.trim().is_empty() {
                    compose::anchor_reply(&mut p);
                }
                p.push_str(MODEL_OPEN);
            }
            Open::Epilogue => {
                p.push_str(&match &finale {
                    Some(name) => compose::finale_request(Some(name.as_str())),
                    None => compose::epilogue_request(died_at.as_deref()),
                });
                p.push_str(MODEL_OPEN);
            }
            Open::NewLife => {
                p.push_str(&compose::new_life_request());
                p.push_str(MODEL_OPEN);
            }
        }
        st.save(&s.chat_id);
        p
    }

    /// A direct recollection needs one listener's evidence. Never feed this
    /// request the raw transcript, other cast members, biography, threads, or lore.
    fn personal_answer(&self, s:&StoryIn, turn:Option<&Resolved>,query:&Query)->Option<String> {
        let last = s.history.last()?;
        if !speech::dialogue_question(&last.text) {return None}
        let key = note_key(last);
        let note = self.dialogue_note(s, turn)?;
        if note.text.contains("<outcome>") { return None }
        let world=self.world(&s.chat_id).ok()?;
        let w=lock(&world);
        let name=w.question_speaker(&last.text,&last.cue).ok()??;
        let view=w.viewpoints_for(&compose::clean(&s.player.name),&last.text,&last.cue,&last.id,query.personal()).ok()?;
        drop(w);
        if view.is_empty() {return None}
        let mut st=lock(&self.stories);
        st.get(&s.chat_id).notes.entry(key).or_insert(note).isolated=true;
        st.save(&s.chat_id);
        Some(compose::personal_answer(s,&name,&last.text,&view))
    }

    /* Narrator slot ownership */

    /// Only the speculative, zero-output request runs here. The real
    /// narrator always submits its complete prompt, even after a cache miss.
    async fn warm_narrator(&self, chat: &str, seq: u64, prompt: String, mut interrupted: watch::Receiver<()>) {
        let fill = self.gpu.run(queue::THREADS, "narrator warmup", || async {
            let Ok(slot) = self.slot0.owner.try_lock() else { return Ok(()) };
            if slot.as_deref() != Some(chat) || !self.is_current(chat, seq)
                || self.engine.narrator.is_offline() || api::narrating()
                || self.engine.narrator.relaunches() != self.slot0_launch.load(std::sync::atomic::Ordering::SeqCst)
            {
                return Ok(());
            }
            self.slot0.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
            let body = json!({ "prompt": prompt, "id_slot": SLOT_NARRATOR, "cache_prompt": true, "n_predict": 0 });
            llama::complete(&self.http, &self.engine.narrator, body).await.map(|_| ())
        });
        // Drop both the HTTP future and its queue registration. A stale
        // cache fill must never resume over the next turn's cache.
        tokio::select! {
            biased;
            _ = interrupted.changed() => {}
            result = fill => if let Err(e) = result {
                eprintln!("[ai] narrator warmup failed: {e}");
            }
        }
    }

    async fn save_slot(&self, chat: &str) {
        // Online Only: there's no local cache to keep.
        if self.engine.narrator.is_offline() {
            return;
        }
        // All writers and saves hold the owner lock. A close followed by
        // switching stories or shutdown should write the same slot only once.
        if !self.slot0.dirty.load(std::sync::atomic::Ordering::Relaxed)
            || self.engine.narrator.relaunches() != self.slot0_launch.load(std::sync::atomic::Ordering::SeqCst) { return; }
        let file = kv_file(chat);
        match llama::slot_file(&self.http, &self.engine.narrator, SLOT_NARRATOR, "save", &file).await {
            // An empty slot (narration on the API, or the pool purged it) would overwrite the
            // story's last good cache with nothing: saves "done in 1 ms" did (friend's logs,
            // Dec 2026). Nothing worth keeping, nothing kept.
            Ok(0) => {
                let _ = fs::remove_file(self.paths.kv_dir().join(&file));
            }
            Ok(_) => {
                self.slot0.dirty.store(false, std::sync::atomic::Ordering::Relaxed);
                self.prune_kv();
            }
            Err(e) => eprintln!("[ai] slot save failed: {e}"),
        }
    }

    /// Keeps the four most recent saved caches (a few hundred MB each).
    fn prune_kv(&self) {
        let Ok(dir) = fs::read_dir(self.paths.kv_dir()) else { return };
        let mut files: Vec<_> = dir
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "bin"))
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.0));
        for (_, p) in files.into_iter().skip(4) {
            let _ = fs::remove_file(p);
        }
    }

    /// Makes sure the narrator slot holds this story's cache: saves whoever was there, restores
    /// this story's saved cache if there is one.
    async fn claim_slot(&self, slot: &mut Option<String>, chat: &str) {
        // The server was started over after a crash: its slots are empty, whatever slot0 says,
        // so this story's saved cache is restored rather than taken as already there.
        let launch = self.engine.narrator.relaunches();
        if self.slot0_launch.swap(launch, std::sync::atomic::Ordering::SeqCst) != launch {
            *slot = None;
            self.interpreter_warm.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        if slot.as_deref() == Some(chat) {
            return;
        }
        if let Some(other) = slot.take() {
            self.save_slot(&other).await;
        }
        let file = kv_file(chat);
        // With narration on the API, a restored cache would only sit in the shared pool.
        if !api::narrating() && self.paths.kv_dir().join(&file).is_file() && let Err(e) = llama::slot_file(&self.http, &self.engine.narrator, SLOT_NARRATOR, "restore", &file).await {
            eprintln!("[ai] slot restore failed, rebuilding: {e}");
        }
        self.slot0.dirty.store(false, std::sync::atomic::Ordering::Relaxed);
        *slot = Some(chat.to_string());
    }

    pub async fn shutdown(&self) {
        let active: Vec<String> = lock(&self.active).values().cloned().collect();
        for j in active {
            self.cancel(&j);
        }
        let slot = tokio::time::timeout(Duration::from_secs(3), self.slot0.lock()).await;
        if let Ok(slot) = slot && let Some(chat) = slot.clone() {
            let _ = tokio::time::timeout(Duration::from_secs(20), self.save_slot(&chat)).await;
        }
        self.engine.stop();
    }

    /* World and memory */

    /// The story's world database, opened on first use. A deleted story stays deleted: opening
    /// its database would bring the file right back.
    fn world(&self, chat: &str) -> Result<Arc<StdMutex<World>>, String> {
        if lock(&self.dead).contains(chat) {
            return Err("the story is in the bin, or is being brought back from a backup".into());
        }
        let mut map = lock(&self.worlds);
        if let Some(w) = map.get(chat) {
            return Ok(w.clone());
        }
        let id: String = chat.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        let world = World::open(&self.paths.world_db(&id))?;
        if let Ok(meta) = fs::metadata(&self.paths.embed_model) {
            let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
            let file = crate::setup::memory_name(&self.paths.embed_model);
            world.use_encoder(&format!("retrieval-v1:{file}:{}:{modified}", meta.len()))?;
        }
        let w = Arc::new(StdMutex::new(world));
        map.insert(chat.to_string(), w.clone());
        Ok(w)
    }

    /// Makes a new save with `make`. One that fails partway leaves nothing behind.
    fn new_save(&self, chat: &str, make: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let made = make();
        if made.is_err() {
            lock(&self.worlds).remove(chat);
            lock(&self.stories).remove(chat);
            let _ = fs::remove_dir_all(self.paths.story_dir(chat));
        }
        made
    }

    /// `replot`: whether its hidden plot changes on the way (World::enter_setting).
    fn copy_story(&self, from: &str, to: &str, replot: bool) -> Result<(), String> {
        // A story never opened (a chat log from another app) has no world yet. It gets one, in
        // the setting, when it's played.
        if self.paths.world_db(from).exists() {
            let old = self.world(from)?;
            lock(&old).fork(&self.paths.world_db(to))?;
            let new = self.world(to)?;
            lock(&new).enter_setting(replot)?;
        }
        lock(&self.stories).copy(from, to);
        Ok(())
    }

    fn fate(&self, chat: &str) -> Result<Fate, String> {
        let world = self.world(chat)?;
        let w = lock(&world);
        w.fate()
    }

    /// The fate with who of the story's cast is away (World::away_of) and who else who matters is
    /// here (World::people_here), for the play screen's portraits. Never fails: with no world to
    /// ask, nobody is away and nobody else is here.
    fn with_away(&self, s: &StoryIn, fate: Fate) -> Fate {
        self.away_among(&s.chat_id, cast_names(s).as_deref(), fate)
    }

    /// with_away for a story already handed on: its chat and cast_names.
    fn away_among(&self, chat: &str, names: Option<&[String]>, mut fate: Fate) -> Fate {
        let Some(names) = names else { return fate };
        let (away, here) = match self.world(chat) {
            Ok(w) => {
                let w = lock(&w);
                let away = w.away_of(names).unwrap_or_else(|e| {
                    eprintln!("[ai] couldn't tell who of the cast is away: {e}");
                    Vec::new()
                });
                // The cast are there already; anyone else who matters and is here joins them.
                let here: Vec<String> = w
                    .people_here()
                    .unwrap_or_else(|e| {
                        eprintln!("[ai] couldn't tell who is here: {e}");
                        Vec::new()
                    })
                    .into_iter()
                    .filter(|n| !names.iter().any(|c| crate::world::party::same_person(n, c)))
                    .collect();
                (away, here)
            }
            Err(_) => (Vec::new(), Vec::new()),
        };
        fate.away = Some(away);
        fate.here = Some(here);
        fate
    }

    /// Brings the world in line with the messages on screen: undoes deleted turns, stashes the
    /// version being rerolled, swaps versions when the player cycles, forgets deleted memories.
    /// Only call while holding the narrator slot lock.
    fn sync_world(&self, s: &StoryIn) -> Result<Fate, String> {
        let world = self.world(&s.chat_id)?;
        let mut w = lock(&world);
        let live: Vec<Live> = s
            .history
            .iter()
            .map(|m| Live { id: m.id.clone(), variant: if m.role == "narrator" { story::variant(&m.text) } else { String::new() } })
            .collect();
        let report = w.sync_as(&live, s.reroll_of.as_deref(), s.reworded.as_deref())?;
        w.card_meters(&s.meters)?;
        // Only an explicit pause may skip history. A missing or failed first
        // reading must start at the beginning, even if many turns superseded it.
        if (!s.systems.world || !s.systems.archivist)
            && let Some(reply) = s.history.last().filter(|m| m.role == "narrator")
        {
            let mark = format!("{}:{}", reply.id, story::variant(&reply.text));
            if w.meta("threads_upto")?.as_deref() != Some(&mark) {
                w.set_meta("threads_upto", &mark)?;
            }
        }
        // Reconcile passages against the live transcript in sync_memory. Undo can
        // include still-visible turns later in the journal than the removed one.
        if report.reworded {
            eprintln!("[ai] world sync: the newest reply was reworded, what happened stays");
        }
        if !report.undone.is_empty() || !report.stashed.is_empty() || !report.restored.is_empty() {
            eprintln!("[ai] world sync: undid {}, stashed {}, restored {}", report.undone.len(), report.stashed.len(), report.restored.len());
        }
        let fate = w.fate()?;
        drop(w);
        if let Some(last) = s.history.last().filter(|m| m.role == "player") {
            let mut st = lock(&self.stories);
            let state = st.get(&s.chat_id);
            let prefix = format!("{}:", last.id);
            let key = note_key(last);
            state.notes.retain(|k, _| !k.starts_with(&prefix) || k == &key);
            drop(st);
            self.sync_memory(s)?;
        }
        Ok(fate)
    }

    /// Reconcile both halves of every exchange before recall, even when the embedder
    /// is unavailable. Only changed turns need cleaning, splitting and SQLite writes.
    fn sync_memory(&self, s: &StoryIn) -> Result<(), String> {
        let name = compose::clean(&s.player.name);
        let mut sources = Vec::new();
        let mut pairs = Vec::new();
        for (i, reply) in s.history.iter().enumerate() {
            if reply.role != "narrator" || reply.afterword || prose::planning(&reply.text) {
                continue;
            }
            let player = i.checked_sub(1).map(|j| &s.history[j]).filter(|m| m.role == "player");
            if player.is_some_and(|m| m.afterword || speech::is_ooc(&m.text)) {
                continue;
            }
            let player = player.filter(|m| !m.text.trim().is_empty());
            // Re-index only sensitive legacy passages. The original text still
            // determines edit identity, even when two whispers look alike in public.
            let private = speech::private_exchange(&reply.text) || player.is_some_and(|m| speech::private_exchange(&m.text));
            let skip = player.is_some_and(|m| m.text.lines().any(|line| line.trim_start().get(..10).is_some_and(|p| p.eq_ignore_ascii_case("time skip "))));
            let format = if prose::without_intro(&reply.text) != reply.text { 4 } else if skip { 3 } else if private { 2 } else { 1 };
            let revision = format!("{format}:{}:{}", player.map(|m| story::variant(&m.text)).unwrap_or_default(), story::variant(&reply.text));
            // The newest reply is stamped with the story's time as it stands, and so is one the
            // player answered before it was ever indexed: nothing has moved the clock since.
            let newest = i + 1 == s.history.len() || (i + 2 == s.history.len() && s.history[i + 1].role == "player");
            let latest = newest && s.reworded.as_deref() != Some(reply.id.as_str());
            sources.push(memory::Source { turn: &reply.id, revision, latest });
            pairs.push((player, i));
        }
        let world = self.world(&s.chat_id)?;
        let told = |word: &str| s.history.iter().map(|m| &m.text).chain(s.cards().map(|c| &c.description)).chain([&s.player.description]).any(|t| t.to_lowercase().contains(word));
        lock(&world).mend_items(told)?.iter().for_each(|n| eprintln!("[world] {}: {n}", s.chat_id));
        let changed = lock(&world).sync_passages(&sources, |i| {
            let (player, j) = pairs[i];
            let clean = |k: usize| compose::clean(&privacy::shared_text(&s.history, k));
            let text = player.map(|_| clean(j-1)).map(|s| s.lines()
                .filter(|line| !line.trim_start().to_ascii_lowercase().starts_with("time skip "))
                .collect::<Vec<_>>().join("\n"));
            memory::passages(text.as_deref().map(|t| (name.as_str(), t)), &clean(j))
        })?;
        if !changed.is_empty() {
            let mut st = lock(&self.stories);
            st.get(&s.chat_id).invalidate_memories(&changed);
            st.save(&s.chat_id);
        }
        Ok(())
    }

    /// Only fill missing vectors. The row and text must still match when inference ends.
    async fn embed_pending(&self, chat: &str, seq: u64) -> Result<(), String> {
        if self.engine.embedder.is_offline() || !self.is_current(chat, seq) {
            return Ok(());
        }
        let world = self.world(chat)?;
        while self.is_current(chat, seq) {
            let pending = retry_busy(|| lock(&world).pending_passages(EMBED_BATCH)).await?;
            if pending.is_empty() {
                break;
            }
            let texts: Vec<_> = pending.iter().map(|(_, t)| t.clone()).collect();
            let vectors = retry3("memory embedding", || self.embed(&texts, false)).await?;
            for ((id, text), v) in pending.iter().zip(vectors) {
                retry_busy(|| lock(&world).set_memory_vector(*id, text, &v)).await?;
            }
        }
        if self.is_current(chat,seq) {
            let pending=lock(&world).pending_personal(EMBED_BATCH)?;
            if !pending.is_empty(){
                let texts=pending.iter().map(|(_,text)|text.clone()).collect::<Vec<_>>();
                let vectors=self.embed(&texts,false).await?;
                if self.is_current(chat,seq){
                    let w=lock(&world);
                    let tx=w.tx()?;
                    for ((id,text),vec) in pending.iter().zip(vectors){w.index_personal(*id,text,&vec)?;}
                    tx.commit().map_err(crate::world::err)?;
                }
            }
        }
        Ok(())
    }

    /// Keeps the story's Codex index in step with the card's entries and embeds what's new or
    /// edited (keywords as the title, the description as the text), a small batch at a time.
    /// Until an entry is embedded it can still fire by keyword.
    async fn index_codex(&self, s: &StoryIn) -> Result<(), String> {
        // Online Only has no embedder: Codex entries fire by their keywords alone.
        if self.engine.embedder.is_offline() {
            return Ok(());
        }
        if s.codex.is_empty() && !lock(&self.worlds).contains_key(&s.chat_id) {
            return Ok(());
        }
        {
            let mut busy = lock(&CODEX_INDEXING);
            if !busy.get_or_insert_with(Default::default).insert(s.chat_id.clone()) {
                return Ok(());
            }
        }
        let result = async {
            let entries = codex_rows(s);
            let world = self.world(&s.chat_id)?;
            let mut stored = 0;
            loop {
                let pending = retry_busy(|| lock(&world).sync_codex(&entries, EMBED_BATCH)).await?;
                if pending.is_empty() {
                    break;
                }
                let docs: Vec<(String, String)> = pending.iter().map(|p| (p.keywords.clone(), p.description.clone())).collect();
                let vecs = retry3("codex embedding", || self.embed_docs(&docs)).await?;
                let n = retry_busy(|| {
                    let w = lock(&world);
                    let mut n = 0;
                    for (p, v) in pending.iter().zip(&vecs) {
                        if w.set_codex_vector(p, v)? {
                            n += 1;
                        }
                    }
                    Ok(n)
                })
                .await?;
                stored += n;
                if n == 0 {
                    break; // all of them changed meanwhile; the next pass picks them up
                }
            }
            if stored > 0 {
                eprintln!("[ai] codex indexed {stored} entr{}", if stored == 1 { "y" } else { "ies" });
            }
            Ok(())
        }
        .await;
        if let Some(busy) = lock(&CODEX_INDEXING).as_mut() {
            busy.remove(&s.chat_id);
        }
        result
    }

    /// The newest player turn's search vector, when it still needs a GM note. Runs alongside the
    /// interpreter (the embedder is on the CPU, the interpreter on the GPU), so it costs no wait.
    async fn turn_query(&self, s: &StoryIn) -> Query {
        let Some(last) = s.history.last().filter(|m| m.role == "player" && !m.afterword && !m.text.trim().is_empty()) else { return Query::default() };
        if lock(&self.stories).get(&s.chat_id).notes.get(&note_key(last)).is_some_and(|n| !n.refresh_memory) {
            return Query::default();
        }
        // Online Only: keywords only, every turn.
        if self.engine.embedder.is_offline() {
            return Query::default();
        }
        let personal=s.systems.world && s.systems.performer && speech::dialogue_question(&last.text) &&
            !speech::confided(&last.text) && !speech::written_exchange(&last.text) && self.world(&s.chat_id).is_ok_and(|w|{
                let w=lock(&w);
                w.question_speaker(&last.text,&last.cue).ok().flatten().is_some() &&
                w.db.query_row("SELECT EXISTS(SELECT 1 FROM personal_vectors)",[],|r|r.get::<_,bool>(0)).unwrap_or(false)
            });
        if !personal && s.systems.world && s.systems.performer && (speech::dialogue_question(&last.text) || speech::confided(&last.text)) {
            // Nobody's global transcript can answer for them. Only a mixed
            // scene might still use a semantic lore search.
            if s.codex.is_empty() || (last.nudge.is_empty() && s.kept.is_empty()
                && self.world(&s.chat_id).is_ok_and(|w| lock(&w).question_speaker(&last.text, &last.cue).ok().flatten().is_some())) {
                return Query::default();
            }
        }
        let started = std::time::Instant::now();
        let text = if personal {last.text.clone()} else {query_text(s)};
        let vec = match self.embed(std::slice::from_ref(&text), true).await {
            Ok(mut v) => v.pop(),
            Err(e) => {
                eprintln!("[ai] search embedding failed, keywords only this turn: {e}");
                return Query::default();
            }
        };
        let base = match &vec {
            Some(v) => self.baseline(v).await,
            None => None,
        };
        eprintln!("[ai] search embedding {}ms", started.elapsed().as_millis());
        Query { vec, base }
    }

    /// How close the query sits to plain, empty story lines (see ANCHORS).
    async fn baseline(&self, q: &[f32]) -> Option<f32> {
        let cached = lock(&ANCHOR_VECS).clone();
        let anchors = match cached {
            Some(a) => a,
            None => {
                let texts: Vec<String> = ANCHORS.iter().map(|t| t.to_string()).collect();
                let a = self.embed(&texts, false).await.ok()?;
                *lock(&ANCHOR_VECS) = Some(a.clone());
                a
            }
        };
        anchors.iter().map(|a| memory::cosine(q, a)).reduce(f32::max)
    }

    /// Runs the newest turn's searches and keeps only what's relevant: Codex entries that match
    /// by meaning (exact keyword hits are added by the note whatever happens here) and memory
    /// passages from before the window. Without a search vector (the embedder is down), memory
    /// falls back to the player's words and the interpreter's terms. Never fails the turn.
    fn recall_for(&self, s: &StoryIn, start: usize, terms: &[String], q: &Query) -> story::Recalled {
        let mut found = story::Recalled::default();
        let Some(last) = s.history.len().checked_sub(1) else { return found };
        let (codex_seen, memories_seen) = {
            let mut st = lock(&self.stories);
            story::in_view(s, st.get(&s.chat_id), start, last)
        };
        let world = match self.world(&s.chat_id) {
            Ok(w) => w,
            Err(_) => return found,
        };
        let w = lock(&world);
        let scan = story::scan_text(s, last);
        if !s.codex.is_empty() {
            // Keeps the keyword index current even before new entries are embedded.
            if let Err(e) = w.sync_codex(&codex_rows(s), 0) {
                eprintln!("[ai] codex sync failed: {e}");
            }
            if q.vec.is_some() {
                match w.search_codex(&scan, q.vec.as_deref(), 12) {
                    Ok(hits) => {
                        found.codex = hits
                            .into_iter()
                            .filter(|h| relevant(h.sim, h.keyword, q.base) && !codex_seen.contains(&h.entry))
                            .take(MAX_CODEX_BY_MEANING)
                            .map(|h| h.entry)
                            .collect()
                    }
                    Err(e) => eprintln!("[ai] codex search failed: {e}"),
                }
            }
        }
        // In a directed exchange use only that listener's personal retrieval, even
        // if a global passage is a much closer semantic match. In company, only what
        // happened in the open can come back: whoever was there knows it too.
        let company = s.systems.world && s.systems.performer && w.shared_scene().unwrap_or(true);
        if s.systems.world && s.systems.performer {
            let text = &s.history[last].text;
            let focused = w.focus_listener(text, &s.history[last].cue).is_ok_and(|id| id.is_some());
            if speech::confided(text) || (speech::dialogue_question(text) && focused) || (!company && (focused || speech::dialogue_question(text))) {
                return found;
            }
        }

        let visible: std::collections::HashSet<String> = s.history[start.min(last)..].iter().map(|m| m.id.clone()).collect();
        let words = format!("{}\n{}", terms.join(" "), s.history[last].text);
        let limit = if q.vec.is_some() { MAX_MEMORIES } else { 2 };
        match w.recall_unseen(&words, q.vec.as_deref(), 40, &visible, &memories_seen) {
            Ok(hits) => {
                if hits.is_empty() { return found; }
                let positions: std::collections::HashMap<_, _> = s.history.iter().enumerate().map(|(i,m)| (m.id.as_str(), i)).collect();
                let shared = |turn: &str| positions.get(turn).is_some_and(|&i| privacy::open(&s.history, i));
                let answer = distinct_answer(&s.history[last].text, &hits, q.base);
                let mut picked = Vec::new();
                let mut chars = 0;
                for h in hits {
                    let key = format!("{}/{}", h.turn, h.kind);
                    let ok = if h.sim.is_some() && q.base.is_some() { relevant(h.sim, h.keyword, q.base) } else { h.keyword };
                    if (!ok && answer != Some(h.id)) || memories_seen.contains(&key) || chars + h.text.len() > MEMORY_NOTE_CHARS {
                        continue;
                    }
                    if picked.iter().any(|(_, previous): &(String, memory::Hit)| previous.text == h.text) || (company && !shared(&h.turn)) {
                        continue;
                    }
                    chars += h.text.len();
                    picked.push((key, h));
                    if picked.len() == limit {
                        break;
                    }
                }
                picked.sort_by_cached_key(|(_, h)| (h.at, positions.get(h.turn.as_str()).copied().unwrap_or(usize::MAX), h.id));
                found.memories = picked
                    .into_iter()
                    .map(|(key, h)| story::Memory { key, when: h.when(), shared: shared(&h.turn), place: h.place, text: h.text })
                    .collect();
            }
            Err(e) => eprintln!("[ai] memory search failed: {e}"),
        }
        if !found.codex.is_empty() || !found.memories.is_empty() {
            eprintln!("[ai] recalled {} codex by meaning, {} memor{}", found.codex.len(), found.memories.len(), if found.memories.len() == 1 { "y" } else { "ies" });
        }
        found
    }

    /* The player's turn */

    /// A structured job: one model call, parsed into its answer type, all retried together. The
    /// body is rebuilt every attempt: the same seed would regenerate the same broken answer.
    async fn ask<T: serde::de::DeserializeOwned>(&self, prio: u8, label: &str, body: impl Fn() -> Value) -> Result<T, String> {
        self.ask_text(prio, label, body).await.map(|(v, _)| v)
    }

    /// `ask`, also giving back the answer as the model wrote it, for jobs that carry on from it.
    /// An answer cut off by its token budget can never be valid JSON, and asking again with the
    /// same budget cuts it off at the same spot three times over: each try after a cut gets half
    /// again as much room.
    async fn ask_text<T: serde::de::DeserializeOwned>(&self, prio: u8, label: &str, body: impl Fn() -> Value) -> Result<(T, String), String> {
        let cuts = std::sync::atomic::AtomicU64::new(0);
        retry3(label, || async {
            let grow = cuts.load(std::sync::atomic::Ordering::Relaxed);
            let (text, cut) = self
                .gpu
                .run(prio, label, || {
                    let mut b = body();
                    if let Some(n) = b["n_predict"].as_u64().filter(|_| grow > 0) {
                        b["n_predict"] = json!(n + n * grow / 2);
                    }
                    llama::complete_full(&self.http, &self.engine.narrator, b)
                })
                .await?;
            match serde_json::from_str::<T>(text.trim()) {
                Ok(v) => Ok((v, text)),
                Err(_) if cut => {
                    cuts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    Err(format!("{label} ran out of room before it finished"))
                }
                Err(e) => Err(format!("{label} answer wasn't valid: {e}")),
            }
        })
        .await
    }

    /// `ask`, also saying how sure the model was of the words that decide the answer
    /// (interpret::confidence), from the token probabilities llama-server reports. None when
    /// that can't be told.
    async fn ask_scored<T: serde::de::DeserializeOwned>(&self, prio: u8, label: &str, body: impl Fn() -> Value) -> Result<(T, Option<f64>), String> {
        let cuts = std::sync::atomic::AtomicU64::new(0);
        retry3(label, || async {
            let grow = cuts.load(std::sync::atomic::Ordering::Relaxed);
            let (text, cut, tokens) = self
                .gpu
                .run(prio, label, || {
                    let mut b = body();
                    if let Some(n) = b["n_predict"].as_u64().filter(|_| grow > 0) {
                        b["n_predict"] = json!(n + n * grow / 2);
                    }
                    llama::complete_scored(&self.http, &self.engine.narrator, b)
                })
                .await?;
            match serde_json::from_str::<T>(text.trim()) {
                Ok(v) => Ok((v, interpret::confidence(&text, &tokens))),
                Err(_) if cut => {
                    cuts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    Err(format!("{label} ran out of room before it finished"))
                }
                Err(e) => Err(format!("{label} answer wasn't valid: {e}")),
            }
        })
        .await
    }

    /// What the player attempts, read as carefully as the turn calls for (interpret.rs):
    /// 1. one reading, with how sure the model was of its deciding words;
    /// 2. unsure and risky (a trip, money, a fight, time): two more readings, and the one most
    ///    agree on is kept, or with no majority the one that does the least;
    /// 3. words in the turn that the reading has nothing for ("sleep" and no rest): one more
    ///    reading asked about just those, and only what it finds for them is added.
    ///
    /// Most turns are one call. Every step is in the session log.
    async fn interpret(&self, s: &StoryIn, scene: &crate::world::resolve::Scene, text: &str, said: &[String]) -> Result<Intent, String> {
        let deed = speech::without(text);
        let state = scene.to_json();
        let prompt = compose::interpreter_request(s, &state, text, said, &[]);
        let (first, sure) = self.ask_scored::<Intent>(queue::TURN, "interpreter", || profiles::interpreter(&prompt, 400, 0.1, scene.schema())).await?;
        let mut reading = first;
        let mut voted = false;
        if let Some(c) = sure {
            eprintln!("[ai] interpreter confidence {c:.2}");
        }
        if interpret::risky_in_scene(&reading, scene) && sure.is_some_and(|c| c < interpret::CONFIDENT) {
            let mut readings = vec![reading];
            for _ in 1..interpret::VOTES {
                match self.ask::<Intent>(queue::TURN, "interpreter vote", || profiles::interpreter(&prompt, 400, interpret::VOTE_TEMPERATURE, scene.schema())).await {
                    Ok(r) => readings.push(r),
                    Err(e) => eprintln!("[ai] an interpreter vote failed: {e}"),
                }
            }
            if readings.len() > 1 {
                let (kept, why) = interpret::vote(readings, scene);
                eprintln!("[ai] interpreter was unsure, voted: {why}");
                reading = kept;
                voted = true;
            } else {
                reading = readings.swap_remove(0);
            }
        }
        let looks = interpret::second_look(&deed, scene, &reading, voted);
        if !looks.is_empty() {
            let asked: Vec<_> = looks.iter().map(|l| prompts::live(l.question())).collect();
            let questions: Vec<&str> = asked.iter().map(|q| &**q).collect();
            eprintln!("[ai] interpreter second look: {}", questions.join(" "));
            let again = compose::interpreter_request(s, &state, text, said, &questions);
            match self.ask::<Intent>(queue::TURN, "interpreter second look", || profiles::interpreter(&again, 400, 0.1, scene.schema())).await {
                Ok(a) => {
                    let before = reading.actions.len() + usize::from(reading.travel.is_some());
                    reading = interpret::merge_look(reading, a, &looks);
                    let after = reading.actions.len() + usize::from(reading.travel.is_some());
                    eprintln!("[ai] second look {}", if after > before { "added to the reading" } else { "changed nothing" });
                }
                Err(e) => eprintln!("[ai] the second look failed, keeping the first reading: {e}"),
            }
        }
        Ok(reading)
    }

    /* Story setup */

    /// The version of the story's opening, while the story hasn't really begun: the first
    /// narrator message with nothing after it but, at most, the player's first turn. None once
    /// it's under way, for a New Life (its world is the last life's), or with no introduction.
    fn fresh_opening(s: &StoryIn) -> Option<String> {
        if s.legacy.is_some() {
            return None;
        }
        s.history.first().filter(|m| m.role == "narrator" && !m.opening && !m.epilogue && !m.text.trim().is_empty())?;
        let rest = &s.history[1..];
        let unplayed = rest.is_empty() || (rest.len() == 1 && rest[0].role == "player");
        unplayed.then(|| Self::opening_mark(s))
    }

    /// What a world was set up from: the introduction, and the player's first turn answering it
    /// when there is one (the Cartographer reads both, compose::cartographer_start_prompt), so
    /// editing that first turn before its reply builds the world again from the new words. Just
    /// the introduction reads as it always did, so worlds set up before this keep their mark.
    fn opening_mark(s: &StoryIn) -> String {
        let Some(first) = s.history.first().filter(|m| m.role == "narrator") else { return String::new() };
        match s.history.get(1).filter(|m| m.role == "player" && !m.afterword && !m.text.trim().is_empty()) {
            Some(reply) => story::variant(&format!("{}\u{1}{}", first.text, reply.text)),
            None => story::variant(&first.text),
        }
    }

    /// A card can open several ways, and the player may flip between its introductions (or edit
    /// one, or their first turn) before the first reply. The world is only set up once the player
    /// answers (ai_prewarm), from the opening and answer on screen then; one set up from another
    /// (a first turn edited and sent again, or a world set up before the introduction was
    /// answered, as WUPI once did) is dropped here, and setup builds it again from what's really
    /// there. Without this the engine stood the player in the first introduction's tavern while
    /// the story began on the second one's forest road. Only call while holding the narrator
    /// slot lock. True when the world was started over.
    fn restart_if_reopened(&self, s: &StoryIn) -> Result<bool, String> {
        let Some(mark) = Self::fresh_opening(s) else { return Ok(false) };
        let world = self.world(&s.chat_id)?;
        {
            let mut w = lock(&world);
            match w.meta("opening")? {
                Some(old) if old != mark => {}
                _ => return Ok(false),
            }
            w.set_turn("", "")?;
            w.start_over()?;
        }
        lock(&self.building).retain(|(c, _), _| c != &s.chat_id);
        lock(&self.used).remove(&s.chat_id);
        lock(&self.queued).retain(|(c, _), _| c != &s.chat_id);
        let mut st = lock(&self.stories);
        let state = st.get(&s.chat_id);
        state.notes.clear();
        state.choices.clear();
        state.threads_block.clear();
        state.threads_epoch = None;
        st.save(&s.chat_id);
        eprintln!("[ai] the story opens differently now: its world starts over from this opening");
        Ok(true)
    }

    fn crafter(prompt: &str) -> Value {
        profiles::data(SLOT_MISC, prompt, 600, 0.3, build::sheet_schema())
    }

    /// What the first turn needs and the player's answer can't change, done while they read the
    /// introduction and type: the fixed instructions of the jobs that turn runs, read into their
    /// slots; the player's sheet; where the cards' people stand with them; and the place the
    /// story opens in, which the answer may still move (start_ahead).
    ///
    /// WUPI once built all of it before the answer and did it over for every introduction the
    /// player flipped to. This waits for one to stay on screen, writes nothing to the world but
    /// the reading of the bonds (kept with the words it was read from), keeps what it made by the
    /// exact request, and gives way to anything the player does.
    async fn read_ahead(self: Arc<Self>, s: Arc<StoryIn>, seq: u64) {
        tokio::time::sleep(SETTLED).await;
        let sys = &s.systems;
        self.settle_slot(&s.chat_id, seq, SLOT_BUILDER, "cartographer warmup", compose::cartographer_prefix(&s)).await;
        if self.is_current(&s.chat_id, seq) {
            self.clone().start_ahead(&s);
        }
        let description = compose::clean(&s.player.description);
        if !description.is_empty() || compose::player_described(&s) {
            let prompt = compose::crafter_prompt(&s, &compose::clean(&s.player.name), &description);
            if !lock(&self.sheets).contains_key(&prompt) {
                let made = self
                    .gpu
                    .run(queue::PREFETCH, "crafter ahead", || async {
                        if !self.is_current(&s.chat_id, seq) {
                            return Err("the story moved on".to_string());
                        }
                        llama::complete(&self.http, &self.engine.narrator, Self::crafter(&prompt)).await
                    })
                    .await;
                // Anything but a whole answer: the first turn asks for it as it always did.
                if let Some(sh) = made.ok().and_then(|t| serde_json::from_str::<SheetIn>(t.trim()).ok()) {
                    let mut kept = lock(&self.sheets);
                    if kept.len() >= SHEETS_MAX {
                        kept.clear();
                    }
                    kept.insert(prompt, sh);
                }
            }
        }
        if sys.performer
            && self.is_current(&s.chat_id, seq)
            && let Err(e) = self.read_bonds(&s, queue::PREFETCH, Some(seq)).await
        {
            eprintln!("[ai] couldn't read the bonds ahead: {e}");
        }
        self.settle_slot(&s.chat_id, seq, engine::SLOT_BUILDER_B, "cartographer warmup", compose::cartographer_prefix(&s)).await;
        if sys.tracker {
            self.settle_slot(&s.chat_id, seq, engine::SLOT_TRACKER, "tracker warmup", compose::tracker_prefix(&s)).await;
        }
        if sys.performer {
            self.settle_slot(&s.chat_id, seq, engine::SLOT_PERFORMER, "performer warmup", compose::performer_prefix(&s)).await;
        }
    }

    /// The names of the places a story already has, while its player stands nowhere yet: its
    /// opening place is still to be made.
    fn unopened(&self, chat: &str) -> Option<Vec<String>> {
        let world = self.world(chat).ok()?;
        let w = lock(&world);
        match w.player().ok()? {
            Some(p) if w.entity_location(p).ok()?.is_some() => None,
            _ => w.known_place_names(30).ok(),
        }
    }

    /// Builds the place the story opens in, in the background: from its introduction, when that
    /// says where it is, or from the first turn the player is typing (`s` ends on it, unsent),
    /// when that turn sets the scene itself. Nothing is written to the world: the first turn
    /// takes it (take_start), even half written, or drops it. It was the longest wait of a story
    /// by far, 10 to 20 seconds, while the GPU had sat idle through the introduction and all the
    /// typing after it.
    fn start_ahead(self: Arc<Self>, s: &StoryIn) {
        let typed = s.history.iter().any(|m| m.role == "player");
        let ready = if typed { s.legacy.is_none() && compose::draft_sets_start(s) } else { compose::opening_sets_scene(s) };
        if !ready || prompt::CARTOGRAPHER.trim().is_empty() {
            return;
        }
        let Some(known) = self.unopened(&s.chat_id) else { return };
        let prompt = if typed { compose::cartographer_start_prompt(s, &known) } else { compose::cartographer_opening_prompt(s, &known) };
        let (claim, mut asked) = tokio::sync::watch::channel(Claim::Open);
        let (tell, done) = tokio::sync::watch::channel(None);
        let ahead = Arc::new(StartAhead { prompt: prompt.clone(), claim, done, whole: Default::default() });
        {
            let mut starts = lock(if typed { &self.drafts } else { &self.starts });
            match starts.get(&s.chat_id) {
                // The same words, built or on its way.
                Some(a) if a.prompt == prompt && !matches!(*a.done.borrow(), Some(None)) => return,
                Some(a) => drop(a.claim.send_replace(Claim::Dropped)),
                None => {}
            }
            if starts.len() >= SHEETS_MAX {
                starts.retain(|_, a| a.done.borrow().is_none());
            }
            starts.insert(s.chat_id.clone(), ahead.clone());
        }
        let player = compose::clean(&s.player.name);
        let chat = s.chat_id.clone();
        lock(&self.used).entry(chat.clone()).or_default().insert(SLOT_BUILDER);
        tokio::spawn(async move {
            let body = profiles::data(SLOT_BUILDER, &prompt, 1600, 0.6, build::start_schema());
            let call = async {
                // The story may have begun while this waited for the GPU.
                if self.unopened(&chat).is_none() {
                    return Err("the story has begun".to_string());
                }
                llama::complete_full(&self.http, &self.engine.narrator, body).await
            };
            let made = self.gpu.run_claimed(queue::PREFETCH, &mut asked, CLAIM_WAIT, call).await;
            let mut made = match made {
                Some(Ok((text, _))) => serde_json::from_str::<build::StartIn>(text.trim()).ok().map(|st| (st, text)),
                _ => None,
            };
            // Names that clash are replaced now too, unless the turn is already waiting: then it
            // does that itself, with what's here.
            let waiting = *asked.borrow() != Claim::Open;
            if let Some((st, text)) = &mut made
                && !waiting
            {
                let mut fixed = st.clone();
                tokio::select! {
                    _ = self.fix_start(queue::PREFETCH, &prompt, text, &player, &[], &mut fixed) => {
                        if !same_people(st, &fixed) {
                            *text = fixed.outline();
                        }
                        *st = fixed;
                    }
                    _ = asked.changed() => {}
                }
            }
            if made.is_some() {
                eprintln!("[ai] the opening place was built while {}", if typed { "the first turn was typed" } else { "the introduction was read" });
            }
            let _ = tell.send(Some(made.clone()));
            // Still nothing sent: the details too, so nothing is left for after the first reply.
            let Some((mut st, answer)) = made else { return };
            let exits = st.exit_names();
            let details = self
                .gpu
                .run(queue::PREFETCH, "cartographer details ahead", || async {
                    if *asked.borrow() != Claim::Open {
                        return Err("the first turn was sent".to_string());
                    }
                    llama::complete(&self.http, &self.engine.narrator, Self::details(&prompt, &answer, &exits)).await
                })
                .await;
            if let Some(d) = details.ok().and_then(|t| serde_json::from_str(t.trim()).ok()) {
                st.fill(&d);
                *lock(&ahead.whole) = Some(st);
            }
        });
    }

    /// The opening's second request (build::details_schema).
    fn details(ask: &str, answer: &str, exits: &[String]) -> Value {
        profiles::data(SLOT_BUILDER, &compose::cartographer_next(ask, answer, "<details/>"), build::details_tokens(exits.len()), 0.6, build::details_schema(exits))
    }

    /// The opening place built ahead, for a first turn that leaves it as it is or is the very one
    /// it was built from, waiting for the rest when it's half written. None: it has to be built
    /// now.
    async fn take_start(&self, s: &StoryIn, known: &[String]) -> Option<Opening> {
        let find = |from: &StdMutex<HashMap<String, Arc<StartAhead>>>| lock(from).get(&s.chat_id).cloned();
        let drop_from = |from: &StdMutex<HashMap<String, Arc<StartAhead>>>| {
            if let Some(a) = lock(from).remove(&s.chat_id) {
                a.claim.send_replace(Claim::Dropped);
            }
        };
        let sent = compose::cartographer_start_prompt(s, known);
        let (ahead, from) = match find(&self.drafts).filter(|a| a.prompt == sent) {
            Some(a) => {
                drop_from(&self.starts);
                (a, &self.drafts)
            }
            None => {
                drop_from(&self.drafts);
                let a = find(&self.starts)?;
                let changed = a.prompt != compose::cartographer_opening_prompt(s, known);
                if changed || !compose::answer_keeps_start(s) {
                    eprintln!("[ai] opening rebuild: {}", if changed { "introduction or setting changed" } else { "first answer changes the scene" });
                    drop_from(&self.starts);
                    return None;
                }
                (a, &self.starts)
            }
        };
        ahead.claim.send_replace(Claim::Taken);
        let mut done = ahead.done.clone();
        let made = done.wait_for(Option::is_some).await.ok().and_then(|d| d.clone().flatten());
        let Some((start, answer)) = made else {
            lock(from).remove(&s.chat_id);
            return None;
        };
        eprintln!("[ai] reused the opening place");
        let whole = lock(&ahead.whole).clone();
        Some(Opening { whole: whole.is_some(), start: whole.unwrap_or(start), ask: ahead.prompt.clone(), answer })
    }

    /// Reads a job's unchanging start into its slot in the background, unless the story has
    /// moved on since `seq`.
    async fn settle_slot(&self, chat: &str, seq: u64, slot: u32, label: &str, prefix: String) {
        let body = json!({ "prompt": prefix, "id_slot": slot, "cache_prompt": true, "n_predict": 0 });
        let r = self
            .gpu
            .run(queue::WARM, label, || async {
                if !self.is_current(chat, seq) {
                    return Ok(());
                }
                llama::complete(&self.http, &self.engine.narrator, body.clone()).await.map(|_| ())
            })
            .await;
        if let Err(e) = r {
            eprintln!("[ai] {label} failed: {e}");
        }
    }

    /// Before a story's first turn: the player character gets a sheet (Crafter) and the place the
    /// story opens in is built from its opening (Cartographer), both at once on their own slots.
    /// Never journaled: it's the story's starting point. Falls back to a bare place if the
    /// Cartographer can't be reached, so the story always has somewhere to stand.
    async fn setup(&self, s: &StoryIn, prio: u8) -> Result<(), String> {
        let world = self.world(&s.chat_id)?;
        let player_name = compose::clean(&s.player.name);
        let (player, needs_place, needs_sheet, known) = {
            let mut w = lock(&world);
            w.set_turn("", "")?;
            let p = match w.player()? {
                Some(p) => p,
                None => w.add_entity("player", if player_name.is_empty() { "Traveler" } else { &player_name }, None, 2)?,
            };
            (p, w.entity_location(p)?.is_none(), !w.crafted(p)?, w.known_place_names(30)?)
        };
        if !needs_place && !needs_sheet {
            return Ok(());
        }
        let started = std::time::Instant::now();
        let description = compose::clean(&s.player.description);
        let sheet = async {
            if !needs_sheet {
                return None;
            }
            // A blank Player Card still says something when the story does: a card that gives the
            // player a part to play, or an opening that puts things in their hands.
            if description.is_empty() && !compose::player_described(s) {
                return Some(Ok(SheetIn { tier: 2, wealth: "modest".into(), ..Default::default() }));
            }
            let prompt = compose::crafter_prompt(s, &player_name, &description);
            let ready = lock(&self.sheets).get(&prompt).cloned();
            if let Some(sh) = ready {
                eprintln!("[ai] the player's sheet was written while they read the introduction");
                return Some(Ok(sh));
            }
            Some(self.ask::<SheetIn>(prio, "crafter", || Self::crafter(&prompt)).await)
        };
        let start = async {
            if !needs_place || prompt::CARTOGRAPHER.trim().is_empty() {
                return None;
            }
            let mut o = match self.take_start(s, &known).await {
                Some(o) => o,
                None => {
                    let ask = compose::cartographer_start_prompt(s, &known);
                    lock(&self.used).entry(s.chat_id.clone()).or_default().insert(SLOT_BUILDER);
                    match self.ask_text::<build::StartIn>(prio, "cartographer start", || profiles::data(SLOT_BUILDER, &ask, 1600, 0.6, build::start_schema())).await {
                        Ok((start, answer)) => Opening { start, ask, answer, whole: false },
                        Err(e) => return Some(Err(e)),
                    }
                }
            };
            let existing = lock(&world).people_names().unwrap_or_default();
            let was = o.start.clone();
            self.fix_start(prio, &o.ask, &o.answer, &player_name, &existing, &mut o.start).await;
            if !same_people(&was, &o.start) {
                o.answer = o.start.outline();
            }
            // Nobody is waiting for a reply: the details now. A New Life's area may be part of a
            // town they name.
            if !o.whole && prio != queue::TURN {
                let exits = o.start.exit_names();
                match self.ask::<build::DetailsIn>(prio, "cartographer details", || Self::details(&o.ask, &o.answer, &exits)).await {
                    Ok(d) => {
                        o.start.fill(&d);
                        o.whole = true;
                    }
                    Err(e) => eprintln!("[ai] the opening's details have to wait: {e}"),
                }
            }
            Some(Ok(o))
        };
        let (sheet, start) = tokio::join!(sheet, start);
        let mut w = lock(&world);
        w.set_turn("", "")?;
        let mut referee = Referee::new();
        match sheet {
            Some(Ok(mut sh)) => {
                compose::prepare_sheet(s, &description, &mut sh);
                w.apply_sheet(&mut referee, player, &sh)?
            }
            Some(Err(e)) => eprintln!("[ai] crafter gave up: {e}"),
            None => {}
        }
        if needs_place {
            match start {
                Some(Ok(o)) => {
                    let place = w.apply_start(&mut referee, player, &o.start)?;
                    // What the first reply does without comes once it's written (finish_opening).
                    let blanks = if o.whole { Default::default() } else { w.blanks(place)? };
                    let rest = o.ask.strip_prefix(&compose::cartographer_prefix(s)).filter(|_| blanks != Default::default());
                    let kept = rest.map(|ask| Unfinished { ask: ask.into(), answer: o.answer, blanks }).and_then(|u| serde_json::to_string(&u).ok());
                    w.set_meta(BLANKS, &kept.unwrap_or_default())?;
                }
                other => {
                    if let Some(Err(e)) = other {
                        eprintln!("[ai] cartographer start gave up, using a bare place: {e}");
                    }
                    let place = if s.card.kind == "character" { "The Current Scene".to_string() } else { compose::clean(&s.card.name) };
                    w.ensure_player(&player_name, &place)?;
                }
            }
            // Which opening this world was built from, so picking another one before the first
            // turn can start it over (restart_if_reopened).
            w.set_meta("opening", &Self::opening_mark(s))?;
            // A new world starts at the hour its opening is set at.
            let hour = || crate::world::clock::opening_time(compose::opening_text(s)).or_else(|| crate::world::clock::opening_time(&compose::scene_reply(s)?));
            if w.meta("clock")?.is_none() && let Some(at) = hour() {
                w.set_now(at)?;
            }
        }
        eprintln!("[ai] story setup ({}ms): sheet {}, place {}", started.elapsed().as_millis(), needs_sheet, needs_place);
        Ok(())
    }

    /// The details of the opening place its first reply didn't wait for: what the area around it
    /// is like, and the places its ways on lead to. Asked for once that reply is written, or by a
    /// turn that heads for one of them. Journaled under `turn`, whose own changes must be the
    /// newest there are: taking that turn back leaves them to be asked for again. Does nothing
    /// when none are missing.
    async fn finish_opening(&self, s: &StoryIn, prio: u8, turn: &str) -> Result<(), String> {
        let world = self.world(&s.chat_id)?;
        let Some(kept) = lock(&world).meta(BLANKS)?.filter(|k| !k.is_empty()) else { return Ok(()) };
        let Ok(u) = serde_json::from_str::<Unfinished>(&kept) else { return Ok(()) };
        let started = std::time::Instant::now();
        let ask = compose::cartographer_prefix(s) + &u.ask;
        let exits: Vec<String> = u.blanks.exits.iter().map(|(_, n)| n.clone()).collect();
        lock(&self.used).entry(s.chat_id.clone()).or_default().insert(SLOT_BUILDER);
        let d: build::DetailsIn = self.ask(prio, "cartographer details", || Self::details(&ask, &u.answer, &exits)).await?;
        retry_busy(|| {
            let mut w = lock(&world);
            // The story started over meanwhile, or something else filled them in.
            if w.meta(BLANKS)?.as_deref() != Some(kept.as_str()) {
                return Ok(());
            }
            w.set_turn(turn, "")?;
            let r = w.describe(&u.blanks, &d).and_then(|_| w.set_meta(BLANKS, ""));
            w.set_turn("", "")?;
            r
        })
        .await?;
        eprintln!("[ai] the opening's details are in ({}ms)", started.elapsed().as_millis());
        Ok(())
    }

    /* Places */

    /// Fills in a place before the player gets there. Rust rolls what it may hold and the
    /// Cartographer fills it in three short calls: the place and its ways on, its people, then
    /// what's in it, each carrying on from the answers before. Finished stages are kept
    /// (`building`), so a build interrupted for the player's turn, or overtaken by the player
    /// walking in, picks up where it was. If the place was built meanwhile (prefetch and arrival
    /// racing), the second build stops at its next stage.
    async fn build_place(&self, s: &StoryIn, loc: i64, prio: u8) -> Result<(), String> {
        let world = self.world(&s.chat_id)?;
        let key = (s.chat_id.clone(), loc);
        if prio == queue::TURN {
            lock(&self.queued).remove(&key);
        }
        let (brief, mut st) = {
            let w = lock(&world);
            if w.is_built(loc)? {
                return Ok(());
            }
            let name = w.location_name(loc)?;
            let started = lock(&self.building).get(&key).filter(|b| b.name == name).cloned();
            let st = match started {
                Some(b) => b,
                None => {
                    let kind = w.location_kind(loc)?;
                    let wealth = w.settlement_of(loc)?.map_or(1, |s| s.wealth);
                    let budget = build::roll_budget(&mut Referee::new(), &kind, w.danger_of(loc)?, wealth);
                    // The player is at the door and waiting: a leaner place, written sooner.
                    let budget = if prio == queue::TURN { budget.hurried() } else { budget };
                    Building { name, budget, place: None, people: None }
                }
            };
            (w.place_brief(loc)?, st)
        };
        let budget = st.budget.clone();
        let began = std::time::Instant::now();
        let resumed = st.place.is_some();
        // Two places can be built side by side (queue.rs), each in its own slot so neither
        // evicts the other's conversation. A place always uses the same one.
        let slot = if loc % 2 == 0 { SLOT_BUILDER } else { engine::SLOT_BUILDER_B };
        lock(&self.used).entry(s.chat_id.clone()).or_default().insert(slot);
        let data = |p: &str, n: u32, schema: Value| profiles::data(slot, p, n, 0.6, schema);
        // Still worth going on? Not once it's built, or the world was started over underneath.
        let name = st.name.clone();
        let gone = || {
            let w = lock(&world);
            w.is_built(loc).unwrap_or(true) || w.location_name(loc).ok().as_deref() != Some(name.as_str())
        };

        // Stage one: the place itself and its ways on.
        if st.place.is_none() {
            let lore = compose::lore_about(s, &[st.name.as_str()], 3);
            let p = compose::cartographer_build_prompt(s, &brief, &budget, &lore);
            let (x, a): (build::BuildIn, String) = self.ask_text(prio, "cartographer place", || data(&p, budget.place_tokens(), build::build_place_schema(&budget))).await?;
            st.place = Some((p, a, x));
            lock(&self.building).insert(key.clone(), st.clone());
        }
        if gone() {
            lock(&self.building).remove(&key);
            return Ok(());
        }

        // Stage two: keep the cast and repair only individual names.
        if st.people.is_none() {
            let (p1, a1, _) = st.place.as_ref().expect("stage one is done");
            let existing = lock(&world).people_names()?;
            let taken = build::names_taken(&existing, 40);
            let tag = if taken.is_empty() { "<people/>".to_string() } else { format!("<people/>\n<names_taken>{}</names_taken>", taken.iter().map(|n| compose::clean(n)).collect::<Vec<_>>().join(", ")) };
            let p = compose::cartographer_next(p1, a1, &tag);
            let (mut x, mut a): (build::BuildIn, String) = self.ask_text(prio, "cartographer people", || data(&p, budget.people_tokens(), build::build_people_schema(&budget))).await?;
            self.fix_people(prio, slot, &p, &mut a, &existing, &mut x.people).await;
            st.people = Some((p, a, x));
            lock(&self.building).insert(key.clone(), st.clone());
        }
        if gone() {
            lock(&self.building).remove(&key);
            return Ok(());
        }

        // Stage three: what's in it. A place that came this far is never thrown away over its
        // furnishings: if they can't be had, it stands bare.
        let (p2, a2, cast) = st.people.as_ref().expect("stage two is done");
        let mut things: build::BuildIn = if budget.items_max + budget.features_max == 0 {
            build::BuildIn::default()
        } else {
            let p = compose::cartographer_next(p2, a2, "<things/>");
            match self.ask(prio, "cartographer things", || data(&p, budget.things_tokens(), build::build_things_schema(&budget, cast.people.len()))).await {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("[ai] {} stands bare, its things couldn't be made: {e}", st.name);
                    build::BuildIn::default()
                }
            }
        };
        let (asked, _, place) = st.place.as_ref().expect("stage one is done");
        build::temper(&mut things.items, budget.finest, asked);
        let b = build::BuildIn { place: place.place.clone(), exits: place.exits.clone(), people: cast.people.clone(), items: things.items, features: things.features };
        let still_there = !gone();
        lock(&self.building).remove(&key);
        if !still_there {
            return Ok(());
        }
        let mut w = lock(&world);
        w.set_turn("", "")?;
        if w.apply_build(&mut Referee::new(), loc, &b, &budget)? {
            eprintln!(
                "[ai] built {} ({}ms{}, {} people, {} things)",
                st.name,
                began.elapsed().as_millis(),
                if resumed { ", picked up partway" } else { "" },
                b.people.len(),
                b.items.len() + b.features.len()
            );
        }
        Ok(())
    }

    /// A journey beyond the exits: the road is laid if it isn't known yet, the referee walks it
    /// hour by hour, and whoever stops it, or the place at the end, is made right then.
    /// Returns the outcome lines and whether they got there.
    /// `place` is the destination's real id when the interpreter picked a known place (or a road
    /// out) by id; otherwise it's found by `to_name`.
    /// `calm`: the trip is the player's word (nudge.rs), so nothing finds them on the road.
    async fn journey(&self, s: &StoryIn, turn: &str, to_name: &str, method: &str, place: Option<i64>, calm: bool) -> Result<(Vec<String>, bool), String> {
        let world = self.world(&s.chat_id)?;
        let (player, loc, area, from, known, dest) = {
            let w = lock(&world);
            let p = w.player()?.ok_or("no player character")?;
            let loc = w.entity_location(p)?.ok_or("the player isn't anywhere")?;
            let area = w.area_of(loc)?;
            let walk = crate::world::map::Method::Walk;
            let named = match place {
                Some(p) => Some(p),
                None => w.find_location(to_name)?,
            };
            if named == Some(loc) || crate::world::resolve::stationary(to_name) { return Ok((Vec::new(), false)); }
            let dest = named.filter(|d| [loc, area].iter().any(|f| w.plan_travel(*f, *d, walk).ok().flatten().is_some()));
            // Where they stand and the wider place around it, so a spot down the street reads as one.
            let wider = w.town_of(loc)?.unwrap_or(area);
            let here = if loc == wider { w.place_brief(loc)? } else { format!("{}\n{}", w.place_brief(loc)?, w.place_brief(wider)?) };
            (p, loc, area, here, w.known_place_names(30)?, dest)
        };
        let dest = match dest {
            Some(d) => Some(d),
            None => {
                lock(&self.used).entry(s.chat_id.clone()).or_default().insert(SLOT_BUILDER);
                let j: build::JourneyIn = self.ask(queue::TURN, "cartographer journey", || {
                    profiles::data(SLOT_BUILDER, &compose::cartographer_journey_prompt(s, &from, to_name, method, &known), 700, 0.5, build::journey_schema())
                }).await?;
                let mut w = lock(&world);
                let town = w.town_of(loc)?;
                let j = build::short_trip_in_town(j, town.is_some());
                let j = build::in_town_spot(j, town.is_some() && !w.names_other_town(to_name, town)?, to_name);
                if w.find_location(&j.name)? == Some(loc) { return Ok((Vec::new(), false)); }
                // Made by this turn, so taking the turn back (Replay From Here, Try Again)
                // takes the place and its road back too; undo prunes what was built on it.
                w.set_turn(turn, "")?;
                let made = if j.nearby { w.apply_nearby(loc, &j) } else { w.apply_journey(area, &j, method) };
                w.set_turn("", "")?;
                made?
            }
        };
        if dest == Some(loc) { return Ok((Vec::new(), false)); }
        let player_name = lock(&world).body_name(player)?;
        let Some(dest) = dest else {
            return Ok((vec![format!("{player_name} wants to go to {}, but there's no such place they know of.", to_name.trim())], false));
        };
        if calm {
            eprintln!("[ai] a calm journey to {} (the player's word): nothing is met on the road", to_name.trim());
        }
        let out = {
            let mut w = lock(&world);
            w.set_turn(turn, "")?;
            // The time that passed where they're headed while nobody was looking, as for a place
            // a step away. Before they set out: once there, they're in the way of it.
            if s.systems.offscreen && let Err(e) = w.catch_up_destination(&mut if calm { Referee::untroubled() } else { Referee::new() }, dest) {
                eprintln!("[ai] couldn't catch up {to_name}: {e}");
            }
            let r = w.journey(&mut if calm { Referee::untroubled() } else { Referee::new() }, player, dest, method);
            // The days on the road passed there too, before they walk in and look around.
            if s.systems.offscreen && let Err(e) = w.town_goes_on(&mut if calm { Referee::untroubled() } else { Referee::new() }) {
                eprintln!("[ai] couldn't bring the town up to today: {e}");
            }
            w.set_turn("", "")?;
            r?
        };
        let mut lines = out.lines;
        if let (Some(enc), Some(at)) = (out.encounter.as_ref(), out.at) {
            let brief = lock(&world).place_brief(at)?;
            let prompt = compose::cartographer_encounter_prompt(s, enc, &brief);
            lock(&self.used).entry(s.chat_id.clone()).or_default().insert(SLOT_BUILDER);
            let met = match self.ask_text::<build::EncounterIn>(queue::TURN, "cartographer encounter", || profiles::data(SLOT_BUILDER, &prompt, 400, 0.6, build::encounter_schema(enc))).await {
                Ok((mut x, answer)) => {
                    let existing = lock(&world).people_names()?;
                    self.fix_encounter(&prompt, &answer, &existing, &mut x).await;
                    Ok(x)
                }
                Err(e) => Err(e),
            };
            match met {
                Ok(x) => {
                    let mut w = lock(&world);
                    w.set_turn(turn, "")?;
                    let line = w.apply_encounter(&mut Referee::new(), at, enc, &x);
                    w.set_turn("", "")?;
                    lines.push(line?);
                }
                Err(e) => eprintln!("[ai] encounter gave up: {e}"),
            }
        } else if out.arrived {
            // Where they stand now: the destination, or the spot inside it the way in reaches.
            let at = out.at.unwrap_or(dest);
            if let Err(e) = self.build_place(s, at, queue::TURN).await {
                eprintln!("[ai] couldn't build {to_name} on arrival: {e}");
            }
            let mut w = lock(&world);
            w.set_turn(turn, "")?;
            let eye = w.eye(player)?;
            let r = w.enter(&mut Referee::new(), at, eye, false);
            w.set_turn("", "")?;
            r?;
        }
        Ok((lines, out.arrived))
    }

    /// The player takes in a place they're standing in that was just built: obvious things are
    /// seen, hidden ones get a perception roll.
    /// Where the player character is, if anywhere.
    fn player_at(&self, chat: &str) -> Option<i64> {
        let world = self.world(chat).ok()?;
        let w = lock(&world);
        let p = w.player().ok()??;
        w.entity_location(p).ok()?
    }

    fn look_around(&self, chat: &str, loc: i64) -> Result<(), String> {
        let world = self.world(chat)?;
        let mut w = lock(&world);
        w.set_turn("", "")?;
        if let Some(p) = w.player()? && w.entity_location(p)? == Some(loc) && w.is_built(loc)? {
            let eye = w.eye(p)?;
            w.enter(&mut Referee::new(), loc, eye, false)?;
        }
        Ok(())
    }

    /// Builds the places the player could walk into next, two at a time, in the background,
    /// stepping aside whenever the player is taking a turn (and picking up where they were
    /// after). The place they're standing in comes first if the story moved them somewhere new.
    async fn prefetch(self: Arc<Self>, s: Arc<StoryIn>, seq: u64) {
        if !self.is_current(&s.chat_id, seq) { return; }
        let Ok(world) = self.world(&s.chat_id) else { return };
        let (here, mut todo) = {
            let w = lock(&world);
            let Some(here) = w.player().ok().flatten().and_then(|p| w.entity_location(p).ok().flatten()) else { return };
            (here, w.unbuilt_exits(here).unwrap_or_default())
        };
        if !lock(&world).is_built(here).unwrap_or(true) {
            todo.insert(0, here);
        }
        // Two at a time: the queue lets two background jobs write side by side, and each place
        // has its own Cartographer slot.
        use futures_util::stream::{self, StreamExt};
        let (ai, s, world) = (&self, &s, &world);
        stream::iter(todo)
            .for_each_concurrent(2, |loc| async move {
                let key = (s.chat_id.clone(), loc);
                let (stop, cancelled) = oneshot::channel();
                {
                    // Same lock order as bump. An old job cannot claim a new revision's slot.
                    let current = lock(&ai.seq);
                    if current.get(&s.chat_id) != Some(&seq) { return; }
                    let mut queued = lock(&ai.queued);
                    let std::collections::hash_map::Entry::Vacant(entry) = queued.entry(key.clone()) else { return };
                    entry.insert(stop);
                }
                // The player moved on: the next prefetch has the right places.
                let still_here = {
                    let w = lock(world);
                    w.player().ok().flatten().and_then(|p| w.entity_location(p).ok().flatten()) == Some(here)
                };
                if still_here {
                    // Cancel the entire pipeline (including name repairs) before
                    // the priority queue can restart a superseded model request.
                    let result = tokio::select! {
                        biased;
                        _ = cancelled => return,
                        result = ai.build_place(s, loc, queue::PREFETCH) => result,
                    };
                    match result {
                        Ok(()) if loc == here => {
                            let _ = ai.look_around(&s.chat_id, here);
                        }
                        Ok(()) => {}
                        Err(e) => eprintln!("[ai] prefetch failed: {e}"),
                    }
                }
                let current = lock(&ai.seq);
                if current.get(&s.chat_id) == Some(&seq) {
                    lock(&ai.queued).remove(&key);
                }
            })
            .await;
        // The Cartographer's slots end holding the last place built. Their unchanging start (the
        // instructions and the cards) is read back in while nothing is waiting, so the next place
        // the player walks into starts on its own words: about 2,000 tokens, ten seconds of the
        // player's wait on a large model that doesn't fit the graphics card (Dec 2026).
        if self.engine.narrator.is_offline() {
            return;
        }
        if !self.is_current(&s.chat_id, seq) { return; }
        let used = lock(&self.used).remove(&s.chat_id).unwrap_or_default();
        for slot in used {
            self.settle_slot(&s.chat_id, seq, slot, "cartographer warmup", compose::cartographer_prefix(s)).await;
        }
    }

    /* The player's turn */

    /// Before the narrator answers a new player message: Rust reads what they said aloud, the
    /// interpreter says what they're attempting (or a clicked Director choice already says it),
    /// places they walk into are built if they aren't yet, Rust resolves it all against the world
    /// (journaled under the message), and the result opens that turn's GM note, with the scene
    /// whenever the player arrives somewhere.
    ///
    /// Returns None when the turn was already resolved (its note exists: a narrator reroll keeps
    /// the outcome and the dice). Only call while holding the narrator slot lock.
    async fn resolve_turn(&self, s: &StoryIn) -> Result<Option<Resolved>, String> {
        if prompt::INTERPRETER.trim().is_empty() {
            return Ok(None);
        }
        // Everything here works on the world: with it off, the narrator writes from memory and lore.
        let sys = &s.systems;
        if !sys.world {
            return Ok(None);
        }
        let Some(last) = s.history.last().filter(|m| m.role == "player" && !m.afterword) else { return Ok(None) };
        if lock(&self.stories).get(&s.chat_id).notes.contains_key(&note_key(last)) {
            return Ok(None);
        }
        if last.text.trim().is_empty() || speech::is_ooc(&last.text) {
            self.catch_up(s).await?;
            let world = self.world(&s.chat_id)?;
            // The previous version of this very message may have been an action.
            let mut w = lock(&world);
            w.undo(std::slice::from_ref(&last.id))?;
            if last.text.trim().is_empty() { return Ok(None); }
            let note = if sys.economy { w.currency_note()? } else { String::new() };
            return Ok(Some(Resolved { note, recall: Vec::new(), nudge: String::new(), directed: false }));
        }
        let started = std::time::Instant::now();
        // The player picked another introduction and sent their first turn before the world
        // could be rebuilt for it: rebuild it now, so the turn resolves in the right place.
        self.restart_if_reopened(s)?;
        let world = self.world(&s.chat_id)?;
        let player_name = compose::clean(&s.player.name);
        let needs_setup = {
            let mut w = lock(&world);
            // An edited message was resolved before under different words: put the world back
            // first so nothing is applied twice and the new words get fresh dice.
            w.undo(std::slice::from_ref(&last.id))?;
            w.set_turn("", "")?;
            match w.player()? {
                Some(p) => w.entity_location(p)?.is_none() || !w.crafted(p)?,
                None => true,
            }
        };
        if needs_setup {
            self.setup(s, queue::TURN).await?;
            // The first turn is where a story's world is set up (ai_prewarm builds nothing
            // before the player answers the introduction), so the people the cards bond to the
            // player get those feelings now, before the first reply is written about them.
            if sys.performer {
                match tokio::time::timeout(PREP_LIMIT, self.bond_people(s)).await {
                    Ok(Err(e)) => eprintln!("[ai] bonds failed: {e}"),
                    Err(_) => eprintln!("[ai] reading the bonds took too long, skipped this turn"),
                    Ok(Ok(())) => {}
                }
            }
        }
        self.catch_up(s).await?;
        // The narration took the player somewhere that isn't built yet: build it and look around.
        let unbuilt_here = {
            let w = lock(&world);
            match w.player()?.map(|p| w.entity_location(p)).transpose()?.flatten() {
                Some(l) if !w.is_built(l)? => Some(l),
                _ => None,
            }
        };
        if let Some(l) = unbuilt_here {
            if let Err(e) = self.build_place(s, l, queue::TURN).await {
                eprintln!("[ai] couldn't build where the player is: {e}");
            }
            self.look_around(&s.chat_id, l)?;
        }
        let story_options = lock(&world).options()?.1;
        let mut scene = lock(&world).scene()?;
        let focus = (s.card.kind == "character" && s.members.is_empty()).then_some(s.card.name.as_str());
        let mut entered = None;
        let mut delivered_until=0;
        let boundary=crate::world::continuity::crossing(&last.text,&player_name);
        if sys.referee && !scene.in_combat && let (Some(pid), Some((from, here))) = (scene.player, &scene.here) {
            let recent = s.history.iter().rev().skip(1).take(2).map(|m| speech::without(&m.text)).collect::<Vec<_>>().join("\n");
            let place = crate::world::scene_change::interior(&last.text, &recent, here).or_else(|| {
                // A stretch of the story long enough to say where it has been.
                let long = s.history.iter().rev().skip(1).take(8).map(|m| speech::without(&m.text)).collect::<Vec<_>>().join("\n");
                let about = lock(&world).db.query_row("SELECT name||char(10)||kind||char(10)||coalesce(summary,'') FROM locations WHERE id=?1", [from], |r| r.get::<_, String>(0)).unwrap_or_default();
                crate::world::scene_change::eating_out(&last.text, &long, &about).then_some("Restaurant")
            });
            if let Some(place) = place {
                let mut companions = scene.accompanying(&last.text, focus);
                if place == "Restaurant" {
                    companions.extend(scene.things.iter().filter(|p| p.kind == Kind::Person &&
                        (focus.is_some_and(|f| p.name.eq_ignore_ascii_case(f)) || matches!(p.name.to_ascii_lowercase().as_str(), "waiter" | "waitress")) &&
                        crate::world::words::any(&recent, &[&p.name])).map(|p| p.id));
                    companions.sort_unstable();
                    companions.dedup();
                }
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let result = (|| {
                    let tx=w.tx()?;
                    if sys.performer && place!="Restaurant" && let Some(offset)=boundary {
                        w.hear_segment(&last.text[..offset],&player_name,focus)?;
                        delivered_until=offset;
                    }
                    w.enter_interior(pid,*from,place,&companions)?;
                    tx.commit().map_err(crate::world::err)
                })();
                w.set_turn("", "")?;
                result?;
                scene = w.scene()?;
                entered = Some(place);
            }
        }
        // Rust reads the dialogue; no AI does. Who it's aimed at comes from the names in it.
        let said = speech::spoken(&last.text);
        let names: Vec<&str> = scene.things.iter().filter(|t| t.kind == Kind::Person).map(|t| t.name.as_str()).collect();
        scene.speech_only = speech::only_speech(&last.text, &names);
        scene.spoke = !said.is_empty();
        scene.addressed = scene.find_addressee(&last.text);
        let choice = lock(&self.stories).get(&s.chat_id).choice(&last.text, s.history.len().checked_sub(2).and_then(|i| s.history.get(i)));
        // Without the economy, selling is just talk: the narrator judges any trade by the fiction.
        if !sys.economy {
            scene.trades = false;
        }
        // The player's nudges (nudge.rs). One that overrules makes the turn theirs: nothing is
        // read or rolled, nothing comes to them by chance, and what they asked for happens.
        let (nudged, kept) = self.nudges(s, queue::TURN, true).await;
        let directed = nudge::directed(nudged.as_ref(), &kept);
        let (mut intent, source) = if !sys.referee {
            // No Referee: nothing is read or rolled, and the player stays where the world has them.
            (Intent { ooc: speech::is_ooc(&last.text), ..Default::default() }, "referee off")
        } else if directed {
            // Nothing is rolled, but a trip the turn makes is still the engine's to take (the
            // tracker only follows short walks): where the nudge says they end up, or else a trip
            // the player's own words make, read by the interpreter and nothing else kept of it.
            let goes = nudged.as_ref().map(|r| r.goes.clone()).filter(|g| !g.is_empty());
            let travel = match goes {
                Some(to_name) => Some(crate::world::resolve::Travel { to: None, to_name, method: "walk".into(), place: None }),
                None if !scene.speech_only => match self.interpret(s, &scene, &last.text, &[]).await {
                    Ok(i) => i.travel,
                    Err(e) => {
                        eprintln!("[ai] couldn't read a trip from the player's words: {e}");
                        None
                    }
                },
                None => None,
            };
            (Intent { travel, ..Default::default() }, "the player's word")
        } else if let Some(p) = choice {
            (scene.unpin(&p), "director choice")
        } else if speech::is_ooc(&last.text) {
            // Talking to the storyteller: nothing to resolve, and no interpreter call.
            (Intent { ooc: true, ..Default::default() }, "out of character")
        } else if scene.speech_only && !scene.trades {
            (Intent::default(), "words only")
        } else {
            // With someone here who trades, the player's own words show what they're buying.
            let words: &[String] = if scene.trades { &said } else { &[] };
            let mut intent = self.interpret(s, &scene, &last.text, words).await?;
            // Words to someone who sells, said around other doings ("I wave her over and say...")
            // read as talk more often than as the order they are. Read the words alone, as a
            // turn of only speech, and keep only a deal from it.
            let deal = |i: &Intent| i.actions.iter().any(|a| crate::world::resolve::DEALS.contains(&a.kind.as_str()));
            // Only when they could be one: small talk isn't worth the wait.
            if scene.trades && !scene.speech_only && !said.is_empty() && !deal(&intent) && crate::world::resolve::may_be_deal(&said, &scene) {
                let mut spoken = scene.clone();
                spoken.speech_only = true;
                let only_words = said.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join(" ");
                let again = compose::interpreter_prompt(s, &spoken.to_json(), &only_words, &said);
                if let Ok(mut w) = self.ask::<Intent>(queue::TURN, "interpreter words", || profiles::interpreter(&again, 300, 0.1, spoken.schema())).await {
                    w.normalize(&spoken);
                    intent.actions.extend(w.actions.into_iter().filter(|a| crate::world::resolve::DEALS.contains(&a.kind.as_str())));
                }
            }
            (intent, "interpreter")
        };
        intent.say = said.join(" ");
        intent.words = last.text.clone();
        if source == "interpreter" && !directed && entered.is_none() {
            crate::world::scene_change::respect_arrival(&mut intent, &scene);
        }
        intent.normalize(&scene);
        intent.hold_price_questions(&last.text);
        if entered.is_some() && !directed {
            intent.travel = None;
            intent.actions.retain(|a| a.kind != "move");
        }
        if source == "director choice" {
            intent.check_choice(&scene, &last.text);
        }
        // The turn jumps the story ahead itself ("Time skip 8 hours later"): the clock goes with
        // it after everything here resolves, so a wait or rest read from the same words isn't
        // counted on top.
        let skip = if sys.time && !intent.ooc { crate::world::clock::skip_ahead(&last.text, lock(&world).now()?) } else { None };
        if skip.is_some() {
            intent.actions.retain(|a| a.kind != "wait" && a.kind != "rest");
        }
        if !sys.economy {
            intent.actions.retain(|a| !crate::world::resolve::DEALS.contains(&a.kind.as_str()));
        }
        // Read as a step through one exit when the words name a spot in town further on ("walk
        // to the north stair and up to the Pilot Brotherhood Hall"): the walk goes all the way,
        // so the engine and the story agree on where they end up (playtest 3, B01).
        // Not when the interpreter read the turn as staying (the smaller reading, see normalize).
        if intent.travel.is_none() && intent.goes != "stays" && intent.actions.iter().any(|a| a.kind == "move") {
            let further = {
                let w = lock(&world);
                match w.player()?.map(|p| w.entity_location(p)).transpose()?.flatten() {
                    Some(here) => w.named_destination(here, &crate::world::speech::without(&last.text))?,
                    None => None,
                }
            };
            let stepped: Vec<String> = intent.actions.iter().filter(|a| a.kind == "move").filter_map(|a| a.target.and_then(|t| scene.thing(t)).map(|t| t.name.clone())).collect();
            if let Some(name) = further.filter(|n| !stepped.contains(n)) {
                intent.actions.retain(|a| a.kind != "move");
                intent.travel = Some(crate::world::resolve::Travel { to: None, to_name: name, method: "walk".into(), place: None });
            }
        }
        // A trip to a town whose words name the spot in it they're headed for: that spot.
        if let Some(t) = intent.travel.as_mut() {
            let spot = lock(&world).spot_in_town_named(&t.to_name, &crate::world::speech::without(&last.text))?;
            if let Some(spot) = spot {
                t.to_name = spot;
                t.place = None;
            }
        }
        // A mood only counts when the player's own words show it: an action alone shows none.
        if !crate::world::growth::mood_shown(&last.text, &intent.mood) {
            intent.mood = "none".into();
        }
        // Heading for somewhere the opening only has a name for yet: what's there comes first.
        if (intent.travel.is_some() || intent.actions.iter().any(|a| a.kind == "move")) && let Err(e) = self.finish_opening(s, queue::TURN, &last.id).await {
            eprintln!("[ai] couldn't finish the opening before the player left it: {e}");
        }
        // Walking into a place that isn't built yet (prefetch hasn't got to it): build it now.
        for a in intent.actions.iter().filter(|a| a.kind == "move") {
            if let Some(t) = a.target.and_then(|l| scene.thing(l)).filter(|t| t.kind == Kind::Exit) {
                if !lock(&world).is_built(t.id)? && let Err(e) = self.build_place(s, t.id, queue::TURN).await {
                    eprintln!("[ai] couldn't build {} before the player got there: {e}", t.name);
                }
                // Time passed there while nobody was looking: it catches up before the player
                // walks in (Rust only, milliseconds), journaled under this turn.
                if !sys.offscreen {
                    continue;
                }
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = w.catch_up_around(&mut Referee::new(), t.id);
                w.set_turn("", "")?;
                match r {
                    Ok(ev) if !ev.is_empty() => eprintln!("[ai] {} caught up: {} event(s) while away", t.name, ev.len()),
                    Ok(_) => {}
                    Err(e) => eprintln!("[ai] couldn't catch up {}: {e}", t.name),
                }
            }
        }
        // A turn that sets out somewhere does what's aimed at something here first, then goes,
        // then does the rest where it arrives ("I walk to the coach yard and buy a pie").
        let leaving = intent.travel.is_some();
        let moving=leaving || intent.actions.iter().any(|a|a.kind=="move");
        let speaking=sys.performer && !intent.ooc && (!said.is_empty() || last.text.to_ascii_lowercase().contains(" that "));
        let split=if moving {boundary.unwrap_or(0)} else {last.text.len()};
        let mut company = Vec::new();
        if speaking {
            let mut w = lock(&world);
            if let Some((from, _)) = scene.here.as_ref().filter(|_| moving) {
                company = w.audience(*from)?;
            }
            if split>delivered_until {
                w.set_turn(&last.id, "")?;
                let result = w.hear_segment(&last.text[delivered_until..split],&player_name,focus);
                w.set_turn("", "")?;
                result?;
            }
        }
        let here_first = Intent { actions: intent.actions.iter().filter(|a| !leaving || crate::world::resolve::stays_here(a)).cloned().collect(), ..intent.clone() };
        let there: Vec<crate::world::resolve::Action> = if leaving { intent.actions.iter().filter(|a| !crate::world::resolve::stays_here(a)).cloned().collect() } else { Vec::new() };
        let mut resolution = if !sys.referee || directed {
            crate::world::resolve::Resolution::default()
        } else {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let r = w.resolve_turn(&mut Referee::new(), &scene, &here_first);
            w.set_turn("", "")?;
            r?
        };
        if let Some(place) = entered {
            resolution.lines.insert(0, format!("Already at {place}. Continue from here."));
        }
        if let Some(t) = intent.travel.as_ref().filter(|_| !resolution.player_died) {
            match self.journey(s, &last.id, &t.to_name, &t.method, t.place, directed).await {
                Ok((lines, arrived)) => {
                    resolution.lines.extend(lines);
                    if arrived && !there.is_empty() {
                        let mut w = lock(&world);
                        let mut there_scene = w.scene()?;
                        there_scene.addressed = there_scene.find_addressee(&last.text);
                        let mut then = Intent { actions: there.clone(), mood: intent.mood.clone(), words: intent.words.clone(), ..Default::default() };
                        then.normalize(&there_scene);
                        w.set_turn(&last.id, "")?;
                        let r = w.resolve_turn(&mut Referee::new(), &there_scene, &then);
                        w.set_turn("", "")?;
                        let r = r?;
                        resolution.lines.extend(r.lines);
                        resolution.player_died |= r.player_died;
                        if r.condition.is_some() {
                            resolution.condition = r.condition;
                        }
                    }
                }
                Err(e) => eprintln!("[ai] journey failed: {e}"),
            }
        }
        let went = scene.here.as_ref().and_then(|(from, _)| Some((*from, self.player_at(&s.chat_id).filter(|now| now != from)?)));
        let people = if went.is_some() && !resolution.player_died { scene.accompanying(&last.text, focus) } else { Vec::new() };
        if !people.is_empty() || (speaking && moving) {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let r = match went {
                Some((from, now)) => w.follow_scene(from, now, &people).and_then(|_| {
                    if speaking && moving { w.hear_crossing(&last.text, boundary, &player_name, focus, &company) } else { Ok(()) }
                }),
                // They never got away (a locked door, a fight): it was all said right here.
                None => w.hear_segment(&last.text[split..], &player_name, focus),
            };
            w.set_turn("", "")?;
            r?;
        }
        // Somewhere new (or the story's first turn): the narrator gets the scene.
        let scene_note = {
            let mut w = lock(&world);
            let here = match w.player()? {
                Some(p) => w.entity_location(p)?,
                None => None,
            };
            match here {
                Some(l) if w.meta("scene_shown")?.as_deref() != Some(l.to_string().as_str()) => {
                    w.set_turn(&last.id, "")?;
                    let r = w.set_meta("scene_shown", &l.to_string()).and_then(|_| if sys.rumors { w.news_note(l, &player_name) } else { Ok(None) });
                    w.set_turn("", "")?;
                    let news = r?;
                    // Somewhere the player owns or rents: how it's doing.
                    w.set_turn(&last.id, "")?;
                    let owned = match w.player()? {
                        Some(p) if sys.economy => w.holding_note(&mut Referee::new(), l, p, &player_name),
                        _ => Ok(None),
                    };
                    w.set_turn("", "")?;
                    let owned = owned?;
                    let sc = w.scene_note(l)?;
                    w.set_turn(&last.id, "")?;
                    let told = w.poses_told(l);
                    w.set_turn("", "")?;
                    told?;
                    let extra: Vec<String> = [news, owned].into_iter().flatten().collect();
                    if extra.is_empty() { sc } else { sc.replacen("\n</scene>", &format!("\n{}\n</scene>", extra.join("\n")), 1) }
                        .into()
                }
                // Still where they were: the narrator is told where that is, every turn, so the
                // prose can't walk them somewhere the engine didn't take them.
                Some(l) => Some(format!("<here>{}</here>", w.location_name(l)?)),
                None => None,
            }
        };
        // News moves on; then how the people here who matter feel, what they're after and what
        // they know, and what this town is saying, each only when it changed since the narrator
        // was last told. What the nudge says people now mean to do goes into their minds first,
        // so <people> carries it and the Performer plays on from it.
        let aims: Vec<(i64, String, String)> = nudged.as_ref().map(|r| r.people.iter().map(|a| (a.id, a.intent.clone(), a.feeling.clone())).collect()).unwrap_or_default();
        let mut people_routed = aims.is_empty();
        let people_note = {
            let mut w = lock(&world);
            let pid = w.player()?;
            let here = match pid {
                Some(p) => w.entity_location(p)?,
                None => None,
            };
            match (pid, here) {
                (Some(p), Some(l)) => {
                    w.set_turn(&last.id, "")?;
                    let r = (|| {
                        if sys.rumors {
                            w.spread_news()?;
                        }
                        if sys.performer && !aims.is_empty() {
                            let n = w.set_aims(&aims)?;
                            people_routed = n == aims.len();
                            eprintln!(
                                "[ai] the nudge set {n} of {} mind(s): {}",
                                aims.len(),
                                aims.iter().map(|(id, intent, feeling)| format!("#{id} {feeling}, {intent:?}")).collect::<Vec<_>>().join("; ")
                            );
                        }
                        let people = if sys.performer && !w.shared_scene()? {
                            match w.focus_listener(&last.text, &last.cue)? {
                                Some(listener) => w.people_for(l, p, &player_name, Some(listener))?,
                                None if speech::dialogue_question(&last.text) => None,
                                None => w.people_note(l, p, &player_name)?,
                            }
                        } else { None };
                        let rumor = if sys.rumors { w.rumor_note(l, p, &player_name)? } else { None };
                        Ok::<_, String>([people, rumor].into_iter().flatten().collect::<Vec<_>>().join("\n"))
                    })();
                    w.set_turn("", "")?;
                    Some(r?).filter(|t| !t.is_empty())
                }
                _ => None,
            }
        };
        eprintln!(
            "[ai] {source}: {} ({}ms) -> {}",
            intent.actions.iter().map(|a| a.kind.as_str()).chain(intent.travel.iter().map(|_| "travel")).collect::<Vec<_>>().join(", "),
            started.elapsed().as_millis(),
            if resolution.lines.is_empty() { "nothing to resolve".to_string() } else { resolution.lines.join(" | ") }
        );
        // What changed in the story's threads since the narrator was last told, and deadlines
        // the clock just passed. Journaled under this turn, so deleting it tells them again.
        let threads_note = if !sys.archivist {
            None
        } else {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let r = w.threads_note();
            w.set_turn("", "")?;
            r?
        };
        if let Some(m) = skip.filter(|_| !resolution.player_died) {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            // The narration's own words for the jump ("eight hours later") aren't more time on
            // top, and the tracker may follow the story to wherever it finds the player then.
            let r = (|| {
                let t = w.advance(m)?;
                w.set_meta("rested", "1")?;
                w.set_meta("skipped_turn", &last.id)?;
                Ok::<_, String>(t)
            })();
            w.set_turn("", "")?;
            let t = r?;
            let span = crate::world::clock::span(m);
            eprintln!("[ai] time skip: {span}, to {}", crate::world::clock::describe(t));
            resolution.lines.push(format!("Time moves on {span}, to {}.", crate::world::clock::describe(t)));
        }
        let finished = sys.referee && !resolution.player_died && !intent.ooc && crate::world::scene_change::finished_meal(&last.text);
        if finished {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let r = w.eat(true, false);
            w.set_turn("", "")?;
            r?;
            resolution.lines.push("The meal is already finished. Continue after it.".into());
        }
        if (finished || skip.is_some()) && !resolution.player_died && let Some(pid) = scene.player {
            lock(&world).refresh_condition(pid, &mut resolution)?;
        }
        // However the turn passed its time (a night's sleep, a week's wait, a jump ahead), the town
        // around the player lived it too.
        if sys.offscreen && !resolution.player_died {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let r = w.town_goes_on(&mut if directed { Referee::untroubled() } else { Referee::new() });
            w.set_turn("", "")?;
            match r {
                Ok(ev) if !ev.is_empty() => eprintln!("[ai] the town around them moved on: {} event(s)", ev.len()),
                Ok(_) => {}
                Err(e) => eprintln!("[ai] couldn't bring the town up to today: {e}"),
            }
        }
        // The scenario moves on: milestones reached (each a checkpoint), an ending reached (told
        // by ending_note below), timeline entries come due. Its own switch, Events or not.
        let mut scenario_lines = if !sys.scenario {
            Vec::new()
        } else {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let r = w.advance_scenario();
            w.set_turn("", "")?;
            r?
        };
        // Something the nudge asks to happen comes as one of the turn's events, first. On a turn
        // the player's word decides, it's part of what they decreed instead (nudge::note).
        if !directed && let Some(e) = nudged.as_ref().map(|r| r.event.clone()).filter(|e| !e.is_empty()) {
            scenario_lines.insert(0, e);
        }
        // What comes to the player this turn: the law, grudges, wanderers, thieves, weather,
        // people back from errands (events.rs). Journaled under the turn like the rest. Nothing
        // comes by chance on a turn the player's word decides.
        let event_note = if !sys.events || directed {
            None
        } else {
            let mut w = lock(&world);
            match w.player()? {
                Some(p) => {
                    w.set_turn(&last.id, "")?;
                    let r = (|| {
                        // Without the Tracker no reply moves the clock, and chance runs on it.
                        if !sys.tracker && w.meta("events_at")? == Some(w.now()?.to_string()) {
                            w.advance(5)?;
                        }
                        w.turn_events(&mut Referee::new(), p, &player_name)
                    })();
                    w.set_turn("", "")?;
                    r?
                }
                None => None,
            }
        };
        // What the hours did to the player and those with them: a poison run out, a companion's
        // death. Not chance, so it's told whatever is switched off.
        if !intent.ooc && !resolution.player_died {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let r = w.body_news();
            w.set_turn("", "")?;
            scenario_lines.extend(r?);
        }
        let event_note = crate::world::events::with_event_lines(scenario_lines, event_note);
        // The time of day, when it moved on to a new part of the day.
        let time_note = if !sys.time {
            None
        } else {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let r = w.time_note();
            w.set_turn("", "")?;
            r?
        };
        // An ending reached this turn: the narrator brings the story to it (scenario.rs).
        let ending_note = if !sys.scenario {
            None
        } else {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let hidden = s.scenario_sections();
            let r = w.ending_note(hidden.as_deref());
            w.set_turn("", "")?;
            r?
        };
        // A Scenario whose story has stalled: something its card set in motion presses in
        // (world/pressure.rs). A word to the storyteller isn't a turn in the story, so it doesn't
        // count either way. Without the Referee no outcome is ever written, so nothing can tell a
        // quiet turn from a busy one. A turn the player decided isn't stalling.
        let mut event_note = event_note;
        if sys.scenario && sys.referee && s.is_scenario() && !intent.ooc {
            let arrived = scene_note.as_deref().is_some_and(|n| n.starts_with("<scene"));
            let quiet = !story_options.patient() && !directed && resolution.lines.is_empty() && !arrived && event_note.is_none() && people_note.is_none() && threads_note.is_none() && ending_note.is_none();
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let r = w.stall_step(if !quiet { Lull::None } else if speech::has_speech(&last.text) { Lull::Talk } else { Lull::Quiet });
            w.set_turn("", "")?;
            if let Some(line) = r? {
                eprintln!("[ai] the story stalled; the scenario presses in: {line}");
                event_note = crate::world::events::with_event_lines(vec![line], event_note);
            }
        }
        // Settled last: a resource or a posture the player's words change shows from this turn on.
        if !intent.ooc {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let result = w.observe_turn(&last.text, &story_options);
            w.set_turn("", "")?;
            result?;
        }
        let mut note = resolution.note(&player_name);
        // A question to the storyteller about the game gets the rules it might ask about that
        // only the engine knows, such as what the coins are worth.
        let ooc_note = if intent.ooc && sys.economy { Some(lock(&world).currency_note()?) } else { None };
        for extra in [scene_note, people_note, event_note, threads_note, time_note, ooc_note, ending_note].into_iter().flatten() {
            note = if note.is_empty() { extra } else { format!("{note}\n{extra}") };
        }
        let nudge = nudge::note(nudged.as_ref(), &kept, !directed, people_routed);
        Ok(Some(Resolved { note, recall: intent.recall.clone(), nudge, directed }))
    }

    /* Tracking */

    /// Runs the tracker on the newest narrator message, once per version: it proposes deltas,
    /// Rust checks them against the world, refusals go back with the reasons, up to three tries.
    /// A valid batch is applied under the message and its version, so undo and rerolls cover it.
    /// Does nothing until the tracker's instructions are written.
    async fn track(&self, s: &StoryIn) -> Result<Option<TrackedChanges>, String> {
        if prompt::TRACKER.trim().is_empty() {
            return Ok(None);
        }
        let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword && !m.opening) else { return Ok(None) };
        let variant = story::variant(&reply.text);
        if prose::planning(&reply.text) { return Ok(None); }
        let marker = format!("tracked:{}", reply.id);
        // The turn it answers was the player's word (nudge.rs): everything it shows happened.
        let directed = s.history.len().checked_sub(2).and_then(|i| s.history.get(i)).filter(|m| m.role == "player" && !m.afterword).is_some_and(|m| {
            lock(&self.stories).get(&s.chat_id).notes.get(&note_key(m)).is_some_and(|n| n.directed)
        });
        if directed {
            eprintln!("[ai] tracker: this reply answers the player's word, so the referee's limits are lifted");
        }
        // What the tracker's quotes are checked against: the narration as it reads it, without
        // its dialogue and with the teller's "I" as their name (compose::as_told).
        let plain = compose::as_told(s, &crate::world::speech::without(&reply.text));
        let world = self.world(&s.chat_id)?;
        let (seen, view, schema, ids, voice) = {
            let w = lock(&world);
            if w.meta(&marker)?.as_deref() == Some(variant.as_str()) {
                return Ok(None);
            }
            let view = w.tracker_view()?;
            // Until the player is somewhere in the world there's nothing to track against.
            if view.here.is_none() {
                return Ok(None);
            }
            // The tracker sees one number per thing (ShownIds); ids in its answer are limited to
            // the ones in this view, and turned back into the world's own before anything else.
            let (shown, ids) = view.shown();
            let mut state = json!(shown);
            // Preserve the displayed IDs and give the tracker short identity cues
            // so a description of an existing character can be resolved by sight.
            let mut descriptions = Vec::new();
            for ((id, _, _), (shown_id, _, _)) in view.people.iter().zip(&shown.people) {
                let detail: String = w.db.query_row("SELECT substr(detail,1,100) FROM entities WHERE id=?1", [id], |r| r.get(0)).map_err(|e| e.to_string())?;
                if !detail.is_empty() {
                    descriptions.push(json!([shown_id, compose::clean(&detail)]));
                }
            }
            if !descriptions.is_empty() {
                state["descriptions"] = json!(descriptions);
            }
            let json = state.to_string();
            let schema = ids.schema(&w, &shown, directed, &plain)?;
            let voice = compose::voice_of(s, &view);
            (view, json, schema, ids, voice)
        };
        // The turn it answers jumped the story ahead (clock::skip_ahead): the engine already moved
        // the clock, and the passage may pick up wherever the player is by then.
        let skipped = match s.history.len().checked_sub(2).and_then(|i| s.history.get(i)).filter(|m| m.role == "player") {
            Some(m) => lock(&world).meta("skipped_turn")?.as_deref() == Some(m.id.as_str()),
            None => false,
        };
        // A theft the referee ruled a success on the turn this answers.
        let (loot, player_id) = {
            let w = lock(&world);
            let answers = s.history.len().checked_sub(2).and_then(|i| s.history.get(i)).filter(|m| m.role == "player" && !m.afterword);
            (answers.map(|m| w.loot(&m.id, &m.text)).transpose()?.flatten(), w.player()?)
        };
        // What an applied batch did, for the change notice, and where it sits in the journal, so
        // the notice's Undo can take back exactly that batch (World::untrack). The span is kept
        // outside the journal, like the notice itself.
        let applied = |w: &crate::world::World, from: i64, deltas: &[crate::world::delta::Delta], rested: bool| -> Result<TrackedChanges, String> {
            let to = w.journal_end()?;
            w.keep_tracked_span(&reply.id, &format!("{from},{to},{variant}"))?;
            Ok(TrackedChanges { reply: reply.id.clone(), lines: w.notice_for(&seen, deltas, rested)? })
        };
        // Read to the end with nothing the world would take: that's an answer too. Unmarked, the
        // same reply was read again, three calls long, on every sync until the next one.
        let settle = |w: &mut crate::world::World| -> Result<(), String> {
            w.set_turn(&reply.id, &variant)?;
            let r = w.set_meta(&marker, &variant);
            w.set_turn("", "")?;
            r
        };
        let mut retry: Option<(String, String)> = None;
        let mut failed_calls = 0;
        // The last answer Rust could read, and which of its changes the world refused.
        let mut last: Option<(Vec<crate::world::delta::Delta>, Vec<usize>)> = None;
        let mut told = String::new();
        for attempt in 1..=3 {
            let prompt = compose::tracker_prompt(s, &view, &reply.text, retry.as_ref().map(|(a, b)| (a.as_str(), b.as_str())), directed, skipped);
            let body = profiles::data(engine::SLOT_TRACKER, &prompt, 700, 0.1, schema.clone());
            let text = match llama::complete(&self.http, &self.engine.narrator, body).await {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("[ai] tracker call failed (try {attempt}/3): {e}");
                    failed_calls += 1;
                    continue;
                }
            };
            // What it's shown of this attempt if it has to try again.
            let mut shown = text.clone();
            let refused = match crate::world::delta::parse(&text) {
                Err(r) => {
                    last = None;
                    r
                }
                Ok(deltas) => {
                    let proposed = deltas.len();
                    let deltas = ids.back(deltas);
                    let (deltas, moved) = crate::world::delta::own_changes(deltas, &voice, &plain);
                    let raw = deltas.clone();
                    let (deltas, tidied) = crate::world::delta::tidy(deltas, &seen, &plain);
                    let (deltas, stolen) = crate::world::theft::secure(deltas, &raw, loot.as_ref(), player_id, &plain);
                    for n in moved.iter().chain(&tidied).chain(&stolen) {
                        eprintln!("[ai] tracker: {n}");
                    }
                    // Applied even when the player has already sent their next message: that turn
                    // waits for this prewarm to let go of the narrator slot, so nothing has moved
                    // underneath us, and the changes are journaled under this reply's id and
                    // version, so deleting or rerolling it later still takes them back. Dropping
                    // them here (as this once did) lost every change of a reply the player
                    // answered quickly, since only the newest reply is ever tracked.
                    let mut w = lock(&world);
                    let deltas = w.without_noops(deltas)?;
                    // The refusals count the changes that are left, so a retry is shown those,
                    // in the ids the tracker was shown.
                    if deltas.len() != proposed || !moved.is_empty() || !tidied.is_empty() || stolen.is_some() {
                        shown = json!({ "changes": ids.shown_again(&deltas) }).to_string();
                    }
                    let rested = w.meta("rested")?.as_deref() == Some("1");
                    let from = w.journal_end()?;
                    w.set_turn(&reply.id, &variant)?;
                    // Quotes are checked against the narration without its dialogue: a change
                    // quoting what someone said is refused.
                    let result = w.apply_tracked(&deltas, &plain, directed, Some((&marker,&variant)));
                    w.set_turn("", "")?;
                    match result? {
                        Ok(n) => {
                            eprintln!("[ai] tracker applied {n} change(s){}", if deltas.is_empty() { String::new() } else { format!(": {}", deltas.iter().map(|d| d.label()).collect::<Vec<_>>().join("; ")) });
                            return applied(&w, from, &deltas, rested).map(Some);
                        }
                        Err(r) => {
                            last = Some((deltas, r.iter().map(|x| x.index).collect()));
                            r
                        }
                    }
                }
            };
            eprintln!("[ai] tracker refused (try {attempt}/3): {}", refused.iter().map(|r| r.reason.as_str()).collect::<Vec<_>>().join("; "));
            let reasons = refused.iter().map(|r| format!("change {}: {}", r.index + 1, r.reason)).collect::<Vec<_>>().join("\n");
            // Told why, and it proposed the very same thing again: a third call would be a third
            // copy, and the player's next turn is waiting on this.
            let same = reasons == told;
            told = reasons.clone();
            retry = Some((shown, reasons));
            if same {
                break;
            }
        }
        // The model itself couldn't be reached: that's a real failure, and the error card offers
        // a retry.
        if failed_calls == 3 {
            return Err("the tracker couldn't be reached".into());
        }
        // It kept proposing something the world refuses. The changes it got right still happened
        // in the story (the hours that passed, the thing picked up), so those are kept and only
        // the refused ones are dropped, checked once more as a batch of their own.
        let unreadable = last.is_none();
        if let Some((deltas, bad)) = last {
            let keep: Vec<crate::world::delta::Delta> = deltas.into_iter().enumerate().filter(|(i, _)| !bad.contains(i)).map(|(_, d)| d).collect();
            if !keep.is_empty() {
                let mut w = lock(&world);
                let rested = w.meta("rested")?.as_deref() == Some("1");
                let from = w.journal_end()?;
                w.set_turn(&reply.id, &variant)?;
                let result = w.apply_tracked(&keep, &plain, directed, Some((&marker,&variant)));
                w.set_turn("", "")?;
                return match result? {
                    Ok(n) => {
                        eprintln!("[ai] tracker kept {n} change(s) and dropped {} the world refused: {}", bad.len(), keep.iter().map(|d| d.label()).collect::<Vec<_>>().join("; "));
                        applied(&w, from, &keep, rested).map(Some)
                    }
                    Err(_) => {
                        eprintln!("[ai] tracker gave up on this turn; the world stays as it was");
                        settle(&mut w)?;
                        Ok(None)
                    }
                };
            }
        }
        // A failed parse is retryable. Never record an unapplied batch as successful.
        if unreadable {
            return Err("the tracker could not read the reply; retry to update the world".into());
        }
        eprintln!("[ai] tracker: no proposed change had sufficient evidence");
        settle(&mut lock(&world))?;
        Ok(None)
    }

    /// Keep the previous reply as the retry point until both enabled jobs have
    /// committed. A later turn never advances the world across a failed job on its own: only
    /// the player can choose to go on without it (StoryIn::skip_update), so a model that keeps
    /// failing can't end their story.
    async fn catch_up(&self, s: &StoryIn) -> Result<(), String> {
        if !s.systems.tracker && !s.systems.performer {
            return Ok(());
        }
        let Some(i) = s.history.iter().rposition(|m| m.role == "narrator") else { return Ok(()) };
        let reply = &s.history[i];
        if reply.epilogue || reply.afterword || reply.opening || prose::planning(&reply.text) || compose::is_commentary(&s.history, i)
            || !s.history[..i].iter().rev().any(|m| m.role == "player" && !m.afterword) {
            return Ok(());
        }
        let variant = story::variant(&reply.text);
        let world = self.world(&s.chat_id)?;
        let missed = |job: &str| -> Result<bool, String> { Ok(lock(&world).meta(&format!("{job}:{}", reply.id))?.as_deref() != Some(variant.as_str())) };
        let track = s.systems.tracker && missed("tracked")?;
        let perform = s.systems.performer && missed("performed")?;
        if !track && !perform {
            return Ok(());
        }
        if s.skip_update.as_deref() == Some(reply.id.as_str()) {
            // Marked as read under this reply and version, like a reading that found nothing, so
            // no later sync tries it again and deleting or rerolling the reply takes it back.
            let mut w = lock(&world);
            w.set_turn(&reply.id, &variant)?;
            let marked = [("tracked", track), ("performed", perform)]
                .into_iter()
                .filter(|(_, missing)| *missing)
                .try_for_each(|(job, _)| w.set_meta(&format!("{job}:{}", reply.id), &variant));
            w.set_turn("", "")?;
            marked?;
            eprintln!("[ai] the player went on without the world update for {}", reply.id);
            return Ok(());
        }
        let mut before = s.clone();
        before.history.truncate(i + 1);
        if track {
            tokio::time::timeout(PREP_LIMIT, self.track(&before)).await
                .map_err(|_| "world update pending: tracking timed out".to_owned())?
                .map_err(|e| format!("world update pending: {e}"))?;
        }
        if perform {
            tokio::time::timeout(PREP_LIMIT, self.perform(&before)).await
                .map_err(|_| "world update pending: reactions timed out".to_owned())?
                .map_err(|e| format!("world update pending: {e}"))?;
        }
        Ok(())
    }

    /* NPC minds */

    /// Where the people on the story's cards stand with the player (minds::BONDS), read from the
    /// cards and the opening (prompt::BONDS) once and kept in the world until they change. Given
    /// to each of them in the world (minds.rs apply_bonds), so a lover starts out loving the
    /// player and a sworn enemy hating them, never all neutral. Rust applies it every turn, so
    /// someone met later gets theirs when they appear.
    async fn bond_people(&self, s: &StoryIn) -> Result<(), String> {
        let Some((cards, whole_group, read)) = self.read_bonds(s, queue::PREP, None).await? else { return Ok(()) };
        let world = self.world(&s.chat_id)?;
        let mut wanted: Vec<(Vec<String>, String)> = Vec::new();
        for p in read.people {
            let Some(card) = cards.iter().find(|c| c.0 == p.card) else { continue };
            let mut names = vec![compose::clean(&p.name)];
            // A Solo card's own name finds them too, whatever the read called them.
            if !card.1.is_empty() && !whole_group {
                names.push(card.1.clone());
            }
            names.retain(|n| !n.trim().is_empty());
            if !names.is_empty() && minds::bond_feelings(&p.bond).is_some() {
                wanted.push((names, p.bond));
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        let given = retry_busy(|| {
            let mut w = lock(&world);
            w.set_turn("", "")?;
            w.apply_bonds(&wanted)
        })
        .await?;
        if !given.is_empty() {
            eprintln!("[ai] bonds given: {}", given.join(", "));
        }
        Ok(())
    }

    /// The reading behind `bond_people`, made once and kept in the world's meta under the words it
    /// came from: the cards (label, name, description), whether one card stands for a whole
    /// group, and what it says. None when there's nothing to read. With `seq`, it's work done
    /// ahead: one try, and only while the story is still where it was.
    #[allow(clippy::type_complexity)]
    async fn read_bonds(&self, s: &StoryIn, prio: u8, seq: Option<u64>) -> Result<Option<(Vec<(String, String, String)>, bool, BondsRead)>, String> {
        if prompt::BONDS.trim().is_empty() {
            return Ok(None);
        }
        let world = self.world(&s.chat_id)?;
        let solo = s.card.kind == "character" && s.card.cast.as_deref() != Some("group");
        // (label, name, description): the label names the card in the answer.
        let mut cards: Vec<(String, String, String)> = Vec::new();
        if solo {
            cards.push(("card".into(), compose::clean(&s.card.name), s.card.description.clone()));
        }
        for (i, m) in s.members.iter().enumerate() {
            cards.push((format!("member{}", i + 1), compose::clean(&m.name), m.description.clone()));
        }
        // A Group with no members of its own is read as one card for everyone it names.
        let whole_group = s.card.kind == "character" && !solo && s.members.is_empty();
        if whole_group {
            cards.push(("card".into(), String::new(), s.card.description.clone()));
        }
        cards.retain(|c| !c.2.trim().is_empty());
        if cards.is_empty() {
            return Ok(None);
        }
        let opening = format!("{cards:?}|{}|{}", s.player.description.trim(), compose::opening_text(s).trim());
        let without = story::variant(&opening);
        // A first turn that sets the scene can say who they are to each other too ("my brother
        // and I row out"), when the card's introduction leaves that to the player.
        let key = compose::scene_reply(s).map_or_else(|| without.clone(), |reply| story::variant(&format!("{opening}|{reply}")));
        // Once the story is under way, how everyone began has been settled.
        let begun = s.history.iter().skip_while(|m| m.role != "player").any(|m| m.role == "narrator");
        let cached = lock(&world).meta("bonds")?.and_then(|c| serde_json::from_str::<(String, BondsRead)>(&c).ok()).filter(|(k, _)| *k == key || (begun && *k == without)).map(|(_, r)| r);
        let read = match cached {
            Some(r) => r,
            None => {
                let labels: Vec<String> = cards.iter().map(|c| c.0.clone()).collect();
                let prompt = compose::bonds_prompt(s, &cards);
                let schema = minds::bonds_schema(&labels);
                let body = || profiles::data(SLOT_MISC, &prompt, 400, 0.2, schema.clone());
                let answer = match seq {
                    None => self.ask::<BondsRead>(prio, "bonds", body).await,
                    Some(seq) => {
                        let run = || async {
                            if !self.is_current(&s.chat_id, seq) {
                                return Err("the story moved on".to_string());
                            }
                            llama::complete(&self.http, &self.engine.narrator, body()).await
                        };
                        self.gpu.run(prio, "bonds ahead", run).await.and_then(|t| serde_json::from_str(t.trim()).map_err(|e| e.to_string()))
                    }
                };
                match answer {
                    Ok(r) => {
                        lock(&world).set_meta("bonds", &serde_json::to_string(&(key, &r)).unwrap_or_default())?;
                        eprintln!("[ai] read the cards' bonds: {}", r.people.iter().map(|p| format!("{} {}", p.name, p.bond)).collect::<Vec<_>>().join(", "));
                        r
                    }
                    Err(e) => {
                        eprintln!("[ai] couldn't read the cards' bonds: {e}");
                        return Ok(None);
                    }
                }
            }
        };
        Ok(Some((cards, whole_group, read)))
    }
    /// After a narrator message: the Performer says how it landed inside each named person who
    /// is here and came up in it (feelings, a memory of the player, what they mean to do). Rust
    /// caps every shift (minds.rs) and applies it under the message and its version, so deleting
    /// or rerolling it undoes it, like the tracker. Runs in the prewarm while the narrator slot is
    /// held, so the world can't change underneath it. Nobody who matters came up, no call.
    async fn perform(&self, s: &StoryIn) -> Result<(), String> {
        if compose::ooc_turn(s) { return Ok(()); }
        let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword && !m.opening) else { return Ok(()) };
        let variant = story::variant(&reply.text);
        if prose::planning(&reply.text) { return Ok(()); }
        let marker = format!("performed:{}", reply.id);
        let player_name = compose::clean(&s.player.name);
        let player_msg = s.history.iter().rev().nth(1).filter(|m| m.role == "player" && !m.afterword);
        let player_turn = player_msg.map(|m| m.id.as_str()).unwrap_or("");
        let isolated = player_msg.is_some_and(|m| lock(&self.stories).get(&s.chat_id).notes.get(&note_key(m)).is_some_and(|n| n.isolated));
        let world = self.world(&s.chat_id)?;
        let jobs = {
            let mut w = lock(&world);
            if w.meta(&marker)?.as_deref() == Some(variant.as_str()) {
                return Ok(());
            }
            // Save evidence first. A timeout, failed parse or retry cannot invent or
            // discard a listener. The source_turn index makes repeated prewarms idempotent.
            w.set_turn(&reply.id, &variant)?;
            let visible = if isolated { reply.text.split('[').next().unwrap_or_default() } else { &reply.text };
            let result = w.hear_reply(visible, &reply.text, player_msg.map(|m| m.text.as_str()).unwrap_or(""));
            w.set_turn("", "")?;
            result?;
            w.reaction_jobs(player_turn, &reply.id, &player_name)?
        };
        let started = std::time::Instant::now();
        let mut reactions = Vec::new();
        let asked = jobs.iter().map(|job| (compose::performer_prompt(s, &job.body), minds::personal_schema(job.id, &job.peers))).collect();
        let eligible = jobs.len();
        let lanes = eligible.min(engine::PERFORMERS.len());
        self.reaction_lanes.fetch_or((1usize << lanes) - 1, std::sync::atomic::Ordering::Relaxed);
        let answers: Vec<CastOut<minds::Reaction>> = self.perform_all("performer", 340, asked).await?;
        for (job, out) in jobs.into_iter().zip(answers) {
            if let Some(mut reaction) = out.cast.into_iter().find(|r| r.id == job.id) {
                job.restrict(&mut reaction);
                reactions.push((reaction, job.peers));
            }
        }
        let n = retry_busy(|| {
            let mut w = lock(&world);
            w.set_turn(&reply.id, &variant)?;
            let r = w.commit_reactions(&reactions, &marker, &variant);
            w.set_turn("", "")?;
            r
        })
        .await?;
        eprintln!(
            "[ai] performer: {n} reacted from {} eligible job(s) ({}ms): {}",
            eligible,
            started.elapsed().as_millis(),
            reactions.iter().map(|(c, _)| format!("{} trust {:+} affection {:+} fear {:+}", c.id, c.trust, c.affection, c.fear)).collect::<Vec<_>>().join("; ")
        );
        Ok(())
    }

    /// One request a person, each with only their own evidence, spread over the Performer's slots
    /// so the next turn waits about as long for three people as for one. Answers come back in the
    /// order they were asked for; one that fails for good fails them all, to be retried together.
    async fn perform_all<T: serde::de::DeserializeOwned>(&self, label: &str, tokens: u32, asked: Vec<(String, Value)>) -> Result<Vec<T>, String> {
        let lanes = engine::PERFORMERS.iter().enumerate().map(|(lane, &slot)| {
            let mine: Vec<_> = asked.iter().enumerate().skip(lane).step_by(engine::PERFORMERS.len()).collect();
            async move {
                let mut out = Vec::with_capacity(mine.len());
                for (i, (prompt, schema)) in mine {
                    out.push((i, self.ask::<T>(queue::PREP, label, || profiles::data(slot, prompt, tokens, 0.4, schema.clone())).await?));
                }
                Ok::<_, String>(out)
            }
        });
        let mut done: Vec<(usize, T)> = futures_util::future::try_join_all(lanes).await?.into_iter().flatten().collect();
        done.sort_by_key(|(i, _)| *i);
        Ok(done.into_iter().map(|(_, v)| v).collect())
    }

    /// A card with scenario sections (Goal, Milestones, Endings, Timeline): the Scenarist turns
    /// them into conditions Rust checks, once per version of the card. Story setup, not
    /// journaled: the scenario belongs to the card, not to a turn.
    async fn compile_scenario(&self, s: &StoryIn) -> Result<(), String> {
        let Some(sections) = s.scenario_sections() else { return Ok(()) };
        let world = self.world(&s.chat_id)?;
        if !lock(&world).scenario_stale(&sections)? {
            return Ok(());
        }
        let prompt = compose::scenarist_prompt(s, &sections);
        let schema = crate::world::scenario::scenario_schema();
        let out: crate::world::scenario::Scenario = self.ask(queue::PREP, "scenarist", || profiles::data(SLOT_MISC, &prompt, 1500, 0.2, schema.clone())).await?;
        let mut w = lock(&world);
        w.set_turn("", "")?;
        eprintln!("[ai] scenario: {} milestone(s), {} ending(s), {} timeline entr(ies)", out.milestones.len(), out.endings.len(), out.timeline.len());
        w.set_scenario(&sections, out)
    }

    /// What a Scenario card sets in motion, read once per version of the card and its opening,
    /// in the background (world/pressure.rs). It's only needed once the story stalls.
    async fn find_pressures(self: Arc<Self>, s: Arc<StoryIn>) {
        // One read per story at a time: a sync while it's under way doesn't start another.
        static READING: StdMutex<Option<std::collections::HashSet<String>>> = StdMutex::new(None);
        if !lock(&READING).get_or_insert_with(Default::default).insert(s.chat_id.clone()) {
            return;
        }
        if let Err(e) = self.find_pressures_now(&s).await {
            eprintln!("[ai] pressures failed: {e}");
        }
        if let Some(r) = lock(&READING).as_mut() {
            r.remove(&s.chat_id);
        }
    }

    async fn find_pressures_now(&self, s: &StoryIn) -> Result<(), String> {
        let Some(opening) = s.history.first().filter(|m| m.role == "narrator" && !m.text.trim().is_empty()) else { return Ok(()) };
        let cards: String = s.cards().map(|c| format!("{}\n{}\n", c.name, crate::world::scenario::split(&c.description).0)).collect();
        let source = cards + &opening.text;
        let world = self.world(&s.chat_id)?;
        if !lock(&world).pressures_stale(&source)? {
            return Ok(());
        }
        let prompt = compose::pressures_prompt(s, &opening.text);
        let schema = crate::world::pressure::schema();
        let out: crate::world::pressure::PressuresIn = self.ask(queue::LIVES, "pressures", || profiles::data(SLOT_MISC, &prompt, 900, 0.4, schema.clone())).await?;
        // Kept unless the same card and opening were read meanwhile.
        let n = retry_busy(|| {
            let mut w = lock(&world);
            if !w.pressures_stale(&source)? {
                return Ok(None);
            }
            w.set_turn("", "")?;
            w.set_pressures(&source, out.pressures.clone()).map(Some)
        })
        .await?;
        if let Some(n) = n {
            eprintln!("[ai] pressures: {n} in motion: {}", out.pressures.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(" | "));
        }
        Ok(())
    }

    /* Nudges */

    /// Who a nudge may set an aim for: the people with a mind where the player is, when the
    /// Performer plays them.
    fn nudge_people(&self, s: &StoryIn) -> Vec<(i64, String)> {
        if !(s.systems.world && s.systems.performer) {
            return Vec::new();
        }
        let Ok(world) = self.world(&s.chat_id) else { return Vec::new() };
        let w = lock(&world);
        let here = (|| match w.player()? {
            Some(p) => w.entity_location(p),
            None => Ok(None),
        })();
        match here {
            Ok(Some(l)) => w.minded_at(l).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// What the Prompter makes of a nudge (nudge.rs), kept per story by its words.
    /// `as_words_on_failure`: a nudge it couldn't read goes to the storyteller as the player
    /// wrote it, and that's kept too, so a reroll of the turn reads it the same way.
    /// `for_these`: only a reading made with the same people there will do. "She finally tells
    /// him" set the aims of whoever was there when it was first read, and the same words sent
    /// somewhere else gave those people's aims to nobody.
    async fn read_nudge(&self, s: &StoryIn, text: &str, prio: u8, as_words_on_failure: bool, for_these: bool) -> Result<nudge::Reading, String> {
        let key = nudge::key(text);
        let people = self.nudge_people(s);
        let cast = nudge::cast(&people);
        if let Some(r) = lock(&self.stories).get(&s.chat_id).reading(&key, for_these.then_some(cast.as_str())) {
            return Ok(r);
        }
        let ids: Vec<i64> = people.iter().map(|(id, _)| *id).collect();
        let prompt = compose::prompter_prompt(s, &people, text);
        let schema = nudge::schema(&ids);
        let reading = match self.ask::<nudge::Reading>(prio, "prompter", || profiles::data(SLOT_MISC, &prompt, 400, 0.2, schema.clone())).await {
            Ok(r) => r.checked(&people),
            Err(e) if as_words_on_failure => {
                eprintln!("[ai] couldn't read the nudge, it goes to the storyteller as written: {e}");
                nudge::Reading::plain(text)
            }
            Err(e) => return Err(e),
        };
        crate::logs::line(&format!(
            "[ai] nudge read: keep {}, heat {}, overrides {}, {} aim(s), event {:?}, direction {:?}",
            reading.keep,
            reading.heat,
            reading.overrides,
            reading.people.len(),
            reading.event,
            reading.direction
        ));
        let mut st = lock(&self.stories);
        st.get(&s.chat_id).keep_reading(&key, &cast, reading.clone());
        st.save(&s.chat_id);
        Ok(reading)
    }

    /// The newest player turn's nudge and the ones the player keeps, read. Kept ones were
    /// usually read when they were sent, so this is mostly the cache. `resolving`: the turn is
    /// being resolved now, so its own nudge is read for who is here; afterwards (a reroll) it
    /// keeps the reading the turn was resolved with.
    async fn nudges(&self, s: &StoryIn, prio: u8, resolving: bool) -> (Option<nudge::Reading>, Vec<nudge::Reading>) {
        let own = s.history.last().filter(|m| m.role == "player" && !m.afterword).map(|m| m.nudge.trim().to_string()).filter(|t| !t.is_empty());
        let own_key = own.as_deref().map(nudge::key);
        let this = match own {
            Some(t) => self.read_nudge(s, &t, prio, true, resolving).await.ok(),
            None => None,
        };
        let mut kept = Vec::new();
        // A nudge kept after it already went out with this turn is only said once.
        let texts: Vec<&str> = s.kept.iter().map(|k| k.trim()).filter(|k| !k.is_empty() && own_key.as_deref() != Some(nudge::key(k).as_str())).take(nudge::MAX_KEPT).collect();
        for k in texts {
            if let Ok(r) = self.read_nudge(s, k, prio, true, false).await {
                kept.push(r);
            }
        }
        (this, kept)
    }

    /// When a fight is on and people with a mind are in it without a plan: the Performer's
    /// <fight> says how each fights (world/tactics.rs). In the prewarm, so the next round plays
    /// it. Applied under the message and its version; deleting or rerolling it undoes it.
    async fn plan_fights(&self, s: &StoryIn) -> Result<(), String> {
        let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword) else { return Ok(()) };
        let variant = story::variant(&reply.text);
        let player_name = compose::clean(&s.player.name);
        let world = self.world(&s.chat_id)?;
        let ids = {
            let w = lock(&world);
            let Some(here) = w.player()?.map(|p| w.entity_location(p)).transpose()?.flatten() else { return Ok(()) };
            if !w.danger_lock(here)? { return Ok(()) }
            w.need_plans(here)?
        };
        let mut asked = Vec::with_capacity(ids.len());
        let mut facing = Vec::with_capacity(ids.len());
        for id in ids {
            let w = lock(&world);
            let cast = w.cast_block(&[id], &player_name, false)?;
            let (fight, targets, abilities) = w.fight_block(&[id], &player_name)?;
            let job = format!("<fight/>\n<time>{}</time>\n{cast}\n{fight}", crate::world::clock::describe(w.now()?));
            asked.push((compose::performer_prompt(s, &job), crate::world::tactics::fight_schema(&[id], &targets, &abilities)));
            facing.push((id, targets));
        }
        let answers: Vec<CastOut<crate::world::tactics::Plan>> = self.perform_all("performer fight", 170, asked).await?;
        for ((id, targets), out) in facing.into_iter().zip(answers) {
            retry_busy(|| {
                let mut w = lock(&world);
                w.set_turn(&reply.id, &variant)?;
                let r = w.apply_fight_plans(&out.cast, &[id], &targets);
                w.set_turn("", "")?;
                r
            }).await?;
        }
        Ok(())
    }

    /// While the player reads and types: people they've dealt with who've been out of sight for a
    /// day or more catch up on their own lives (the Performer's <offscreen>), a few at a time at
    /// idle priority. Thrown away if the story moves on meanwhile; the next quiet moment redoes it.
    async fn offscreen(self: Arc<Self>, s: Arc<StoryIn>, seq: u64) {
        if let Err(e) = self.offscreen_turn(&s, seq).await {
            eprintln!("[ai] offscreen failed: {e}");
        }
    }

    async fn offscreen_turn(&self, s: &StoryIn, seq: u64) -> Result<(), String> {
        let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword) else { return Ok(()) };
        let player_name = compose::clean(&s.player.name);
        let world = self.world(&s.chat_id)?;
        let (ids, here) = {
            let w = lock(&world);
            let here = w.player()?.map(|p| w.entity_location(p)).transpose()?.flatten();
            (w.offscreen_due(here, 4)?, here)
        };
        let variant = story::variant(&reply.text);
        for id in ids {
            if !self.is_current(&s.chat_id, seq) { break }
            let (job, places) = {
                let w = lock(&world);
                let cast = w.cast_block(&[id], &player_name, true)?;
                let (pblock, places) = w.offscreen_places(&[id], here)?;
                (format!("<offscreen/>\n<time>{}</time>\n{cast}\n{pblock}", crate::world::clock::describe(w.now()?)), places)
            };
            let prompt = compose::performer_prompt(s, &job);
            let schema = minds::offscreen_schema(&[id], &places);
            let out: CastOut<minds::Offscreen> =
                self.ask(queue::LIVES, "performer offscreen", || profiles::data(engine::SLOT_PERFORMER, &prompt, 250, 0.6, schema.clone())).await?;
            retry_busy(|| {
                let mut w = lock(&world);
                if !self.is_current(&s.chat_id, seq) { return Ok(0) }
                w.set_turn(&reply.id, &variant)?;
                let r = (|| {
                    let tx = w.tx()?;
                    let n = w.apply_offscreen(&out.cast, &[id], &places, here)?;
                    tx.commit().map_err(|e|e.to_string())?;
                    Ok(n)
                })();
                w.set_turn("", "")?;
                r
            }).await?;
        }
        Ok(())
    }

    /* Threads */

    /// While the player reads and types: the Archivist looks at the exchanges since it last
    /// looked and says which threads moved and which began (world/threads.rs), three exchanges at
    /// a time until it has caught up. Applied under the newest narrator message and its version,
    /// like the tracker, so deleting or rerolling it undoes the changes. A reading the story moves
    /// on from is thrown away, and the next one starts from the same place.
    async fn keep_threads(self: Arc<Self>, s: Arc<StoryIn>, seq: u64) {
        // One reading per story at a time: syncs that follow each other closely (an edit, the
        // choices drawer, switching stories) each started one, and the Archivist read the same
        // exchange twice in a row (friend's logs, Dec 2026). The later sync's reading is the one
        // that matters. It isn't dropped, though: the one under way is thrown away once the
        // story has moved on, and with both gone what was said in between was never read when
        // someone played fast. The newest is kept and read next.
        let chat = s.chat_id.clone();
        {
            let mut reading = lock(&self.reading);
            if let Some(next) = reading.get_mut(&chat) {
                *next = Some((s, seq));
                return;
            }
            reading.insert(chat.clone(), None);
        }
        let mut job = (s, seq);
        loop {
            if let Err(e) = self.keep_threads_turn(&job.0, job.1).await {
                eprintln!("[ai] archivist failed: {e}");
            }
            let mut reading = lock(&self.reading);
            match reading.get_mut(&chat).and_then(Option::take) {
                Some(next) => job = next,
                None => {
                    reading.remove(&chat);
                    return;
                }
            }
        }
    }

    /// The next stretch of the story for the Archivist: from after the message it last looked at
    /// (`after`), three exchanges at most, ending on a reply. The last stretch always holds the
    /// whole newest exchange (a reroll is looked at again from its player turn).
    fn next_reading(h: &[compose::MessageIn], after: Option<usize>) -> std::ops::Range<usize> {
        const BATCH: usize = 6;
        if h.is_empty() { return 0..0; }
        let from = match after {
            Some(i) if i >= h.len() => h.iter().rposition(|m| m.role == "player").unwrap_or(h.len() - 1),
            Some(i) => i,
            // Include the introduction as context without splitting a third exchange.
            None if h[0].role == "narrator" && h.len() == BATCH + 1 => return 0..h.len(),
            None => 0,
        };
        if h.len() - from <= BATCH {
            return from..h.len();
        }
        let most = (from + BATCH).min(h.len());
        let end = (from + 1..=most).rev().find(|&e| h[e - 1].role == "narrator").unwrap_or(most);
        from..end
    }

    async fn keep_threads_turn(&self, s: &StoryIn, seq: u64) -> Result<(), String> {
        if prompt::ARCHIVIST.trim().is_empty() {
            return Ok(());
        }
        let h = &s.history;
        let Some(reply) = h.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword && !m.text.trim().is_empty()) else { return Ok(()) };
        let variant = story::variant(&reply.text);
        let mark = |m: &compose::MessageIn| format!("{}:{}", m.id, story::variant(&m.text));
        let done = mark(reply);
        let world = self.world(&s.chat_id)?;
        // Resolve the saved cursor once per job. Advance by index after each
        // successful commit instead of rescanning a long transcript per batch.
        let mut after = {
            let upto = lock(&world).meta("threads_upto")?;
            if upto.as_deref() == Some(done.as_str()) { return Ok(()); }
            upto.as_deref().and_then(|u| u.rsplit_once(':')).and_then(|(id, version)| {
                let i = h.iter().rposition(|m| m.id == id)?;
                Some(if story::variant(&h[i].text) == version { i + 1 } else { i.saturating_sub(1) })
            })
        };
        // Every reading but the last moves on past at least one message.
        while self.is_current(&s.chat_id, seq) {
            let (ids, block, at, range) = {
                let w = lock(&world);
                let range = Self::next_reading(h, after);
                let now = w.now()?;
                // What was said a while ago is read as of then.
                let at = if range.end == h.len() { now } else { w.told_at(&h[range.end - 1].id)?.unwrap_or(now) };
                let (ids, block) = w.threads_for_keeper()?;
                (ids, block, at, range)
            };
            let end = range.end;
            let upto = mark(&h[end - 1]);
            let story_text = compose::exchange(s, range, 2500);
            let started = std::time::Instant::now();
            let out: crate::world::threads::Keeping = if story_text.trim().is_empty() {
                Default::default()
            } else {
                let time = crate::world::clock::describe(at);
                let prompt = compose::archivist_prompt(s, &format!("<time>{time}</time>\n{block}\n<story>\n{story_text}\n</story>"));
                let schema = crate::world::threads::keeper_schema(&ids);
                self.ask(queue::THREADS, "archivist", || profiles::data(engine::SLOT_ARCHIVIST, &prompt, 500, 0.2, schema.clone())).await?
            };
            let r = retry_busy(|| {
                let mut w = lock(&world);
                // Checked while holding the world, so a sync can't slip in between.
                if !self.is_current(&s.chat_id, seq) {
                    return Ok(None);
                }
                w.set_turn(&reply.id, &variant)?;
                let r = w.keep_reading(&out, &ids, at, &upto);
                w.set_turn("", "")?;
                r.map(Some)
            })
            .await?;
            let Some((changed, opened)) = r else { return Ok(()) };
            after = Some(end);
            // Only what the world took: new threads that repeat an open one aren't opened, and once
            // were listed here as if they had been.
            if !changed.is_empty() || !opened.is_empty() {
                eprintln!(
                    "[ai] archivist ({}ms): {} moved, {} opened: {}",
                    started.elapsed().as_millis(),
                    changed.len(),
                    opened.len(),
                    changed
                        .iter()
                        .map(|&i| format!("#{} {}", out.update[i].id, out.update[i].status))
                        .chain(opened.iter().map(|&i| format!("+{} {}", out.open[i].kind, out.open[i].text)))
                        .collect::<Vec<_>>()
                        .join("; ")
                );
            }
            if end == h.len() { break; }
        }
        Ok(())
    }

    /// Every few days of story time, while the player reads and types: the Developer moves the
    /// wider world (world/developer.rs). Applied under the newest narrator message and its
    /// version, so deleting it undoes the report. Thrown away if the story moves on meanwhile.
    async fn develop(self: Arc<Self>, s: Arc<StoryIn>, seq: u64) {
        if let Err(e) = self.develop_turn(&s, seq).await {
            eprintln!("[ai] developer failed: {e}");
        }
    }

    async fn develop_turn(&self, s: &StoryIn, seq: u64) -> Result<(), String> {
        if prompt::DEVELOPER.trim().is_empty() {
            return Ok(());
        }
        let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword && !m.text.trim().is_empty()) else { return Ok(()) };
        let variant = story::variant(&reply.text);
        let world = self.world(&s.chat_id)?;
        let player_name = compose::clean(&s.player.name);
        let (places, factions, job) = {
            let mut w = lock(&world);
            w.set_turn(&reply.id, &variant)?;
            let due = w.developer_due();
            w.set_turn("", "")?;
            if !due? {
                return Ok(());
            }
            match w.developer_input(&mut Referee::new(), &player_name)? {
                Some(x) => x,
                None => return Ok(()),
            }
        };
        let prompt = compose::developer_prompt(s, &job);
        let schema = crate::world::developer::dev_schema(&places, &factions);
        let started = std::time::Instant::now();
        let out: crate::world::developer::Development =
            self.ask(queue::LIVES, "developer", || profiles::data(SLOT_MISC, &prompt, 900, 0.5, schema.clone())).await?;
        let r = retry_busy(|| {
            let mut w = lock(&world);
            if !self.is_current(&s.chat_id, seq) {
                return Ok(None);
            }
            w.set_turn(&reply.id, &variant)?;
            let r = w.apply_development(&out, &places, &factions);
            w.set_turn("", "")?;
            r.map(Some)
        })
        .await?;
        let Some(r) = r else { return Ok(()) };
        eprintln!(
            "[ai] developer ({}ms): {} place(s) shifted: {}",
            started.elapsed().as_millis(),
            r,
            out.places.iter().map(|p| p.what.as_str()).collect::<Vec<_>>().join(" | ")
        );
        Ok(())
    }

    /// The "Previously" card for a player coming back: one paragraph, for their eyes only.
    /// Only after real time away (RECAP_AWAY_SECS since a narrator message last finished) and
    /// with enough story to recap; cached per story position, so reopening doesn't rewrite it.
    async fn recap(&self, s: &StoryIn) -> Result<Option<String>, String> {
        let h = &s.history;
        let Some(last) = h.last() else { return Ok(None) };
        if h.iter().filter(|m| !m.afterword).count() < RECAP_MIN_MESSAGES {
            return Ok(None);
        }
        // A story that's over (the hero fell, or it reached its ending, and the epilogue was
        // written) gets one too, about
        // how it ended: playtest 3 came back to one after 70 minutes and got nothing.
        let ended = h.iter().rposition(|m| m.epilogue);
        let key = format!("{}:{}", last.id, story::variant(&last.text));
        {
            let mut st = lock(&self.stories);
            let state = st.get(&s.chat_id);
            let now = unix_now();
            if state.last_played == 0 || now.saturating_sub(state.last_played) < RECAP_AWAY_SECS {
                return Ok(None);
            }
            if state.recap_key == key && !state.recap_text.is_empty() && !prose::planning(&state.recap_text) {
                return Ok(Some(state.recap_text.clone()));
            }
        }
        let world = self.world(&s.chat_id)?;
        let (now_block, threads) = {
            let w = lock(&world);
            let time = crate::world::clock::describe(w.now()?);
            let pid = w.player()?;
            let here = pid.map(|p| w.entity_location(p)).transpose()?.flatten();
            let place = w.place_name(here)?;
            let condition = match pid {
                Some(p) => w.condition_of(p)?,
                None => String::new(),
            };
            let mut now = format!("<now time=\"{}\"", compose::attr(&time));
            if !place.is_empty() {
                now += &format!(" place=\"{}\"", compose::attr(&place));
            }
            if !condition.is_empty() {
                now += &format!(" condition=\"{}\"", compose::attr(&condition));
            }
            (now + "/>", w.threads_for_recap()?)
        };
        // Ended: the story up to and including its epilogue (afterword talk isn't the story).
        let upto = ended.map(|i| i + 1).unwrap_or(h.len());
        let recent = upto.saturating_sub(10)..upto;
        let job = format!("{}{now_block}\n{threads}\n<story>\n{}\n</story>", match ended.map(|i| h[i].finale) {
            // A story closed at one of its endings is over with its hero still standing.
            Some(true) => "<ended how=\"closed\"/>\n",
            Some(false) => "<ended how=\"died\"/>\n",
            None => "",
        }, compose::exchange(s, recent, 1800));
        let prompt = compose::recap_prompt(s, &job);
        let bans = self.bans().await.clone();
        let mut body = profiles::prose(SLOT_MISC, &prompt, 300, 0.6, &bans);
        body["stop"] = json!(["<turn|>", "<|turn>"]);
        let (text, cut) = self.gpu.run(queue::DIRECTOR, "recap", || llama::complete_full(&self.http, &self.engine.narrator, body.clone())).await?;
        if cut { return Ok(None); }
        let text = sanitize::clean_text(&text).replace(['\u{2014}', '\u{2013}'], ", ");
        let text = text.trim().to_string();
        if text.is_empty() {
            return Ok(None);
        }
        let mut st = lock(&self.stories);
        let state = st.get(&s.chat_id);
        state.recap_key = key;
        state.recap_text = text.clone();
        st.save(&s.chat_id);
        Ok(Some(text))
    }

    /* Embeddings, for memory and Codex search */

    /// EmbeddingGemma 2's retrieval prompts: queries as a search, documents (memory passages)
    /// with no title.
    pub async fn embed(&self, texts: &[String], query: bool) -> Result<Vec<Vec<f32>>, String> {
        let input: Vec<String> = texts
            .iter()
            .map(|t| {
                let t = memory::clip(t.trim(), EMBED_CHARS);
                if query { format!("task: search result | query: {t}") } else { format!("title: none | text: {t}") }
            })
            .collect();
        self.embed_raw(&input).await
    }

    /// Documents with a title: a Codex entry's keywords are its title. Ones already embedded
    /// earlier this session (another chat with the same Codex) come from `doc_vecs`.
    pub async fn embed_docs(&self, docs: &[(String, String)]) -> Result<Vec<Vec<f32>>, String> {
        let input: Vec<String> = docs
            .iter()
            .map(|(title, text)| {
                let title = title.replace('|', ",");
                let title = if title.trim().is_empty() { "none" } else { title.trim() };
                format!("title: {} | text: {}", memory::clip(title, 512), memory::clip(text.trim(), EMBED_CHARS))
            })
            .collect();
        let mut out: Vec<Option<Vec<f32>>> = {
            let known = lock(&self.doc_vecs);
            input.iter().map(|t| known.get(t).cloned()).collect()
        };
        let missing: Vec<String> = input.iter().zip(&out).filter(|(_, v)| v.is_none()).map(|(t, _)| t.clone()).collect();
        if !missing.is_empty() {
            let made = self.embed_raw(&missing).await?;
            if made.len() != missing.len() {
                return Err("the embedding model returned the wrong number of vectors".into());
            }
            let mut known = lock(&self.doc_vecs);
            if known.len() + made.len() > DOC_VECS_MAX {
                known.clear();
            }
            let mut fresh = missing.into_iter().zip(made);
            for slot in out.iter_mut().filter(|v| v.is_none()) {
                let (text, v) = fresh.next().expect("one vector per missing text");
                known.insert(text, v.clone());
                *slot = Some(v);
            }
        }
        Ok(out.into_iter().map(|v| v.expect("every text has its vector")).collect())
    }

    async fn embed_raw(&self, input: &[String]) -> Result<Vec<Vec<f32>>, String> {
        self.engine.embedder.ready().await?;
        let mut out = Vec::with_capacity(input.len());
        for chunk in input.chunks(EMBED_BATCH) {
            let mut bounded = Vec::with_capacity(chunk.len());
            for doc in chunk {
                let mut text = doc.as_str();
                // The embedding server has its own tokenizer and a 2048-token context.
                // The ordinary short passage never needs a second server round trip.
                while text.len() > 1900 {
                    let tokens = llama::tokenize(&self.http, &self.engine.embedder, text).await?.len();
                    if tokens > 0 && tokens <= 2040 {
                        break;
                    }
                    let next = (text.len() * 2000).checked_div(tokens).unwrap_or(1900);
                    text = memory::clip(text, next);
                }
                bounded.push(text.to_owned());
            }
            for v in llama::embed(&self.http, &self.engine.embedder, &bounded).await? {
                if v.len() != EMBED_DIMS || v.iter().any(|x| !x.is_finite()) {
                    return Err("the embedding model returned a broken vector".into());
                }
                out.push(v);
            }
        }
        Ok(out)
    }

    /// Streams a narrator slot generation (a reply or an epilogue) with every failsafe on.
    async fn narrate_job(&self, story: &StoryIn, job: &str, open: Open, on_text: &Channel<String>) -> Result<Fate, String> {
        let chat = story.chat_id.clone();
        // From the moment the player sends, background work steps aside.
        let _turn = self.gpu.hold(queue::TURN);
        let mut cancel = self.job(job);
        self.take_over(&chat, job);
        let result = async {
            self.engine.narrator.ready().await?;
            let bans = self.bans().await.clone();
            let mut slot = self.slot0.lock().await;
            // Cancelled while waiting, or superseded by a newer request for the same job (the
            // page re-sends in-flight requests when it reloads): either way, nothing to do.
            // Checking consumes the receiver, so it's never waited on again after this.
            if !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
                return self.fate(&chat);
            }
            // Let a queued sync commit the previous reply before superseding its work.
            self.bump(&chat);
            self.narrating.send_replace(true);
            let _busy = Busy(&self.narrating);
            let fate = self.sync_world(story)?;
            self.claim_slot(&mut slot, &chat).await;
            // A new player message is interpreted and resolved first; the narrator then writes
            // from the outcome. The resolution may have killed the player, so fate is read again.
            // Meanwhile the CPU embedder makes the turn's search vector for memory and Codex.
            let what = match open {
                Open::Reply => "reply",
                Open::Epilogue => "epilogue",
                Open::NewLife => "new life opening",
                Open::None => "prewarm",
            };
            crate::logs::line(&format!(
                "[story] {what} for \"{}\" ({}, chat {}), {} messages{}; systems: {}",
                story.card.name,
                story.card.kind,
                story.chat_id,
                story.history.len(),
                story.reroll_of.as_deref().map(|r| format!(", rerolling {r}")).unwrap_or_default(),
                story.systems.describe()
            ));
            if let Some(m) = story.history.last().filter(|m| open == Open::Reply && m.role == "player") {
                crate::logs::block(&format!("[chat] PLAYER {} ({})", story.player.name, m.id), &m.text);
                if !m.cue.is_empty() {
                    crate::logs::line(&format!("[chat] CUE {}", m.cue.join(", then ")));
                }
                if !m.nudge.trim().is_empty() {
                    crate::logs::block("[chat] NUDGE", &m.nudge);
                }
                if !story.kept.is_empty() {
                    crate::logs::block("[chat] KEPT NUDGES", &story.kept.join("\n"));
                }
            }
            let (outcome, query) = if open == Open::Reply {
                let (resolved, query) = tokio::join!(self.resolve_turn(story), self.turn_query(story));
                (resolved?, query)
            } else {
                (None, Query::default())
            };
            if let Some(o) = outcome.as_ref().filter(|o| !o.note.trim().is_empty()) {
                crate::logs::block("[gm] engine note for this turn", &o.note);
            }
            if let Some(o) = outcome.as_ref().filter(|o| !o.nudge.is_empty()) {
                crate::logs::block(if o.directed { "[gm] the player's word decides this turn" } else { "[gm] the player's nudge" }, &o.nudge);
            }
            let fate = if outcome.is_some() { self.fate(&chat)? } else { fate };
            let built = std::time::Instant::now();
            let requests = self.reply_requests(story, open, outcome.as_ref(), &query).await?;
            let build_ms = built.elapsed().as_millis();
            // Rerolls of the same turn get a little more heat so they don't land on the same lines.
            let rerolls = {
                let h = requests.iter().fold(0u64, |hash, part| hash.rotate_left(7) ^ story::hash(&part.prompt));
                let mut m = lock(&self.last_prompt);
                let e = m.entry(chat.clone()).or_insert((0, 0));
                if e.0 == h { e.1 += 1 } else { *e = (h, 0) }
                e.1
            };
            // The narrator's sampler and banned words from Settings > Local, read each turn.
            let tuned = local::config();
            let temperature = tuned.temperature as f32 + 0.05 * rerolls.min(2) as f32;
            let budget = if open == Open::Epilogue { EPILOGUE_TOKENS } else { profiles::reply_tokens(&story.profile.length) };
            let parts = requests.len() as u32;
            // What the player actually saw, for the session log.
            let mut told = String::new();
            // Overused names and the player's banned words never reach the player (names.rs).
            // Steering past one uses the local model's tokens, so it stands down while the online
            // API narrates (api.rs).
            let local_writes = !(api::narrating() || self.engine.narrator.is_offline());
            let banned = if local_writes { names::banned_for(story) } else { Vec::new() };
            let words = if local_writes { tuned.banned_words.clone() } else { Vec::new() };
            // Phrases learned from the player's own rerolls and edits ride the same guard.
            let learned = if local_writes { phrases::for_story(story) } else { Vec::new() };
            for request in requests {
                let prompt = &request.prompt;
                let isolated = parts > 1 || request.speaker.is_some();
                let limit = if isolated { (budget / parts).clamp(80, 180) } else { budget };
                let first = profiles::narrator(SLOT_NARRATOR, prompt, limit, temperature, &bans, &tuned);
                let seed = first["seed"].clone();
                let mut filter = sanitize::DashFilter::default();
                let mut private = sanitize::Redactions::default();
                // World results may be narrated, but they never authorize player
                // dialogue. A reroll can reuse the note without a new resolution.
                let current = prompt.rsplit_once("<|turn>user").map_or("", |(_, t)| t);
                let mut agency = story.history.last().filter(|m| {
                    open == Open::Reply && m.role == "player" && !m.afterword && request.speaker.is_none()
                        && !outcome.as_ref().is_some_and(|o| o.directed) && !current.contains("<decree>")
                }).map(|m| {
                    echo::Narration::new(&m.text, &story.profile.perspective, &story.player.name, current.contains("<outcome>"))
                }).unwrap_or_default();
                let mut heading = sanitize::HeadingFilter::default();
                let mut line = String::new();
                let mut send = |out: String| {
                    if !out.is_empty() {
                        // What was shown was a draft: the page clears it (narrator.ts).
                        if out == prose::RESTARTED { told.clear() } else { told.push_str(&out) }
                        let _ = on_text.send(out);
                    }
                };
                if local_writes { self.slot0.dirty.store(true, std::sync::atomic::Ordering::Relaxed); }
                let end = names::guarded_stream(&self.http, &self.engine.narrator, &first, prompt, limit, &bans,
                    banned.clone(), words.clone(), learned.clone(), &mut cancel, |safe| {
                        if safe == prose::RESTARTED {
                            line.clear();
                            agency.reset();
                            private = sanitize::Redactions::default();
                            heading = sanitize::HeadingFilter::default();
                            filter = sanitize::DashFilter::default();
                            if !isolated { send(safe.to_string()); }
                        } else if isolated {
                            line.push_str(safe);
                        } else {
                            let visible = private.push(filter.push(safe), false);
                            send(heading.push(agency.push(visible, false), false));
                        }
                    }).await?;
                if isolated {
                    // A cancelled receiver must not be polled by the next request.
                    if end.timings.is_none() {break}
                    if line.trim().is_empty() || prose::planning(&line) { return Err("invalid narration".into()); }
                    let mut part = agency.push(request.dialogue(&line), true);
                    if part.trim().is_empty() && rerolls > 0 { part = agency.unshown(); }
                    if part.trim().is_empty() { continue; }
                    let out = if told.is_empty() { part } else { format!("\n\n{part}") };
                    told.push_str(&out);
                    let _ = on_text.send(out);
                } else {
                    let visible = private.push(filter.finish(), true);
                    send(heading.push(agency.push(visible, true), true));
                    // Nothing but the player's own turn told again: written anew once ("invalid
                    // narration"). Asked again already, a retelling still beats no reply at all.
                    if rerolls > 0 && told.trim().is_empty() { told.push_str(&agency.unshown()); if !told.is_empty() { let _ = on_text.send(told.clone()); } }
                }
                if let Some(t) = end.timings.as_ref().filter(|t| t["api"].as_bool() == Some(true)) {
                    eprintln!("[ai] narrator via API, build={build_ms}ms gen={} ({:.1} t/s)", t["predicted_n"], t["predicted_per_second"].as_f64().unwrap_or(0.0));
                } else if let Some(t) = end.timings {
                    eprintln!(
                        "[ai] narrator seed={seed} build={build_ms}ms cached={} new={} ({:.0}ms) gen={} ({:.1} t/s)",
                        t["cache_n"],
                        t["prompt_n"],
                        t["prompt_ms"].as_f64().unwrap_or(0.0),
                        t["predicted_n"],
                        t["predicted_per_second"].as_f64().unwrap_or(0.0)
                    );
                }
            }
            if told.trim().is_empty() || prose::planning(&told) ||
                (open == Open::Reply && prose::copied(&told, story.history.iter().rev()
                    .filter(|m| m.role == "narrator").map(|m| m.text.as_str()))) {
                return Err("invalid narration".into());
            }
            crate::logs::block(&format!("[chat] NARRATOR {what} (prompt built in {build_ms} ms, temperature {temperature:.2})"), &told);
            // Kept under the turn it answers, so once the story moves on, what the player rerolled
            // away or edited can be told from what they kept (phrases.rs).
            if open == Open::Reply && let Some(before) = story.history.last() {
                phrases::remember(&mut lock(&self.stories).get(&chat).generated, &note_key(before), &told);
            }
            Ok(fate)
        }
        .await;
        self.done(job);
        self.release(&chat, job);
        if result.is_ok() {
            let mut st = lock(&self.stories);
            st.get(&chat).last_played = unix_now();
            st.save(&chat);
        }
        result
    }
}

/// The names of the story's cast the play screen shows portraits for, or None when it has no cast
/// (compose::has_cast).
fn cast_names(s: &StoryIn) -> Option<Vec<String>> {
    compose::has_cast(s).then(|| s.members.iter().map(|m| compose::clean(&m.name)).filter(|n| !n.is_empty()).collect())
}

/* Commands */

#[derive(Serialize)]
pub struct Status {
    narrator: String,
    embedder: String,
    error: Option<String>,
}

fn state_name(s: engine::State) -> (String, Option<String>) {
    match s {
        engine::State::Starting => ("starting".into(), None),
        engine::State::Ready => ("ready".into(), None),
        engine::State::Failed(e) => ("failed".into(), Some(e)),
    }
}

#[tauri::command]
pub fn ai_status(ai: State<'_, AiState>) -> Status {
    match ai.get() {
        Err(e) => Status { narrator: "failed".into(), embedder: "failed".into(), error: Some(e) },
        Ok(ai) => {
            let (n, ne) = state_name(ai.engine.narrator.state());
            let (e, ee) = state_name(ai.engine.embedder.state());
            Status { narrator: n, embedder: e, error: ne.or(ee) }
        }
    }
}

/// Settings > Online: the online model's settings.
#[tauri::command]
pub fn ai_api_get() -> api::ApiConfig {
    api::config()
}

/// Settings > Online: saves the settings and checks the connection again.
#[tauri::command]
pub fn ai_api_set(config: api::ApiConfig) -> Result<api::ApiConfig, String> {
    // Everything but the key.
    let mut shown = serde_json::to_value(&config).unwrap_or_default();
    if let Some(k) = shown.get_mut("key") {
        *k = json!(if config.key.is_empty() { "(none)" } else { "(set)" });
    }
    crate::logs::line(&format!("[settings] online model: {shown}"));
    api::set_config(config)
}

/// Settings > Online: whether the online model is connected.
#[tauri::command]
pub fn ai_api_status() -> api::ApiStatus {
    api::status()
}

/// The newest notice about the online storyteller (api::notify), for a page that opened after
/// it was sent as the "api-notice" event.
#[tauri::command]
pub fn ai_api_notice() -> Option<api::Notice> {
    api::last_notice()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiProfiles {
    profiles: Vec<api::ApiConfig>,
    /// The profile in use; none: the local model tells the story.
    active: Option<String>,
}

/// Settings > Online: every online storyteller profile kept, and the one in use.
#[tauri::command]
pub fn ai_api_profiles() -> ApiProfiles {
    ApiProfiles { profiles: api::profiles(), active: api::active_profile() }
}

/// Settings > Online: puts a profile to use, or none (the local model tells the story).
#[tauri::command]
pub fn ai_api_profile_use(id: Option<String>) -> Result<ApiProfiles, String> {
    api::use_profile(id.as_deref())?;
    Ok(ai_api_profiles())
}

/// Settings > Online: deletes a profile, its key with it.
#[tauri::command]
pub fn ai_api_profile_delete(id: String) -> Result<ApiProfiles, String> {
    api::delete_profile(&id)?;
    Ok(ai_api_profiles())
}

/// Settings > Online: the models the API at this address lists, for the model dropdown. The
/// address and key are the ones on screen, so the list comes before anything is saved.
#[tauri::command]
pub async fn ai_api_models(base_url: String, key: String, provider: String) -> Result<Vec<api::ModelInfo>, String> {
    api::models(&base_url, &key, &provider).await
}

/// Settings > Online: checks the connection again now.
#[tauri::command]
pub fn ai_api_check() {
    api::recheck_in_settings(true);
}

/// Settings > Local: the local narrator's sampler and banned words.
#[tauri::command]
pub fn ai_local_get() -> local::LocalConfig {
    local::config()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NudgeOut {
    /// The player asked for it to last ("from now on"): the play screen keeps sending it. Among
    /// kept ones the newest word on heat wins (nudge::note), so none needs replacing.
    keep: bool,
}

/// A nudge the player just wrote (the button beside the message box), read now so the play
/// screen knows whether to keep it, and so the turn finds it already read (nudge.rs).
#[tauri::command]
pub async fn ai_nudge_read(ai: State<'_, AiState>, story: StoryIn, text: String) -> Result<NudgeOut, String> {
    let mut text = text;
    privacy::explicit(&mut text);
    let ai = ai.get()?;
    if text.trim().is_empty() {
        return Err("the nudge is empty".into());
    }
    ai.engine.narrator.ready().await?;
    let r = ai.read_nudge(&story, text.trim(), queue::TURN, false, true).await?;
    Ok(NudgeOut { keep: r.keep })
}

/// Settings > Local: saves them; the next reply uses them.
#[tauri::command]
pub fn ai_local_set(config: local::LocalConfig) -> Result<(), String> {
    crate::logs::line(&format!("[settings] local narrator: {}", serde_json::to_string(&config).unwrap_or_default()));
    local::set_config(config)
}

/// Settings > Prompts: every prompt there is, the player's profiles, and what the one in use lost.
#[tauri::command]
pub fn ai_prompts() -> prompts::Page {
    prompts::page()
}

/// Settings > Prompts: saves the profiles and uses the picked one from the next request on. Answers
/// the engine's words each changed prompt of it lost, by prompt.
#[tauri::command]
pub fn ai_prompts_set(ai: State<'_, AiState>, book: prompts::Book) -> Result<prompts::Lost, String> {
    let before = compose::interpreter_prefix();
    let lost = prompts::set(book)?;
    // The interpreter's slot is warmed once a session: its new instructions are read ahead too.
    if compose::interpreter_prefix() != before && let Ok(ai) = ai.get() {
        ai.interpreter_warm.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    Ok(lost)
}

/// Streams the narrator's next message through `on_text`. Resolves with the story's fate (did
/// the player die) once the message is done.
#[tauri::command]
pub async fn ai_narrate(ai: State<'_, AiState>, story: StoryIn, job: String, on_text: Channel<String>) -> Result<Fate, String> {
    let ai = ai.get()?;
    let fate = ai.narrate_job(&story, &job, Open::Reply, &on_text).await?;
    Ok(ai.with_away(&story, fate))
}

/// The player gave up after dying: streams the epilogue of what happens after their death.
#[tauri::command]
pub async fn ai_epilogue(ai: State<'_, AiState>, story: StoryIn, job: String, on_text: Channel<String>) -> Result<(), String> {
    ai.get()?.narrate_job(&story, &job, Open::Epilogue, &on_text).await.map(|_| ())
}

/// The first message of a New Life story, streamed.
#[tauri::command]
pub async fn ai_opening(ai: State<'_, AiState>, story: StoryIn, job: String, on_text: Channel<String>) -> Result<(), String> {
    ai.get()?.narrate_job(&story, &job, Open::NewLife, &on_text).await.map(|_| ())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewLifeOut {
    /// How long ago the last hero died, in words: "3 years".
    elapsed: String,
    minutes: i64,
}

/// New Life, after the epilogue: works out how much time the epilogue covers, copies the
/// world to the new story's save, and moves it on that far with the old hero as history.
#[tauri::command]
pub async fn ai_new_life(ai: State<'_, AiState>, story: StoryIn, new_chat_id: String, player_name: String) -> Result<NewLifeOut, String> {
    let ai = ai.get()?;
    let epilogue = story.history.iter().rev().find(|m| m.epilogue).map(|m| m.text.clone()).ok_or("there is no epilogue yet")?;
    ai.engine.narrator.ready().await?;
    let _turn = ai.gpu.hold(queue::TURN);
    let schema = json!({
        "type": "object",
        "properties": {
            "amount": { "type": "integer", "minimum": 0, "maximum": 1000 },
            "unit": { "enum": ["hours", "days", "weeks", "months", "years", "decades", "centuries"] }
        },
        "required": ["amount", "unit"]
    });
    let prompt = compose::time_skip_prompt(&story, &epilogue);
    let (amount, unit) = retry3("time skip", || {
        let body = profiles::data(SLOT_MISC, &prompt, 60, 0.2, schema.clone());
        let ai = ai.clone();
        async move {
            let text = llama::complete(&ai.http, &ai.engine.narrator, body).await?;
            let v: Value = serde_json::from_str(text.trim()).map_err(|e| format!("time skip was not valid JSON: {e}"))?;
            let amount = v["amount"].as_i64().ok_or("no amount")?.clamp(0, 1000);
            let unit = v["unit"].as_str().ok_or("no unit")?.to_string();
            Ok((amount, unit))
        }
    })
    .await?;
    let (minutes, elapsed) = time_passed(amount, &unit);

    // The old story's world, brought up to date, then copied for the new life.
    {
        let _slot = ai.slot0.lock().await;
        ai.sync_world(&story)?;
    }
    let path = ai.paths.world_db(&new_chat_id);
    {
        let old = ai.world(&story.chat_id)?;
        let w = lock(&old);
        w.fork(&path)?;
    }
    let new = ai.world(&new_chat_id)?;
    let mut w = lock(&new);
    w.begin_new_life(minutes, &player_name)?;
    Ok(NewLifeOut { elapsed, minutes })
}

/// A Character's story brought into a World or Scenario: everything kept for it (its world, its
/// memories, the storyteller's notes) is copied to a new save, which carries on in the setting.
/// The first save stays as it was. `left` is the setting it was in, if any. Returns whether its
/// hidden plot changed.
#[tauri::command]
pub async fn ai_bring_story(ai: State<'_, AiState>, chat_id: String, new_chat_id: String, left: Option<compose::CardIn>, entered: compose::CardIn) -> Result<bool, String> {
    let ai = ai.get()?;
    let replot = left.iter().chain([&entered]).any(compose::CardIn::has_plot);
    // Not in the middle of a turn, or of the work after one.
    let _slot = ai.slot0.lock().await;
    ai.new_save(&new_chat_id, || ai.copy_story(&chat_id, &new_chat_id, replot))?;
    Ok(replot)
}

/// A story branched at one of its messages: a new save that stands where the story stood then,
/// while the one it came from stays as it was. `kept` names the messages the branch keeps;
/// what every later one did is taken back in the copy at once, so Saves shows it where it is.
/// Returns that moment, if the story has a world yet.
#[tauri::command]
pub async fn ai_branch_story(ai: State<'_, AiState>, chat_id: String, new_chat_id: String, kept: Vec<String>) -> Result<Option<Glance>, String> {
    let ai = ai.get()?;
    let _slot = ai.slot0.lock().await;
    ai.new_save(&new_chat_id, || {
        ai.copy_story(&chat_id, &new_chat_id, false)?;
        if ai.paths.world_db(&new_chat_id).exists() {
            lock(&*ai.world(&new_chat_id)?).cut_to(&kept)?;
        }
        Ok(())
    })?;
    Ok(glance_at(&ai.paths, &new_chat_id))
}

/// The minutes between two lives, a thousand years at most, and the same span in words: what the
/// player reads is what the world's clock moves.
fn time_passed(amount: i64, unit: &str) -> (i64, String) {
    const YEAR: i64 = 525_600;
    let (per, one) = match unit {
        "hours" => (60, "hour"),
        "days" => (1440, "day"),
        "weeks" => (10_080, "week"),
        "months" => (43_800, "month"),
        "years" => (YEAR, "year"),
        "decades" => (10 * YEAR, "decade"),
        _ => (100 * YEAR, "century"),
    };
    let minutes = amount.max(0).saturating_mul(per);
    if minutes > 1000 * YEAR {
        return (1000 * YEAR, "1000 years".into());
    }
    (minutes, if amount == 1 { format!("1 {one}") } else { format!("{amount} {unit}") })
}

/// Called whenever the story on screen changes without the narrator writing: a message
/// finished, messages deleted, a version cycled, the story opened. Syncs the world to it,
/// processes it into the narrator slot so the next turn starts instantly, and indexes memory.
/// If a newer request arrives while this one waits, this one does nothing.
#[tauri::command]
pub async fn ai_prewarm(ai: State<'_, AiState>, story: StoryIn) -> Result<Fate, String> {
    prewarm_story(ai.get()?, story).await
}

/// The first turn of a story as it's being typed: `story` ends on it, though it isn't sent. When
/// it sets the scene, the place it sets is built meanwhile (Ai::start_ahead). Nothing is kept of
/// one that's changed before it's sent.
#[tauri::command]
pub async fn ai_draft_ahead(ai: State<'_, AiState>, story: StoryIn) -> Result<(), String> {
    let ai = ai.get()?;
    if story.systems.world && !ai.engine.narrator.is_offline() {
        ai.engine.narrator.ready().await?;
        ai.start_ahead(&story);
    }
    Ok(())
}

/// ai_prewarm's work, callable without the app (the lab tests drive a whole story with it).
async fn prewarm_story(ai: Arc<Ai>, story: StoryIn) -> Result<Fate, String> {
    let chat = story.chat_id.clone();
    let cast = cast_names(&story);
    crate::logs::line(&format!(
        "[story] sync \"{}\" (chat {chat}): {} messages, newest {}",
        story.card.name,
        story.history.len(),
        story.history.last().map(|m| format!("{} {}", m.role, m.id)).unwrap_or_else(|| "none".into())
    ));
    let seq = ai.bump(&chat);
    ai.engine.narrator.ready().await?;
    let mut slot = ai.slot0.lock().await;
    if !ai.is_current(&chat, seq) {
        return ai.fate(&chat).map(|f| ai.with_away(&story, f));
    }
    // The next turn needs everything from here to the tracker; idle work waits for it.
    let prep = ai.gpu.hold(queue::PREP);
    // Another introduction on screen and nothing played yet: the world starts over from it.
    if let Err(e) = ai.restart_if_reopened(&story) {
        eprintln!("[ai] couldn't start the world over for the new opening: {e}");
    }
    let fate = ai.sync_world(&story)?;
    // What the player kept and threw away so far, counted again (phrases.rs). Milliseconds.
    let generated = lock(&ai.stories).get(&chat).generated.clone();
    phrases::relearn(&chat, &story.history, &generated);
    ai.claim_slot(&mut slot, &chat).await;
    // Preserve the history window and thread snapshot at the same point as
    // before. Only submit the expensive cache fill after tracking commits.
    // Rendering also checkpoints the GM notebook when the narrator is remote.
    let company = || ai.world(&chat).and_then(|w| lock(&w).shared_scene()).ok();
    let alone_or_not = company();
    let prompt = ai.narrator_prompt(&story, Open::None, None, &Query::default()).await;
    let mut warm_prompt = (!ai.engine.narrator.is_offline() && !api::narrating()).then_some(prompt);
    // Each switch is read once here, so a turn's background work agrees with itself.
    let sys = story.systems.clone();
    // Nothing of the world is built or read until the player has answered the introduction:
    // the player flipping between a card's introductions, or editing one, once had its world
    // set up again for each (story setup, the Cartographer building the places around it, the
    // Archivist and the bonds read from it), half a minute to several minutes of the GPU every
    // time (friend's logs, Dec 2026). The first turn sets the world up from the opening it
    // answers (resolve_turn). A New Life carries on in the last life's world.
    let underway = story.legacy.is_some() || story.history.iter().any(|m| m.role == "player" && !m.afterword);
    let world_on = sys.world && underway && !compose::ooc_turn(&story);
    // The interpreter's instructions never change: process them into its own slot once, in the
    // background, so even the first turn of a session only pays for the new part.
    if sys.world && sys.referee && !prompt::INTERPRETER.trim().is_empty() && !ai.interpreter_warm.swap(true, std::sync::atomic::Ordering::SeqCst) {
        let a = ai.clone();
        tauri::async_runtime::spawn(async move {
            let mut body = json!({ "prompt": compose::interpreter_prefix(), "id_slot": engine::SLOT_INTERPRETER, "cache_prompt": true, "n_predict": 0 });
            profiles::with_lora(&mut body);
            if let Err(e) = a.gpu.run(queue::WARM, "interpreter warmup", || llama::complete(&a.http, &a.engine.narrator, body.clone())).await {
                eprintln!("[ai] interpreter warmup failed: {e}");
                a.interpreter_warm.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        });
    }
    // The player's sheet and the opening place, once the story is under way (the first turn
    // normally made them already). A card with no introduction opens on the player's first turn
    // the same way: built from the cards alone, its world could only be guessed.
    if world_on && let Err(e) = retry_busy_job(|| ai.setup(&story, queue::PREP)).await {
        eprintln!("[ai] story setup failed: {e}");
    }
    // A Scenario's sections come from its card alone, the same whichever introduction opens it,
    // so they're read before the first turn.
    if sys.world && sys.scenario && !compose::ooc_turn(&story) && let Err(e) = ai.compile_scenario(&story).await {
        eprintln!("[ai] scenario failed: {e}");
    }
    // Tracking happens before the slot is let go, so the next turn always sees its changes.
    // Everything here holds the narrator slot, and the player's next turn (or an epilogue, or
    // a New Life) waits behind it, so each part has a time limit: a model call that never
    // answers once wedged a New Life for 15 minutes (playtest 3).
    // What the opening place left out so its first reply came sooner. Before anything of that
    // reply's is applied: taking the reply back then leaves these as they are.
    if world_on && let Some(reply) = story.history.last().filter(|m| m.role == "narrator") {
        let read = {
            let world = ai.world(&chat)?;
            let w = lock(&world);
            w.meta(&format!("tracked:{}", reply.id))?.is_some() || w.meta(&format!("performed:{}", reply.id))?.is_some()
        };
        let turn = story.history.iter().rev().find(|m| m.role == "player" && !m.afterword).map_or("", |m| m.id.as_str());
        if !read {
            match tokio::time::timeout(PREP_LIMIT, ai.finish_opening(&story, queue::PREP, turn)).await {
                Ok(Err(e)) => eprintln!("[ai] couldn't finish the opening: {e}"),
                Err(_) => eprintln!("[ai] finishing the opening took too long, left for later"),
                Ok(Ok(())) => {}
            }
        }
    }
    let before = ai.player_at(&chat);
    let tracked = if !(world_on && sys.tracker) {
        Ok(None)
    } else {
        match tokio::time::timeout(PREP_LIMIT * 2, ai.track(&story)).await {
            Ok(r) => r,
            Err(_) => Err("the tracker took too long".to_string()),
        }
    }?;
    // A failed track must not run reactions or background jobs against a
    // partially updated world. The transcript and missing marker allow retry.
    // People the Codex describes get a mind from their entry once the world has them (met in
    // the narration, or built), so the Performer keeps what they feel. Rust only.
    {
        let entries: Vec<(String, String)> = codex_rows(&story).into_iter().map(|(_, k, d)| (k, d)).collect();
        if world_on && sys.performer && !entries.is_empty() {
            let world = ai.world(&chat)?;
            let r = retry_busy(|| {
                let mut w = lock(&world);
                w.set_turn("", "")?;
                w.minds_from_codex(&entries)
            })
            .await;
            match r {
                Ok(n) if n > 0 => eprintln!("[ai] {n} known from the Codex got a mind"),
                Err(e) => eprintln!("[ai] couldn't give minds from the Codex: {e}"),
                _ => {}
            }
        }
    }
    // Where the cards' people stand with the player: who the card says is a lover or a sworn
    // enemy starts out feeling it (bond_people).
    if world_on && sys.performer {
        match tokio::time::timeout(PREP_LIMIT, ai.bond_people(&story)).await {
            Ok(Err(e)) => eprintln!("[ai] bonds failed: {e}"),
            Err(_) => eprintln!("[ai] reading the bonds took too long, skipped this turn"),
            Ok(Ok(())) => {}
        }
    }
    // The passage walked the player somewhere in town (the tracker's "go"): they look around
    // there now if it's built; if not, it's built first thing (prefetch, or the next turn).
    if let Some(now) = ai.player_at(&chat).filter(|n| world_on && Some(*n) != before) && let Err(e) = ai.look_around(&chat, now) {
        eprintln!("[ai] couldn't look around after the walk: {e}");
    }
    // So do the reactions of the people who matter: the next turn's narrator plays them as
    // they now feel. A failed job is retried before the next action.
    if world_on && sys.performer {
        match tokio::time::timeout(PREP_LIMIT, ai.perform(&story)).await {
            Ok(Err(e)) => eprintln!("[ai] performer failed: {e}"),
            Err(_) => eprintln!("[ai] performer took too long, skipped this turn"),
            Ok(Ok(())) => {}
        }
    }
    // Anyone with a mind in a fight gets a plan for it before the next round. A fallen hero
    // has no next round.
    if world_on && sys.tactics && !ai.fate(&chat).map(|f| f.dead).unwrap_or(false) {
        match tokio::time::timeout(PREP_LIMIT, ai.plan_fights(&story)).await {
            Ok(Err(e)) => eprintln!("[ai] fight plans failed: {e}"),
            Err(_) => eprintln!("[ai] fight plans took too long, skipped this turn"),
            Ok(Ok(())) => {}
        }
    }
    let mut fate = ai.fate(&chat).unwrap_or(fate);
    // What the tracker just read, for the change notice and its Undo.
    fate.changes = tracked.filter(|c| !c.lines.is_empty());
    // Stamp the reply after tracking has settled the clock and location, before
    // another player action can advance them.
    if story.history.last().is_none_or(|m| m.role != "player") {
        ai.sync_memory(&story)?;
    }
    // Someone joined or left: the next turn's prompt shows the past the other way (privacy.rs),
    // so read that one while the player reads, not while they wait.
    if warm_prompt.is_some() && world_on && company() != alone_or_not {
        warm_prompt = Some(ai.narrator_prompt(&story, Open::None, None, &Query::default()).await);
    }
    // Subscribe before releasing the lock, including when a turn is already
    // waiting. That turn's acquisition invalidates this work immediately.
    let warm = warm_prompt.map(|prompt| (prompt, ai.slot0.interrupt.subscribe()));
    drop(prep);
    drop(slot);
    if let Some((prompt, interrupted)) = warm {
        let a = ai.clone();
        let warming = chat.clone();
        tauri::async_runtime::spawn(async move {
            a.warm_narrator(&warming, seq, prompt, interrupted).await;
        });
    }
    // The tracker's and the Performer's slots end each sync holding that sync's own request, and
    // a model that keeps a running state (Qwen 4's linear layers) can't take back just the end
    // of it: every sync read its 2,000 unchanging tokens again (lab, Dec 2026: 0 of 1,840
    // cached), about four seconds the next turn waits behind, and a turn from the portraits
    // comes a second after the last. Each is put back to its unchanging start while the player
    // reads, ahead of the places built ahead (a second or two each, where a place is half a
    // minute and a quick next turn would leave the slots cold behind it).
    if world_on && !ai.engine.narrator.is_offline() {
        let mut warm = Vec::new();
        if sys.tracker && story.history.last().is_some_and(|m| m.role == "narrator") {
            warm.push((engine::SLOT_TRACKER, "tracker warmup", compose::tracker_prefix(&story)));
        }
        let lanes = ai.reaction_lanes.swap(0, std::sync::atomic::Ordering::Relaxed);
        if sys.performer && lanes != 0 {
            let prefix = compose::performer_prefix(&story);
            for (i, slot) in engine::PERFORMERS.into_iter().enumerate() {
                if lanes & (1 << i) != 0 { warm.push((slot, "performer warmup", prefix.clone())); }
            }
        }
        let a = ai.clone();
        let warming = chat.clone();
        tauri::async_runtime::spawn(async move {
            for (slot, label, prefix) in warm {
                let body = json!({ "prompt": prefix, "id_slot": slot, "cache_prompt": true, "n_predict": 0 });
                if let Err(e) = a.gpu.run(queue::THREADS, label, || async {
                    if !a.is_current(&warming, seq) { return Ok(()); }
                    llama::complete(&a.http, &a.engine.narrator, body.clone()).await.map(|_| ())
                }).await {
                    eprintln!("[ai] {label} failed: {e}");
                }
            }
        });
    }
    // All background jobs read the same immutable snapshot, including long
    // histories and cards. Cloning a handle does not copy thousands of messages.
    let story = Arc::new(story);
    // An introduction nobody has answered yet: what the first turn needs whatever the answer is.
    if sys.world && !underway && story.history.last().is_some_and(|m| m.role == "narrator") && !ai.engine.narrator.is_offline() {
        tauri::async_runtime::spawn(ai.clone().read_ahead(story.clone(), seq));
    }
    // The places the player could walk into next get built while they read and type.
    if world_on {
        tauri::async_runtime::spawn(ai.clone().prefetch(story.clone(), seq));
    }
    // People the player knows, out of sight for a day or more, live on meanwhile.
    if world_on && sys.offscreen {
        tauri::async_runtime::spawn(ai.clone().offscreen(story.clone(), seq));
    }
    // The Archivist keeps the story's threads: what moved, what began.
    if world_on && sys.archivist {
        tauri::async_runtime::spawn(ai.clone().keep_threads(story.clone(), seq));
    }
    // Every few story days the wider world moves on.
    if world_on && sys.developer {
        tauri::async_runtime::spawn(ai.clone().develop(story.clone(), seq));
    }
    // A Scenario's card is read once for what it sets in motion, pressed in when the story stalls.
    if world_on && sys.scenario && story.is_scenario() {
        tauri::async_runtime::spawn(ai.clone().find_pressures(story.clone()));
    }
    // Memory and Codex indexing run on the CPU embedder, off the narrator's path.
    let a = ai.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = a.embed_pending(&story.chat_id, seq).await {
            eprintln!("[ai] memory indexing paused: {e}");
        }
        if a.is_current(&story.chat_id, seq) && let Err(e) = a.index_codex(&story).await {
            eprintln!("[ai] codex index failed: {e}");
        }
    });
    fate.warning = lock(&ai.stories).warning(&chat);
    Ok(ai.away_among(&chat, cast.as_deref(), fate))
}

/// The change notice's Undo: takes back what the tracker read from the newest reply (the batch
/// `track` applied, by its journal span), and marks that reply as read so it isn't read again.
/// Refused once the story has moved on past it. Waits for the narrator slot, so it never lands
/// in the middle of a turn or a sync.
#[tauri::command]
pub async fn ai_untrack(ai: State<'_, AiState>, chat_id: String, reply: String) -> Result<Fate, String> {
    let ai = ai.get()?;
    let _slot = ai.slot0.lock().await;
    let world = ai.world(&chat_id)?;
    let mut w = lock(&world);
    let span_key = format!("tracked_span:{reply}");
    let span = w.meta(&span_key)?.filter(|s| !s.is_empty()).ok_or("there's nothing to take back for that reply")?;
    let mut parts = span.splitn(3, ',');
    let (Some(from), Some(to), Some(variant)) = (parts.next().and_then(|s| s.parse::<i64>().ok()), parts.next().and_then(|s| s.parse::<i64>().ok()), parts.next()) else {
        return Err("the record of that change is unreadable".into());
    };
    let variant = variant.to_string();
    if !w.untrack(&reply, from, to)? {
        return Err("the story has moved on, so that can't be taken back now".into());
    }
    // Outside the journal: the reply stays read (it isn't read again on the next sync), and the
    // span is spent.
    w.set_turn("", "")?;
    w.set_meta(&format!("tracked:{reply}"), &variant)?;
    w.set_meta(&span_key, "")?;
    eprintln!("[ai] the player took back what the tracker read from {reply}");
    w.fate()
}

/// Dev builds only: pretends the player just died, with a checkpoint at the player message
/// before last, so the death popup, Try Again and Give Up can be tried before the tracker exists.
#[tauri::command]
pub async fn ai_dev_kill(ai: State<'_, AiState>, story: StoryIn) -> Result<Fate, String> {
    if !cfg!(debug_assertions) {
        return Err("not available".into());
    }
    let ai = ai.get()?;
    let _slot = ai.slot0.lock().await;
    let players: Vec<&compose::MessageIn> = story.history.iter().filter(|m| m.role == "player" && !m.afterword).collect();
    let last = players.last().ok_or("no player message yet")?;
    let cp = if players.len() >= 2 { players[players.len() - 2] } else { last };
    let world = ai.world(&story.chat_id)?;
    let mut w = lock(&world);
    w.set_turn(&cp.id, "")?;
    w.mark_checkpoint("dev")?;
    w.set_turn(&last.id, "")?;
    w.record_death()?;
    w.set_turn("", "")?;
    w.fate()
}

/// The "Previously" recap for a player coming back to a story after time away, or nothing when
/// they weren't away long or the story is too short. Only the player sees it; it never enters
/// the story or the narrator's prompt.
#[tauri::command]
pub async fn ai_recap(ai: State<'_, AiState>, story: StoryIn) -> Result<Option<String>, String> {
    let ai = ai.get()?;
    if !story.systems.recap {
        return Ok(None);
    }
    ai.engine.narrator.ready().await?;
    ai.recap(&story).await
}

/// The scenario as the player may see it: the goal, visible milestones, and the ending if one
/// was reached. None for a story without one.
#[tauri::command]
pub async fn ai_scenario(ai: State<'_, AiState>, chat_id: String) -> Result<Option<crate::world::scenario::ScenarioView>, String> {
    let ai = ai.get()?;
    let world = ai.world(&chat_id)?;
    let w = lock(&world);
    w.scenario_view()
}

/// The Chronicle, after a change to it if one is given.
#[tauri::command]
pub async fn ai_journal(ai: State<'_, AiState>, chat_id: String, search: String, page: u32, who: Option<i64>, place: Option<i64>, change: Option<crate::world::journal::Change>) -> Result<serde_json::Value, String> {
    let ai = ai.get()?;
    let world = ai.world(&chat_id)?;
    let w = lock(&world);
    if let Some(change) = change {
        w.change_journal(change)?;
    }
    w.journal(&search, page, who, place)
}

/// Someone met in a story, as the name and description of a card (World::identity).
#[tauri::command]
pub async fn ai_person_card(ai: State<'_, AiState>, chat_id: String, who: i64) -> Result<(String, String), String> {
    let ai = ai.get()?;
    let world = ai.world(&chat_id)?;
    let w = lock(&world);
    w.identity(who)
}

/// The people the player character knows by name, and what the story can call each (World::called).
/// None for a story with no world yet: this never makes one.
#[tauri::command]
pub async fn ai_people_known(ai: State<'_, AiState>, chat_id: String) -> Result<Vec<(i64, Vec<String>)>, String> {
    let ai = ai.get()?;
    if !ai.paths.world_db(&chat_id).is_file() {
        return Ok(Vec::new());
    }
    let world = ai.world(&chat_id)?;
    let w = lock(&world);
    w.called()
}

/// What the player character knows about one of them (World::acquaintance).
#[tauri::command]
pub async fn ai_person_known(ai: State<'_, AiState>, chat_id: String, who: i64) -> Result<serde_json::Value, String> {
    let ai = ai.get()?;
    let world = ai.world(&chat_id)?;
    let w = lock(&world);
    w.acquaintance(who)
}

/// The story's threads, open and settled, for the play screen.
#[tauri::command]
pub async fn ai_threads(ai: State<'_, AiState>, chat_id: String) -> Result<Vec<ThreadOut>, String> {
    let ai = ai.get()?;
    let world = ai.world(&chat_id)?;
    let w = lock(&world);
    let now = w.now()?;
    Ok(w.all_threads()?
        .into_iter()
        .rev()
        .map(|t| ThreadOut {
            id: t.id,
            kind: t.kind,
            text: t.text,
            who: t.who,
            status: t.status,
            note: t.note,
            due: t.due_at.map(crate::world::clock::describe),
            overdue: t.due_at.is_some_and(|d| d <= now),
        })
        .collect())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadOut {
    id: i64,
    kind: String,
    text: String,
    who: String,
    status: String,
    note: String,
    due: Option<String>,
    overdue: bool,
}

/// Searches the story's memory (keywords and meaning, fused). `skip` holds message ids the
/// narrator can already see.
#[tauri::command]
pub async fn ai_recall(ai: State<'_, AiState>, chat_id: String, query: String, k: usize, skip: Vec<String>) -> Result<Vec<crate::world::memory::Hit>, String> {
    let ai = ai.get()?;
    // Without an embedder (Online Only) the search is by keywords alone.
    let v = if ai.engine.embedder.is_offline() { None } else { ai.embed(std::slice::from_ref(&query), true).await?.pop() };
    let world = ai.world(&chat_id)?;
    let w = lock(&world);
    w.recall(&query, v.as_deref(), k.clamp(1, 50), &skip.into_iter().collect())
}

#[tauri::command]
pub fn ai_cancel(ai: State<'_, AiState>, job: String) {
    if let Ok(ai) = ai.get() {
        ai.cancel(&job);
    }
}

/// Director: three choices for the CYOA drawer, written as the player. Each carries the actions
/// it attempts, kept by its text, so sending a choice unedited skips the interpreter.
#[tauri::command]
pub async fn ai_director(ai: State<'_, AiState>, story: StoryIn, job: String) -> Result<Vec<String>, String> {
    let ai = ai.get()?;
    let mut cancel = ai.job(&job);
    // Kept per story, so deleting the story stops the Director before it pins its choices.
    lock(&ai.directors).insert(story.chat_id.clone(), job.clone());
    let result = async {
        ai.engine.narrator.ready().await?;
        // The scene once setup and the tracker are done with the latest message (they hold the
        // narrator slot while they work).
        let scene = {
            let _slot = ai.slot0.lock().await;
            let world = ai.world(&story.chat_id)?;
            let w = lock(&world);
            w.scene()?
        };
        let bans = ai.bans().await.clone();
        let choice = json!({
            "type": "object",
            "properties": {
                "text": { "type": "string", "minLength": 20, "maxLength": 420 },
                "actions": { "type": "array", "maxItems": 4, "items": scene.action_schema() },
                "travel": scene.travel_schema()
            },
            "required": ["text", "actions", "travel"]
        });
        let schema = json!({
            "type": "object",
            "properties": { "choices": { "type": "array", "minItems": 3, "maxItems": 3, "items": choice } },
            "required": ["choices"]
        });
        let body = profiles::data_prose(engine::SLOT_DIRECTOR, &compose::director_prompt(&story, &scene.to_json()), 1200, 1.0, schema, &bans);
        let text = tokio::select! {
            r = ai.gpu.run(queue::DIRECTOR, "director", || llama::complete(&ai.http, &ai.engine.narrator, body.clone())) => r?,
            _ = &mut cancel => return Ok(Vec::new()),
        };
        let v: Value = serde_json::from_str(text.trim()).map_err(|e| format!("choices were not valid JSON: {e}"))?;
        let mut out = Vec::new();
        let mut stories = lock(&ai.stories);
        let state = stories.get(&story.chat_id);
        for c in v["choices"].as_array().cloned().unwrap_or_default().iter().take(3) {
            let t = sanitize::clean_text(c["text"].as_str().unwrap_or(""));
            if t.is_empty() {
                continue;
            }
            let intent: Intent = serde_json::from_value(json!({ "actions": c["actions"].clone(), "travel": c["travel"].clone() })).unwrap_or_default();
            state.keep_choice(&t, story.history.last(), scene.pin(&intent));
            out.push(t);
        }
        stories.save(&story.chat_id);
        Ok(out)
    }
    .await;
    lock(&ai.directors).remove(&story.chat_id);
    ai.done(&job);
    result
}

#[derive(Deserialize)]
pub struct PassageIn {
    before: String,
    selected: String,
    after: String,
}

/// Author: rewrites just the highlighted part of the newest narrator message.
#[tauri::command]
pub async fn ai_author(ai: State<'_, AiState>, story: StoryIn, passage: PassageIn, instructions: String) -> Result<String, String> {
    let ai = ai.get()?;
    ai.engine.narrator.ready().await?;
    ai.wait_narrator_idle().await;
    let _turn = ai.gpu.hold(queue::TURN);
    let bans = ai.bans().await.clone();
    let prompt = compose::author_prompt(&story, &passage.before, &passage.selected, &passage.after, &instructions);
    // About a token per three characters: room for the same length and some more, not for a
    // sentence to grow into a paragraph.
    // Asked for shorter, it gets less room than the original took: "shorter" once came back
    // longer, the whole message growing from 1212 to 1426 characters (playtest 3).
    let shorter = crate::world::words::any(&instructions, &["shorter", "short", "brief", "briefer", "trim", "cut", "condense", "tighten", "concise", "fewer words", "less wordy", "shorten"]);
    let budget = if shorter { (passage.selected.len() / 4).clamp(8, 1400) as u32 } else { (passage.selected.len() / 3 + 40).clamp(32, 1400) as u32 };
    // What the player wrote is already on the page above. Only a passage of whole sentences can be
    // read for it: a highlight from the middle of one is left as it's written.
    let whole = |s: &str| s.trim_end_matches([' ', '”', '"', '’', ')', '*']).ends_with(['.', '?', '!', '…']);
    let opens = passage.before.trim_end_matches([' ', '\t']);
    let player = story.history.last().filter(|m| m.role == "player" && !m.afterword && whole(passage.selected.trim()) && (opens.is_empty() || opens.ends_with('\n') || whole(opens)));
    let mut body = profiles::prose(SLOT_MISC, &prompt, budget, 0.8, &bans);
    body["stop"] = json!(["<turn|>", "<|turn>", "</rewrite>", "<rewrite>"]);
    let (text, cut) = llama::complete_full(&ai.http, &ai.engine.narrator, body).await?;
    // Nothing left to use counts as no rewrite, and the page asks again.
    prose::replacement(&passage.selected, &text, cut)
        .and_then(|text| match player {
            Some(m) => echo::rewritten(&m.text, &story.profile.perspective, &story.player.name, &instructions, &passage.selected, text),
            None => Some(text),
        })
        .filter(|t| t.trim() != passage.selected.trim())
        .ok_or_else(|| "No complete rewrite was returned. The original passage is unchanged.".to_string())
}

/// Embeds texts for memory and Codex search. `kind` is "query" or "document".
#[tauri::command]
pub async fn ai_embed(ai: State<'_, AiState>, texts: Vec<String>, kind: String) -> Result<Vec<Vec<f32>>, String> {
    ai.get()?.embed(&texts, kind == "query").await
}

/// The play screen opened a story: bring its saved cache into the narrator slot early.
#[tauri::command]
pub async fn ai_story_open(ai: State<'_, AiState>, chat_id: String) -> Result<(), String> {
    let ai = ai.get()?;
    ai.engine.narrator.ready().await?;
    let mut slot = ai.slot0.lock().await;
    ai.claim_slot(&mut slot, &chat_id).await;
    Ok(())
}

/// The play screen closed a story: stop anything it was generating and save its cache to disk
/// so resuming skips the rebuild.
#[tauri::command]
pub async fn ai_story_close(ai: State<'_, AiState>, chat_id: String) -> Result<(), String> {
    let ai = ai.get()?;
    let running = lock(&ai.active).get(&chat_id).cloned();
    if let Some(j) = running {
        ai.cancel(&j);
    }
    let slot = ai.slot0.lock().await;
    if slot.as_deref() == Some(chat_id.as_str()) {
        ai.save_slot(&chat_id).await;
    }
    Ok(())
}

/// A story went to the bin (store.rs): its jobs stop and its files are let go of. They stay where
/// they are, for it to come back to (store_restore).
#[tauri::command]
pub async fn ai_story_bin(ai: State<'_, AiState>, chat_id: String) -> Result<(), String> {
    // With no engine running, nothing has it open.
    let Ok(ai) = ai.get() else { return Ok(()) };
    ai.release_story(&chat_id).await;
    phrases::forget_story(&chat_id);
    Ok(())
}

/// Removes a story in the bin for good: its chat, world and notes. A job that was mid call when
/// it went in (a place being built takes a minute or two) holds its world until that returns, and
/// Windows won't delete an open file: this keeps trying, for up to ten minutes.
#[tauri::command]
pub async fn ai_story_delete(chat_id: String) -> Result<(), String> {
    let dir = crate::folder::data().join("Saves").join(engine::story_id(&chat_id));
    for n in 0..132 {
        let d = dir.clone();
        if tauri::async_runtime::spawn_blocking(move || crate::store::erase(&d)).await.map_err(|e| e.to_string())? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(if n < 12 { 250 } else { 5000 })).await;
    }
    Err(format!("{} couldn't be removed; it's still in the bin", dir.display()))
}

impl Ai {
    /// Lets go of a story without deleting it, when it goes to the bin or before its files are
    /// replaced from a backup (backup.rs): its jobs stop, its database closes, and its notes and cache are read afresh
    /// the next time it's opened. Until `reopen_story`, nothing here opens or writes its files.
    /// They're all still there: only what replaces them may take them away.
    pub async fn release_story(&self, chat_id: &str) {
        if let Some(j) = lock(&self.active).get(chat_id).cloned() {
            self.cancel(&j);
        }
        if let Some(j) = lock(&self.directors).remove(chat_id) {
            self.cancel(&j);
        }
        let _ = self.bump(chat_id);
        lock(&self.dead).insert(chat_id.to_string());
        lock(&self.used).remove(chat_id);
        lock(&self.building).retain(|(c, _), _| c != chat_id);
        lock(&self.starts).remove(chat_id);
        lock(&self.drafts).remove(chat_id);
        let mut slot = self.slot0.lock().await;
        if slot.as_deref() == Some(chat_id) {
            *slot = None;
        }
        drop(slot);
        lock(&self.worlds).remove(chat_id);
        lock(&self.stories).close(chat_id);
        lock(&self.last_prompt).remove(chat_id);
        // The cache was made from the story as it was.
        let _ = fs::remove_file(self.paths.kv_dir().join(kv_file(chat_id)));
    }

    /// Whether anything is being written for the player right now.
    pub fn writing(&self) -> bool {
        !lock(&self.active).is_empty()
    }

    /// The story's files are in place again, replaced or not. One deleted earlier this session
    /// may be opened again.
    pub fn reopen_story(&self, chat_id: &str) {
        lock(&self.stories).reopen(chat_id);
        lock(&self.dead).remove(chat_id);
    }

    /// The story's database if it's open, so Reset Memory works on the same connection.
    fn open_world(&self, chat_id: &str) -> Option<Arc<StdMutex<World>>> {
        lock(&self.worlds).get(chat_id).cloned()
    }
}

/// Settings > Storage > Reset Memory: every story forgets the memory kept from its turns and
/// rebuilds it from its messages the next time it's opened, with the memory model there is now
/// (and its Codex the same way). Facts added through WUPI stay, given new vectors here. Returns
/// how many stories were reset.
#[tauri::command]
pub async fn ai_memory_reset(ai: State<'_, AiState>) -> Result<usize, String> {
    let running = ai.get().ok();
    let saves = running.as_ref().map(|a| a.paths.saves_dir()).unwrap_or_else(|| crate::folder::data().join("Saves"));
    let dirs: Vec<std::path::PathBuf> = fs::read_dir(&saves)
        .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|d| d.join("world.db").is_file() && !crate::store::binned(d)).collect())
        .unwrap_or_default();
    let mut reset = 0;
    for dir in dirs {
        // The chat's own id (the folder's name is that id made safe for a path).
        let chat = fs::read_to_string(dir.join("chat.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["id"].as_str().map(str::to_string))
            .unwrap_or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        if running.as_ref().is_some_and(|a| lock(&a.dead).contains(&chat)) {
            continue;
        }
        let world = match running.as_ref().and_then(|a| a.open_world(&chat)) {
            Some(w) => w,
            None => match World::open(&dir.join("world.db")) {
                Ok(w) => Arc::new(StdMutex::new(w)),
                Err(e) => {
                    eprintln!("[memory] couldn't open {} to reset its memory: {e}", dir.display());
                    continue;
                }
            },
        };
        let facts = match retry_busy(|| lock(&world).reset_memory()).await {
            Ok(f) => f,
            Err(e) => {
                eprintln!("[memory] couldn't reset {}: {e}", dir.display());
                continue;
            }
        };
        reset += 1;
        // Facts can't be rebuilt from the messages, so they get their new vectors now. Without the
        // memory model (Online Only, or not started) they're found by their words.
        if let Some(a) = running.as_ref().filter(|a| !a.engine.embedder.is_offline() && !facts.is_empty()) {
            let texts: Vec<String> = facts.iter().map(|(_, t)| t.clone()).collect();
            match a.embed(&texts, false).await {
                Ok(vecs) => {
                    for ((id, text), v) in facts.iter().zip(vecs) {
                        if let Err(e) = retry_busy(|| lock(&world).set_memory_vector(*id, text, &v)).await {
                            eprintln!("[memory] a fact's new vector couldn't be stored: {e}");
                        }
                    }
                }
                Err(e) => eprintln!("[memory] facts couldn't be embedded again ({e}); they're found by their words"),
            }
        }
    }
    eprintln!("[memory] reset {reset} stor{}; each rebuilds its memory when it's next opened", if reset == 1 { "y" } else { "ies" });
    Ok(reset)
}

/* Home, Saves and Settings */

/// A story at a glance, for Home and Saves: when it is there and where its hero stands.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Glance {
    chat_id: String,
    /// "Day 3, 14:05"
    time: String,
    /// The part of the day: night, dawn, morning, midday, afternoon or evening.
    sky: String,
    place: String,
    fallen: bool,
}

/// Reads a story's time and place straight from its save, on its own short connection.
/// Opening the world for this would create a save that isn't there yet, run migrations and keep
/// every story on the list open. None for a story with no world yet (never opened).
fn glance_at(paths: &Paths, chat: &str) -> Option<Glance> {
    use crate::world::clock;
    let path = paths.world_db(chat);
    if !path.is_file() {
        return None;
    }
    let db = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = db.busy_timeout(Duration::from_millis(1000));
    let meta = |key: &str| db.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get::<_, String>(0)).ok();
    let place: String = db
        .query_row("SELECT l.name FROM entities e JOIN locations l ON l.id = e.location_id WHERE e.kind = 'player' ORDER BY e.id LIMIT 1", [], |r| r.get(0))
        .ok()?;
    let now: i64 = meta("clock").and_then(|v| v.parse().ok()).unwrap_or(8 * clock::HOUR);
    Some(Glance {
        chat_id: chat.to_string(),
        time: clock::describe(now),
        sky: format!("{:?}", clock::part(now)).to_lowercase(),
        place,
        fallen: meta("death_turn").is_some(),
    })
}

/// Each story at a glance. Those with no world yet are left out.
#[tauri::command]
pub async fn ai_glance(ai: State<'_, AiState>, chat_ids: Vec<String>) -> Result<Vec<Glance>, String> {
    let ai = ai.get()?;
    let paths = ai.paths.clone();
    let dead = lock(&ai.dead).clone();
    tauri::async_runtime::spawn_blocking(move || {
        chat_ids.into_iter().take(300).filter(|c| !dead.contains(c)).filter_map(|c| glance_at(&paths, &c)).collect()
    })
    .await
    .map_err(|e| e.to_string())
}

/// What Settings shows about the engine and about what WUPI keeps on disk.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    narrator: String,
    embedder: String,
    error: Option<String>,
    /// Which llama.cpp build is running: cuda, vulkan or cpu.
    backend: String,
    model: String,
    model_bytes: u64,
    memory_model: String,
    memory_model_bytes: u64,
    /// The narrator's context, in tokens.
    context: u32,
    saves: usize,
    saves_bytes: u64,
    cache_bytes: u64,
}

/// Files in a folder and their size in all, without going into subfolders.
fn folder(dir: &std::path::Path) -> Vec<(std::path::PathBuf, u64)> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    rd.filter_map(Result::ok).filter_map(|e| Some((e.path(), e.metadata().ok().filter(|m| m.is_file())?.len()))).collect()
}

#[tauri::command]
pub async fn ai_info(ai: State<'_, AiState>) -> Result<EngineInfo, String> {
    let ai = ai.get()?;
    let (narrator, ne) = state_name(ai.engine.narrator.state());
    let (embedder, ee) = state_name(ai.engine.embedder.state());
    let p = ai.paths.clone();
    // Online Only: the online model is the model, and there's no local one.
    let online = p.is_online().then(|| api::config().model);
    tauri::async_runtime::spawn_blocking(move || {
        // The model's own name when the file carries one, else the file's.
        let name = |path: &std::path::Path| {
            if let Some(m) = &online {
                return m.clone();
            }
            gguf::read_name(path)
                .ok()
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default())
        };
        let size = |path: &std::path::Path| fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        // Each story is a folder in Saves: its world, its chat and its notes.
        let saves: Vec<Vec<(std::path::PathBuf, u64)>> = fs::read_dir(p.saves_dir())
            .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|d| d.is_dir()).map(|d| folder(&d)).collect())
            .unwrap_or_default();
        EngineInfo {
            narrator,
            embedder,
            error: ne.or(ee),
            backend: if p.is_online() { "online".into() } else { p.server_exe.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() },
            model: name(&p.narrator_model),
            model_bytes: size(&p.narrator_model),
            // Online Only has no embedder: memory is searched by keywords alone.
            memory_model: if p.is_online() { String::new() } else { name(&p.embed_model) },
            memory_model_bytes: size(&p.embed_model),
            context: engine::SLOT_CTX,
            saves: saves.iter().filter(|s| s.iter().any(|(f, _)| f.file_name().is_some_and(|n| n == "world.db"))).count(),
            saves_bytes: saves.iter().flatten().map(|(_, n)| n).sum(),
            cache_bytes: clearable(&p.kv_dir()).iter().map(|(_, n)| n).sum(),
        }
    })
    .await
    .map_err(|e| e.to_string())
}

/// What Settings > Storage counts as the cache, and clears: the stories' saved caches (a few hundred
/// MB each) and the word lists read from the model's file, older versions' too. What isn't: the note
/// on whose caches these are (engine.rs), and a backup's scratch files, which may be in use.
fn clearable(cache: &std::path::Path) -> Vec<(std::path::PathBuf, u64)> {
    let ours = |f: &std::path::Path| {
        let name = f.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        name.ends_with(".bin") || (name.ends_with(".json") && ["bans", "layout"].iter().any(|s| name.starts_with(s)))
    };
    folder(cache).into_iter().filter(|(f, _)| ours(f)).collect()
}

/// Settings > Storage: clears the cache. Nothing is lost: a story without one rebuilds its cache the
/// next time it's opened, which takes a few seconds longer, and the word lists are read again the
/// next time the AI starts. Returns the bytes freed.
#[tauri::command]
pub async fn ai_clear_cache(ai: State<'_, AiState>) -> Result<u64, String> {
    let ai = ai.get()?;
    let dir = ai.paths.kv_dir();
    tauri::async_runtime::spawn_blocking(move || {
        let mut freed = 0;
        for (f, n) in clearable(&dir) {
            match fs::remove_file(&f) {
                Ok(()) => freed += n,
                Err(e) => eprintln!("[cache] couldn't remove {}: {e}", f.display()),
            }
        }
        eprintln!("[cache] cleared from Settings: {freed} bytes");
        freed
    })
    .await
    .map_err(|e| e.to_string())
}

/// Settings: shows one of WUPI's folders in the file manager.
#[tauri::command]
pub fn ai_open_folder(app: tauri::AppHandle, ai: State<'_, AiState>, which: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let ai = ai.get()?;
    let dir = match which.as_str() {
        "saves" => ai.paths.saves_dir(),
        "logs" => crate::logs::root().unwrap_or_else(|| ai.paths.logs_dir()),
        _ => return Err("unknown folder".into()),
    };
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    app.opener().open_path(dir.to_string_lossy().into_owned(), None::<&str>).map_err(|e| e.to_string())
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn clearing_the_cache_leaves_nothing_of_what_is_counted() {
        let dir = std::env::temp_dir().join(format!("wupi-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("WebView")).unwrap();
        for f in ["story.bin", "bans2-1-2.json", "bans5-1-2.json", "layout2-1-2.json", "model.txt", "backup-1.db"] {
            fs::write(dir.join(f), "four").unwrap();
        }
        assert_eq!(clearable(&dir).iter().map(|(_, n)| n).sum::<u64>(), 16);
        clearable(&dir).iter().for_each(|(f, _)| fs::remove_file(f).unwrap());
        assert!(clearable(&dir).is_empty());
        assert!(dir.join("model.txt").is_file() && dir.join("backup-1.db").is_file() && dir.join("WebView").is_dir());
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod opening_tests {
    use super::*;

    fn story(history: Value, legacy: Value) -> StoryIn {
        serde_json::from_value(json!({
            "chatId": "t",
            "card": { "kind": "world", "name": "Harrowmere", "description": "", "cast": null },
            "player": { "name": "Wren", "description": "" },
            "profile": {},
            "history": history,
            "legacy": legacy
        }))
        .unwrap()
    }

    #[test]
    fn a_world_can_only_start_over_before_the_story_has_begun() {
        let intro = json!({ "id": "i", "role": "narrator", "text": "Rain hammers the shutters." });
        let p1 = json!({ "id": "p1", "role": "player", "text": "I sit." });
        let n1 = json!({ "id": "n1", "role": "narrator", "text": "Oda nods." });
        let mark = story::variant("Rain hammers the shutters.");
        // Just the introduction, or the introduction and a first turn not yet answered.
        assert_eq!(Ai::fresh_opening(&story(json!([intro]), Value::Null)), Some(mark.clone()));
        // The first turn is part of what the world is built from (compose::cartographer_start_prompt).
        let answered = Ai::fresh_opening(&story(json!([intro, p1]), Value::Null));
        assert_eq!(answered, Some(story::variant("Rain hammers the shutters.\u{1}I sit.")));
        assert_ne!(answered, Some(mark));
        // Another introduction on screen is another mark.
        let other = json!({ "id": "i", "role": "narrator", "text": "The forest road is empty." });
        assert_ne!(Ai::fresh_opening(&story(json!([other]), Value::Null)), Ai::fresh_opening(&story(json!([intro]), Value::Null)));
        // Under way, without an introduction, or a New Life: never.
        assert_eq!(Ai::fresh_opening(&story(json!([intro, p1, n1]), Value::Null)), None);
        assert_eq!(Ai::fresh_opening(&story(json!([p1]), Value::Null)), None);
        assert_eq!(Ai::fresh_opening(&story(json!([]), Value::Null)), None);
        let legacy = json!({ "previousName": "Rook", "epilogue": "He fell.", "elapsed": "3 years" });
        assert_eq!(Ai::fresh_opening(&story(json!([intro]), legacy)), None);
    }

    #[test]
    fn the_next_stage_of_a_place_carries_on_from_the_answer_before() {
        let first = format!("{}{}{}", compose::turn("system", "x"), compose::turn("user", "<build/>"), compose::MODEL_OPEN);
        let next = compose::cartographer_next(&first, "{\"place\":{}}", "<people/>");
        assert!(next.starts_with(&first), "everything already in the slot comes first, unchanged");
        assert!(next.ends_with(&format!("{{\"place\":{{}}}}<turn|>\n<|turn>user\n<people/><turn|>\n{}", compose::MODEL_OPEN)), "{next}");
        // The names retry still lands its list at the end of the newest request.
        let again = compose::avoiding(&next, &["Elara".into()]);
        assert!(again.ends_with(&format!("<people/>\n<avoid_names>Elara</avoid_names><turn|>\n{}", compose::MODEL_OPEN)), "{again}");
    }
}

#[cfg(test)]
mod recall_tests {
    use super::*;
    use std::collections::HashSet;

    /// The relevance cutoffs against real EmbeddingGemma 2 vectors: what should come back does,
    /// and turns about nothing in particular bring back nothing. Run with a standalone embedder:
    /// WUPI_EMBED_URL=http://127.0.0.1:8818 cargo test --lib real_recall -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn real_recall_keeps_only_what_matters() {
        let url = std::env::var("WUPI_EMBED_URL").expect("set WUPI_EMBED_URL");
        let http = reqwest::Client::new();
        let embed = |texts: Vec<String>| {
            let http = http.clone();
            let url = url.clone();
            async move {
                let v: Value = http.post(format!("{url}/v1/embeddings")).json(&json!({ "input": texts })).send().await.unwrap().json().await.unwrap();
                let mut d = v["data"].as_array().unwrap().clone();
                d.sort_by_key(|x| x["index"].as_u64().unwrap());
                d.iter().map(|d| d["embedding"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect::<Vec<f32>>()).collect::<Vec<_>>()
            }
        };
        let anchors = embed(ANCHORS.iter().map(|t| format!("title: none | text: {t}")).collect()).await;
        let story = [
            "Rook: I slip the silver ring off the sleeping merchant's finger and pocket it.",
            "Captain Holt keeps the city gates shut after dark and takes bribes in copper. He eyed Rook with open suspicion.",
            "The innkeeper's daughter, Mira, admitted she has been learning fire magic in secret from a wandering mage called Sorrel.",
            "Wolves were seen near the old mill on the north road. Two farmers went missing last week.",
            "Rook paid the blacksmith Garrick twelve silver to repair the cracked buckler before the tournament.",
            "The rain did not stop all night. Rook slept in the hayloft above the stables, listening to the horses shift.",
            "Kaito drew his blade and the shadow beast lunged. Its claws raked his shoulder, leaving three deep gashes.",
            "Aiko promised to meet Kaito at the shrine under the cherry tree when the festival lanterns were lit.",
            "The guild master refused to pay the bounty, saying the goblin ears were too old to count.",
            "A hooded stranger at the bar asked about the dragon of Grimhold and left without finishing his drink.",
        ];
        let codex = [
            ("sorrel", "Sorrel, wandering mage", "A wandering pyromancer who teaches in secret. Wanted by the Inquisition for heresy."),
            ("grimhold", "Grimhold, dragon of Grimhold", "An ancient red dragon sleeping beneath the mountain fortress of Grimhold. It has not woken in three hundred years."),
            ("guild", "Adventurers Guild, guild", "The Adventurers Guild posts bounties and ranks members from F to S. Its master is a retired knight named Varn."),
            ("moonstone", "Moonstone", "A pale gem that glows near undead. Sells for a fortune in the capital."),
            ("inquisition", "Inquisition", "The church order that hunts unlicensed mages. Its agents wear grey and carry silver chains."),
            ("hollowfen", "Hollowfen", "A swamp village where the fog never lifts. Locals leave offerings for the bog spirits."),
        ];
        let w = World::in_memory().unwrap();
        let vecs = embed(story.iter().map(|t| format!("title: none | text: {t}")).collect()).await;
        for (i, (t, v)) in story.iter().zip(vecs).enumerate() {
            w.remember_turn(&format!("t{i}"), &[(t.to_string(), Some(v))], None).unwrap();
        }
        let rows: Vec<(String, String, String)> = codex.iter().map(|(id, k, d)| (id.to_string(), k.to_string(), d.to_string())).collect();
        let pending = w.sync_codex(&rows, 50).unwrap();
        let vecs = embed(pending.iter().map(|p| format!("title: {} | text: {}", p.keywords, p.description)).collect()).await;
        for (p, v) in pending.iter().zip(&vecs) {
            assert!(w.set_codex_vector(p, v).unwrap());
        }

        // (turn, memories that should come back, codex entries that should come back by meaning)
        let cases: [(&str, &[&str], &[&str]); 9] = [
            ("I ask Kaito how his shoulder wound is healing", &["t6"], &[]),
            ("Where did Aiko say she would wait for me?", &["t7"], &[]),
            ("I go back to the guild to argue about the goblin bounty", &["t8"], &["guild"]),
            ("I tell the girl the church hunts people like her teacher", &[], &["inquisition"]),
            ("Is it true there is a beast under the mountain?", &[], &["grimhold"]),
            ("I head into the foggy marsh village", &[], &["hollowfen"]),
            ("I order a bowl of stew and look around the tavern", &[], &[]),
            ("I sharpen my sword and stretch before training", &[], &[]),
            ("I buy bread at the market stall", &[], &[]),
        ];
        let mut misses = Vec::new();
        for (turn, want_mem, want_codex) in cases {
            let q = embed(vec![format!("task: search result | query: {turn}")]).await.pop().unwrap();
            let base = anchors.iter().map(|a| memory::cosine(&q, a)).reduce(f32::max);
            let mems: Vec<String> = w
                .recall(turn, Some(&q), 24, &HashSet::new())
                .unwrap()
                .into_iter()
                .filter(|h| relevant(h.sim, h.keyword, base))
                .take(MAX_MEMORIES)
                .map(|h| h.turn)
                .collect();
            let lore: Vec<String> = w
                .search_codex(turn, Some(&q), 12)
                .unwrap()
                .into_iter()
                .filter(|h| relevant(h.sim, h.keyword, base))
                .take(MAX_CODEX_BY_MEANING)
                .map(|h| h.entry)
                .collect();
            println!("{turn:60} memories {mems:?} codex {lore:?}");
            for m in want_mem.iter().filter(|m| !mems.iter().any(|x| x == *m)) {
                misses.push(format!("{turn}: missed memory {m}"));
            }
            for c in want_codex.iter().filter(|c| !lore.iter().any(|x| x == *c)) {
                misses.push(format!("{turn}: missed codex {c}"));
            }
            if want_mem.is_empty() && want_codex.is_empty() && (mems.len() + lore.len()) > 1 {
                misses.push(format!("{turn}: brought back noise {mems:?} {lore:?}"));
            }
        }
        assert!(misses.is_empty(), "{misses:#?}");
    }
}

/// A short story with a cast, played through the real engine and every system (the referee,
/// tracker, performer, archivist and the rest), on whatever model is named. For checking a
/// model or a change to the narration by hand, never in the normal test run:
///   WUPI_LAB_EXE=...\llama-server.exe WUPI_LAB_MODEL=...\model.gguf WUPI_LAB_EMBED=...\embed.gguf
///   cargo test --lib lab_cast_live -- --ignored --nocapture
/// Its world and caches go to a temporary folder, so no real story or setting is touched.
#[cfg(test)]
mod lab_tests {
    use super::*;

    const INTRO: &str = "Rain hammers the shutters of the Gilded Hound, a cramped harbor tavern that smells of tar and wet wool. Fishermen crowd the long tables, and a fire spits in the hearth.\n\nIn the corner booth, Mira Solis turns a copper coin over her knuckles, watching the door. Across from her, Kaito leans back with his boots on the bench, a half-finished cider at his elbow. By the fire, a broad man in a salt-stained captain's coat sits alone, his eyes on the two of them.";

    /// Live: the tracker on three passages from the friend's logs (Dec 2026), a first person
    /// character card ("my paw") where the player is "you", on a running llama-server
    /// (WUPI_LLM_URL). Prints the raw answer and what Rust keeps of it.
    ///   cargo test --lib lab_tracker_voice_live -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn lab_tracker_voice_live() {
        let url = std::env::var("WUPI_LLM_URL").expect("set WUPI_LLM_URL");
        let http = reqwest::Client::new();
        let s: StoryIn = serde_json::from_value(json!({
            "chatId": "lab-voice",
            "card": { "kind": "character", "name": "Token", "description": "Token, stage name Femtanyl: a 22 year old anthropomorphic cartoon cat girl with white fur, a notched ear and a long tail. A breakcore artist, manic, chaotic and self-destructive, who carries a switchblade and a cassette-case sampler. She tells her story in the first person." },
            "player": { "name": "Zakari Stone", "description": "29, a USPF checkpoint officer: patrol uniform, visor helmet, service sidearm." },
            "profile": {},
            "history": []
        }))
        .unwrap();
        let view = crate::world::delta::TrackerView {
            time: "Day 1, 09:24".into(),
            here: Some((2, "Checkpoint Desk".into())),
            exits: vec![(3, "Main Queue".into()), (4, "Back Office/Admin".into())],
            nearby: vec![],
            in_town: true,
            people: vec![(2, "Token".into(), "neutral".into())],
            carrying: vec![(1, "Patrol Uniform".into(), 1), (2, "Visor Helmet".into(), 1), (4, "Service Sidearm".into(), 1), (8, "Encrypted Radio".into(), 1)],
            items_here: vec![(10, "Transit & Resonance Permit".into())],
            coins: vec!["gold".into(), "silver".into(), "copper".into()],
            meters: vec![],
        };
        let (shown, ids) = view.shown();
        let voice = compose::voice_of(&s, &view);
        assert_eq!(voice.narrator, Some(2));
        for (n, passage) in LAB_PASSAGES.iter().enumerate() {
            let json = serde_json::to_string(&shown).unwrap();
            let prompt = compose::tracker_prompt(&s, &json, passage, None, false, false);
            let body = profiles::data(engine::SLOT_TRACKER, &prompt, 700, 0.1, crate::world::delta::schema_for(&shown, false));
            let started = std::time::Instant::now();
            let r: Value = http.post(format!("{url}/completion")).json(&body).send().await.unwrap().json().await.unwrap();
            let text = r["content"].as_str().unwrap_or_default().to_string();
            println!("\n=== PASSAGE {} ({} ms)\nRAW: {text}", n + 1, started.elapsed().as_millis());
            let plain = compose::as_told(&s, &crate::world::speech::without(passage));
            let d = crate::world::delta::parse(&text).unwrap_or_default();
            let d = ids.back(d);
            let (d, moved) = crate::world::delta::own_changes(d, &voice, &plain);
            let (d, tidied) = crate::world::delta::tidy(d, &view, &plain);
            println!("KEPT: {:?}\nNOTES: {:?}", d.iter().map(|x| x.label()).collect::<Vec<_>>(), moved.iter().chain(&tidied).collect::<Vec<_>>());
        }
    }

    const LAB_PASSAGES: [&str; 3] = ["A slow blink. One ear folds down halfway.\n\n“Wow. ‘Only speak to us humans if you have to.’ Didn’t realize I was being ethnically profiled by a lecture’s worth of small print.” I slap both paws flat on the table, leaning forward until my nose is nearly touching the glass between us. “Listen, Officer, I get it, I really do. Big scary cartoon cat wants out of her containment bubble to go play a concert, you’ve got a quota for creative paperwork, and somewhere upstairs AM-NET wants to build a dossier with my face on every wanted-board in the tri-district. I’ve done this dance. I know the steps. Both feet on the floor, speak when spoken to, don’t hiss at the nice officers.”\n\nI flop back into the chair, tail thumping the wall behind me with the rhythm of a fast breakbeat. My eyes are still on you—pupils wide, dark slits blurring around the edges in the buzz of the fluorescent lights. Under the table, my free paw reaches into the pocket of my sleeve and returns with a small, worn switchblade, which I flip open against the edge of the table without looking at it.\n\n“Yeah. I understand.”\n\nThe blade makes a thin, deliberate scratch against the laminate. Red doesn’t well up. Not yet.\n\n“Ask your questions, Officer.”", "The bandage wrap comes toward me and my body does what it always does when an outside hand gets too fast and too close: a full-system recoil, the kind that slams my hip back into the chair hard enough to rattle the bolts. My spine claws the wall, shoulder blades pinning up under my fur, ears jammed flat against my skull and slipping from pink to pale. The lamplight catches my eyes and, for one flickering half-second, the fog of manic energy drains out of the room like someone pulled a plug, and what’s left behind is something very still and very silent and very not-Tokyo-westside-colorful-anime-girl.\n\nWe don’t know you. We don’t know that hand or those boots or that bandage. We don’t know what the code is on the emergency medical kit.\n\nThen, just as fast, it passes. The bright haze slams back into my pupils, and I let my shoulders drop, bleeding arm held out away from me like it’s somebody else’s, tail re-spooling to full chaotic trickster-pixie warp mode.\n\n“Whoa-whoa-whoa, Easy there Officer Hands, did they teach you to play doctor at the academy or is this you improvising?” I hold the wounded arm further back, dripping. “I appreciate the Salvation Army Triple-A roadside assistance, really, warms my cold black heart, but actually touching me is going to void my imagination points, so you should not touch me, Big Blue. Non-optional. Not negotiable. Don’t make me ask twice, I don’t ask twice, usually I just bite.”", "The fluorescent light above us flickers, just once, and in the half-second of stutter my pupils blow wide and bright before snapping back to sharp vertical slits. My tail has gone very still behind me, which is never a good sign.\n\n\"Bread and circuses,\" I repeat, tasting the words like they're something stale. \"Cute. Real cute. You know what else is bread and circuses, Officer? This. This whole checkpoint. This room. The glass and the questions and the little stamp at the end that says I'm allowed to exist in your world for a few more hours.\" My voice drops to something almost quiet, which for me is practically a whisper. \"You think I don't know what 'things could happen' means? I've had things happen to me. I've had things happen TO me by people who talk exactly like you're talking right now.\"\n\nI pick up the knife again, turning it over and over in my paw, the blade catching the light in slow lazy arcs. Not threatening. Just... present. Like a fidget spinner made of steel and bad decisions.\n\n\"But sure. Loud is protected. Dangerous is actionable. And I'm just a loud little cat with a music career and a bus pass.\" I set the knife down, flat, and fold my paws on the table like a very good student. \"So. What's next on the checklist? Or are you gonna stand there and try to spook me with your cop voice until my train leaves without me?\""];

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore]
    async fn lab_cast_live() {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
        let data = std::env::temp_dir().join(format!("wupi-lab-{}", unix_now()));
        let paths = Paths::resolve(data.clone(), None, Some((var("WUPI_LAB_EXE").into(), var("WUPI_LAB_MODEL").into(), var("WUPI_LAB_EMBED").into()))).unwrap();
        // A session log in the temporary folder holds llama.cpp's own output (memory, drafts),
        // copied out at the end when WUPI_LAB_LOG names where.
        crate::logs::init(&data);
        let began = std::time::Instant::now();
        let ai = Ai::start(paths).unwrap();
        ai.engine.narrator.ready().await.unwrap();
        ai.engine.embedder.ready().await.unwrap();
        println!("\n=== LAB: engine ready in {:.0}s ({:?} format)\n", began.elapsed().as_secs_f32(), format::family());

        let mut story = lab_story();
        let t = std::time::Instant::now();
        let fate = prewarm_story(ai.clone(), story.clone()).await.unwrap();
        println!("=== LAB: story set up in {:.0}s, away {:?}\n", t.elapsed().as_secs_f32(), fate.away);
        // The player reading the introduction before their first move.
        if let Some(secs) = std::env::var("WUPI_LAB_INTRO").ok().and_then(|v| v.parse::<u64>().ok()) {
            tokio::time::sleep(Duration::from_secs(secs)).await;
        }
        lab_turns(&ai, &mut story).await;
        {
            let world = ai.world("lab-cast").unwrap();
            let w = lock(&world);
            let p = w.player().unwrap().unwrap();
            let here = w.entity_location(p).unwrap().unwrap();
            println!("=== LAB WORLD: the player is at {:?}; here: {:?}", w.location_name(here).unwrap(), w.present_names(here).unwrap());
        }
        println!("=== LAB: all done in {:.0}s", began.elapsed().as_secs_f32());
        ai.engine.stop();
        std::thread::sleep(Duration::from_millis(500));
        if let Ok(to) = std::env::var("WUPI_LAB_LOG")
            && let Some(log) = fs::read_dir(data.join("Logs")).ok().and_then(|d| d.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "log")))
        {
            let _ = fs::copy(log, to);
        }
        let _ = fs::remove_dir_all(&data);
    }

    /// Harrowmere with Mira Solis and Kaito, at its introduction.
    fn lab_story() -> StoryIn {
        serde_json::from_value(json!({
            "chatId": "lab-cast",
            "card": { "kind": "world", "name": "Harrowmere", "description": "Harrowmere is a rain-soaked harbor city of smugglers, guild houses and old debts, ruled in name by a merchant council and in fact by whoever holds the docks. Copper buys a drink, silver buys silence." },
            "members": [
                { "name": "Mira Solis", "description": "A sharp-tongued smuggler in her late twenties, quick with a coin trick and quicker with a lie. Loyal to the few she trusts, suspicious of everyone else. Speaks fast and dry." },
                { "name": "Kaito", "description": "A lanky, easygoing swordsman who drifted in from the east. Jokes when he's nervous, notices more than he lets on, and hates captains on principle." }
            ],
            "player": { "name": "Wren", "description": "A young courier with a sealed letter she was told never to open." },
            "profile": { "pronouns": "she/her", "perspective": "second", "length": "medium" },
            "history": [{ "id": "intro", "role": "narrator", "text": INTRO }]
        }))
        .unwrap()
    }

    /// The lab's four turns, each followed by its sync.
    async fn lab_turns(ai: &Arc<Ai>, story: &mut StoryIn) {
        let turns: [(&str, &[&str]); 4] = [
            ("I slide into the booth across from them and shake the rain off my hood. \"So. Who's buying the first round?\"", &[]),
            ("\"What do you two make of the captain by the fire? He hasn't stopped staring.\"", &["Mira Solis", "Kaito"]),
            ("", &["Kaito"]),
            ("I get up, walk to the bar and quietly ask the barkeep whether anyone has been asking after a courier.", &[]),
        ];
        for (i, (words, cue)) in turns.iter().enumerate() {
            let pid = format!("p{i}");
            let mut m: compose::MessageIn = serde_json::from_value(json!({ "id": pid, "role": "player", "text": words })).unwrap();
            m.cue = cue.iter().map(|s| s.to_string()).collect();
            story.history.push(m);
            let told = Arc::new(StdMutex::new(String::new()));
            let sink = told.clone();
            let first = Arc::new(StdMutex::new(None::<f32>));
            let (seen, sent) = (first.clone(), std::time::Instant::now());
            let channel = Channel::new(move |body| {
                if let tauri::ipc::InvokeResponseBody::Json(j) = body
                    && let Ok(t) = serde_json::from_str::<String>(&j)
                {
                    if !t.trim().is_empty() {
                        seen.lock().unwrap().get_or_insert(sent.elapsed().as_secs_f32());
                    }
                    sink.lock().unwrap().push_str(&t);
                }
                Ok(())
            });
            let t = std::time::Instant::now();
            let fate = ai.narrate_job(story, &format!("lab{i}"), Open::Reply, &channel).await.unwrap();
            let turn_s = t.elapsed().as_secs_f32();
            let reply = told.lock().unwrap().clone();
            println!("=== LAB TURN {} (cue {:?}) in {turn_s:.1}s, first words after {:.1}s, dead {}\n--- PLAYER: {words}\n--- REPLY:\n{reply}\n", i + 1, cue, first.lock().unwrap().unwrap_or(0.0), fate.dead);
            story.history.push(serde_json::from_value(json!({ "id": format!("n{i}"), "role": "narrator", "text": reply })).unwrap());
            let t = std::time::Instant::now();
            let fate = prewarm_story(ai.clone(), story.clone()).await.unwrap();
            println!(
                "=== LAB SYNC {} in {:.1}s: tracked {:?}; away {:?}; others here {:?}\n",
                i + 1,
                t.elapsed().as_secs_f32(),
                fate.changes.as_ref().map(|c| c.lines.clone()).unwrap_or_default(),
                fate.away,
                fate.here
            );
            // The player reading before the next turn (WUPI_LAB_READ seconds), so the work done
            // while they read is in the lab too.
            if let Some(secs) = std::env::var("WUPI_LAB_READ").ok().and_then(|v| v.parse::<u64>().ok()) {
                tokio::time::sleep(Duration::from_secs(secs)).await;
            }
        }
    }

    /// Runs of four words a reply says twice ("he hasn't stopped staring" ... "he hasn't stopped
    /// staring"), once each.
    fn echoes(text: &str) -> Vec<String> {
        let words: Vec<String> = text.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '’')).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect();
        let mut seen = std::collections::HashSet::new();
        let mut out: Vec<String> = Vec::new();
        for w in words.windows(4) {
            let k = w.join(" ");
            if !seen.insert(k.clone()) && !out.contains(&k) {
                out.push(k);
            }
        }
        out
    }

    /// The narrator's writing speed and repeated phrasing on whatever model is named, for tuning
    /// by hand: replies to the lab's first turn on the running model's own sampler, each with its
    /// speed and drafts kept. WUPI_BENCH_DRY=1 also writes them on each DRY setting tried and
    /// counts the runs of words each repeats. Engine knobs as for the lab (WUPI_LLAMA_EXTRA,
    /// WUPI_MTP_DRAFT).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore]
    async fn lab_speed_live() {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
        let data = std::env::temp_dir().join(format!("wupi-lab-speed-{}", unix_now()));
        let paths = Paths::resolve(data.clone(), None, Some((var("WUPI_LAB_EXE").into(), var("WUPI_LAB_MODEL").into(), var("WUPI_LAB_EMBED").into()))).unwrap();
        crate::logs::init(&data);
        let ai = Ai::start(paths).unwrap();
        ai.engine.narrator.ready().await.unwrap();
        let mut story = lab_story();
        story.history.push(serde_json::from_value(json!({ "id": "p0", "role": "player", "text": "I slide into the booth across from them and shake the rain off my hood. \"So. Who's buying the first round?\"" })).unwrap());
        let prompt = ai.narrator_prompt(&story, Open::Reply, None, &Query::default()).await;
        let bans = ai.bans().await.clone();
        let own = local::defaults_for(format::family());
        let settings: Vec<(&str, f64, u32)> =
            if std::env::var("WUPI_BENCH_DRY").is_ok() { vec![("dry 0.8 from 4", 0.8, 4), ("dry 1.0 from 3", 1.0, 3), ("dry 1.5 from 4", 1.5, 4)] } else { vec![("dry 0.8 from 4", 0.8, 4)] };
        let per = if settings.len() > 1 { 8 } else { 4 };
        for (name, dry, from) in settings {
            let (mut speeds, mut found, mut drafted, mut kept) = (Vec::new(), Vec::new(), 0u64, 0u64);
            for i in 0..per {
                let mut b = profiles::narrator(SLOT_NARRATOR, &prompt, 400, own.temperature as f32, &bans, &own);
                b["seed"] = json!(7000 + i);
                b["dry_multiplier"] = json!(dry);
                b["dry_allowed_length"] = json!(from);
                let v = llama::completion(&ai.http, &ai.engine.narrator, &b).await.unwrap();
                let t = &v["timings"];
                speeds.push(t["predicted_per_second"].as_f64().unwrap_or(0.0));
                drafted += t["draft_n"].as_u64().unwrap_or(0);
                kept += t["draft_n_accepted"].as_u64().unwrap_or(0);
                let text = v["content"].as_str().unwrap_or("").to_string();
                let e = echoes(&text);
                if i == 0 {
                    println!("--- {name}, reply 1:\n{text}\n");
                }
                found.extend(e);
            }
            // The first reply reads the whole prompt; the speed that matters is the writing.
            println!(
                "=== BENCH {name}: writing {:?} t/s (mean {:.1}); drafts kept {kept}/{drafted}; repeated runs in {per} replies: {} {:?}",
                speeds.iter().map(|s| (s * 10.0).round() / 10.0).collect::<Vec<_>>(),
                speeds.iter().sum::<f64>() / speeds.len() as f64,
                found.len(),
                found
            );
        }
        ai.engine.stop();
        std::thread::sleep(Duration::from_millis(500));
        if let Ok(to) = std::env::var("WUPI_LAB_LOG")
            && let Some(log) = fs::read_dir(data.join("Logs")).ok().and_then(|d| d.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "log")))
        {
            let _ = fs::copy(log, to);
        }
        let _ = fs::remove_dir_all(&data);
    }
}
