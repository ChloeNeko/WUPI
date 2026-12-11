//! Making the interpreter's reading of a turn harder to get wrong, without any word ever causing
//! anything by itself:
//!
//! - **Confidence** (`confidence`): how sure the model was of the words that decide the most
//!   (whether the player leaves, each action's kind, whether there's a trip and where to), from
//!   the probabilities llama-server reports for the tokens it wrote.
//! - **Votes** (`vote`): a reading that's unsure and costs something real (`risky`) is asked for
//!   twice more, and the reading most of them agree on is kept; with no majority, the one that
//!   does the least (`weight`).
//! - **Second looks** (`second_look`): cue words in the player's own text that the reading has
//!   nothing for ("sleep" with no rest) ask the interpreter once more, with a neutral question
//!   about just that (`<second_look>`). Only what was asked about can be added from the answer
//!   (`merge_look`); nothing is ever taken away, and if the model still says no, nothing changes.
//!   The scene decides whether a look is worth asking at all: no rest with enemies at hand, no
//!   purchase with nobody selling, no attack with nobody here.
//! - **Worked examples** (`examples_block`, `Bank`): a few solved turns the interpreter sees
//!   before every real one, plus up to two from a bank of verified turns (engine/train) picked
//!   by how alike their words are. The interpreter only, never the narrator: it writes JSON, so
//!   there's no prose to copy, and every id in an example is moved out of reach of the real
//!   scene's ids (EXAMPLE_IDS), so the grammar can't let one leak into a real answer.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::world::resolve::{Action, Intent, Kind, Scene, Thing, RISKY};
use crate::world::words;

/// Below this, the model wasn't sure of a deciding word.
pub const CONFIDENT: f64 = 0.6;

/// Readings asked for in all when one is unsure and risky: the first and two more.
pub const VOTES: usize = 3;

/// How hot the extra readings are: hot enough to disagree when the turn really is unclear.
pub const VOTE_TEMPERATURE: f32 = 0.7;

/// Every id in a worked example is at least this: far above any real scene's ids (a scene has
/// dozens of things, not hundreds), so the grammar never allows one in a real answer.
pub const EXAMPLE_IDS: i64 = 900;

/* Confidence */

/// How sure the model was of the words that decide the turn: the lowest probability among the
/// first token of "goes", of each action's "kind", of "travel" (null or a trip) and of its
/// "to". None when it can't be told (no token probabilities, or tokens that don't spell the
/// text): then nothing is asked again on its account.
pub fn confidence(text: &str, tokens: &[(String, f64)]) -> Option<f64> {
    if tokens.is_empty() {
        return None;
    }
    // Where each token starts in the text.
    let mut starts = Vec::with_capacity(tokens.len());
    let mut spelled = String::with_capacity(text.len());
    for (t, _) in tokens {
        starts.push(spelled.len());
        spelled.push_str(t);
    }
    if spelled != text {
        return None;
    }
    let token_at = |pos: usize| -> Option<usize> {
        if pos >= text.len() {
            return None;
        }
        Some(starts.partition_point(|s| *s <= pos).saturating_sub(1))
    };
    let mut lowest: Option<f64> = None;
    for key in ["\"goes\"", "\"kind\"", "\"travel\"", "\"to\""] {
        let mut from = 0;
        while let Some(i) = text[from..].find(key) {
            let after = from + i + key.len();
            from = after;
            // The value starts after the colon, any spaces and an opening quote.
            let rest = &text[after..];
            let Some(colon) = rest.find(':') else { continue };
            if !rest[..colon].trim().is_empty() {
                continue;
            }
            let mut at = after + colon + 1;
            while text[at..].starts_with([' ', '\n', '\t']) {
                at += 1;
            }
            if text[at..].starts_with('"') {
                at += 1;
            }
            if let Some(n) = token_at(at) {
                let p = tokens[n].1;
                lowest = Some(lowest.map_or(p, |l: f64| l.min(p)));
            }
        }
    }
    lowest
}

/// Whether a reading costs something real if it's wrong: a trip, leaving, or an action that
/// spends money, time or blood.
pub fn risky(i: &Intent) -> bool {
    i.travel.is_some() || i.goes == "leaves" || i.actions.iter().any(|a| RISKY.contains(&a.kind.as_str()))
}

/* Votes */

/// What a reading decides, for telling readings apart: whether they leave, where to, and what
/// they do to what. Read after normalizing (Rust's own clean up), so two readings that come to
/// the same thing count as the same.
pub fn signature(i: &Intent, scene: &Scene) -> String {
    let mut n = i.clone();
    n.normalize(scene);
    let mut acts: Vec<String> = n
        .actions
        .iter()
        .map(|a| format!("{}>{}", a.kind, a.target.map(|t| t.to_string()).or_else(|| a.target_name.as_deref().map(|s| s.trim().to_lowercase())).unwrap_or_default()))
        .collect();
    acts.sort();
    let trip = n.travel.as_ref().map(|t| t.place.map(|p| format!("#{p}")).unwrap_or_else(|| t.to_name.trim().to_lowercase())).unwrap_or_default();
    format!("{}|{}|{}", if n.travel.is_some() { "leaves" } else { n.goes.as_str() }, trip, acts.join(","))
}

/// How much a reading does, for picking the smaller one when readings disagree: a trip most of
/// all, then leaving, then each risky action, then any action.
pub fn weight(i: &Intent) -> u32 {
    let risky = i.actions.iter().filter(|a| RISKY.contains(&a.kind.as_str())).count() as u32;
    (if i.travel.is_some() { 100 } else { 0 }) + (if i.goes == "leaves" { 20 } else { 0 }) + risky * 5 + i.actions.len() as u32
}

/// The reading to keep: the one most readings agree on (the first reading when it's among
/// them), and with no majority, the one that does the least. Readings are as the model wrote
/// them; the chosen one is normalized later like any other.
pub fn vote(readings: Vec<Intent>, scene: &Scene) -> (Intent, String) {
    let sigs: Vec<String> = readings.iter().map(|r| signature(r, scene)).collect();
    let majority = (0..readings.len()).find(|&i| sigs.iter().filter(|s| **s == sigs[i]).count() * 2 > readings.len());
    let pick = match majority {
        Some(i) => i,
        None => (0..readings.len()).min_by_key(|&i| (weight(&readings[i]), i)).unwrap_or(0),
    };
    let how = if majority.is_some() { "majority" } else { "no majority, the smaller reading" };
    let mut readings = readings;
    (readings.swap_remove(pick), format!("{how}: {}", sigs[pick]))
}

/* Second looks */

/// Something the player's words mention that the reading has nothing for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Rest,
    Buy,
    Attack,
    Leave,
}

impl Look {
    /// The question the interpreter gets: neutral, so a no is as easy to give as a yes.
    pub fn question(self) -> &'static str {
        match self {
            Look::Rest => "Does the player character rest or sleep this turn, and for how long?",
            Look::Buy => "Does the player character buy or order anything this turn?",
            Look::Attack => "Does the player character attack anyone this turn?",
            Look::Leave => "Does the player character go somewhere else this turn, and where?",
        }
    }

    /// The kinds an answer to this look may add.
    fn kinds(self) -> &'static [&'static str] {
        match self {
            Look::Rest => &["rest", "wait"],
            Look::Buy => &["buy", "acquire"],
            Look::Attack => &["attack", "ability"],
            Look::Leave => &["move"],
        }
    }
}

const REST_CUES: [&str; 14] = [
    "sleep", "nap", "doze", "turn in", "bed down", "lie down", "rest up", "rest for", "rest a while", "get some rest", "take a rest", "catch some sleep", "settle in for the night", "camp for the night",
];
const BUY_CUES: [&str; 13] = [
    "buy", "purchase", "pay for", "order a", "order some", "order another", "take a room", "get a room", "rent a room", "book a room", "take a bed", "take a bunk", "take the bunk",
];
const ATTACK_CUES: [&str; 16] = [
    "attack", "punch", "stab", "slash", "kick", "shoot", "tackle", "lunge at", "swing at", "strike at", "headbutt", "strangle", "fire at", "throw a punch", "go for his throat", "go for her throat",
];
const LEAVE_CUES: [&str; 24] = [
    "go to", "go into", "go back to", "go over to", "head to", "head for", "head into", "head back to", "walk to", "walk into", "return to", "set out for", "travel to", "ride to",
    "sail to", "make my way to", "make for", "leave for", "step into", "push into", "duck into", "back to", "over to", "out to",
];

/// The looks a turn's own words call for. `text` is the player's turn with dialogue taken out
/// (speech::without): words said aloud are never a deed. `voted` turns off looking for a named
/// place to go, since the votes already settled whether they go; a reading that says it leaves
/// with nowhere to go is still looked at again.
pub fn second_look(text: &str, scene: &Scene, i: &Intent, voted: bool) -> Vec<Look> {
    let has = |kinds: &[&str]| i.actions.iter().any(|a| kinds.contains(&a.kind.as_str()));
    let people_here = scene.things.iter().any(|t| t.kind == Kind::Person);
    let selling = scene.trades || scene.things.iter().any(|t| t.kind == Kind::Ware);
    let mut out = Vec::new();
    if !scene.in_combat && !has(&["rest", "wait"]) && words::affirms(text, &REST_CUES) {
        out.push(Look::Rest);
    }
    if selling && !has(&["buy", "acquire", "price", "bargain"]) && !crate::world::resolve::price_only(text) && words::affirms(text, &BUY_CUES) {
        out.push(Look::Buy);
    }
    if (people_here || scene.in_combat) && !has(&["attack", "ability"]) && words::affirms(text, &ATTACK_CUES) {
        out.push(Look::Attack);
    }
    if !scene.speech_only && i.travel.is_none() && !has(&["move"]) {
        // Read as leaving, with nowhere to go: the reading disagrees with itself, votes or not.
        let unsure = i.goes == "leaves";
        // A known place (or a way out) named after a word for going there, unless votes
        // already settled whether they go.
        let named = !voted && scene.things.iter().filter(|t| matches!(t.kind, Kind::Exit | Kind::Place)).any(|t| names_after_going(text, &t.name));
        if unsure || named {
            out.push(Look::Leave);
        }
    }
    out
}

/// Whether the text names this place after a word for going somewhere ("push into the Half
/// Tide", "head back to Fenford"), with a few words between at most.
fn names_after_going(text: &str, place: &str) -> bool {
    let t = words::normalize(text);
    let p = words::normalize(place);
    let p = p.trim();
    let p = p.strip_prefix("the ").unwrap_or(p);
    if p.len() < 3 {
        return false;
    }
    let Some(at) = words::positions(&t, p).first().copied() else { return false };
    let before = &t[..at];
    LEAVE_CUES.iter().any(|c| {
        words::positions(before, c).into_iter().any(|cue| before[cue..].split_whitespace().count() <= 2 + c.split(' ').count())
    }) && words::affirms(before, &LEAVE_CUES)
}

/// The reading with what a second look found added in: only actions of the kinds it asked
/// about (and, for leaving, the trip), never anything taken away.
pub fn merge_look(mut base: Intent, again: Intent, looks: &[Look]) -> Intent {
    for look in looks {
        let add: Vec<Action> = again.actions.iter().filter(|a| look.kinds().contains(&a.kind.as_str())).cloned().collect();
        let fresh: Vec<Action> = add.into_iter().filter(|a| !base.actions.iter().any(|b| b.kind == a.kind && b.target == a.target)).collect();
        if *look == Look::Leave {
            if base.travel.is_none() && again.travel.is_some() {
                base.travel = again.travel.clone();
                base.goes = "leaves".into();
            }
            if !fresh.is_empty() {
                base.goes = "leaves".into();
            }
        }
        // A trip's actions happen where it goes, so they keep their place at the end.
        base.actions.extend(fresh);
    }
    base
}

/* Worked examples */

/// A solved turn: the scene as the interpreter sees it, the story so far, the player's words,
/// and the right answer.
pub struct Example {
    pub user: String,
    pub answer: String,
}

impl Example {
    /// As a pair of turns in the interpreter's request.
    pub fn turns(&self) -> String {
        super::compose::turn("user", &self.user) + super::compose::MODEL_OPEN + &self.answer + "<turn|>\n"
    }
}

fn thing(local: i64, kind: Kind, name: &str, attitude: &str) -> Thing {
    Thing { local, kind, id: local, name: name.into(), attitude: attitude.into(), qty: 1, equipped: false, far: false, owner: None }
}

fn user(scene: &Scene, story: &str, player: &str) -> String {
    format!("<state>\n{}\n</state>\n<story>\n{story}\n</story>\n<player>\n{player}\n</player>", scene.to_json())
}

/// The worked examples every interpreter request opens with (after its instructions, so they
/// stay in the slot's cache). Each is a kind of turn the model has got wrong before:
/// - a place in town it knows, named in passing ("push into the Half Tide": playtest 4 walked
///   two hours to a made up town of that name);
/// - going to bed until morning (dropped twice in playtest 4);
/// - small moves with nothing at stake, which aren't rolls (the old engine broke a leg for
///   hopping off a wagon);
/// - an attack with a carried weapon in a fight;
/// - buying something on sale here;
/// - a far trip by cart, where hiring the cart is how they go, not a hire;
/// - doing something at a place they've never heard of, which is going there by name, and
///   buying something there.
pub fn examples() -> Vec<Example> {
    let e = EXAMPLE_IDS;
    let mut out = Vec::new();

    let quay = Scene {
        here: Some((e + 1, "The Gull's Rest".into())),
        things: vec![
            thing(e + 1, Kind::Here, "The Gull's Rest", ""),
            thing(e + 2, Kind::Exit, "Quay Street", ""),
            thing(e + 3, Kind::Person, "Hesk", "neutral"),
            thing(e + 4, Kind::Carried, "sealskin bag", ""),
            thing(e + 5, Kind::Carried, "copper coins", ""),
            thing(e + 6, Kind::Place, "The Half Tide", "Marrowick"),
            thing(e + 7, Kind::Place, "Fenford", "Fenford"),
        ],
        ..Default::default()
    };
    out.push(Example {
        user: user(&quay, "The rain eases off as the last boats tie up along the quay.", "I shoulder my sealskin bag and push into the Half Tide for a hot meal."),
        answer: json!({ "goes": "leaves", "actions": [{ "kind": "buy", "target": null, "target_name": "hot meal", "with": null, "how": "", "edge": [], "by": null }], "travel": { "to": e + 6, "to_name": null, "method": "walk" }, "recall": [], "mood": "none" }).to_string(),
    });

    let loft = Scene {
        here: Some((e + 11, "Half Tide Loft".into())),
        things: vec![
            thing(e + 11, Kind::Here, "Half Tide Loft", ""),
            thing(e + 12, Kind::Exit, "Taproom Stair", ""),
            thing(e + 13, Kind::Feature, "row of straw bunks", ""),
            thing(e + 14, Kind::Carried, "sealskin bag", ""),
        ],
        ..Default::default()
    };
    out.push(Example {
        user: user(&loft, "The loft smells of tar and wet wool. Two of the bunks are already snoring.", "I climb into the bunk I paid for, pull the blanket up and sleep until morning."),
        answer: json!({ "goes": "stays", "actions": [{ "kind": "rest", "target": null, "target_name": null, "with": null, "how": "sleep until morning", "edge": [], "by": null }], "travel": null, "recall": [], "mood": "none" }).to_string(),
    });

    let yard = Scene {
        here: Some((e + 21, "Coach Yard".into())),
        things: vec![
            thing(e + 21, Kind::Here, "Coach Yard", ""),
            thing(e + 22, Kind::Exit, "Mill Lane", ""),
            thing(e + 23, Kind::Item, "water trough", ""),
            thing(e + 24, Kind::Person, "Stable boy", "neutral"),
        ],
        ..Default::default()
    };
    out.push(Example {
        user: user(&yard, "The wagon rolls to a stop in the coach yard.", "I hop down off the wagon, stretch my back and take a look around the yard."),
        answer: json!({ "goes": "stays", "actions": [{ "kind": "look", "target": null, "target_name": null, "with": null, "how": "", "edge": [], "by": null }], "travel": null, "recall": [], "mood": "none" }).to_string(),
    });

    let alley = Scene {
        here: Some((e + 31, "Rope Walk".into())),
        things: vec![
            thing(e + 31, Kind::Here, "Rope Walk", ""),
            thing(e + 32, Kind::Exit, "Net Loft Steps", ""),
            thing(e + 33, Kind::Person, "Scarred dockhand", "hostile"),
            thing(e + 34, Kind::Carried, "gutting knife", ""),
        ],
        in_combat: true,
        ..Default::default()
    };
    out.push(Example {
        user: user(&alley, "The dockhand swings a belaying pin at your head.", "I duck under his swing and drive my gutting knife into his ribs."),
        answer: json!({ "goes": "stays", "actions": [{ "kind": "attack", "target": e + 33, "target_name": null, "with": e + 34, "how": "duck under, knife to the ribs", "edge": [], "by": null }], "travel": null, "recall": [], "mood": "none" }).to_string(),
    });

    let stall = Scene {
        here: Some((e + 41, "Fish Market".into())),
        things: vec![
            thing(e + 41, Kind::Here, "Fish Market", ""),
            thing(e + 42, Kind::Exit, "Saltgate", ""),
            thing(e + 43, Kind::Person, "Bel", "neutral"),
            thing(e + 44, Kind::Ware, "meat pie", "Bel"),
            thing(e + 45, Kind::Ware, "smoked eel", "Bel"),
            thing(e + 46, Kind::Carried, "copper coins", ""),
        ],
        trades: true,
        ..Default::default()
    };
    out.push(Example {
        user: user(&stall, "Bel's stall steams in the cold. She's shouting prices at nobody in particular.", "I buy a meat pie from Bel and hand over the coins."),
        answer: json!({ "goes": "stays", "actions": [{ "kind": "buy", "target": e + 44, "target_name": null, "with": null, "how": "", "edge": [], "by": null }], "travel": null, "recall": [], "mood": "none" }).to_string(),
    });

    let gate = Scene {
        here: Some((e + 51, "Marrowick Square".into())),
        things: vec![
            thing(e + 51, Kind::Here, "Marrowick Square", ""),
            thing(e + 52, Kind::Exit, "Quay Street", ""),
            thing(e + 53, Kind::Person, "Carter", "neutral"),
            thing(e + 54, Kind::Carried, "copper coins", ""),
            thing(e + 55, Kind::Place, "Fenford", "Fenford"),
            thing(e + 56, Kind::Place, "The Half Tide", "Marrowick"),
        ],
        ..Default::default()
    };
    out.push(Example {
        user: user(&gate, "Carts are loading for the inland roads.", "I pay the carter for a seat and ride his cart out to Fenford."),
        answer: json!({ "goes": "leaves", "actions": [], "travel": { "to": e + 55, "to_name": null, "method": "cart" }, "recall": [], "mood": "none" }).to_string(),
    });

    let lane = Scene {
        here: Some((e + 61, "Tar Lane".into())),
        things: vec![
            thing(e + 61, Kind::Here, "Tar Lane", ""),
            thing(e + 62, Kind::Exit, "Marrowick Square", ""),
            thing(e + 63, Kind::Carried, "copper coins", ""),
            thing(e + 64, Kind::Place, "The Half Tide", "Marrowick"),
        ],
        ..Default::default()
    };
    out.push(Example {
        user: user(&lane, "Gulls squabble over the gutters.", "I find the old boat sheds down by the water and look for anyone mending nets."),
        answer: json!({ "goes": "leaves", "actions": [{ "kind": "look", "target": null, "target_name": "anyone mending nets", "with": null, "how": "", "edge": [], "by": null }], "travel": { "to": null, "to_name": "the old boat sheds", "method": "walk" }, "recall": [], "mood": "none" }).to_string(),
    });
    out.push(Example {
        user: user(&lane, "A cart of empty barrels rattles past toward the river.", "I buy a mug of cider at the cooper's yard and drink it on the bench outside."),
        answer: json!({ "goes": "leaves", "actions": [{ "kind": "buy", "target": null, "target_name": "mug of cider", "with": null, "how": "", "edge": [], "by": null }], "travel": { "to": null, "to_name": "the cooper's yard", "method": "walk" }, "recall": [], "mood": "none" }).to_string(),
    });
    out
}

/// The worked examples as turns, for the interpreter's fixed prefix.
pub fn examples_block() -> String {
    examples().iter().map(Example::turns).collect()
}

/* The bank of verified turns */

/// A verified turn from a real story (engine/train labels them): the user turn the interpreter
/// got and the right answer. Its ids are moved up past EXAMPLE_IDS when it's loaded.
#[derive(Deserialize)]
struct BankLine {
    user: String,
    answer: String,
}

struct Entry {
    words: Vec<String>,
    example: Example,
}

/// The longest user turn a banked example may have: a scene with a crowd in it is too long
/// to be worth reading every turn.
const BANK_USER_MAX: usize = 3000;

/// How alike a banked turn's words must be to the player's (shared words over all words).
const BANK_MIN_LIKENESS: f64 = 0.3;

/// Banked examples per request.
pub const BANK_PICK: usize = 2;

struct Loaded {
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    entries: Vec<Entry>,
}

static BANK: Mutex<Option<Loaded>> = Mutex::new(None);

/// Where the bank lives: the WUPI folder's `Data\Examples\interpreter.jsonl`, one verified turn
/// per line.
pub fn bank_path(data: &Path) -> PathBuf {
    data.join("Examples").join("interpreter.jsonl")
}

/// The banked examples most like this turn, as turns ready for the request. Empty when there's
/// no bank, or nothing in it is alike enough. The file is read again whenever it changes.
pub fn banked(data: &Path, player: &str) -> String {
    let path = bank_path(data);
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let mut bank = BANK.lock().unwrap_or_else(|e| e.into_inner());
    let stale = bank.as_ref().is_none_or(|b| b.path != path || b.modified != modified);
    if stale {
        let entries = std::fs::read_to_string(&path).map(|t| parse_bank(&t)).unwrap_or_default();
        if !entries.is_empty() {
            eprintln!("[ai] interpreter bank: {} verified turns", entries.len());
        }
        *bank = Some(Loaded { path, modified, entries });
    }
    let Some(b) = bank.as_ref() else { return String::new() };
    pick(&b.entries, player).into_iter().map(|e| e.example.turns()).collect()
}

fn parse_bank(text: &str) -> Vec<Entry> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<BankLine>(l).ok())
        .filter_map(|b| {
            let (user, answer) = lift_ids(&super::compose::strip_markers(&b.user), &super::compose::strip_markers(&b.answer))?;
            if user.len() > BANK_USER_MAX || user.contains(['\u{2014}', '\u{2013}']) || answer.contains(['\u{2014}', '\u{2013}']) {
                return None;
            }
            let player = between(&user, "<player>", "</player>")?;
            Some(Entry { words: content_words(player), example: Example { user, answer } })
        })
        .collect()
}

fn pick<'a>(entries: &'a [Entry], player: &str) -> Vec<&'a Entry> {
    let mine = content_words(player);
    if mine.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(f64, &Entry)> = entries.iter().map(|e| (likeness(&mine, &e.words), e)).filter(|(s, _)| *s >= BANK_MIN_LIKENESS).collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().take(BANK_PICK).map(|(_, e)| e).collect()
}

fn likeness(a: &[String], b: &[String]) -> f64 {
    let shared = a.iter().filter(|w| b.contains(w)).count() as f64;
    let all = (a.len() + b.len()) as f64 - shared;
    if all == 0.0 { 0.0 } else { shared / all }
}

const STOP: [&str; 40] = [
    "i", "me", "my", "the", "a", "an", "and", "or", "to", "of", "in", "on", "at", "for", "with", "from", "into", "up", "down", "out", "over", "her", "his", "him", "she", "he",
    "it", "its", "them", "their", "they", "then", "that", "this", "as", "is", "be", "so", "but", "while",
];

/// The words that carry meaning, cut to a rough stem so "sleeping" meets "sleep".
fn content_words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in words::normalize(text).split_whitespace() {
        let w = w.trim_matches('\'');
        if w.len() < 3 || STOP.contains(&w) {
            continue;
        }
        let stem = ["ing", "ed", "es", "s"].iter().find_map(|e| w.strip_suffix(e).filter(|s| s.len() >= 3)).unwrap_or(w).to_string();
        if !out.contains(&stem) {
            out.push(stem);
        }
    }
    out
}

fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let a = s.find(open)? + open.len();
    let b = s[a..].find(close)? + a;
    Some(s[a..b].trim())
}

/// A banked turn with every scene id moved up by EXAMPLE_IDS, in its <state> and its answer
/// alike. None when either isn't what the interpreter reads and writes.
fn lift_ids(user: &str, answer: &str) -> Option<(String, String)> {
    let state_text = between(user, "<state>", "</state>")?;
    let mut state: Value = serde_json::from_str(state_text).ok()?;
    let up = |v: &mut Value| {
        if let Some(n) = v.as_i64() {
            *v = json!(n + EXAMPLE_IDS);
        }
    };
    if let Some(here) = state.get_mut("here").and_then(|h| h.as_array_mut()).and_then(|h| h.first_mut()) {
        up(here);
    }
    for key in ["exits", "people", "items_here", "features", "carrying", "for_sale", "abilities", "places"] {
        if let Some(list) = state.get_mut(key).and_then(Value::as_array_mut) {
            for row in list {
                if let Some(id) = row.as_array_mut().and_then(|r| r.first_mut()) {
                    up(id);
                }
            }
        }
    }
    if let Some(list) = state.get_mut("companions").and_then(Value::as_array_mut) {
        list.iter_mut().for_each(up);
    }
    let mut a: Value = serde_json::from_str(answer.trim()).ok()?;
    // Only answers in the current shape: they have to teach what the grammar now asks for.
    a.get("goes")?.as_str()?;
    for act in a.get_mut("actions")?.as_array_mut()? {
        for key in ["target", "with", "by"] {
            if let Some(v) = act.get_mut(key) {
                up(v);
            }
        }
    }
    if let Some(to) = a.get_mut("travel").and_then(|t| t.get_mut("to")) {
        up(to);
    }
    serde_json::from_value::<Intent>(a.clone()).ok()?;
    let user = user.replacen(state_text, &state.to_string(), 1);
    Some((user, a.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> Scene {
        Scene {
            here: Some((1, "The Gull's Rest".into())),
            things: vec![
                thing(1, Kind::Here, "The Gull's Rest", ""),
                thing(2, Kind::Exit, "Quay Street", ""),
                thing(3, Kind::Person, "Hesk", "neutral"),
                thing(4, Kind::Ware, "loft bunk", "Hesk"),
                thing(5, Kind::Place, "The Half Tide", "Marrowick"),
            ],
            trades: true,
            ..Default::default()
        }
    }

    fn act(kind: &str, target: Option<i64>) -> Action {
        Action { kind: kind.into(), target, ..Default::default() }
    }

    #[test]
    fn confidence_is_the_least_sure_deciding_word() {
        let text = r#"{"goes":"leaves","actions":[{"kind":"buy","target":null}],"travel":{"to":5,"to_name":null,"method":"walk"}}"#;
        // Split the way a tokenizer might, with the deciding words as their own tokens.
        let pieces = [
            ("{\"goes\":\"", 0.99),
            ("leaves", 0.41),
            ("\",\"actions\":[{\"kind\":\"", 0.99),
            ("buy", 0.93),
            ("\",\"target\":null}],\"travel\":", 0.99),
            ("{", 0.88),
            ("\"to\":", 0.99),
            ("5", 0.7),
            (",\"to_name\":null,\"method\":\"walk\"}}", 0.99),
        ];
        let tokens: Vec<(String, f64)> = pieces.iter().map(|(t, p)| (t.to_string(), *p)).collect();
        assert_eq!(confidence(text, &tokens), Some(0.41));
        // "to_name" is not "to".
        let sure: Vec<(String, f64)> = tokens.iter().map(|(t, p)| (t.clone(), if t == "leaves" { 0.95 } else { *p })).collect();
        assert_eq!(confidence(text, &sure), Some(0.7));
        // Tokens that don't spell the text tell nothing; no tokens tell nothing.
        assert_eq!(confidence("{\"goes\":\"stays\"}", &tokens), None);
        assert_eq!(confidence(text, &[]), None);
    }

    #[test]
    fn votes_keep_the_majority_or_else_the_smaller_reading() {
        let sc = scene();
        let stay = Intent { goes: "stays".into(), actions: vec![act("talk", Some(3))], ..Default::default() };
        let trip = Intent {
            goes: "leaves".into(),
            travel: Some(crate::world::resolve::Travel { to: Some(5), to_name: String::new(), method: "walk".into(), place: None }),
            ..Default::default()
        };
        let buy = Intent { goes: "stays".into(), actions: vec![act("buy", Some(4))], ..Default::default() };
        let (kept, why) = vote(vec![trip.clone(), stay.clone(), stay.clone()], &sc);
        assert_eq!(kept.goes, "stays", "{why}");
        let (kept, _) = vote(vec![trip.clone(), trip.clone(), stay.clone()], &sc);
        assert!(kept.travel.is_some());
        // All three differ: the one that does the least.
        let (kept, why) = vote(vec![trip, buy, stay], &sc);
        assert_eq!(kept.actions[0].kind, "talk", "{why}");
    }

    #[test]
    fn second_looks_come_from_the_players_words_and_the_scene() {
        let sc = scene();
        let none = Intent { goes: "stays".into(), ..Default::default() };
        assert_eq!(second_look("I take the bunk and sleep until morning.", &sc, &none, false), vec![Look::Rest, Look::Buy]);
        assert!(second_look("I walk past the sleeping dog... no wait, I sleep.", &sc, &Intent { actions: vec![act("rest", None)], ..none.clone() }, false).is_empty(), "already there");
        assert!(second_look("I don't sleep. I keep watch.", &sc, &none, false).is_empty(), "said not to");
        assert!(second_look("I ask Hesk what the loft bunk costs.", &sc, &none, false).is_empty(), "a price question isn't a purchase");
        assert_eq!(second_look("I punch Hesk in the jaw.", &sc, &none, false), vec![Look::Attack]);
        let empty = Scene { things: vec![thing(1, Kind::Here, "Empty Road", "")], ..Default::default() };
        assert!(second_look("I punch the air.", &empty, &none, false).is_empty(), "nobody to attack");
        // A known place named after a word for going there.
        assert_eq!(second_look("I shoulder my bag and push into the Half Tide.", &sc, &none, false), vec![Look::Leave]);
        assert!(second_look("I shoulder my bag and push into the Half Tide.", &sc, &none, true).is_empty(), "the votes settled it");
        assert!(second_look("I tell Hesk the Half Tide serves better stew.", &sc, &none, false).is_empty(), "named, but nobody goes");
        // Read as leaving with nowhere to go, even after votes (the lab, 2026-11-29: "settle my
        // tab and head out to Harbor Street" voted for leaving and went nowhere).
        let nowhere = Intent { goes: "leaves".into(), ..Default::default() };
        assert_eq!(second_look("I get out of here.", &sc, &nowhere, false), vec![Look::Leave]);
        assert_eq!(second_look("I get out of here.", &sc, &nowhere, true), vec![Look::Leave]);
        // No resting with enemies at hand: the engine would refuse it anyway.
        let fight = Scene { in_combat: true, ..scene() };
        assert!(!second_look("I lie down and sleep.", &fight, &none, false).contains(&Look::Rest));
    }

    #[test]
    fn a_second_look_only_adds_what_it_asked_about() {
        let base = Intent { goes: "stays".into(), actions: vec![act("talk", Some(3))], ..Default::default() };
        let again = Intent { goes: "stays".into(), actions: vec![act("look", None), act("rest", None), act("attack", Some(3))], ..Default::default() };
        let m = merge_look(base.clone(), again.clone(), &[Look::Rest]);
        let kinds: Vec<&str> = m.actions.iter().map(|a| a.kind.as_str()).collect();
        assert_eq!(kinds, ["talk", "rest"]);
        // A no changes nothing.
        let m = merge_look(base.clone(), Intent::default(), &[Look::Rest, Look::Attack]);
        assert_eq!(m.actions.len(), 1);
        // Leaving brings the trip.
        let trip = Intent {
            goes: "leaves".into(),
            travel: Some(crate::world::resolve::Travel { to: Some(5), to_name: String::new(), method: "walk".into(), place: None }),
            ..Default::default()
        };
        let m = merge_look(base, trip, &[Look::Leave]);
        assert!(m.travel.is_some() && m.goes == "leaves");
    }

    #[test]
    fn worked_examples_are_valid_answers_out_of_reach_of_real_ids() {
        let ex = examples();
        assert!(ex.len() >= 7);
        for e in &ex {
            let i: Intent = serde_json::from_str(&e.answer).expect("an example answer parses");
            assert!(crate::world::resolve::GOES.contains(&i.goes.as_str()));
            let state: Value = serde_json::from_str(between(&e.user, "<state>", "</state>").unwrap()).unwrap();
            let ids: Vec<i64> = ["exits", "people", "items_here", "features", "carrying", "for_sale", "abilities", "places"]
                .iter()
                .flat_map(|k| state[k].as_array().cloned().unwrap_or_default())
                .filter_map(|r| r[0].as_i64())
                .collect();
            for a in &i.actions {
                assert!(crate::world::resolve::KINDS.contains(&a.kind.as_str()), "{}", a.kind);
                for id in [a.target, a.with, a.by].into_iter().flatten() {
                    assert!(id >= EXAMPLE_IDS && ids.contains(&id), "id {id} in {}", e.answer);
                }
            }
            if let Some(t) = &i.travel {
                assert!(t.to.is_some_and(|id| ids.contains(&id)) || !t.to_name.is_empty());
                assert!(crate::world::resolve::METHODS.contains(&t.method.as_str()));
            }
            assert!(!e.user.contains(['\u{2014}', '\u{2013}']) && !e.answer.contains(['\u{2014}', '\u{2013}']), "no dashes");
        }
        assert!(!examples_block().is_empty());
    }

    #[test]
    fn the_bank_lifts_ids_and_picks_alike_turns() {
        let user_turn = format!("<state>\n{}\n</state>\n<story>\nRain.\n</story>\n<player>\nI rent the loft bunk and sleep till dawn.\n</player>", scene().to_json());
        let answer = json!({ "goes": "stays", "actions": [{ "kind": "buy", "target": 4, "target_name": null, "with": null, "how": "", "edge": [], "by": null }, { "kind": "rest", "target": null, "target_name": null, "with": null, "how": "sleep till dawn", "edge": [], "by": null }], "travel": null, "recall": [], "mood": "none" });
        let old = json!({ "actions": [], "travel": null, "recall": [], "mood": "none" });
        let lines = format!(
            "{}\n{}\nnot json\n{}\n",
            json!({ "user": user_turn, "answer": answer.to_string() }),
            json!({ "user": user_turn, "answer": old.to_string() }),
            json!({ "user": user_turn.replace("loft bunk and sleep till dawn", "punch the cook"), "answer": answer.to_string() })
        );
        let entries = parse_bank(&lines);
        assert_eq!(entries.len(), 2, "the old shape and the broken line are left out");
        let e = &entries[0].example;
        assert!(e.answer.contains(&format!("\"target\":{}", 4 + EXAMPLE_IDS)), "{}", e.answer);
        assert!(e.user.contains(&format!("[{},\"Hesk\"", 3 + EXAMPLE_IDS)), "{}", e.user);
        let picked = pick(&entries, "I want to sleep in the loft bunk until dawn.");
        assert_eq!(picked.len(), 1);
        assert!(picked[0].example.user.contains("sleep till dawn"));
        assert!(pick(&entries, "I sharpen my sword.").is_empty());
    }
}
