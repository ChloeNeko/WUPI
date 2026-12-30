//! Settings > Prompts: every prompt WUPI's AIs work from (prompt.rs), edited by the player and
//! kept in profiles of their own. "Default" is prompt.rs itself, so it's never saved or changed; a
//! profile keeps only the prompts that differ from it, and the rest get better with WUPI.
//! Kept in Data\Settings\prompts.json.
//!
//! Every job reads its text through `live`, which gives the edited one when there is one. An edit
//! takes effect from the next request, in every story.
//!
//! World tracking can't be broken from here. The answers' shape is the schema's (JSON the server
//! holds the model to), never the prompt's. What a prompt can lose is the meaning: the fields, tags
//! and values it explains. So a prompt whose answer the engine acts on has words it needs
//! (`Piece::needs`: read off its own default text, plus the engine's own lists), and an edit that lost
//! any is kept, shown as missing, and not used until they're back: that one prompt stays on Default.
//! The same goes for an edit from before an update that taught the engine something new.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, OnceLock, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

use super::compose::{attr, clean, strip_markers, untag};
use super::{designer, engine, profiles, prompt as p, queue, radar, Ai, AiState};
use crate::world;

/* Every prompt, in the order the page shows them */

pub struct Piece {
    pub id: &'static str,
    pub label: &'static str,
    /// Its text in prompt.rs, which is also how `live` knows it.
    pub text: &'static str,
    /// Words an edit has to keep. Empty for a prompt that's free to say anything.
    pub needs: Vec<String>,
}

pub struct Group {
    pub label: &'static str,
    pub pieces: Vec<Piece>,
}

/// Free to say anything.
fn free(id: &'static str, label: &'static str, text: &'static str) -> Piece {
    Piece { id, label, text, needs: Vec::new() }
}

/// Free, but for the {names} the engine fills in.
fn filled(id: &'static str, label: &'static str, text: &'static str) -> Piece {
    let mut needs: Vec<String> = Vec::new();
    for part in text.split('{').skip(1) {
        if let Some((name, _)) = part.split_once('}') {
            let slot = format!("{{{name}}}");
            if !needs.contains(&slot) {
                needs.push(slot);
            }
        }
    }
    Piece { id, label, text, needs }
}

/// The engine acts on its answer: every field, tag and value it explains stays.
fn exact(id: &'static str, label: &'static str, text: &'static str, lists: &[&[&str]]) -> Piece {
    let mut needs = named(text);
    for v in lists.iter().copied().flatten() {
        if !needs.iter().any(|n| n == v) {
            needs.push(v.to_string());
        }
    }
    Piece { id, label, text, needs }
}

fn is_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase()) && s.chars().all(|c| c.is_ascii_lowercase() || c == '_')
}

/// The names a prompt explains: "fields" in quotes, <tags>, and what a list line opens on.
fn named(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |n: String| {
        if !out.contains(&n) {
            out.push(n);
        }
    };
    for line in text.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("- ") {
            let head = rest.split([':', ' ']).next().unwrap_or("");
            if is_name(head) && rest[head.len()..].starts_with([':', ' ']) && (rest[head.len()..].starts_with(':') || rest[head.len()..].starts_with(" {")) {
                add(head.to_string());
            }
        }
        // Quotes pair up along a line.
        for quoted in line.split('"').skip(1).step_by(2) {
            if is_name(quoted) {
                add(quoted.to_string());
            }
        }
        for tag in line.split('<').skip(1) {
            let name: String = tag.chars().take_while(|c| c.is_ascii_lowercase() || *c == '_').collect();
            if is_name(&name) {
                add(format!("<{name}>"));
            }
        }
    }
    out
}

/// Whether a text still has a word it needs: a tag in any form (<state>, <state/>), a {slot} as it
/// is, a word whole.
fn has(text: &str, need: &str) -> bool {
    let (find, tag) = match need.strip_prefix('<').and_then(|n| n.strip_suffix('>')) {
        Some(name) => (format!("<{name}"), true),
        None => (need.to_string(), false),
    };
    let part = |c: char| c.is_alphanumeric() || c == '_';
    let slot = need.starts_with('{');
    text.match_indices(find.as_str()).any(|(i, _)| slot || ((tag || !text[..i].ends_with(part)) && !text[i + find.len()..].starts_with(part)))
}

impl Piece {
    pub fn lost(&self, text: &str) -> Vec<String> {
        self.needs.iter().filter(|n| !has(text, n)).cloned().collect()
    }

    /// The longest an edit is kept to: room to write about twice as much, and never so much that the
    /// story itself is crowded out of the model's memory.
    pub fn most(&self) -> usize {
        self.text.chars().count() * 2 + 1500
    }

    /// An edit as it's used: without the chat template's own markers, inside the limit. None when
    /// there's nothing in it, or nothing changed.
    fn tidy(&self, text: &str) -> Option<String> {
        let t: String = strip_markers(&text.replace("\r\n", "\n")).trim().chars().take(self.most()).collect();
        let t = t.trim_end().to_string();
        (!t.is_empty() && t != self.text.trim()).then_some(t)
    }
}

pub static GROUPS: LazyLock<Vec<Group>> = LazyLock::new(|| {
    use world::{build, developer, economy, effects, growth, meters, minds, resolve, scenario, tactics, threads};
    let acts: [&[&str]; 3] = [&resolve::KINDS, &resolve::EDGES, &resolve::METHODS];
    let bonds: Vec<&str> = minds::BONDS.iter().map(|b| b.0).collect();
    vec![
        Group {
            label: "Storyteller",
            pieces: vec![
                free("narrator", "Narrator", p::NARRATOR),
                free("narrator_bare", "Narrator Without World Tracking", p::NARRATOR_BARE),
                free("narrator_scene", "Staying in the Scene", p::NARRATOR_SCENE),
                free("narrator_secrets", "Keeping Secrets", p::NARRATOR_SECRETS),
                free("narrator_character", "Character Stories", p::NARRATOR_CHARACTER),
                free("narrator_group", "Group Stories", p::NARRATOR_GROUP),
                free("narrator_card_group", "Groups Without Members", p::NARRATOR_CARD_GROUP),
                free("narrator_scenario", "Scenario Stories", p::NARRATOR_SCENARIO),
                free("narrator_world", "World Stories", p::NARRATOR_WORLD),
                free("narrator_parts", "Person by Person", p::NARRATOR_PARTS),
                free("narrator_cue", "Who Answers", p::NARRATOR_CUE),
                free("narrator_scene_cue", "The World Answers", p::NARRATOR_SCENE_CUE),
                free("narrator_in_world", "Set in a World", p::NARRATOR_IN_WORLD),
                free("narrator_in_scenario", "Set in a Scenario", p::NARRATOR_IN_SCENARIO),
                free("card_first", "The Card Comes First", p::CARD_FIRST),
                free("narrator_legacy", "After a New Life", p::NARRATOR_LEGACY),
            ],
        },
        Group {
            label: "Style",
            pieces: vec![
                free("style_first", "First Person", p::STYLE_FIRST),
                free("style_second", "Second Person", p::STYLE_SECOND),
                free("style_third", "Third Person", p::STYLE_THIRD),
                free("style_pronouns", "Pronouns", p::STYLE_PRONOUNS),
                free("style_short", "Short Replies", p::STYLE_SHORT),
                free("style_medium", "Medium Replies", p::STYLE_MEDIUM),
                free("style_long", "Long Replies", p::STYLE_LONG),
                free("style_pace", "Varying the Length", p::STYLE_PACE),
                free("style_flexible", "Flexible Replies", p::STYLE_FLEXIBLE),
                free("style_imperial", "Imperial", p::STYLE_IMPERIAL),
                free("style_metric", "Metric", p::STYLE_METRIC),
                free("pace_slow", "Slow Burn", p::PACE_SLOW),
                free("pace_slice", "Slice of Life", p::PACE_SLICE),
                free("pace_agency", "High Agency", p::PACE_AGENCY),
                free("pace_cinematic", "Cinematic", p::PACE_CINEMATIC),
                free("pace_fast", "Fast Paced", p::PACE_FAST),
                free("pace_simulation", "Simulation", p::PACE_SIMULATION),
                free("heat_fade", "Fade to Black", p::HEAT_FADE),
                free("heat_tasteful", "Tasteful", p::HEAT_TASTEFUL),
                free("heat_explicit", "Explicit", p::HEAT_EXPLICIT),
            ],
        },
        Group {
            label: "Writing Notes",
            pieces: vec![
                free("craft_handoff", "Picking Up After the Player", p::CRAFT_HANDOFF),
                free("craft_recall", "Questions About the Past", p::CRAFT_RECALL),
                free("craft_endings", "Too Many Questions", radar::ENDINGS),
                free("craft_openings", "Same Openings", radar::OPENINGS),
                free("craft_images", "Same Images", radar::IMAGES),
                free("craft_details", "Same Details", radar::DETAILS),
                free("craft_rhythm", "Same Rhythm", radar::RHYTHM),
            ],
        },
        Group {
            label: "Private Replies",
            pieces: vec![
                free("action_only", "What Happens", p::ACTION_ONLY),
                free("personal_line", "Speaking Privately", p::PERSONAL_LINE),
                free("personal_answer", "Answering a Question", p::PERSONAL_ANSWER),
                filled("personal_heading", "Name Above the Answer", p::PERSONAL_HEADING),
                free("line_only", "One Line Only", p::LINE_ONLY),
                filled("view_overheard", "They Overheard It", p::VIEW_OVERHEARD),
                filled("view_unknown", "They Don't Know", p::VIEW_UNKNOWN),
                filled("view_reports", "They Only Heard About It", p::VIEW_REPORTS),
                filled("view_from_player", "They Heard It From You", p::VIEW_FROM_PLAYER),
                free("view_from_others", "They Heard It From Others", p::VIEW_FROM_OTHERS),
                filled("view_witnessed", "They Saw You Do It", p::VIEW_WITNESSED),
                filled("view_mixed", "They Saw and Heard", p::VIEW_MIXED),
                free("view_always", "Every Answer", p::VIEW_ALWAYS),
                free("view_scene", "Who Knows What", p::VIEW_SCENE),
                free("view_no_listener", "Nobody in Particular", p::VIEW_NO_LISTENER),
            ],
        },
        Group {
            label: "Story Tools",
            pieces: vec![
                exact("director", "Choices", p::DIRECTOR, &acts),
                exact("prompter", "Nudges", p::PROMPTER, &[&super::nudge::HEATS, &super::nudge::FEELINGS]),
                free("author", "Rewrite", p::AUTHOR),
                free("author_no_repeat", "Rewrite Without Repeats", p::AUTHOR_NO_REPEAT),
                free("recap", "Previously", p::RECAP),
                free("epilogue", "Epilogue After Death", p::EPILOGUE),
                free("finale", "Epilogue After an Ending", p::FINALE),
                free("afterword", "Talking After the Story", p::AFTERWORD),
                free("new_life", "New Life", p::NEW_LIFE),
            ],
        },
        Group {
            label: "World Tracking",
            pieces: vec![
                exact("interpreter", "Reading Your Turn", p::INTERPRETER, &[&acts[..], &[&growth::MOODS[1..], &resolve::GOES]].concat()),
                free("look_rest", "Did They Rest?", p::LOOK_REST),
                free("look_buy", "Did They Buy?", p::LOOK_BUY),
                free("look_attack", "Did They Attack?", p::LOOK_ATTACK),
                free("look_leave", "Did They Leave?", p::LOOK_LEAVE),
                exact("tracker", "What Changed", p::TRACKER, &[&effects::KINDS, &["location", "entity", "item"], &meters::CHANGES]),
                exact("archivist", "Threads", p::ARCHIVIST, &[&threads::KINDS, &threads::STATUSES]),
                exact("performer", "People's Minds", p::PERFORMER, &[&tactics::STANCES, &tactics::BREAK_AT, &["none", "keep", "tell", "report", "spread", "blackmail"]]),
                free("react_player", "Feelings Toward You", p::REACT_PLAYER),
                free("react_others", "Feelings Toward Others", p::REACT_OTHERS),
                exact("bonds", "Where Everyone Stands", p::BONDS, &[&bonds]),
                exact("crafter", "Character Sheets", p::CRAFTER, &[&build::SKILLS, &build::ABILITY_KINDS, &build::ABILITY_POWER, &growth::MOODS[1..], &economy::WEALTH, &build::QUALITY, &build::GEAR_KINDS]),
                exact(
                    "cartographer",
                    "Building Places",
                    p::CARTOGRAPHER,
                    &[&economy::WEALTH, &build::SIZES, &build::VALUES, &build::FEATURE_KINDS, &build::CATEGORIES, &build::PLACE_KINDS, &build::AREA_KINDS],
                ),
                filled("rename_people", "New Names", p::RENAME_PEOPLE),
                free("rename_person", "One New Name", p::RENAME_PERSON),
                exact("developer", "The Wider World", p::DEVELOPER, &[&developer::GOODS]),
                exact("scenarist", "Goals and Endings", p::SCENARIST, &[&scenario::CONDITIONS, &scenario::ENDING_KINDS]),
                exact("pressures", "Trouble on the Way", p::PRESSURES, &[]),
                exact("time_skip", "Time After an Epilogue", p::TIME_SKIP, &[]),
            ],
        },
        Group {
            label: "Cards and Codex",
            pieces: vec![
                free("designer", "Card Designer", p::DESIGNER),
                free("sections_character", "Character Sections", p::SECTIONS_CHARACTER),
                free("sections_group", "Group Sections", p::SECTIONS_GROUP),
                free("sections_scenario", "Scenario Sections", p::SECTIONS_SCENARIO),
                free("sections_world", "World Sections", p::SECTIONS_WORLD),
                free("designer_quick", "Quick Play", p::DESIGNER_QUICK),
                free("designer_intro", "Introductions", p::DESIGNER_INTRO),
                free("designer_assist", "Card Wand", p::DESIGNER_ASSIST),
                free("designer_wizard", "Card Wizard", p::DESIGNER_WIZARD),
                free("designer_from_story", "Story to Card", p::DESIGNER_FROM_STORY),
                free("designer_player", "Player Card Wand", p::DESIGNER_PLAYER),
                free("designer_profile", "Profile Wand", p::DESIGNER_PROFILE),
                free("designer_lore", "Codex Wand", p::DESIGNER_LORE),
                free("designer_fit", "Fit to This World", p::DESIGNER_FIT),
                free("designer_meter", "Meter Wand", p::DESIGNER_METER),
            ],
        },
        Group {
            label: "WUPI",
            pieces: vec![
                exact("wupi", "WUPI", p::WUPI, &[]),
                free("wupi_guide", "App Guide", p::WUPI_GUIDE),
                exact("wupi_tools", "Tools", p::WUPI_TOOLS, &[]),
                exact("prompt_editor", "Prompt Wand", p::PROMPT_EDITOR, &[]),
                exact("prompt_planner", "Profile Wand", p::PROMPT_PLANNER, &[]),
            ],
        },
    ]
});

fn pieces() -> impl Iterator<Item = (&'static Group, &'static Piece)> {
    GROUPS.iter().flat_map(|g| g.pieces.iter().map(move |x| (g, x)))
}

fn piece(id: &str) -> Option<&'static Piece> {
    pieces().map(|(_, x)| x).find(|x| x.id == id)
}

/* Profiles */

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Profile {
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// The prompts that differ from Default, by id.
    #[serde(default)]
    pub edits: BTreeMap<String, String>,
}

/// The player's profiles, and the one in use. None is Default.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Book {
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub profiles: Vec<Profile>,
}

/// Needed words an edit lost, by prompt: those prompts stay on Default.
pub type Lost = BTreeMap<&'static str, Vec<String>>;

type Edits = HashMap<&'static str, String>;

impl Book {
    fn checked(mut self) -> Book {
        let mut seen: Vec<String> = Vec::new();
        self.profiles.retain(|f| {
            let fresh = !f.id.trim().is_empty() && !seen.contains(&f.id);
            seen.push(f.id.clone());
            fresh
        });
        for f in &mut self.profiles {
            f.name = f.name.trim().chars().take(60).collect();
            // A prompt this version doesn't know (from a newer one) is kept as it is.
            f.edits = std::mem::take(&mut f.edits)
                .into_iter()
                .filter_map(|(id, text)| match piece(&id) {
                    Some(x) => x.tidy(&text).map(|t| (id, t)),
                    None => Some((id, text)),
                })
                .collect();
        }
        if !self.active.as_ref().is_some_and(|a| self.profiles.iter().any(|f| &f.id == a)) {
            self.active = None;
        }
        self
    }

    /// What `live` gives for each edited prompt of the profile in use, and what kept others out.
    fn in_use(&self) -> (Edits, Lost) {
        let (mut edits, mut lost) = (Edits::new(), Lost::new());
        let Some(f) = self.active.as_ref().and_then(|a| self.profiles.iter().find(|f| &f.id == a)) else { return (edits, lost) };
        for (_, x) in pieces() {
            let Some(text) = f.edits.get(x.id).and_then(|t| x.tidy(t)) else { continue };
            let gone = x.lost(&text);
            if gone.is_empty() {
                edits.insert(x.text, text);
            } else {
                lost.insert(x.id, gone);
            }
        }
        (edits, lost)
    }
}

struct Kept {
    file: PathBuf,
    book: RwLock<Book>,
}

static KEPT: OnceLock<Kept> = OnceLock::new();
static LIVE: RwLock<Option<Arc<Edits>>> = RwLock::new(None);

#[cfg(test)]
thread_local! {
    /// Edits for one test alone: tests run side by side, and the rest read Default.
    static TRIED: std::cell::RefCell<Option<Arc<Edits>>> = const { std::cell::RefCell::new(None) };
}

fn edits() -> Option<Arc<Edits>> {
    #[cfg(test)]
    if let Some(e) = TRIED.with(|t| t.borrow().clone()) {
        return Some(e);
    }
    LIVE.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// A prompt as it's used now: the player's own when the profile in use changed it, else the text
/// given, straight from prompt.rs.
pub fn live(text: &'static str) -> Cow<'static, str> {
    match edits().and_then(|e| e.get(text).cloned()) {
        Some(own) => Cow::Owned(own),
        None => Cow::Borrowed(text),
    }
}

/// A prompt with its {slots} filled in, in one pass: what goes in one is never read for another.
pub fn fill(text: &str, slots: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match slots.iter().find(|(k, _)| rest[1..].strip_prefix(k).is_some_and(|r| r.starts_with('}'))) {
            Some((k, v)) => {
                out.push_str(v);
                rest = &rest[k.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

fn put_to_use(book: &Book) -> Lost {
    let (edits, lost) = book.in_use();
    *LIVE.write().unwrap_or_else(|e| e.into_inner()) = (!edits.is_empty()).then(|| Arc::new(edits));
    lost
}

fn file_in(data: &Path) -> PathBuf {
    data.join("Settings").join("prompts.json")
}

/// The saved profiles. A file that can't be read is set aside, never written over: what's in it is
/// the player's own work.
fn read(file: &Path) -> Book {
    let Ok(text) = std::fs::read_to_string(file) else { return Book::default() };
    match serde_json::from_str::<Book>(&text) {
        Ok(b) => b.checked(),
        Err(e) => {
            crate::logs::line(&format!("[prompts] prompts.json couldn't be read and was set aside: {e}"));
            let _ = std::fs::rename(file, file.with_extension("damaged.json"));
            Book::default()
        }
    }
}

/// Loads the saved profiles, once (later calls, from an engine restart, keep what's loaded).
pub fn init(data: &Path) {
    let mut first = false;
    let kept = KEPT.get_or_init(|| {
        first = true;
        let file = file_in(data);
        let book = read(&file);
        Kept { file, book: RwLock::new(book) }
    });
    if first {
        let book = kept.book.read().unwrap_or_else(|e| e.into_inner()).clone();
        let lost = put_to_use(&book);
        note(&book, &lost);
    }
}

/// For the session log: which profile, and what it changes. Never the words themselves.
fn note(book: &Book, lost: &Lost) {
    let Some(f) = book.active.as_ref().and_then(|a| book.profiles.iter().find(|f| &f.id == a)) else {
        return crate::logs::line("[prompts] Default");
    };
    let changed: Vec<&str> = f.edits.keys().map(String::as_str).collect();
    crate::logs::line(&format!("[prompts] a profile of the player's own, changing {}", if changed.is_empty() { "nothing".into() } else { changed.join(", ") }));
    for (id, gone) in lost {
        crate::logs::line(&format!("[prompts] {id} stays on Default: the edit lost {}", gone.join(", ")));
    }
}

/* The page */

#[derive(Serialize)]
pub struct PieceOut {
    id: &'static str,
    label: &'static str,
    text: &'static str,
    most: usize,
}

#[derive(Serialize)]
pub struct GroupOut {
    label: &'static str,
    prompts: Vec<PieceOut>,
}

#[derive(Serialize)]
pub struct Page {
    groups: Vec<GroupOut>,
    book: Book,
    lost: Lost,
}

pub fn page() -> Page {
    let groups = GROUPS
        .iter()
        .map(|g| GroupOut { label: g.label, prompts: g.pieces.iter().map(|x| PieceOut { id: x.id, label: x.label, text: x.text, most: x.most() }).collect() })
        .collect();
    let book = KEPT.get().map(|k| k.book.read().unwrap_or_else(|e| e.into_inner()).clone()).unwrap_or_default();
    let (_, lost) = book.in_use();
    Page { groups, book, lost }
}

pub fn set(book: Book) -> Result<Lost, String> {
    let kept = KEPT.get().ok_or("the prompts aren't loaded")?;
    let book = book.checked();
    let mut now = kept.book.write().unwrap_or_else(|e| e.into_inner());
    if *now == book {
        return Ok(book.in_use().1);
    }
    let text = serde_json::to_string_pretty(&book).map_err(|e| e.to_string())?;
    super::story::write_atomic(&kept.file, &text).map_err(|e| e.to_string())?;
    let lost = put_to_use(&book);
    note(&book, &lost);
    *now = book;
    Ok(lost)
}

/* The AI's help */

/// How often the AI is asked again when its version lost words the engine needs.
const TRIES: usize = 2;
/// The most prompts one wish for a whole profile changes.
const MOST_PICKS: usize = 6;

/// A prompt as the editor AI reads it: every line with its number.
fn numbered(text: &str) -> String {
    text.lines().enumerate().map(|(i, l)| format!("{}| {l}", i + 1)).collect::<Vec<_>>().join("\n")
}

/// The changes put into the text. A line can be replaced or removed once, and added after; a number
/// it doesn't have changes nothing.
fn apply(text: &str, changes: &Value) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut own: Vec<Option<String>> = lines.iter().map(|l| Some(l.to_string())).collect();
    let mut after: Vec<Vec<String>> = vec![Vec::new(); lines.len()];
    let mut taken = vec![false; lines.len()];
    for c in changes.as_array().into_iter().flatten() {
        let Some(i) = c["line"].as_u64().and_then(|n| (n as usize).checked_sub(1)).filter(|i| *i < lines.len()) else { continue };
        // The number it was shown with, when the model wrote it back.
        let shown = format!("{}| ", i + 1);
        let words = strip_markers(c["text"].as_str().unwrap_or(""));
        let words = words.strip_prefix(&shown).unwrap_or(&words).trim_end().to_string();
        match c["do"].as_str().unwrap_or("") {
            "after" if !words.trim().is_empty() => after[i].push(words),
            "replace" if !taken[i] && !words.trim().is_empty() => {
                taken[i] = true;
                own[i] = Some(words);
            }
            "remove" if !taken[i] => {
                taken[i] = true;
                own[i] = None;
            }
            _ => {}
        }
    }
    own.into_iter().zip(after).flat_map(|(o, more)| o.into_iter().chain(more)).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// One prompt changed the way the player asked, with every word the engine needs still in it.
async fn rewrite(ai: &Ai, group: &Group, x: &Piece, text: &str, instructions: &str) -> Result<String, String> {
    let now = x.tidy(text).unwrap_or_else(|| x.text.trim().to_string());
    let lines = now.lines().count();
    let mut user = format!("<prompt name=\"{}\" group=\"{}\">\n{}\n</prompt>\n", attr(x.label), attr(group.label), numbered(&now));
    if !x.needs.is_empty() {
        user += &format!("<keep>{}</keep>\n", x.needs.join(", "));
    }
    let asked = designer::instructions_block(instructions);
    user += if asked.is_empty() { "<instructions/>\n" } else { &asked };
    let schema = json!({
        "type": "object",
        "properties": { "changes": { "type": "array", "minItems": 1, "maxItems": 16, "items": {
            "type": "object",
            "properties": { "line": { "type": "integer", "minimum": 1, "maximum": lines }, "do": { "enum": ["replace", "after", "remove"] }, "text": { "type": "string" } },
            "required": ["line", "do", "text"]
        } } },
        "required": ["changes"]
    });
    // Room to write most of it again: about four characters a token.
    let room = (now.chars().count() as u32 / 4 + 500).min(4000);
    let bans = ai.bans().await.clone();
    let system = live(p::PROMPT_EDITOR);
    let mut lost: Vec<String> = Vec::new();
    for _ in 0..TRIES {
        let again = if lost.is_empty() { String::new() } else { format!("<lost>{}</lost>\n", lost.join(", ")) };
        let prompt = designer::whole_prompt(&system, &format!("{user}{again}"));
        let v = ai.ask::<Value>(queue::TURN, "prompt editor", || profiles::data_prose(engine::SLOT_MISC, &prompt, room, 0.6, schema.clone(), &bans)).await?;
        let Some(new) = x.tidy(&apply(&now, &v["changes"])).filter(|n| *n != now) else { continue };
        lost = x.lost(&new);
        if lost.is_empty() {
            return Ok(new);
        }
        crate::logs::line(&format!("[prompts] the AI's {} lost {}", x.id, lost.join(", ")));
    }
    Err(if lost.is_empty() { "the prompt came back unchanged".into() } else { "the prompt lost words the engine needs".into() })
}

#[derive(Deserialize)]
pub struct WriteIn {
    prompt: String,
    /// As it stands on the page.
    #[serde(default)]
    text: String,
    #[serde(default)]
    instructions: String,
}

/// Settings > Prompts: one prompt written by the AI, from the player's instructions (or only
/// tightened, without any).
#[tauri::command]
pub async fn ai_prompt_write(ai: State<'_, AiState>, input: WriteIn) -> Result<String, String> {
    let ai = ai.get()?;
    let (group, x) = pieces().find(|(_, x)| x.id == input.prompt).ok_or("there's no such prompt")?;
    designer::ready(&ai).await?;
    rewrite(&ai, group, x, &input.text, &input.instructions).await
}

#[derive(Deserialize)]
pub struct DesignIn {
    /// The profile's changes so far.
    #[serde(default)]
    edits: BTreeMap<String, String>,
    instructions: String,
}

/// Settings > Prompts: a whole profile designed from what the player wants the stories to be like.
/// The AI picks the prompts that have to change, then changes each. Answers only those.
#[tauri::command]
pub async fn ai_prompts_design(ai: State<'_, AiState>, input: DesignIn) -> Result<BTreeMap<String, String>, String> {
    let ai = ai.get()?;
    let wish = clean(&input.instructions);
    if wish.is_empty() {
        return Err("there's nothing to design the prompts from".into());
    }
    designer::ready(&ai).await?;
    let mut user = String::from("<prompts>\n");
    for g in GROUPS.iter() {
        user += &format!("{}:\n", g.label);
        for x in &g.pieces {
            user += &format!("- {}: {}\n", x.id, x.label);
        }
    }
    user += &format!("</prompts>\n<instructions>\n{}\n</instructions>", untag(&wish));
    let ids: Vec<&str> = pieces().map(|(_, x)| x.id).collect();
    let schema = json!({
        "type": "object",
        "properties": { "picks": { "type": "array", "minItems": 1, "maxItems": MOST_PICKS, "items": {
            "type": "object",
            "properties": { "prompt": { "enum": ids }, "change": { "type": "string", "minLength": 1 } },
            "required": ["prompt", "change"]
        } } },
        "required": ["picks"]
    });
    let bans = ai.bans().await.clone();
    let prompt = designer::whole_prompt(&live(p::PROMPT_PLANNER), &user);
    let v = ai.ask::<Value>(queue::TURN, "prompt planner", || profiles::data_prose(engine::SLOT_MISC, &prompt, 700, 0.6, schema.clone(), &bans)).await?;
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut problem = "no prompt had to change".to_string();
    for pick in v["picks"].as_array().into_iter().flatten() {
        let Some((group, x)) = pick["prompt"].as_str().and_then(|id| pieces().find(|(_, x)| x.id == id)) else { continue };
        if out.contains_key(x.id) {
            continue;
        }
        let text = input.edits.get(x.id).map(String::as_str).unwrap_or("");
        // One that can't be done well stays as it was, and the rest still count.
        match rewrite(&ai, group, x, text, pick["change"].as_str().unwrap_or("")).await {
            Ok(new) => {
                out.insert(x.id.to_string(), new);
            }
            Err(e) => {
                crate::logs::line(&format!("[prompts] the AI couldn't change {}: {e}", x.id));
                problem = e;
            }
        }
    }
    if out.is_empty() { Err(problem) } else { Ok(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `check` with these edits in use, on this test's thread alone.
    fn with_edits(edits: &[(&str, &str)], check: impl FnOnce(&Lost)) {
        let book = Book { active: Some("a".into()), profiles: vec![Profile { id: "a".into(), name: "Mine".into(), edits: edits.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }] };
        let (used, lost) = book.checked().in_use();
        TRIED.with(|t| *t.borrow_mut() = Some(Arc::new(used)));
        check(&lost);
        TRIED.with(|t| *t.borrow_mut() = None);
    }

    /// Every prompt in the files that hold them. One left off the page couldn't be edited, and
    /// `live` finds a prompt by its text, so no two may be the same.
    #[test]
    fn every_prompt_is_on_the_page_once() {
        let mut names: Vec<String> = Vec::new();
        for (path, source) in [("prompt", include_str!("prompt.rs")), ("radar", include_str!("radar.rs"))] {
            for line in source.lines() {
                if let Some((name, _)) = line.strip_prefix("pub const ").and_then(|l| l.split_once(": &str =")) {
                    names.push(format!("{path}::{name}"));
                }
            }
        }
        let own = include_str!("prompts.rs").replace("radar::", "\u{1}radar::").replace("p::", "prompt::").replace('\u{1}', "");
        let list = &own[own.find("pub static GROUPS").unwrap()..own.find("fn pieces()").unwrap()];
        for n in &names {
            let found = list.match_indices(n.as_str()).filter(|(i, _)| !list[i + n.len()..].starts_with(|c: char| c.is_ascii_uppercase() || c == '_')).count();
            assert_eq!(found, 1, "{n} belongs in GROUPS once");
        }
        assert_eq!(names.len(), pieces().count());
        let (mut ids, mut texts) = (Vec::new(), Vec::new());
        for (_, x) in pieces() {
            assert!(!ids.contains(&x.id) && !texts.contains(&x.text), "{} is there twice", x.id);
            ids.push(x.id);
            texts.push(x.text);
        }
    }

    /// Every use of a prompt goes through `live`, or an edit of it would do nothing.
    #[test]
    fn every_prompt_is_read_live() {
        let sources = [
            ("compose", include_str!("compose.rs")),
            ("designer", include_str!("designer.rs")),
            ("cast", include_str!("cast.rs")),
            ("wupi", include_str!("wupi.rs")),
            ("place_names", include_str!("place_names.rs")),
            ("minds", include_str!("../world/minds.rs")),
            ("perceptions", include_str!("../world/perceptions.rs")),
        ];
        // Picked by a match or an if first, then read live in one place.
        const PICKED: [&str; 19] = [
            "NARRATOR_WORLD", "NARRATOR_SCENARIO", "NARRATOR_GROUP", "NARRATOR_CHARACTER", "NARRATOR", "NARRATOR_BARE", "NARRATOR_IN_WORLD", "NARRATOR_IN_SCENARIO", "STYLE_METRIC", "STYLE_IMPERIAL",
            "SECTIONS_WORLD", "SECTIONS_SCENARIO", "SECTIONS_GROUP", "SECTIONS_CHARACTER", "DESIGNER_PROFILE", "DESIGNER_PLAYER", "VIEW_FROM_PLAYER", "VIEW_FROM_OTHERS", "WUPI_HELP",
        ];
        for (file, source) in sources {
            let source = source.replace("\r\n", "\n");
            let code = &source[..source.find("\n#[cfg(test)]\nmod").unwrap_or(source.len())];
            for line in code.lines().filter(|l| !l.trim_start().starts_with("//")) {
                for (i, _) in line.match_indices("prompt::") {
                    let name: String = line[i + 8..].chars().take_while(|c| c.is_ascii_uppercase() || *c == '_').collect();
                    let read = ["live(", "say("].iter().any(|r| line[..i].ends_with(r));
                    assert!(name.is_empty() || read || PICKED.contains(&name.as_str()), "{file}: {}", line.trim());
                }
            }
        }
    }

    #[test]
    fn default_keeps_every_word_it_needs() {
        for (_, x) in pieces() {
            assert!(x.lost(x.text).is_empty(), "{} loses {:?}", x.id, x.lost(x.text));
            assert_eq!(live(x.text), x.text);
        }
        let needs = |id: &str| piece(id).unwrap().needs.clone();
        for (id, words) in [
            ("interpreter", &["goes", "actions", "recall", "<state>", "leaves", "high_ground", "teleport"][..]),
            ("tracker", &["quote", "<narration>", "minutes", "identify", "sleep", "infection", "rose a little"]),
            ("cartographer", &["<build>", "for_sale", "large town", "hidden"]),
            ("wupi_tools", &["read_card", "change_money"]),
            ("wupi", &["plan", "calls", "reply"]),
        ] {
            for w in words {
                assert!(needs(id).contains(&w.to_string()), "{id} doesn't ask for {w}: {:?}", needs(id));
            }
        }
        assert_eq!(needs("rename_people"), ["{positions}", "{count}"]);
        assert!(needs("narrator").is_empty(), "how the story is told is the player's own");
    }

    #[test]
    fn an_edit_is_used_and_one_that_lost_the_engines_words_is_not() {
        let tracker = p::TRACKER.replace("- eat: ", "- ").replace("Most passages change little", "Most passages change nothing");
        with_edits(&[("tracker", &tracker), ("style_pace", "  Never rush.<|turn> "), ("style_long", "   "), ("from_a_newer_wupi", "x")], |lost| {
            assert_eq!(live(p::STYLE_PACE), "Never rush.", "trimmed, and no marker of the chat's own");
            assert_eq!(live(p::STYLE_LONG), p::STYLE_LONG, "an empty box is Default");
            assert_eq!(live(p::TRACKER), p::TRACKER);
            assert_eq!(lost.get("tracker"), Some(&vec!["eat".to_string()]));
            assert_eq!(lost.len(), 1);
        });
        let kept = p::TRACKER.replace("Most passages change little", "Most passages change nothing");
        with_edits(&[("tracker", &kept)], |lost| assert!(lost.is_empty() && live(p::TRACKER) == kept));
        assert_eq!(live(p::STYLE_PACE), p::STYLE_PACE);
    }

    #[test]
    fn edits_reach_what_the_ais_are_sent() {
        let turns = super::super::compose::interpreter_prefix();
        let mine = p::INTERPRETER.replace("You report what they attempt", "You only report what they attempt");
        with_edits(&[("interpreter", &mine), ("afterword", "Answer in one line."), ("view_mixed", "Let {name} say what they saw.")], |_| {
            let now = super::super::compose::interpreter_prefix();
            assert!(now != turns && now.contains("You only report what they attempt"));
            assert!(super::super::compose::finale_request(None).contains(&format!("{}\n\nAnswer in one line.", p::FINALE)));
            assert_eq!(fill(&live(p::VIEW_MIXED), &[("name", "Oda")]), "Let Oda say what they saw.");
        });
        assert_eq!(super::super::compose::interpreter_prefix(), turns);
    }

    #[test]
    fn slots_are_filled_once() {
        assert_eq!(fill("{name} and {player}: {other} {", &[("name", "{player}"), ("player", "Wren")]), "{player} and Wren: {other} {");
    }

    #[test]
    fn profiles_come_back_as_they_were_saved() {
        let dir = std::env::temp_dir().join(format!("wupi-prompts-{}-{}", std::process::id(), rand::random::<u32>()));
        let file = file_in(&dir);
        assert_eq!(read(&file), Book::default());
        let edits = BTreeMap::from([("narrator".to_string(), "Tell it grimly.".to_string()), ("style_short".to_string(), p::STYLE_SHORT.to_string())]);
        let own = Profile { id: "a".into(), name: " Grim ".into(), edits };
        let book = Book { active: Some("a".into()), profiles: vec![own.clone(), own, Profile::default()] }.checked();
        assert_eq!(book.profiles.len(), 1, "each once, and never one without an id");
        assert_eq!((book.profiles[0].name.as_str(), book.profiles[0].edits.len()), ("Grim", 1), "one the same as Default isn't an edit");
        super::super::story::write_atomic(&file, &serde_json::to_string_pretty(&book).unwrap()).unwrap();
        assert_eq!(read(&file), book);
        assert_eq!(Book { active: Some("gone".into()), ..book }.checked().active, None);
        std::fs::write(&file, "{ not json").unwrap();
        assert_eq!(read(&file), Book::default());
        assert_eq!(std::fs::read_to_string(file.with_extension("damaged.json")).unwrap(), "{ not json", "never thrown away");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_ais_changes_land_on_their_lines() {
        let text = "You narrate.\n\nWRITING\n- Plain prose.\n- Short.";
        assert_eq!(numbered(text), "1| You narrate.\n2| \n3| WRITING\n4| - Plain prose.\n5| - Short.");
        let changes = json!([
            { "line": 4, "do": "replace", "text": "4| - Lush prose." },
            { "line": 4, "do": "remove", "text": "" },
            { "line": 4, "do": "after", "text": "- Slow.\n- Dark." },
            { "line": 5, "do": "remove", "text": "" },
            { "line": 1, "do": "replace", "text": " " },
            { "line": 9, "do": "replace", "text": "Nowhere." },
            { "line": 0, "do": "remove", "text": "" }
        ]);
        assert_eq!(apply(text, &changes), "You narrate.\n\nWRITING\n- Lush prose.\n- Slow.\n- Dark.");
    }

    #[test]
    fn an_edited_private_reply_is_still_told_apart_from_the_story() {
        // llama.rs opens_with: the text and then its own next line, never a story's prompt that
        // happens to begin alike.
        with_edits(&[("personal_line", "You")], |_| {
            assert!(!p::NARRATOR.strip_prefix(&*live(p::PERSONAL_LINE)).unwrap().starts_with(['\n', '<']));
        });
    }
}
