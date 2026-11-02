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
mod compose;
mod gguf;
#[cfg(test)]
mod lab;
mod llama;
mod profiles;
mod prompt;
mod queue;
mod sanitize;
mod story;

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
use crate::world::referee::Referee;
use crate::world::resolve::{Intent, Kind};
use crate::world::speech;
use crate::world::undo::{Fate, Live};
use crate::world::World;
use engine::{Engine, Paths, SLOT_BUILDER, SLOT_MISC, SLOT_NARRATOR};
use compose::{StoryIn, BOS, MODEL_OPEN};
use story::note_key;

/// The history window is rebuilt once the narrator prompt passes this many tokens...
const SOFT_LIMIT: usize = 28_000;
/// ...down to about this many, so the next rebuild is many turns away.
const TARGET: usize = 17_000;
/// EmbeddingGemma 2 output size.
const EMBED_DIMS: usize = 768;
/// Epilogues get room to breathe.
const EPILOGUE_TOKENS: u32 = 1600;

/// A std mutex that keeps working even if a thread panicked while holding it.
fn lock<T>(m: &StdMutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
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
    slot0: Mutex<Option<String>>,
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
    /// Who gets the GPU when.
    gpu: queue::Gpu,
    /// Places queued to be built ahead of the player, so each is only queued once.
    queued: StdMutex<std::collections::HashSet<(String, i64)>>,
}

/// Managed by Tauri. Holds the error if the engine could not start, so commands can report it.
pub struct AiState(pub Result<Arc<Ai>, String>);

impl AiState {
    fn get(&self) -> Result<Arc<Ai>, String> {
        self.0.clone()
    }
}

/// Clears the narrating flag however the narrator call ends.
struct Busy<'a>(&'a watch::Sender<bool>);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let _ = self.0.send(false);
    }
}

fn kv_file(chat: &str) -> String {
    let id: String = chat.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    format!("{id}.bin")
}

/// Token ids prose may never use (dashes, "<"), read from the model's vocab once and cached on disk.
fn load_bans(p: &Paths) -> Vec<u32> {
    let meta = fs::metadata(&p.narrator_model).ok();
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // "bans2": dashes and "<" (v1 was dashes only).
    let cache = p.data.join(format!("bans2-{len}-{mtime}.json"));
    if let Some(v) = fs::read_to_string(&cache).ok().and_then(|t| serde_json::from_str::<Vec<u32>>(&t).ok()) {
        return v;
    }
    match gguf::read_tokens(&p.narrator_model) {
        Ok(tokens) => {
            let ids = gguf::banned_token_ids(&tokens);
            story::write_atomic(&cache, &serde_json::to_string(&ids).unwrap_or_default());
            ids
        }
        Err(e) => {
            eprintln!("[ai] could not read the vocab for dash bans: {e}");
            Vec::new()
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

impl Ai {
    pub fn start(paths: Paths) -> Result<Arc<Ai>, String> {
        let engine = Engine::start(&paths)?;
        let (narrating, _) = watch::channel(false);
        let ai = Arc::new(Ai {
            stories: StdMutex::new(story::Stories::new(paths.stories_dir())),
            paths,
            engine,
            http: reqwest::Client::builder().pool_idle_timeout(Duration::from_secs(90)).build().map_err(|e| e.to_string())?,
            bans: OnceCell::new(),
            tokens: StdMutex::new(HashMap::new()),
            jobs: StdMutex::new(HashMap::new()),
            active: StdMutex::new(HashMap::new()),
            seq: StdMutex::new(HashMap::new()),
            last_prompt: StdMutex::new(HashMap::new()),
            slot0: Mutex::new(None),
            narrating,
            worlds: StdMutex::new(HashMap::new()),
            dead: StdMutex::new(std::collections::HashSet::new()),
            directors: StdMutex::new(HashMap::new()),
            interpreter_warm: std::sync::atomic::AtomicBool::new(false),
            gpu: queue::Gpu::new(),
            queued: StdMutex::new(std::collections::HashSet::new()),
        });
        // Read the vocab while the model loads.
        let a = ai.clone();
        tauri::async_runtime::spawn(async move {
            a.bans().await;
        });
        Ok(ai)
    }

    async fn bans(&self) -> &Vec<u32> {
        self.bans
            .get_or_init(|| async {
                let p = self.paths.clone();
                tauri::async_runtime::spawn_blocking(move || load_bans(&p)).await.unwrap_or_default()
            })
            .await
    }

    async fn tokens(&self, text: &str) -> usize {
        let h = story::hash(text);
        if let Some(n) = lock(&self.tokens).get(&h) {
            return *n;
        }
        let n = llama::count_tokens(&self.http, &self.engine.narrator, text).await.unwrap_or(text.len() / 3);
        let mut map = lock(&self.tokens);
        if map.len() > 50_000 {
            map.clear();
        }
        map.insert(h, n);
        n
    }

    /// Counts tokens for many segments at once, so resuming a long story doesn't wait on hundreds of
    /// sequential calls.
    async fn prefetch_tokens(&self, segs: &[String]) {
        use futures_util::stream::{self, StreamExt};
        let missing: Vec<&String> = {
            let map = lock(&self.tokens);
            segs.iter().filter(|s| !map.contains_key(&story::hash(s))).collect()
        };
        stream::iter(missing)
            .for_each_concurrent(8, |s| async move {
                self.tokens(s).await;
            })
            .await;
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
    /// SOFT_LIMIT, then cuts back to about TARGET in one go, starting on a player turn.
    async fn window(&self, s: &StoryIn, sys_tokens: usize) -> usize {
        let h = &s.history;
        let n = h.len();
        if n == 0 {
            return 0;
        }
        let (segs, saved) = {
            let mut st = lock(&self.stories);
            let state = st.get(&s.chat_id);
            (h.iter().map(|m| story::render(m, state)).collect::<Vec<_>>(), state.epoch_start.clone())
        };
        // Count tokens up front for everything the window could reach (4 chars per token is generous).
        let mut chars = 0usize;
        let reach = (0..n)
            .rev()
            .find(|&i| {
                chars += segs[i].len();
                chars > SOFT_LIMIT * 4
            })
            .unwrap_or(0);
        self.prefetch_tokens(&segs[reach..]).await;
        if let Some(i) = saved.and_then(|id| h.iter().position(|m| m.id == id)) {
            let mut total = sys_tokens;
            let mut over = false;
            for seg in &segs[i..] {
                total += self.tokens(seg).await;
                if total > SOFT_LIMIT {
                    over = true;
                    break;
                }
            }
            if !over {
                return i;
            }
        }
        let mut total = sys_tokens;
        let mut start = n;
        while start > 0 {
            let t = self.tokens(&segs[start - 1]).await;
            if total + t > TARGET && start < n {
                break;
            }
            total += t;
            start -= 1;
        }
        if start > 0 {
            if let Some(j) = (start..n).find(|&j| h[j].role == "player") {
                start = j;
            }
        }
        let mut st = lock(&self.stories);
        st.get(&s.chat_id).epoch_start = Some(h[start].id.clone());
        st.save(&s.chat_id);
        start
    }

    /// The narrator prompt: instructions and card, the history window, then how it ends.
    /// `outcome` is what the referee resolved for the newest player message; it opens that
    /// turn's GM note the first time the note is made.
    async fn narrator_prompt(&self, s: &StoryIn, open: Open, outcome: Option<&str>) -> String {
        let sys = compose::turn("system", &compose::narrator_system(s));
        let sys_t = self.tokens(&sys).await;
        let start = self.window(s, sys_t).await;
        let h = &s.history;
        let mut st = lock(&self.stories);
        let state = st.get(&s.chat_id);
        if open == Open::Reply {
            if let Some(last) = h.last().filter(|m| m.role == "player" && !m.afterword) {
                let key = note_key(last);
                if !state.notes.contains_key(&key) {
                    let mut note = story::make_note(s, state, start, h.len() - 1);
                    if let Some(o) = outcome.map(str::trim).filter(|o| !o.is_empty()) {
                        note.text = if note.text.is_empty() { o.to_string() } else { format!("{o}\n{}", note.text) };
                    }
                    state.notes.insert(key, note);
                }
            }
        }
        let mut p = String::with_capacity(64 * 1024);
        p.push_str(BOS);
        p.push_str(&sys);
        if h.get(start).is_some_and(|m| m.role != "player" && !m.epilogue && !m.opening) {
            p.push_str(&compose::story_start());
        }
        for m in &h[start.min(h.len())..] {
            p.push_str(&story::render(m, state));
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
                p.push_str(&compose::epilogue_request());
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

    async fn save_slot(&self, chat: &str) {
        let file = kv_file(chat);
        match llama::slot_file(&self.http, &self.engine.narrator, SLOT_NARRATOR, "save", &file).await {
            Ok(()) => self.prune_kv(),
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
        files.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, p) in files.into_iter().skip(4) {
            let _ = fs::remove_file(p);
        }
    }

    /// Makes sure the narrator slot holds this story's cache: saves whoever was there, restores
    /// this story's saved cache if there is one.
    async fn claim_slot(&self, slot: &mut Option<String>, chat: &str) {
        if slot.as_deref() == Some(chat) {
            return;
        }
        if let Some(other) = slot.take() {
            self.save_slot(&other).await;
        }
        let file = kv_file(chat);
        if self.paths.kv_dir().join(&file).is_file() {
            if let Err(e) = llama::slot_file(&self.http, &self.engine.narrator, SLOT_NARRATOR, "restore", &file).await {
                eprintln!("[ai] slot restore failed, rebuilding: {e}");
            }
        }
        *slot = Some(chat.to_string());
    }

    pub async fn shutdown(&self) {
        let active: Vec<String> = lock(&self.active).values().cloned().collect();
        for j in active {
            self.cancel(&j);
        }
        let slot = tokio::time::timeout(Duration::from_secs(3), self.slot0.lock()).await;
        if let Ok(slot) = slot {
            if let Some(chat) = slot.clone() {
                let _ = tokio::time::timeout(Duration::from_secs(20), self.save_slot(&chat)).await;
            }
        }
        self.engine.stop();
    }

    /* World and memory */

    /// The story's world database, opened on first use. A deleted story stays deleted: opening
    /// its database would bring the file right back.
    fn world(&self, chat: &str) -> Result<Arc<StdMutex<World>>, String> {
        if lock(&self.dead).contains(chat) {
            return Err("the story was deleted".into());
        }
        let mut map = lock(&self.worlds);
        if let Some(w) = map.get(chat) {
            return Ok(w.clone());
        }
        let id: String = chat.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        let w = Arc::new(StdMutex::new(World::open(&self.paths.saves_dir().join(format!("{id}.db")))?));
        map.insert(chat.to_string(), w.clone());
        Ok(w)
    }

    fn fate(&self, chat: &str) -> Result<Fate, String> {
        let world = self.world(chat)?;
        let w = lock(&world);
        w.fate()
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
        let report = w.sync(&live, s.reroll_of.as_deref())?;
        for t in &report.undone {
            w.forget_turn(t)?;
        }
        if !report.undone.is_empty() || !report.stashed.is_empty() || !report.restored.is_empty() {
            eprintln!("[ai] world sync: undid {}, stashed {}, restored {}", report.undone.len(), report.stashed.len(), report.restored.len());
        }
        w.fate()
    }

    /// Stores the newest finished turn (player message plus narrator reply) in memory, and
    /// forgets turns whose messages were deleted. Skips itself if the story moved on meanwhile.
    async fn index_turn(&self, s: &StoryIn, seq: u64) -> Result<(), String> {
        let Some(reply) = s.history.last().filter(|m| m.role == "narrator") else { return Ok(()) };
        let narrator = compose::clean(&s.card.name);
        let mut text = String::new();
        if let Some(p) = s.history.iter().rev().nth(1).filter(|m| m.role == "player") {
            text += &format!("{}: {}\n\n", compose::clean(&s.player.name), compose::clean(&p.text));
        }
        text += &format!("{narrator}: {}", compose::clean(&reply.text));
        let v = retry3("memory embedding", || self.embed(std::slice::from_ref(&text), false)).await?.pop();
        if !self.is_current(&s.chat_id, seq) {
            return Ok(());
        }
        let world = self.world(&s.chat_id)?;
        let w = lock(&world);
        w.remember(&reply.id, "turn", &text, 1, None, v.as_deref())?;
        let alive: std::collections::HashSet<&str> = s.history.iter().map(|m| m.id.as_str()).collect();
        for t in w.memory_turns("turn")? {
            if !alive.contains(t.as_str()) {
                w.forget_turn(&t)?;
            }
        }
        Ok(())
    }

    /* The player's turn */

    /// A structured job: one model call, parsed into its answer type, all retried together. The
    /// body is rebuilt every attempt: the same seed would regenerate the same broken answer.
    async fn ask<T: serde::de::DeserializeOwned>(&self, prio: u8, label: &str, body: impl Fn() -> Value) -> Result<T, String> {
        retry3(label, || async {
            let text = self.gpu.run(prio, label, || llama::complete(&self.http, &self.engine.narrator, body())).await?;
            serde_json::from_str::<T>(text.trim()).map_err(|e| format!("{label} answer wasn't valid: {e}"))
        })
        .await
    }

    /* Story setup */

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
            if description.is_empty() {
                return Some(Ok(SheetIn { tier: 2, wealth: "modest".into(), ..Default::default() }));
            }
            Some(self.ask::<SheetIn>(prio, "crafter", || {
                profiles::data(SLOT_MISC, &compose::crafter_prompt(s, &player_name, &description), 600, 0.3, build::sheet_schema())
            }).await)
        };
        let start = async {
            if !needs_place || prompt::CARTOGRAPHER.trim().is_empty() {
                return None;
            }
            Some(self.ask::<build::StartIn>(prio, "cartographer start", || {
                profiles::data(SLOT_BUILDER, &compose::cartographer_start_prompt(s, &known), 1600, 0.6, build::start_schema())
            }).await)
        };
        let (sheet, start) = tokio::join!(sheet, start);
        let mut w = lock(&world);
        w.set_turn("", "")?;
        let mut referee = Referee::new();
        match sheet {
            Some(Ok(sh)) => w.apply_sheet(&mut referee, player, &sh)?,
            Some(Err(e)) => eprintln!("[ai] crafter gave up: {e}"),
            None => {}
        }
        if needs_place {
            match start {
                Some(Ok(st)) => {
                    w.apply_start(&mut referee, player, &st)?;
                }
                other => {
                    if let Some(Err(e)) = other {
                        eprintln!("[ai] cartographer start gave up, using a bare place: {e}");
                    }
                    let place = if s.card.kind == "character" { "The Current Scene".to_string() } else { compose::clean(&s.card.name) };
                    w.ensure_player(&player_name, &place)?;
                }
            }
        }
        eprintln!("[ai] story setup ({}ms): sheet {}, place {}", started.elapsed().as_millis(), needs_sheet, needs_place);
        Ok(())
    }

    /* Places */

    /// Fills in a place before the player gets there. Rust rolls what it may hold, the
    /// Cartographer fills it, and if it was built meanwhile (prefetch and arrival racing), the
    /// second build is dropped.
    async fn build_place(&self, s: &StoryIn, loc: i64, prio: u8) -> Result<(), String> {
        let world = self.world(&s.chat_id)?;
        let (brief, budget) = {
            let w = lock(&world);
            if w.is_built(loc)? {
                return Ok(());
            }
            let kind = w.location_kind(loc)?;
            (w.place_brief(loc)?, build::roll_budget(&mut Referee::new(), &kind, w.danger_of(loc)?))
        };
        let started = std::time::Instant::now();
        let b: build::BuildIn = self.ask(prio, "cartographer", || {
            profiles::data(SLOT_BUILDER, &compose::cartographer_build_prompt(s, &brief, &budget), 1400, 0.6, build::build_schema(&budget))
        }).await?;
        let mut w = lock(&world);
        w.set_turn("", "")?;
        let name = w.location_name(loc)?;
        if w.apply_build(&mut Referee::new(), loc, &b, &budget)? {
            eprintln!("[ai] built {name} ({}ms, {} people, {} things)", started.elapsed().as_millis(), b.people.len(), b.items.len() + b.features.len());
        }
        Ok(())
    }

    /// A journey beyond the exits: the road is laid if it isn't known yet, the referee walks it
    /// hour by hour, and whoever stops it, or the place at the end, is made right then.
    async fn journey(&self, s: &StoryIn, turn: &str, to_name: &str, method: &str) -> Result<Vec<String>, String> {
        let world = self.world(&s.chat_id)?;
        let (player, area, from, known, dest) = {
            let w = lock(&world);
            let p = w.player()?.ok_or("no player character")?;
            let loc = w.entity_location(p)?.ok_or("the player isn't anywhere")?;
            let area = w.area_of(loc)?;
            let dest = w.find_location(to_name)?.filter(|d| w.plan_travel(area, *d, crate::world::map::Method::Walk).ok().flatten().is_some());
            (p, area, w.place_brief(area)?, w.known_place_names(30)?, dest)
        };
        let dest = match dest {
            Some(d) => Some(d),
            None => {
                let j: build::JourneyIn = self.ask(queue::TURN, "cartographer journey", || {
                    profiles::data(SLOT_BUILDER, &compose::cartographer_journey_prompt(s, &from, to_name, method, &known), 700, 0.5, build::journey_schema())
                }).await?;
                let mut w = lock(&world);
                w.set_turn("", "")?;
                w.apply_journey(area, &j, method)?
            }
        };
        let player_name = lock(&world).body_name(player)?;
        let Some(dest) = dest else {
            return Ok(vec![format!("{player_name} wants to go to {}, but there's no such place they know of.", to_name.trim())]);
        };
        let out = {
            let mut w = lock(&world);
            w.set_turn(turn, "")?;
            let r = w.journey(&mut Referee::new(), player, dest, method);
            w.set_turn("", "")?;
            r?
        };
        let mut lines = out.lines;
        if let (Some(enc), Some(at)) = (out.encounter.as_ref(), out.at) {
            let brief = lock(&world).place_brief(at)?;
            match self.ask::<build::EncounterIn>(queue::TURN, "cartographer encounter", || {
                profiles::data(SLOT_BUILDER, &compose::cartographer_encounter_prompt(s, enc, &brief), 400, 0.6, build::encounter_schema(enc))
            }).await {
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
            if let Err(e) = self.build_place(s, dest, queue::TURN).await {
                eprintln!("[ai] couldn't build {to_name} on arrival: {e}");
            }
            let mut w = lock(&world);
            w.set_turn(turn, "")?;
            let eye = w.eye(player)?;
            let r = w.enter(&mut Referee::new(), dest, eye, false);
            w.set_turn("", "")?;
            r?;
        }
        Ok(lines)
    }

    /// The player takes in a place they're standing in that was just built: obvious things are
    /// seen, hidden ones get a perception roll.
    fn look_around(&self, chat: &str, loc: i64) -> Result<(), String> {
        let world = self.world(chat)?;
        let mut w = lock(&world);
        w.set_turn("", "")?;
        if let Some(p) = w.player()? {
            if w.entity_location(p)? == Some(loc) && w.is_built(loc)? {
                let eye = w.eye(p)?;
                w.enter(&mut Referee::new(), loc, eye, false)?;
            }
        }
        Ok(())
    }

    /// Builds the places the player could walk into next, one at a time, in the background,
    /// stepping aside whenever the player is taking a turn. The place they're standing in comes
    /// first if the story moved them somewhere new.
    async fn prefetch(self: Arc<Self>, s: StoryIn) {
        let Ok(world) = self.world(&s.chat_id) else { return };
        let (here, mut todo) = {
            let w = lock(&world);
            let Some(here) = w.player().ok().flatten().and_then(|p| w.entity_location(p).ok().flatten()) else { return };
            (here, w.unbuilt_exits(here).unwrap_or_default())
        };
        if !lock(&world).is_built(here).unwrap_or(true) {
            todo.insert(0, here);
        }
        for loc in todo {
            let key = (s.chat_id.clone(), loc);
            if !lock(&self.queued).insert(key.clone()) {
                continue;
            }
            // The player moved on: the next prefetch has the right places.
            let still_here = {
                let w = lock(&world);
                w.player().ok().flatten().and_then(|p| w.entity_location(p).ok().flatten()) == Some(here)
            };
            if still_here {
                match self.build_place(&s, loc, queue::PREFETCH).await {
                    Ok(()) if loc == here => {
                        let _ = self.look_around(&s.chat_id, here);
                    }
                    Ok(()) => {}
                    Err(e) => eprintln!("[ai] prefetch failed: {e}"),
                }
            }
            lock(&self.queued).remove(&key);
            if !still_here {
                return;
            }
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
    async fn resolve_turn(&self, s: &StoryIn) -> Result<Option<String>, String> {
        if prompt::INTERPRETER.trim().is_empty() {
            return Ok(None);
        }
        let Some(last) = s.history.last().filter(|m| m.role == "player" && !m.afterword && !m.text.trim().is_empty()) else { return Ok(None) };
        if lock(&self.stories).get(&s.chat_id).notes.contains_key(&note_key(last)) {
            return Ok(None);
        }
        let started = std::time::Instant::now();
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
        }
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
        let mut scene = lock(&world).scene()?;
        // Rust reads the dialogue; no AI does. Who it's aimed at comes from the names in it.
        let said = speech::spoken(&last.text);
        let names: Vec<&str> = scene.things.iter().filter(|t| t.kind == Kind::Person).map(|t| t.name.as_str()).collect();
        scene.speech_only = speech::only_speech(&last.text, &names);
        scene.spoke = !said.is_empty();
        scene.addressed = scene.find_addressee(&last.text);
        let choice = lock(&self.stories).get(&s.chat_id).choices.get(&story::choice_key(&last.text)).map(|c| c.pinned.clone());
        let (mut intent, source) = if let Some(p) = choice {
            (scene.unpin(&p), "director choice")
        } else if scene.speech_only {
            (Intent::default(), "words only")
        } else {
            let prompt = compose::interpreter_prompt(s, &scene.to_json(), &last.text);
            (self.ask::<Intent>(queue::TURN, "interpreter", || profiles::data(engine::SLOT_INTERPRETER, &prompt, 400, 0.1, scene.schema())).await?, "interpreter")
        };
        intent.say = said.join(" ");
        intent.normalize(&scene);
        // Walking into a place that isn't built yet (prefetch hasn't got to it): build it now.
        for a in intent.actions.iter().filter(|a| a.kind == "move") {
            if let Some(t) = a.target.and_then(|l| scene.thing(l)).filter(|t| t.kind == Kind::Exit) {
                if !lock(&world).is_built(t.id)? {
                    if let Err(e) = self.build_place(s, t.id, queue::TURN).await {
                        eprintln!("[ai] couldn't build {} before the player got there: {e}", t.name);
                    }
                }
            }
        }
        let mut resolution = {
            let mut w = lock(&world);
            w.set_turn(&last.id, "")?;
            let r = w.resolve_turn(&mut Referee::new(), &scene, &intent);
            w.set_turn("", "")?;
            r?
        };
        if let Some(t) = intent.travel.as_ref().filter(|_| !resolution.player_died) {
            match self.journey(s, &last.id, &t.to_name, &t.method).await {
                Ok(lines) => resolution.lines.extend(lines),
                Err(e) => eprintln!("[ai] journey failed: {e}"),
            }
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
                    let r = w.set_meta("scene_shown", &l.to_string());
                    w.set_turn("", "")?;
                    r?;
                    Some(w.scene_note(l)?)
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
        let mut note = resolution.note(&player_name);
        if let Some(sc) = scene_note {
            note = if note.is_empty() { sc } else { format!("{note}\n{sc}") };
        }
        Ok(Some(note))
    }

    /* Tracking */

    /// Runs the tracker on the newest narrator message, once per version: it proposes deltas,
    /// Rust checks them against the world, refusals go back with the reasons, up to three tries.
    /// A valid batch is applied under the message and its version, so undo and rerolls cover it.
    /// Does nothing until the tracker's instructions are written.
    async fn track(&self, s: &StoryIn, seq: u64) -> Result<(), String> {
        if prompt::TRACKER.trim().is_empty() {
            return Ok(());
        }
        let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword && !m.opening) else { return Ok(()) };
        let variant = story::variant(&reply.text);
        let marker = format!("tracked:{}", reply.id);
        let world = self.world(&s.chat_id)?;
        let (view, schema) = {
            let w = lock(&world);
            if w.meta(&marker)?.as_deref() == Some(variant.as_str()) {
                return Ok(());
            }
            let view = w.tracker_view()?;
            // Until the player is somewhere in the world there's nothing to track against.
            if view.here.is_none() {
                return Ok(());
            }
            // Ids in the answer are limited to the ones in this view.
            (serde_json::to_string(&view).map_err(|e| e.to_string())?, crate::world::delta::schema_for(&view))
        };
        let mut retry: Option<(String, String)> = None;
        let mut failed_calls = 0;
        for attempt in 1..=3 {
            let prompt = compose::tracker_prompt(s, &view, &reply.text, retry.as_ref().map(|(a, b)| (a.as_str(), b.as_str())));
            let body = profiles::data(engine::SLOT_TRACKER, &prompt, 700, 0.1, schema.clone());
            let text = match llama::complete(&self.http, &self.engine.narrator, body).await {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("[ai] tracker call failed (try {attempt}/3): {e}");
                    failed_calls += 1;
                    continue;
                }
            };
            let refused = match crate::world::delta::parse(&text) {
                Err(r) => r,
                Ok(deltas) => {
                    if !self.is_current(&s.chat_id, seq) {
                        return Ok(()); // the story moved on while we were thinking
                    }
                    let mut w = lock(&world);
                    w.set_turn(&reply.id, &variant)?;
                    // Quotes are checked against the narration without its dialogue: a change
                    // quoting what someone said is refused.
                    let result = w.apply_deltas(&deltas, &crate::world::speech::without(&reply.text)).and_then(|r| {
                        if r.is_ok() {
                            w.set_meta(&marker, &variant)?;
                        }
                        Ok(r)
                    });
                    w.set_turn("", "")?;
                    match result? {
                        Ok(n) => {
                            eprintln!("[ai] tracker applied {n} change(s){}", if deltas.is_empty() { String::new() } else { format!(": {}", deltas.iter().map(|d| d.label()).collect::<Vec<_>>().join("; ")) });
                            return Ok(());
                        }
                        Err(r) => r,
                    }
                }
            };
            eprintln!("[ai] tracker refused (try {attempt}/3): {}", refused.iter().map(|r| r.reason.as_str()).collect::<Vec<_>>().join("; "));
            let reasons = refused.iter().map(|r| format!("change {}: {}", r.index + 1, r.reason)).collect::<Vec<_>>().join("\n");
            retry = Some((text, reasons));
        }
        // The model itself couldn't be reached: that's a real failure, and the error card offers
        // a retry.
        if failed_calls == 3 {
            return Err("the tracker couldn't be reached".into());
        }
        // It kept proposing changes the world refuses. Nothing changes, the story carries on, and
        // this version isn't tracked again (deleting the message clears the mark).
        eprintln!("[ai] tracker gave up on this turn; the world stays as it was");
        if self.is_current(&s.chat_id, seq) {
            let mut w = lock(&world);
            w.set_turn(&reply.id, &variant)?;
            let marked = w.set_meta(&marker, &variant);
            w.set_turn("", "")?;
            marked?;
        }
        Ok(())
    }

    /* Embeddings, for memory and Codex search */

    pub async fn embed(&self, texts: &[String], query: bool) -> Result<Vec<Vec<f32>>, String> {
        self.engine.embedder.ready().await?;
        let mut out = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(16) {
            let input: Vec<String> = chunk
                .iter()
                .map(|t| {
                    let t = t.trim();
                    if query { format!("task: search result | query: {t}") } else { format!("title: none | text: {t}") }
                })
                .collect();
            for v in llama::embed(&self.http, &self.engine.embedder, &input).await? {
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
        self.bump(&chat);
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
            let _ = self.narrating.send(true);
            let _busy = Busy(&self.narrating);
            let fate = self.sync_world(story)?;
            self.claim_slot(&mut slot, &chat).await;
            // A new player message is interpreted and resolved first; the narrator then writes
            // from the outcome. The resolution may have killed the player, so fate is read again.
            let outcome = if open == Open::Reply { self.resolve_turn(story).await? } else { None };
            let fate = if outcome.is_some() { self.fate(&chat)? } else { fate };
            let built = std::time::Instant::now();
            let prompt = self.narrator_prompt(story, open, outcome.as_deref()).await;
            let build_ms = built.elapsed().as_millis();
            // Rerolls of the same turn get a little more heat so they don't land on the same lines.
            let rerolls = {
                let h = story::hash(&prompt);
                let mut m = lock(&self.last_prompt);
                let e = m.entry(chat.clone()).or_insert((0, 0));
                if e.0 == h { e.1 += 1 } else { *e = (h, 0) }
                e.1
            };
            let temperature = 1.0 + 0.05 * rerolls.min(2) as f32;
            let budget = if open == Open::Epilogue { EPILOGUE_TOKENS } else { profiles::reply_tokens(&story.profile.length) };
            let body = profiles::prose(SLOT_NARRATOR, &prompt, budget, temperature, &bans);
            let seed = body["seed"].clone();
            let mut filter = sanitize::DashFilter::default();
            let end = llama::stream(&self.http, &self.engine.narrator, body, &mut cancel, |t| {
                let out = filter.push(t);
                if !out.is_empty() {
                    let _ = on_text.send(out);
                }
            })
            .await?;
            let rest = filter.finish();
            if !rest.is_empty() {
                let _ = on_text.send(rest);
            }
            if let Some(t) = end.timings {
                eprintln!(
                    "[ai] narrator seed={seed} build={build_ms}ms cached={} new={} ({:.0}ms) gen={} ({:.1} t/s)",
                    t["cache_n"],
                    t["prompt_n"],
                    t["prompt_ms"].as_f64().unwrap_or(0.0),
                    t["predicted_n"],
                    t["predicted_per_second"].as_f64().unwrap_or(0.0)
                );
            }
            Ok(fate)
        }
        .await;
        self.done(job);
        self.release(&chat, job);
        result
    }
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

/// Streams the narrator's next message through `on_text`. Resolves with the story's fate (did
/// the player die) once the message is done.
#[tauri::command]
pub async fn ai_narrate(ai: State<'_, AiState>, story: StoryIn, job: String, on_text: Channel<String>) -> Result<Fate, String> {
    ai.get()?.narrate_job(&story, &job, Open::Reply, &on_text).await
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
    let per = match unit.as_str() {
        "hours" => 60,
        "days" => 1440,
        "weeks" => 10_080,
        "months" => 43_800,
        "years" => 525_600,
        "decades" => 5_256_000,
        _ => 52_560_000,
    };
    let minutes = (amount * per).min(1000 * 525_600);
    let elapsed = if amount == 1 { format!("1 {}", unit.trim_end_matches('s')) } else { format!("{amount} {unit}") };

    // The old story's world, brought up to date, then copied for the new life.
    {
        let _slot = ai.slot0.lock().await;
        ai.sync_world(&story)?;
    }
    let id: String = new_chat_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let path = ai.paths.saves_dir().join(format!("{id}.db"));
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

/// Called whenever the story on screen changes without the narrator writing: a message
/// finished, messages deleted, a version cycled, the story opened. Syncs the world to it,
/// processes it into the narrator slot so the next turn starts instantly, and indexes memory.
/// If a newer request arrives while this one waits, this one does nothing.
#[tauri::command]
pub async fn ai_prewarm(ai: State<'_, AiState>, story: StoryIn) -> Result<Fate, String> {
    let ai = ai.get()?;
    let chat = story.chat_id.clone();
    let seq = ai.bump(&chat);
    ai.engine.narrator.ready().await?;
    let mut slot = ai.slot0.lock().await;
    if !ai.is_current(&chat, seq) {
        return ai.fate(&chat);
    }
    // The next turn needs everything from here to the tracker; idle work waits for it.
    let prep = ai.gpu.hold(queue::PREP);
    let fate = ai.sync_world(&story)?;
    ai.claim_slot(&mut slot, &chat).await;
    let prompt = ai.narrator_prompt(&story, Open::None, None).await;
    let body = json!({ "prompt": prompt, "id_slot": SLOT_NARRATOR, "cache_prompt": true, "n_predict": 0 });
    if let Err(e) = llama::complete(&ai.http, &ai.engine.narrator, body).await {
        eprintln!("[ai] prewarm failed: {e}");
    }
    // The interpreter's instructions never change: process them into its own slot once, in the
    // background, so even the first turn of a session only pays for the new part.
    if !prompt::INTERPRETER.trim().is_empty() && !ai.interpreter_warm.swap(true, std::sync::atomic::Ordering::SeqCst) {
        let a = ai.clone();
        tauri::async_runtime::spawn(async move {
            let body = json!({ "prompt": compose::interpreter_prefix(), "id_slot": engine::SLOT_INTERPRETER, "cache_prompt": true, "n_predict": 0 });
            if let Err(e) = a.gpu.run(queue::WARM, "interpreter warmup", || llama::complete(&a.http, &a.engine.narrator, body.clone())).await {
                eprintln!("[ai] interpreter warmup failed: {e}");
                a.interpreter_warm.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        });
    }
    // A new story gets its player's sheet and its opening place before the first turn.
    if let Err(e) = ai.setup(&story, queue::PREP).await {
        eprintln!("[ai] story setup failed: {e}");
    }
    // Tracking happens before the slot is let go, so the next turn always sees its changes.
    let tracked = ai.track(&story, seq).await;
    let fate = if tracked.is_ok() { ai.fate(&chat).unwrap_or(fate) } else { fate };
    drop(prep);
    drop(slot);
    // The places the player could walk into next get built while they read and type.
    tauri::async_runtime::spawn(ai.clone().prefetch(story.clone()));
    // Memory indexing runs on the CPU embedder, off the narrator's path.
    let a = ai.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = a.index_turn(&story, seq).await {
            eprintln!("[ai] memory index failed: {e}");
        }
    });
    tracked.map(|_| fate)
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

/// Searches the story's memory (keywords and meaning, fused). `skip` holds message ids the
/// narrator can already see.
#[tauri::command]
pub async fn ai_recall(ai: State<'_, AiState>, chat_id: String, query: String, k: usize, skip: Vec<String>) -> Result<Vec<crate::world::memory::Hit>, String> {
    let ai = ai.get()?;
    let v = ai.embed(std::slice::from_ref(&query), true).await?.pop();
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
        let body = profiles::data_prose(SLOT_MISC, &compose::director_prompt(&story, &scene.to_json()), 1200, 1.0, schema, &bans);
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
            state.keep_choice(&t, scene.pin(&intent));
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
    let budget = (passage.selected.len() / 2 + 96).clamp(64, 1400) as u32;
    let mut body = profiles::prose(SLOT_MISC, &prompt, budget, 0.8, &bans);
    body["stop"] = json!(["<turn|>", "<|turn>", "</rewrite>", "<rewrite>"]);
    let text = llama::complete(&ai.http, &ai.engine.narrator, body).await?;
    let mut out = sanitize::clean_text(&text);
    // The model sometimes wraps the answer in quotes the original didn't have.
    let sel = passage.selected.trim();
    let quoted = |s: &str| (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\u{201C}') && s.ends_with('\u{201D}'));
    if quoted(&out) && !quoted(sel) && out.chars().count() > 2 {
        let mut c = out.chars();
        c.next();
        c.next_back();
        out = c.as_str().trim().to_string();
    }
    Ok(if out.is_empty() { passage.selected } else { out })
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

/// A story was deleted: stop its jobs and remove everything kept for it on disk (world save,
/// saved cache, notes), so nothing is left behind.
#[tauri::command]
pub async fn ai_story_delete(ai: State<'_, AiState>, chat_id: String) -> Result<(), String> {
    let ai = ai.get()?;
    if let Some(j) = lock(&ai.active).get(&chat_id).cloned() {
        ai.cancel(&j);
    }
    if let Some(j) = lock(&ai.directors).remove(&chat_id) {
        ai.cancel(&j);
    }
    // Everything still running for this story now sees itself as stale, and nothing new may
    // open the story's files again.
    let _ = ai.bump(&chat_id);
    lock(&ai.dead).insert(chat_id.clone());
    lock(&ai.queued).retain(|(c, _)| c != &chat_id);
    // Waits for anything still using the narrator slot, then lets the next story claim it fresh.
    let mut slot = ai.slot0.lock().await;
    if slot.as_deref() == Some(chat_id.as_str()) {
        *slot = None;
    }
    // Closes the database before removing its files.
    lock(&ai.worlds).remove(&chat_id);
    lock(&ai.stories).remove(&chat_id);
    lock(&ai.last_prompt).remove(&chat_id);
    // Background tasks let go of the database within moments of the bump above; Windows won't
    // delete a file a moment sooner, so keep trying briefly instead of leaving it behind.
    let kv = ai.paths.kv_dir().join(kv_file(&chat_id));
    let db = ai.paths.saves_dir().join(format!("{}.db", kv_file(&chat_id).trim_end_matches(".bin")));
    let paths = [
        kv,
        db.clone(),
        std::path::PathBuf::from(format!("{}-wal", db.display())),
        std::path::PathBuf::from(format!("{}-shm", db.display())),
    ];
    for _ in 0..12 {
        let busy = paths.iter().filter_map(|p| fs::remove_file(p).err()).any(|e| e.kind() != std::io::ErrorKind::NotFound);
        if !busy {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    for p in &paths {
        if let (Ok(meta), Err(_)) = (fs::metadata(p), fs::remove_file(p)) {
            eprintln!("[ai] could not remove {} ({} bytes) for the deleted story; delete it by hand", p.display(), meta.len());
        }
    }
    Ok(())
}
