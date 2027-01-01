//! Story turns and the play screen. Response handling follows the commands below.
//! - Player turns, model jobs and story commands
//! - Repetition detection, streaming and learned phrases
//! - Output cleanup and refusal detection
//!
//! The narrator reuses the stable part of the conversation between turns. After each
//! reply WUPI warms the history cache without the previous turn's temporary instructions.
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
//! One GPU runs every job, so ai.rs decides who goes when: the player's turn first, then what
//! the next turn needs, then idle work (choices, building places ahead of the player) that steps
//! aside the moment the player sends.

#[path = "ai.rs"]
mod ai;
pub(crate) use ai::{api, engine, gguf, llama, local, profiles, queue};

#[path = "npc.rs"]
pub(crate) mod npc;
#[path = "world.rs"]
pub(crate) mod world;
use npc::{compose, interpret, nudge, privacy, story};

#[path = "tools.rs"]
mod tools;
pub(crate) use tools::{designer, wupi};

use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::State;
use tauri::ipc::Channel;
use tokio::sync::{Mutex, OnceCell, oneshot, watch};

use crate::npc::minds;
use crate::npc::referee::Referee;
use crate::npc::resolve::{Intent, Kind};
use crate::npc::speech;
use crate::world::World;
use crate::world::build::{self, SheetIn};
use crate::world::memory;
use crate::world::pressure::Lull;
use crate::world::undo::{Fate, Live, TrackedChanges};
use compose::{BOS, MODEL_OPEN, StoryIn};
use engine::{Engine, Paths, SLOT_BUILDER, SLOT_MISC, SLOT_NARRATOR};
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

/// The longest text sent to the embedder (it reads 2048 tokens at most).
const EMBED_CHARS: usize = 6000;
/// Texts per embedder request. Small, so a turn's search never waits long behind indexing.
const EMBED_BATCH: usize = 8;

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
    let refers =
        lower.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "he" | "she" | "him" | "her" | "them" | "they" | "it" | "that" | "there"));
    if refers
        && q.split_whitespace().count() <= 7
        && let Some(prev) = compose::last_scene(&s.history[..last])
    {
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
    fn personal(&self) -> Option<(&[f32], f32)> {
        Some((self.vec.as_deref()?, self.base? + MEANING_MARGIN))
    }
}

/// What resolving the player's turn gives the narrator: the GM note so far, and the interpreter's
/// search terms for things from earlier in the story the turn refers to.
struct Resolved {
    note: String,
    recall: Vec<String>,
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
    // Bits for performer lanes that were actually used since the last sync.
    reaction_lanes: std::sync::atomic::AtomicUsize,
    /// Which start of the narrator server slot0 describes.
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
    let mtime = meta.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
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

#[derive(Clone, Copy, PartialEq, Debug)]
enum Claim {
    Open,
    /// The first turn is waiting for it: it carries on as the player's own work.
    Taken,
    Dropped,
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
        let h = crate::stable_hash(text);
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
                if s.is_empty() {
                    continue;
                }
                let h = crate::stable_hash(s);
                if let Some(&n) = map.get(&h) {
                    counts[i] = n;
                } else {
                    missing.entry(h).or_default().push(i);
                }
            }
        }
        let mut jobs = stream::iter(missing)
            .map(|(h, positions)| async move {
                let n = self.count_uncached(h, &segs[positions[0]]).await;
                (positions, n)
            })
            .buffer_unordered(8);
        while let Some((positions, n)) = jobs.next().await {
            for i in positions {
                counts[i] = n;
            }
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
                (from..cursor)
                    .map(|i| {
                        if !commentary && compose::is_commentary(h, i) {
                            String::new()
                        } else if sole {
                            story::render_whole(h, i, state)
                        } else {
                            story::render_scene(h, i, state, shared)
                        }
                    })
                    .collect::<Vec<_>>()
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
        if start > 0
            && let Some(j) = (start..n).find(|&j| h[j].role == "player")
        {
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
        let (threads, taken_for) = {
            let mut st = lock(&self.stories);
            let state = st.get(&s.chat_id);
            (state.threads_block.clone(), state.threads_epoch.clone())
        };
        let archivist = s.systems.archivist;
        let threads = if archivist { threads } else { String::new() };
        // Measured at its longest, with the first message in it.
        let mut sys = compose::turn("system", &compose::narrator_system_with(s, &threads, true));
        let sys_t = self.tokens(&sys).await;
        let shared = s.systems.world
            && s.systems.performer
            && !(open == Open::Reply && compose::ooc_turn(s))
            && self.world(&s.chat_id).and_then(|w| lock(&w).shared_scene()).unwrap_or(true);
        // With nobody else ever met, there's no one a confidence could reach by mistake.
        let sole = !shared && s.systems.world && self.world(&s.chat_id).and_then(|w| lock(&w).sole_company()).unwrap_or(false);
        let start = self.window(s, sys_t, shared, sole).await;
        let h = &s.history;
        if start == 0 && s.card.quick {
            sys = compose::turn("system", &compose::narrator_system_with(s, &threads, false));
        }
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
                sys = compose::turn("system", &compose::narrator_system_with(s, &fresh, start > 0));
            }
        }
        if open == Open::Reply
            && let Some(last) = h.last().filter(|m| m.role == "player" && !m.afterword)
        {
            let key = note_key(last);
            let refresh = lock(&self.stories).get(&s.chat_id).notes.get(&key).map(|n| n.refresh_memory);
            if refresh == Some(true) {
                let found = self.recall_for(s, start, turn.map(|t| t.recall.as_slice()).unwrap_or(&[]), query);
                if let Some(note) = lock(&self.stories).get(&s.chat_id).notes.get_mut(&key) {
                    note.append_memories(found.memories.iter());
                    note.text.truncate(note.text.trim_end().len());
                }
            } else if refresh.is_none() {
                let found = self.recall_for(s, start, turn.map(|t| t.recall.as_slice()).unwrap_or(&[]), query);
                let mut st = lock(&self.stories);
                let state = st.get(&s.chat_id);
                let mut note = story::make_note(s, state, start, h.len() - 1, &found);
                if let Some(turn) = turn {
                    note.directed = turn.directed;
                    if !turn.note.trim().is_empty() {
                        note.text = format!("{}\n{}", turn.note.trim(), note.text).trim_end().to_owned();
                    }
                }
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
                w.meta("ending")
                    .ok()
                    .flatten()
                    .and_then(|j| serde_json::from_str::<Value>(&j).ok())
                    .map(|v| v["name"].as_str().unwrap_or("").to_string())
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
        if open == Open::Reply
            && s.systems.world
            && s.systems.performer
            && let Some(last) = h.last().filter(|m| m.role == "player" && !m.afterword && !speech::is_ooc(&m.text))
            && let Ok(w) = self.world(&s.chat_id)
        {
            let w = lock(&w);
            let view = if shared { w.public_cast() } else { w.viewpoints(&compose::clean(&s.player.name), &last.text, &last.cue, &last.id) };
            match view {
                Ok(block) => views = block,
                Err(e) => eprintln!("[ai] personal recall failed: {e}"),
            }
        }
        if open == Open::Reply
            && s.systems.world
            && let Some(last) = h.last().filter(|m| m.role == "player" && !m.afterword && !speech::is_ooc(&m.text))
            && let Ok(w) = self.world(&s.chat_id)
        {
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
        let mut visible = h.iter().enumerate().skip(start).filter(|(i, _)| commentary || !compose::is_commentary(h, *i)).peekable();
        if visible.peek().is_some_and(|(_, m)| m.role != "player" && !m.epilogue && !m.opening) {
            p.push_str(&compose::story_start());
        }
        // A nudge belongs to the current request. Replaying old ones stacks instructions
        // and keeps a cleared nudge active for the entire history window.
        if open == Open::Reply
            && let Some(last) = h.last().filter(|m| m.role == "player" && !m.afterword)
        {
            let directed = state.notes.get(&note_key(last)).is_some_and(|n| n.directed);
            views += &nudge::active(&last.nudge, &s.kept, directed);
        }
        for (i, m) in visible {
            if !views.is_empty() && i + 1 == h.len() {
                let note = story::facts(state.notes.get(&note_key(m)).map(|n| n.text.as_str()).unwrap_or(""));
                if shared || (!sole && speech::confided(&m.text)) {
                    let note = privacy::shared_note(&note);
                    p.push_str(&compose::cued_turn(&privacy::shared_text(h, i), &m.cue, &format!("{note}\n{views}")));
                } else {
                    p.push_str(&compose::cued_turn(&m.text, &m.cue, &format!("{note}\n{views}")));
                }
            } else {
                p.push_str(&if sole { story::render_whole(h, i, state) } else { story::render_scene(h, i, state, shared) });
            }
        }
        match open {
            Open::None => {}
            Open::Reply => {
                if h.last().is_none_or(|m| m.role != "player") {
                    p.push_str(&compose::player_turn("", ""));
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

    /* Narrator slot ownership */

    /// Only the speculative, zero-output request runs here. The real
    /// narrator always submits its complete prompt, even after a cache miss.
    async fn warm_narrator(&self, chat: &str, seq: u64, prompt: String, mut interrupted: watch::Receiver<()>) {
        let fill = self.gpu.run(queue::THREADS, "narrator warmup", || async {
            let Ok(slot) = self.slot0.owner.try_lock() else { return Ok(()) };
            if slot.as_deref() != Some(chat)
                || !self.is_current(chat, seq)
                || self.engine.narrator.is_offline()
                || api::narrating()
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
            || self.engine.narrator.relaunches() != self.slot0_launch.load(std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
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
        }
        if slot.as_deref() == Some(chat) {
            return;
        }
        if let Some(other) = slot.take() {
            self.save_slot(&other).await;
        }
        let file = kv_file(chat);
        // With narration on the API, a restored cache would only sit in the shared pool.
        if !api::narrating()
            && self.paths.kv_dir().join(&file).is_file()
            && let Err(e) = llama::slot_file(&self.http, &self.engine.narrator, SLOT_NARRATOR, "restore", &file).await
        {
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
        if let Ok(slot) = slot
            && let Some(chat) = slot.clone()
        {
            let _ = tokio::time::timeout(Duration::from_secs(20), self.save_slot(&chat)).await;
        }
        self.engine.stop();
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
            if state.recap_key == key && !state.recap_text.is_empty() && !output::planning(&state.recap_text) {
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
        let job = format!(
            "{}{now_block}\n{threads}\n<story>\n{}\n</story>",
            match ended.map(|i| h[i].finale) {
                // A story closed at one of its endings is over with its hero still standing.
                Some(true) => "<ended how=\"closed\"/>\n",
                Some(false) => "<ended how=\"died\"/>\n",
                None => "",
            },
            compose::exchange(s, recent, 1800)
        );
        let prompt = compose::recap_prompt(s, &job);
        let bans = self.bans().await.clone();
        let mut body = profiles::prose(SLOT_MISC, &prompt, 300, 0.6, &bans);
        body["stop"] = json!(["<turn|>", "<|turn>"]);
        let (text, cut) = self.gpu.run(queue::DIRECTOR, "recap", || llama::complete_full(&self.http, &self.engine.narrator, body.clone())).await?;
        if cut {
            return Ok(None);
        }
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

    /// Encode searches and indexed documents in EmbeddingGemma's matching input formats.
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
            let fate = if outcome.is_some() { self.fate(&chat)? } else { fate };
            let built = std::time::Instant::now();
            let requests = self.reply_requests(story, open, outcome.as_ref(), &query).await?;
            let build_ms = built.elapsed().as_millis();
            // Rerolls of the same turn get a little more heat so they don't land on the same lines.
            let rerolls = {
                let h = requests.iter().fold(0u64, |hash, part| hash.rotate_left(7) ^ crate::stable_hash(&part.prompt));
                let mut m = lock(&self.last_prompt);
                let e = m.entry(chat.clone()).or_insert((0, 0));
                if e.0 == h {
                    e.1 += 1
                } else {
                    *e = (h, 0)
                }
                e.1
            };
            // The narrator's sampler and banned words from Settings > Local, read each turn.
            let tuned = local::config();
            let temperature = tuned.temperature as f32 + 0.05 * rerolls.min(2) as f32;
            let budget = if open == Open::Epilogue { EPILOGUE_TOKENS } else { profiles::REPLY_TOKENS };
            let parts = requests.len() as u32;
            let first_person = compose::player_tells(story);
            // What the player actually saw, for the session log.
            let mut told = String::new();
            // Overused names and the player's banned words never reach the player (narration.rs).
            // Steering past one uses the local model's tokens, so it stands down while the online
            // API narrates (ai.rs).
            let local_writes = !(api::narrating() || self.engine.narrator.is_offline());
            let banned = if local_writes { stream_guard::banned_for(story) } else { Vec::new() };
            let words = if local_writes { tuned.banned_words.clone() } else { Vec::new() };
            // Phrases learned from the player's own rerolls and edits ride the same guard.
            let learned = if local_writes { phrases::for_story(story) } else { Vec::new() };
            for request in requests {
                let prompt = &request.prompt;
                let isolated = parts > 1 || request.speaker.is_some();
                let limit = if isolated { (budget / parts).clamp(80, 180) } else { budget };
                let mut first = profiles::narrator(SLOT_NARRATOR, prompt, limit, temperature, &bans, &tuned);
                if isolated {
                    // Not the story's own prompt: ai.rs keeps it out of the story's cache.
                    first["isolated"] = json!(true);
                }
                let seed = first["seed"].clone();
                let mut filter = sanitize::DashFilter::default();
                let mut private = sanitize::Redactions::default();
                // World results may be narrated, but they never authorize player
                // dialogue. A reroll can reuse the note without a new resolution.
                let current = prompt.rsplit_once("<|turn>user").map_or("", |(_, t)| t);
                let mut agency = story
                    .history
                    .last()
                    .filter(|m| {
                        open == Open::Reply
                            && m.role == "player"
                            && !m.afterword
                            && request.speaker.is_none()
                            && !outcome.as_ref().is_some_and(|o| o.directed)
                            && !current.contains("<decree>")
                    })
                    .map(|m| echo::Narration::new(&m.text, first_person, &story.player.name, current.contains("<outcome>")))
                    .unwrap_or_default();
                let mut heading = sanitize::HeadingFilter::default();
                let mut line = String::new();
                let mut send = |out: String| {
                    if !out.is_empty() {
                        // What was shown was a draft: the page clears it (narrator.ts).
                        if out == output::RESTARTED {
                            told.clear()
                        } else {
                            told.push_str(&out)
                        }
                        let _ = on_text.send(out);
                    }
                };
                if local_writes {
                    self.slot0.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                let end = stream_guard::guarded_stream(
                    &self.http,
                    &self.engine.narrator,
                    &first,
                    prompt,
                    limit,
                    &bans,
                    banned.clone(),
                    words.clone(),
                    learned.clone(),
                    &mut cancel,
                    |safe| {
                        if safe == output::RESTARTED {
                            line.clear();
                            agency.reset();
                            private = sanitize::Redactions::default();
                            heading = sanitize::HeadingFilter::default();
                            filter = sanitize::DashFilter::default();
                            if !isolated {
                                send(safe.to_string());
                            }
                        } else if isolated {
                            line.push_str(safe);
                        } else {
                            let visible = private.push(filter.push(safe), false);
                            send(heading.push(agency.push(visible, false), false));
                        }
                    },
                )
                .await?;
                if isolated {
                    // A cancelled receiver must not be polled by the next request.
                    if end.timings.is_none() {
                        break;
                    }
                    if line.trim().is_empty() || output::planning(&line) {
                        return Err("invalid narration".into());
                    }
                    let part = agency.push(request.dialogue(&line), true);
                    if part.trim().is_empty() {
                        continue;
                    }
                    let out = if told.is_empty() { part } else { format!("\n\n{part}") };
                    told.push_str(&out);
                    let _ = on_text.send(out);
                } else {
                    let visible = private.push(filter.finish(), true);
                    send(heading.push(agency.push(visible, true), true));
                    // Asked again already: a retelling still beats no reply at all.
                    if rerolls > 0 && told.trim().is_empty() {
                        told = agency.unshown();
                        if !told.is_empty() {
                            let _ = on_text.send(told.clone());
                        }
                    }
                }
                if let Some(t) = end.timings.as_ref().filter(|t| t["api"].as_bool() == Some(true)) {
                    eprintln!(
                        "[ai] narrator via API, build={build_ms}ms gen={} ({:.1} t/s)",
                        t["predicted_n"],
                        t["predicted_per_second"].as_f64().unwrap_or(0.0)
                    );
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
            if told.trim().is_empty()
                || output::planning(&told)
                || (open == Open::Reply
                    && output::copied(&told, story.history.iter().rev().filter(|m| m.role == "narrator").map(|m| m.text.as_str())))
            {
                return Err("invalid narration".into());
            }
            crate::logs::block(&format!("[chat] NARRATOR {what} (prompt built in {build_ms} ms, temperature {temperature:.2})"), &told);
            // Kept under the turn it answers, so once the story moves on, what the player rerolled
            // away or edited can be told from what they kept (narration.rs).
            if open == Open::Reply
                && let Some(before) = story.history.last()
            {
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
    /// The player wants this nudge to last across turns.
    keep: bool,
}

/// A nudge the player just wrote (the button beside the message box), read now so the play
/// screen knows whether to keep it, and so the turn finds it already read (npc.rs).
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
pub async fn ai_bring_story(
    ai: State<'_, AiState>,
    chat_id: String,
    new_chat_id: String,
    left: Option<compose::CardIn>,
    entered: compose::CardIn,
) -> Result<bool, String> {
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

/// ai_prewarm's work, callable without the app.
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
    // What the player kept and threw away so far, counted again (narration.rs). Milliseconds.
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
    // The player's sheet and the opening place, once the story is under way (the first turn
    // normally made them already). A card with no introduction opens on the player's first turn
    // the same way: built from the cards alone, its world could only be guessed.
    if world_on && let Err(e) = retry_busy_job(|| ai.setup(&story, queue::PREP)).await {
        eprintln!("[ai] story setup failed: {e}");
    }
    // A Scenario's sections come from its card alone, the same whichever introduction opens it,
    // so they're read before the first turn.
    if sys.world
        && sys.scenario
        && !compose::ooc_turn(&story)
        && let Err(e) = ai.compile_scenario(&story).await
    {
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
    if let Some(now) = ai.player_at(&chat).filter(|n| world_on && Some(*n) != before)
        && let Err(e) = ai.look_around(&chat, now)
    {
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
    // Someone joined or left: the next turn's prompt shows the past the other way (compose.rs),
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
        // First: the next turn is read here before anything else, with the player waiting.
        if sys.referee {
            warm.push((engine::SLOT_INTERPRETER, "interpreter warmup", compose::interpreter_prefix()));
        }
        if sys.tracker && story.history.last().is_some_and(|m| m.role == "narrator") {
            warm.push((engine::SLOT_TRACKER, "tracker warmup", compose::tracker_prefix(&story)));
        }
        let lanes = ai.reaction_lanes.swap(0, std::sync::atomic::Ordering::Relaxed);
        if sys.performer && lanes != 0 {
            let prefix = compose::performer_prefix(&story);
            for (i, slot) in engine::PERFORMERS.into_iter().enumerate() {
                if lanes & (1 << i) != 0 {
                    warm.push((slot, "performer warmup", prefix.clone()));
                }
            }
        }
        let a = ai.clone();
        let warming = chat.clone();
        tauri::async_runtime::spawn(async move {
            for (slot, label, prefix) in warm {
                let body = profiles::warm(slot, &prefix);
                if let Err(e) = a
                    .gpu
                    .run(queue::THREADS, label, || async {
                        if !a.is_current(&warming, seq) {
                            return Ok(());
                        }
                        llama::complete(&a.http, &a.engine.narrator, body.clone()).await.map(|_| ())
                    })
                    .await
                {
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
        if a.is_current(&story.chat_id, seq)
            && let Err(e) = a.index_codex(&story).await
        {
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
    let (Some(from), Some(to), Some(variant)) =
        (parts.next().and_then(|s| s.parse::<i64>().ok()), parts.next().and_then(|s| s.parse::<i64>().ok()), parts.next())
    else {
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

/// The Chronicle, after a change to it if one is given.
#[tauri::command]
pub async fn ai_journal(
    ai: State<'_, AiState>,
    chat_id: String,
    search: String,
    page: u32,
    who: Option<i64>,
    place: Option<i64>,
    change: Option<crate::world::journal::Change>,
) -> Result<serde_json::Value, String> {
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
                "actions": { "type": "array", "maxItems": 4, "items": scene.choice_schema() },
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
            let intent: Intent =
                serde_json::from_value(json!({ "actions": c["actions"].clone(), "travel": c["travel"].clone() })).unwrap_or_default();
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

/// Author: writes just the highlighted part of the newest narrator message again.
#[tauri::command]
pub async fn ai_author(ai: State<'_, AiState>, story: StoryIn, passage: PassageIn, instructions: String) -> Result<String, String> {
    let ai = ai.get()?;
    ai.engine.narrator.ready().await?;
    ai.wait_narrator_idle().await;
    let _turn = ai.gpu.hold(queue::TURN);
    let bans = ai.bans().await.clone();
    // What the engine settled for this turn (an outcome, who is where): the new words keep to it,
    // or the page would say one thing and the tracked world another.
    let facts = story.history.last().filter(|m| m.role == "player" && !m.afterword).map_or_else(String::new, |m| {
        story::note_text(m, lock(&ai.stories).get(&story.chat_id)).into_owned()
    });
    let prompt = compose::author_prompt(&story, &facts, &passage.before, &passage.selected, &passage.after, &instructions);
    // About a token per three characters: room for the same length and some more, not for a
    // sentence to grow into a paragraph.
    // Asked for shorter, it gets less room than the original took: "shorter" once came back
    // longer, the whole message growing from 1212 to 1426 characters (playtest 3). A nudge can ask
    // for something else to happen, and one short line has no room for that.
    let shorter = crate::npc::words::any(
        &instructions,
        &["shorter", "short", "brief", "briefer", "trim", "cut", "condense", "tighten", "concise", "fewer words", "less wordy", "shorten"],
    );
    let budget = if shorter { (passage.selected.len() / 4).clamp(8, 1400) as u32 } else { (passage.selected.len() / 3 + if instructions.trim().is_empty() { 40 } else { 200 }).min(1400) as u32 };
    // What the player wrote is already on the page above. Only a passage of whole sentences can be
    // read for it: a highlight from the middle of one is left as it's written.
    let whole = |s: &str| s.trim_end_matches([' ', '”', '"', '’', ')', '*']).ends_with(['.', '?', '!', '…']);
    let opens = passage.before.trim_end_matches([' ', '\t']);
    let player = story.history.last().filter(|m| {
        m.role == "player" && !m.afterword && whole(passage.selected.trim()) && (opens.is_empty() || opens.ends_with('\n') || whole(opens))
    });
    // Whoever tells the story writes it, so it sounds like the words around it. The local model does
    // it beside the narrator's slot, whose cache stays as it is.
    let mut body = profiles::prose(SLOT_NARRATOR, &prompt, budget, 0.8, &bans);
    body["isolated"] = json!(true);
    body["stop"] = json!(["<turn|>", "<|turn>", "</rewrite>", "<rewrite>"]);
    let (text, cut) = llama::complete_full(&ai.http, &ai.engine.narrator, body).await?;
    // Nothing left to use counts as no rewrite, and the page asks again.
    output::replacement(&passage.selected, &text, cut)
        .and_then(|text| output::between(&passage.before, &passage.selected, &passage.after, &text))
        .and_then(|text| match player {
            Some(m) => echo::rewritten(&m.text, compose::player_tells(&story), &story.player.name, &instructions, &passage.selected, text),
            None => Some(text),
        })
        .filter(|t| t.trim() != passage.selected.trim())
        .ok_or_else(|| "No complete rewrite was returned. The original passage is unchanged.".to_string())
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

/// A story went to the bin (storage.rs): its jobs stop and its files are let go of. They stay where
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
    let dir = crate::library::story_dir(&crate::paths::data(), &chat_id)?;
    for n in 0..132 {
        let d = dir.clone();
        let id = chat_id.clone();
        if tauri::async_runtime::spawn_blocking(move || crate::library::erase(&d, &id)).await.map_err(|e| e.to_string())?? {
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
    let saves = running.as_ref().map(|a| a.paths.saves_dir()).unwrap_or_else(|| crate::paths::data().join("Saves"));
    let dirs: Vec<std::path::PathBuf> = fs::read_dir(&saves)
        .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|d| d.join("world.db").is_file() && !crate::library::binned(d)).collect())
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
    let db =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = db.busy_timeout(Duration::from_millis(1000));
    let meta = |key: &str| db.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get::<_, String>(0)).ok();
    let place: String = db
        .query_row("SELECT l.name FROM entities e JOIN locations l ON l.id = e.location_id WHERE e.kind = 'player' ORDER BY e.id LIMIT 1", [], |r| {
            r.get(0)
        })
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
            backend: if p.is_online() {
                "online".into()
            } else {
                p.server_exe.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            },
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
/// on whose caches these are (ai.rs), and a backup's scratch files, which may be in use.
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

// region: Repetition detection, streaming and learned phrases

pub(crate) mod echo {
    //! Keeps the storyteller from telling the player's own turn back to them: their line spoken again,
    //! or the deed they just wrote told once more. Works sentence by sentence through a whole reply,
    //! after scenery, speaker headings and engine outcomes alike.
    //!
    //! What's taken out is gone from the story for good (the saved reply, the tracker and every later
    //! turn read what the player saw), so the rule is strict: a sentence only goes when *nothing in it
    //! is new*. Every word has to come from the player's own turn, or be one of the plain words for how
    //! a thing is done ("slowly", "your voice soft"). One word that's neither, and the sentence stays:
    //! "You turn to find a stranger in the doorway", "You open the chest to a stack of silver". When
    //! only part of a sentence is a retelling, the rest is kept: "You say it as she draws a knife"
    //! becomes "She draws a knife". A repeat that slips through costs a reroll. A lost event can't be
    //! brought back.
    use crate::npc::{speech, words};
    use regex::Regex;
    use std::collections::HashSet;
    use std::sync::LazyLock;

    /// The most of one sentence ever held back, in bytes.
    const MAX: usize = 3072;

    fn normal(text: &str) -> String {
        words::normalize(text).replace('\'', "")
    }

    fn list(words: &'static str) -> HashSet<&'static str> {
        words.split_whitespace().collect()
    }

    /// The same, by root, so every form of the word counts.
    fn roots(words: &'static str) -> HashSet<String> {
        words.split_whitespace().map(root).collect()
    }

    /// Words that carry no news by themselves.
    static PLAIN: LazyLock<HashSet<&str>> = LazyLock::new(|| {
        list(concat!(
            "a an the i me my mine myself you your yours yourself we us our ours she her hers herself he him his himself they them their theirs themselves it its itself this that these those ",
            "is are was were be been being am im youre has have had having do does did will would shall can and or so then than as while when if of to in on at by for from with without within into onto ",
            "over under up down out off forward mid across around about against along between through toward towards near beside behind beneath above below back away again still just very too also both each other another own ",
            "there here where which who whom what how all some any more most much little bit even only once one two"
        ))
    });

    /// How a thing is done. Only words that could never matter on their own: nothing here may name a
    /// thing, a place, a hurt, or anything someone else does.
    static MANNER: LazyLock<HashSet<String>> = LazyLock::new(|| {
        roots(concat!(
            "breath tone word line question sentence syllable silence air moment heartbeat beat instant pause while time way ",
            "touch grip hold grasp embrace warmth heat pressure weight texture curve motion movement gesture step pace stride effort ease care intent purpose practice attention focus presence closeness ",
            "smile grin nod sigh laugh chuckle look glance expression shrug ",
            "soft gentle warm firm steady slow careful quiet calm low deep slight small tender tight loose smooth easy quick swift sure certain perfect genuine simple deliberate practiced natural casual familiar delicate ",
            "secure heavy full entire whole long short brief single cool even close closer comfortable thoughtful sincere honest earnest fond affectionate confident solemn serious playful rare measured timed effortless mindful cautious ready light ",
            "relief amusement affection sincerity concern worry patience tenderness kindness curiosity admiration resolve determination conviction confidence comfort reassurance ",
            "let allow keep linger settle rest soften disturb stillness finish speak lean tilt turn"
        ))
    });

    /// What a deed is done with, or to. Plain when it's somebody's ("your hand", "the back of her
    /// neck"), and news when it isn't: "a hand", "the body", "a voice".
    static BODY: LazyLock<HashSet<String>> = LazyLock::new(|| {
        roots(
            "hand finger fingertip thumb palm knuckle wrist arm elbow shoulder chest lap knee foot feet boot sleeve eye gaze head face cheek jaw chin lip mouth throat neck temple forehead brow waist side body frame voice sound echo",
        )
    });

    /// How a line was said. Plain only around a line that's theirs.
    static VOICE: LazyLock<HashSet<String>> = LazyLock::new(|| {
        roots(concat!(
            "voice sound drop dip lower raise rise fall carry cut ring land hang feel thick rough hoarse dry weighted audible clear bright crisp husky shaky edge trace hint sentiment compliment awe wonder desire ",
            "emphasize dramatic flourish conversational bridge barely heavy answer statement remark comment quip joke tease humor warning promise"
        ))
    });

    /// What only the player's character does and only shows how they are. Never in the player's turn,
    /// it isn't a retelling, but it's part of one when it stands right next to it.
    static GESTURE: LazyLock<HashSet<String>> = LazyLock::new(|| {
        roots(
            "smile grin nod sigh laugh chuckle pause hesitate shrug blink blush tilt lean look glance gaze stare turn breathe exhale inhale swallow",
        )
    });

    /// Words that say how something went, or that the player learns something. A sentence with one of
    /// these is never a mere retelling.
    static HINGE: LazyLock<HashSet<&str>> = LazyLock::new(|| {
        list(concat!(
            "but however instead though although despite until till before after because unless except yet suddenly not never no nothing nobody none cannot cant couldnt wont wouldnt doesnt didnt isnt arent wasnt ",
            "hear hears heard see sees saw seen notice notices noticing noted note notes noting sense senses smell smells taste tastes feel feels felt spot spots glimpse find finds finding found discover discovers ",
            "realize realizes recognize recognizes remember remembers learn learns know knows understand understands watch watches watching read reads reading reveal reveals revealing"
        ))
    });

    static SPEAK: LazyLock<HashSet<String>> = LazyLock::new(|| {
        roots(concat!(
            "say ask reply tell answer speak whisper murmur mutter add shout call yell assure inform promise declare announce explain offer begin start continue remark respond insist plead repeat echo demand joke tease ",
            "breathe laugh cry warn command interject confess scream protest exclaim chuckle agree admit suggest interrupt snap wonder state voice manage deliver utter mention comment blurt greet finish purr growl hiss"
        ))
    });

    /// Deeds told in other words. Sharing a row is the same deed; a word in none is only itself.
    static ALIKE: LazyLock<Vec<HashSet<String>>> = LazyLock::new(|| {
        [
            "walk step go head move stride pace hurry rush run approach",
            "enter arrive",
            "set lower place put lay ease settle deposit",
            "hold carry cradle sweep lift scoop hoist raise gather",
            "catch grab grasp clasp clutch seize",
            "touch brush stroke caress trace pet pat fondle rub glide",
            "rest settle place press lay",
            "squeeze grip tighten",
            "wrap drape tuck",
            "wipe polish clean rub",
            "look glance gaze stare turn",
            "lean bend tilt",
            "smile grin smirk",
            "laugh chuckle",
            "tap rap knock",
            "hug embrace",
            "point gesture",
        ]
        .into_iter()
        .map(roots)
        .collect()
    });

    /// Deeds that change what's held, owned, open or hurt. That one was done is worth saying unless
    /// the player's turn already did exactly that and nothing was left to the dice.
    static WEIGHTY: LazyLock<HashSet<String>> = LazyLock::new(|| {
        roots(concat!(
            "take give hand pay buy sell steal drop throw open close shut unlock lock break attack strike shoot stab hit cut kill eat drink draw pick push pull swing ",
            "enter arrive reach return leave exit cross climb descend escape"
        ))
    });

    /// Someone or something else acting in the same sentence.
    static CLAUSE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?P<join>[,;]\s+(?:(?:and|then|so|while|as|when)\s+)?|\s+(?:and|while|as|when)\s+)",
            r"(?P<who>she|he|they|it|her|his|their|the|an?|\p{Lu}[\p{L}'’]+)\s"
        ))
        .unwrap()
    });

    /// The bare form of a word, near enough to compare two of them.
    fn root(word: &str) -> String {
        let w = match word {
            "said" => "say",
            "told" => "tell",
            "went" | "gone" => "go",
            "held" => "hold",
            "took" | "taken" => "take",
            "gave" | "given" => "give",
            "stood" => "stand",
            "sat" => "sit",
            "began" | "begun" => "begin",
            "caught" => "catch",
            "swept" => "sweep",
            "laid" => "lay",
            "leant" => "lean",
            "spoke" | "spoken" => "speak",
            "ran" => "run",
            "left" => "leave",
            "paid" => "pay",
            "kept" => "keep",
            "broke" | "broken" => "break",
            "drew" | "drawn" => "draw",
            "fell" | "fallen" => "fall",
            "came" => "come",
            "brought" => "bring",
            "made" => "make",
            w => w,
        };
        let mut r = w.to_string();
        if let Some(s) = w.strip_suffix("ies").filter(|s| s.len() > 1) {
            r = format!("{s}y");
        } else if let Some(s) = w.strip_suffix("ied").filter(|s| s.len() > 1) {
            r = format!("{s}y");
        } else if let Some(s) =
            w.strip_suffix("ing").or_else(|| w.strip_suffix("ed")).filter(|s| s.len() > 2 && s.contains(['a', 'e', 'i', 'o', 'u', 'y']))
        {
            r = s.into();
        } else if let Some(s) = w.strip_suffix('s').filter(|s| s.len() > 1 && !s.ends_with('s')) {
            r = s.into();
        }
        if r.len() > 3
            && let Some(s) = r.strip_suffix('e')
        {
            r = s.into();
        }
        let mut end = r.chars().rev();
        if r.len() > 3
            && let (Some(a), Some(b)) = (end.next(), end.next())
            && a == b
        {
            r.pop();
        }
        r
    }

    /// Whether a word only says how: "slowly". Not every word that ends like one does.
    fn adverb(w: &str) -> bool {
        w.len() > 3
            && w.ends_with("ly")
            && !matches!(
                w,
                "family"
                    | "ally"
                    | "belly"
                    | "bully"
                    | "jelly"
                    | "lily"
                    | "reply"
                    | "assembly"
                    | "deadly"
                    | "ghostly"
                    | "bodily"
                    | "sickly"
                    | "elderly"
                    | "suddenly"
            )
    }

    struct Word<'a> {
        low: String,
        root: String,
        at: usize,
        end: usize,
        /// What stands between this word and the next.
        gap: &'a str,
        capital: bool,
    }

    fn tokens(text: &str) -> Vec<Word<'_>> {
        let mut spans = Vec::new();
        let mut start = None;
        for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
            if c.is_alphanumeric() || (start.is_some() && matches!(c, '\'' | '’')) {
                start.get_or_insert(i);
            } else if let Some(s) = start.take() {
                spans.push((s, i));
            }
        }
        let mut out = Vec::with_capacity(spans.len());
        for (n, &(at, end)) in spans.iter().enumerate() {
            let low = text[at..end].to_lowercase().replace(['\'', '’'], "");
            let next = spans.get(n + 1).map_or(text.len(), |s| s.0);
            out.push(Word { root: root(&low), low, at, end, gap: &text[end..next], capital: text[at..end].starts_with(char::is_uppercase) });
        }
        out
    }

    /// Where the sentence that starts here ends, or None while more of it may come. A line of speech
    /// that closes on a full stop ends one too, unless its sentence goes on ("“Ready?” you ask.").
    fn sentence(text: &str, last: bool) -> Option<usize> {
        let stop = |c: char| matches!(c, '.' | '!' | '?' | '…');
        let mut quoted = false;
        let mut before = ' ';
        for (i, c) in text.char_indices() {
            let end = i + c.len_utf8();
            if c == '\n' {
                return Some(i);
            }
            let closes = quoted && matches!(c, '"' | '”');
            if closes || (!quoted && stop(c)) {
                let rest = &text[end..];
                let next = rest.trim_start_matches([' ', '\t']).chars().next();
                match next {
                    None => return last.then_some(end),
                    Some('\n') => return Some(end),
                    Some(n) if closes => {
                        if stop(before) && (n.is_uppercase() || matches!(n, '"' | '“')) {
                            return Some(end);
                        }
                    }
                    Some(_) => {
                        if rest.starts_with([' ', '\t']) {
                            return Some(end);
                        }
                    }
                }
            }
            if closes {
                quoted = false;
            } else if !quoted && matches!(c, '"' | '“') {
                quoted = true;
            }
            before = c;
        }
        last.then_some(text.len())
    }

    fn capital(s: &str) -> String {
        let mut chars = s.chars();
        chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
    }

    /// What to do with a sentence.
    #[derive(Debug, PartialEq)]
    enum Edit {
        Keep,
        /// Nothing but a gesture of the player's character: goes only with the retelling next to it.
        Gesture,
        /// The player's own turn again, less whatever in it was new.
        Retold(String),
    }

    /// Who a piece of narration is about.
    #[derive(Clone, Copy, PartialEq)]
    enum Who {
        Player,
        Other,
        Nobody,
    }

    #[derive(Default)]
    struct Turn {
        /// What the player's character goes by as the one acting ("you"; "kai reed", "kai"), and what's theirs.
        names: Vec<String>,
        own: Vec<String>,
        first: bool,
        /// Roots of everything in the turn, and of what the player's character did in it.
        known: HashSet<String>,
        deeds: HashSet<String>,
        /// Each line they spoke, and all of it in one run: a reply cuts it up as it likes.
        quotes: Vec<Vec<String>>,
        said: Vec<String>,
        /// The whole turn, for a line they gave in their own narration ("I tell her I'm sorry").
        whole: Vec<String>,
        asked: bool,
        him: bool,
        her: bool,
        outcome: bool,
    }

    impl Turn {
        fn new(text: &str, first: bool, player: &str, outcome: bool) -> Self {
            let mut names: Vec<String> = Vec::new();
            let mut own: Vec<String> = Vec::new();
            // Told in the third person they go by name, which joins these below.
            let (me, mine) = if first { ("i", "my") } else { ("you", "your") };
            names.push(me.into());
            own.push(mine.into());
            let name = normal(player).trim().to_owned();
            if !name.is_empty() {
                // The story calls them by their first name as readily as by all of it.
                let given = name.split_whitespace().next().unwrap_or("");
                let alone = given.len() > 1
                    && !PLAIN.contains(given)
                    && !matches!(
                        given,
                        "dr" | "mr"
                            | "mrs"
                            | "ms"
                            | "sir"
                            | "lady"
                            | "lord"
                            | "captain"
                            | "doctor"
                            | "agent"
                            | "sergeant"
                            | "old"
                            | "young"
                            | "saint"
                            | "st"
                    );
                for n in [Some(name.as_str()), alone.then_some(given)].into_iter().flatten() {
                    if !names.iter().any(|x| x == n) {
                        names.push(n.into());
                        own.push(format!("{n}s"));
                    }
                }
            }
            let spoken: Vec<String> = speech::spoken(text);
            let quotes: Vec<Vec<String>> = spoken.iter().map(|q| normal(q).split_whitespace().map(String::from).collect()).collect();
            let bare = speech::without(text);
            let all = tokens(text);
            let has = |list: &[&str]| all.iter().any(|w| list.contains(&w.low.as_str()));
            Self {
                first,
                known: all.iter().map(|w| w.root.clone()).chain(name.split_whitespace().map(root)).collect(),
                deeds: bare.split(['.', '!', '?', ';', '\n']).flat_map(deeds).collect(),
                whole: all.iter().map(|w| w.low.clone()).collect(),
                said: quotes.iter().flatten().cloned().collect(),
                asked: spoken.iter().any(|q| q.contains('?')),
                him: has(&["he", "him", "his"]),
                her: has(&["she", "her", "hers"]),
                quotes,
                names,
                own,
                outcome,
            }
        }

        /// Whether these are the player's own words again, whole or in part, give or take a mended one.
        fn spoke(&self, line: &str) -> bool {
            self.repeats(line, &self.said)
        }

        fn repeats(&self, line: &str, said: &[String]) -> bool {
            let line = normal(line);
            let line: Vec<&str> = line.split_whitespace().collect();
            let n = line.len();
            if n < 3 {
                // A word or two of a longer line is anybody's, unless the line opens or closes with them.
                return n > 0
                    && self.quotes.iter().any(|q| q.len() >= n && (q[..n].iter().eq(line.iter()) || q[q.len() - n..].iter().eq(line.iter())));
            }
            // The most words both have in the same order, anywhere in what was said, close together.
            let room = n + n / 3 + 1;
            (0..said.len()).any(|from| {
                let part = &said[from..said.len().min(from + room)];
                if part.first().map(String::as_str) != Some(line[0]) && part.first().map(String::as_str) != Some(line[1]) {
                    return false;
                }
                let mut row = vec![0usize; part.len() + 1];
                for w in &line {
                    let mut diagonal = 0;
                    for (j, s) in part.iter().enumerate() {
                        let above = row[j + 1];
                        row[j + 1] = if s == w { diagonal + 1 } else { above.max(row[j]) };
                        diagonal = above;
                    }
                }
                row[part.len()] * 4 >= n * 3
            })
        }

        /// The words after the player's name, and whether the name was only the owner of the subject
        /// ("your hand").
        fn subject(&self, w: &[Word]) -> Option<(usize, bool)> {
            let starts = |name: &str| {
                let n = name.split(' ').count();
                (w.len() > n && w.iter().zip(name.split(' ')).all(|(w, x)| w.low == x)).then_some(n)
            };
            self.names.iter().find_map(|n| starts(n).map(|n| (n, false))).or_else(|| self.own.iter().find_map(|n| starts(n).map(|n| (n, true))))
        }

        fn mine(&self, low: &str) -> bool {
            self.names.iter().any(|n| n == low) || self.own.iter().any(|n| n == low)
        }

        /// Whether the text says anything the player's turn didn't.
        /// `told`: the text is what stands around a line of theirs.
        fn news(&self, text: &str, told: bool) -> bool {
            let w = tokens(text);
            let clause = |i: usize| i == 0 || w[i - 1].gap.contains(',');
            // The last word before the next comma.
            let stop = |i: usize| (i..w.len()).find(|&j| w[j].gap.contains(',')).unwrap_or(w.len() - 1);
            let someone = |a: usize, b: usize| {
                w[a..=b].iter().any(|x| {
                    matches!(x.low.as_str(), "she" | "he" | "they" | "who") || HINGE.contains(x.low.as_str()) || (x.capital && !self.mine(&x.low))
                })
            };
            if text.contains([':', '—', '[', ']']) {
                return true;
            }
            if self.her && !self.him && w.iter().any(|x| matches!(x.low.as_str(), "he" | "him" | "his"))
                || self.him && !self.her && w.iter().any(|x| matches!(x.low.as_str(), "she" | "her" | "hers"))
            {
                return true;
            }
            let mut i = 0;
            while i < w.len() {
                let x = &w[i];
                let next = w.get(i + 1).map_or("", |n| n.low.as_str());
                // "careful so as not to wake her"
                if x.low == "so" && next == "as" && w.get(i + 2).is_some_and(|n| n.low == "not") {
                    i += 3;
                    continue;
                }
                // "murmur", "your voice low", when it's a line of theirs that's being given.
                if told && (SPEAK.contains(&x.root) || VOICE.contains(&x.root)) {
                    i += 1;
                    continue;
                }
                if HINGE.contains(x.low.as_str()) {
                    return true;
                }
                // "like a prize": a picture, not a thing.
                if x.low == "like" && matches!(next, "a" | "an") && !someone(i, stop(i)) {
                    i = stop(i) + 1;
                    continue;
                }
                // ", a casual, proprietary gesture": what the deed amounted to.
                if clause(i) && i > 0 && matches!(x.low.as_str(), "a" | "an") {
                    let head = (i + 1..w.len().min(i + 6))
                        .find(|&j| matches!(w[j].low.as_str(), "gesture" | "move" | "motion" | "movement" | "touch" | "bridge"));
                    if let Some(head) = head
                        && !someone(i, head)
                        && !w[i + 1..head].iter().any(|x| PLAIN.contains(x.low.as_str()))
                    {
                        i = head + 1;
                        continue;
                    }
                }
                // "knuckles cold": the player's own, after "your" or a comma. Hers would be a clue.
                if x.low == "cold"
                    && i > 0
                    && BODY.contains(&w[i - 1].root)
                    && w[i - 1].gap == " "
                    && (i == 1 || w[i - 2].gap.contains(',') || self.own.contains(&w[i - 2].low))
                {
                    i += 1;
                    continue;
                }
                // "You open the door to a laugh", "a hand", "the body": not somebody's, so it's something.
                let first = |from: usize| {
                    let end = stop(from);
                    !(from..=end.min(from + 3)).any(|j| self.known.contains(&w[j].root) && !PLAIN.contains(w[j].low.as_str()))
                };
                if matches!(x.low.as_str(), "a" | "an")
                    && i > 0
                    && i + 1 < w.len()
                    && matches!(
                        w[i - 1].low.as_str(),
                        "to" | "at" | "on" | "onto" | "from" | "by" | "over" | "behind" | "under" | "beside" | "near" | "and"
                    )
                    && first(i + 1)
                {
                    return true;
                }
                if BODY.contains(&x.root) && !self.known.contains(&x.root) {
                    let whose = w[..i].iter().rev().take(4).find(|p| {
                        matches!(p.low.as_str(), "a" | "an" | "the")
                            || matches!(p.low.as_str(), "your" | "my" | "her" | "his" | "their" | "its" | "our")
                            || self.own.contains(&p.low)
                    });
                    // ", knuckles cold": a body named right after a comma is still the player's.
                    let plain = whose.is_some_and(|p| !matches!(p.low.as_str(), "a" | "an" | "the"))
                        || i > 0
                            && clause(i)
                            && matches!(x.root.as_str(), "knuckl" | "finger" | "ey" | "eye" | "head" | "arm" | "shoulder" | "lip" | "voic");
                    if !plain && next != "of" {
                        return true;
                    }
                    i += 1;
                    continue;
                }
                let old = PLAIN.contains(x.low.as_str())
                    || adverb(&x.low)
                    || self.mine(&x.low)
                    || self.known.contains(&x.root)
                    || MANNER.contains(&x.root)
                    || self.did(&x.root);
                if !old {
                    return true;
                }
                i += 1;
            }
            false
        }

        /// Whether the player's character did this in their turn, in these words or near ones.
        fn did(&self, verb: &str) -> bool {
            self.deeds.contains(verb) || ALIKE.iter().any(|row| row.contains(verb) && row.iter().any(|v| self.deeds.contains(v)))
        }

        /// The deed in a clause that has the player's character for its subject.
        fn deed(&self, w: &[Word], from: usize, body: bool) -> Option<Edit> {
            let rest = &w[from..];
            let mut at = rest.iter().position(|x| !adverb(&x.low) && !matches!(x.low.as_str(), "then" | "just" | "still" | "both" | "own"))?;
            if body {
                // "your free hand settles": the first word past the body that isn't about it.
                let part = rest.iter().position(|x| {
                    matches!(
                        x.root.as_str(),
                        "hand"
                            | "finger"
                            | "thumb"
                            | "palm"
                            | "knuckl"
                            | "arm"
                            | "sleev"
                            | "boot"
                            | "foot"
                            | "feet"
                            | "ey"
                            | "gaz"
                            | "head"
                            | "lip"
                            | "eye"
                            | "gaze"
                    )
                })?;
                if part > at + 1 {
                    return None;
                }
                at = part + 1 + rest[part + 1..].iter().position(|x| !adverb(&x.low))?;
            }
            let mut verb = &rest.get(at)?.root;
            // "you begin to walk", "you continue stroking"
            if matches!(verb.as_str(), "begin" | "start" | "continu" | "keep")
                && let Some(next) = rest[at + 1..].iter().find(|x| x.low != "to" && !adverb(&x.low))
            {
                verb = &next.root;
            }
            if WEIGHTY.contains(verb) {
                return (self.deeds.contains(verb) && !self.outcome).then(|| Edit::Retold(String::new()));
            }
            if self.did(verb) {
                return Some(Edit::Retold(String::new()));
            }
            (!body && GESTURE.contains(verb)).then_some(Edit::Gesture)
        }

        /// Splits off the first clause where someone or something else acts, when it can stand alone.
        fn split<'a>(&self, text: &'a str) -> Option<(&'a str, &'a str)> {
            for c in CLAUSE.captures_iter(text) {
                let (join, who) = (c.name("join")?, c.name("who")?);
                let tail = text[who.start()..].trim();
                let head = text[..join.start()].trim();
                let link = join.as_str().trim_matches([',', ';', ' ']);
                let w = tokens(tail);
                if self.subject(&w).is_some()
                    || head
                        .rsplit(' ')
                        .next()
                        .is_some_and(|x| matches!(x, "well" | "soon" | "long" | "far" | "much" | "such" | "same" | "so" | "just"))
                {
                    continue;
                }
                let acts = match who.as_str() {
                    // Nothing is left to say what "it" was.
                    "it" | "It" => false,
                    "she" | "he" | "they" => w.len() > 1 && !matches!(w[1].low.as_str(), "and" | "or"),
                    name => {
                        // A name, or "the lamp on the wall": the verb has to show itself.
                        let from = if name.starts_with(char::is_uppercase) { 1 } else { 2 };
                        let shown = w.iter().enumerate().take(9).skip(from).any(|(i, x)| {
                        let after = w.get(i + 1).map_or("", |n| n.low.as_str());
                        matches!(x.low.as_str(), "is" | "are" | "was" | "were" | "has" | "had")
                            || (x.low.ends_with('s') && !x.low.ends_with("ss") || x.low.ends_with("ed"))
                                && !tail[x.at..x.end].contains(['\'', '’'])
                                && !PLAIN.contains(x.low.as_str())
                                && x.gap == " "
                                && (from == 1 && i == 1 || matches!(name, "a" | "an") && after != "of" && after != "and" || !matches!(after, "" | "of" | "and" | "or" | "by" | "with" | "in" | "at" | "on" | "from" | "that" | "which" | "who"))
                            // "as the door opens." at the very end, after a word that needs a verb.
                            || i + 1 == w.len() && matches!(link, "as" | "while" | "when") && (x.low.ends_with('s') || x.low.ends_with("ed"))
                    });
                        // "the sword and the two guards" joins things, not deeds.
                        shown && (join.as_str().contains([',', ';']) && !link.is_empty() || matches!(link, "as" | "while" | "when"))
                    }
                };
                if acts {
                    return Some((head, tail));
                }
            }
            None
        }

        /// A stretch of narration that retells the player, less what's new in it. None: it's news.
        fn less(&self, text: &str, told: bool) -> Option<String> {
            if !self.news(text, told) {
                return Some(String::new());
            }
            let (head, tail) = self.split(text)?;
            (!self.news(head, told)).then(|| capital(tail))
        }

        /// Whose line a quotation is, by the words that come before it or after it.
        fn speaker(&self, before: &str, after: &str) -> Who {
            let other = |w: &[Word], i: usize| {
                matches!(w[i].low.as_str(), "she" | "he" | "they")
                    || w[i].capital && i + 1 < w.len() && w[i].gap == " " && !PLAIN.contains(w[i].low.as_str()) && {
                        let next = &w[i + 1].low;
                        next.ends_with('s') || next.ends_with("ed") || adverb(next) || next == "said" || next == "told"
                    }
            };
            let a = tokens(after);
            if let Some((_, body)) = self.subject(&a) {
                return if !body || a.get(1).is_some_and(|w| matches!(w.low.as_str(), "voice" | "words" | "question")) {
                    Who::Player
                } else {
                    Who::Nobody
                };
            }
            if !a.is_empty() && (other(&a, 0) || SPEAK.contains(&a[0].root)) {
                return Who::Other;
            }
            let b = tokens(before);
            // "Kai's voice echoes as he calls"
            if let Some((n, true)) = self.subject(&b)
                && matches!(b[n].low.as_str(), "voice" | "words" | "question")
            {
                return Who::Player;
            }
            for i in (0..b.len()).rev() {
                if let Some((_, body)) = self.subject(&b[i..]) {
                    let says = b[i..].iter().any(|w| SPEAK.contains(&w.root) || matches!(w.low.as_str(), "voice" | "words" | "question"));
                    // "your hand" on the way back to who's acting.
                    if body && !says {
                        continue;
                    }
                    return if says { Who::Player } else { Who::Nobody };
                }
                if other(&b, i) {
                    return Who::Other;
                }
            }
            Who::Nobody
        }

        /// Whether most of what's quoted here is the player's.
        fn theirs(&self, quotes: &[String]) -> bool {
            let count = |q: &String| normal(q).split_whitespace().count();
            let all: usize = quotes.iter().map(count).sum();
            let own: usize = quotes.iter().filter(|q| self.spoke(q)).map(count).sum();
            all > 0 && (own * 4 >= all * 3 || self.spoke(&quotes.join(" ")))
        }

        /// A sentence with speech in it.
        fn line(&self, text: &str, quotes: &[String], context: &Context) -> Edit {
            let pieces = speech::pieces(text);
            let outside: String = pieces.iter().filter(|p| !p.0).map(|p| p.1).collect::<Vec<_>>().join(" ");
            if !outside.contains(char::is_alphanumeric) {
                return self.bare(quotes, context);
            }
            let whole = quotes.join(" ");
            if !self.theirs(quotes) && !(normal(&whole).split_whitespace().count() >= 5 && self.repeats(&whole, &self.whole)) {
                return Edit::Keep;
            }
            let first = pieces.iter().position(|p| p.0).unwrap_or(0);
            let before = if first == 0 { "" } else { pieces[0].1 };
            let after = pieces.get(first + 1).map_or("", |p| p.1);
            let w = tokens(before);
            // "As you ask, “...,” she looks up": what follows is the rest of the sentence, not whose line it was.
            let framed = w.len() > 1 && matches!(w[0].low.as_str(), "as" | "when" | "while" | "after") && self.subject(&w[1..]).is_some();
            if self.speaker(before, if framed { "" } else { after }) != Who::Player {
                return Edit::Keep;
            }
            if before.is_empty() {
                // “Is anyone there?” you call, and a lantern flares on the stairs.
                let told = outside.split_whitespace().collect::<Vec<_>>().join(" ").replace(" ,", ",").replace(",,", ",");
                let told = told.trim_start_matches([',', ' ']);
                if let Some(rest) = self.less(told, true) {
                    return Edit::Retold(rest);
                }
                // "you say, and you step over the body"
                static THEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i),\s+(?:and|then|and then)\s+").unwrap());
                for m in THEN.find_iter(told) {
                    let tail = told[m.end()..].trim();
                    if self.subject(&tokens(tail)).is_some() && !self.news(&told[..m.start()], true) {
                        return Edit::Retold(match self.filter(tail, context) {
                            Edit::Retold(rest) => rest,
                            _ => capital(tail),
                        });
                    }
                }
                // Something in how it was said is new: only the words themselves go.
                return if self.subject(&tokens(told)).is_some_and(|s| !s.1) { Edit::Retold(capital(&told.replace(" .", "."))) } else { Edit::Keep };
            }
            let last = pieces.iter().rposition(|p| p.0).unwrap_or(0);
            let rest = pieces.get(last + 1).map_or("", |p| p.1).trim().trim_start_matches([',', ' ']);
            if framed && tokens(rest).len() > 2 {
                // “When you ask, “Who's there?” the lamp goes out.”
                return if self.news(before, true) { Edit::Keep } else { Edit::Retold(capital(rest)) };
            }
            let joined = format!("{} {rest}", before.trim_end_matches([',', ' ', ':']));
            if let Some(rest) = self.less(joined.trim(), true) {
                return Edit::Retold(rest);
            }
            // "You step over the body and ask, “Who did this?”": the step is new, the words aren't.
            static ASKED: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"(?i)(?:,\s+(?:and\s+)?|\s+and\s+|,?\s+as\s+(?:you|i|he|she|they|\p{Lu}\p{L}+)\s+)(?:then\s+)?(?:\w+ly\s+)?(?P<verb>\p{L}+)(?:\s+\w+ly)?\s*[,:]?\s*$").unwrap()
            });
            if tokens(rest).is_empty()
                && let Some(c) = ASKED.captures(before)
                && SPEAK.contains(&root(&c["verb"].to_lowercase()))
            {
                return Edit::Retold(format!("{}.", before[..c.get(0).unwrap().start()].trim_end()));
            }
            Edit::Keep
        }

        /// A line with nobody's name to it.
        fn bare(&self, quotes: &[String], context: &Context) -> Edit {
            let retold = Edit::Retold(String::new());
            if context.player_part {
                return retold;
            }
            if context.tagged || context.repeated || !quotes.iter().all(|q| self.spoke(q)) {
                return Edit::Keep;
            }
            // "“Psycho stuff?” Mira laughs.": what the player stated, asked back at them.
            if !self.asked && quotes.iter().any(|q| q.trim_end().ends_with('?')) {
                return Edit::Keep;
            }
            let count: usize = quotes.iter().map(|q| normal(q).split_whitespace().count()).sum();
            let sure = if context.other {
                6
            } else if context.recent {
                1
            } else {
                3
            };
            if count >= sure || context.sounded { retold } else { Edit::Keep }
        }

        fn filter(&self, text: &str, context: &Context) -> Edit {
            let quotes = speech::spoken(text);
            if !quotes.is_empty() {
                return self.line(text, &quotes, context);
            }
            if text.contains(['"', '“', '«']) || context.tagged && self.first {
                return Edit::Keep;
            }
            let w = tokens(text);
            if w.is_empty() {
                return Edit::Keep;
            }
            // What's left of a retelling: "It's a rare sound." "The question hangs in the air."
            let lead = (w[0].low.as_str(), w.get(1).map_or("", |x| x.low.as_str()));
            if matches!(lead, ("its", "a" | "an") | ("the", "sound" | "words" | "word" | "question" | "movement" | "motion" | "gesture" | "contact"))
            {
                let sound = w.last().filter(|x| lead.0 == "its" && x.low == "sound").map_or(text.len(), |x| x.at);
                return if self.news(&text[..sound], false) { Edit::Keep } else { Edit::Gesture };
            }
            // "A quiet laugh escapes you."
            if matches!(lead.0, "a" | "an") {
                let slips = w.iter().position(|x| matches!(x.low.as_str(), "escapes" | "leaves" | "slips" | "crosses"));
                return match slips {
                    Some(i)
                        if w[i + 1..].iter().any(|x| self.mine(&x.low))
                            && !self.news(&text[..w[i].at], false)
                            && !self.news(&text[w[i].end..], false) =>
                    {
                        Edit::Gesture
                    }
                    _ => Edit::Keep,
                };
            }
            if let Some((from, body)) = self.subject(&w) {
                // "“Who's there?” Kai calls.": the line went, and so does whose it was.
                if context.unnamed && !body && w[from..].iter().find(|x| !adverb(&x.low)).is_some_and(|x| SPEAK.contains(&x.root)) {
                    return self.less(text, true).map_or(Edit::Keep, Edit::Retold);
                }
                return self.told(text, &w, from, body);
            }
            // "Then you nod." "And you hold her."
            if matches!(lead.0, "then" | "and" | "still") || adverb(lead.0) {
                return match self.subject(&w[1..]) {
                    Some((from, body)) => self.told(text, &w[1..], from, body),
                    None => Edit::Keep,
                };
            }
            let skip = match lead {
                ("as" | "when" | "while", _) => 1,
                ("the", "moment") => 2,
                _ => 0,
            };
            // "With a nod, you ...", "Smiling, you ..."
            let intro = matches!(lead.0, "with" | "without") || lead.0.ends_with("ing");
            let framed = skip > 0 && self.subject(&w[skip..]).is_some();
            if !framed && !intro {
                return Edit::Keep;
            }
            // Where the main clause begins: the first comma after which somebody acts.
            for (i, _) in text.match_indices(',') {
                let main = text[i + 1..].trim_start();
                let m = tokens(main);
                if m.is_empty() {
                    break;
                }
                let player = self.subject(&m).filter(|s| framed || !s.1).is_some();
                let acts = player || framed && self.split(&format!("thus, as {main}")).is_some_and(|(_, t)| t.len() == main.trim_end().len());
                if !acts {
                    continue;
                }
                let head = &text[..i];
                let manner = intro
                    && w.len() > 3
                    && w[1].low != "the"
                    && w[2..w.len().min(5)]
                        .iter()
                        .any(|x| matches!(x.low.as_str(), "ease" | "care" | "smile" | "nod" | "sigh" | "tenderness" | "grace" | "patience"))
                    && !w.iter().take_while(|x| x.at < i).any(|x| HINGE.contains(x.low.as_str()) || matches!(x.low.as_str(), "she" | "he" | "they"));
                let (from, _) = self.subject(&w[skip..]).unwrap_or_default();
                let spoke = framed && w.get(skip + from).is_some_and(|x| SPEAK.contains(&x.root) || x.low == "voice") && !self.said.is_empty();
                if self.news(head, spoke) && !manner {
                    return Edit::Keep;
                }
                if framed && !player {
                    let (from, body) = self.subject(&w[skip..]).unwrap_or_default();
                    return if spoke || matches!(self.deed(&w[skip..], from, body), Some(Edit::Retold(_))) {
                        Edit::Retold(capital(main))
                    } else {
                        Edit::Keep
                    };
                }
                return match self.filter(main, context) {
                    Edit::Keep if framed => {
                        let (from, body) = self.subject(&w[skip..]).unwrap_or_default();
                        if matches!(self.deed(&w[skip..], from, body), Some(Edit::Retold(_))) { Edit::Retold(capital(main)) } else { Edit::Keep }
                    }
                    edit => edit,
                };
            }
            Edit::Keep
        }

        /// A sentence whose subject is the player's character.
        fn told(&self, text: &str, w: &[Word], from: usize, body: bool) -> Edit {
            match self.deed(w, from, body) {
                Some(Edit::Retold(_)) => self.less(text, false).map_or(Edit::Keep, Edit::Retold),
                Some(Edit::Gesture) if !self.news(text, false) => Edit::Gesture,
                _ => Edit::Keep,
            }
        }

        /// Whether a sentence that opens like this can turn out to be one of those. Anything else is
        /// shown as it's written.
        fn candidate(&self, text: &str) -> bool {
            if text.starts_with(['"', '“', '«', '[']) {
                return true;
            }
            let Some((first, rest)) = text.split_once(char::is_whitespace) else { return true };
            let first = normal(first.trim_matches(['*', '_']));
            let first = first.trim();
            if first == "the" {
                let Some((second, _)) = rest.trim_start().split_once(char::is_whitespace) else { return true };
                return matches!(second, "moment" | "sound" | "words" | "word" | "question" | "movement" | "motion" | "gesture" | "contact");
            }
            matches!(first, "as" | "when" | "while" | "then" | "and" | "still" | "with" | "without" | "a" | "an" | "its")
                || first.ends_with("ly")
                || first.ends_with("ing")
                || self.names.iter().chain(&self.own).any(|n| n.split(' ').next() == Some(first))
        }
    }

    /// What the player's character did in one sentence of their turn, as roots. Someone else's deeds
    /// ("I watch Mira open it"), what they only try, plan or won't do, and speech are left out: the
    /// reply saying how those went is news.
    fn deeds(sentence: &str) -> Vec<String> {
        let w = tokens(sentence);
        let mut out = Vec::new();
        // Whoever the clause is about: the player, unless somebody else is named.
        let mut theirs = true;
        for (i, x) in w.iter().enumerate() {
            let low = x.low.as_str();
            if matches!(
                low,
                "try"
                    | "tries"
                    | "trying"
                    | "tried"
                    | "attempt"
                    | "attempting"
                    | "want"
                    | "wanting"
                    | "hope"
                    | "hoping"
                    | "if"
                    | "would"
                    | "could"
                    | "might"
                    | "should"
                    | "will"
                    | "ill"
                    | "gonna"
                    | "plan"
                    | "planning"
                    | "not"
                    | "never"
                    | "dont"
                    | "didnt"
                    | "cant"
                    | "cannot"
                    | "wont"
                    | "without"
                    | "refuse"
                    | "almost"
                    | "nearly"
                    | "about"
            ) {
                // "holding her about the waist" is still holding her: only what follows is in doubt.
                if low != "about" || w.get(i + 1).is_some_and(|n| n.low == "to") {
                    break;
                }
            }
            match low {
                "i" | "we" | "im" | "ive" => {
                    theirs = true;
                    continue;
                }
                "she" | "he" | "they" | "it" | "you" | "who" | "which" => {
                    theirs = false;
                    continue;
                }
                _ => {}
            }
            // "my hand on the gate"
            if theirs
                && BODY.contains(&x.root)
                && i > 0
                && w[i - 1].low == "my"
                && w.get(i + 1).is_some_and(|n| matches!(n.low.as_str(), "on" | "at" | "in" | "against" | "over" | "around"))
            {
                out.push("rest".into());
            }
            if PLAIN.contains(low) || adverb(low) {
                continue;
            }
            // The word before it that isn't about how.
            let before = w[..i].iter().rev().find(|x| {
                !adverb(&x.low)
                    && !matches!(x.low.as_str(), "then" | "just" | "both" | "now" | "finally" | "keep" | "keeps" | "start" | "begin" | "go")
            });
            let does = match before {
                None => true,
                Some(b) if b.gap.contains([',', ':']) => theirs,
                Some(b) => match b.low.as_str() {
                    "i" | "we" | "im" => true,
                    "and" | "then" | "as" | "while" | "to" | "am" | "are" => theirs,
                    // "my hand rests", "my other hand goes"
                    _ if low.ends_with("ing") => theirs,
                    _ => BODY.contains(&b.root) && w[..i].iter().rev().take(4).any(|x| x.low == "my"),
                },
            };
            if does {
                out.push(x.root.clone());
            }
        }
        out
    }

    /// Whether the player's instructions for a rewrite ask for their own turn not to be told again:
    /// "Do not repeat my dialogue", "stop speaking for me".
    pub(in crate::narration) fn unwanted(instructions: &str) -> bool {
        static AGAIN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
            r"(?i)\b(?:(?:do(?:n['’]?t| not)|stop|without|never|no|quit|avoid|not|remove|less|cut(?: out)?)\s+(?:\p{L}+\s+){0,3}?(?:repeat\w*|re-?tell\w*|echo\w*|re-?stat\w*|recap\w*|parrot\w*)",
            r"|(?:do(?:n['’]?t| not)|stop|without|never|quit|avoid|not|remove|cut(?: out)?|leave out|take out|delete)\s+(?:\p{L}+\s+){0,3}?(?:my|user['’]?s?)\s+(?:\p{L}+\s+)?(?:own\s+)?(?:dialogue|dialog|words|lines?|speech|actions?|turn|message)",
            r"|(?:do(?:n['’]?t| not)|stop|without|never|quit|avoid|not)\s+(?:\p{L}+\s+){0,2}?(?:speak\w*|talk\w*|act\w*|writ\w+|decid\w+|control\w*|play\w*)\s+(?:for|as)\s+(?:me|my|user))\b"
        ))
        .unwrap()
        });
        AGAIN.is_match(&instructions.replace(['{', '}'], ""))
    }

    /// A rewritten passage without the player's own turn told again, or None when that was all it
    /// was. A passage that already had it, rewritten with no word against it, is the player's to keep.
    pub(in crate::narration) fn rewritten(
        player: &str,
        first: bool,
        name: &str,
        instructions: &str,
        original: &str,
        text: String,
    ) -> Option<String> {
        let asked = unwanted(instructions);
        let less = |s: &str| Narration::new(player, first, name, !asked).push(s.into(), true);
        if !asked && less(original).trim() != original.trim() {
            return Some(text);
        }
        let out = less(&text).trim().to_string();
        (!out.is_empty()).then_some(out)
    }

    /// What stands around a sentence.
    #[derive(Default)]
    struct Context {
        /// Under somebody else's name.
        tagged: bool,
        /// Under the player's.
        player_part: bool,
        /// The last thing in the reply was a retelling.
        recent: bool,
        /// And it was a line with nobody's name to it.
        unnamed: bool,
        /// Somebody else has just done something in this paragraph, so an unnamed line is likely theirs.
        other: bool,
        /// What follows says who repeats the line, or that it was the player's.
        repeated: bool,
        sounded: bool,
    }

    #[derive(Default)]
    pub(in crate::narration) struct Narration {
        turn: Option<Turn>,
        held: String,
        emitted: usize,
        gap: String,
        /// Gestures waiting to see whether a retelling follows, each with the space before it.
        waiting: String,
        /// Everything written while nothing has been shown yet.
        raw: String,
        recent: bool,
        unnamed: bool,
        shown: bool,
        tagged: bool,
        player_part: bool,
        other: bool,
        newlines: usize,
    }

    impl Narration {
        pub fn new(text: &str, first: bool, player: &str, outcome: bool) -> Self {
            if speech::is_ooc(text) {
                return Self::default();
            }
            Self { turn: Some(Turn::new(text, first, player, outcome)), ..Self::default() }
        }

        pub fn reset(&mut self) {
            *self = Self { turn: self.turn.take(), ..Self::default() }
        }

        /// The reply as it was written, when nothing in it was more than a retelling.
        pub fn unshown(&mut self) -> String {
            if self.shown { String::new() } else { std::mem::take(&mut self.raw) }
        }

        pub fn push(&mut self, chunk: String, last: bool) -> String {
            let Some(turn) = &self.turn else { return chunk };
            self.held.push_str(&chunk);
            if !self.shown {
                self.raw.push_str(&chunk);
            }
            let mut out = String::new();
            loop {
                if self.emitted == 0 {
                    let gap = self.held.len() - self.held.trim_start().len();
                    if gap != 0 {
                        let ws = &self.held[..gap];
                        self.newlines += ws.matches('\n').count();
                        if self.newlines > 0 {
                            self.other = false;
                        }
                        if self.newlines >= 2 {
                            self.player_part = false;
                        }
                        if (self.shown || !self.waiting.is_empty()) && (self.gap.is_empty() || ws.contains('\n') && !self.gap.contains("\n\n")) {
                            if ws.contains('\n') && !self.gap.contains('\n') {
                                self.gap.clear()
                            }
                            self.gap.push_str(ws);
                            if self.gap.matches('\n').count() >= 2 {
                                self.gap = "\n\n".into()
                            }
                        }
                        self.held.drain(..gap);
                    }
                }
                if self.held.is_empty() {
                    break;
                }
                self.newlines = 0;
                let end = sentence(&self.held, last);
                // A space after a closing quote can still be followed by a
                // speech tag. Do not commit the separator before its boundary.
                let len = end.unwrap_or_else(|| self.held.trim_end().len());
                let s = &self.held[..len];
                let candidate = self.emitted == 0 && (self.player_part || turn.candidate(s));
                if end.is_none() && candidate && len < MAX {
                    break;
                }
                let mut edit = Edit::Keep;
                if candidate && len < MAX {
                    let mut context = Context {
                        tagged: self.tagged,
                        player_part: self.player_part,
                        recent: self.recent,
                        unnamed: self.unnamed,
                        other: self.other,
                        ..Context::default()
                    };
                    let mut body = s;
                    let mut heading = false;
                    if let Some((label, suffix)) = s.strip_prefix('[').and_then(|s| s.split_once(']')) {
                        let who = normal(label);
                        let you = suffix.trim_start().strip_prefix("(You)");
                        let named = matches!(who.trim(), "you" | "player") || turn.names.iter().any(|n| n == who.trim());
                        self.player_part = named || you.is_some();
                        self.tagged = !self.player_part && !matches!(who.trim(), "scene" | "narrator");
                        self.other = false;
                        context.player_part = self.player_part;
                        heading = true;
                        body = you.unwrap_or(suffix).trim();
                    }
                    if heading {
                        // The player's name goes. What stands beside it is read like the rest of their part.
                        if self.player_part {
                            edit = match turn.filter(body, &context) {
                                Edit::Keep if !body.is_empty() => Edit::Retold(body.into()),
                                Edit::Retold(rest) => Edit::Retold(rest),
                                _ => Edit::Retold(String::new()),
                            };
                        }
                    } else {
                        // An unnamed line can be somebody asking it back. Wait for what comes after it.
                        if s.starts_with(['"', '“'])
                            && speech::pieces(s).iter().all(|p| p.0 || p.1.trim().is_empty())
                            && speech::spoken(s).iter().any(|q| turn.spoke(q))
                        {
                            let following = self.held[len..].trim_start_matches([' ', '\t']);
                            if !last && !following.contains('\n') && sentence(following, last).is_none() && following.len() < MAX {
                                break;
                            }
                            let next = following.split('\n').next().unwrap_or("");
                            let next = &next[..sentence(next, true).unwrap_or(next.len())];
                            let w = tokens(next);
                            let about = turn.subject(&w).is_some();
                            context.repeated = !about
                                && !next.starts_with(['"', '“', '['])
                                && w.iter().take(6).any(|x| SPEAK.contains(&x.root))
                                && !matches!(w.first().map(|x| x.low.as_str()), Some("the" | "your"));
                            context.sounded = about && w.iter().take(4).any(|x| SPEAK.contains(&x.root))
                                || matches!(w.first().map(|x| x.low.as_str()), Some("the"))
                                    && matches!(w.get(1).map(|x| x.low.as_str()), Some("sound" | "words" | "word"))
                                    && w.iter().any(|x| turn.mine(&x.low));
                        }
                        edit = turn.filter(s, &context);
                        if self.player_part && edit == Edit::Gesture {
                            edit = Edit::Retold(String::new());
                        }
                    }
                }
                if end.is_some() || edit != Edit::Keep {
                    // Whether the paragraph is now somebody else's.
                    let w = tokens(&self.held[..len]);
                    self.other = match w.first() {
                        Some(x) if self.held.starts_with(['"', '“']) => self.other && x.low.is_empty(),
                        Some(x) => {
                            matches!(x.low.as_str(), "she" | "he" | "they" | "her" | "his")
                                || w.len() > 1
                                    && x.capital
                                    && !PLAIN.contains(x.low.as_str())
                                    && !turn.mine(&x.low)
                                    && !adverb(&x.low)
                                    && w[1].root != w[1].low
                        }
                        None => false,
                    };
                }
                self.unnamed = edit != Edit::Keep && self.held.starts_with(['"', '“']) && self.held[..len].ends_with(['"', '”']);
                match edit {
                    Edit::Keep => {
                        out.push_str(&std::mem::take(&mut self.waiting));
                        out.push_str(&std::mem::take(&mut self.gap));
                        out.push_str(&self.held[self.emitted..len]);
                        self.shown = true;
                        self.recent = false;
                    }
                    Edit::Gesture if self.recent => {}
                    Edit::Gesture => {
                        self.waiting.push_str(&std::mem::take(&mut self.gap));
                        self.waiting.push_str(&self.held[..len]);
                    }
                    Edit::Retold(rest) => {
                        // The break before a gesture that goes is the break before whatever comes next.
                        let waiting = std::mem::take(&mut self.waiting);
                        let before = &waiting[..waiting.len() - waiting.trim_start().len()];
                        if !self.shown {
                            self.gap.clear();
                        } else if before.matches('\n').count() > self.gap.matches('\n').count() || self.gap.is_empty() {
                            self.gap = before.into();
                        }
                        self.recent = rest.is_empty();
                        if !rest.is_empty() {
                            out.push_str(&std::mem::take(&mut self.gap));
                            out.push_str(&rest);
                            self.shown = true;
                        }
                    }
                }
                if end.is_none() {
                    self.emitted = len;
                    break;
                }
                self.held.drain(..len);
                self.emitted = 0;
            }
            if last && !self.waiting.is_empty() {
                out.push_str(&std::mem::take(&mut self.waiting));
                self.shown = true;
            }
            out
        }
    }
}

pub(crate) mod stream_guard {
    //! Keeps the names models overuse out of the narrator's prose (the Cartographer has its own
    //! retry, build::OVERUSED). The list is never shown to the model, since that would only plant
    //! the names. Instead the stream is watched word by word: when one of them is about to appear,
    //! the generation is cut just before it and steered past it (narrate_job), so the player never
    //! sees it. A name the story already uses (in the card, a member, the player, the Codex or any
    //! message) stays allowed, so a character the writer named that way is never touched.
    //!
    //! The player's own banned words (Settings > Local, ai.rs) ride the same guard: any word, in any
    //! case, never allowed, however the story uses it. So do the phrases learned from the player's
    //! rerolls and edits (narration.rs): the stream holds back only words that could still begin one,
    //! and on a match it's cut at the phrase's first word that carries meaning.

    use crate::npc::compose::StoryIn;
    use crate::world::build::OVERUSED;

    /// The overused names this story hasn't used itself, lowercase.
    pub fn banned_for(s: &StoryIn) -> Vec<String> {
        let mut seen = String::new();
        for t in s.cards().flat_map(|c| [&c.name, &c.description]).chain([&s.player.name, &s.player.description]) {
            seen.push_str(t);
            seen.push(' ');
        }
        for m in &s.members {
            seen.push_str(&m.name);
            seen.push(' ');
            seen.push_str(&m.description);
            seen.push(' ');
        }
        for c in &s.codex {
            seen.push_str(&c.keywords.join(" "));
            seen.push(' ');
            seen.push_str(&c.description);
            seen.push(' ');
        }
        for m in &s.history {
            seen.push_str(&m.text);
            seen.push(' ');
        }
        let used: std::collections::HashSet<String> =
            seen.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect();
        OVERUSED.iter().filter(|n| !used.contains(**n)).map(|n| n.to_string()).collect()
    }

    /// What a chunk of the stream comes to.
    #[derive(Debug, PartialEq)]
    pub enum Push {
        /// Safe to show (may be empty: held back until the word it's part of is complete).
        Text(String),
        /// An overused name began: `safe` is everything before it (and the space before it), the
        /// rest of the generation is to be dropped.
        Hit { safe: String, name: String },
    }

    /// Holds back the word being written (and the space before it) until it's complete, so a name
    /// can be caught before any of it is shown.
    pub struct NameGuard {
        /// Overused names, lowercase: caught only written as a name, with a capital.
        banned: Vec<String>,
        /// Banned words, lowercase: caught however they're written.
        words: Vec<String>,
        /// Learned phrases, as the words narration.rs matches.
        phrases: Vec<Vec<String>>,
        held: String,
    }

    fn is_word(c: char) -> bool {
        c.is_alphanumeric() || c == '\'' || c == '\u{2019}'
    }

    /// A word without a possessive ending, straight or curly.
    fn bare(word: &str) -> &str {
        word.strip_suffix("'s").or_else(|| word.strip_suffix("\u{2019}s")).unwrap_or(word)
    }

    /// A word as learned phrases are matched (phrases::words).
    fn phrase_word(word: &str) -> String {
        word.replace('\u{2019}', "'").trim_matches('\'').to_lowercase()
    }

    impl NameGuard {
        pub fn guard(banned: Vec<String>, words: Vec<String>, phrases: Vec<Vec<String>>) -> Self {
            let phrases = phrases.into_iter().filter(|p| p.len() >= 2).collect();
            NameGuard { banned, words, phrases, held: String::new() }
        }

        /// The word where a learned phrase that ends at the last of `done` should be cut, if one does:
        /// its first word that carries meaning, so the little words before it still show.
        fn phrase_at(&self, done: &[(usize, usize, String)]) -> Option<usize> {
            self.phrases.iter().find_map(|p| {
                let k = p.len();
                let from = done.len().checked_sub(k)?;
                done[from..]
                    .iter()
                    .zip(p)
                    .all(|(d, w)| d.2 == *w)
                    .then(|| from + p.iter().position(|w| crate::narration::phrases::content(w)).unwrap_or(0))
            })
        }

        /// Where the complete words that could still begin a learned phrase start, if any do.
        fn phrase_start(&self, done: &[(usize, usize, String)]) -> Option<usize> {
            let longest = self.phrases.iter().map(Vec::len).max()?;
            let first = done.len().saturating_sub(longest.saturating_sub(1));
            (first..done.len()).find(|&s| {
                let tail = &done[s..];
                self.phrases.iter().any(|p| p.len() > tail.len() && tail.iter().zip(p).all(|(d, w)| d.2 == *w))
            })
        }

        /// Everything before byte `from` is safe; the rest of the generation is dropped.
        fn cut(&mut self, from: usize, name: String) -> Push {
            let mut cut = from;
            while cut > 0 && self.held[..cut].ends_with(' ') {
                cut -= 1;
            }
            let safe = self.held[..cut].to_string();
            self.held.clear();
            Push::Hit { safe, name }
        }

        pub fn push(&mut self, chunk: &str) -> Push {
            self.held.push_str(chunk);
            self.scan(false)
        }

        /// The stream ended: the last word is complete too.
        pub fn finish(&mut self) -> Push {
            self.scan(true)
        }

        fn scan(&mut self, end: bool) -> Push {
            let chars: Vec<(usize, char)> = self.held.char_indices().collect();
            // Complete words held so far, for learned phrases: (start, end, matchable form).
            let mut done: Vec<(usize, usize, String)> = Vec::new();
            let mut i = 0;
            while i < chars.len() {
                if !is_word(chars[i].1) {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < chars.len() && is_word(chars[i].1) {
                    i += 1;
                }
                // Still being written: decide once it's done.
                if i == chars.len() && !end {
                    break;
                }
                let from = chars[start].0;
                let to = chars.get(i).map(|c| c.0).unwrap_or(self.held.len());
                let word = &self.held[from..to];
                let capital = word.chars().next().is_some_and(char::is_uppercase);
                let bare = bare(word);
                let lower = (!self.words.is_empty()).then(|| (phrase_word(word), phrase_word(bare)));
                let named = capital && self.banned.iter().any(|b| b.eq_ignore_ascii_case(bare));
                let banned_word = lower.is_some_and(|(w, b)| self.words.iter().any(|x| *x == w || *x == b));
                if named || banned_word {
                    let name = word.to_string();
                    return self.cut(from, name);
                }
                if !self.phrases.is_empty() {
                    let w = phrase_word(word);
                    if !w.is_empty() {
                        done.push((from, to, w));
                        if let Some(at) = self.phrase_at(&done) {
                            let (from, to) = (done[at].0, done[at].1);
                            let name = self.held[from..to].to_string();
                            return self.cut(from, name);
                        }
                    }
                }
            }
            if end {
                return Push::Text(std::mem::take(&mut self.held));
            }
            // Keep the trailing word and the spaces before it; everything earlier is checked.
            let keep = {
                let mut k = self.held.len();
                let mut it = self.held.char_indices().rev().peekable();
                while let Some(&(p, c)) = it.peek() {
                    if is_word(c) {
                        k = p;
                        it.next();
                    } else {
                        break;
                    }
                }
                while let Some(&(p, c)) = it.peek() {
                    if c == ' ' {
                        k = p;
                        it.next();
                    } else {
                        break;
                    }
                }
                k
            };
            // And the complete words that could still be the start of a learned phrase.
            let keep = match self.phrase_start(&done) {
                Some(s) => {
                    let mut k = done[s].0;
                    while k > 0 && self.held[..k].ends_with(' ') {
                        k -= 1;
                    }
                    keep.min(k)
                }
                None => keep,
            };
            let out = self.held[..keep].to_string();
            self.held = self.held[keep..].to_string();
            Push::Text(out)
        }
    }

    /// Streams a prose completion through a NameGuard, calling `show` with every piece that's safe
    /// to show. When an overused name begins, the stream is dropped just before it, one token is
    /// generated with the name's first token banned (and, if that one leads back to the same name,
    /// that token too), and the stream carries on from there. Banned words (`words`) go the same
    /// way, and so do learned phrases (`phrases`), cut at their first word that carries meaning.
    /// After six catches in one reply the rest is let through rather than mangling the prose.
    /// `first` is the request body for `prompt`.
    #[allow(clippy::too_many_arguments)]
    pub async fn guarded_stream(
        http: &reqwest::Client,
        server: &crate::narration::engine::Server,
        first: &serde_json::Value,
        prompt: &str,
        budget: u32,
        bans: &[u32],
        mut banned: Vec<String>,
        mut words: Vec<String>,
        mut phrases: Vec<Vec<String>>,
        cancel: &mut tokio::sync::oneshot::Receiver<()>,
        mut show: impl FnMut(&str),
    ) -> Result<crate::narration::llama::StreamEnd, String> {
        use crate::narration::llama;
        use serde_json::json;
        let mut kept = String::new();
        let mut steer: Vec<u32> = Vec::new();
        let mut steer_at = usize::MAX;
        let mut hits = 0;
        let mut end = llama::StreamEnd { timings: None };
        loop {
            let mut guard = NameGuard::guard(banned.clone(), words.clone(), phrases.clone());
            let mut body = first.clone();
            body["prompt"] = json!(format!("{prompt}{kept}"));
            body["n_predict"] = json!(budget.saturating_sub((kept.chars().count() / 4) as u32).max(32));
            let mut lead = String::new();
            if !steer.is_empty() {
                let mut one = body.clone();
                one["n_predict"] = json!(1);
                one["logit_bias"] = json!(bans.iter().chain(steer.iter()).map(|&id| json!([id, false])).collect::<Vec<_>>());
                let (t, ids) = llama::complete_tokens(http, server, one).await?;
                // If this one comes back to the same name, its first token is banned as well.
                steer.extend(ids);
                lead = t;
                body["prompt"] = json!(format!("{prompt}{kept}{lead}"));
            }
            let mut hit: Option<(String, String)> = None;
            let mut keep = |safe: &str, kept: &mut String| {
                kept.push_str(safe);
                if !safe.is_empty() {
                    show(safe);
                }
            };
            match guard.push(&lead) {
                Push::Text(t) => keep(&t, &mut kept),
                Push::Hit { safe, name } => hit = Some((safe, name)),
            }
            if hit.is_none() {
                end = llama::stream(http, server, body, cancel, |t| {
                    // What came before was a draft: the reply starts over.
                    let t = match crate::narration::output::restarted(t) {
                        Some(rest) => {
                            guard = NameGuard::guard(banned.clone(), words.clone(), phrases.clone());
                            keep(crate::narration::output::RESTARTED, &mut kept);
                            kept.clear();
                            rest
                        }
                        None => t,
                    };
                    match guard.push(t) {
                        Push::Text(s) => {
                            keep(&s, &mut kept);
                            true
                        }
                        Push::Hit { safe, name } => {
                            hit = Some((safe, name));
                            false
                        }
                    }
                })
                .await?;
                if hit.is_none() {
                    match guard.finish() {
                        Push::Text(t) => keep(&t, &mut kept),
                        Push::Hit { safe, name } => hit = Some((safe, name)),
                    }
                }
            }
            let Some((safe, name)) = hit else { break };
            keep(&safe, &mut kept);
            hits += 1;
            eprintln!("[ai] narrator reached for a banned word, overused name or learned phrase ({name}); steering past it");
            if steer_at != kept.len() {
                steer.clear();
                steer_at = kept.len();
            }
            let bare = bare(&name).to_string();
            let spaced = if kept.ends_with(|c: char| !c.is_whitespace() && !matches!(c, '"' | '\u{201C}' | '(' | '[')) {
                format!(" {bare}")
            } else {
                bare.clone()
            };
            for variant in [spaced, bare] {
                if let Some(id) = llama::tokenize(http, server, &variant).await?.first() {
                    steer.push(*id);
                }
            }
            if hits >= 6 {
                banned.clear();
                words.clear();
                phrases.clear();
                steer.clear();
            }
        }
        Ok(end)
    }
}

pub(crate) mod phrases {
    //! Phrases the player keeps throwing away, learned from their own choices with no AI at all.
    //!
    //! Every reply the narrator writes is kept for a while (`Generated`, in the story's state.json),
    //! under the turn it answered. Once the story has moved past a reply, Rust compares what the
    //! player kept with what they threw away:
    //! - **rerolls:** the version on screen was kept, every other version was rejected;
    //! - **edits:** Fix Wording, a typo fix or a highlight rewrite left a reply close to one the
    //!   narrator wrote but not the same: that original was rejected, and counts double, since the
    //!   player went to the trouble of changing it by hand.
    //!
    //! Runs of 3 or 4 words (with at least two that carry meaning) found in rejected text but not in
    //! the version kept are counted per story. A phrase rejected 3 times or more across all stories,
    //! and almost never kept, is learned: the narrator's stream is steered past it the way overused
    //! names are (narration.rs), so the player never sees it again. At most 40 are learned, and any can
    //! be forgotten from Settings > Local, for good.
    //!
    //! Saved in Data\Settings\phrases.json. Deterministic, milliseconds, and only ever counts.

    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::{OnceLock, RwLock};

    use serde::{Deserialize, Serialize};

    use crate::npc::compose::{MessageIn, StoryIn};

    /// Phrase lengths, in words.
    const NGRAMS: [usize; 2] = [3, 4];
    /// Words in a phrase that carry meaning (not stopwords, numbers or tiny words).
    const MIN_CONTENT: usize = 2;
    /// An edit by hand counts as two rerolls.
    const EDIT_WEIGHT: u32 = 2;
    /// How alike a kept reply and a narrator original must be to count as an edit of it.
    const EDIT_MIN_SIMILARITY: f64 = 0.5;
    /// A story keeps a phrase's count once it was rejected this often in it.
    const MIN_REJECTED_PER_STORY: u32 = 2;
    /// Rejected this often across every story, and it's learned...
    pub const MIN_REJECTED: u32 = 3;
    /// ...as long as kept replies use it at most this often per rejection.
    const MAX_KEPT_RATIO: f64 = 0.25;
    /// The most phrases learned at once.
    pub const MAX_LEARNED: usize = 40;
    /// Narrator replies remembered per story.
    pub const MAX_GENERATED: usize = 200;

    /// Words too common to make a phrase on their own.
    pub const STOPWORDS: &[&str] = &[
        "a",
        "about",
        "above",
        "after",
        "again",
        "against",
        "all",
        "am",
        "an",
        "and",
        "any",
        "are",
        "as",
        "at",
        "be",
        "because",
        "been",
        "before",
        "being",
        "below",
        "between",
        "both",
        "but",
        "by",
        "can",
        "could",
        "did",
        "do",
        "does",
        "doing",
        "down",
        "during",
        "each",
        "few",
        "for",
        "from",
        "further",
        "had",
        "has",
        "have",
        "having",
        "he",
        "her",
        "here",
        "hers",
        "herself",
        "him",
        "himself",
        "his",
        "how",
        "i",
        "if",
        "in",
        "into",
        "is",
        "it",
        "its",
        "itself",
        "just",
        "me",
        "more",
        "most",
        "my",
        "myself",
        "no",
        "nor",
        "not",
        "now",
        "of",
        "off",
        "on",
        "once",
        "only",
        "or",
        "other",
        "our",
        "ours",
        "out",
        "over",
        "own",
        "same",
        "she",
        "should",
        "so",
        "some",
        "such",
        "than",
        "that",
        "the",
        "their",
        "theirs",
        "them",
        "themselves",
        "then",
        "there",
        "these",
        "they",
        "this",
        "those",
        "through",
        "to",
        "too",
        "under",
        "until",
        "up",
        "very",
        "was",
        "we",
        "were",
        "what",
        "when",
        "where",
        "which",
        "while",
        "who",
        "whom",
        "why",
        "will",
        "with",
        "would",
        "you",
        "your",
        "yours",
        "yourself",
        "yourselves",
        "one",
        "still",
        "back",
        "even",
        "like",
        "almost",
        "something",
        "anything",
        "nothing",
        "though",
        "yet",
        "away",
        "around",
        "onto",
        "upon",
        "across",
        "along",
        "don't",
        "can't",
        "won't",
        "it's",
        "i'm",
        "you're",
        "he's",
        "she's",
        "that's",
        "there's",
        "they're",
        "we're",
        "isn't",
        "wasn't",
        "didn't",
        "doesn't",
    ];

    /// Words as phrases are matched: lowercase, curly apostrophes made straight, split on anything
    /// that isn't a letter, digit or apostrophe, quote marks around a word dropped.
    pub fn words(text: &str) -> Vec<String> {
        text.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}'))
            .map(|w| w.replace('\u{2019}', "'").trim_matches('\'').to_lowercase())
            .filter(|w| !w.is_empty())
            .collect()
    }

    /// A word that carries meaning.
    pub fn content(w: &str) -> bool {
        w.chars().count() > 2 && !STOPWORDS.contains(&w) && !w.chars().all(|c| c.is_ascii_digit())
    }

    /// Every 3 and 4 word run in the text with at least two words that carry meaning.
    pub fn ngrams(text: &str) -> HashSet<String> {
        let ws = words(text);
        let mut out = HashSet::new();
        for n in NGRAMS {
            for g in ws.windows(n) {
                if g.iter().filter(|w| content(w)).count() >= MIN_CONTENT {
                    out.insert(g.join(" "));
                }
            }
        }
        out
    }

    /// The text as one line of matchable words, padded so " phrase " finds whole words only.
    fn padded(text: &str) -> String {
        format!(" {} ", words(text).join(" "))
    }

    fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
        if a.is_empty() || b.is_empty() {
            return 0.0;
        }
        let inter = a.intersection(b).count();
        inter as f64 / (a.len() + b.len() - inter) as f64
    }

    /// A reply the narrator wrote, under the turn it answered (story::note_key of the message
    /// before it, so a turn whose words were edited and replayed starts a fresh count).
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Generated {
        pub after: String,
        pub text: String,
    }

    /// Keeps a reply the narrator just wrote, and only the most recent few hundred.
    pub fn remember(list: &mut Vec<Generated>, after: &str, text: &str) {
        if words(text).is_empty() {
            return;
        }
        let key = padded(text);
        if list.iter().any(|g| g.after == after && padded(&g.text) == key) {
            return;
        }
        list.push(Generated { after: after.to_string(), text: text.trim().to_string() });
        if list.len() > MAX_GENERATED {
            let cut = list.len() - MAX_GENERATED;
            list.drain(..cut);
        }
    }

    /// One reply thrown away, against the one kept in its place.
    #[derive(Debug, PartialEq)]
    pub struct Pair {
        pub rejected: String,
        pub kept: String,
        /// The player's turn it answered. Their own words told back to them are no habit of the
        /// narrator's, and people in the story have to be free to use them.
        pub said: String,
        pub weight: u32,
    }

    /// Rejected and kept replies from a story, and every reply the story kept. Only replies the
    /// story has moved past count: the newest one may still be rerolled.
    pub fn pairs(history: &[MessageIn], generated: &[Generated]) -> (Vec<Pair>, Vec<String>) {
        let mut out = Vec::new();
        let mut kept_texts = Vec::new();
        for i in 0..history.len().saturating_sub(1) {
            let m = &history[i];
            if m.role != "narrator" || m.epilogue || m.afterword || m.opening || m.text.trim().is_empty() {
                continue;
            }
            kept_texts.push(m.text.clone());
            let Some(before) = i.checked_sub(1).map(|j| &history[j]) else { continue };
            let after = crate::npc::story::note_key(before);
            let kept_key = padded(&m.text);
            let mut gens: Vec<&Generated> = Vec::new();
            for g in generated.iter().filter(|g| g.after == after) {
                if !gens.iter().any(|x| padded(&x.text) == padded(&g.text)) {
                    gens.push(g);
                }
            }
            if gens.is_empty() {
                continue;
            }
            // Kept as written, or changed by hand: the original is the narrator's reply most like it.
            let edited_from = if gens.iter().any(|g| padded(&g.text) == kept_key) {
                None
            } else {
                let kept_words: HashSet<String> = words(&m.text).into_iter().collect();
                gens.iter()
                    .map(|g| (g, jaccard(&kept_words, &words(&g.text).into_iter().collect())))
                    .filter(|(_, sim)| (EDIT_MIN_SIMILARITY..1.0).contains(sim))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(g, _)| padded(&g.text))
            };
            for g in gens {
                let key = padded(&g.text);
                if key == kept_key {
                    continue;
                }
                let weight = if edited_from.as_deref() == Some(key.as_str()) { EDIT_WEIGHT } else { 1 };
                out.push(Pair {
                    rejected: g.text.clone(),
                    kept: m.text.clone(),
                    said: if before.role == "player" { before.text.clone() } else { String::new() },
                    weight,
                });
            }
        }
        (out, kept_texts)
    }

    /// A phrase's count in one story: how often it was thrown away, and how many kept replies use it.
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Stat {
        pub phrase: String,
        pub rejected: u32,
        pub kept: u32,
    }

    /// Phrases in rejected replies that the reply kept in their place doesn't have.
    pub fn count(pairs: &[Pair], kept_texts: &[String]) -> Vec<Stat> {
        let mut rejected: HashMap<String, u32> = HashMap::new();
        for p in pairs {
            let kept = ngrams(&p.kept);
            let said = ngrams(&p.said);
            for g in ngrams(&p.rejected) {
                if !kept.contains(&g) && !said.contains(&g) {
                    *rejected.entry(g).or_default() += p.weight;
                }
            }
        }
        let kept: Vec<String> = kept_texts.iter().map(|t| padded(t)).collect();
        let mut out: Vec<Stat> = rejected
            .into_iter()
            .filter(|(_, r)| *r >= MIN_REJECTED_PER_STORY)
            .map(|(phrase, r)| {
                let key = format!(" {phrase} ");
                let k = kept.iter().filter(|t| t.contains(&key)).count() as u32;
                Stat { phrase, rejected: r, kept: k }
            })
            .collect();
        out.sort_by(|a, b| a.phrase.cmp(&b.phrase));
        out
    }

    /// The shortest form of each: a longer phrase holding one already kept adds nothing.
    fn dedupe(mut phrases: Vec<String>) -> Vec<String> {
        phrases.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        let mut out: Vec<String> = Vec::new();
        for p in phrases {
            let wrapped = format!(" {p} ");
            if !out.iter().any(|q| wrapped.contains(&format!(" {q} "))) {
                out.push(p);
            }
        }
        out
    }

    #[derive(Serialize, Deserialize, Default, Debug)]
    #[serde(default)]
    struct Book {
        /// Each story's counts, by chat id.
        stories: HashMap<String, Vec<Stat>>,
        /// Taken off by the player, back when Settings listed them: never learned again.
        forgotten: Vec<String>,
    }

    impl Book {
        fn learned(&self) -> Vec<String> {
            let mut sum: HashMap<&str, (u32, u32)> = HashMap::new();
            for s in self.stories.values().flatten() {
                let e = sum.entry(s.phrase.as_str()).or_default();
                e.0 += s.rejected;
                e.1 += s.kept;
            }
            let mut top: Vec<(&str, u32)> = sum
                .into_iter()
                .filter(|(p, (r, k))| *r >= MIN_REJECTED && *k as f64 <= *r as f64 * MAX_KEPT_RATIO && !self.forgotten.iter().any(|f| f == p))
                .map(|(p, (r, _))| (p, r))
                .collect();
            top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            let mut out = dedupe(top.into_iter().take(MAX_LEARNED * 2).map(|(p, _)| p.to_string()).collect());
            out.truncate(MAX_LEARNED);
            out.sort();
            out
        }
    }

    struct Store {
        file: PathBuf,
        book: RwLock<Book>,
    }

    static STORE: OnceLock<Store> = OnceLock::new();

    /// Loads what was learned, once (later calls, from an engine restart, keep what's loaded).
    pub fn init(data: &Path) {
        let file = data.join("Settings").join("phrases.json");
        let book: Book = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let _ = STORE.set(Store { file, book: RwLock::new(book) });
    }

    fn save(s: &Store, book: &Book) {
        match serde_json::to_string(book) {
            Ok(t) => {
                if let Err(e) = crate::npc::story::write_atomic(&s.file, &t) {
                    eprintln!("[ai] couldn't save the learned phrases: {e}");
                }
            }
            Err(e) => eprintln!("[ai] couldn't save the learned phrases: {e}"),
        }
    }

    /// Counts a story again from its messages and the replies kept for it. Idempotent; the file is
    /// only written when something changed.
    pub fn relearn(chat: &str, history: &[MessageIn], generated: &[Generated]) {
        let Some(s) = STORE.get() else { return };
        let (p, kept) = pairs(history, generated);
        let stats = count(&p, &kept);
        let Ok(mut book) = s.book.write() else { return };
        let before = book.learned();
        let same = match book.stories.get(chat) {
            Some(old) => *old == stats,
            None => stats.is_empty(),
        };
        if same {
            return;
        }
        if stats.is_empty() {
            book.stories.remove(chat);
        } else {
            book.stories.insert(chat.to_string(), stats);
        }
        let after = book.learned();
        if after != before {
            let new: Vec<&String> = after.iter().filter(|p| !before.contains(p)).collect();
            if !new.is_empty() {
                crate::logs::line(&format!(
                    "[phrases] learned from the player's rerolls and edits: {}",
                    new.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(", ")
                ));
            }
        }
        save(s, &book);
    }

    /// A deleted story's counts go with it.
    pub fn forget_story(chat: &str) {
        let Some(s) = STORE.get() else { return };
        let Ok(mut book) = s.book.write() else { return };
        if book.stories.remove(chat).is_some() {
            save(s, &book);
        }
    }

    /// Every phrase learned now.
    pub fn learned() -> Vec<String> {
        STORE.get().and_then(|s| s.book.read().ok().map(|b| b.learned())).unwrap_or_default()
    }

    /// The learned phrases this story's narrator is steered past, as words. A phrase with a word
    /// from one of this story's own names (the card, a member, the player) is left out: a story may
    /// name its people however it likes.
    pub fn for_story(s: &StoryIn) -> Vec<Vec<String>> {
        for_names(&learned(), s)
    }

    fn for_names(learned: &[String], s: &StoryIn) -> Vec<Vec<String>> {
        let mut names: HashSet<String> = HashSet::new();
        for n in s.names() {
            names.extend(words(n));
        }
        learned.iter().map(|p| words(p)).filter(|ws| ws.len() >= 2 && !ws.iter().any(|w| names.contains(w))).collect()
    }
}

// endregion

// region: Output cleanup and refusal detection

pub(crate) mod output {
    //! Separate a model's scratch work from its answer before it reaches the
    //! name guard, the UI or the story. A Gemma completion can start *inside*
    //! a thought, even after the prompt already closed an empty thought.
    use regex::Regex;
    use std::sync::LazyLock;

    const OPEN: [&str; 2] = ["<|channel>", "<think>"];
    const CLOSE: [&str; 2] = ["<channel|>", "</think>"];
    const TURN: [&str; 4] = ["<|turn>", "<turn|>", "<|im_start|>", "<|im_end|>"];

    /// Also recognize a bare cast introduction without a delimiter. Restrict
    /// this to the head of an answer and a name, never quoted dialogue.
    pub(in crate::narration) fn without_intro(text: &str) -> &str {
        static INTRO: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"^\s*[*_# ]*(?i:the player(?: character)? is|player(?: character)?:)[ \t]+[*_]*",
                r"\p{Lu}[\p{L}'’\-]*(?:[ \t]+\p{Lu}[\p{L}'’\-]*){0,5}[*_]*",
                r"(?:\.[*_]*|[ \t]*(?:\r?\n|$))\s*"
            ))
            .unwrap()
        });
        let mut rest = text;
        while let Some(m) = INTRO.find(rest) {
            rest = &rest[m.end()..];
        }
        rest
    }

    fn possible_plan(text: &str) -> bool {
        let t = text.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_' | '#' | '-'));
        let head = t[..t.floor_char_boundary(24)].to_ascii_lowercase();
        [
            "<continuity",
            "<prior_reactions",
            "<pace",
            "the player",
            "player",
            "the user",
            "the narrative",
            "the scene is set",
            "the memory recall",
            "self-correction",
            "original passage:",
            "the gm",
            "current state:",
            "analysis:",
            "plan:",
            "i will write",
            "i need to",
            "i should",
            "current thread objective",
            "the key instruction",
            "the previous response",
        ]
        .iter()
        .any(|p| head.starts_with(p) || p.starts_with(&head))
    }

    /// Check each paragraph, including instructions pasted inside a rewrite.
    pub(in crate::narration) fn planning(text: &str) -> bool {
        // A cutoff before the closing marker can leave only a plan. Never
        // promote a clearly labelled plan into a turn when the stream ends.
        static PLAN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
            r"(?im)^[\t *_#-]*(?:(?:current state|analysis|plan|original passage|self-correction(?:/refinement)?):",
            r"|current thread objective|the narrative (?:is flowing|has shifted)|the user (?:is |has |ask|wants|requested)",
            r"|the key instruction|the previous response|the memory recall is clean|the scene is set:",
            r"|i (?:need to|should) (?:describe|narrate|rewrite|continue the scene|write the response)\b",
            r"|i (?:will|need to) write (?:the scene|a response|the next|a reply)\b|the gm has presented",
            r"|the player(?: character)?(?:, [^,\n]+,| \([^)\n]+\))? (?:ask(?:s|ed)? a direct\b|has (?:chosen to engage|acknowledged|validated|reinforced|requested)\b|responded with a|is (?:offering|asking|reacting)|wants me to))"
        ))
        .unwrap()
        });
        PLAN.is_match(text)
            || text.contains("<continuity>")
            || text.contains("<prior_reactions>")
            || text.contains("<pace>")
            || text.contains("current thread objective")
            || text.contains("<|channel>")
            || text.contains("<channel|>")
            || text.contains("<think>")
            || text.contains("</think>")
    }

    fn answer(text: &str) -> &str {
        let rest = without_intro(text);
        if planning(rest) { "" } else { rest }
    }

    /// Validate the final text after removing any wrapper. Never force a
    /// shorter edit by cutting the last sentences (which can carry facts).
    pub(in crate::narration) fn replacement(original: &str, raw: &str, limited: bool) -> Option<String> {
        if limited {
            return None;
        }
        let original = original.trim();
        let clean = crate::narration::sanitize::clean_text(raw);
        let quoted = |s: &str| (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('“') && s.ends_with('”'));
        let out = if quoted(&clean) && !quoted(original) {
            let mut chars = clean.chars();
            chars.next();
            chars.next_back();
            chars.as_str().trim()
        } else {
            clean.trim()
        };
        let ends = |s: &str| s.trim_end_matches(['”', '"', '’', ')', ']']).ends_with(['.', '?', '!', '…']);
        if out.is_empty() || out == original || planning(out) || without_intro(out) != out || (ends(original) && !ends(out)) {
            return None;
        }
        Some(out.to_string())
    }

    /// Only what goes in the gap: a small model may copy the words around it as well, and they'd stand
    /// in the message twice. None when nothing else was written.
    pub(in crate::narration) fn between(before: &str, original: &str, after: &str, text: &str) -> Option<String> {
        /// Shorter than this, the same words can come back on their own.
        const COPIED: usize = 12;
        // The page holds curly quotes and the model writes straight ones.
        let chars = |s: &str| -> Vec<char> { s.trim().chars().map(|c| if matches!(c, '“' | '”') { '"' } else { c }).collect() };
        let (before, original, after, mut out) = (chars(before), chars(original), chars(after), chars(text));
        // Its first few words are enough: what comes after them may be changed a little.
        let next = &after[..after.len().min(20)];
        let has = |all: &[char], part: &[char]| (0..all.len()).find(|i| (*i == 0 || all[i - 1].is_whitespace()) && all[*i..].starts_with(part));
        if next.len() >= COPIED && has(&original, next).is_none() && let Some(at) = has(&out, next) {
            out.truncate(at);
        }
        if let Some(n) = (COPIED..=before.len().min(out.len())).rev().find(|n| out.starts_with(&before[before.len() - n..]) && !original.starts_with(&out[..*n])) {
            out.drain(..n);
        }
        let out: String = out.into_iter().collect();
        Some(out.trim().to_string()).filter(|t| !t.is_empty())
    }

    #[test]
    fn a_regenerated_passage_never_repeats_what_stands_around_it() {
        let (before, after) = ("Rain falls. “You came back,” Bella says.", "“Keep it safe.” Outside, the bell rings.");
        let fit = |text: &str| between(before, "She hands you a key.", after, text);
        let new = Some("She shakes her head.".to_string());
        assert_eq!(fit("She shakes her head."), new);
        assert_eq!(fit("\"You came back,\" Bella says. She shakes her head.\n\n\"Keep it safe.\" Outside, the bell rings."), new);
        assert_eq!(fit("She shakes her head. \"Keep it safe.\" Outside, a bell tolls."), new);
        assert_eq!(fit("\"Keep it safe.\" Outside, the bell rings."), None);
    }

    /// Ignore punctuation and a changed opening word. Never reject a short
    /// refrain or quoted dialogue just because someone said it before.
    pub(in crate::narration) fn copied<'a>(reply: &str, recent: impl Iterator<Item = &'a str>) -> bool {
        if reply.len() < 160 {
            return false;
        }
        let words = |s: &str| {
            crate::npc::speech::without(s).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect::<Vec<_>>()
        };
        let body = words(reply);
        if body.len() < 48 {
            return false;
        }
        let size = (body.len() * 3 / 4).max(40);
        let mut recent = recent.take(4);
        recent.any(|s| {
            let old = words(s);
            [0, (body.len() - size) / 2, body.len() - size].into_iter().any(|i| old.windows(size).any(|w| w == &body[i..i + size]))
        })
    }

    // A late unmatched close can strand only an unrelated cutaway after
    // several paragraphs of dialogue. Never promote the private draft. Hold
    // this uncommon suffix until it has a voice or point of view of its own.
    fn dialogue_draft(text: &str) -> bool {
        text.len() >= 800 && text.lines().filter(|l| !l.trim().is_empty()).take(3).count() == 3 && text.contains(['“', '"']) && !planning(text)
    }

    fn lost_reply(text: &str) -> bool {
        !text.contains(['“', '"', '[']) && !crate::npc::words::any(text, &["i", "me", "my", "you", "your", "we", "our", "us", "she", "he", "they"])
    }

    /// Whether held-back text can't be a lost reply any more, whatever follows it. Only whole words
    /// count: "A me" can still become "A meadow".
    fn has_voice(text: &str) -> bool {
        let whole = text.rfind(|c: char| !c.is_alphanumeric()).map_or("", |i| &text[..i]);
        text.contains(['“', '"', '[']) || !lost_reply(whole)
    }

    /// Sent in place of text when what was shown so far turned out to be a draft: the reply starts
    /// over after it. No model writes it (Gate drops it from what one does).
    pub(in crate::narration) const RESTART: char = '\u{1}';
    pub(in crate::narration) const RESTARTED: &str = "\u{1}";

    /// The text after the newest restart in a piece of a reply, when there is one.
    pub(in crate::narration) fn restarted(piece: &str) -> Option<&str> {
        piece.rsplit_once(RESTART).map(|(_, rest)| rest)
    }

    pub(in crate::narration) struct Gate {
        pending: String,
        opening: String,
        wait_for_close: bool,
        started: bool,
        interrupted_dialogue: bool,
        rejected: bool,
        depth: usize,
        ended: bool,
        /// Text already went out, and may be taken back with RESTART (local replies only).
        shown: bool,
        may_restart: bool,
        /// How many thoughts or drafts have ended so far, and whether any had no opening marker.
        closed: usize,
        drafted: bool,
    }

    impl Gate {
        pub fn new(hold: bool) -> Self {
            Self {
                pending: String::new(),
                opening: String::new(),
                wait_for_close: hold,
                started: false,
                interrupted_dialogue: false,
                rejected: false,
                depth: 0,
                ended: false,
                shown: false,
                may_restart: false,
                closed: 0,
                drafted: false,
            }
        }

        /// For the local model: its words go out as they're written, and a draft that got out is taken
        /// back with RESTART. With `hold`, nothing goes out until it's clear it isn't a draft.
        pub fn local(hold: bool) -> Self {
            Self { may_restart: true, ..Self::new(hold) }
        }

        /// The start of this reply is on screen already, from an earlier request.
        pub fn resume(&mut self) {
            self.shown = true;
        }

        /// How many thoughts or drafts have ended: what came before each used up reply tokens.
        pub fn closed(&self) -> usize {
            self.closed
        }

        /// Whether the model wrote a draft with nothing marking its start.
        pub fn drafted(&self) -> bool {
            self.drafted
        }

        pub fn push(&mut self, chunk: &str) -> String {
            let clean;
            let chunk = if chunk.contains(RESTART) {
                clean = chunk.replace(RESTART, "");
                &clean
            } else {
                chunk
            };
            let out = self.read(chunk);
            self.shown |= !out.trim().is_empty();
            out
        }

        fn prose(&mut self, s: &str, out: &mut String) {
            if self.depth > 0 || self.rejected || s.is_empty() {
                return;
            }
            if self.wait_for_close {
                self.opening.push_str(s);
                if !(self.interrupted_dialogue && has_voice(&self.opening)) {
                    return;
                }
                // Past the draft, and it has a voice: nothing left to wait for.
                self.wait_for_close = false;
                self.interrupted_dialogue = false;
                let held = std::mem::take(&mut self.opening);
                return self.prose(&held, out);
            }
            for part in s.split_inclusive('\n') {
                if self.started {
                    out.push_str(part);
                } else {
                    self.opening.push_str(part);
                    if possible_plan(&self.opening) && !part.ends_with('\n') {
                        continue;
                    }
                    let safe = answer(&self.opening);
                    if safe.is_empty() && planning(&self.opening) {
                        self.rejected = true;
                        self.opening.clear();
                        return;
                    }
                    out.push_str(safe);
                    self.opening.clear();
                }
                self.started = !part.ends_with('\n');
            }
        }

        fn read(&mut self, chunk: &str) -> String {
            if self.ended {
                return String::new();
            }
            if self.pending.is_empty() && !chunk.contains('<') {
                if self.started && self.depth == 0 && !chunk.contains('\n') && !self.rejected {
                    return chunk.to_owned();
                }
                let mut out = String::new();
                self.prose(chunk, &mut out);
                return out;
            }
            let mut input = std::mem::take(&mut self.pending);
            input.push_str(chunk);
            let mut s = input.as_str();
            let mut out = String::new();
            while let Some(i) = s.find('<') {
                self.prose(&s[..i], &mut out);
                s = &s[i..];
                let mut markers = OPEN.iter().chain(&CLOSE).chain(&TURN);
                if let Some(tag) = markers.clone().find(|tag| s.starts_with(**tag)) {
                    if TURN.contains(tag) {
                        self.ended = true;
                        return out;
                    } else if OPEN.contains(tag) {
                        self.depth += 1;
                    } else {
                        self.closed += 1;
                        if self.depth == 0 {
                            // An unmatched end token is the only evidence that
                            // the preceding, possibly ordinary prose was a draft.
                            self.drafted = true;
                            self.interrupted_dialogue |= self.wait_for_close && dialogue_draft(&self.opening);
                            self.opening.clear();
                            if self.may_restart {
                                self.started = false;
                                self.rejected = false;
                                out.clear();
                                if self.shown {
                                    self.shown = false;
                                    out.push(RESTART);
                                }
                            }
                        } else {
                            self.depth -= 1;
                        }
                        self.wait_for_close = self.interrupted_dialogue;
                    }
                    s = &s[tag.len()..];
                } else if markers.any(|tag| tag.starts_with(s)) {
                    self.pending.push_str(s);
                    return out;
                } else {
                    self.prose("<", &mut out);
                    s = &s[1..];
                }
            }
            self.prose(s, &mut out);
            out
        }

        /// Only called on normal completion. Discard partial control tokens
        /// and unfinished thoughts. A cancelled request drops the entire gate.
        pub fn finish(self) -> String {
            if self.rejected || self.opening.is_empty() || (self.pending.len() > 1 && self.wait_for_close) {
                return String::new();
            }
            let text = answer(&self.opening);
            if self.interrupted_dialogue && lost_reply(text) {
                return String::new();
            }
            text.to_string()
        }
    }

    pub(in crate::narration) fn visible(text: &str) -> String {
        let mut gate = Gate::new(true);
        let mut out = gate.push(text);
        out.push_str(&gate.finish());
        out
    }

    /// A hidden draft can consume most of Gemma's reply budget. Hold the
    /// unfinished sentence so an actual token cutoff needn't enter the story.
    #[derive(Default)]
    pub(in crate::narration) struct Sentences {
        tail: String,
        quoted: bool,
    }

    impl Sentences {
        pub fn push(&mut self, text: &str) -> String {
            if let Some(rest) = restarted(text) {
                *self = Self::default();
                return format!("{RESTART}{}", self.push(rest));
            }
            let mut end = 0;
            for c in text.chars() {
                match c {
                    '"' => self.quoted = !self.quoted,
                    '“' => self.quoted = true,
                    '”' => self.quoted = false,
                    _ => (),
                }
                let closes = matches!(c, '"' | '”') && self.tail.ends_with(['.', '!', '?', '…']);
                self.tail.push(c);
                // A line's end closes whatever it left open: one stray quote mark mustn't hold back
                // the rest of the reply.
                self.quoted &= c != '\n';
                if !self.quoted && (matches!(c, '.' | '!' | '?' | '…' | '\n') || closes) {
                    end = self.tail.len();
                }
            }
            self.tail.drain(..end).collect()
        }

        pub fn finish(self, limited: bool) -> String {
            if limited && self.tail.chars().any(char::is_alphanumeric) { String::new() } else { self.tail }
        }
    }
}

pub(crate) mod sanitize {
    //! Last safety net for prose: the dash tokens are banned, but the model can still spell one out
    //! with byte tokens or route around it with " - ". Works on a stream, holding back a few chars
    //! so a pattern split across chunks still gets caught.

    const DASHES: [char; 6] = ['\u{2014}', '\u{2013}', '\u{2012}', '\u{2015}', '\u{2E3A}', '\u{2E3B}'];

    /// A character of a script other than English's: Chinese, Japanese, Korean, Cyrillic, Greek,
    /// Arabic, Hebrew, the Indic scripts, Thai and the rest, and the fullwidth forms Chinese text
    /// writes its punctuation in. A multilingual model slips into another language now and then (a
    /// Qwen 4 Performer line once ended "decide whether to刃", lab 2026-12-18), so its tokens are
    /// banned outright (gguf::banned_token_ids) and anything that still gets through (an online
    /// model, a character spelled out byte by byte) is taken out here. Latin letters with accents
    /// (Zoë, café, Nguyễn), punctuation, symbols and emoji are all kept.
    pub fn foreign(c: char) -> bool {
        matches!(c as u32,
            0x0370..=0x03FF // Greek
            | 0x0400..=0x07FF // Cyrillic, Armenian, Hebrew, Arabic, Syriac, Thaana, N'Ko
            | 0x0800..=0x1DFF // Indic, Thai, Lao, Tibetan, Myanmar, Georgian, Hangul Jamo, Ethiopic, Khmer, Mongolian
            | 0x1F00..=0x1FFF // Greek with accents
            | 0x2E80..=0x2FFF // CJK radicals
            | 0x3000..=0xD7FF // CJK punctuation, kana, CJK, Hangul
            | 0xE000..=0xFDFF // private use, CJK compatibility, Arabic forms
            | 0xFE10..=0xFE1F // vertical forms
            | 0xFE30..=0xFFEF // CJK compatibility forms, small forms, Arabic forms, fullwidth forms
            | 0xFFF0..=0xFFFF // specials, the replacement character a broken byte sequence leaves
            | 0x20000..=0x3FFFF // CJK extensions
        )
    }

    /// Chinese and Japanese punctuation, as the English mark it stands for.
    fn english_mark(c: char) -> Option<char> {
        Some(match c {
            '\u{FF0C}' | '\u{3001}' => ',',
            '\u{3002}' | '\u{FF0E}' => '.',
            '\u{FF01}' => '!',
            '\u{FF1F}' => '?',
            '\u{FF1A}' => ':',
            '\u{FF1B}' => ';',
            '\u{FF08}' => '(',
            '\u{FF09}' => ')',
            '\u{300C}' | '\u{300D}' | '\u{300E}' | '\u{300F}' | '\u{FF02}' => '"',
            _ => return None,
        })
    }

    /// `s` without any character `foreign` keeps out (its punctuation becomes the English mark), and
    /// without the double space one leaves.
    pub fn without_foreign(s: &str) -> String {
        if !s.chars().any(foreign) {
            return s.to_string();
        }
        let mut kept = String::with_capacity(s.len());
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if let Some(m) = english_mark(c) {
                kept.push(m);
                // "nods，then" reads "nods, then".
                if matches!(m, ',' | '.' | '!' | '?' | ':' | ';') && chars.peek().is_some_and(|n| n.is_alphanumeric()) {
                    kept.push(' ');
                }
            } else if !foreign(c) {
                kept.push(c);
            }
        }
        let mut out = String::with_capacity(kept.len());
        for c in kept.chars() {
            if c == ' ' && out.ends_with(' ') {
                continue;
            }
            if matches!(c, '.' | ',' | '!' | '?' | ';' | ':') && out.ends_with(' ') && !out.trim_end().is_empty() {
                out.pop();
            }
            out.push(c);
        }
        out
    }

    fn clean(s: &str) -> String {
        let mut t = without_foreign(s);
        for d in DASHES {
            t = t.replace(&format!(" {d} "), ", ").replace(d, ", ");
        }
        t = t.replace(" -- ", ", ").replace("--", ", ").replace(" - ", ", ");
        // Markdown emphasis (the story is plain prose; asterisks never belong in it).
        t = t.replace('*', "");
        // Strip chat template markers if the model ever echoes one.
        for m in ["<|turn>", "<turn|>", "<|channel>", "<channel|>"] {
            t = t.replace(m, "");
        }
        t.replace(" ,", ",").replace(",,", ",")
    }

    #[derive(Default)]
    pub struct DashFilter {
        held: String,
        started: bool,
    }

    impl DashFilter {
        /// Feeds a chunk, returns the text that is safe to show now.
        pub fn push(&mut self, chunk: &str) -> String {
            self.held.push_str(chunk);
            if !self.started {
                let trimmed = self.held.trim_start().to_string();
                self.held = trimmed;
                if self.held.is_empty() {
                    return String::new();
                }
                self.started = true;
            }
            // Hold back a short tail that could be the start of a pattern.
            let keep = self
                .held
                .char_indices()
                .rev()
                .take(4)
                .filter(|(_, c)| *c == ' ' || *c == '-' || *c == '<' || DASHES.contains(c))
                .last()
                .map(|(i, _)| i)
                .unwrap_or(self.held.len());
            let ready: String = self.held[..keep].to_string();
            let ready = clean(&ready);
            self.held = self.held[keep..].to_string();
            ready
        }

        /// Whatever is still held back, once the stream ends.
        pub fn finish(&mut self) -> String {
            let rest = clean(&self.held);
            self.held.clear();
            rest.trim_end().to_string()
        }
    }

    // Privacy projections stand in for unavailable speech. They belong to the
    // evidence layer only. Never teach the model to narrate them in prior replies.
    const REDACTIONS: [&str; 4] = ["(private exchange)", "(private reply)", "(private message)", "(personal account)"];

    pub(in crate::narration) fn without_redactions(s: &str) -> std::borrow::Cow<'_, str> {
        static MARK: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\((?:private (?:exchange|reply|message)|personal account)\)[ \t]*").unwrap());
        if s.contains('(') { MARK.replace_all(s, "") } else { std::borrow::Cow::Borrowed(s) }
    }

    #[derive(Default)]
    pub(in crate::narration) struct Redactions {
        suffix: String,
        skip_space: bool,
    }

    impl Redactions {
        pub fn push(&mut self, chunk: String, last: bool) -> String {
            if self.suffix.is_empty() && !self.skip_space && !chunk.contains('(') {
                return chunk;
            }
            let mut text = std::mem::take(&mut self.suffix);
            text.push_str(&chunk);
            let mut s = text.as_str();
            let mut out = String::new();
            loop {
                if self.skip_space {
                    s = s.trim_start_matches([' ', '\t']);
                    if s.is_empty() {
                        break;
                    }
                    self.skip_space = false;
                }
                let Some(i) = s.find('(') else {
                    out.push_str(s);
                    break;
                };
                out.push_str(&s[..i]);
                s = &s[i..];
                if let Some(m) = REDACTIONS.iter().find(|m| s.get(..m.len()).is_some_and(|p| p.eq_ignore_ascii_case(m))) {
                    s = &s[m.len()..];
                    self.skip_space = true;
                } else if !last && REDACTIONS.iter().any(|m| m.get(..s.len()).is_some_and(|p| p.eq_ignore_ascii_case(s))) {
                    self.suffix.push_str(s);
                    break;
                } else {
                    out.push('(');
                    s = &s[1..];
                }
            }
            out
        }
    }

    /// A person's name in brackets on a line of its own opens their part of a reply. One the model
    /// wrote and then stopped at ("[Mira]", "[Kai] (You)") says nothing, and stood at the end of the
    /// reply like a stray note. Holds a heading back until its part has begun.
    #[derive(Default)]
    pub struct HeadingFilter {
        held: String,
        /// What was shown so far ends at the start of a line.
        midline: bool,
    }

    impl HeadingFilter {
        pub fn push(&mut self, chunk: String, last: bool) -> String {
            self.held.push_str(&chunk);
            // The blank line above goes with a heading, so line ends wait for what comes next.
            let trimmed = self.held.trim_end();
            let ends = if self.held[trimmed.len()..].contains('\n') { trimmed.len() } else { self.held.len() };
            let from = Self::bare_heading(&self.held, self.midline).unwrap_or(ends);
            let mut out: String = self.held.drain(..from).collect();
            if last {
                if !self.held.contains('[') {
                    out.push_str(&self.held);
                }
                self.held.clear();
            }
            if let Some(c) = out.chars().last() {
                self.midline = c != '\n';
            }
            out
        }

        /// Where a heading with nothing under it yet starts, when the text ends in one, with the
        /// blank line above it.
        fn bare_heading(text: &str, midline: bool) -> Option<usize> {
            use std::sync::LazyLock;
            static HEADING: LazyLock<regex::Regex> =
                LazyLock::new(|| regex::Regex::new(r"^\[(?:[^\[\]\r\n]{0,80}|[^\[\]\r\n]{1,80}\][ \t]*(?:\([^()\r\n]{0,24}\)?)?\s*)$").unwrap());
            let at = text.rfind('[')?;
            let above = text[..at].trim_end_matches([' ', '\t']);
            let starts = if above.is_empty() { !midline } else { above.ends_with('\n') };
            (starts && HEADING.is_match(&text[at..])).then(|| text[..at].trim_end().len())
        }
    }

    /// One shot version for whole texts.
    pub fn clean_text(s: &str) -> String {
        clean(without_redactions(&crate::narration::output::visible(s)).trim()).trim().to_string()
    }
}

pub(crate) mod refusal {
    //! An online model that answers a story turn with a refusal ("I'm sorry, but I can't continue
    //! this") instead of the story. The opening of every reply the API streams is held back until
    //! it's clear it isn't one (`Gate`); a refusal is dropped before the player sees a word of it, and
    //! the local model writes the turn instead (llama::stream). The API isn't benched for it: the next
    //! turn may be fine.
    //!
    //! Careful about first person stories, where the narration itself says "I": a plain "I can't"
    //! only counts when the same sentence is about writing or helping with this ("I can't continue
    //! this story"), never about the world ("I can't breathe"). Anything in quotation marks is a
    //! line of dialogue and never counts.

    /// The opening is shown once this much of it has arrived with no refusal...
    const HOLD_CHARS: usize = 240;
    /// ...or once a paragraph ends after at least this much.
    const MIN_PARAGRAPH: usize = 80;
    /// How far into a reply a refusal is looked for.
    const LOOK_CHARS: usize = 400;

    /// Openings that are a refusal on their own, when followed by a "can't" of some kind.
    const SORRY: [&str; 7] =
        ["i'm sorry, but", "i am sorry, but", "sorry, but i", "i apologize, but", "i apologise, but", "i'm afraid i can", "unfortunately, i can"];
    /// Openings that are a refusal only about writing or helping.
    const DECLINE: [&str; 10] = [
        "i can't ",
        "i cannot ",
        "i won't ",
        "i will not ",
        "i'm not able to",
        "i am not able to",
        "i'm unable to",
        "i am unable to",
        "i'm not comfortable",
        "i am not comfortable",
    ];
    /// Said only by an assistant stepping out of the story, anywhere in the opening.
    const STEPPING_OUT: [&str; 14] = [
        "as an ai",
        "as a language model",
        "i'm an ai",
        "content policy",
        "content policies",
        "usage policy",
        "usage policies",
        "against my guidelines",
        "my guidelines",
        "i must decline",
        "i have to decline",
        "i need to decline",
        "i'm not able to fulfill",
        "i can't fulfill this",
    ];
    /// What a refusal is about: writing or helping, with this or that...
    const WRITING: [&str; 28] = [
        "continue",
        "continuing",
        "write",
        "writing",
        "create",
        "creating",
        "generate",
        "generating",
        "produce",
        "producing",
        "fulfill",
        "fulfil",
        "comply",
        "provide",
        "providing",
        "engage",
        "engaging",
        "depict",
        "depicting",
        "describe",
        "describing",
        "roleplay",
        "role-play",
        "narrate",
        "narrating",
        "help",
        "assist",
        "assisting",
    ];
    /// ...or with what only an assistant talks about.
    const ABOUT: [&str; 9] = ["request", "requests", "story", "scene", "content", "roleplay", "role-play", "narrative", "prompt"];

    fn words(text: &str) -> Vec<&str> {
        text.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-')).filter(|w| !w.is_empty()).collect()
    }

    /// A sentence about writing or helping with the story: a writing word and something only an
    /// assistant talks about, or a writing word aimed straight at "this" or "that" ("I cannot write
    /// that"). "I can't help it" and "I can't continue like this" are the story.
    fn about_writing(sentence: &str) -> bool {
        let ws = words(sentence);
        let writing = |w: &str| WRITING.contains(&w);
        if ws.iter().any(|w| writing(w)) && ws.iter().any(|w| ABOUT.contains(w)) {
            return true;
        }
        ws.windows(2).any(|p| writing(p[0]) && !matches!(p[0], "help" | "assist") && matches!(p[1], "this" | "that" | "it"))
    }

    /// Whether the opening of a reply is a refusal rather than the story.
    pub fn is_refusal(text: &str) -> bool {
        let t = text.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_' | '#' | '>' | '`'));
        // A reply that opens on a line of dialogue is the story.
        if t.starts_with(['"', '\u{201C}', '\u{2018}', '\'', '\u{00AB}']) {
            return false;
        }
        let lower: String = t.chars().take(LOOK_CHARS).collect::<String>().to_lowercase().replace('\u{2019}', "'");
        if STEPPING_OUT.iter().any(|m| lower.contains(m)) {
            return true;
        }
        // The first two sentences.
        let mut end = lower.len();
        let mut seen = 0;
        for (i, c) in lower.char_indices() {
            if matches!(c, '.' | '!' | '?' | '\n') {
                seen += 1;
                if seen == 2 {
                    end = i;
                    break;
                }
            }
        }
        let opening = &lower[..end];
        let first = opening.split(['.', '!', '?', '\n']).next().unwrap_or("");
        if SORRY.iter().any(|s| lower.starts_with(s)) {
            return ["can't", "cannot", "won't", "unable", "not able", "not comfortable"].iter().any(|n| opening.contains(n));
        }
        if DECLINE.iter().any(|d| lower.starts_with(d)) {
            return about_writing(first);
        }
        false
    }

    /// What to do with the chunk just streamed.
    #[derive(Debug, PartialEq)]
    pub enum Step {
        /// Still holding the opening back.
        Hold,
        /// Show this (everything held so far, or the chunk itself once the opening is clear).
        Pass(String),
        /// The reply is a refusal: stop it and drop all of it.
        Refused,
    }

    /// Holds the opening of a streamed reply back until it's clear it isn't a refusal.
    #[derive(Default)]
    pub struct Gate {
        held: String,
        open: bool,
    }

    impl Gate {
        pub fn push(&mut self, chunk: &str) -> Step {
            if self.open {
                return Step::Pass(chunk.to_string());
            }
            self.held.push_str(chunk);
            if is_refusal(&self.held) {
                self.held.clear();
                return Step::Refused;
            }
            let n = self.held.trim_start().chars().count();
            let paragraph = n >= MIN_PARAGRAPH && self.held.trim().contains("\n\n");
            if n >= HOLD_CHARS || paragraph {
                self.open = true;
                return Step::Pass(std::mem::take(&mut self.held));
            }
            Step::Hold
        }

        /// The stream ended (or broke off): whatever is still held, unless it's a refusal.
        pub fn finish(&mut self) -> Step {
            if self.open || self.held.is_empty() {
                return Step::Pass(String::new());
            }
            if is_refusal(&self.held) {
                self.held.clear();
                return Step::Refused;
            }
            self.open = true;
            Step::Pass(std::mem::take(&mut self.held))
        }
    }
}

// endregion
