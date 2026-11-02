//! Prompt assembly: the Gemma 4 chat template, the story context the frontend sends, and the
//! data blocks around each job's prompt text (prompt.rs). Rust builds every token, so
//! cache prefixes are predictable.

use serde::Deserialize;

use super::prompt;
use crate::world::speech;

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CardIn {
    pub kind: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub cast: Option<String>,
}

#[derive(Deserialize, Clone)]
pub struct PersonIn {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Deserialize, Clone)]
pub struct CodexEntryIn {
    pub id: String,
    pub keywords: Vec<String>,
    pub description: String,
}

#[derive(Deserialize, Clone)]
pub struct ProfileIn {
    #[serde(default)]
    pub pronouns: String,
    #[serde(default)]
    pub tone: String,
    #[serde(default)]
    pub perspective: String,
    #[serde(default)]
    pub length: String,
}

#[derive(Deserialize, Clone)]
pub struct MessageIn {
    pub id: String,
    /// "narrator" or "player"
    pub role: String,
    pub text: String,
    /// Sent after the epilogue, out of the story.
    #[serde(default)]
    pub afterword: bool,
    /// The epilogue written after the player gave up.
    #[serde(default)]
    pub epilogue: bool,
    /// The opening of a new life in a world the last hero died in.
    #[serde(default)]
    pub opening: bool,
}

/// The life before this one, for a story started with New Life.
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LegacyIn {
    pub previous_name: String,
    pub epilogue: String,
    /// How long ago they died, in words: "3 years".
    pub elapsed: String,
}

/// Everything a job needs about the story, sent by the play screen.
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct StoryIn {
    pub chat_id: String,
    pub card: CardIn,
    #[serde(default)]
    pub members: Vec<PersonIn>,
    pub player: PersonIn,
    #[serde(default)]
    pub codex: Vec<CodexEntryIn>,
    pub profile: ProfileIn,
    pub history: Vec<MessageIn>,
    /// The narrator message being rerolled (left out of history), so its world changes are
    /// stashed instead of thrown away.
    #[serde(default)]
    pub reroll_of: Option<String>,
    /// Set when this story is a New Life after a previous hero's death.
    #[serde(default)]
    pub legacy: Option<LegacyIn>,
}

/* Gemma 4 template */

pub const BOS: &str = "<bos>";

/// Removes template markers without trimming, for text that sits right next to other text.
pub fn strip_markers(s: &str) -> String {
    let mut t = s.to_string();
    for m in ["<|turn>", "<turn|>", "<|channel>", "<channel|>", "<bos>", "<eos>", "<|think|>"] {
        t = t.replace(m, "");
    }
    t
}

/// Removes template markers from user or model text so nothing can break the prompt structure.
pub fn clean(s: &str) -> String {
    strip_markers(s.trim())
}

pub fn turn(role: &str, body: &str) -> String {
    format!("<|turn>{role}\n{body}<turn|>\n")
}

/// Opens the model's turn with an empty thought block, so thinking is skipped. History model turns
/// keep the same empty block so every new prompt extends the last one exactly.
pub const MODEL_OPEN: &str = "<|turn>model\n<|channel>thought\n<channel|>";

pub fn model_turn(text: &str) -> String {
    format!("{MODEL_OPEN}{}<turn|>\n", clean(text))
}

/// For attribute values only. Bodies stay as written so the model never echoes entities.
pub fn attr(s: &str) -> String {
    s.replace('"', "'").replace('<', "").replace('>', "")
}

/* Data blocks. These carry facts, never instructions; every instruction lives in prompt.rs. */

/// Joins an instruction text and a data block, skipping the instruction while it's still empty.
fn system(instructions: &str, data: &str) -> String {
    let i = instructions.trim();
    if i.is_empty() { data.to_string() } else { format!("{i}\n\n{data}") }
}

/// The player's story settings, as data for the prompts to use.
pub fn profile_block(s: &StoryIn) -> String {
    format!(
        "<profile perspective=\"{}\" pronouns=\"{}\" tone=\"{}\" length=\"{}\"/>\n",
        attr(&s.profile.perspective),
        attr(&s.profile.pronouns),
        attr(&s.profile.tone),
        attr(&s.profile.length)
    )
}

/// The card, any group members, and the player character, as tagged blocks.
pub fn world_block(s: &StoryIn, max_desc: usize) -> String {
    let cut = |t: &str| -> String {
        let t = clean(t);
        if t.chars().count() > max_desc { t.chars().take(max_desc).collect::<String>() + "..." } else { t }
    };
    let tag = match s.card.kind.as_str() {
        "world" => "world",
        "scenario" => "scenario",
        _ => "character",
    };
    let cast = if tag == "character" { format!(" cast=\"{}\"", attr(s.card.cast.as_deref().unwrap_or("solo"))) } else { String::new() };
    let mut out = format!("<{tag} name=\"{}\"{cast}>\n{}\n</{tag}>\n", attr(&clean(&s.card.name)), cut(&s.card.description));
    for m in &s.members {
        out += &format!("<member name=\"{}\">\n{}\n</member>\n", attr(&clean(&m.name)), cut(&m.description));
    }
    out += &format!("<player name=\"{}\">\n{}\n</player>\n", attr(&clean(&s.player.name)), cut(&s.player.description));
    out
}

/* Narrator */

pub fn narrator_system(s: &StoryIn) -> String {
    system(prompt::NARRATOR, &(profile_block(s) + &world_block(s, 6000) + &legacy_block(s)))
}

/// The hero who died before this one, and what happened after.
pub fn legacy_block(s: &StoryIn) -> String {
    match &s.legacy {
        Some(l) => format!(
            "<previous_life name=\"{}\" died=\"{} ago\">\n{}\n</previous_life>\n",
            attr(&clean(&l.previous_name)),
            attr(&l.elapsed),
            clean(&l.epilogue)
        ),
        None => String::new(),
    }
}

/// Asks the narrator to open the new life. Stays in history in front of the opening.
pub fn new_life_request() -> String {
    let i = prompt::NEW_LIFE.trim();
    if i.is_empty() { turn("user", "<new_life/>") } else { turn("user", &format!("<new_life>\n{i}\n</new_life>")) }
}

/// Reads an epilogue for how much time it covers.
pub fn time_skip_prompt(s: &StoryIn, epilogue: &str) -> String {
    let sys = system(prompt::TIME_SKIP, &world_block(s, 1500));
    BOS.to_string() + &turn("system", &sys) + &turn("user", &format!("<epilogue>\n{}\n</epilogue>", clean(epilogue))) + MODEL_OPEN
}

/// A player's turn: their words plus the GM note (if any) that rides along with it.
pub fn player_turn(text: &str, note: &str) -> String {
    let t = clean(text);
    let body = if t.is_empty() { "<player_waits/>".to_string() } else { format!("<player>\n{t}\n</player>") };
    if note.is_empty() { turn("user", &body) } else { turn("user", &format!("{body}\n<gm>\n{note}\n</gm>")) }
}

/// A message the player sends after the epilogue, outside the story.
pub fn afterword_turn(text: &str) -> String {
    turn("user", &format!("<afterword>\n{}\n</afterword>", clean(text)))
}

/// The player gave up after dying. Carries the epilogue and afterword instructions once, so the
/// conversation after it stays append-only.
pub fn epilogue_request() -> String {
    let body = [prompt::EPILOGUE.trim(), prompt::AFTERWORD.trim()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("\n\n");
    if body.is_empty() { turn("user", "<player_gave_up/>") } else { turn("user", &format!("<player_gave_up>\n{body}\n</player_gave_up>")) }
}

/// Stands in for the player turn before an introduction, so the story opens with a user turn.
pub fn story_start() -> String {
    turn("user", "<story_start/>")
}

/// Short plain transcript for side jobs that don't need the whole story.
pub fn transcript(s: &StoryIn, history: &[MessageIn], max_msgs: usize) -> String {
    let start = history.len().saturating_sub(max_msgs);
    let narrator = clean(&s.card.name);
    let player = clean(&s.player.name);
    history[start..]
        .iter()
        .filter(|m| !m.text.trim().is_empty())
        .map(|m| {
            let who = if m.role == "player" { &player } else { &narrator };
            format!("{who}: {}", clean(&m.text))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/* Director */

/// The Director writes as the player, so it reads the story as it is, dialogue and all. <state>
/// is the same scene the interpreter sees, so its choices can carry their actions by id.
pub fn director_prompt(s: &StoryIn, state_json: &str) -> String {
    let sys = system(prompt::DIRECTOR, &(profile_block(s) + &world_block(s, 1500)));
    let story = transcript(s, &s.history, 8);
    BOS.to_string() + &turn("system", &sys) + &turn("user", &format!("<state>\n{state_json}\n</state>\n<story>\n{story}\n</story>")) + MODEL_OPEN
}

/* Author */

pub fn author_prompt(s: &StoryIn, before: &str, selected: &str, after: &str, user_note: &str) -> String {
    let sys = system(prompt::AUTHOR, &(profile_block(s) + &world_block(s, 1200)));
    let story = transcript(s, &s.history, 4);
    let note = clean(user_note);
    let note = if note.is_empty() { String::new() } else { format!("\n<instructions>{note}</instructions>") };
    BOS.to_string()
        + &turn("system", &sys)
        + &turn(
            "user",
            &format!(
                "<story>\n{story}\n</story>\n<passage>{}<rewrite>{}</rewrite>{}</passage>{note}",
                strip_markers(before),
                strip_markers(selected),
                strip_markers(after)
            ),
        )
        + MODEL_OPEN
}

/* Interpreter */

/// The interpreter reads the player's newest message against what their character can perceive
/// and carry (<state>, by short local ids) and the few messages before it, and says what they're
/// attempting. The system turn never changes, so its slot only processes the new part.
pub fn interpreter_prompt(s: &StoryIn, state_json: &str, player_text: &str) -> String {
    let before = &s.history[..s.history.len().saturating_sub(1)];
    let story = interpreter_story(s, before);
    let user = format!("<state>\n{state_json}\n</state>\n<story>\n{story}\n</story>\n<player>\n{}\n</player>", clean(&speech::without(player_text)));
    interpreter_prefix() + &turn("user", &user) + MODEL_OPEN
}

/// The few messages before the player's turn, with every piece of dialogue taken out.
pub fn interpreter_story(s: &StoryIn, before: &[MessageIn]) -> String {
    let quiet: Vec<MessageIn> = before.iter().map(|m| MessageIn { text: speech::without(&m.text), ..m.clone() }).collect();
    transcript(s, &quiet, 4)
}

/// The part of every interpreter prompt that never changes, for warming its slot ahead of time.
pub fn interpreter_prefix() -> String {
    BOS.to_string() + &turn("system", prompt::INTERPRETER.trim())
}

/* Tracker */

/// The tracker reads one finished narrator message and lists only what changed. It sees only the
/// slice of state it needs (<state>), and on a retry, its last attempt and why Rust refused it.
/// Dialogue never reaches it: what people say is taken out of the narration here, and Rust checks
/// every change's quote against the same text, so no change can come from inside the quotes.
pub fn tracker_prompt(s: &StoryIn, state_json: &str, narration: &str, retry: Option<(&str, &str)>) -> String {
    let sys = system(prompt::TRACKER, &world_block(s, 800));
    let mut user = format!("<state>\n{state_json}\n</state>\n<narration>\n{}\n</narration>", clean(&speech::without(narration)));
    if let Some((attempt, refused)) = retry {
        user += &format!("\n<previous_attempt>\n{attempt}\n</previous_attempt>\n<refused>\n{refused}\n</refused>");
    }
    BOS.to_string() + &turn("system", &sys) + &turn("user", &user) + MODEL_OPEN
}

/* Crafter */

/// A character sheet from a name and description.
pub fn crafter_prompt(s: &StoryIn, name: &str, description: &str) -> String {
    // The card and any members, without the story's player block (the character is the subject).
    let block = world_block(s, 1500);
    let card = block[..block.rfind("<player name=").unwrap_or(block.len())].trim_end().to_string();
    let sys = system(prompt::CRAFTER, &card);
    let user = format!("<character name=\"{}\">\n{}\n</character>", attr(&clean(name)), clean(description));
    BOS.to_string() + &turn("system", &sys) + &turn("user", &user) + MODEL_OPEN
}

/* Cartographer */

/// The Cartographer's system turn is the same for every job in a story, so its slot keeps it.
fn cartographer_prefix(s: &StoryIn) -> String {
    BOS.to_string() + &turn("system", &system(prompt::CARTOGRAPHER, &world_block(s, 2000)))
}

/// The place the story opens in, from its first narrator message (dialogue taken out).
pub fn cartographer_start_prompt(s: &StoryIn, known_places: &[String]) -> String {
    let opening = s.history.iter().find(|m| m.role == "narrator" && !m.text.trim().is_empty()).map(|m| clean(&speech::without(&m.text))).unwrap_or_default();
    let mut user = String::from("<start/>\n");
    user += &if opening.is_empty() { "<opening/>".to_string() } else { format!("<opening>\n{opening}\n</opening>") };
    if !known_places.is_empty() {
        user += &format!("\n<known_places>{}</known_places>", known_places.iter().map(|n| clean(n)).collect::<Vec<_>>().join(", "));
    }
    cartographer_prefix(s) + &turn("user", &user) + MODEL_OPEN
}

/// A place one step ahead of the player, within what Rust rolled for it.
pub fn cartographer_build_prompt(s: &StoryIn, place: &str, budget: &crate::world::build::Budget) -> String {
    let b = budget;
    let user = format!(
        "<build/>\n{place}\n<budget>\nPeople: up to {}, plus exactly {} hostile at tier {}.\nItems: up to {}.\nFeatures: up to {}.\nNew ways on: {} to {}.\nHidden things: at most {}.\n</budget>",
        b.people_max, b.hostiles, b.hostile_tier, b.items_max, b.features_max, b.exits_min, b.exits_max, b.hidden
    );
    cartographer_prefix(s) + &turn("user", &user) + MODEL_OPEN
}

/// A far destination the player named, and the road to it from where they are.
pub fn cartographer_journey_prompt(s: &StoryIn, from: &str, destination: &str, method: &str, known_places: &[String]) -> String {
    let mut user = format!("<journey/>\n<from>\n{from}\n</from>\n<destination method=\"{}\">{}</destination>", attr(method), clean(destination));
    if !known_places.is_empty() {
        user += &format!("\n<known_places>{}</known_places>", known_places.iter().map(|n| clean(n)).collect::<Vec<_>>().join(", "));
    }
    cartographer_prefix(s) + &turn("user", &user) + MODEL_OPEN
}

/// Who or what a journey runs into, at what the referee rolled.
pub fn cartographer_encounter_prompt(s: &StoryIn, e: &crate::world::map::Encounter, place: &str) -> String {
    let user = format!(
        "<encounter/>\n<rolled category=\"{}\" rarity=\"{}\" threat_tier=\"{}\" terrain=\"{}\" time=\"{}\"{}/>\n{place}",
        format!("{:?}", e.nature).to_lowercase(),
        format!("{:?}", e.rarity).to_lowercase(),
        e.threat_tier,
        attr(&e.terrain),
        if e.at_night { "night" } else { "day" },
        if e.camping { " camping=\"true\"" } else { "" }
    );
    cartographer_prefix(s) + &turn("user", &user) + MODEL_OPEN
}
