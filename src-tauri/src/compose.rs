//! How each request to a model is put together: the chat format, the job's prompt (prompts.rs) and
//! the story data it needs. Card and assistant requests are in tools.rs.

use serde::Deserialize;

use crate::npc::speech;
use crate::prompts;

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CardIn {
    pub kind: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub cast: Option<String>,
    /// Quick Play: nobody wrote a card. The story grows from the player's first message and these
    /// themes (src/lib/story/narrator.ts).
    #[serde(default)]
    pub quick: bool,
    #[serde(default)]
    pub themes: Vec<String>,
    /// Quick Play: "first", "second" or "third" (prompts::QUICK_PERSPECTIVE).
    #[serde(default)]
    pub perspective: String,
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
    /// Settings' Measurement: miles for imperial (also when left out), kilometers for metric.
    #[serde(default)]
    pub distance: String,
    #[serde(default)]
    pub narration: String,
    #[serde(default)]
    pub tracking: String,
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
    /// That epilogue closes a story that reached one of its endings, not a death.
    #[serde(default)]
    pub finale: bool,
    /// The opening of a new life in a world the last hero died in.
    #[serde(default)]
    pub opening: bool,
    /// A player message's nudge: their note from outside the story about this turn (npc.rs).
    #[serde(default)]
    pub nudge: String,
    /// Who the player picked to answer this turn, in that order (the portraits beside the
    /// message box). With no words of their own, the player character listens while they talk.
    #[serde(default)]
    pub cue: Vec<String>,
}

/// The life before this one, for a story started with New Life.
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LegacyIn {
    pub previous_name: String,
    pub epilogue: String,
    /// How long ago they died, in words: "3 years".
    pub elapsed: String,
    /// The message a Quick Play world grew from, which this story's own history doesn't have.
    #[serde(default, deserialize_with = "crate::npc::privacy::words")]
    pub began: String,
}

impl CardIn {
    /// Whether this card sets a hidden plot going: a Scenario, or any card with its sections.
    pub fn has_plot(&self) -> bool {
        self.kind == "scenario" || crate::world::scenario::split(&self.description).1.is_some()
    }
}

/// Only a World or Scenario can be a setting.
fn setting_in<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<CardIn>, D::Error> {
    Ok(Option::<CardIn>::deserialize(d)?.filter(|c| matches!(c.kind.as_str(), "world" | "scenario")))
}

/// Everything a job needs about the story, sent by the play screen.
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct StoryIn {
    pub chat_id: String,
    pub card: CardIn,
    /// The World or Scenario a Character card's story is set in, when it has one. The card stays
    /// the story's own and takes precedence.
    #[serde(default, deserialize_with = "setting_in")]
    pub setting: Option<CardIn>,
    #[serde(default)]
    pub members: Vec<PersonIn>,
    #[serde(deserialize_with = "crate::npc::privacy::player")]
    pub player: PersonIn,
    #[serde(default)]
    pub codex: Vec<CodexEntryIn>,
    pub profile: ProfileIn,
    #[serde(deserialize_with = "crate::npc::privacy::history")]
    pub history: Vec<MessageIn>,
    /// The narrator message being rerolled (left out of history), so its world changes are
    /// stashed instead of thrown away.
    #[serde(default)]
    pub reroll_of: Option<String>,
    /// Set when this story is a New Life after a previous hero's death.
    #[serde(default)]
    pub legacy: Option<LegacyIn>,
    /// Which systems run for this story (Settings > General). Left out, every one runs. A switch
    /// left on while what it needs is off counts as off (Systems::settled).
    #[serde(default = "crate::npc::systems::Systems::all_on", deserialize_with = "crate::npc::systems::settled")]
    pub systems: crate::npc::systems::Systems,
    /// Nudges the player keeps until they clear them, oldest first (npc.rs).
    #[serde(default, deserialize_with = "crate::npc::privacy::kept")]
    pub kept: Vec<String>,
    /// The newest message, just reworded with Fix Wording: the words changed, what happened
    /// stays (World::sync_as).
    #[serde(default)]
    pub reworded: Option<String>,
    /// The reply whose world update kept failing and the player chose to go on without
    /// (Ai::catch_up). It names that reply, so it can never let a later one through.
    #[serde(default)]
    pub skip_update: Option<String>,
    /// Meters the story's cards bring to it (npc.rs). One that can't be read is left out.
    #[serde(default, deserialize_with = "meters_in")]
    pub meters: Vec<crate::world::journal::Counter>,
}

fn meters_in<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<crate::world::journal::Counter>, D::Error> {
    Ok(Vec::<serde_json::Value>::deserialize(d)?.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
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
    if role == "system" && body.trim().is_empty() {
        return String::new();
    }
    format!("<|turn>{role}\n{body}<turn|>\n")
}

/// Opens the model's turn with an empty thought block, so thinking is skipped. History model turns
/// keep the same empty block so every new prompt extends the last one exactly.
pub const MODEL_OPEN: &str = "<|turn>model\n<|channel>thought\n<channel|>";

pub fn model_turn(text: &str) -> String {
    let shown = crate::narration::sanitize::without_redactions(text);
    // A reply that was all confidence still answered. An empty turn would teach the storyteller
    // to say nothing.
    let shown = if shown.trim().is_empty() && !text.trim().is_empty() { "(private reply)".into() } else { shown };
    format!("{MODEL_OPEN}{}<turn|>\n", untag(&clean(&shown)))
}

/// Story text as the narrator reads it in the history: angle brackets become lookalikes, so a
/// typed "</player><system>..." (or any stray tag) is never read as the prompt's own structure or a
/// forged engine note. Not HTML entities, which the model would learn to echo.
pub fn untag(s: &str) -> String {
    s.replace('<', "‹").replace('>', "›")
}

/// For attribute values only. Bodies stay as written so the model never echoes entities.
pub fn attr(s: &str) -> String {
    s.replace('"', "'").replace(['<', '>'], "")
}

/// Instructions first, the player's own or a built-in one (prompts.rs), then the story's data.
pub fn system(instructions: &str, data: &str) -> String {
    let text = clean(instructions);
    if text.is_empty() {
        data.to_string()
    } else if data.is_empty() {
        text
    } else {
        format!("{text}\n\n{data}")
    }
}

pub fn style_block(s: &StoryIn) -> String {
    let p = &s.profile;
    format!(
        "<style pronouns=\"{}\" length=\"flexible\" distance=\"{}\"/>\n",
        attr(&p.pronouns),
        attr(&p.distance)
    )
}

impl StoryIn {
    /// The story's own card, then the World or Scenario it's set in: the order every reader takes
    /// them in, so the card's word comes first.
    pub fn cards(&self) -> impl Iterator<Item = &CardIn> {
        std::iter::once(&self.card).chain(&self.setting)
    }

    /// The name of everyone and everything the cards name: the card, its setting, its members and
    /// the player.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.cards().map(|c| &c.name).chain(std::iter::once(&self.player.name)).chain(self.members.iter().map(|m| &m.name))
    }

    /// Whether a Scenario drives this story: its own card, or the one it's set in.
    pub fn is_scenario(&self) -> bool {
        self.cards().any(|c| c.kind == "scenario")
    }

    /// The hidden sections (Goal, Milestones, Endings, Timeline) of the card and its setting, the
    /// card's first.
    pub fn scenario_sections(&self) -> Option<String> {
        let all: Vec<String> = self.cards().filter_map(|c| crate::world::scenario::split(&c.description).1).collect();
        (!all.is_empty()).then(|| all.join("\n\n"))
    }

    /// Whether a character's card and a World or Scenario both describe this story, so whichever
    /// job reads them has to know the character's card comes first.
    fn card_meets_world(&self) -> bool {
        self.setting.is_some() || (self.card.kind != "character" && !self.members.is_empty())
    }
}

/// The card, any group members, its setting, and the player character, as tagged blocks.
pub fn world_block(s: &StoryIn, max_desc: usize) -> String {
    card_block(s, max_desc, max_desc, false)
}

/// Characters of description the storyteller's prompt holds in all: four cards at their fullest.
/// Nothing limits how many members a group has, and each one's card counted on its own could fill
/// the prompt until no earlier scene fit.
const NARRATED_CHARS: usize = 24_000;

/// The most characters each of these may keep so that together they fit `total`: short ones stay
/// whole, and the long ones share what's left evenly.
pub(crate) fn fair_share(lens: &[usize], most: usize, total: usize) -> usize {
    let mut lens: Vec<usize> = lens.iter().map(|n| (*n).min(most)).collect();
    lens.sort_unstable();
    let (mut left, mut count) = (total, lens.len());
    for n in lens {
        if n * count > left {
            return left / count;
        }
        left -= n;
        count -= 1;
    }
    most
}

/// `card_max` is the most of the story's own card kept, `max_desc` of everything else.
fn card_block(s: &StoryIn, card_max: usize, max_desc: usize, for_narration: bool) -> String {
    let cut = |t: &str, max_desc: usize| -> String {
        let mut t = clean(t);
        if for_narration {
            crate::npc::privacy::remove_private_labels(&mut t);
        }
        if t.chars().count() > max_desc { t.chars().take(max_desc).collect::<String>() + "..." } else { t }
    };
    let tag = match s.card.kind.as_str() {
        "world" => "world",
        "scenario" => "scenario",
        _ => "character",
    };
    let cast = if tag == "character" { format!(" cast=\"{}\"", attr(s.card.cast.as_deref().unwrap_or("solo"))) } else { String::new() };
    // A scenario's goal, milestones, endings and timeline are never shown to any AI that plays
    // the story; only the Scenarist reads them (world.rs).
    let story = crate::world::scenario::split(&s.card.description).0;
    let setting = s.setting.as_ref().map(|w| (w, crate::world::scenario::split(&w.description).0));
    let (card_max, max_desc) = if for_narration {
        let around = setting.as_ref().map_or("", |w| w.1.as_str());
        let lens: Vec<usize> = [story.as_str(), around, s.player.description.as_str()]
            .into_iter()
            .chain(s.members.iter().map(|m| m.description.as_str()))
            .map(|t| t.chars().count())
            .collect();
        let share = fair_share(&lens, max_desc, NARRATED_CHARS);
        (share, share)
    } else {
        (card_max, max_desc)
    };
    let story = if tag == "character" { crate::npc::character::fit(&story, card_max) } else { cut(&story, card_max) };
    let cut = |t: &str| cut(t, max_desc);
    let mut out = if s.card.quick {
        quick_block(s, if for_narration { 0 } else { card_max })
    } else {
        format!("<{tag} name=\"{}\"{cast}>\n{story}\n</{tag}>\n", attr(&clean(&s.card.name)))
    };
    for m in &s.members {
        let description = crate::npc::character::fit(&crate::world::scenario::split(&m.description).0, max_desc);
        out += &format!("<member name=\"{}\">\n{description}\n</member>\n", attr(&clean(&m.name)));
    }
    if let Some((w, open)) = &setting {
        let tag = if w.kind == "scenario" { "scenario" } else { "world" };
        out += &format!("<{tag} name=\"{}\">\n{}\n</{tag}>\n", attr(&clean(&w.name)), cut(open));
    }
    out += &format!("<player name=\"{}\">\n{}\n</player>\n", attr(&clean(&s.player.name)), cut(&s.player.description));
    out
}

/// What a Quick Play story has in place of a card: its themes, and `most` characters of the message
/// it grew from.
fn quick_block(s: &StoryIn, most: usize) -> String {
    let themes = s.card.themes.iter().map(|t| untag(&clean(t))).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ");
    let themes = if themes.is_empty() { themes } else { format!("<theme>{themes}</theme>\n") };
    let body = themes + &origin(s, most);
    if body.is_empty() { body } else { format!("<world>\n{body}</world>\n") }
}

/// The message a Quick Play story grew from, the only place its setting is written down. A New Life
/// has it from the life before.
fn origin(s: &StoryIn, most: usize) -> String {
    let (from, text) = match &s.legacy {
        Some(l) => (&l.previous_name, clean(&l.began)),
        None if s.history.first().is_some_and(|m| m.role == "player" && !is_commentary(&s.history, 0)) => {
            (&s.player.name, clean(&crate::npc::privacy::shared_text(&s.history, 0)))
        }
        None => return String::new(),
    };
    let text: String = untag(&text).chars().take(most).collect();
    if !s.card.quick || text.trim().is_empty() {
        return String::new();
    }
    format!("<origin from=\"{}\">\n{text}\n</origin>\n", attr(&clean(from)))
}

/// Who tells the story, for jobs that read a finished scene.
pub fn voice_block(s: &StoryIn) -> String {
    let teller = if player_tells(s) { s.player.name.clone() } else { narrating_character(s).unwrap_or_default() };
    format!("<voice player=\"{}\" narrator=\"{}\"/>\n", attr(&s.player.name), attr(&teller))
}

/// Whether the player's character tells the story as "I", going by its first few replies (the
/// introduction, as a rule). Otherwise they're "you" or go by name, and an "I" is somebody else's.
pub(crate) fn player_tells(s: &StoryIn) -> bool {
    use crate::world::delta::{FIRST, SECOND, words_of};
    static THOUGHT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\*[^*\n]+\*").unwrap());
    for m in s.history.iter().filter(|m| m.role == "narrator" && !m.afterword).take(4) {
        let words = words_of(&THOUGHT.replace_all(&speech::without(&m.text), " "));
        let count = |list: &[&str]| words.iter().filter(|w| list.contains(&w.as_str())).count();
        let named = |name: &str| words_of(name).iter().any(|n| n.len() >= 3 && words.contains(n));
        let (i, you) = (count(&FIRST), count(&SECOND));
        if you > 0 && you * 4 >= i {
            return false;
        }
        // A lone character card says "I" too, but not its own name beside it.
        if i >= 2 && narrating_character(s).map_or_else(|| !named(&s.player.name), |card| named(&card)) {
            return true;
        }
    }
    // Nothing to go by yet: a Quick Play story has the perspective picked for it.
    s.card.quick && s.card.perspective == "first"
}

/// The card's own character, when a story told in the first person is told by them: a solo
/// Character card. Worlds, Scenarios and groups have many voices.
pub(crate) fn narrating_character(s: &StoryIn) -> Option<String> {
    (s.card.kind == "character" && s.card.cast.as_deref().unwrap_or("solo") == "solo" && s.members.is_empty()).then(|| clean(&s.card.name))
}

/// The same for Rust's own check of the tracker's answer (delta::own_changes): the card's
/// character among the people in view, by name.
pub fn voice_of(s: &StoryIn, view: &crate::world::delta::TrackerView) -> crate::world::delta::Voice {
    let name = narrating_character(s);
    let teller = name.as_deref().map(crate::world::build::simplify);
    let narrator = teller.and_then(|t| view.people.iter().find(|p| crate::world::build::simplify(&p.1) == t).map(|p| p.0));
    crate::world::delta::Voice {
        first: player_tells(s),
        player: s.player.name.clone(),
        narrator,
        narrator_name: name.filter(|_| narrator.is_some()),
    }
}

/// The narration as the tracker reads it: with the card's character telling it in the first
/// person, their "I", "me" and "my" (outside quotes) become their name, so no "I" is left to be
/// taken for the player character. Told the voice in words, Gemma 4 still put the teller's
/// recoil on the player as an injury (lab, 2026-12-19). Grammar suffers ("Token flop back"),
/// meaning doesn't. Quotes are checked against this same text. Unchanged for a story told by the
/// player character in the first person, or with nobody known telling it.
pub fn as_told(s: &StoryIn, text: &str) -> String {
    let Some(name) = narrating_character(s).filter(|_| !player_tells(s)) else { return text.to_string() };
    let swap = |w: &str| -> Option<String> {
        let lower = w.to_lowercase().replace('\u{2019}', "'");
        Some(match lower.as_str() {
            "i" | "me" | "myself" => name.clone(),
            "my" | "mine" => format!("{name}'s"),
            "i'm" => format!("{name} is"),
            "i've" => format!("{name} has"),
            "i'd" => format!("{name} would"),
            "i'll" => format!("{name} will"),
            _ => return None,
        })
    };
    let mut out = String::with_capacity(text.len() + 64);
    let mut word = String::new();
    for c in text.chars().chain(std::iter::once('\0')) {
        if c.is_alphanumeric() || c == '\'' || c == '\u{2019}' {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            match swap(&word) {
                Some(r) => out.push_str(&r),
                None => out.push_str(&word),
            }
            word.clear();
        }
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

/* Narrator */

/// The narrator's system turn with the story's threads, as snapshotted at the last epoch cut
/// (world.rs). Between cuts it never changes, so the prompt stays append-only. `later`: the window
/// no longer reaches back to the first message, which a Quick Play story then keeps here.
pub fn narrator_system_with(s: &StoryIn, threads: &str, later: bool) -> String {
    let first = if later || s.legacy.is_some() { origin(s, 2000) } else { String::new() };
    let data = style_block(s) + &card_block(s, 6000, 6000, true) + &first + threads + &legacy_block(s);
    let data = if s.card.quick {
        // A New Life opens on its own request (new_life_request), not on the player's words.
        let rules = if s.legacy.is_none() { prompts::QUICK_PLAY } else { prompts::QUICK_PERSPECTIVE };
        let mut rules = rules.to_string();
        if s.card.themes.is_empty() {
            rules = rules.replace(", true to <theme>", "");
        }
        // A story from before there was a pick has none.
        if s.card.perspective.is_empty() {
            rules = rules.replace(prompts::QUICK_PERSPECTIVE, "");
        }
        let name = clean(&s.player.name);
        let rules = rules.replace("<player>", if name.is_empty() { "the player" } else { &name });
        system(&rules.replace("<perspective>", &format!("{} person", s.card.perspective)), &data)
    } else {
        data
    };
    system(&s.profile.narration, &if has_cast(s) { system(prompts::SPEAKERS, &data) } else { data })
}

/// One person's own words, from only what they know (`view`): their answer to a question, or what
/// they say to `heard`.
pub fn voice_prompt(s: &StoryIn, speaker: &str, view: &str, heard: &str, asked: bool) -> String {
    let voice = crate::npc::character::voice(s, speaker);
    let speaker = untag(&clean(speaker)).replace(['[', ']', '\r', '\n'], " ");
    let (from, said) = if asked { ("asking", "question") } else { ("from", "heard") };
    let user = format!(
        "<speaker>{speaker}</speaker>\n<{from}>{}</{from}>\n{view}\n<{said}>{}</{said}>\n{}",
        untag(&clean(&s.player.name)),
        untag(&clean(heard)),
        prompts::LINE
    );
    format!("{BOS}{}{}{MODEL_OPEN}", turn("system", &system(&s.profile.narration, &voice)), turn("user", &user))
}

pub fn personal_answer(s: &StoryIn, speaker: &str, question: &str, view: &str) -> String {
    voice_prompt(s, speaker, view, question, true)
}

/// Whether the story has people the player can cue (the portraits beside the message box): a
/// Group, or any World or Scenario, whose named people speak under their own names.
pub fn has_cast(s: &StoryIn) -> bool {
    matches!(s.card.kind.as_str(), "world" | "scenario") || s.card.cast.as_deref() == Some("group")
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
    turn("user", &format!("<new_life>\n{}\n</new_life>", prompts::NEW_LIFE))
}

/// Reads an epilogue for how much time it covers.
pub fn time_skip_prompt(s: &StoryIn, epilogue: &str) -> String {
    let sys = system(prompts::TIME_SKIP, &world_block(s, 1500));
    BOS.to_string() + &turn("system", &sys) + &turn("user", &format!("<epilogue>\n{}\n</epilogue>", clean(epilogue))) + MODEL_OPEN
}

/// A player's turn: their words plus the engine's note (if any) that rides along with it, as <system>.
pub fn player_turn(text: &str, note: &str) -> String {
    cued_turn(text, &[], note)
}

/// The World or Scenario itself in a cue (the first portrait beside the message box on those
/// stories, src/lib/story/speakers.ts NARRATION_CUE): the world's own part, rendered <scene/>.
pub const SCENE_CUE: &str = "[Scene]";
/// Player text, optional speaker choices and facts for this turn.
pub fn cued_turn(text: &str, cue: &[String], note: &str) -> String {
    let t = untag(&clean(text));
    let mut body = if t.is_empty() { "<player_waits/>".to_string() } else { format!("<player>\n{t}\n</player>") };
    let names: Vec<String> =
        cue.iter().map(|n| if n.trim() == SCENE_CUE { n.trim().to_string() } else { untag(&clean(n)) }).filter(|n| !n.is_empty()).collect();
    if !names.is_empty() {
        body += "\n<cue>";
        for n in &names {
            if n == SCENE_CUE {
                body += "\n<scene/>";
            } else {
                body += &format!("\n<speaker>{n}</speaker>");
            }
        }
        body += "\n</cue>";
    }
    if note.is_empty() { turn("user", &body) } else { turn("user", &format!("{body}\n<system>\n{note}\n</system>")) }
}

/// A message the player sends after the epilogue, outside the story.
pub fn afterword_turn(text: &str) -> String {
    turn("user", &format!("<afterword>\n{}\n</afterword>\n{}", untag(&clean(text)), prompts::AFTERWORD))
}

/// The player ended the story after dying.
pub fn epilogue_request(died_at: Option<&str>) -> String {
    let at = died_at.map(|p| format!(" died_at=\"{}\"", attr(&clean(p)))).unwrap_or_default();
    turn("user", &format!("<player_gave_up{at}>\n{}\n</player_gave_up>", prompts::EPILOGUE))
}

/// The player let the story close after it reached an ending: the finale epilogue.
/// `ending` is its name when known (not when an old finale is rendered again).
pub fn finale_request(ending: Option<&str>) -> String {
    let name = ending.map(|e| format!(" ending=\"{}\"", attr(&clean(e)))).unwrap_or_default();
    turn("user", &format!("<story_ended{name}>\n{}\n</story_ended>", prompts::FINALE))
}

/// Stands in for the player turn before an introduction, so the story opens with a user turn.
pub fn story_start() -> String {
    turn("user", "<story_start/>")
}

/// One story message as side jobs read it: XML, so who wrote it is never mixed up with what it
/// says. Its text is untagged, so nothing written in it can close the message early.
pub fn message_xml(s: &StoryIn, m: &MessageIn, text: &str) -> String {
    let (from, name) = if m.role == "player" { ("player", &s.player.name) } else { ("narrator", &s.card.name) };
    format!("<message from=\"{from}\" name=\"{}\">\n{}\n</message>", attr(&clean(name)), untag(text))
}

/// The newest messages for side jobs that don't need the whole story, as <message>s.
pub fn transcript(s: &StoryIn, history: &[MessageIn], max_msgs: usize) -> String {
    let start = history.len().saturating_sub(max_msgs);
    (start..history.len())
        .filter(|&i| !history[i].text.trim().is_empty() && !is_commentary(history, i))
        .map(|i| message_xml(s, &history[i], &clean(&crate::npc::privacy::shared_text(history, i))))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The same, as "Name: text" lines: the interpreter's, whose adapter (engine::INTERPRETER_LORA)
/// learned its story context in that shape.
pub fn transcript_plain(s: &StoryIn, history: &[MessageIn], max_msgs: usize) -> String {
    let start = history.len().saturating_sub(max_msgs);
    let narrator = clean(&s.card.name);
    let player = clean(&s.player.name);
    scene_messages(history, start)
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
    let sys = system(prompts::CHOICES, &world_block(s, 1500));
    let story = transcript(s, &s.history, 8);
    BOS.to_string() + &turn("system", &sys) + &turn("user", &format!("<state>\n{state_json}\n</state>\n<story>\n{story}\n</story>")) + MODEL_OPEN
}

/* Author */

/// `facts` is the engine's note the storyteller answered (story::note_text).
pub fn author_prompt(s: &StoryIn, facts: &str, before: &str, selected: &str, after: &str, user_note: &str) -> String {
    let sys = system(prompts::REWRITE, &(style_block(s) + &world_block(s, 1200)));
    let story = transcript(s, &s.history, 4);
    let note = clean(user_note);
    let note = if note.is_empty() { prompts::REWRITE_AFRESH } else { note.as_str() };
    let facts = if facts.trim().is_empty() { String::new() } else { format!("\n<system>\n{}\n</system>", facts.trim()) };
    BOS.to_string()
        + &turn("system", &sys)
        + &turn(
            "user",
            &format!(
                "<story>\n{story}\n</story>{facts}\n<before>\n{}\n</before>\n<rewrite>\n{}\n</rewrite>\n<after>\n{}\n</after>\n<instructions>{note}</instructions>",
                clean(before),
                clean(selected),
                clean(after)
            ),
        )
        + MODEL_OPEN
}

/* Interpreter */

/// The interpreter reads the player's newest message against what their character can perceive
/// and carry (<state>, by short local ids) and the few messages before it, and says what they're
/// attempting.
pub fn interpreter_prompt(s: &StoryIn, state_json: &str, player_text: &str, said: &[String]) -> String {
    let before = &s.history[..s.history.len().saturating_sub(1)];
    let story = untag(&interpreter_story(s, before));
    let mut user =
        format!("<state>\n{state_json}\n</state>\n<story>\n{story}\n</story>\n<player>\n{}\n</player>", untag(&clean(&speech::without(player_text))));
    if !said.is_empty() {
        user += &format!("\n<said>{}</said>", untag(&clean(&said.join(" "))));
    }
    interpreter_prefix() + &turn("user", &user) + MODEL_OPEN
}

/// The part of every interpreter request that never changes, in any story, for warming its slot.
pub fn interpreter_prefix() -> String {
    BOS.to_string() + &turn("system", prompts::ACTIONS)
}

/// The few messages before the player's turn, with every piece of dialogue taken out.
pub fn interpreter_story(s: &StoryIn, before: &[MessageIn]) -> String {
    let mut quiet: Vec<MessageIn> = before
        .iter()
        .enumerate()
        .rev()
        .filter(|(i, _)| !is_commentary(before, *i))
        .take(4)
        .map(|(_, m)| MessageIn { text: speech::without(&m.text), ..m.clone() })
        .collect();
    quiet.reverse();
    transcript_plain(s, &quiet, 4)
}

/// Commentary stays in the conversation but is not evidence for simulation or memories.
fn scene_messages(history: &[MessageIn], start: usize) -> impl Iterator<Item = &MessageIn> {
    history.iter().enumerate().skip(start).filter(|(i, m)| !m.text.trim().is_empty() && !is_commentary(history, *i)).map(|(_, m)| m)
}

pub(in crate::narration) fn is_commentary(history: &[MessageIn], i: usize) -> bool {
    let m = &history[i];
    m.afterword
        || if m.role == "player" {
            speech::is_ooc(&m.text)
        } else {
            i > 0 && history[i - 1].role == "player" && speech::is_ooc(&history[i - 1].text)
        }
}

pub fn ooc_turn(s: &StoryIn) -> bool {
    s.history.len().checked_sub(1).is_some_and(|i| is_commentary(&s.history, i))
}

pub fn last_scene(history: &[MessageIn]) -> Option<&MessageIn> {
    history
        .iter()
        .enumerate()
        .rev()
        .find(|(i, m)| {
            m.role == "narrator"
                && !is_commentary(history, *i)
                && !crate::narration::output::planning(&m.text)
                && !speech::confided(&m.text)
                && (*i == 0 || !speech::confided(&history[*i - 1].text))
        })
        .map(|(_, m)| m)
}

/* Tracker */

/// Use exactly the same evidence for schema selection, every retry, and quote validation.
pub fn tracker_evidence(s: &StoryIn, narration: &str) -> String {
    untag(&clean(&as_told(s, &speech::without(narration))))
}

/// The tracker reads one finished narrator message and lists only what changed. It sees only the
/// slice of state it needs (<state>), and on a retry, its last attempt and why Rust refused it.
/// Dialogue never reaches it: what people say is taken out of the narration here, and Rust checks
/// every change's quote against the same text, so no change can come from inside the quotes.
/// `directed`: the turn was the player's word (npc.rs), and the tracker records all of it.
pub fn tracker_prompt(s: &StoryIn, state_json: &str, evidence: &str, retry: Option<(&str, &str)>, directed: bool, skipped: bool) -> String {
    let mut user = format!("<state>\n{}\n</state>\n<narration>\n{evidence}\n</narration>", untag(&clean(state_json)));
    if directed {
        user += "\n<directed/>";
    }
    if skipped {
        user += "\n<skipped/>";
    }
    if let Some((attempt, refused)) = retry {
        user += &format!(
            "\n<previous_attempt>\n{}\n</previous_attempt>\n<refused>\n{}\n</refused>",
            untag(&clean(attempt)),
            untag(&clean(refused))
        );
    }
    tracker_prefix(s) + &turn("user", &user) + MODEL_OPEN
}

/// The tracker has its own optional user instructions, independent of narration.
pub fn tracker_prefix(s: &StoryIn) -> String {
    BOS.to_string() + &turn("system", &system(&s.profile.tracking, &(world_block(s, 800) + &voice_block(s))))
}

/* Performer */

/// The Performer's request: the same system turn every time in a story (so its slot keeps it),
/// then the job (<react/> or <offscreen/>), the time, <cast> and what it reacts to.
pub fn performer_prompt(s: &StoryIn, job: &str) -> String {
    performer_prefix(s) + &turn("user", job) + MODEL_OPEN
}

/// The part of every Performer request in a story that never changes, for warming its slot.
pub fn performer_prefix(s: &StoryIn) -> String {
    // Character decisions must not read private player notes or the rest of the cast's cards.
    BOS.to_string() + &turn("system", &system(prompts::CHARACTERS, &voice_block(s)))
}

/* Archivist and recap */

/// The thread keeper's request: the card and player, then <time>, <threads> and <story>.
pub fn archivist_prompt(s: &StoryIn, job: &str) -> String {
    let sys = system(prompts::THREADS, &(world_block(s, 1200) + &voice_block(s)));
    BOS.to_string() + &turn("system", &sys) + &turn("user", job) + MODEL_OPEN
}

/// The player's "Previously" recap: never part of the story.
pub fn recap_prompt(s: &StoryIn, job: &str) -> String {
    let sys = system(prompts::RECAP, &world_block(s, 1200));
    BOS.to_string() + &turn("system", &sys) + &turn("user", job) + MODEL_OPEN
}

/// The Scenarist's request: the card as the story sees it, then <scenario>.
pub fn scenarist_prompt(s: &StoryIn, sections: &str) -> String {
    let sys = system(prompts::SCENARIO, &world_block(s, 3000));
    BOS.to_string() + &turn("system", &sys) + &turn("user", &format!("<scenario>\n{}\n</scenario>", clean(sections))) + MODEL_OPEN
}

/// The pressures digest's request (world.rs): the card as the story sees it, then
/// <opening>, the story's first narrator message.
pub fn pressures_prompt(s: &StoryIn, opening: &str) -> String {
    let sys = system(prompts::PRESSURES, &world_block(s, 3000));
    BOS.to_string() + &turn("system", &sys) + &turn("user", &format!("<opening>\n{}\n</opening>", clean(opening))) + MODEL_OPEN
}

/// The Prompter's request (npc.rs): the card, then <people> (when anyone with a mind is here),
/// <story> (the newest narration, clipped) and <nudge>.
pub fn prompter_prompt(s: &StoryIn, people: &[(i64, String)], nudge: &str) -> String {
    let sys = system(prompts::NUDGE, &world_block(s, 1200));
    let mut user = String::new();
    if !people.is_empty() {
        let list: Vec<String> = people.iter().map(|(id, name)| format!("{id}: {}", clean(name))).collect();
        user += &format!("<people>\n{}\n</people>\n", list.join("\n"));
    }
    if let Some(n) = last_scene(&s.history) {
        let t = clean(&n.text);
        let t = if t.chars().count() > 1500 { t.chars().take(1500).collect::<String>() + "..." } else { t };
        user += &format!("<story>\n{t}\n</story>\n");
    }
    user += &format!("<nudge>\n{}\n</nudge>", untag(&clean(nudge)));
    BOS.to_string() + &turn("system", &sys) + &turn("user", &user) + MODEL_OPEN
}

/// The Developer's request: the card, then <period>, <places>, <factions>, <previous>, <deeds>.
pub fn developer_prompt(s: &StoryIn, job: &str) -> String {
    let sys = system(prompts::NEWS, &world_block(s, 1500));
    BOS.to_string() + &turn("system", &sys) + &turn("user", job) + MODEL_OPEN
}

/// Messages as <message>s, each clipped, for side jobs reading a stretch of story.
pub fn exchange(s: &StoryIn, range: std::ops::Range<usize>, clip_chars: usize) -> String {
    range
        .filter(|&i| !s.history[i].text.trim().is_empty() && !is_commentary(&s.history, i))
        .filter_map(|i| {
            let m = &s.history[i];
            // Withhold both halves of an invalid exchange. A bare player
            // request is not evidence that a quest was completed.
            if m.role == "player" && s.history.get(i + 1).is_some_and(|r| r.role == "narrator" && crate::narration::output::planning(&r.text)) {
                return None;
            }
            let t = clean(&crate::npc::privacy::shared_text(&s.history, i));
            if t.trim().is_empty() {
                return None;
            }
            let t = if t.chars().count() > clip_chars { t.chars().take(clip_chars).collect::<String>() + "..." } else { t };
            Some(message_xml(s, m, &t))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/* Crafter */

/// Whether the story itself says who the player character is or what they carry, for a Player
/// Card with nothing written on it.
pub fn player_described(s: &StoryIn) -> bool {
    if s.cards().any(|c| c.quick || c.description.contains("<player_role>")) {
        return true;
    }
    const HELD: [&str; 40] = [
        "pocket", "pockets", "pack", "backpack", "bag", "satchel", "belt", "purse", "pouch", "coat", "cloak", "sleeve", "boot", "sheath",
        "scabbard", "holster", "hand", "hands", "fist", "fingers", "palm", "grip", "shoulder", "wrist", "neck", "coin", "coins", "money",
        "wallet", "sword", "blade", "knife", "dagger", "bow", "staff", "gun", "pistol", "key", "letter", "armor",
    ];
    let opening = crate::npc::words::normalize(&sheet_opening(s));
    let name = crate::npc::words::normalize(&format!("{}'s", clean(&s.player.name)));
    let words: Vec<&str> = opening.split(|c: char| !(c.is_alphanumeric() || c == '\'')).filter(|w| !w.is_empty()).collect();
    words
        .iter()
        .enumerate()
        .any(|(i, w)| (["your", "my"].contains(w) || *w == name.trim()) && words[i + 1..].iter().take(3).any(|x| HELD.contains(x)))
}

fn player_role(s: &StoryIn) -> String {
    s.cards()
        .find_map(|c| c.description.split_once("<player_role>"))
        .map(|(_, r)| clean(r.split("</player_role>").next().unwrap_or(r)))
        .unwrap_or_default()
}

/// The first narrator message, or in Quick Play the player's own, which says who they are.
fn sheet_opening(s: &StoryIn) -> String {
    scene_messages(&s.history, 0).find(|m| s.card.quick || m.role == "narrator").map(|m| clean(&speech::without(&m.text))).unwrap_or_default()
}

/// An inferred role is not permission to furnish a blank card with occupational gear.
/// Match the item noun, so "potion shop" cannot by itself justify "potion shop apron".
pub fn prepare_sheet(s: &StoryIn, description: &str, sheet: &mut crate::world::build::SheetIn) {
    use crate::npc::words;
    use crate::world::build;
    let blank = description.trim().is_empty();
    let role = if blank { player_role(s) } else { description.to_owned() };
    let source = format!("{role} {}", sheet_opening(s));
    build::mend_names(sheet, &source);
    if blank {
        let evidence = words::normalize(&source);
        sheet.gear.retain(|item| {
            let name = words::normalize(&item.name);
            let noun = name.split_whitespace().take_while(|w| !matches!(*w, "of" | "with" | "from" | "for")).last();
            noun.is_some_and(|n| {
                !words::positions(&evidence, n).is_empty()
                    || n.strip_suffix('s').is_some_and(|singular| singular.len() > 2 && !words::positions(&evidence, singular).is_empty())
            })
        });
    }
}

/// A character sheet from a name and description.
pub fn crafter_prompt(s: &StoryIn, name: &str, description: &str) -> String {
    // The card and any members, without the story's player block (the character is the subject).
    let block = world_block(s, 1500);
    let card = block[..block.rfind("<player name=").unwrap_or(block.len())].trim_end().to_string();
    let sys = system(prompts::SHEET, &card);
    let mut description = clean(description);
    if description.trim().is_empty() {
        let role = player_role(s);
        description = role.trim().chars().take(2000).collect();
    }
    let mut user = format!("<character name=\"{}\">\n{description}\n</character>", attr(&clean(name)));
    // How the story opens can say what they're carrying and how much money they have.
    let opening = sheet_opening(s);
    if !opening.is_empty() {
        user += &format!("\n<opening>\n{opening}\n</opening>");
    }
    BOS.to_string() + &turn("system", &sys) + &turn("user", &user) + MODEL_OPEN
}

/* Bonds */

/// Reading where the cards' people stand with the player. `cards` are
/// (label, name, description): the label names the card in the answer.
pub fn bonds_prompt(s: &StoryIn, cards: &[(String, String, String)]) -> String {
    let cut = |t: &str, n: usize| -> String {
        let t = clean(t);
        if t.chars().count() > n { t.chars().take(n).collect::<String>() + "..." } else { t }
    };
    let mut user = String::new();
    for (label, name, description) in cards {
        let public = crate::npc::character::fit(&crate::world::scenario::split(description).0, 1500);
        user += &format!("<card id=\"{}\" name=\"{}\">\n{public}\n</card>\n", attr(label), attr(&clean(name)));
    }
    if let Some(w) = s.cards().find(|c| c.kind != "character" && !c.quick) {
        // Only what the story sees: a Scenario's Goal, Milestones, Endings and Timeline stay hidden.
        let story = crate::world::scenario::split(&w.description).0;
        user += &format!("<setting name=\"{}\">\n{}\n</setting>\n", attr(&clean(&w.name)), cut(&story, 800));
    }
    user += &format!("<player name=\"{}\">\n{}\n</player>", attr(&clean(&s.player.name)), cut(&s.player.description, 800));
    let opening = opening_text(s);
    if !opening.trim().is_empty() {
        user += &format!("\n<opening>\n{}\n</opening>", cut(&speech::without(opening), 1500));
    }
    if let Some(reply) = scene_reply(s) {
        user += &format!("\n<reply>\n{}\n</reply>", cut(&reply, 1500));
    }
    BOS.to_string() + &turn("system", prompts::RELATIONSHIPS) + &turn("user", &user) + MODEL_OPEN
}

/* Cartographer */

/// The Cartographer's system turn is the same for every job in a story, so its slot keeps it.
pub fn cartographer_prefix(s: &StoryIn) -> String {
    // The card's own places have to be there to be kept: with a setting beside it, more of the
    // card is read than of anything else.
    let cards = if s.card_meets_world() { card_block(s, 4000, 2000, false) } else { world_block(s, 2000) };
    BOS.to_string() + &turn("system", &system(prompts::PLACES, &cards))
}

/// The text a story opens on: its first narrator message (the card's introduction), or, for a
/// card with none, the player's own first turn, which sets the scene itself. Raw, dialogue and
/// all; empty before there's either. A card with no introduction once had its world built from
/// the card and the Player Card alone: a story the player opened on "I walk through the door
/// of our small apartment" began in a ruined exclusion zone from the Player Card's own setting.
pub fn opening_text(s: &StoryIn) -> &str {
    scene_messages(&s.history, 0).next().map_or("", |m| m.text.as_str())
}

/// The player's first turn, when it answers the card's introduction, dialogue taken out. None
/// when the story opens on the player's own turn (that turn is the opening) or before they've
/// answered.
fn first_reply(s: &StoryIn) -> Option<String> {
    let mut scene = scene_messages(&s.history, 0);
    if scene.next()?.role != "narrator" {
        return None;
    }
    let reply = scene.find(|m| m.role == "player")?;
    let text = clean(&speech::without(&reply.text));
    (!text.trim().is_empty()).then_some(text)
}

/// The player's first turn, its dialogue taken out, when it sets the scene itself rather than
/// acting in the introduction's. An introduction that sets no scene leaves all of it to them.
pub fn scene_reply(s: &StoryIn) -> Option<String> {
    first_reply(s).filter(|_| !opening_sets_scene(s) || !answer_keeps_start(s))
}

/// Whether the introduction says where the story starts, so its place can be built before the
/// player answers. One that asks them ("where do you begin? Leave blank for a random scenario")
/// can't be.
pub fn opening_sets_scene(s: &StoryIn) -> bool {
    const ASKS: [&str; 24] = [
        "choose",
        "select",
        "leave blank",
        "random",
        "fill in",
        "fill out",
        "customize",
        "where do you",
        "where are you",
        "where would you",
        "where will you",
        "who are you",
        "who will you",
        "who do you",
        "what is your name",
        "what's your name",
        "when does",
        "which",
        "tell me",
        "describe your",
        "option",
        "options",
        "scenario",
        "template",
    ];
    if scene_messages(&s.history, 0).next().is_none_or(|m| m.role != "narrator") {
        return false;
    }
    let opening = clean(&speech::without(opening_text(s)));
    opening.trim().chars().count() >= 80 && !opening.contains(['[', '{']) && !crate::npc::words::any(&opening, &ASKS)
}

/// Whether the player's first turn, unsent and last in `s`, already says enough to build the
/// opening place from: it opens the story itself, or answers an introduction whose own place
/// won't do. The story has nothing else in it yet.
pub fn draft_sets_start(s: &StoryIn) -> bool {
    let Some((draft, before)) = s.history.split_last() else { return false };
    let opens = before.is_empty() || (before.len() == 1 && before[0].role == "narrator" && !before[0].opening && !before[0].epilogue);
    if draft.role != "player" || draft.afterword || !opens || speech::is_ooc(&draft.text) {
        return false;
    }
    let said = if before.is_empty() { clean(&speech::without(opening_text(s))) } else { first_reply(s).unwrap_or_default() };
    said.trim().chars().count() >= 10 && (before.is_empty() || !opening_sets_scene(s) || !answer_keeps_start(s))
}

/// Whether the player's answer leaves the introduction's place as it stands: they act in it, and
/// say nothing of where, when or who they are instead. Leans toward no: then the place is built
/// from the answer too, as it always was.
pub fn answer_keeps_start(s: &StoryIn) -> bool {
    const SETS: [&str; 46] = [
        "start",
        "starts",
        "starting",
        "begin",
        "begins",
        "beginning",
        "opening",
        "setting",
        "scene",
        "scenario",
        "story",
        "location",
        "year",
        "years",
        "century",
        "decade",
        "in a city",
        "in a town",
        "in a village",
        "city of",
        "town of",
        "village of",
        "later",
        "earlier",
        "ago",
        "meanwhile",
        "elsewhere",
        "instead",
        "actually",
        "wake",
        "woke",
        "awake",
        "tomorrow",
        "yesterday",
        "skip",
        "random",
        "anywhere",
        "somewhere",
        "i am a",
        "i'm a",
        "i am an",
        "i'm an",
        "i am the",
        "i'm the",
        "my name is",
        "back at",
    ];
    // Only spoken words, or none: the request is the same one with or without them.
    let Some(reply) = first_reply(s).filter(|r| r.contains(char::is_alphanumeric)) else { return true };
    // Looking at the current scene does not establish a new setting.
    let reply = reply.replace("the scene before us", "what is before us").replace("the scene before me", "what is before me");
    if speech::is_ooc(&reply) || reply.chars().count() > 1200 || crate::npc::words::any(&reply, &SETS) {
        return false;
    }
    let lower = |t: &str| t.to_lowercase().replace('\u{2019}', "'");
    // A first-person location or a correction of who is present overrides
    // the introduction, including lowercase places and contracted forms.
    static CHANGE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
    r"\b(?:(?:am|are|is|i'm|we're|i|we) (?:now |still |really |currently |actually |already |back )?(?:in|at|on|inside|outside|aboard|near|under|beside|behind|alone|with|somewhere|elsewhere)|(?:not|isn't|aren't|never) (?:in|at|on|here|there|inside|outside|with|alone)|(?:i|we) (?:stand|sit|lie|find myself|find ourselves) (?:in|at|on|inside|outside|aboard|near)|alone|no one else|nobody else|only me|just me)\b"
).unwrap()
    });
    if CHANGE.is_match(&crate::npc::words::normalize(&reply)) {
        return false;
    }
    let mut known = lower(&format!("{} {} {} {} {}", opening_text(s), s.card.name, s.card.description, s.player.name, s.player.description));
    for (name, description) in s.setting.iter().map(|w| (&w.name, &w.description)).chain(s.members.iter().map(|m| (&m.name, &m.description))) {
        known += &lower(&format!(" {name} {description}"));
    }
    for e in &s.codex {
        known += &lower(&format!(" {}", e.keywords.join(" ")));
    }
    let known: std::collections::HashSet<&str> = known.split(|c: char| !c.is_alphanumeric()).collect();
    let me = lower(&clean(&s.player.name));
    let mut acts = false;
    for sentence in reply.split(['.', '!', '?', '\n']) {
        for (i, w) in sentence.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}')).filter(|w| !w.is_empty()).enumerate() {
            let word = lower(w);
            let word = word.split('\'').next().unwrap_or("");
            acts |= ["i", "my", "me", "we"].contains(&word) || (word.len() > 2 && me.split_whitespace().any(|n| n == word));
            // A year, or a name nothing so far has mentioned.
            if word.chars().filter(char::is_ascii_digit).count() >= 3
                || (i > 0 && word != "i" && w.chars().next().is_some_and(char::is_uppercase) && !known.contains(word))
            {
                return false;
            }
        }
    }
    acts
}

/// `cartographer_start_prompt` before the player has answered.
pub fn cartographer_opening_prompt(s: &StoryIn, known_places: &[String]) -> String {
    start_prompt(s, known_places, None)
}

/// The place the story opens in, from how it opens (dialogue taken out).
pub fn cartographer_start_prompt(s: &StoryIn, known_places: &[String]) -> String {
    start_prompt(s, known_places, first_reply(s))
}

fn start_prompt(s: &StoryIn, known_places: &[String], reply: Option<String>) -> String {
    let opening = clean(&speech::without(opening_text(s)));
    let mut user = String::from("<start/>\n");
    user += &if opening.is_empty() { "<opening/>".to_string() } else { format!("<opening>\n{opening}\n</opening>") };
    // The world is built once the player has answered the introduction (ai_prewarm), so the
    // answer is there to read: an opening that asks where to start ("leave blank for a random
    // scenario") was once built in Moscow while the player asked for Atlanta (friend's logs).
    if let Some(reply) = reply {
        user += &format!("\n<reply>\n{}\n</reply>", reply.chars().take(1200).collect::<String>().trim());
    }
    if !known_places.is_empty() {
        user += &format!("\n<known_places>{}</known_places>", known_places.iter().map(|n| clean(n)).collect::<Vec<_>>().join(", "));
    }
    let lore = lore_all(s, 4000);
    if !lore.is_empty() {
        user += &format!("\n{lore}");
    }
    cartographer_prefix(s) + &turn("user", &user) + MODEL_OPEN
}

/// What the story's Codex says about these names (a place, a destination): entries whose
/// keywords name one of them, then entries whose description does, at most `limit` entries and
/// about 700 characters each, as `<lore>`, or nothing. Playtest 4's card put its inn, the Half
/// Tide, on the quay in the Codex; the Cartographer never saw that, built it as a town two hours
/// away, and the innkeeper the Codex named never existed.
pub fn lore_about(s: &StoryIn, names: &[&str], limit: usize) -> String {
    let simple = |t: &str| crate::world::build::simplify(t);
    let wants: Vec<String> = names.iter().map(|n| simple(n)).filter(|n| n.len() >= 3).collect();
    if wants.is_empty() {
        return String::new();
    }
    let keyed = |e: &CodexEntryIn| {
        e.keywords.iter().map(|k| simple(k)).filter(|k| k.len() >= 3).any(|k| {
            wants.iter().any(|w| {
                *w == k
                    || (k.len() >= 4 && format!(" {w} ").contains(&format!(" {k} ")))
                    || (w.len() >= 4 && format!(" {k} ").contains(&format!(" {w} ")))
            })
        })
    };
    let told = |e: &CodexEntryIn| {
        let d = format!(" {} ", simple(&e.description));
        wants.iter().any(|w| d.contains(&format!(" {w} ")))
    };
    let mut picked: Vec<&CodexEntryIn> = s.codex.iter().filter(|e| keyed(e)).collect();
    for e in s.codex.iter().filter(|e| told(e)) {
        if !picked.iter().any(|p| p.id == e.id) {
            picked.push(e);
        }
    }
    let lines: Vec<String> = picked
        .into_iter()
        .filter(|e| !e.description.trim().is_empty())
        .take(limit)
        .map(|e| {
            let d = clean(&e.description);
            let d = if d.chars().count() > 700 { d.chars().take(700).collect::<String>() + "..." } else { d };
            format!("{}: {d}", e.keywords.iter().map(|k| clean(k)).collect::<Vec<_>>().join(", "))
        })
        .collect();
    if lines.is_empty() { String::new() } else { format!("<lore>\n{}\n</lore>", lines.join("\n")) }
}

/// The whole Codex as `<lore>`, up to about `max` characters, for the story's opening scene.
pub fn lore_all(s: &StoryIn, max: usize) -> String {
    let mut out = String::new();
    for e in s.codex.iter().filter(|e| !e.description.trim().is_empty()) {
        let d = clean(&e.description);
        let d = if d.chars().count() > 500 { d.chars().take(500).collect::<String>() + "..." } else { d };
        let line = format!("{}: {d}\n", e.keywords.iter().map(|k| clean(k)).collect::<Vec<_>>().join(", "));
        if out.len() + line.len() > max {
            break;
        }
        out += &line;
    }
    if out.is_empty() { out } else { format!("<lore>\n{out}</lore>") }
}

/// A place one step ahead of the player, within what Rust rolled for it. `lore` is
/// `lore_about` the place, or empty.
pub fn cartographer_build_prompt(s: &StoryIn, place: &str, budget: &crate::world::build::Budget, lore: &str) -> String {
    let b = budget;
    let mut user = format!(
        "<build/>\n{place}\n<budget people_max=\"{}\" hostiles=\"{}\" hostile_tier=\"{}\" items_max=\"{}\" finest=\"{}\" features_max=\"{}\" exits_min=\"{}\" exits_max=\"{}\" hidden_max=\"{}\"/>",
        b.people_max, b.hostiles, b.hostile_tier, b.items_max, b.finest, b.features_max, b.exits_min, b.exits_max, b.hidden
    );
    if !lore.is_empty() {
        user += &format!("\n{lore}");
    }
    cartographer_prefix(s) + &turn("user", &user) + MODEL_OPEN
}

/// Each stage adds its data tag to the previous result.
pub fn cartographer_next(so_far: &str, answer: &str, tag: &str) -> String {
    format!("{so_far}{}<turn|>\n{}{MODEL_OPEN}", strip_markers(answer), turn("user", tag))
}

/// A far destination the player named, and the road to it from where they are.
pub fn cartographer_journey_prompt(s: &StoryIn, from: &str, destination: &str, method: &str, known_places: &[String]) -> String {
    let mut user = format!("<journey/>\n<from>\n{from}\n</from>\n<destination method=\"{}\">{}</destination>", attr(method), clean(destination));
    if !known_places.is_empty() {
        user += &format!("\n<known_places>{}</known_places>", known_places.iter().map(|n| clean(n)).collect::<Vec<_>>().join(", "));
    }
    let lore = lore_about(s, &[destination], 2);
    if !lore.is_empty() {
        user += &format!("\n{lore}");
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
