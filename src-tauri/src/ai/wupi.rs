//! WUPI, the assistant cat in the bottom right corner, with tools.
//!
//! The assistant chat runs a small loop: the frontend sends the conversation so far, the model
//! answers with one JSON object (a short plan, then either tool calls or a reply), the frontend
//! runs the calls and sends their results back, and so on until WUPI replies. Rust builds every
//! token of the prompt and holds every answer to a schema made for this moment: each call is one
//! of the tools, with its fields, and every ref it names is one that exists right now. A tool or
//! a ref that isn't there can't be written at all.
//!
//! Tools that touch the library, settings or the screen run in the frontend, where those live.
//! Tools that reach into a story's world run here (`ai_wupi_tool`), as author's edits made with
//! the turn journal off (world/assist.rs). Every change hands back how to undo it.
//!
//! What WUPI can't do by construction: anything outside its tools. No files, no shell, nothing
//! that could break the app. Deleting asks the user first (the frontend shows the question).

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tauri::State;

use super::{compose, engine, llama, lock, profiles, prompt, queue, sanitize, Ai, AiState};
use crate::world::assist::{self, AFFECTION, FEAR, GREED, HONESTY, TRUST};
use crate::world::{clock, memory, threads, words};

/// The conversation is cut from the front, a whole exchange at a time, past this many characters
/// (about 12K tokens), so a long chat never crowds the shared cache.
const MAX_CHARS: usize = 44_000;
/// Room for one answer: a whole card written into a call fits.
const ANSWER_TOKENS: u32 = 2400;
/// Tools per answer.
const MAX_CALLS: usize = 6;
/// Thinking at the start of a request. Measured on the lab's two requests (2026-11-18): 124 to
/// 314 tokens, 2.6 to 7.2 s, always closed on its own; the cap only stops a ramble.
const THINK_TOKENS: u32 = 400;
/// Thinking again after a call failed: just enough to see what went wrong.
const RETHINK_TOKENS: u32 = 200;
/// Help topics brought in with one message.
const MAX_HELP: usize = 2;

/// Where the user is when they write.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct NowIn {
    #[serde(default)]
    pub page: String,
    #[serde(default)]
    pub user: String,
    /// The open story's ref, its card's name and who it's played as.
    #[serde(default)]
    pub story: Option<String>,
    #[serde(default)]
    pub story_card: Option<String>,
    #[serde(default)]
    pub playing_as: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct MsgIn {
    /// "user", "model" (its JSON answer, exactly as written) or "results".
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub now: Option<NowIn>,
    /// User turns: the <help> found for it, once found (empty when nothing fit). Sent back every
    /// step, so the turn renders the same and the cache holds.
    #[serde(default)]
    pub help: Option<String>,
    /// Model turns: what it thought before answering, if it did.
    #[serde(default)]
    pub thought: Option<String>,
}

/// Every ref that exists right now, so the schema can allow exactly those.
#[derive(Deserialize, Default)]
pub struct RefsIn {
    #[serde(default)]
    pub cards: Vec<String>,
    /// Solo Characters: the only cards a Group can take as members.
    #[serde(default)]
    pub solo: Vec<String>,
    #[serde(default)]
    pub codex: Vec<String>,
    #[serde(default)]
    pub entries: Vec<String>,
    #[serde(default)]
    pub players: Vec<String>,
    #[serde(default)]
    pub stories: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WupiIn {
    pub messages: Vec<MsgIn>,
    #[serde(default)]
    pub refs: RefsIn,
    /// The loop's last step: only a reply is allowed.
    #[serde(default)]
    pub last_step: bool,
}

#[derive(Serialize)]
pub struct Step {
    /// The answer as the model wrote it, sent back as the model's turn next time so the cached
    /// prompt carries on exactly.
    raw: String,
    /// What it thought first, to send back with the answer while the request lasts.
    thought: Option<String>,
    /// The <help> found for the newest user turn, when this step looked for it.
    help: Option<String>,
    plan: String,
    calls: Vec<Value>,
    reply: Option<String>,
}

/* Prompt */

/// Opens a model turn that thinks first (Gemma 4's thought channel).
const THINK_OPEN: &str = "<|turn>model\n<|channel>thought\n";

fn now_tag(n: &NowIn) -> String {
    let mut out = format!("<now page=\"{}\"", compose::attr(&n.page));
    if !n.user.trim().is_empty() {
        out += &format!(" user=\"{}\"", compose::attr(n.user.trim()));
    }
    if let Some(s) = &n.story {
        out += &format!(" open_story=\"{}\"", compose::attr(s));
        if let Some(c) = &n.story_card {
            out += &format!(" story_card=\"{}\"", compose::attr(c));
        }
        if let Some(p) = &n.playing_as {
            out += &format!(" playing_as=\"{}\"", compose::attr(p));
        }
    }
    out + "/>"
}

/// One message. `current` is true for the request being worked on (after the newest user
/// message): only its model turns keep their thoughts, as Gemma 4's template does. Earlier ones
/// keep the empty thought block they'd have had without thinking.
fn render(m: &MsgIn, current: bool) -> String {
    match m.role.as_str() {
        "model" => match m.thought.as_deref().map(str::trim).filter(|t| current && !t.is_empty()) {
            Some(t) => format!("{THINK_OPEN}{}\n<channel|>{}<turn|>\n", compose::clean(t), compose::clean(&m.text)),
            None => compose::model_turn(&m.text),
        },
        "results" => compose::turn("user", &format!("<results>\n{}\n</results>", compose::clean(&m.text))),
        _ => {
            let now = m.now.as_ref().map(now_tag).unwrap_or_default();
            let help = m.help.as_deref().map(str::trim).filter(|h| !h.is_empty()).map(|h| format!("{h}\n")).unwrap_or_default();
            compose::turn("user", &format!("{now}\n{help}{}", compose::clean(&m.text)))
        }
    }
}

/// The prompt up to the model's turn: instructions, guide and tools (the same every time, so
/// they stay cached, with thinking switched on), then as much of the conversation as fits,
/// starting on something the user said.
pub(super) fn wupi_prompt(input: &WupiIn) -> String {
    let system = format!("<|think|>\n{}\n\n{}\n\n{}", prompt::WUPI, prompt::WUPI_GUIDE, prompt::WUPI_TOOLS);
    let last_user = input.messages.iter().rposition(|m| m.role == "user").unwrap_or(0);
    let parts: Vec<String> = input.messages.iter().enumerate().map(|(i, m)| render(m, i > last_user)).collect();
    let mut start = 0;
    let mut total: usize = parts.iter().map(String::len).sum();
    while total > MAX_CHARS && start < last_user {
        total -= parts[start].len();
        start += 1;
    }
    while start < last_user && input.messages[start].role != "user" {
        start += 1;
    }
    format!("{}{}{}", compose::BOS, compose::turn("system", &system), parts[start..].concat())
}

/// Whether this step thinks first: at the start of a request, and after a call failed.
fn thinks(input: &WupiIn) -> Option<u32> {
    if input.last_step {
        return None;
    }
    match input.messages.last() {
        Some(m) if m.role == "user" => Some(THINK_TOKENS),
        Some(m) if m.role == "results" && m.text.contains("\"ok\":false") => Some(RETHINK_TOKENS),
        _ => None,
    }
}

/* Help */

/// The help topics' vectors, made once (25 short texts on the CPU embedder).
static HELP_VECS: std::sync::Mutex<Option<Vec<Vec<f32>>>> = std::sync::Mutex::new(None);

/// How far above the average topic a topic must sit to come in by meaning alone, and with a
/// keyword hit. Measured on EmbeddingGemma 2 (2026-11-18, `real_help_finds_the_right_topics`):
/// the right topic sat 0.06 to 0.18 above the average of all topics, unrelated messages' best at
/// most 0.045. The narrator's bar (against plain story lines, `relevant`) let 2 of 10 app
/// questions through: app questions sit close to story sentences whatever they ask.
const HELP_GAP: f32 = 0.06;
const HELP_KEYWORD_GAP: f32 = 0.0;

/// Which help topics fit a message, best first: by keyword (whole words, ordinary endings) and by
/// meaning, fused, each one standing clear of the average topic (HELP_GAP). Topics already given
/// in this conversation (`given`) aren't given again.
pub(super) fn pick_help(text: &str, q: Option<&[f32]>, docs: Option<&[Vec<f32>]>, given: &str) -> Vec<usize> {
    let kw: Vec<usize> = prompt::WUPI_HELP.iter().map(|(_, keys, _)| keys.split(',').map(str::trim).filter(|k| !k.is_empty() && words::mentions(text, k)).count()).collect();
    let sims: Vec<Option<f32>> = (0..prompt::WUPI_HELP.len()).map(|i| Some(memory::cosine(q?, docs?.get(i)?))).collect();
    let rank = |score: &dyn Fn(usize) -> f32| -> Vec<usize> {
        let mut idx: Vec<usize> = (0..prompt::WUPI_HELP.len()).filter(|&i| score(i) > 0.0).collect();
        idx.sort_by(|&a, &b| score(b).partial_cmp(&score(a)).unwrap_or(std::cmp::Ordering::Equal));
        idx
    };
    let known: Vec<f32> = sims.iter().flatten().copied().collect();
    let mean = if known.is_empty() { 0.0 } else { known.iter().sum::<f32>() / known.len() as f32 };
    let by_words = rank(&|i| kw[i] as f32);
    let by_meaning = rank(&|i| sims[i].map_or(0.0, |s| s + 1.0));
    let mut fused: Vec<(usize, f64)> = (0..prompt::WUPI_HELP.len())
        .map(|i| {
            let r = |list: &[usize]| list.iter().position(|&x| x == i).map_or(0.0, |p| 1.0 / (60.0 + p as f64 + 1.0));
            (i, r(&by_words) + r(&by_meaning))
        })
        .filter(|&(i, _)| {
            let fits = match sims[i] {
                Some(s) => s - mean >= if kw[i] > 0 { HELP_KEYWORD_GAP } else { HELP_GAP },
                None => kw[i] > 0,
            };
            fits && !given.contains(&format!("<help topic=\"{}\">", prompt::WUPI_HELP[i].0))
        })
        .collect();
    fused.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    fused.into_iter().take(MAX_HELP).map(|(i, _)| i).collect()
}

fn help_block(i: usize) -> String {
    let (title, _, text) = prompt::WUPI_HELP[i];
    format!("<help topic=\"{title}\">\n{text}\n</help>")
}

/// The help for the newest user message. Without the embedder, keywords alone.
async fn find_help(ai: &Ai, input: &WupiIn) -> String {
    let Some(text) = input.messages.last().map(|m| compose::clean(&m.text)) else { return String::new() };
    let given: String = input.messages.iter().filter_map(|m| m.help.as_deref()).collect();
    let q = ai.embed(std::slice::from_ref(&text), true).await.ok().and_then(|mut v| v.pop());
    let cached = HELP_VECS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let docs = match cached {
        Some(d) => Some(d),
        None if q.is_some() => {
            let list: Vec<(String, String)> = prompt::WUPI_HELP.iter().map(|(t, _, x)| (t.to_string(), x.to_string())).collect();
            match ai.embed_docs(&list).await {
                Ok(d) => {
                    *HELP_VECS.lock().unwrap_or_else(|e| e.into_inner()) = Some(d.clone());
                    Some(d)
                }
                Err(_) => None,
            }
        }
        None => None,
    };
    let picked = pick_help(&text, q.as_deref(), docs.as_deref(), &given);
    picked.into_iter().map(help_block).collect::<Vec<_>>().join("\n")
}

/// app_help: one topic, whole.
#[tauri::command]
pub fn ai_wupi_help(topic: String) -> Result<String, String> {
    let i = prompt::WUPI_HELP.iter().position(|(t, _, _)| t.eq_ignore_ascii_case(topic.trim())).ok_or_else(|| format!("there's no help topic {topic}"))?;
    Ok(prompt::WUPI_HELP[i].2.to_string())
}

/* Schema */

fn text() -> Value {
    json!({ "type": "string", "minLength": 1 })
}

fn texts() -> Value {
    json!({ "type": "array", "items": text() })
}

fn number() -> Value {
    json!({ "type": "integer", "minimum": 1 })
}

fn choice(values: &[&str]) -> Value {
    json!({ "enum": values })
}

fn refs(values: &[String]) -> Option<Value> {
    (!values.is_empty()).then(|| json!({ "enum": values }))
}

fn ref_list(values: &[String]) -> Option<Value> {
    refs(values).map(|r| json!({ "type": "array", "items": r }))
}

/// One tool: {"tool": name, "args": {...}}. Fields marked true are required.
fn tool(name: &str, fields: Vec<(&str, Option<Value>, bool)>) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for (key, schema, req) in fields {
        let Some(schema) = schema else { continue };
        props.insert(key.into(), schema);
        if req {
            required.push(key);
        }
    }
    json!({
        "type": "object",
        "properties": { "tool": { "const": name }, "args": { "type": "object", "properties": props, "required": required } },
        "required": ["tool", "args"]
    })
}

/// Every tool that can be called right now. A tool that needs a ref of a kind that doesn't exist
/// (no cards yet, no stories yet) is left out, so it can't be called.
pub(super) fn tools(r: &RefsIn) -> Vec<Value> {
    let o = |v: Value| Some(v);
    let card = refs(&r.cards);
    let codex = refs(&r.codex);
    let story = refs(&r.stories);
    let kind = choice(&["character", "scenario", "world"]);
    let cast = choice(&["solo", "group"]);
    let entry_new = json!({
        "type": "object",
        "properties": { "keywords": { "type": "array", "minItems": 1, "items": text() }, "description": text() },
        "required": ["keywords", "description"]
    });
    let mut t = vec![
        tool("list_cards", vec![("kind", o(kind.clone()), false)]),
        tool("create_card", vec![
            ("kind", o(kind.clone()), true),
            ("name", o(text()), true),
            ("description", o(text()), true),
            ("introductions", o(texts()), true),
            ("codex", ref_list(&r.codex), false),
            ("cast", o(cast.clone()), false),
            ("members", ref_list(&r.solo), false),
        ]),
        tool("list_codex", vec![]),
        tool("create_codex", vec![
            ("name", o(text()), true),
            ("entries", o(json!({ "type": "array", "minItems": 1, "items": entry_new.clone() })), true),
            ("attach_to", ref_list(&r.cards), false),
        ]),
        tool("list_player_cards", vec![]),
        tool("create_player_card", vec![("name", o(text()), true), ("description", o(text()), true)]),
        tool("get_settings", vec![]),
        tool("change_settings", vec![
            ("name", o(text()), false),
            ("pronouns", o(json!({ "type": "string" })), false),
            ("perspective", o(choice(&["first", "second", "third"])), false),
            ("tone", o(choice(&["light", "balanced", "dark"])), false),
            ("length", o(choice(&["short", "medium", "long"])), false),
            ("suggest_choices", o(json!({ "type": "boolean" })), false),
            ("message_style", o(choice(&["story", "bubbles"])), false),
            ("text_size", o(choice(&["small", "medium", "large"])), false),
            // Mirrors ACCENTS, STORY_TEXTS, DIALOGUES and BACKGROUNDS in src/lib/prefs.tsx.
            ("accent", o(choice(&["pink", "magenta", "lavender", "periwinkle", "sky", "mint", "peach", "butter"])), false),
            ("story_text", o(choice(&["soft", "bright", "warm", "cool", "tinted"])), false),
            ("dialogue", o(choice(&["card", "accent", "plain"])), false),
            ("background", o(choice(&["dim", "normal", "vivid"])), false),
            ("living_sky", o(json!({ "type": "boolean" })), false),
            ("reduce_motion", o(json!({ "type": "boolean" })), false),
            ("show_changes", o(json!({ "type": "boolean" })), false),
        ]),
        tool("go_to", vec![("page", o(choice(&["home", "explore", "cards", "codex", "saves", "player", "settings"])), true)]),
        tool("list_stories", vec![]),
        tool("write_turn", vec![("text", o(text()), true)]),
        tool("app_help", vec![("topic", o(json!({ "enum": prompt::WUPI_HELP.iter().map(|h| h.0).collect::<Vec<_>>() })), true)]),
    ];
    if let Some(c) = &card {
        t.extend([
            tool("read_card", vec![("card", o(c.clone()), true)]),
            tool("update_card", vec![
                ("card", o(c.clone()), true),
                ("name", o(text()), false),
                ("description", o(text()), false),
                ("introductions", o(texts()), false),
                ("add_introduction", o(text()), false),
                ("attach_codex", ref_list(&r.codex), false),
                ("detach_codex", ref_list(&r.codex), false),
                ("cast", o(cast.clone()), false),
                ("members", ref_list(&r.solo), false),
            ]),
            tool("delete_card", vec![("card", o(c.clone()), true)]),
            tool("open_card", vec![("card", o(c.clone()), true)]),
            tool("play_card", vec![("card", o(c.clone()), true), ("player", refs(&r.players), false)]),
        ]);
    }
    if let Some(x) = &codex {
        let edit = json!({
            "type": "object",
            "properties": { "entry": refs(&r.entries).unwrap_or(json!({ "type": "string" })), "keywords": { "type": "array", "minItems": 1, "items": text() }, "description": text() },
            "required": ["entry"]
        });
        t.extend([
            tool("read_codex", vec![("codex", o(x.clone()), true)]),
            tool("update_codex", vec![
                ("codex", o(x.clone()), true),
                ("name", o(text()), false),
                ("add_entries", o(json!({ "type": "array", "items": entry_new })), false),
                ("edit_entries", refs(&r.entries).map(|_| json!({ "type": "array", "items": edit })), false),
                ("remove_entries", ref_list(&r.entries), false),
            ]),
            tool("delete_codex", vec![("codex", o(x.clone()), true)]),
        ]);
    }
    if let Some(p) = refs(&r.players) {
        t.extend([
            tool("update_player_card", vec![("player", o(p.clone()), true), ("name", o(text()), false), ("description", o(text()), false)]),
            tool("delete_player_card", vec![("player", o(p), true)]),
        ]);
    }
    if let Some(s) = &story {
        let s = || o(s.clone());
        t.extend([
            tool("read_story", vec![("story", s(), true), ("last", o(json!({ "type": "integer", "minimum": 1, "maximum": 30 })), false)]),
            tool("open_story", vec![("story", s(), true)]),
            tool("delete_story", vec![("story", s(), true)]),
            tool("story_status", vec![("story", s(), true)]),
            tool("list_people", vec![("story", s(), true), ("scope", o(choice(&["known", "here", "all"])), true), ("search", o(text()), false)]),
            tool("read_person", vec![("story", s(), true), ("person", o(number()), true)]),
            tool("change_person", vec![
                ("story", s(), true),
                ("person", o(number()), true),
                ("name", o(text()), false),
                ("description", o(text()), false),
                ("personality", o(text()), false),
                ("goals", o(texts()), false),
                ("doing", o(text()), false),
                ("feels", o(text()), false),
                ("intends", o(json!({ "type": "string" })), false),
                ("remember", o(text()), false),
                ("trust", o(choice(&assist::words(&TRUST))), false),
                ("affection", o(choice(&assist::words(&AFFECTION))), false),
                ("fear", o(choice(&assist::words(&FEAR))), false),
                ("honesty", o(choice(&assist::words(&HONESTY))), false),
                ("greed", o(choice(&assist::words(&GREED))), false),
                ("hostile", o(json!({ "type": "boolean" })), false),
            ]),
            tool("search_memory", vec![("story", s(), true), ("query", o(text()), true)]),
            tool("add_memory", vec![("story", s(), true), ("text", o(text()), true)]),
            tool("edit_memory", vec![("story", s(), true), ("memory", o(number()), true), ("text", o(text()), true)]),
            tool("forget_memory", vec![("story", s(), true), ("memory", o(number()), true)]),
            tool("add_thread", vec![
                ("story", s(), true),
                ("kind", o(choice(&threads::KINDS)), true),
                ("text", o(text()), true),
                ("who", o(json!({ "type": "string" })), false),
                ("due_hours", o(json!({ "type": "integer", "minimum": 0, "maximum": 8760 })), false),
            ]),
            tool("settle_thread", vec![("story", s(), true), ("thread", o(number()), true), ("status", o(choice(&threads::STATUSES)), true), ("note", o(json!({ "type": "string" })), false)]),
            tool("give_item", vec![
                ("story", s(), true),
                ("name", o(text()), true),
                ("count", o(json!({ "type": "integer", "minimum": 1, "maximum": 999 })), false),
                ("description", o(json!({ "type": "string" })), false),
            ]),
            tool("take_item", vec![("story", s(), true), ("item", o(number()), true), ("count", o(number()), false)]),
            tool("change_money", vec![("story", s(), true), ("direction", o(choice(&["give", "take"])), true), ("amount", o(number()), true), ("coin", o(text()), true)]),
        ]);
    }
    t
}

/// One answer: a plan, then calls or a reply. On the loop's last step, only a reply.
pub(super) fn schema(r: &RefsIn, last_step: bool) -> Value {
    let plan = json!({ "type": "string", "minLength": 1, "maxLength": 240 });
    let reply = json!({
        "type": "object",
        "properties": { "plan": plan, "reply": { "type": "string", "minLength": 1 } },
        "required": ["plan", "reply"]
    });
    if last_step {
        return reply;
    }
    let calls = json!({
        "type": "object",
        "properties": { "plan": plan, "calls": { "type": "array", "minItems": 1, "maxItems": MAX_CALLS, "items": { "anyOf": tools(r) } } },
        "required": ["plan", "calls"]
    });
    json!({ "anyOf": [calls, reply] })
}

/* Commands */

/// One step of the assistant's loop. `job` lets the chat's stop button cancel it.
#[tauri::command]
pub async fn ai_wupi(ai: State<'_, AiState>, mut input: WupiIn, job: String) -> Result<Step, String> {
    let ai = ai.get()?;
    let mut cancel = ai.job(&job);
    let result = async {
        ai.engine.narrator.ready().await?;
        // Help for a new message is found while the narrator may still be writing: it only
        // uses the CPU embedder.
        let mut help = None;
        if input.messages.last().is_some_and(|m| m.role == "user" && m.help.is_none()) {
            let h = find_help(&ai, &input).await;
            if let Some(m) = input.messages.last_mut() {
                m.help = Some(h.clone());
            }
            help = Some(h);
        }
        // A story reply being written finishes first; then WUPI goes ahead of anything in the
        // background, like any request the user is waiting on.
        ai.wait_narrator_idle().await;
        let bans = ai.bans().await.clone();
        let base = wupi_prompt(&input);
        // Thinking first, in a call of its own: grammar would hold the thought to the JSON too.
        // The answer's call then carries on from the same prompt, so the slot's cache holds.
        let mut thought = None;
        if let Some(cap) = thinks(&input) {
            let mut body = profiles::prose(engine::SLOT_WUPI, &format!("{base}{THINK_OPEN}"), cap, 0.7, &bans);
            body["stop"] = json!(["<channel|>", "<turn|>", "<|turn>"]);
            let started = std::time::Instant::now();
            let (text, cut) = tokio::select! {
                r = ai.gpu.run(queue::TURN, "wupi thinking", || llama::complete_full(&ai.http, &ai.engine.narrator, body.clone())) => r?,
                _ = &mut cancel => return Err("stopped".to_string()),
            };
            let t = compose::clean(&text);
            eprintln!("[ai] wupi thought {} chars in {}ms{}", t.len(), started.elapsed().as_millis(), if cut { " (cut at the cap)" } else { "" });
            thought = Some(t).filter(|t| !t.is_empty());
        }
        let prompt = match &thought {
            Some(t) => format!("{base}{THINK_OPEN}{t}\n<channel|>"),
            None => format!("{base}{}", compose::MODEL_OPEN),
        };
        let body = profiles::data_prose(engine::SLOT_WUPI, &prompt, ANSWER_TOKENS, 0.7, schema(&input.refs, input.last_step), &bans);
        let (v, raw) = tokio::select! {
            r = ai.ask_text::<Value>(queue::TURN, "wupi", || body.clone()) => r?,
            _ = &mut cancel => return Err("stopped".to_string()),
        };
        let calls: Vec<Value> = v["calls"].as_array().cloned().unwrap_or_default().into_iter().take(MAX_CALLS).collect();
        let reply = v["reply"].as_str().map(sanitize::clean_text).filter(|t| !t.trim().is_empty());
        Ok(Step { raw: raw.trim().to_string(), thought, help, plan: v["plan"].as_str().unwrap_or("").to_string(), calls, reply })
    }
    .await;
    ai.done(&job);
    result
}

fn int(args: &Value, key: &str) -> Result<i64, String> {
    args.get(key).and_then(Value::as_i64).ok_or_else(|| format!("{key} is missing"))
}

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or("")
}

/// One tool inside a story's world. Returns {"result", "undo"}: undo is the list of calls (to
/// this same command) that take the change back, newest first. Tools starting with "_" are only
/// for Undo.
#[tauri::command]
pub async fn ai_wupi_tool(ai: State<'_, AiState>, chat_id: String, tool: String, args: Value) -> Result<Value, String> {
    let ai = ai.get()?;
    let id: String = chat_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    if !ai.paths.saves_dir().join(format!("{id}.db")).is_file() {
        return Err("this story hasn't been played yet, so its world doesn't exist until it's opened".into());
    }
    // The embedder works outside the world's lock.
    let vec_for = |text: String, query: bool| {
        let ai = ai.clone();
        async move {
            match ai.embed(std::slice::from_ref(&text), query).await {
                Ok(mut v) => v.pop(),
                Err(e) => {
                    eprintln!("[ai] wupi embedding failed, words only: {e}");
                    None
                }
            }
        }
    };
    let vec = match tool.as_str() {
        "search_memory" => vec_for(str_arg(&args, "query").to_string(), true).await,
        "add_memory" | "edit_memory" => vec_for(str_arg(&args, "text").trim().to_string(), false).await,
        _ => None,
    };
    let world = ai.world(&chat_id)?;
    let w = lock(&world);
    let undo = |t: &str, a: Value| json!([{ "tool": t, "args": a }]);
    let out = match tool.as_str() {
        "story_status" => json!({ "result": w.wupi_status()? }),
        "list_people" => json!({ "result": w.wupi_people(str_arg(&args, "scope"), str_arg(&args, "search"))? }),
        "read_person" => json!({ "result": w.wupi_person(int(&args, "person")?)? }),
        "change_person" => {
            let person = int(&args, "person")?;
            let out = w.wupi_change_person(person, &args)?;
            let mut back = out["before"].clone();
            back["person"] = json!(person);
            let name = w.wupi_person(person)?["name"].clone();
            json!({ "result": { "person": person, "name": name, "changed": out["changed"] }, "undo": undo("change_person", back) })
        }
        "search_memory" => {
            let hits = w.recall(str_arg(&args, "query"), vec.as_deref(), 10, &Default::default())?;
            let list: Vec<Value> = hits
                .into_iter()
                .map(|h| json!({ "memory": h.id, "text": memory::clip(&h.text, 500), "when": clock::describe(h.at), "where": h.place, "added_by_hand": h.kind == "fact" }))
                .collect();
            json!({ "result": list })
        }
        "add_memory" => {
            let id = w.untracked(|w| w.wupi_add_memory(str_arg(&args, "text"), vec.as_deref()))?;
            json!({ "result": { "memory": id }, "undo": undo("forget_memory", json!({ "memory": id })) })
        }
        "edit_memory" => {
            let id = int(&args, "memory")?;
            let old = w.untracked(|w| w.wupi_edit_memory(id, str_arg(&args, "text"), vec.as_deref()))?;
            json!({ "result": { "memory": id, "was": old }, "undo": undo("edit_memory", json!({ "memory": id, "text": old })) })
        }
        "forget_memory" => {
            let id = int(&args, "memory")?;
            let old = w.untracked(|w| w.wupi_forget_memory(id))?;
            json!({ "result": { "forgot": old }, "undo": undo("add_memory", json!({ "text": old })) })
        }
        "add_thread" => {
            let id = w.wupi_add_thread(str_arg(&args, "kind"), str_arg(&args, "text"), str_arg(&args, "who"), args.get("due_hours").and_then(Value::as_i64).unwrap_or(0))?;
            json!({ "result": { "thread": id }, "undo": undo("_remove_thread", json!({ "thread": id })) })
        }
        "settle_thread" => {
            let id = int(&args, "thread")?;
            let (status, note) = w.wupi_set_thread(id, str_arg(&args, "status"), str_arg(&args, "note"))?;
            json!({ "result": { "thread": id, "was": status }, "undo": undo("settle_thread", json!({ "thread": id, "status": status, "note": note })) })
        }
        "_remove_thread" => {
            w.wupi_remove_thread(int(&args, "thread")?)?;
            json!({ "result": "removed" })
        }
        "give_item" => {
            let count = args.get("count").and_then(Value::as_i64).unwrap_or(1);
            let id = w.wupi_give_item(str_arg(&args, "name"), count, str_arg(&args, "description"))?;
            json!({ "result": { "item": id }, "undo": undo("_delete_item", json!({ "item": id })) })
        }
        "take_item" => {
            let id = int(&args, "item")?;
            let out = w.wupi_take_item(id, args.get("count").and_then(Value::as_i64))?;
            let back = json!({ "item": id, "row": out["row"], "whole": out["whole"] });
            json!({ "result": { "item": id, "name": out["name"], "taken": out["taken"], "left": out["left"] }, "undo": undo("_restore_item", back) })
        }
        "_delete_item" => {
            w.wupi_delete_item(int(&args, "item")?)?;
            json!({ "result": "removed" })
        }
        "_restore_item" => {
            let id = w.wupi_restore_item(int(&args, "item")?, &args["row"], args["whole"].as_bool().unwrap_or(true))?;
            json!({ "result": { "item": id } })
        }
        "change_money" => {
            let give = str_arg(&args, "direction") != "take";
            let amount = int(&args, "amount")?;
            let coin = str_arg(&args, "coin");
            let purse = w.wupi_money(give, amount, coin)?;
            let back = json!({ "direction": if give { "take" } else { "give" }, "amount": amount, "coin": coin });
            json!({ "result": { "purse_now": purse }, "undo": undo("change_money", back) })
        }
        other => return Err(format!("there's no story tool called {other}")),
    };
    Ok(out)
}

/// The prompt lab's WUPI requests, each a message that needs tools, in a library with a few
/// things in it: one about the library ("wupi"), one about the open story's world ("wupi-story").
#[cfg(test)]
pub(super) fn lab_requests(bans: &[u32]) -> Vec<(&'static str, Value)> {
    let refs = || RefsIn {
        cards: vec!["card1".into(), "card2".into()],
        solo: vec!["card2".into()],
        codex: vec!["codex1".into()],
        entries: vec!["entry1".into()],
        stories: vec!["story1".into()],
        ..Default::default()
    };
    let ask = |text: &str, now: NowIn| {
        let input = WupiIn { messages: vec![MsgIn { role: "user".into(), text: text.into(), now: Some(now), ..Default::default() }], refs: refs(), last_step: false };
        profiles::data_prose(engine::SLOT_WUPI, &format!("{}{}", wupi_prompt(&input), compose::MODEL_OPEN), ANSWER_TOKENS, 0.7, schema(&input.refs, false), bans)
    };
    vec![
        ("wupi", ask("hiii wupi! can you make my world's magic system something the AI always knows about? it runs on debts owed to the river gods", NowIn { page: "cards".into(), user: "Wren".into(), ..Default::default() })),
        (
            "wupi-story",
            ask(
                "oda the innkeeper is way too nice to me for someone i robbed. make her hold a grudge and remember that i stole from her till",
                NowIn { page: "story".into(), user: "Wren".into(), story: Some("story1".into()), story_card: Some("Harrowmere".into()), playing_as: Some("Wren".into()) },
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: &str, text: &str) -> MsgIn {
        MsgIn { role: role.into(), text: text.into(), now: (role == "user").then(|| NowIn { page: "home".into(), user: "Wren".into(), ..Default::default() }), ..Default::default() }
    }

    #[test]
    fn the_prompt_carries_on_from_the_last_answer_and_starts_on_the_user() {
        let input = WupiIn {
            messages: vec![msg("user", "list my cards"), msg("model", "{\"plan\":\"look\",\"calls\":[{\"tool\":\"list_cards\",\"args\":{}}]}"), msg("results", "{\"ok\":true}")],
            refs: RefsIn::default(),
            last_step: false,
        };
        let p = wupi_prompt(&input);
        assert!(p.starts_with("<bos><|turn>system\n<|think|>\nYou are WUPI"));
        assert!(p.contains("<|turn>user\n<now page=\"home\" user=\"Wren\"/>\nlist my cards<turn|>"));
        assert!(p.contains("<channel|>{\"plan\":\"look\""));
        assert!(p.ends_with("<results>\n{\"ok\":true}\n</results><turn|>\n"));

        let mut long = vec![msg("user", &"a".repeat(30_000)), msg("model", "{}"), msg("user", &"b".repeat(30_000)), msg("model", "{}"), msg("results", "{}")];
        long.push(msg("user", "and now?"));
        let p = wupi_prompt(&WupiIn { messages: long, refs: RefsIn::default(), last_step: false });
        assert!(!p.contains("aaaa"), "the oldest exchange is cut first");
        assert!(p.contains("bbbb"), "but no more than needed");
    }

    #[test]
    fn tools_need_something_to_point_at() {
        let names = |r: &RefsIn| -> Vec<String> { tools(r).iter().map(|t| t["properties"]["tool"]["const"].as_str().unwrap().to_string()).collect() };
        let empty = names(&RefsIn::default());
        assert!(empty.contains(&"create_card".to_string()));
        assert!(!empty.contains(&"read_card".to_string()), "no cards, nothing to read");
        assert!(!empty.iter().any(|n| n == "story_status"), "no stories, no world tools");
        let full = names(&RefsIn { cards: vec!["card1".into()], codex: vec!["codex1".into()], entries: vec!["entry1".into()], players: vec!["player1".into()], stories: vec!["story1".into()], ..Default::default() });
        // Every tool the prompt lists can be called once there's something to call it on, and
        // the prompt describes every tool the schema allows.
        for n in &full {
            assert!(prompt::WUPI_TOOLS.contains(&format!("- {n}")), "{n} isn't described in WUPI_TOOLS");
        }
        let listed = prompt::WUPI_TOOLS.lines().filter_map(|l| l.strip_prefix("- ")).map(|l| l.split([' ', ':']).next().unwrap().to_string()).count();
        assert_eq!(listed, full.len(), "WUPI_TOOLS and the schema list the same tools");
    }

    #[test]
    fn help_texts_follow_the_house_rules() {
        for (title, keys, text) in prompt::WUPI_HELP {
            for s in [*title, *keys, *text] {
                assert!(!s.contains(['\u{2014}', '\u{2013}']), "a dash in help {title}");
                for marker in ["e.g.", "for example", "for instance", "such as", "like \""] {
                    assert!(!s.to_lowercase().contains(marker), "{marker:?} in help {title}");
                }
            }
        }
        let titles: std::collections::HashSet<&str> = prompt::WUPI_HELP.iter().map(|h| h.0).collect();
        assert_eq!(titles.len(), prompt::WUPI_HELP.len(), "help titles are unique");
    }

    #[test]
    fn without_the_embedder_help_comes_by_keyword_and_only_once() {
        let title = |v: Vec<usize>| v.into_iter().map(|i| prompt::WUPI_HELP[i].0).collect::<Vec<_>>();
        assert_eq!(title(pick_help("how do I reroll a reply?", None, None, "")), vec!["Message Tools"]);
        assert!(title(pick_help("can I make a lorebook for my world's gods", None, None, "")).contains(&"Codex"));
        assert!(pick_help("make oda hate me", None, None, "").is_empty(), "nothing about the app, no help");
        let given = help_block(prompt::WUPI_HELP.iter().position(|h| h.0 == "Message Tools").unwrap());
        assert!(pick_help("reroll again?", None, None, &given).is_empty(), "already given in this chat");
    }

    #[test]
    fn thinking_starts_a_request_and_follows_a_failure() {
        let with = |msgs: Vec<MsgIn>, last_step: bool| thinks(&WupiIn { messages: msgs, refs: RefsIn::default(), last_step });
        assert_eq!(with(vec![msg("user", "hi")], false), Some(THINK_TOKENS));
        assert_eq!(with(vec![msg("user", "hi"), msg("model", "{}"), msg("results", "{\"tool\":\"x\",\"ok\":true}")], false), None);
        assert_eq!(with(vec![msg("user", "hi"), msg("model", "{}"), msg("results", "{\"tool\":\"x\",\"ok\":false,\"error\":\"no\"}")], false), Some(RETHINK_TOKENS));
        assert_eq!(with(vec![msg("user", "hi")], true), None, "the last step only replies");
        // The request's thoughts stay in the prompt; an earlier request's are dropped.
        let mut old = msg("model", "{\"a\":1}");
        old.thought = Some("old plan".into());
        let mut now = msg("model", "{\"b\":2}");
        now.thought = Some("new plan".into());
        let p = wupi_prompt(&WupiIn { messages: vec![msg("user", "one"), old, msg("user", "two"), now, msg("results", "{}")], refs: RefsIn::default(), last_step: false });
        assert!(!p.contains("old plan"));
        assert!(p.contains("<|turn>model\n<|channel>thought\n<channel|>{\"a\":1}<turn|>"));
        assert!(p.contains("<|turn>model\n<|channel>thought\nnew plan\n<channel|>{\"b\":2}<turn|>"));
    }

    /// Help found by meaning, against real EmbeddingGemma 2 vectors. Run with a standalone embedder:
    /// WUPI_EMBED_URL=http://127.0.0.1:8818 cargo test --lib real_help -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn real_help_finds_the_right_topics() {
        let url = std::env::var("WUPI_EMBED_URL").expect("set WUPI_EMBED_URL");
        let http = reqwest::Client::new();
        let embed = |texts: Vec<String>| {
            let (http, url) = (http.clone(), url.clone());
            async move {
                let v: Value = http.post(format!("{url}/v1/embeddings")).json(&json!({ "input": texts })).send().await.unwrap().json().await.unwrap();
                let mut d = v["data"].as_array().unwrap().clone();
                d.sort_by_key(|x| x["index"].as_u64().unwrap());
                d.iter().map(|d| d["embedding"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect::<Vec<f32>>()).collect::<Vec<_>>()
            }
        };
        let docs = embed(prompt::WUPI_HELP.iter().map(|(t, _, x)| format!("title: {t} | text: {x}")).collect()).await;
        let app_anchors = embed(
            ["Can you help me with something?", "Thanks, that's great!", "Hello, how are you?", "How does this work?", "Please do this for me.", "Change it for me.", "What do you think?", "I have a question."]
                .iter()
                .map(|t| format!("title: none | text: {t}"))
                .collect(),
        )
        .await;
        let cases: [(&str, &[&str]); 20] = [
            ("how do i bring my sillytavern cards over", &["Importing"]),
            ("can i use openrouter instead of my gpu", &["Online API"]),
            ("make the accent color mint", &["Settings"]),
            ("turn off the economy and the referee", &["Systems"]),
            ("how do i undo a reply i don't like", &["Message Tools"]),
            ("can i play as someone other than me", &["Player Cards"]),
            ("what happens if i rob a shop", &["Money and Ownership"]),
            ("does the world keep going when i'm not there", &["Worlds"]),
            ("write me a tavern keeper character with a dark past", &[]),
            ("add a memory that i owe the blacksmith 5 gold", &["Story Memory"]),
            ("how do i make the story less grim", &["Settings"]),
            ("why can't I bring back my dead character, this is unfair", &["Death"]),
            ("can the bad guys see me if i hide in the bushes", &["The World Engine"]),
            ("my npc friend keeps lying to me what do i do", &["People"]),
            ("is there a way to have a party of several characters talking at once", &["Characters and Groups"]),
            ("where did my stories go", &["Saves"]),
            ("how do spells work, do i need mana", &["Magic"]),
            ("it's so slow, is it using my graphics card?", &["Engine and Storage"]),
            ("make oda hate me", &[]),
            ("thanks wupi you're the best", &["WUPI"]),
        ];
        let mut misses = 0;
        for (q, want) in cases {
            let v = embed(vec![format!("task: search result | query: {q}")]).await.pop().unwrap();
            let got: Vec<&str> = pick_help(q, Some(&v), Some(&docs), "").into_iter().map(|i| prompt::WUPI_HELP[i].0).collect();
            let mut sims: Vec<(f32, &str)> = docs.iter().zip(prompt::WUPI_HELP).map(|(d, h)| (memory::cosine(&v, d), h.0)).collect();
            sims.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let mean = sims.iter().map(|s| s.0).sum::<f32>() / sims.len() as f32;
            let app = app_anchors.iter().map(|a| memory::cosine(&v, a)).reduce(f32::max).unwrap();
            println!(
                "     top {} {:.3} | 2nd {} {:.3} | gap over mean {:.3} {:.3} | over app anchors {:.3} {:.3}",
                sims[0].1, sims[0].0, sims[1].1, sims[1].0, sims[0].0 - mean, sims[1].0 - mean, sims[0].0 - app, sims[1].0 - app
            );
            let ok = if want.is_empty() { got.is_empty() } else { want.iter().all(|w| got.contains(w)) };
            if !ok {
                misses += 1;
            }
            println!("{} {q:?} -> {got:?}", if ok { "ok  " } else { "MISS" });
        }
        assert!(misses <= 1, "{misses} misses");
    }

    #[test]
    fn the_last_step_can_only_reply() {
        let s = schema(&RefsIn::default(), true);
        assert!(s["properties"].get("calls").is_none());
        assert!(s["properties"].get("reply").is_some());
    }
}
