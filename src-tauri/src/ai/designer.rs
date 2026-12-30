//! The Designer: the AI that helps make cards, Player Cards, the profile and Codex (prompt.rs,
//! DESIGNER and the DESIGNER_* texts). Quick Play's card from the player's first words, the
//! Card Wizard's conversation, the editors' assist buttons, and a Quick Play story kept as a card.
//!
//! Descriptions are written as XML sections, a tag each (`<appearance>` ... `</appearance>`),
//! so every AI that reads a card finds each fact under its name. The model answers in JSON
//! (`{tag, text}` pairs, held to the allowed tags by the schema) and Rust renders the XML, so the
//! tags are always well formed. Whatever an author wrote outside any tag stays above the sections.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

use super::compose::{self, attr, clean, turn, untag, CardIn, MessageIn, PersonIn, ProfileIn, StoryIn, BOS, MODEL_OPEN};
use super::{engine, llama, lock, profiles, prompt, prompts::live, queue, sanitize, Ai, AiState};

/* Sections */

pub const KINDS: [&str; 3] = ["character", "scenario", "world"];
pub const CHARACTER: [&str; 8] = ["identity", "appearance", "personality", "speech", "background", "wants", "relationships", "setting"];
pub const GROUP: [&str; 5] = ["identity", "dynamic", "relationships", "setting", "wants"];
pub const WORLD: [&str; 8] = ["setting", "history", "places", "factions", "people", "rules", "culture", "player_role"];
pub const SCENARIO: [&str; 6] = ["setting", "situation", "people", "places", "stakes", "player_role"];
pub const PLAYER: [&str; 6] = ["identity", "appearance", "personality", "background", "skills", "belongings"];
pub const PROFILE: [&str; 3] = ["about", "interests", "preferences"];

fn kind_of(s: &str) -> &'static str {
    match s {
        "scenario" => "scenario",
        "world" => "world",
        _ => "character",
    }
}

fn is_group(kind: &str, cast: Option<&str>) -> bool {
    kind_of(kind) == "character" && cast == Some("group")
}

/// The sections a card of this kind is written in, in order.
fn tags_for(kind: &str, cast: Option<&str>) -> &'static [&'static str] {
    match kind_of(kind) {
        "world" => &WORLD,
        "scenario" => &SCENARIO,
        _ if is_group(kind, cast) => &GROUP,
        _ => &CHARACTER,
    }
}

fn sections_text(kind: &str, cast: Option<&str>) -> std::borrow::Cow<'static, str> {
    live(match kind_of(kind) {
        "world" => prompt::SECTIONS_WORLD,
        "scenario" => prompt::SECTIONS_SCENARIO,
        _ if is_group(kind, cast) => prompt::SECTIONS_GROUP,
        _ => prompt::SECTIONS_CHARACTER,
    })
}

/// Every section a solo character, scenario or world can have, for the jobs that pick the kind.
fn card_tags() -> Vec<&'static str> {
    let mut all: Vec<&'static str> = Vec::new();
    for t in CHARACTER.iter().chain(SCENARIO.iter()).chain(WORLD.iter()) {
        if !all.contains(t) {
            all.push(t);
        }
    }
    all
}

fn all_sections() -> String {
    [prompt::SECTIONS_CHARACTER, prompt::SECTIONS_SCENARIO, prompt::SECTIONS_WORLD].map(live).join("\n\n")
}

/// The opening tag's name, when a trimmed line opens on one of ours.
fn tag_name(line: &str) -> Option<&str> {
    let inner = line.strip_prefix('<')?;
    let end = inner.find('>')?;
    let name = &inner[..end];
    (!name.is_empty() && name.len() <= 32 && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')).then_some(name)
}

fn put(list: &mut Vec<(String, String)>, tag: &str, text: &str) {
    let text = text.trim();
    match list.iter_mut().find(|(t, _)| t == tag) {
        Some((_, body)) if !text.is_empty() => {
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(text);
        }
        Some(_) => {}
        None => list.push((tag.to_string(), text.to_string())),
    }
}

/// A description's tagged sections in order, and whatever stands outside any of them.
pub fn parse(desc: &str) -> (String, Vec<(String, String)>) {
    let lines: Vec<&str> = desc.lines().collect();
    let mut loose: Vec<&str> = Vec::new();
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        if let Some(name) = tag_name(t) {
            let close = format!("</{name}>");
            let rest = &t[name.len() + 2..];
            if let Some(body) = rest.strip_suffix(close.as_str()) {
                put(&mut sections, name, body);
                i += 1;
                continue;
            }
            if let Some(n) = lines[i + 1..].iter().position(|l| l.trim().ends_with(close.as_str())) {
                let mut body: Vec<&str> = Vec::new();
                if !rest.trim().is_empty() {
                    body.push(rest);
                }
                body.extend(&lines[i + 1..i + 1 + n]);
                let last = lines[i + 1 + n].trim();
                let before = &last[..last.len() - close.len()];
                if !before.trim().is_empty() {
                    body.push(before);
                }
                put(&mut sections, name, &body.join("\n"));
                i += n + 2;
                continue;
            }
        }
        loose.push(lines[i]);
        i += 1;
    }
    (loose.join("\n").trim().to_string(), sections)
}

/// Sections as XML, in the kind's order (any others after, as they came), empty ones left out.
pub fn render(loose: &str, sections: &[(String, String)], order: &[&str]) -> String {
    let rank = |t: &str| order.iter().position(|o| *o == t).unwrap_or(order.len());
    let mut kept: Vec<&(String, String)> = sections.iter().filter(|(_, b)| !b.trim().is_empty()).collect();
    kept.sort_by_key(|(t, _)| rank(t));
    let mut parts: Vec<String> = Vec::new();
    if !loose.trim().is_empty() {
        parts.push(loose.trim().to_string());
    }
    for (t, b) in kept {
        parts.push(format!("<{t}>\n{}\n</{t}>", b.trim()));
    }
    parts.join("\n\n")
}

/// The description with these sections replaced, added, or (empty text) removed.
pub fn merge(desc: &str, changes: &[(String, String)], order: &[&str]) -> String {
    let (loose, mut sections) = parse(desc);
    for (tag, text) in changes {
        match sections.iter_mut().find(|(t, _)| t == tag) {
            Some(s) => s.1 = text.clone(),
            None => sections.push((tag.clone(), text.clone())),
        }
    }
    render(&loose, &sections, order)
}

/// Model text, made safe to keep: the usual clean up, and no angle brackets (they'd break the tags).
fn tidy(s: &str) -> String {
    sanitize::clean_text(s).replace(['<', '>'], "").trim().to_string()
}

/// One line, at most 80 characters (a name), ending on a whole word.
fn tidy_line(s: &str) -> String {
    capped(&tidy(s).split_whitespace().collect::<Vec<_>>().join(" "), 80).trim_end_matches(['.', ',']).to_string()
}

/// The `{tag, text}` pairs of an answer, only the allowed tags. Empty texts are kept only when
/// they mean "remove this section" (the Card Wizard).
fn sections_of(v: &Value, allowed: &[&str], keep_empty: bool) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for s in v.as_array().into_iter().flatten() {
        let tag = s["tag"].as_str().unwrap_or("");
        if !allowed.contains(&tag) {
            continue;
        }
        let text = capped(&tidy(s["text"].as_str().unwrap_or("")), MAX_TEXT);
        if text.is_empty() && !keep_empty {
            continue;
        }
        match out.iter_mut().find(|(t, _)| t == tag) {
            Some(x) => x.1 = text,
            None => out.push((tag.to_string(), text)),
        }
    }
    out
}

/// No length limits on text in the grammar: llama.cpp writes a `maxLength` of hundreds as that
/// many nested optional rules, which cut a section off mid-word where the limit fell and slowed
/// writing from 43 to 11 tokens a second (lab, 2026-12-18). Lengths are kept in Rust instead
/// (`sections_of`, `capped`) and by each call's token budget.
fn sections_schema(tags: &[&str], min: usize, allow_empty: bool) -> Value {
    json!({
        "type": "array",
        "minItems": min,
        "maxItems": tags.len(),
        "items": {
            "type": "object",
            "properties": {
                "tag": { "type": "string", "enum": tags },
                "text": { "type": "string", "minLength": if allow_empty { 0 } else { 1 } }
            },
            "required": ["tag", "text"]
        }
    })
}

fn intros_schema(min: usize, max: usize) -> Value {
    json!({ "type": "array", "minItems": min, "maxItems": max, "items": { "type": "string", "minLength": 1 } })
}

/// The most a section (or an introduction, or a Codex entry) is kept to, cut back to its last
/// whole sentence.
const MAX_TEXT: usize = 2400;

/// Text held to `max` characters, ending on a whole sentence (or a whole word).
fn capped(t: &str, max: usize) -> String {
    let t = t.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let head: String = t.chars().take(max).collect();
    match sentence_end(&head) {
        Some(end) if end > head.len() / 2 => head[..end].trim().to_string(),
        _ => head[..head.rfind(' ').unwrap_or(head.len())].trim().to_string(),
    }
}

/// Where the text's last sentence ends: the byte just past its last closing mark. A curly
/// quote is three bytes, so the end is counted past the whole character, never inside it.
fn sentence_end(t: &str) -> Option<usize> {
    t.char_indices().rev().find(|(_, c)| matches!(c, '.' | '!' | '?' | '"' | '\u{201D}')).map(|(i, c)| i + c.len_utf8())
}

/// Back to the last whole sentence, when a prose answer was cut off mid-sentence.
fn whole_sentences(s: &str) -> String {
    let t = s.trim();
    if t.ends_with(['.', '!', '?', '"', '\u{201D}', '*', ')']) {
        return t.to_string();
    }
    match sentence_end(t) {
        Some(end) if end > t.len() / 2 => t[..end].trim().to_string(),
        _ => t.to_string(),
    }
}

fn cut(t: &str, n: usize) -> String {
    let t = clean(t);
    if t.chars().count() > n { t.chars().take(n).collect::<String>() + "..." } else { t }
}

/* What the frontend sends and gets back */

/// A card as the editor or the wizard has it.
#[derive(Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DraftIn {
    pub kind: String,
    pub cast: Option<String>,
    pub name: String,
    pub description: String,
    pub goal: String,
    pub introductions: Vec<String>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DraftOut {
    kind: String,
    cast: Option<String>,
    name: String,
    description: String,
    goal: String,
    introductions: Vec<String>,
}

impl DraftOut {
    fn from_in(d: &DraftIn) -> DraftOut {
        let kind = kind_of(&d.kind).to_string();
        let cast = (kind == "character").then(|| d.cast.clone().unwrap_or_else(|| "solo".into()));
        DraftOut { kind, cast, name: d.name.clone(), description: d.description.clone(), goal: d.goal.clone(), introductions: d.introductions.clone() }
    }
    fn as_in(&self) -> DraftIn {
        DraftIn {
            kind: self.kind.clone(),
            cast: self.cast.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            goal: self.goal.clone(),
            introductions: self.introductions.clone(),
        }
    }
}

fn default_profile() -> ProfileIn {
    ProfileIn { pronouns: String::new(), perspective: "second".into(), length: "medium".into(), distance: String::new() }
}

/// A story around a card that has none yet, for the blocks every prose job reads (<style>, the
/// card, <player>).
fn story_of(d: &DraftIn, members: &[PersonIn], player: PersonIn, profile: &ProfileIn) -> StoryIn {
    let kind = kind_of(&d.kind);
    // A Scenario's Goal goes where the frontend puts it, so world_block cuts it out of sight.
    let goal = d.goal.trim();
    let description = if kind == "scenario" && !goal.is_empty() { format!("{}\n\n# Goal\n{goal}", d.description.trim_end()) } else { d.description.clone() };
    StoryIn {
        chat_id: String::new(),
        card: CardIn { kind: kind.into(), name: d.name.clone(), description, cast: d.cast.clone() },
        setting: None,
        members: members.to_vec(),
        player,
        codex: Vec::new(),
        profile: profile.clone(),
        history: Vec::new(),
        reroll_of: None,
        legacy: None,
        systems: super::systems::Systems::all_on(),
        kept: Vec::new(),
        reworded: None,
        skip_update: None,
        meters: Vec::new(),
    }
}

/// A card (or the wizard's draft) as the Designer reads it.
fn card_block(tag: &str, d: &DraftIn, members: &[PersonIn]) -> String {
    let kind = kind_of(&d.kind);
    let cast = if kind == "character" { format!(" cast=\"{}\"", attr(d.cast.as_deref().unwrap_or("solo"))) } else { String::new() };
    let mut out = format!("<{tag} kind=\"{kind}\"{cast} name=\"{}\">\n", attr(&clean(&d.name)));
    let (open, _) = crate::world::scenario::split(&d.description);
    out += &format!("<description>\n{}\n</description>\n", cut(&open, 8000));
    if kind == "scenario" && !d.goal.trim().is_empty() {
        out += &format!("<goal>{}</goal>\n", untag(&clean(&d.goal)));
    }
    for i in d.introductions.iter().filter(|t| !t.trim().is_empty()).take(4) {
        out += &format!("<introduction>\n{}\n</introduction>\n", untag(&cut(i, 1500)));
    }
    out += &format!("</{tag}>\n");
    for m in members {
        out += &format!("<member name=\"{}\">\n{}\n</member>\n", attr(&clean(&m.name)), cut(&m.description, 1500));
    }
    out
}

pub(super) fn instructions_block(i: &str) -> String {
    let i = clean(i);
    if i.is_empty() { String::new() } else { format!("<instructions>\n{}\n</instructions>\n", untag(&i)) }
}

pub(super) fn whole_prompt(system: &str, user: &str) -> String {
    BOS.to_string() + &turn("system", system) + &turn("user", user.trim_end()) + MODEL_OPEN
}

/// One structured Designer call, retried as every structured job is.
async fn ask_json(ai: &Ai, label: &str, prompt: &str, n: u32, schema: Value) -> Result<Value, String> {
    let bans = ai.bans().await.clone();
    ai.ask::<Value>(queue::TURN, label, || profiles::data_prose(engine::SLOT_MISC, prompt, n, 0.8, schema.clone(), &bans)).await
}

/// The engine ready, and any story reply being written finished first.
pub(super) async fn ready(ai: &Ai) -> Result<(), String> {
    ai.engine.narrator.ready().await?;
    ai.wait_narrator_idle().await;
    Ok(())
}

/// A new introduction for a card: its opening scene, in the player's <style>.
async fn write_intro(ai: &Ai, d: &DraftIn, members: &[PersonIn], player: Option<&PersonIn>, profile: &ProfileIn, premise: &str, instructions: &str) -> Result<String, String> {
    // Written for whoever plays the card next, unless it's for this player's own story.
    let player = player.cloned().map(super::privacy::public_player).unwrap_or(PersonIn { name: "{{user}}".into(), description: String::new() });
    let s = story_of(d, members, player, profile);
    let system = format!("{}\n\n{}{}", live(prompt::DESIGNER_INTRO), compose::style_block(&s), compose::world_block(&s, 6000));
    let mut inner = String::new();
    if !premise.trim().is_empty() {
        inner += &format!("<premise>\n{}\n</premise>\n", untag(&clean(premise)));
    }
    inner += &instructions_block(instructions);
    let others: Vec<String> = d.introductions.iter().map(|t| cut(t, 1200)).filter(|t| !t.is_empty()).take(4).collect();
    if !others.is_empty() {
        inner += "<avoid>\n";
        for o in &others {
            inner += &format!("<introduction>\n{}\n</introduction>\n", untag(o));
        }
        inner += "</avoid>\n";
    }
    let request = if inner.is_empty() { "<introduction/>".to_string() } else { format!("<introduction>\n{inner}</introduction>") };
    let p = whole_prompt(&system, &request);
    let bans = ai.bans().await.clone();
    let n = profiles::reply_tokens(&profile.length).max(520) + 200;
    let body = profiles::prose(engine::SLOT_MISC, &p, n, 1.0, &bans);
    let text = ai.gpu.run(queue::TURN, "designer introduction", || llama::complete(&ai.http, &ai.engine.narrator, body.clone())).await?;
    let out = whole_sentences(&sanitize::clean_text(&text));
    if out.trim().is_empty() {
        return Err("the introduction came back empty".into());
    }
    Ok(out)
}

/* Quick Play */

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickIn {
    premise: String,
    #[serde(deserialize_with = "super::privacy::player")]
    player: PersonIn,
    #[serde(default = "default_profile")]
    profile: ProfileIn,
}

/// Quick Play's first message: the card the story is told from (kind, name, description in
/// sections, a Scenario's goal) and its introduction, written from the player's own words.
#[tauri::command]
pub async fn ai_quick_start(ai: State<'_, AiState>, input: QuickIn) -> Result<DraftOut, String> {
    quick_start(&*ai.get()?, input).await
}

async fn quick_start(ai: &Ai, input: QuickIn) -> Result<DraftOut, String> {
    ready(ai).await?;
    let premise = clean(&input.premise);
    if premise.is_empty() {
        return Err("there's nothing to start the story from".into());
    }
    let system = format!("{}\n\n{}\n\n{}", live(prompt::DESIGNER), all_sections(), live(prompt::DESIGNER_QUICK));
    let player = format!("<player name=\"{}\">\n{}\n</player>", attr(&clean(&input.player.name)), cut(&input.player.description, 2000));
    let user = format!("<premise>\n{}\n</premise>\n{player}", untag(&premise));
    let tags = card_tags();
    let schema = json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string", "enum": KINDS },
            "name": { "type": "string", "minLength": 1 },
            "sections": sections_schema(&tags, 5, false),
            "goal": { "type": "string" }
        },
        "required": ["kind", "name", "sections", "goal"]
    });
    let v = ask_json(ai, "designer quick start", &whole_prompt(&system, &user), 3400, schema).await?;
    let kind = kind_of(v["kind"].as_str().unwrap_or("world"));
    let mut draft = DraftOut {
        kind: kind.into(),
        cast: (kind == "character").then(|| "solo".into()),
        name: tidy_line(v["name"].as_str().unwrap_or("")),
        description: render("", &sections_of(&v["sections"], &tags, false), tags_for(kind, None)),
        goal: if kind == "scenario" { tidy(v["goal"].as_str().unwrap_or("")) } else { String::new() },
        introductions: Vec::new(),
    };
    if draft.name.is_empty() {
        draft.name = "Quick Play".into();
    }
    eprintln!("[designer] quick start: a {kind} named {:?}, {} chars", draft.name, draft.description.len());
    let intro = write_intro(ai, &draft.as_in(), &[], Some(&input.player), &input.profile, &premise, "").await?;
    draft.introductions.push(intro);
    Ok(draft)
}

/* The card editor's assist buttons */

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistIn {
    /// description, name, goal or introduction.
    field: String,
    #[serde(default)]
    card: DraftIn,
    #[serde(default)]
    members: Vec<PersonIn>,
    #[serde(default)]
    instructions: String,
    /// Who plays, when the introduction is for a story already going (Quick Play's reroll).
    #[serde(default)]
    player: Option<PersonIn>,
    #[serde(default)]
    premise: String,
    #[serde(default = "default_profile")]
    profile: ProfileIn,
}

/// One field of a card, written by the Designer: the description (in sections), the name, a
/// Scenario's goal, or a new introduction.
#[tauri::command]
pub async fn ai_card_assist(ai: State<'_, AiState>, input: AssistIn) -> Result<String, String> {
    card_assist(&*ai.get()?, input).await
}

async fn card_assist(ai: &Ai, input: AssistIn) -> Result<String, String> {
    ready(ai).await?;
    let d = &input.card;
    if input.field == "introduction" {
        return write_intro(ai, d, &input.members, input.player.as_ref(), &input.profile, &input.premise, &input.instructions).await;
    }
    let kind = kind_of(&d.kind);
    let cast = d.cast.as_deref();
    let tags = tags_for(kind, cast);
    let system = format!("{}\n\n{}\n\n{}", live(prompt::DESIGNER), sections_text(kind, cast), live(prompt::DESIGNER_ASSIST));
    let field = match input.field.as_str() {
        "name" => "name",
        "goal" => "goal",
        _ => "description",
    };
    let user = format!("{}{}<write field=\"{field}\"/>", card_block("card", d, &input.members), instructions_block(&input.instructions));
    let p = whole_prompt(&system, &user);
    match field {
        "name" => {
            let schema = json!({ "type": "object", "properties": { "name": { "type": "string", "minLength": 1 } }, "required": ["name"] });
            let v = ask_json(ai, "designer name", &p, 80, schema).await?;
            Ok(tidy_line(v["name"].as_str().unwrap_or("")))
        }
        "goal" => {
            let schema = json!({ "type": "object", "properties": { "goal": { "type": "string", "minLength": 1 } }, "required": ["goal"] });
            let v = ask_json(ai, "designer goal", &p, 260, schema).await?;
            Ok(capped(&tidy(v["goal"].as_str().unwrap_or("")), 600))
        }
        _ => {
            let schema = json!({ "type": "object", "properties": { "sections": sections_schema(tags, 3, false) }, "required": ["sections"] });
            let v = ask_json(ai, "designer description", &p, 4200, schema).await?;
            let written = render("", &sections_of(&v["sections"], tags, false), tags);
            if written.is_empty() {
                return Err("the description came back empty".into());
            }
            // A Scenario's Goal, Milestones, Endings and Timeline sections stay as the author wrote them.
            let hidden = crate::world::scenario::split(&d.description).1.unwrap_or_default();
            Ok(if hidden.trim().is_empty() { written } else { format!("{written}\n\n{}", hidden.trim()) })
        }
    }
}

/* A character brought into a story */

#[derive(Deserialize)]
pub struct FitIn {
    name: String,
    description: String,
    /// The story's card, and the World or Scenario it's set in.
    world: Vec<DraftIn>,
}

/// A character's description, changed only where the story's world needs it, for the player to
/// look over before bringing them in (Journal.tsx). The card itself stays as it is.
#[tauri::command]
pub async fn ai_fit_character(ai: State<'_, AiState>, input: FitIn) -> Result<String, String> {
    let ai = ai.get()?;
    ready(&ai).await?;
    let system = format!("{}\n\n{}", live(prompt::DESIGNER_FIT), live(prompt::SECTIONS_CHARACTER));
    let schema = json!({ "type": "object", "properties": { "sections": sections_schema(&CHARACTER, 1, false) }, "required": ["sections"] });
    let v = ask_json(&ai, "designer fit", &whole_prompt(&system, &fit_request(&input)), 4200, schema).await?;
    let written = render("", &sections_of(&v["sections"], &CHARACTER, false), &CHARACTER);
    if written.is_empty() { Err("the description came back empty".into()) } else { Ok(written) }
}

/// The world is read as far as the player's own card shows it: a Scenario's Goal stays hidden,
/// since what comes back is on screen.
fn fit_request(input: &FitIn) -> String {
    let mut user = String::new();
    for w in input.world.iter().take(2) {
        user += &card_block("world", &DraftIn { goal: String::new(), introductions: Vec::new(), ..w.clone() }, &[]);
    }
    user + &format!("<character name=\"{}\">\n{}\n</character>", attr(&clean(&input.name)), cut(&input.description, 8000))
}

/* Player Cards and the profile */

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonAssistIn {
    /// player (a Player Card) or profile (Settings).
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    instructions: String,
}

/// A Player Card's description, or the profile's, rewritten in sections.
#[tauri::command]
pub async fn ai_person_assist(ai: State<'_, AiState>, input: PersonAssistIn) -> Result<String, String> {
    person_assist(&*ai.get()?, input).await
}

async fn person_assist(ai: &Ai, input: PersonAssistIn) -> Result<String, String> {
    ready(ai).await?;
    let profile = input.kind == "profile";
    let (system, tag, tags): (&'static str, &str, &[&str]) = if profile { (prompt::DESIGNER_PROFILE, "profile", &PROFILE) } else { (prompt::DESIGNER_PLAYER, "player", &PLAYER) };
    if profile && input.description.trim().is_empty() {
        return Err("there's nothing written to tidy yet".into());
    }
    let user = format!(
        "<{tag} name=\"{}\">\n<description>\n{}\n</description>\n</{tag}>\n{}<write field=\"description\"/>",
        attr(&clean(&input.name)),
        cut(&input.description, 6000),
        instructions_block(&input.instructions)
    );
    let schema = json!({ "type": "object", "properties": { "sections": sections_schema(tags, 1, false) }, "required": ["sections"] });
    let v = ask_json(ai, if profile { "designer profile" } else { "designer player" }, &whole_prompt(&live(system), &user), 3000, schema).await?;
    let written = render("", &sections_of(&v["sections"], tags, false), tags);
    if written.is_empty() {
        return Err("the description came back empty".into());
    }
    Ok(written)
}

/* Meters */

#[derive(Deserialize)]
pub struct MeterIn {
    /// What the player wants kept count of, in their own words.
    description: String,
    /// The names of the meters there already.
    #[serde(default)]
    taken: Vec<String>,
}

/// A meter filled in from the player's own words, for them to look over (Meters.tsx).
#[tauri::command]
pub async fn ai_meter_assist(ai: State<'_, AiState>, input: MeterIn) -> Result<Value, String> {
    let ai = ai.get()?;
    ready(&ai).await?;
    let asked = clean(&input.description);
    if asked.is_empty() {
        return Err("there's nothing to make a meter from".into());
    }
    let taken = input.taken.iter().map(|t| untag(&clean(t))).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ");
    let user = format!("<wanted>\n{}\n</wanted>\n<taken>{taken}</taken>", untag(&cut(&asked, 1200)));
    let schema = json!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "minLength": 1 },
            "rises": { "type": "string" },
            "falls": { "type": "string" },
            "levels": { "type": "array", "maxItems": 8, "items": { "type": "string", "minLength": 1 } },
            "lowest": { "type": "integer" },
            "highest": { "type": "integer" },
            "start": { "type": "integer" },
            "each_day": { "type": "integer" },
            "harder": { "type": "string", "enum": HARDER }
        },
        "required": ["name", "rises", "falls", "levels", "lowest", "highest", "start", "each_day", "harder"]
    });
    let v = ask_json(&ai, "designer meter", &whole_prompt(&live(prompt::DESIGNER_METER), &user), 400, schema).await?;
    meter_of(&v).ok_or_else(|| "the meter came back without a name".into())
}

/// When a meter makes things harder, as the Designer says it.
pub const HARDER: [&str; 3] = ["never", "when low", "when high"];

/// A meter as the page takes it (lib/meters.ts), which holds it to its limits.
fn meter_of(v: &Value) -> Option<Value> {
    let line = |k: &str| tidy(v[k].as_str().unwrap_or("")).trim_end_matches('.').to_string();
    let whole = |k: &str, or: i64| v[k].as_i64().unwrap_or(or);
    let label = line("name");
    let levels: Vec<String> = v["levels"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|l| tidy(l).trim_end_matches('.').to_string()).filter(|l| !l.is_empty()).collect();
    (!label.is_empty()).then(|| {
        json!({
            "label": label, "rises": line("rises"), "falls": line("falls"), "levels": levels,
            "min": whole("lowest", 0), "max": whole("highest", 100), "initial": whole("start", 0), "daily": whole("each_day", 0), "enabled": true,
            "weighs": v["harder"].as_str().and_then(|h| h.strip_prefix("when ")).unwrap_or("")
        })
    })
}

/* Codex */

#[derive(Deserialize, Clone)]
pub struct EntryIn {
    #[serde(default)]
    id: String,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
pub struct LoreCardIn {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoreIn {
    /// entry (one entry written whole) or entries (new ones).
    field: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    entries: Vec<EntryIn>,
    #[serde(default)]
    cards: Vec<LoreCardIn>,
    /// The entry to write, for "entry".
    #[serde(default)]
    target: String,
    #[serde(default)]
    instructions: String,
}

#[derive(Serialize)]
pub struct EntryOut {
    keywords: Vec<String>,
    description: String,
}

/// Single words only (the Codex finishes a keyword at a space, comma or period), each once, none
/// another entry already has.
fn keywords_of(v: &Value, taken: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in v.as_array().into_iter().flatten().filter_map(Value::as_str) {
        for w in tidy(k).split(|c: char| c.is_whitespace() || c == ',' || c == '.') {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'');
            if w.is_empty() || w.chars().count() > 40 {
                continue;
            }
            let lw = w.to_lowercase();
            if out.iter().any(|o| o.to_lowercase() == lw) || taken.iter().any(|t| t.to_lowercase() == lw) {
                continue;
            }
            out.push(w.to_string());
        }
    }
    out.truncate(6);
    out
}

/// The Codex editor's assist: one entry written whole with its keywords, or new entries.
/// Answers {keywords, description} or {entries: [...]}.
#[tauri::command]
pub async fn ai_lore_assist(ai: State<'_, AiState>, input: LoreIn) -> Result<Value, String> {
    lore_assist(&*ai.get()?, input).await
}

/// The Codex entries a request shows: the first sixty, and always the one being written. In a
/// longer Codex, one past the sixtieth was rewritten without the writer ever seeing it.
fn codex_shown<'a>(entries: &'a [EntryIn], target: &str) -> Vec<&'a EntryIn> {
    const SHOWN: usize = 60;
    let mut out: Vec<&EntryIn> = entries.iter().take(SHOWN).collect();
    if let Some(t) = entries.iter().skip(SHOWN).find(|e| !target.is_empty() && e.id == target) {
        out.pop();
        out.push(t);
    }
    out
}

async fn lore_assist(ai: &Ai, input: LoreIn) -> Result<Value, String> {
    ready(ai).await?;
    let mut user = format!("<codex name=\"{}\">\n", attr(&clean(&input.name)));
    for e in codex_shown(&input.entries, if input.field == "entry" { &input.target } else { "" }) {
        let kw = e.keywords.iter().map(|k| attr(&clean(k))).collect::<Vec<_>>().join(", ");
        // The one being written is shown whole; the rest are there for context.
        let most = if e.id == input.target { MAX_TEXT } else { 1200 };
        user += &format!("<entry id=\"{}\" keywords=\"{kw}\">\n{}\n</entry>\n", attr(&e.id), untag(&cut(&e.description, most)));
    }
    user += "</codex>\n";
    if !input.cards.is_empty() {
        user += "<cards>\n";
        for c in input.cards.iter().take(12) {
            user += &format!("<card kind=\"{}\" name=\"{}\"/>\n", attr(&c.kind), attr(&clean(&c.name)));
        }
        user += "</cards>\n";
    }
    user += &instructions_block(&input.instructions);
    let entry = input.field == "entry";
    user += &if entry { format!("<write field=\"entry\" target=\"{}\"/>", attr(&input.target)) } else { "<write field=\"entries\"/>".to_string() };
    let p = whole_prompt(&live(prompt::DESIGNER_LORE), &user);
    let one = json!({
        "type": "object",
        "properties": {
            "keywords": { "type": "array", "minItems": 1, "maxItems": 6, "items": { "type": "string", "minLength": 1 } },
            "description": { "type": "string", "minLength": 1 }
        },
        "required": ["keywords", "description"]
    });
    if entry {
        let taken: Vec<String> = input.entries.iter().filter(|e| e.id != input.target).flat_map(|e| e.keywords.clone()).collect();
        let v = ask_json(ai, "designer codex entry", &p, 700, one).await?;
        let out = EntryOut { keywords: keywords_of(&v["keywords"], &taken), description: capped(&tidy(v["description"].as_str().unwrap_or("")), MAX_TEXT) };
        return serde_json::to_value(out).map_err(|e| e.to_string());
    }
    let schema = json!({ "type": "object", "properties": { "entries": { "type": "array", "minItems": 1, "maxItems": 8, "items": one } }, "required": ["entries"] });
    let v = ask_json(ai, "designer codex entries", &p, 4000, schema).await?;
    let mut taken: Vec<String> = input.entries.iter().flat_map(|e| e.keywords.clone()).collect();
    let mut out: Vec<EntryOut> = Vec::new();
    for e in v["entries"].as_array().into_iter().flatten() {
        let keywords = keywords_of(&e["keywords"], &taken);
        let description = capped(&tidy(e["description"].as_str().unwrap_or("")), MAX_TEXT);
        if keywords.is_empty() || description.is_empty() {
            continue;
        }
        taken.extend(keywords.iter().cloned());
        out.push(EntryOut { keywords, description });
    }
    Ok(json!({ "entries": out }))
}

/* The Card Wizard */

#[derive(Deserialize)]
pub struct WizardMessage {
    /// user or wizard.
    role: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WizardIn {
    #[serde(default)]
    draft: DraftIn,
    messages: Vec<WizardMessage>,
    #[serde(default = "default_profile")]
    profile: ProfileIn,
}

#[derive(Serialize)]
pub struct WizardOut {
    reply: String,
    draft: DraftOut,
}

/// One turn of the Card Wizard: what it says, and the draft with what changed applied.
#[tauri::command]
pub async fn ai_card_wizard(ai: State<'_, AiState>, input: WizardIn) -> Result<WizardOut, String> {
    card_wizard(&*ai.get()?, input).await
}

/// The draft's introductions after the wizard wrote some. It's told to write them all whenever
/// one changes, and asked for another it wrote only the new one, saying it kept the rest, and the
/// rest were gone (lab, Dec 2026). So with fewer than there were, the others stay unless the user
/// asked for them to go: one that's a rewrite takes its old one's place, a new one goes last.
fn keep_introductions(had: &[String], wrote: Vec<String>, asked: &str) -> Vec<String> {
    const GO: [&str; 18] = [
        "remove", "delete", "drop", "scrap", "replace", "instead", "only", "just one", "get rid", "start over", "from scratch", "lose the", "cut the", "without the", "redo", "rewrite", "different", "not that",
    ];
    if wrote.len() >= had.len() || crate::world::words::any(asked, &GO) {
        return wrote;
    }
    let words = |t: &str| -> std::collections::HashSet<String> { t.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3).map(str::to_lowercase).collect() };
    let mut out = had.to_vec();
    for new in wrote {
        let n = words(&new);
        let alike = |old: &String| {
            let o = words(old);
            n.intersection(&o).count() as f32 / n.len().min(o.len()).max(1) as f32
        };
        match out.iter().map(alike).enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).filter(|(_, a)| *a >= 0.6) {
            Some((i, _)) => out[i] = new,
            None => out.push(new),
        }
    }
    out
}

async fn card_wizard(ai: &Ai, input: WizardIn) -> Result<WizardOut, String> {
    ready(ai).await?;
    let d = &input.draft;
    let s = story_of(d, &[], PersonIn { name: "{{user}}".into(), description: String::new() }, &input.profile);
    let system = format!("{}\n\n{}\n\n{}\n\n{}", live(prompt::DESIGNER), all_sections(), live(prompt::DESIGNER_WIZARD), compose::style_block(&s).trim_end());
    let mut user = card_block("draft", d, &[]);
    user += "<conversation>\n";
    let start = input.messages.len().saturating_sub(16);
    for m in &input.messages[start..] {
        let from = if m.role == "user" { "user" } else { "wizard" };
        user += &format!("<message from=\"{from}\">\n{}\n</message>\n", untag(&cut(&m.text, 1500)));
    }
    user += "</conversation>";
    let tags = card_tags();
    let schema = json!({
        "type": "object",
        "properties": {
            "changes": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": KINDS },
                    "name": { "type": "string" },
                    "goal": { "type": "string" },
                    "sections": sections_schema(&tags, 0, true),
                    "introductions": intros_schema(1, 3)
                }
            },
            "reply": { "type": "string", "minLength": 1 }
        },
        "required": ["changes", "reply"]
    });
    let v = ask_json(ai, "card wizard", &whole_prompt(&system, &user), 5000, schema).await?;
    let c = &v["changes"];
    let mut draft = DraftOut::from_in(d);
    if let Some(k) = c["kind"].as_str() {
        let k = kind_of(k);
        if k != draft.kind {
            draft.cast = (k == "character").then(|| "solo".into());
            draft.kind = k.into();
        }
    }
    if let Some(n) = c["name"].as_str().map(tidy_line).filter(|n| !n.is_empty()) {
        draft.name = n;
    }
    // An empty goal is a field left as it was (the grammar lets every change be written blank),
    // never the author's goal wiped.
    if let Some(g) = c["goal"].as_str().map(tidy).filter(|g| !g.is_empty()) {
        draft.goal = g;
    }
    let changed = sections_of(&c["sections"], &tags, true);
    if !changed.is_empty() {
        draft.description = merge(&draft.description, &changed, tags_for(&draft.kind, draft.cast.as_deref()));
    }
    let intros: Vec<String> = c["introductions"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|t| capped(&whole_sentences(&sanitize::clean_text(t)), 4000)).filter(|t| !t.is_empty()).collect();
    if !intros.is_empty() {
        let asked = input.messages.iter().rev().find(|m| m.role == "user").map(|m| m.text.as_str()).unwrap_or("");
        draft.introductions = keep_introductions(&draft.introductions, intros, asked);
    }
    if draft.kind != "scenario" {
        draft.goal.clear();
    }
    let reply = capped(&tidy(v["reply"].as_str().unwrap_or("")), 1200).replace("{{user}}", "the player");
    Ok(WizardOut { reply, draft })
}

/* A Quick Play story kept as a card */

/// The story as the Designer reads it: how it began and its latest messages, as XML.
fn story_excerpt(s: &StoryIn) -> String {
    let msgs: Vec<&MessageIn> = s.history.iter().filter(|m| !m.text.trim().is_empty() && !m.afterword).collect();
    let (head, tail) = if msgs.len() > 28 { (&msgs[..3], &msgs[msgs.len() - 24..]) } else { (&msgs[..], &msgs[..0]) };
    let line = |m: &MessageIn| {
        let (from, name) = if m.role == "player" { ("player", &s.player.name) } else { ("narrator", &s.card.name) };
        format!("<message from=\"{from}\" name=\"{}\">\n{}\n</message>\n", attr(&clean(name)), untag(&cut(&m.text, 1500)))
    };
    let mut out = String::new();
    for m in head {
        out += &line(m);
    }
    if !tail.is_empty() {
        out += "<skipped/>\n";
        for m in tail {
            out += &line(m);
        }
    }
    out
}

/// A Quick Play story turned into a card of its own, to play again from the beginning: the
/// card, what the story has established, and where it stands now.
#[tauri::command]
pub async fn ai_card_from_story(ai: State<'_, AiState>, story: StoryIn) -> Result<DraftOut, String> {
    card_from_story(&*ai.get()?, story).await
}

async fn card_from_story(ai: &Ai, story: StoryIn) -> Result<DraftOut, String> {
    ready(ai).await?;
    // Where the story stands, once its world is set up (the tracker done with the latest reply).
    let state = if story.history.iter().any(|m| m.role == "player") {
        let _slot = ai.slot0.lock().await;
        ai.world(&story.chat_id).ok().and_then(|world| {
            let w = lock(&world);
            w.scene().ok().map(|s| s.to_json())
        })
    } else {
        None
    };
    let system = format!(
        "{}\n\n{}\n\n{}\n\n{}{}",
        live(prompt::DESIGNER),
        all_sections(),
        live(prompt::DESIGNER_FROM_STORY),
        compose::style_block(&story),
        compose::world_block(&story, 8000)
    );
    let mut user = String::new();
    if let Some(st) = state {
        user += &format!("<state>\n{}\n</state>\n", cut(&st, 8000));
    }
    user += &format!("<story>\n{}</story>", story_excerpt(&story));
    let tags = card_tags();
    let schema = json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string", "enum": KINDS },
            "name": { "type": "string", "minLength": 1 },
            "sections": sections_schema(&tags, 4, false),
            "goal": { "type": "string" },
            "introductions": intros_schema(2, 2)
        },
        "required": ["kind", "name", "sections", "goal", "introductions"]
    });
    let v = ask_json(ai, "designer story to card", &whole_prompt(&system, &user), 6500, schema).await?;
    let kind = kind_of(v["kind"].as_str().unwrap_or(&story.card.kind));
    let mut out = DraftOut {
        kind: kind.into(),
        cast: (kind == "character").then(|| "solo".into()),
        name: tidy_line(v["name"].as_str().unwrap_or("")),
        description: render("", &sections_of(&v["sections"], &tags, false), tags_for(kind, None)),
        goal: if kind == "scenario" { tidy(v["goal"].as_str().unwrap_or("")) } else { String::new() },
        introductions: v["introductions"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|t| capped(&whole_sentences(&sanitize::clean_text(t)), 4000)).filter(|t| !t.is_empty()).collect(),
    };
    if out.name.is_empty() {
        out.name = clean(&story.card.name);
    }
    if out.description.is_empty() {
        out.description = story.card.description.clone();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_introduction_never_costs_the_ones_before() {
        let v = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (ledger, cat) = ("Rain drips from your sleeves as Isolde reads your overdue count aloud from the ledger.", "You slip between the shelves, hoping the librarian's cat keeps quiet about you tonight.");
        let late = "The lamps are going out one by one when you push the door open at closing time.";
        let had = v(&[ledger, cat]);
        assert_eq!(keep_introductions(&had, v(&[late]), "write her an introduction where I show up at closing time"), v(&[ledger, cat, late]));
        let warmer = "Rain drips from your sleeves as Isolde reads your overdue count softly from the ledger.";
        assert_eq!(keep_introductions(&had, v(&[warmer]), "make the first one warmer"), v(&[warmer, cat]));
        // Asked for, or written in full: as the wizard wrote it.
        assert_eq!(keep_introductions(&had, v(&[late]), "delete those and write one at closing time"), v(&[late]));
        assert_eq!(keep_introductions(&had, v(&[late, cat]), "swap the first"), v(&[late, cat]));
        assert_eq!(keep_introductions(&[], v(&[late]), "an introduction please"), v(&[late]));
    }

    #[test]
    fn the_entry_being_written_is_always_shown() {
        let all: Vec<EntryIn> = (0..75).map(|i| EntryIn { id: format!("e{i}"), keywords: vec![], description: String::new() }).collect();
        for target in ["e0", "e59", "e60", "e74"] {
            let shown = codex_shown(&all, target);
            assert_eq!(shown.len(), 60);
            assert_eq!(shown.iter().filter(|e| e.id == target).count(), 1, "{target}");
        }
        for target in ["", "gone"] {
            assert_eq!(codex_shown(&all, target).last().unwrap().id, "e59");
        }
        assert_eq!(codex_shown(&all[..3], "e2").len(), 3);
    }

    #[test]
    fn sections_round_trip_with_the_authors_notes_on_top() {
        let desc = "Some notes of mine.\n\n<appearance>\nTall.\nGrey eyes.\n</appearance>\n<identity>Mira, a smith.</identity>";
        let (loose, s) = parse(desc);
        assert_eq!(loose, "Some notes of mine.");
        assert_eq!(s, vec![("appearance".to_string(), "Tall.\nGrey eyes.".to_string()), ("identity".to_string(), "Mira, a smith.".to_string())]);
        let out = render(&loose, &s, &CHARACTER);
        assert_eq!(out, "Some notes of mine.\n\n<identity>\nMira, a smith.\n</identity>\n\n<appearance>\nTall.\nGrey eyes.\n</appearance>");
        assert_eq!(parse(&out).1.len(), 2);
    }

    #[test]
    fn merging_replaces_adds_and_removes() {
        let desc = "<identity>\nMira.\n</identity>\n\n<speech>\nCurt.\n</speech>";
        let out = merge(desc, &[("speech".into(), String::new()), ("wants".into(), "Revenge.".into()), ("identity".into(), "Mira Holt.".into())], &CHARACTER);
        assert_eq!(out, "<identity>\nMira Holt.\n</identity>\n\n<wants>\nRevenge.\n</wants>");
    }

    #[test]
    fn prose_with_angle_brackets_is_not_mistaken_for_a_section() {
        let (loose, s) = parse("<b>bold</b> text\n<Not A Tag>\n<open>never closed");
        assert!(s.iter().all(|(t, _)| t == "b"));
        assert!(loose.contains("<Not A Tag>") && loose.contains("never closed"));
    }

    #[test]
    fn fitting_a_character_never_reads_the_hidden_goal() {
        let world = DraftIn { kind: "scenario".into(), name: "The Vault".into(), description: "A drowned city.\n\n# Milestones\n- Steal the key".into(), goal: "Betray Vex".into(), introductions: vec!["Rain.".into()], ..Default::default() };
        let asked = fit_request(&FitIn { name: "Mira".into(), description: "<identity>\nA pilot.\n</identity>".into(), world: vec![world] });
        assert!(asked.contains("A drowned city.") && asked.ends_with("<character name=\"Mira\">\n<identity>\nA pilot.\n</identity>\n</character>"), "{asked}");
        assert!(!["Steal the key", "Betray", "Rain."].iter().any(|s| asked.contains(s)), "{asked}");
    }

    #[test]
    fn a_described_meter_comes_back_ready_to_look_over() {
        let m = meter_of(&json!({ "name": "Crew's Trust.", "rises": "keeping promises <b>", "falls": "leaving someone behind.", "levels": ["mutinous", " ", "loyal."], "lowest": 0, "highest": 50, "start": 20, "each_day": -1, "harder": "when low" })).unwrap();
        assert_eq!(m, json!({ "label": "Crew's Trust", "rises": "keeping promises b", "falls": "leaving someone behind", "levels": ["mutinous", "loyal"], "min": 0, "max": 50, "initial": 20, "daily": -1, "enabled": true, "weighs": "low" }));
        assert_eq!(meter_of(&json!({ "name": "Mana", "harder": "never" })).unwrap()["weighs"], "");
        assert!(meter_of(&json!({ "name": " . " })).is_none());
    }

    #[test]
    fn keywords_are_single_new_words() {
        let v = json!(["Iron Hollow", "mine,", "Mira", "mine"]);
        assert_eq!(keywords_of(&v, &["mira".to_string()]), vec!["Iron", "Hollow", "mine"]);
    }

    #[test]
    fn long_text_is_kept_to_whole_sentences_never_cut_mid_word() {
        let t = "The moor is wide. Standing stones lean in the fog. Beyond the last tumbled wall the barrows begin";
        assert_eq!(capped(t, 60), "The moor is wide. Standing stones lean in the fog.");
        assert_eq!(capped("short", 60), "short");
        assert_eq!(tidy_line("Isolde Varga, Keeper of the Night Library of Saltmarsh and Warden of Its Most Forbidden Shelves"), "Isolde Varga, Keeper of the Night Library of Saltmarsh and Warden of Its Most");
    }

    #[test]
    fn a_cut_off_answer_ends_on_its_last_sentence() {
        assert_eq!(whole_sentences("The door opens. Rain falls. A man in"), "The door opens. Rain falls.");
        assert_eq!(whole_sentences("\"Hello.\""), "\"Hello.\"");
        // A curly quote is the last mark: cut after the whole character, never inside it.
        assert_eq!(whole_sentences("\u{201C}Come in,\u{201D} she says, and the door swings wide and then"), "\u{201C}Come in,\u{201D} she says, and the door swings wide and then");
        assert_eq!(whole_sentences("The lamp gutters. \u{201C}Who is there?\u{201D} A shape moves in"), "The lamp gutters. \u{201C}Who is there?\u{201D}");
        let long = format!("{} \u{201C}Stay.\u{201D} {}", "Rain falls on the roofs.".repeat(3), "word ".repeat(40));
        assert!(capped(&long, 100).ends_with('\u{201D}'), "{}", capped(&long, 100));
    }
}

/// The Designer on a real model, in two parts of a few minutes each:
///   WUPI_LAB_EXE=...\llama-server.exe WUPI_LAB_MODEL=...\model.gguf WUPI_LAB_EMBED=...\embed.gguf
///   cargo test --lib lab_designer_assist_live -- --ignored --nocapture
///   cargo test --lib lab_designer_wizard_live -- --ignored --nocapture
/// Everything it writes is printed and checked; what fails is listed at the end.
#[cfg(test)]
mod lab {
    use super::*;
    use std::sync::Arc;

    fn start() -> (Arc<Ai>, std::path::PathBuf) {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
        let data = std::env::temp_dir().join(format!("wupi-lab-designer-{}", std::process::id()));
        let paths = super::super::engine::Paths::resolve(data.clone(), None, Some((var("WUPI_LAB_EXE").into(), var("WUPI_LAB_MODEL").into(), var("WUPI_LAB_EMBED").into()))).unwrap();
        crate::logs::init(&data);
        (Ai::start(paths).unwrap(), data)
    }

    fn stop(ai: &Ai, data: &std::path::Path) {
        ai.engine.stop();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let _ = std::fs::remove_dir_all(data);
    }

    #[derive(Default)]
    struct Checks(Vec<String>);

    impl Checks {
        fn check(&mut self, ok: bool, what: impl Into<String>) {
            let what = what.into();
            println!("    [{}] {what}", if ok { "ok" } else { "FAIL" });
            if !ok {
                self.0.push(what);
            }
        }
        /// Text any Designer job writes: no dashes, no template markers, nothing that would
        /// break a tag.
        fn text(&mut self, label: &str, t: &str) {
            self.check(!t.trim().is_empty(), format!("{label}: not empty"));
            self.check(!t.contains(['\u{2014}', '\u{2013}']), format!("{label}: no em or en dashes"));
            self.check(!t.contains("<|") && !t.contains("|>") && !t.contains("<bos>"), format!("{label}: no template markers"));
        }
        /// A description in sections: only these tags, each well formed, nothing loose.
        fn sections(&mut self, label: &str, desc: &str, allowed: &[&str], min: usize) -> usize {
            self.text(label, desc);
            let (loose, s) = parse(desc);
            self.check(loose.is_empty(), format!("{label}: every line inside a section (loose: {:?})", loose.chars().take(80).collect::<String>()));
            self.check(s.len() >= min, format!("{label}: at least {min} sections (has {})", s.len()));
            let bad: Vec<&String> = s.iter().map(|(t, _)| t).filter(|t| !allowed.contains(&t.as_str())).collect();
            self.check(bad.is_empty(), format!("{label}: only its kind's tags (stray: {bad:?})"));
            for (t, b) in &s {
                self.check(!b.contains(['<', '>']), format!("{label} <{t}>: no angle brackets inside"));
            }
            s.len()
        }
        fn intro(&mut self, label: &str, t: &str) {
            self.text(label, t);
            self.check(t.chars().count() >= 200, format!("{label}: a real scene ({} chars)", t.chars().count()));
            self.check(whole_sentences(t) == t.trim(), format!("{label}: ends on a whole sentence"));
            self.check(!t.contains('<'), format!("{label}: no tags in the prose"));
        }
        fn done(self, part: &str) {
            println!("\n=== {part}: {} failed", self.0.len());
            for f in &self.0 {
                println!("  FAIL {f}");
            }
            assert!(self.0.is_empty(), "{} checks failed", self.0.len());
        }
    }

    fn timed(label: &str, t: std::time::Instant) {
        println!("--- {label} in {:.1}s", t.elapsed().as_secs_f32());
    }

    fn profile() -> ProfileIn {
        ProfileIn { pronouns: "she/her".into(), perspective: "second".into(), length: "medium".into(), distance: String::new() }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore]
    async fn lab_designer_assist_live() {
        let (ai, data) = start();
        let began = std::time::Instant::now();
        ai.engine.narrator.ready().await.unwrap();
        println!("\n=== LAB DESIGNER: engine ready in {:.0}s\n", began.elapsed().as_secs_f32());
        let mut c = Checks::default();

        // Quick Play from a short premise.
        let t = std::time::Instant::now();
        let premise = "a cozy but creepy story where I run a tiny potion shop in a fishing town where people keep vanishing at night";
        let q = quick_start(&ai, QuickIn { premise: premise.into(), player: PersonIn { name: "Wren".into(), description: String::new() }, profile: profile() }).await;
        timed("quick start", t);
        match &q {
            Ok(d) => {
                println!("KIND {} | NAME {:?} | GOAL {:?}\n{}\n--- INTRO:\n{}\n", d.kind, d.name, d.goal, d.description, d.introductions.first().map(String::as_str).unwrap_or(""));
                c.check(KINDS.contains(&d.kind.as_str()), "quick: a kind");
                c.check(!d.name.is_empty() && d.name != "Quick Play", "quick: a name of its own");
                c.sections("quick description", &d.description, &card_tags(), 3);
                c.check(d.kind == "scenario" || d.goal.is_empty(), "quick: a goal only for a scenario");
                c.check(d.introductions.len() == 1, "quick: one introduction");
                if let Some(i) = d.introductions.first() {
                    c.intro("quick intro", i);
                    let l = i.to_lowercase();
                    c.check(l.contains("potion") || l.contains("shop") || l.contains("vial") || l.contains("brew"), "quick intro: opens where the premise points (the shop)");
                }
                let l = d.description.to_lowercase();
                c.check(l.contains("potion") && (l.contains("vanish") || l.contains("missing") || l.contains("disappear")), "quick description: keeps the premise (potions, vanishings)");
            }
            Err(e) => c.check(false, format!("quick start failed: {e}")),
        }

        // A Scenario from rough notes, with hidden sections the author wrote.
        let notes = DraftIn {
            kind: "scenario".into(),
            name: String::new(),
            description: "heist in a floating sky city. crew of 3: Vex (pilot, nervous), Old Marrow (safecracker, deaf in one ear), Juno (face, lies constantly). target is the Duke's vault during the Storm Festival.\n\n## Milestones\n- Steal the vault key from the Duke's steward".into(),
            goal: String::new(),
            cast: None,
            introductions: Vec::new(),
        };
        let t = std::time::Instant::now();
        let r = card_assist(&ai, AssistIn { field: "description".into(), card: notes.clone(), members: Vec::new(), instructions: String::new(), player: None, premise: String::new(), profile: profile() }).await;
        timed("assist description (scenario)", t);
        let mut scenario = notes.clone();
        match &r {
            Ok(desc) => {
                println!("{desc}\n");
                let open = crate::world::scenario::split(desc);
                c.sections("scenario description", &open.0, &SCENARIO, 3);
                c.check(open.1.as_deref().is_some_and(|h| h.contains("Steal the vault key")), "scenario description: the author's Milestones kept as written, still hidden");
                for n in ["Vex", "Marrow", "Juno"] {
                    c.check(desc.contains(n), format!("scenario description: keeps {n}"));
                }
                scenario.description = desc.clone();
            }
            Err(e) => c.check(false, format!("assist description failed: {e}")),
        }

        let t = std::time::Instant::now();
        let name = card_assist(&ai, AssistIn { field: "name".into(), card: scenario.clone(), members: Vec::new(), instructions: String::new(), player: None, premise: String::new(), profile: profile() }).await;
        timed("assist name", t);
        match &name {
            Ok(n) => {
                println!("NAME {n:?}");
                c.text("name", n);
                c.check(n.chars().count() <= 80 && !n.contains('\n'), "name: one short line");
                scenario.name = n.clone();
            }
            Err(e) => c.check(false, format!("assist name failed: {e}")),
        }

        let t = std::time::Instant::now();
        let goal = card_assist(&ai, AssistIn { field: "goal".into(), card: scenario.clone(), members: Vec::new(), instructions: String::new(), player: None, premise: String::new(), profile: profile() }).await;
        timed("assist goal", t);
        match &goal {
            Ok(g) => {
                println!("GOAL {g:?}");
                c.text("goal", g);
                scenario.goal = g.clone();
            }
            Err(e) => c.check(false, format!("assist goal failed: {e}")),
        }

        let t = std::time::Instant::now();
        let intro = card_assist(&ai, AssistIn { field: "introduction".into(), card: scenario.clone(), members: Vec::new(), instructions: "start right as the storm hits".into(), player: None, premise: String::new(), profile: profile() }).await;
        timed("assist introduction", t);
        match &intro {
            Ok(i) => {
                println!("--- INTRO:\n{i}\n");
                c.intro("scenario intro", i);
                c.check(i.to_lowercase().contains("storm"), "scenario intro: follows the instructions (the storm)");
                c.check(!i.contains(&*scenario.goal) || scenario.goal.is_empty(), "scenario intro: the hidden goal stays out");
            }
            Err(e) => c.check(false, format!("assist introduction failed: {e}")),
        }

        // A Player Card and the profile.
        let t = std::time::Instant::now();
        let p = person_assist(&ai, PersonAssistIn { kind: "player".into(), name: "Wren".into(), description: "courier, 19, fast runner, carries a sealed letter, bad at fighting, grew up on the docks".into(), instructions: String::new() }).await;
        timed("assist player", t);
        match &p {
            Ok(d) => {
                println!("{d}\n");
                c.sections("player description", d, &PLAYER, 3);
                c.check(d.contains("letter") && d.to_lowercase().contains("dock"), "player description: keeps the letter and the docks");
            }
            Err(e) => c.check(false, format!("assist player failed: {e}")),
        }
        let t = std::time::Instant::now();
        let pr = person_assist(&ai, PersonAssistIn { kind: "profile".into(), name: "Chloe".into(), description: "i like dark fantasy and slow burn romance, hate when stories rush. be casual with me".into(), instructions: String::new() }).await;
        timed("assist profile", t);
        match &pr {
            Ok(d) => {
                println!("{d}\n");
                c.sections("profile", d, &PROFILE, 1);
                let l = d.to_lowercase();
                c.check(l.contains("fantasy") && l.contains("casual"), "profile: keeps what was written");
                c.check(d.chars().count() < 900, format!("profile: adds nothing much ({} chars)", d.chars().count()));
            }
            Err(e) => c.check(false, format!("assist profile failed: {e}")),
        }

        // Codex: one entry, then new ones.
        let entries = vec![
            EntryIn { id: "e1".into(), keywords: vec!["Saltmarsh".into()], description: "fishing town, foggy".into() },
            EntryIn { id: "e2".into(), keywords: vec!["Lantern".into(), "Lanterns".into()], description: "Lantern Guild keeps the lighthouse.".into() },
        ];
        let t = std::time::Instant::now();
        let one = lore_assist(&ai, LoreIn { field: "entry".into(), name: "Saltmarsh Lore".into(), entries: entries.clone(), cards: vec![LoreCardIn { kind: "world".into(), name: "Saltmarsh".into() }], target: "e1".into(), instructions: String::new() }).await;
        timed("assist codex entry", t);
        match &one {
            Ok(v) => {
                println!("{v:#}\n");
                c.text("codex entry", v["description"].as_str().unwrap_or(""));
                let kw: Vec<&str> = v["keywords"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                c.check(kw.iter().all(|k| !k.contains([' ', ',', '.'])), format!("codex entry: single word keywords {kw:?}"));
                c.check(kw.iter().all(|k| !k.eq_ignore_ascii_case("lantern") && !k.eq_ignore_ascii_case("lanterns")), "codex entry: no keyword another entry has");
                c.check(v["description"].as_str().unwrap_or("").to_lowercase().contains("fog"), "codex entry: keeps the fog");
            }
            Err(e) => c.check(false, format!("assist codex entry failed: {e}")),
        }
        let t = std::time::Instant::now();
        let many = lore_assist(&ai, LoreIn { field: "entries".into(), name: "Saltmarsh Lore".into(), entries: entries.clone(), cards: vec![LoreCardIn { kind: "world".into(), name: "Saltmarsh".into() }], target: String::new(), instructions: "three entries about the people who went missing".into() }).await;
        timed("assist codex entries", t);
        match &many {
            Ok(v) => {
                println!("{v:#}\n");
                let list = v["entries"].as_array().cloned().unwrap_or_default();
                c.check(!list.is_empty(), format!("codex entries: some came back ({})", list.len()));
                let mut seen: Vec<String> = Vec::new();
                for (i, e) in list.iter().enumerate() {
                    c.text(&format!("codex new entry {i}"), e["description"].as_str().unwrap_or(""));
                    for k in e["keywords"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                        c.check(!k.contains([' ', ',', '.']), format!("codex new entry {i}: single word keyword {k:?}"));
                        c.check(!seen.iter().any(|s| s.eq_ignore_ascii_case(k)), format!("codex new entry {i}: {k:?} not used twice"));
                        seen.push(k.to_string());
                    }
                }
            }
            Err(e) => c.check(false, format!("assist codex entries failed: {e}")),
        }

        println!("\n=== LAB DESIGNER: all done in {:.0}s", began.elapsed().as_secs_f32());
        stop(&ai, &data);
        c.done("ASSIST");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore]
    async fn lab_designer_wizard_live() {
        let (ai, data) = start();
        let began = std::time::Instant::now();
        ai.engine.narrator.ready().await.unwrap();
        println!("\n=== LAB WIZARD: engine ready in {:.0}s\n", began.elapsed().as_secs_f32());
        let mut c = Checks::default();

        let mut draft = DraftIn { kind: "character".into(), cast: Some("solo".into()), ..Default::default() };
        let mut talk: Vec<(String, String)> = vec![("wizard".into(), "Hey Chloe! What are we making today?".into())];
        let says = [
            "a grumpy vampire librarian who secretly loves romance novels. she's like 400 years old",
            "call her Isolde. she runs a night library in a rainy port city, and she's annoyed that I keep returning books late",
            "perfect, now write her an introduction where I show up at closing time with an overdue book",
        ];
        for (i, s) in says.iter().enumerate() {
            talk.push(("user".into(), s.to_string()));
            let messages = talk.iter().map(|(r, t)| WizardMessage { role: r.clone(), text: t.clone() }).collect();
            let t = std::time::Instant::now();
            let out = card_wizard(&ai, WizardIn { draft: draft.clone(), messages, profile: profile() }).await;
            timed(&format!("wizard turn {}", i + 1), t);
            let Ok(out) = out else {
                c.check(false, format!("wizard turn {} failed: {}", i + 1, out.err().unwrap_or_default()));
                break;
            };
            println!("--- USER: {s}\n--- WIZARD: {}\n--- DRAFT: {} {:?} ({} intros)\n{}\n", out.reply, out.draft.kind, out.draft.name, out.draft.introductions.len(), out.draft.description);
            let n = i + 1;
            c.text(&format!("wizard reply {n}"), &out.reply);
            c.check(!out.reply.contains('<') && !out.reply.contains("player_role") && !out.reply.contains("sections"), format!("wizard reply {n}: speaks plainly, no tags or fields"));
            c.check(out.reply.chars().count() <= 900, format!("wizard reply {n}: brief ({} chars)", out.reply.chars().count()));
            c.check(out.draft.kind == "character", format!("wizard turn {n}: still a character"));
            if !out.draft.description.is_empty() {
                c.sections(&format!("wizard draft {n}"), &out.draft.description, &card_tags(), 1);
            }
            match n {
                1 => {
                    c.check(!out.draft.description.is_empty(), "wizard turn 1: the draft is filled in at once");
                    let l = out.draft.description.to_lowercase();
                    c.check(l.contains("vampire") && l.contains("librar"), "wizard turn 1: keeps vampire librarian");
                }
                2 => {
                    c.check(out.draft.name.contains("Isolde"), format!("wizard turn 2: named Isolde ({:?})", out.draft.name));
                    c.check(out.draft.description.to_lowercase().contains("late"), "wizard turn 2: the late books made it in");
                    let before = parse(&draft.description).1.len();
                    let after = parse(&out.draft.description).1.len();
                    c.check(after >= before, format!("wizard turn 2: no section lost ({before} to {after})"));
                }
                _ => {
                    c.check(!out.draft.introductions.is_empty(), "wizard turn 3: an introduction was written when asked");
                    c.check(out.draft.introductions.len() >= draft.introductions.len(), "wizard turn 3: the introductions before it stay");
                    if let Some(i) = out.draft.introductions.last() {
                        println!("--- INTRO:\n{i}\n");
                        c.intro("wizard intro", i);
                        c.check(i.to_lowercase().contains("book"), "wizard intro: the overdue book");
                    }
                    c.check(out.draft.name.contains("Isolde"), "wizard turn 3: the name stays");
                }
            }
            talk.push(("wizard".into(), out.reply.clone()));
            draft = out.draft.as_in();
        }

        // A short Quick Play story kept as a card.
        let story: StoryIn = serde_json::from_value(json!({
            "chatId": "lab-designer-story",
            "card": { "kind": "world", "name": "Saltmarsh", "description": "<setting>\nA foggy fishing town where people vanish at night.\n</setting>\n\n<player_role>\n{{user}} runs a tiny potion shop on the harbor.\n</player_role>" },
            "player": { "name": "Wren", "description": "" },
            "profile": { "pronouns": "she/her", "perspective": "second", "length": "medium" },
            "history": [
                { "id": "i", "role": "narrator", "text": "Fog curls under the door of your potion shop. Old Hessa, the net mender, leans on your counter. \"Third one this month,\" she says. \"The Talbot boy. Gone from his bed.\"" },
                { "id": "p1", "role": "player", "text": "\"Did anyone see anything? Lights on the water?\" I start grinding moonwort while I listen." },
                { "id": "n1", "role": "narrator", "text": "Hessa lowers her voice. \"Lights, aye. Green ones, out past the Drowned Bell, where the old chapel sank. The Lantern Guild says it's marsh gas. Their master, Corwin Vale, won't let anyone row out.\"" }
            ]
        }))
        .unwrap();
        let t = std::time::Instant::now();
        let kept = card_from_story(&ai, story).await;
        timed("story to card", t);
        match &kept {
            Ok(d) => {
                println!("KIND {} | NAME {:?} | GOAL {:?}\n{}\n", d.kind, d.name, d.goal, d.description);
                for (i, intro) in d.introductions.iter().enumerate() {
                    println!("--- INTRO {}:\n{intro}\n", i + 1);
                    c.intro(&format!("kept intro {}", i + 1), intro);
                }
                c.check(d.introductions.len() == 2, "story to card: two introductions");
                c.sections("kept description", &d.description, &card_tags(), 3);
                for n in ["Hessa", "Corwin", "Drowned Bell", "Lantern Guild"] {
                    c.check(d.description.contains(n), format!("story to card: keeps {n}"));
                }
                c.check(!d.description.contains("Wren"), "story to card: written for whoever plays next ({{user}}), not Wren");
            }
            Err(e) => c.check(false, format!("story to card failed: {e}")),
        }

        println!("\n=== LAB WIZARD: all done in {:.0}s", began.elapsed().as_secs_f32());
        stop(&ai, &data);
        c.done("WIZARD");
    }
}
