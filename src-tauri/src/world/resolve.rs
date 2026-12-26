//! Turning what the player attempts into what actually happens.
//!
//! The interpreter (an AI job) reads the player's message and lists the actions they're trying,
//! aimed at things by short local ids from the scene it was shown. This module checks those
//! against the world, rolls the referee where the outcome is uncertain, applies what changed
//! (journaled under the player's message, so deleting or editing it undoes everything), and
//! writes the plain facts the narrator turns into the story. The AI never decides whether
//! anything works.
//!
//! What the engine can't judge yet (talking to someone it doesn't track, buying, magic) gets no
//! outcome, and the narrator judges it honestly by the fiction.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::body;
use super::growth;
use super::build::{self, simplify};
use super::amounts::Said;
use super::clock;
use super::fog::{KNOWN, SENSED};
use super::items::{some_of, To};
use super::knowledge::FactIn;
use super::referee::{condition, Degree, Fighter, Referee};
use super::{err, Result, World};

/// Every kind of action the interpreter may name (its prompt explains each).
pub const KINDS: [&str; 45] = [
    "attack", "defend", "flee", "move", "sneak", "hide", "look", "search", "talk", "persuade", "deceive", "intimidate", "bargain", "buy", "sell", "give",
    "take", "steal", "use", "equip", "unequip", "drop", "ability", "climb", "jump", "swim", "force", "pick", "disguise", "treat", "craft", "study", "track",
    "rest", "wait", "train", "recruit", "hire", "dismiss", "send", "order", "acquire", "manage", "work", "other",
];

/// Advantages the player may claim. Rust only counts the ones that are real.
pub const EDGES: [&str; 10] = ["surprise", "hidden", "high_ground", "cover", "flanking", "darkness", "distraction", "help", "preparation", "terrain"];

pub const METHODS: [&str; 6] = ["walk", "ride", "cart", "ship", "fly", "teleport"];

/// Whether the turn takes the player character out of where they are (the interpreter's first
/// word): "leaves" through an exit or on a trip anywhere, "stays" otherwise.
pub const GOES: [&str; 2] = ["stays", "leaves"];

/// Kinds that cost something real when read wrongly: money, time, blood, or the player's place
/// in the world. A low confidence answer with one of these is asked again (ai::mod, votes).
pub const RISKY: [&str; 21] = [
    "attack", "flee", "steal", "buy", "sell", "give", "acquire", "manage", "hire", "send", "work", "rest", "train", "ability", "force", "jump", "climb", "swim", "pick",
    "craft", "move",
];

/// How many known places elsewhere the interpreter is shown (Scene::places).
pub const PLACES_MAX: usize = 30;

/// The longest walk between two spots in one town that is still a step, not a journey.
pub const STEP_KM: f64 = 2.0;

/// What a companion with the player can do when told to (an action's "by").
pub const ACTABLE: [&str; 19] = [
    "attack", "search", "treat", "sneak", "hide", "steal", "pick", "climb", "jump", "swim", "force", "persuade", "deceive", "intimidate", "track", "study", "craft", "take", "look",
];

/// Attempts that don't get easier by asking for the dice again.
const RETRIED: [&str; 7] = ["persuade", "deceive", "intimidate", "bargain", "pick", "force", "climb"];

/// The words in how something is done that say what's different about it.
fn telling_words(how: &str) -> std::collections::HashSet<String> {
    super::words::normalize(how).split_whitespace().filter(|w| w.chars().count() >= 4 && !["with", "again", "into", "that", "this", "them", "their", "using", "from", "then", "more", "harder", "once", "very", "trying"].contains(w)).map(String::from).collect()
}

/// The only kinds a turn made of nothing but dialogue can be: words are never a deed.
pub const SOCIAL: [&str; 5] = ["talk", "persuade", "deceive", "intimidate", "bargain"];

/// What spoken words can also be, with someone here who trades: asking for something and paying.
pub const DEALS: [&str; 4] = ["buy", "sell", "give", "hire"];

/// Words for making something, which turn a "use" into "craft".
const MAKING: [&str; 20] = [
    "carve", "whittle", "forge", "sew", "stitch", "brew", "knit", "weave", "craft", "fashion", "fletch", "smith", "tan", "cobble", "assemble", "cook",
    "bake", "mend", "repair", "build",
];

/// Whether the player only asks what something costs ("I ask the innkeeper what a loft bed costs
/// for the night") without taking it. Then nothing is bought: the seller names the engine's own
/// price instead, so the story and a later purchase agree on it. Only ever holds a purchase
/// back, never starts one. Playtest 3 bought the bed on the question and drained the purse.
pub fn price_only(text: &str) -> bool {
    let price = super::words::any(text, &["cost", "costs", "price", "prices", "how much", "charge", "charges", "rate", "rates", "fee", "fees"]);
    let asking = text.contains('?') || super::words::any(text, &["ask", "inquire", "enquire", "wonder", "how much", "find out", "check what"]);
    if !price || !asking {
        return false;
    }
    // Taking it, said outright: "I'll take a bed", "and buy one", "I pay him". Not when it's
    // part of the question ("whether I can take it", "what it would cost to rent").
    const COMMIT: [&str; 13] = ["take", "buy", "pay", "purchase", "order", "rent", "hire", "hand over", "count out", "accept", "agree", "settle", "i'll have"];
    const QUESTION: [&str; 9] = ["whether", "if", "could", "can", "would", "what", "how", "might", "should"];
    let t = super::words::normalize(text);
    !COMMIT.iter().any(|c| {
        super::words::positions(&t, c).into_iter().any(|at| {
            let before: Vec<&str> = t[..at].split_whitespace().rev().take(4).collect();
            !before.iter().any(|w| QUESTION.contains(w) || ["not", "never", "don't", "won't"].contains(w))
        })
    })
}

/// Whether words said to someone who sells could be an order, a sale or a hire. Leans toward
/// yes: a missed order is worse than a second's wait, so only talk with no sign of one is let go.
pub fn may_be_deal(said: &[String], scene: &Scene) -> bool {
    const SIGNS: &[&str] = &[
        "buy", "buying", "sell", "selling", "trade", "swap", "barter", "pay", "paying", "paid", "coin", "coins", "copper", "coppers", "silver", "silvers", "gold", "money", "price", "cost", "how much",
        "worth", "offer", "take", "taking", "want", "need", "i'd like", "we'd like", "would like", "give", "get", "grab", "bring", "fetch", "pour", "fill", "serve", "order", "another", "again", "same",
        "usual", "round", "rounds", "drink", "drinks", "ale", "beer", "wine", "food", "meal", "eat", "hungry", "thirsty", "room", "rooms", "bed", "bunk", "stay", "rent", "hire", "work", "job", "help",
        "guard", "escort", "join", "come with", "deal", "done", "agreed", "fair", "fine", "sure", "yes", "yeah", "aye", "okay", "please", "whatever", "something", "anything", "everything", "spare",
        "i'll have", "we'll have", "do you have", "have you got", "got any", "let me have", "have a", "have some", "keep", "change",
    ];
    const COUNTS: [&str; 13] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "dozen", "half", "pair"];
    let all = said.join(" ");
    if all.contains(|c: char| c.is_ascii_digit()) || super::words::any(&all, SIGNS) || super::words::any(&all, &COUNTS) {
        return true;
    }
    // "Stew and bread." A few words that ask nothing can be an order in full.
    if said.iter().any(|w| !w.contains('?') && w.split_whitespace().count() <= 6) {
        return true;
    }
    // Anything for sale here, or carried, by any word of its name.
    scene.things.iter().filter(|t| matches!(t.kind, Kind::Ware | Kind::Carried)).any(|t| {
        let name = super::words::normalize(&t.name);
        name.split_whitespace().filter(|w| w.chars().count() > 2 && !["the", "and", "for"].contains(w)).any(|w| super::words::mentions(&all, w))
    })
}

/// What a price question asks about: "how much for a private room" -> "private room", "what
/// does the loft bunk cost" -> "loft bunk", "the price of a cork float" -> "cork float".
pub fn price_subject(text: &str) -> Option<String> {
    let t = super::words::normalize(text).replace(['?', ',', '.'], " ");
    let w: Vec<&str> = t.split_whitespace().collect();
    const SKIP: [&str; 14] = ["is", "are", "for", "does", "do", "would", "will", "a", "an", "the", "your", "one", "of", "it's"];
    const STOP: [&str; 24] = [
        "cost", "costs", "be", "go", "run", "tonight", "here", "now", "please", "and", "or", "with", "from", "at", "in", "to", "for", "you", "i", "me", "is", "are", "this", "that",
    ];
    let take = |from: usize| -> Option<String> {
        let mut i = from;
        while i < w.len() && SKIP.contains(&w[i]) {
            i += 1;
        }
        let words: Vec<&str> = w[i..].iter().take_while(|x| !STOP.contains(x) && !x.contains('"')).take(5).copied().collect();
        (!words.is_empty()).then(|| words.join(" ").trim_matches(|c: char| !c.is_alphanumeric()).to_string()).filter(|s| s.len() >= 3)
    };
    for i in 0..w.len() {
        if w[i] == "much" && i > 0 && w[i - 1] == "how" && let Some(s) = take(i + 1) {
            return Some(s);
        }
        if (w[i] == "price" || w[i] == "cost" || w[i] == "rate") && w.get(i + 1) == Some(&"of") && let Some(s) = take(i + 2) {
            return Some(s);
        }
        if w[i] == "what" && let Some(end) = w[i + 1..].iter().position(|x| *x == "cost" || *x == "costs").map(|p| p + i + 1) {
            let mut j = i + 1;
            while j < end && SKIP.contains(&w[j]) {
                j += 1;
            }
            let words = &w[j..end];
            if !words.is_empty() && words.len() <= 5 && !words.iter().any(|x| STOP.contains(x)) {
                return Some(words.join(" "));
            }
        }
    }
    None
}

/// The word a thing is named by: the last word before any "of", "from", "at" and the like.
/// "A pint of house ale" is a pint, "eggs from the farm" are eggs, "cottage cheese" is cheese,
/// "the empty stall on the west side" is a stall.
fn head_word(name: &str) -> String {
    const SPLIT: &[&str] = &["of", "from", "at", "on", "in", "inside", "near", "by", "beside", "behind", "for", "with", "to", "off", "out", "outside", "under", "over", "past", "that", "which", "where"];
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-')).filter(|w| !w.is_empty()).collect();
    let end = words.iter().position(|w| SPLIT.contains(w)).unwrap_or(words.len());
    words[..end].last().map(|w| w.trim_end_matches("'s").trim_matches('\'').to_string()).unwrap_or_default()
}

/// Taking on a place of business or a home rather than buying goods: only when the place is
/// what's named ("a house", "the empty stall"), never when it only describes goods ("a pint of
/// house ale", "rope at the shop"). The interpreter's own "acquire" catches the rest. `how` is
/// read for renting and lodging, and for the thing itself when no name came with it.
pub fn property_deal(thing: &str, how: &str) -> bool {
    let all = format!("{thing} {how}");
    let head = head_word(if thing.trim().is_empty() { how } else { thing });
    let is = |list: &[&str]| list.iter().any(|w| head == *w || head == format!("{w}s"));
    let renting = super::words::any(&all, &["rent", "lease", "let", "renting", "leasing"]);
    let lodging = super::words::any(&all, &["night", "nights", "bed", "bunk", "room", "loft"]);
    let place = is(&["stall", "shop", "storefront", "house", "cottage", "warehouse", "workshop", "plot", "field", "farm", "shed"]);
    let pitch = is(&["pitch"]) && super::words::any(&all, &["market", "stall", "selling", "trade"]);
    let space = renting && is(&["space", "spot", "corner", "berth"]);
    (place || pitch || space) && !lodging
}

/* The scene the interpreter is shown */

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Here,
    Exit,
    Person,
    Item,
    Feature,
    Carried,
    /// Something a vendor here is selling.
    Ware,
    /// One of the player's abilities.
    Ability,
    /// A place the player character knows of elsewhere (not here, not one of the exits): a
    /// destination for "travel" by id, so a known place can't be mistaken for a new one.
    Place,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Here => "here",
            Kind::Exit => "exit",
            Kind::Person => "person",
            Kind::Item => "item",
            Kind::Feature => "feature",
            Kind::Carried => "carried",
            Kind::Ware => "ware",
            Kind::Ability => "ability",
            Kind::Place => "place",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Thing {
    /// The short id the interpreter sees. Unique across every kind of thing in the scene, so a
    /// place and a person can never be confused.
    pub local: i64,
    pub kind: Kind,
    /// The real id in its own table.
    pub id: i64,
    pub name: String,
    pub attitude: String,
    pub qty: i64,
    pub equipped: bool,
    /// Exits only: the way out is a real route (a road, a trail), not a doorway or passage.
    /// Walking it is a journey with hours and dangers, never a single step.
    pub far: bool,
    /// Who it belongs to, for wares: the vendor selling it.
    pub owner: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub player: Option<i64>,
    pub here: Option<(i64, String)>,
    pub things: Vec<Thing>,
    pub in_combat: bool,
    /// This turn is only dialogue (see speech::only_speech): it can only be talking, or, with
    /// someone here who trades, a deal (DEALS).
    pub speech_only: bool,
    /// Someone here sells things: the player's words can be a purchase.
    pub trades: bool,
    /// The player said something aloud this turn.
    pub spoke: bool,
    /// Who the player is talking to, worked out by Rust from the names they used (or the only
    /// person here). A local id.
    pub addressed: Option<i64>,
    /// People here traveling with the player (local ids), who can act when told to.
    pub party: Vec<i64>,
}

/// An action pinned to real ids instead of the scene's short ones, so it still means the same
/// thing in a later scene (a Director choice clicked after the tracker changed things).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Pinned {
    pub kind: String,
    pub target: Option<(String, i64)>,
    pub target_name: Option<String>,
    pub with: Option<(String, i64)>,
    pub how: String,
    pub edge: Vec<String>,
    #[serde(default)]
    pub by: Option<(String, i64)>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct PinnedIntent {
    pub actions: Vec<Pinned>,
    pub travel: Option<String>,
    pub method: String,
}

impl Scene {
    pub fn thing(&self, local: i64) -> Option<&Thing> {
        self.things.iter().find(|t| t.local == local)
    }

    fn local_of(&self, pin: &Option<(String, i64)>) -> Option<i64> {
        let (kind, id) = pin.as_ref()?;
        self.things.iter().find(|t| t.kind.as_str() == kind && t.id == *id).map(|t| t.local)
    }

    fn pin_of(&self, local: Option<i64>) -> Option<(String, i64)> {
        local.and_then(|l| self.thing(l)).map(|t| (t.kind.as_str().to_string(), t.id))
    }

    /// Pins an intent made against this scene to real ids.
    pub fn pin(&self, i: &Intent) -> PinnedIntent {
        PinnedIntent {
            actions: i
                .actions
                .iter()
                .map(|a| Pinned {
                    kind: a.kind.clone(),
                    target: self.pin_of(a.target),
                    target_name: a.target_name.clone(),
                    with: self.pin_of(a.with),
                    how: a.how.clone(),
                    edge: a.edge.clone(),
                    by: self.pin_of(a.by),
                })
                .collect(),
            travel: i.travel.as_ref().map(|t| t.to.and_then(|l| self.thing(l)).map(|x| x.name.clone()).unwrap_or_else(|| t.to_name.clone())),
            method: i.travel.as_ref().map(|t| t.method.clone()).unwrap_or_default(),
        }
    }

    /// Brings a pinned intent into this scene. Anything that's no longer here is dropped.
    pub fn unpin(&self, p: &PinnedIntent) -> Intent {
        Intent {
            actions: p
                .actions
                .iter()
                .map(|a| Action {
                    kind: a.kind.clone(),
                    target: self.local_of(&a.target),
                    target_name: if a.target.is_some() && self.local_of(&a.target).is_none() { None } else { a.target_name.clone() },
                    with: self.local_of(&a.with),
                    how: a.how.clone(),
                    edge: a.edge.clone(),
                    by: self.local_of(&a.by),
                })
                .collect(),
            travel: p.travel.as_ref().filter(|t| !t.trim().is_empty()).map(|t| Travel { to: None, to_name: t.clone(), method: p.method.clone(), place: None }),
            ..Default::default()
        }
    }

    /// Use the same recipient as the personal evidence ledger. A name in the
    /// middle of a report need not be the one being spoken to.
    pub fn find_addressee(&self, text: &str) -> Option<i64> {
        let people: Vec<_> = self.of(Kind::Person).map(|t| (t.local, t.name.clone())).collect();
        super::perceptions::listener(&people, text)
    }

    fn of(&self, kind: Kind) -> impl Iterator<Item = &Thing> {
        self.things.iter().filter(move |t| t.kind == kind)
    }

    /// The exit a name points at ("the alley" for Back Alley), if exactly one fits.
    pub fn find_exit(&self, name: &str) -> Option<i64> {
        let n = simplify(name);
        if n.len() < 3 {
            return None;
        }
        let hits: Vec<i64> = self
            .of(Kind::Exit)
            .filter(|t| {
                let e = simplify(&t.name);
                e == n || e.contains(&n) || (e.len() >= 4 && n.contains(&e))
            })
            .map(|t| t.local)
            .collect();
        if hits.len() == 1 { Some(hits[0]) } else { None }
    }

    /// What the interpreter gets in <state>, by local id.
    pub fn to_json(&self) -> String {
        let pairs = |k: Kind| -> Vec<Value> { self.of(k).map(|t| json!([t.local, t.name])).collect() };
        json!({
            "here": self.of(Kind::Here).next().map(|t| json!([t.local, t.name])).unwrap_or(Value::Null),
            "exits": pairs(Kind::Exit),
            "people": self.of(Kind::Person).map(|t| json!([t.local, t.name, t.attitude])).collect::<Vec<_>>(),
            "items_here": pairs(Kind::Item),
            "features": pairs(Kind::Feature),
            "carrying": self.of(Kind::Carried).map(|t| json!([t.local, t.name, t.qty, t.equipped])).collect::<Vec<_>>(),
            "for_sale": self.of(Kind::Ware).map(|t| json!([t.local, t.name, t.attitude])).collect::<Vec<_>>(),
            "abilities": pairs(Kind::Ability),
            // Where each known place is: its town, or itself for a town.
            "places": self.of(Kind::Place).map(|t| json!([t.local, t.name, t.attitude])).collect::<Vec<_>>(),
            "companions": self.party,
            "in_combat": self.in_combat,
        })
        .to_string()
    }

    /// The JSON schema for the interpreter's answer, built for this scene: "target" can only be
    /// one of its ids and "with" only something carried, so the grammar makes any other id
    /// impossible to write. A turn of only dialogue can only be a talking kind, with no journey.
    pub fn schema(&self) -> Value {
        json!({
            "type": "object",
            // Actions first: written after a trip, the model dropped the very actions the trip
            // was for (lab, 2026-11-14).
            // "goes" before everything: the one call that costs the most when it's wrong (a trip
            // nobody asked for) is made on its own, up front, as a single word. It's a word, not
            // a list, so it can't crowd out the actions the way "travel" did.
            "properties": {
                "goes": { "enum": if self.speech_only { vec!["stays"] } else { GOES.to_vec() } },
                "actions": { "type": "array", "maxItems": 4, "items": self.action_schema() },
                "travel": self.travel_schema(),
                "recall": { "type": "array", "maxItems": 4, "items": { "type": "string", "maxLength": 40 } },
                "mood": { "enum": growth::MOODS.iter().skip(1).copied().chain(["none"]).collect::<Vec<_>>() }
            },
            "required": ["goes", "actions", "travel", "recall", "mood"]
        })
    }

    fn ids(v: Vec<i64>) -> Value {
        if v.is_empty() { json!({ "type": "null" }) } else { json!({ "anyOf": [{ "type": "null" }, { "enum": v }] }) }
    }

    /// One action, with its ids limited to this scene. The Director's choices use it too. "by"
    /// only takes a companion here, and only on a kind a companion can do (ACTABLE): the kinds
    /// split into two shapes so the grammar enforces it and no prompt has to list them.
    pub fn action_schema(&self) -> Value {
        let spoken: Vec<&str> = SOCIAL.iter().chain(if self.trades { &DEALS[..] } else { &[] }).copied().collect();
        let kinds: &[&str] = if self.speech_only { &spoken } else { &KINDS[..] };
        let shape = |kinds: Vec<&str>, by: Value| {
            json!({
                "type": "object",
                "properties": {
                    "kind": { "enum": kinds },
                    "target": Self::ids(self.things.iter().filter(|t| !matches!(t.kind, Kind::Ability | Kind::Place)).map(|t| t.local).collect()),
                    "target_name": { "anyOf": [{ "type": "null" }, { "type": "string", "maxLength": 60 }] },
                    "with": Self::ids(self.things.iter().filter(|t| matches!(t.kind, Kind::Carried | Kind::Ability)).map(|t| t.local).collect()),
                    "how": { "type": "string", "maxLength": 80 },
                    "edge": { "type": "array", "maxItems": 4, "items": { "enum": EDGES } },
                    "by": by
                },
                "required": ["kind", "target", "target_name", "with", "how", "edge", "by"]
            })
        };
        if self.speech_only || self.party.is_empty() {
            return shape(kinds.to_vec(), json!({ "type": "null" }));
        }
        let (able, rest): (Vec<&str>, Vec<&str>) = kinds.iter().copied().partition(|k| ACTABLE.contains(k));
        json!({ "anyOf": [shape(able, Self::ids(self.party.clone())), shape(rest, json!({ "type": "null" }))] })
    }

    pub fn travel_schema(&self) -> Value {
        if self.speech_only {
            return json!({ "type": "null" });
        }
        // A place the player knows is picked by id, so the grammar can't write a known place as
        // a new one under another name (playtest 4 walked two hours to an "inn" that was down
        // the quay). Only somewhere they've never heard of is a name.
        // Two shapes, so it's one or the other: an id and no name, or a name and no id (the lab
        // showed the model writing both when both were allowed).
        let known: Vec<i64> = self.things.iter().filter(|t| matches!(t.kind, Kind::Exit | Kind::Place)).map(|t| t.local).collect();
        let shape = |to: Value, to_name: Value| {
            json!({
                "type": "object",
                "properties": { "to": to, "to_name": to_name, "method": { "enum": METHODS } },
                "required": ["to", "to_name", "method"]
            })
        };
        let by_name = shape(json!({ "type": "null" }), json!({ "type": "string", "minLength": 1, "maxLength": 60 }));
        if known.is_empty() {
            return json!({ "anyOf": [{ "type": "null" }, by_name] });
        }
        json!({ "anyOf": [{ "type": "null" }, shape(json!({ "enum": known }), json!({ "type": "null" })), by_name] })
    }
}

/// On a turn that goes somewhere, whether an action happens before leaving: it's aimed at
/// something here by id. Everything else ("buy a pie at the coach yard", "ask at the counting
/// house") happens where they're going.
pub fn stays_here(a: &Action) -> bool {
    a.target.is_some() || a.by.is_some()
}

/// Names for a part of the place the player is already in. A trip to one is moving about
/// inside (the lab, 2026-11-29: "pay for a bed upstairs and sleep" set out on a walk to a
/// place called "upstairs").
const WITHIN: [&str; 16] = [
    "upstairs", "downstairs", "up the stairs", "down the stairs", "inside", "indoors", "in", "out back", "the back", "back room", "the back room", "my room", "our room",
    "the room upstairs", "a room upstairs", "bed",
];

fn within(name: &str) -> bool {
    let n = simplify(name);
    WITHIN.iter().any(|w| simplify(w) == n) || stationary(name)
}

pub(crate) fn stationary(name: &str) -> bool {
    let n = super::words::normalize(name);
    ["stay put", "stay here", "stays put", "remain here", "remain in place", "no travel", "lean in", "nowhere", "same location"]
        .iter().any(|s| n.trim() == *s || n.trim().strip_prefix(s).is_some_and(|tail| tail.starts_with(' ')))
}

/* The interpreter's answer */

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Action {
    pub kind: String,
    #[serde(default)]
    pub target: Option<i64>,
    #[serde(default)]
    pub target_name: Option<String>,
    #[serde(default)]
    pub with: Option<i64>,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub edge: Vec<String>,
    /// A companion here doing it instead of the player (a local id from "companions").
    #[serde(default)]
    pub by: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Travel {
    #[serde(default)]
    pub to: Option<i64>,
    /// Null when "to" names the place (the grammar allows either).
    #[serde(default, deserialize_with = "null_as_empty")]
    pub to_name: String,
    #[serde(default)]
    pub method: String,
    /// The real location id, when "to" picked a known place: the journey goes there, not to
    /// whichever place happens to share its name.
    #[serde(skip)]
    pub place: Option<i64>,
}

/// A string field the model may write as null.
fn null_as_empty<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Intent {
    /// "stays" or "leaves" (GOES), the interpreter's first word. Empty when no interpreter read
    /// the turn (a Director choice, Rust's own intents): then nothing is held back by it.
    #[serde(default)]
    pub goes: String,
    #[serde(default)]
    pub actions: Vec<Action>,
    /// What the player said aloud, filled in by Rust from their dialogue (no AI reads it).
    #[serde(default)]
    pub say: String,
    /// The player's whole message, filled in by Rust: the interpreter's "how" is a few words, and
    /// can leave out how many of something they meant.
    #[serde(skip)]
    pub words: String,
    #[serde(default)]
    pub travel: Option<Travel>,
    #[serde(default)]
    pub ooc: bool,
    #[serde(default)]
    pub recall: Vec<String>,
    /// How the player character feels, only as the player showed it ("none" when they didn't).
    #[serde(default)]
    pub mood: String,
}

impl Intent {
    /// A suggestion pins IDs, but only the choice text was agreed to.
    pub(crate) fn check_choice(&mut self, scene: &Scene, text: &str) {
        let deed = super::speech::without(text);
        let travel = super::words::affirms(&deed, &["go", "head", "leave", "travel", "drive", "ride", "return", "step through",
            "enter", "get to", "cross", "move to", "walk", "run", "follow", "visit", "climb", "sail", "fly", "depart", "take the road"]);
        if !travel {
            self.travel = None;
            self.actions.retain(|a| a.kind != "move");
        }
        // Searching turns up what's hidden for good: a choice about something else entirely
        // once carried a search nobody could read in it, and found what the story was keeping back.
        if !super::words::affirms(&deed, &["search", "look for", "look around", "look over", "look through", "look under", "look behind", "look inside", "look in", "check", "examin*",
            "inspect", "investigat*", "rummag*", "comb", "scour", "hunt", "feel around", "feel for", "feel along", "dig", "find", "sweep", "scan", "explor*", "probe", "probing", "pat down", "frisk", "sift",
            "go through", "poke around", "seek"]) {
            self.actions.retain(|a| a.kind != "search");
        }
        for a in self.actions.iter_mut().filter(|a| a.kind == "talk") {
            if let Some(target) = a.target.and_then(|i| scene.thing(i))
                && !super::words::any(text, &[&target.name]) {
                a.target = scene.addressed;
                a.target_name = None;
            }
        }
    }

    #[cfg(test)]
    pub fn parse(text: &str) -> std::result::Result<Intent, String> {
        serde_json::from_str(text.trim()).map_err(|e| format!("the interpreter's answer wasn't valid: {e}"))
    }

    /// A turn that only asks what something costs (`price_only`): a buy becomes asking the
    /// price, and renting, buying property or hiring on the question is dropped.
    pub fn hold_price_questions(&mut self, text: &str) {
        // Buying a stall, a shop or a house (or renting one) is taking on a holding, not
        // buying goods: playtest 4 "bought" the empty stall from a fishwife for 9 coppers and
        // got nothing at all.
        for a in &mut self.actions {
            if a.kind == "buy" && property_deal(a.target_name.as_deref().unwrap_or_default(), &a.how) {
                a.kind = "acquire".into();
            }
        }
        if !price_only(text) {
            return;
        }
        // Asked as talk to someone ("what does the loft bunk cost?"): the question is also
        // the price of the thing, from them, so the story and the purse agree on the number.
        if !self.actions.iter().any(|a| matches!(a.kind.as_str(), "buy" | "price")) && let (Some(thing), Some(to)) = (price_subject(text).filter(|t| !property_deal(t, "")), self.actions.iter().find(|a| a.kind == "talk").map(|a| a.target)) {
            self.actions.push(Action { kind: "price".into(), target: to, target_name: Some(thing), ..Default::default() });
        }
        for a in &mut self.actions {
            if a.kind == "buy" {
                a.kind = "price".into();
            }
        }
        self.actions.retain(|a| !matches!(a.kind.as_str(), "acquire" | "hire"));
    }

    /// Cleans up the interpreter's small habits before anything is resolved:
    /// - a name next to an id is dropped (the id wins);
    /// - "with" must be something carried;
    /// - "move" with no exit ("slip behind the bar", "walk over to Oda") is getting around inside
    ///   this place, not leaving it, so it becomes "approach", which needs no roll;
    /// - a journey to somewhere that's only through a doorway is just a move, but a move (or a
    ///   journey) aimed at a real road out stays a journey: roads have hours and dangers, and
    ///   walking one is never a single step;
    /// - a turn of only dialogue is only talking, whatever the words say they'll do, except a
    ///   deal (buying, selling, paying, hiring) with someone here who trades.
    pub fn normalize(&mut self, scene: &Scene) {
        if scene.speech_only {
            self.travel = None;
        }
        // A road the player set out on by moving at its exit, kept as a journey instead.
        let mut road: Option<(String, String)> = None;
        for a in &mut self.actions {
            a.kind = a.kind.trim().to_lowercase();
            if !KINDS.contains(&a.kind.as_str()) && a.kind != "price" {
                a.kind = "other".into();
            }
            if scene.speech_only {
                let deal = scene.trades && DEALS.contains(&a.kind.as_str());
                if !SOCIAL.contains(&a.kind.as_str()) && !deal {
                    a.kind = "talk".into();
                    a.with = None;
                }
                // Words are said to people, not to doors; a purchase may name what's on sale.
                let aimed = a.target.and_then(|t| scene.thing(t)).map(|t| t.kind);
                if aimed != Some(Kind::Person) && !(deal && aimed == Some(Kind::Ware)) {
                    a.target = None;
                }
            }
            if a.target.is_some_and(|t| scene.thing(t).is_none()) {
                a.target = None;
            }
            // Buying from someone keeps the name of what's bought: the seller is the id, the thing
            // is the name.
            let seller = a.target.and_then(|t| scene.thing(t)).filter(|t| a.kind == "buy" && t.kind == Kind::Person);
            let from_seller = seller.is_some_and(|s| a.target_name.as_deref().is_some_and(|n| simplify(n) != simplify(&s.name)));
            if (a.target.is_some() && !from_seller) || a.target_name.as_deref().is_some_and(|n| n.trim().is_empty()) {
                a.target_name = None;
            }
            if a.with.is_some_and(|w| !matches!(scene.thing(w).map(|t| t.kind), Some(Kind::Carried | Kind::Ability))) {
                a.with = None;
            }
            // Coins are paid, not wielded: the interpreter reaches for them when the thing it
            // means isn't carried yet.
            if a.with.and_then(|w| scene.thing(w)).is_some_and(|t| super::delta::is_money(&t.name)) && !matches!(a.kind.as_str(), "give" | "buy" | "bargain" | "hire") {
                a.with = None;
            }
            a.edge.retain(|e| EDGES.contains(&e.as_str()));
            if a.by.is_some_and(|b| !scene.party.contains(&b)) || !ACTABLE.contains(&a.kind.as_str()) {
                a.by = None;
            }
            // Using something to carve, sew or brew is making a thing: playtest 3's "carve a set
            // of mooring toggles" came back as two uses, resolved nothing, took no time and used
            // up no wood.
            if a.kind == "use" && super::words::any(&format!("{} {}", a.how, a.target_name.clone().unwrap_or_default()), &MAKING) {
                a.kind = "craft".into();
            }
            if a.kind == "move" {
                let exit = match a.target.and_then(|t| scene.thing(t)) {
                    Some(t) if t.kind == Kind::Exit => Some(t.local),
                    Some(_) => None,
                    None => a.target_name.as_deref().and_then(|n| scene.find_exit(n)),
                }
                .and_then(|l| scene.thing(l));
                match exit {
                    Some(t) if t.kind == Kind::Exit && !t.far => {
                        a.target = Some(t.local);
                        a.target_name = None;
                    }
                    Some(t) if t.kind == Kind::Exit => {
                        let how = a.how.trim().to_lowercase();
                        let method = if METHODS.contains(&how.as_str()) { how } else { String::new() };
                        road = Some((t.name.clone(), method));
                        a.kind = "approach".into();
                        a.target = None;
                        a.target_name = None;
                        a.how.clear();
                    }
                    _ => a.kind = "approach".into(),
                }
            }
        }
        if let Some(t) = self.travel.take().filter(|t| {
            t.to.is_some() || (!stationary(&t.to_name) &&
                !scene.here.as_ref().is_some_and(|(_, name)| simplify(name) == simplify(&t.to_name)))
        }) {
            let chosen = t.to.and_then(|l| scene.thing(l));
            // A known place picked by id is that place, by its own name: it's never an exit (the
            // scene lists those apart), so no exit is looked for by its name.
            let (t, exit) = match chosen {
                Some(x) if x.kind == Kind::Place => (Travel { to: None, to_name: x.name.clone(), method: t.method, place: Some(x.id) }, None),
                Some(x) if x.kind == Kind::Exit => (t, Some(x)),
                _ => {
                    let exit = scene.find_exit(&t.to_name).and_then(|l| scene.thing(l)).filter(|x| x.kind == Kind::Exit);
                    (Travel { to: None, place: None, ..t }, exit)
                }
            };
            match exit {
                // A doorway is just a step (once, even when the actions already take it); a real
                // road stays a journey, named as the exit calls it.
                Some(x) if !x.far => {
                    if !self.actions.iter().any(|a| a.kind == "move" && a.target == Some(x.local)) {
                        // What's aimed at something here happens here; the rest happens there.
                        let at = self.actions.iter().position(|a| !stays_here(a)).unwrap_or(self.actions.len());
                        self.actions.insert(at, Action { kind: "move".into(), target: Some(x.local), ..Default::default() });
                    }
                }
                Some(x) => {
                    let mut t = t;
                    t.to = None;
                    t.to_name = x.name.clone();
                    t.place = Some(x.id);
                    self.travel = Some(t);
                }
                // "Upstairs", "my room": a part of where they are, not a trip.
                None if within(&t.to_name) => {}
                None if !t.to_name.trim().is_empty() => self.travel = Some(Travel { to: None, ..t }),
                None => {}
            }
        }
        if let Some((name, method)) = road && self.travel.is_none() {
            self.travel = Some(Travel { to: None, to_name: name, method, place: None });
        }
        // The smaller reading: a turn the interpreter itself read as staying sets out on no
        // journey, whatever else it wrote. A wrong small reading costs a turn; a wrong big one
        // costs hours of road and whatever waits on it. A step through a doorway stays, since
        // it's a step and costs nothing to take back.
        if self.goes == "stays" {
            self.travel = None;
        }
        // Words said aloud are always someone talking, aimed at whoever Rust found they're for.
        if scene.spoke && !self.actions.iter().any(|a| SOCIAL.contains(&a.kind.as_str())) {
            self.actions.insert(0, Action { kind: "talk".into(), target: scene.addressed, ..Default::default() });
        }
        // Talk aimed at no one is for whoever Rust found they're talking to, but only while
        // they're still here: after a step out, or on a journey, it's for whoever is there.
        let leaving = self.actions.iter().position(|a| a.kind == "move").unwrap_or(self.actions.len());
        let journey = self.travel.is_some();
        for (n, a) in self.actions.iter_mut().enumerate() {
            if SOCIAL.contains(&a.kind.as_str()) && a.target.is_none() && a.target_name.is_none() && n < leaving && !journey {
                a.target = scene.addressed;
            }
        }
        // One thing made per turn: making takes hours.
        let mut crafting = false;
        self.actions.retain(|a| {
            if a.kind != "craft" {
                return true;
            }
            !std::mem::replace(&mut crafting, true)
        });
        // One order is one purchase: the same thing bought twice in a turn, or a second buy that
        // names no thing (only the seller, or nothing: the price asked), is the one purchase.
        let names_thing = |a: &Action| a.target_name.is_some() || a.target.and_then(|t| scene.thing(t)).is_some_and(|t| t.kind != Kind::Person);
        let any_named = self.actions.iter().any(|a| a.kind == "buy" && names_thing(a));
        let mut bought: Vec<String> = Vec::new();
        self.actions.retain(|a| {
            if a.kind != "buy" {
                return true;
            }
            if any_named && !names_thing(a) {
                return false;
            }
            let key = match (&a.target_name, a.target) {
                (Some(n), _) => simplify(n),
                (None, Some(t)) => format!("#{t}"),
                (None, None) => String::new(),
            };
            if bought.contains(&key) {
                return false;
            }
            bought.push(key);
            true
        });
        self.actions.truncate(5);
    }
}

/* Resolution */

#[derive(Clone, Debug, Default, Serialize)]
pub struct Resolution {
    /// One plain fact per line, in order.
    pub lines: Vec<String>,
    /// How the player character is afterwards, when they're not unhurt.
    pub condition: Option<String>,
    pub player_died: bool,
}

impl Resolution {
    /// The part of the GM note this turn's resolution contributes.
    pub fn note(&self, player_name: &str) -> String {
        let mut out = String::new();
        if !self.lines.is_empty() {
            out += &format!("<outcome>\n{}\n</outcome>", self.lines.join("\n"));
        }
        if let Some(c) = &self.condition {
            if !out.is_empty() {
                out.push('\n');
            }
            out += &format!("<condition>{player_name}: {c}</condition>");
        }
        out
    }
}

/// What the resolver needs to know about someone.
#[derive(Clone, Debug)]
pub(crate) struct Body {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) tier: i32,
    pub(crate) health: i32,
    pub(crate) count: i32,
    pub(crate) perception: i32,
    pub(crate) wits: i32,
    pub(crate) hostile: bool,
    pub(crate) aware: bool,
    pub(crate) stamina: i32,
}

impl Body {
    pub(crate) fn sharp(&self) -> f64 {
        self.perception.max(self.tier * 3) as f64
    }
    pub(crate) fn shrewd(&self) -> f64 {
        self.wits.max(self.tier * 3) as f64
    }
}

/// Words for how a check went, per kind: what they try, then success, partial, failure.
fn words(kind: &str) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    Some(match kind {
        "sneak" => ("tries to move unseen", "nobody notices", "it works, but someone senses something is off without knowing what", "someone notices"),
        "hide" => ("tries to hide", "stays hidden", "stays hidden, but someone starts looking around", "is spotted"),
        "steal" => ("tries to steal {from}", "nobody notices", "gets away with it, but someone senses something is off", "is caught in the act"),
        "pick" => ("tries to pick {t}", "it gives", "it gives, but slowly and with noise", "it won't give"),
        "persuade" => ("tries to persuade {t}", "{T} is convinced", "{T} agrees, but wants something in return", "{T} isn't convinced"),
        "deceive" => ("tries to deceive {t}", "{T} believes it", "{T} goes along with it, but stays suspicious", "{T} doesn't believe it"),
        "intimidate" => ("tries to intimidate {t}", "{T} gives in", "{T} gives in, but will hold a grudge", "{T} isn't cowed"),
        "bargain" => ("haggles with {t}", "{T} agrees to better terms", "{T} gives a little ground and nothing more", "{T} won't budge"),
        "climb" => ("tries to climb{ t}", "makes it", "makes it, but slowly and scraped up", "can't make it"),
        "jump" => ("tries to jump{ t}", "makes it", "makes it, but lands badly", "falls short"),
        "swim" => ("tries to swim{ t}", "makes it", "makes it, exhausted", "can't make headway"),
        "force" => ("tries to force{ t}", "it gives way", "it gives way, loudly", "it holds"),
        "track" => ("tries to follow the trail {of}", "picks up the trail", "finds a faint trail that's hard to follow", "loses the trail"),
        "flee" => ("tries to get away", "gets away", "gets away, but not cleanly", "can't get away"),
        _ => return None,
    })
}

pub(crate) fn verdict(d: Degree, ok: &str, partial: &str, bad: &str) -> String {
    match d {
        Degree::CriticalSuccess => format!("critical success, {ok}, and it goes better than hoped"),
        Degree::Success => format!("success, {ok}"),
        Degree::Partial => format!("partial success, {partial}"),
        Degree::Failure => format!("failure, {bad}"),
        Degree::CriticalFailure => format!("critical failure, {bad}, and it goes badly wrong"),
    }
}

/// Fills {t} (the target, or "it"), {T} (capitalized for sentence starts), and the optional
/// forms "{ t}", {from} and {of}, which vanish when there's no target.
fn fill(s: &str, target: Option<&str>) -> String {
    let t = target.unwrap_or("it");
    let cap = {
        let mut c = t.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    };
    s.replace("{the}", &the(t))
        .replace("{ t}", &target.map(|t| format!(" {t}")).unwrap_or_default())
        .replace("{from}", &target.map(|t| format!("from {t}")).unwrap_or_default())
        .replace("{of}", &target.map(|t| format!("of {t}")).unwrap_or_default())
        .replace("{T}", &cap)
        .replace("{t}", t)
        .trim_end()
        .to_string()
}

/// "the tallow candle" for "tallow candle"; names and phrases that already have one stay as they are.
pub(crate) fn the(name: &str) -> String {
    let lower = name.to_lowercase();
    let has = ["the ", "a ", "an ", "his ", "her ", "their ", "my ", "some "].iter().any(|a| lower.starts_with(a));
    if has || name.chars().next().is_some_and(char::is_uppercase) { name.to_string() } else { format!("the {name}") }
}

/// The word for how someone is after taking a hit. A hit that barely mattered still shows.
pub(crate) fn after_hit(health: i32) -> &'static str {
    match condition(health, true) {
        "unhurt" => "only grazed",
        c => c,
    }
}

/// What a blow did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Harm {
    None,
    Hurt,
    /// Beaten senseless and out of the fight, but alive (fists, a brawl).
    Out,
    Dead,
}

/// Words of a name that can say whose side someone is on ("Kiln" in "Kiln's men"): four letters
/// or more, never a word for a place or a place of work, so a Dock Master doesn't take up a Dock
/// Thug's fight for sharing "dock", nor the Mill Keeper the Mill Bandits'.
fn side_words(name: &str) -> Vec<String> {
    // On top of the kinds of place `place_words` already knows (dock, mill, harbor, market...).
    const PLACES: [&str; 12] = ["town", "city", "village", "port", "district", "quarter", "fort", "castle", "ward", "camp", "farm", "forge"];
    let (_, kinds) = build::place_words(name);
    name.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 4 && !PLACES.contains(w) && !kinds.contains(w.trim_end_matches('s')))
        .map(String::from)
        .collect()
}

/// How someone's feelings toward the player change how hard they are to talk around.
pub(crate) fn attitude_shift(attitude: &str) -> f64 {
    let a = attitude.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|x| a.contains(x));
    if has(&["hostile", "furious", "hate", "angry", "enraged"]) {
        3.0
    } else if has(&["suspicious", "wary", "distrust", "cold", "annoyed"]) {
        1.0
    } else if has(&["friendly", "warm", "fond", "grateful", "loyal", "trust", "love"]) {
        -2.0
    } else {
        0.0
    }
}

impl World {
    /// Makes sure the story has a player character standing somewhere, so the interpreter and
    /// tracker have a scene. Story setup, so call it with no turn set (it's never undone).
    pub fn ensure_player(&self, name: &str, place: &str) -> Result<i64> {
        let player = match self.player()? {
            Some(p) => p,
            None => self.add_entity("player", name, None, 2)?,
        };
        if self.entity_location(player)?.is_none() {
            let loc = self.add_location(None, "region", place, 0, "story")?;
            self.move_entity(player, loc)?;
            self.learn("location", loc, "known")?;
        }
        Ok(player)
    }

    pub(crate) fn body(&self, id: i64) -> Result<Body> {
        self.db
            .query_row(
                "SELECT id, name, kind, tier, health, count, perception, wits, hostile, aware, stamina FROM entities WHERE id = ?1",
                params![id],
                |r| {
                    Ok(Body {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        kind: r.get(2)?,
                        tier: r.get(3)?,
                        health: r.get(4)?,
                        count: r.get(5)?,
                        perception: r.get(6)?,
                        wits: r.get(7)?,
                        hostile: r.get(8)?,
                        aware: r.get(9)?,
                        stamina: r.get(10)?,
                    })
                },
            )
            .map_err(err)
    }

    /// When a fight breaks out here, who joins it against the player: anyone already set against
    /// them, and anyone who stands with someone fighting the player (same faction, or named as
    /// theirs, like "Kiln's men" beside Darya Kiln). Companions never turn. Returns a line per side
    /// that joins.
    fn rally(&self, location: i64, player: i64, struck: Option<i64>) -> Result<Vec<String>> {
        let party: Vec<i64> = self.party_with()?.iter().map(|m| m.id).collect();
        let here: Vec<Body> = self.others_here(location, player)?.into_iter().filter(|b| b.health > 0 && !party.contains(&b.id)).collect();
        let faction = |id: i64| self.db.query_row("SELECT faction_id FROM entities WHERE id = ?1", params![id], |r| r.get::<_, Option<i64>>(0)).map_err(err);
        // Whoever is fighting the player, and whoever the player struck this turn, even if that
        // blow killed them.
        let mut fighting: Vec<Body> = here.iter().filter(|b| b.hostile && b.aware).cloned().collect();
        if let Some(b) = struck.filter(|id| !fighting.iter().any(|f| f.id == *id) && !party.contains(id)) {
            fighting.push(self.body(b)?);
        }
        if fighting.is_empty() {
            return Ok(Vec::new());
        }
        let mut sides: Vec<Option<i64>> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for b in &fighting {
            sides.push(faction(b.id)?);
            names.extend(side_words(&b.name));
        }
        let mut lines = Vec::new();
        for b in here.iter().filter(|b| !(b.hostile && b.aware)) {
            let theirs = || -> Result<bool> {
                let f = faction(b.id)?;
                if f.is_some() && sides.contains(&f) {
                    return Ok(true);
                }
                Ok(side_words(&b.name).iter().any(|w| names.iter().any(|n| n == w || w.strip_suffix('s') == Some(n.as_str()))))
            };
            if b.hostile || theirs()? {
                self.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                lines.push(format!("{} {} the fight.", b.name, if b.count > 1 || b.kind == "group" { "join" } else { "joins" }));
            }
        }
        Ok(lines)
    }

    /// Everyone alive here besides the player, noticed by the player or not.
    pub(crate) fn others_here(&self, location: i64, player: i64) -> Result<Vec<Body>> {
        let ids: Vec<i64> = {
            let mut stmt = self.db.prepare("SELECT id FROM entities WHERE location_id = ?1 AND alive = 1 AND id != ?2").map_err(err)?;
            let rows = stmt.query_map(params![location, player], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        ids.into_iter().map(|id| self.body(id)).collect()
    }

    pub(crate) fn gear(&self, id: i64) -> Result<i32> {
        self.db
            .query_row(
                "SELECT COALESCE(SUM(COALESCE(t.tier, i.tier)), 0) FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND i.equipped = 1",
                params![id],
                |r| r.get(0),
            )
            .map_err(err)
    }

    pub(crate) fn fighter(&self, b: &Body, advantage: i32) -> Result<Fighter> {
        // Worn out fights like wounded.
        let worn = (40 - b.stamina).max(0) / 2;
        // Poison, drink, a broken arm, a ward: they all tell in a fight.
        let affected = (self.effect_bonus(b.id)? * 3.0).round() as i32;
        Ok(Fighter { tier: b.tier, gear: self.gear(b.id)?, wounds: 100 - b.health.clamp(0, 100) + worn, count: b.count.max(1), advantage: advantage + affected })
    }

    /// Who here might take an offer of work or company when the player names nobody: people,
    /// not beasts or enemies, not already with them, those the offer's words describe first
    /// ("a young deckhand"), then those not busy running a stall or a shop.
    pub(crate) fn pick_hand(&self, others: &[Body], words: &str) -> Result<Option<Body>> {
        let party: Vec<i64> = self.party_with()?.iter().map(|m| m.id).collect();
        let cues: Vec<String> = words.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 4).map(String::from).collect();
        let mut best: Option<(i32, Body)> = None;
        for b in others.iter().filter(|b| b.kind == "npc" && !b.hostile && b.health > 20 && !party.contains(&b.id)) {
            let about: String = self.db.query_row("SELECT name || ' ' || detail FROM entities WHERE id = ?1", params![b.id], |r| r.get(0)).map_err(err)?;
            let fits = cues.iter().filter(|c| super::words::mentions(&about, c)).count() as i32;
            let busy = i32::from(self.trades(b.id)?.is_some());
            let score = fits * 2 - busy;
            if best.as_ref().is_none_or(|(s, _)| score > *s) {
                best = Some((score, b.clone()));
            }
        }
        Ok(best.map(|b| b.1))
    }

    /// Takes harm. Groups lose members, individuals lose health. A blow that isn't lethal (fists,
    /// a brawl) can beat someone senseless but never kills: they drop out of the fight instead.
    pub(crate) fn harm(&self, b: &Body, amount: i32, lethal: bool) -> Result<Harm> {
        if amount <= 0 {
            return Ok(Harm::None);
        }
        // Fresh wounds need tending again.
        self.db.execute("UPDATE entities SET tended = 0 WHERE id = ?1", params![b.id]).map_err(err)?;
        if b.kind == "group" && b.count > 1 {
            let lost = ((amount as f64 / 50.0).round() as i32).max(if amount >= 20 { 1 } else { 0 });
            let left = (b.count - lost).max(0);
            if left > 0 {
                self.db.execute("UPDATE entities SET count = ?2 WHERE id = ?1", params![b.id, left]).map_err(err)?;
                return Ok(Harm::Hurt);
            }
            self.db.execute("UPDATE entities SET count = 1, health = 0, alive = 0 WHERE id = ?1", params![b.id]).map_err(err)?;
            self.drop_belongings(b.id)?;
            return Ok(Harm::Dead);
        }
        if !lethal && b.health - amount <= 5 {
            self.db.execute("UPDATE entities SET health = 5, hostile = 0, aware = 0 WHERE id = ?1", params![b.id]).map_err(err)?;
            return Ok(Harm::Out);
        }
        let health = (b.health - amount).max(0);
        self.db.execute("UPDATE entities SET health = ?2, alive = ?3 WHERE id = ?1", params![b.id, health, health > 0]).map_err(err)?;
        if health == 0 {
            self.drop_belongings(b.id)?;
        }
        Ok(if health == 0 { Harm::Dead } else { Harm::Hurt })
    }

    /// The dead don't carry anything: what they had, coins included, is lying where they fell
    /// for whoever comes along.
    pub(crate) fn drop_belongings(&self, id: i64) -> Result<()> {
        let Some(at) = self.entity_location(id)? else { return Ok(()) };
        let now = self.now()?;
        self.db
            .execute("UPDATE items SET owner_id = NULL, location_id = ?2, equipped = 0, for_sale = 0, dropped_at = ?3 WHERE owner_id = ?1", params![id, at, now])
            .map_err(err)?;
        // The same account `purse` would give, without opening one for someone who never had it.
        let has_purse: Option<i64> =
            self.db.query_row("SELECT id FROM accounts WHERE owner_kind = 'entity' AND owner_id = ?1 ORDER BY id LIMIT 1", params![id], |r| r.get(0)).optional().map_err(err)?;
        if let Some(acct) = has_purse {
            let held = self.balance(acct)?;
            // A seller's money is mostly the shop's till, not in their pockets: playtest 4's
            // scavenger, who'd been given an inn's till, dropped 861 coppers.
            let seller: bool = self.db.query_row("SELECT COUNT(*) > 0 FROM vendors WHERE entity_id = ?1", params![id], |r| r.get(0)).map_err(err)?;
            let coins = if seller { held.min(60 + held / 10) } else { held };
            if held > coins {
                self.transfer(acct, super::economy::WORLD_ACCOUNT, held - coins, "the till, left where it was kept")?;
            }
            if coins > 0 {
                let name: String = self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                self.transfer(acct, super::economy::WORLD_ACCOUNT, coins, "left on the body")?;
                self.db
                    .execute("INSERT INTO items (name, location_id, category, value, quantity, dropped_at) VALUES (?1, ?2, 'coins', ?3, 1, ?4)", params![format!("{name}'s coins"), at, coins, now])
                    .map_err(err)?;
            }
        }
        // Someone who falls in front of the player drops it in plain sight.
        let player_here = match self.player()? {
            Some(p) => self.entity_location(p)? == Some(at),
            None => false,
        };
        // Where someone fell is remembered: coming back there brings it up (observe_turn).
        let fallen: Option<String> = self.db.query_row("SELECT name FROM entities WHERE id = ?1 AND kind <> 'player'", params![id], |r| r.get(0)).optional().map_err(err)?;
        if let Some(name) = fallen {
            self.episode(id, "death", "here", &format!("{name} died here"), player_here, None)?;
        }
        if player_here {
            let dropped: Vec<i64> = {
                let mut stmt = self.db.prepare("SELECT id FROM items WHERE location_id = ?1 AND owner_id IS NULL AND dropped_at = ?2").map_err(err)?;
                let rows = stmt.query_map(params![at, now], |r| r.get(0)).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for i in dropped {
                self.learn("item", i, "noticed")?;
            }
        }
        Ok(())
    }

    /// Whether a foe breaks before striking: only once badly hurt, more likely the more the
    /// player outclasses them and the closer to death they are. People who can't outrun the
    /// player (the player is at least as strong) often surrender instead of running; beasts and
    /// groups run. A foe with nowhere to run surrenders. Rolled once per turn per foe, so a
    /// reroll of the prose keeps it.
    fn morale(&self, referee: &mut Referee, foe: &Body, player: &Body, here: i64) -> Result<Option<String>> {
        // When they'd break is their own: a plan can make them stubborn to the end.
        if foe.health > self.breaking_point(foe.id)? {
            return Ok(None);
        }
        let p = (0.3 + 0.1 * (player.tier - foe.tier).clamp(-3, 4) as f64 + if foe.health < 20 { 0.2 } else { 0.0 }).clamp(0.05, 0.9);
        if !self.happens_once(referee, &format!("morale:{}", foe.id), p)? {
            return Ok(None);
        }
        let away: Option<(i64, String)> = self
            .db
            .query_row(
                "SELECT l.id, l.name FROM routes r JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END WHERE (r.a = ?1 OR r.b = ?1) AND r.blocked = 0 ORDER BY r.id LIMIT 1",
                params![here],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
        let surrender = foe.kind == "npc" && player.tier >= foe.tier && self.happens_once(referee, &format!("surrender:{}", foe.id), 0.6)?;
        match (surrender, away) {
            (false, Some((to, name))) => {
                self.move_entity(foe.id, to)?;
                Ok(Some(format!("{} breaks and flees toward {name}.", foe.name)))
            }
            _ => {
                self.db.execute("UPDATE entities SET hostile = 0 WHERE id = ?1", params![foe.id]).map_err(err)?;
                self.db.execute("UPDATE npc_minds SET attitude = 'afraid' WHERE entity_id = ?1", params![foe.id]).map_err(err)?;
                Ok(Some(format!("{} gives up the fight and begs for mercy.", foe.name)))
            }
        }
    }

    /// The skills that bear on a kind of action, the main one first.
    pub(crate) fn skills_for(kind: &str) -> &'static [&'static str] {
        match kind {
            "sneak" | "hide" => &["stealth"],
            "steal" => &["sleight of hand"],
            "pick" => &["lockpicking"],
            "persuade" | "bargain" => &["persuasion"],
            "deceive" | "disguise" => &["deception"],
            "intimidate" => &["intimidation"],
            "climb" | "jump" | "force" => &["athletics"],
            "flee" => &["athletics", "acrobatics"],
            "swim" => &["swimming"],
            "treat" => &["medicine"],
            "track" => &["survival"],
            "study" => &["lore"],
            "craft" => &["crafting"],
            "look" | "search" => &["perception"],
            "attack" => &["melee", "archery"],
            _ => &[],
        }
    }

    /// What someone's skill adds to a kind of action: the best of the skills that bear on it,
    /// by rank (growth.rs).
    pub(crate) fn skill_bonus(&self, id: i64, kind: &str) -> Result<f64> {
        let mut best: Option<f64> = None;
        for sk in Self::skills_for(kind) {
            let b = growth::rank_bonus(self.skill_rank(id, sk)?);
            best = Some(best.map_or(b, |x| x.max(b)));
        }
        Ok(best.unwrap_or(0.0))
    }

    /// A check that mattered teaches the skill behind it: real odds teach, sure things don't,
    /// danger teaches more. A line for the narrator when the skill grew a rank.
    pub(crate) fn learn_from(&self, who: i64, name: &str, kind: &str, odds: f64, danger: bool) -> Result<Option<String>> {
        let Some(skill) = Self::skills_for(kind).first() else { return Ok(None) };
        let gain = growth::lesson(odds) * if danger { 1.5 } else { 1.0 };
        Ok(self.practice(who, skill, gain, false, 5)?.map(|r| format!("{name} has grown {r} at {skill}.")))
    }

    /// Hardship from a fight that was a real fight: the player held their own against someone
    /// as strong or stronger, or came back from the brink. A line when it hardened them a tier.
    fn hardship(&self, pid: i64, name: &str, foe_tier: i32, my_tier: i32, my_health: i32) -> Result<Option<String>> {
        let mut amount = if foe_tier >= my_tier { 1.0 + (foe_tier - my_tier) as f64 } else { 0.0 };
        if my_health > 0 && my_health < 20 {
            amount += 2.0;
        }
        Ok(self.harden(pid, amount)?.map(|_| format!("{name} has been hardened by fights like this one: stronger, quicker and surer than before.")))
    }

    /// Violence people remember (see knowledge.rs): whoever started it against someone who
    /// wasn't out for blood committed a crime; killing someone who was is just a deed.
    pub(crate) fn record_violence(&self, pid: i64, pname: &str, b: &Body, them: &Harm, armed: bool, here: Option<i64>, witnesses: &[i64]) -> Result<()> {
        let started_it = !b.hostile || self.started_fight(pid, b.id)?;
        let place = self.place_name(here)?;
        let fact = match them {
            Harm::Dead if started_it => Some(("killing", format!("{pname} killed {} at {place}.", b.name), 5, true)),
            Harm::Dead => Some(("deed", format!("{pname} killed {}, who was out for blood, at {place}.", b.name), 2, false)),
            _ if !b.hostile && !armed => Some(("brawl", format!("{pname} got into a fistfight with {} at {place}.", b.name), 1, false)),
            _ if !b.hostile => Some(("assault", format!("{pname} attacked {} at {place}.", b.name), 3, true)),
            _ => None,
        };
        if let Some((kind, summary, juice, crime)) = fact {
            let f = FactIn { kind: kind.into(), summary, actor: Some(pid), victim: Some(b.id), location: here, juice, crime };
            self.witnessed(&f, witnesses)?;
        }
        Ok(())
    }

    pub(crate) fn greed(&self, id: i64) -> Result<f64> {
        Ok(self.db.query_row("SELECT greed FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get::<_, i64>(0)).optional().map_err(err)?.unwrap_or(50) as f64)
    }

    /// A haggle with this vendor earlier in the turn (or the turn before) moves the price, once.
    pub(crate) fn haggled(&self, vendor: i64, price: i64, buying: bool) -> Result<i64> {
        self.haggled_price(vendor, price, buying, true)
    }

    /// `haggled`, but `spend` false only looks: a price asked about keeps the haggle for the
    /// purchase that follows.
    fn haggled_price(&self, vendor: i64, price: i64, buying: bool, spend: bool) -> Result<i64> {
        let key = format!("haggle:{vendor}");
        let Some(d) = self.meta(&key)? else { return Ok(price) };
        if spend {
            self.db.execute("DELETE FROM meta WHERE key = ?1", params![key]).map_err(err)?;
        }
        let f = match (Degree::parse(&d), buying) {
            (Degree::CriticalSuccess, true) => 0.8,
            (Degree::Success, true) => 0.9,
            (Degree::Partial, true) => 0.97,
            (Degree::CriticalFailure, true) => 1.1,
            (Degree::CriticalSuccess, false) => 1.25,
            (Degree::Success, false) => 1.12,
            (Degree::Partial, false) => 1.03,
            (Degree::CriticalFailure, false) => 0.9,
            _ => 1.0,
        };
        Ok((price as f64 * f).round().max(1.0) as i64)
    }

    pub(crate) fn has_equipped(&self, id: i64) -> Result<bool> {
        let n: i64 = self.db.query_row("SELECT COUNT(*) FROM items WHERE owner_id = ?1 AND equipped = 1", params![id], |r| r.get(0)).map_err(err)?;
        Ok(n > 0)
    }

    /// The interpreter's scene: where the player is and what they know about it, plus what they
    /// carry, all by short local ids.
    pub fn scene(&self) -> Result<Scene> {
        let mut s = Scene::default();
        let Some(p) = self.player()? else { return Ok(s) };
        s.player = Some(p);
        let mut next = 0;
        let mut push = |s: &mut Scene, kind: Kind, id: i64, name: String, attitude: String, qty: i64, equipped: bool| {
            next += 1;
            s.things.push(Thing { local: next, kind, id, name, attitude, qty, equipped, far: false, owner: None });
        };
        if let Some(loc) = self.entity_location(p)? {
            let v = self.view(loc)?;
            s.here = Some((loc, v.name.clone()));
            push(&mut s, Kind::Here, loc, v.name.clone(), String::new(), 0, false);
            let mut seen = std::collections::HashSet::new();
            for e in v.exits.iter().filter(|e| e.state != SENSED) {
                if seen.insert(e.to) {
                    push(&mut s, Kind::Exit, e.to, e.to_name.clone(), String::new(), 0, false);
                    // Doorways and passages are steps inside, and so is a short walk to another
                    // spot in the same town; anything else is a road.
                    let far = !matches!(e.terrain.as_str(), "door" | "passage") && (self.route_km(e.route)? > STEP_KM || !self.same_town(loc, e.to)?);
                    if let Some(t) = s.things.last_mut() {
                        t.far = far;
                    }
                }
            }
            for e in v.entities.iter().filter(|e| e.state != SENSED && e.condition != "dead") {
                let attitude: String = self
                    .db
                    .query_row("SELECT attitude FROM npc_minds WHERE entity_id = ?1", params![e.id], |r| r.get(0))
                    .optional()
                    .map_err(err)?
                    .unwrap_or_else(|| if e.hostile { "hostile".into() } else { "neutral".into() });
                push(&mut s, Kind::Person, e.id, e.name.clone(), attitude, e.count as i64, false);
            }
            for i in v.items.iter().filter(|i| i.state != SENSED) {
                push(&mut s, Kind::Item, i.id, i.name.clone(), String::new(), 1, false);
            }
            for f in v.features.iter().filter(|f| f.state != SENSED) {
                push(&mut s, Kind::Feature, f.id, f.name.clone(), String::new(), 0, false);
            }
            // What the vendors the player can see are selling.
            for e in v.entities.iter().filter(|e| e.state != SENSED && e.condition != "dead" && !e.hostile) {
                if self.trades(e.id)?.is_some() {
                    s.trades = true;
                }
                for (item, name, _) in self.wares_of(e.id)? {
                    push(&mut s, Kind::Ware, item, name, e.name.clone(), 1, false);
                    if let Some(t) = s.things.last_mut() {
                        t.owner = Some(e.id);
                    }
                }
            }
            s.in_combat = self.danger_lock(loc)?;
            let with: Vec<i64> = self.party_with()?.iter().map(|m| m.id).collect();
            s.party = s.things.iter().filter(|t| t.kind == Kind::Person && with.contains(&t.id)).map(|t| t.local).collect();
        }
        let carried: Vec<(i64, String, i64, bool)> = {
            let mut stmt = self.db.prepare("SELECT id, name, quantity, equipped FROM items WHERE owner_id = ?1 ORDER BY id").map_err(err)?;
            let rows = stmt.query_map(params![p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (id, name, qty, equipped) in carried {
            push(&mut s, Kind::Carried, id, name, String::new(), qty, equipped);
        }
        let abilities: Vec<(i64, String)> = {
            let mut stmt = self.db.prepare("SELECT id, name FROM abilities WHERE entity_id = ?1 ORDER BY id").map_err(err)?;
            let rows = stmt.query_map(params![p], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (id, name) in abilities {
            push(&mut s, Kind::Ability, id, name, String::new(), 0, false);
        }
        if let Some((here, _)) = s.here.clone() {
            for (id, name, town) in self.known_places(here, &s)? {
                push(&mut s, Kind::Place, id, name, town, 0, false);
            }
        }
        Ok(s)
    }

    /// The places elsewhere the player character knows of, for "travel" by id: every town, and
    /// every other place they've been to or learned of. Not here and not the exits (those are
    /// listed already). Each with the town it's in (a town is in itself, the wilds in none).
    /// This town's places first, then the newest, at most PLACES_MAX.
    fn known_places(&self, here: i64, scene: &Scene) -> Result<Vec<(i64, String, String)>> {
        let listed: std::collections::HashSet<i64> = scene.things.iter().filter(|t| matches!(t.kind, Kind::Here | Kind::Exit)).map(|t| t.id).collect();
        let rows: Vec<(i64, String)> = {
            let mut stmt = self
                .db
                .prepare(
                    "SELECT l.id, l.name FROM locations l WHERE l.kind != 'waypoint' AND (l.kind = 'settlement' OR l.origin = 'authored' OR l.visited = 1
                     OR EXISTS (SELECT 1 FROM knowledge k WHERE k.subject = 'location' AND k.subject_id = l.id AND k.state = 'known')) ORDER BY l.id DESC",
                )
                .map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        // Which town each is in, worked out from one read of the map instead of a query per place
        // (the same walk up the parents as `town_of`: itself first, at most twelve places up).
        let map: std::collections::HashMap<i64, (Option<i64>, bool, String)> = {
            let mut stmt = self.db.prepare("SELECT id, parent_id, kind = 'settlement', name FROM locations").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let town_of = |id: i64| -> Option<i64> {
            let mut cur = id;
            for _ in 0..12 {
                let (parent, settlement, _) = map.get(&cur)?;
                if *settlement {
                    return Some(cur);
                }
                cur = (*parent)?;
            }
            None
        };
        let my_town = town_of(here);
        let mut out: Vec<(bool, i64, String, String)> = Vec::new();
        for (id, name) in rows.into_iter().filter(|(id, n)| !listed.contains(id) && !n.trim().is_empty()) {
            let town = town_of(id);
            let town_name = town.and_then(|t| map.get(&t)).map(|t| t.2.clone()).unwrap_or_default();
            out.push((town.is_some() && town == my_town, id, name, town_name));
        }
        // Same town first; within each, newest first (the query's order, kept by a stable sort).
        out.sort_by_key(|(same, ..)| !*same);
        Ok(out.into_iter().take(PLACES_MAX).map(|(_, id, name, town)| (id, name, town)).collect())
    }

    /// How often this has failed within the last day. Coming at it another way, in words that share
    /// nothing with the last try, is a fresh attempt. The very same action resolved over (`roll` is
    /// the key of its dice) counts what came before it, never itself.
    fn tries_before(&self, key: &str, roll: &str, how: &str) -> Result<i64> {
        let Some(last) = self.meta(key)? else { return Ok(0) };
        let mut parts = last.splitn(5, '|');
        let mut number = || parts.next().and_then(|p| p.parse::<i64>().ok()).unwrap_or(0);
        let (fails, at, before) = (number(), number(), number());
        if parts.next() == Some(format!("{}:{roll}", self.turn).as_str()) {
            return Ok(before);
        }
        if self.now()? - at > super::clock::DAY {
            return Ok(0);
        }
        let (was, now) = (telling_words(parts.next().unwrap_or("")), telling_words(how));
        Ok(if !was.is_empty() && !now.is_empty() && was.is_disjoint(&now) { 0 } else { fails })
    }

    fn note_try(&self, key: &str, roll: &str, how: &str, before: i64, fails: i64) -> Result<()> {
        if fails == 0 && self.meta(key)?.is_none() {
            return Ok(());
        }
        self.set_meta(key, &format!("{fails}|{}|{before}|{}:{roll}|{how}", self.now()?, self.turn))
    }

    /// Resolves the player's turn against the world. Call with the turn set to the player's
    /// message, so every change and roll is journaled under it.
    pub fn resolve_turn(&self, referee: &mut Referee, scene: &Scene, intent: &Intent) -> Result<Resolution> {
        // All of the turn or none of it: a turn that failed partway would be tried again on top of
        // what it had already done.
        let tx = self.tx()?;
        let out = self.resolve_actions(referee, scene, intent)?;
        tx.commit().map_err(err)?;
        Ok(out)
    }

    fn resolve_actions(&self, referee: &mut Referee, scene: &Scene, intent: &Intent) -> Result<Resolution> {
        let mut out = Resolution::default();
        let Some(pid) = scene.player else { return Ok(out) };
        if intent.ooc {
            return Ok(out);
        }
        // Whatever the player does now, they're up and about unless they rest again, and they
        // feel the way they showed (or as before, if they didn't show it).
        self.set_resting("")?;
        self.set_mood(&intent.mood)?;
        // A turn that travels is resolved in passes: what's done here, then what's done where it
        // arrives. Only the first pass starts the turn over; a later one keeps what the first
        // settled (a rest taken, a cure allowed, a fight fought, when the turn began), and rolls
        // under keys of its own so its checks never reuse the first pass's dice. A turn resolved
        // again from scratch (an edited message) has had all of it undone first, so it starts at
        // the first pass again.
        let turn = self.turn.clone();
        let pass: i64 = if !turn.is_empty() && self.meta("resolved_turn")?.as_deref() == Some(turn.as_str()) {
            self.meta("resolve_pass")?.and_then(|v| v.parse().ok()).unwrap_or(0) + 1
        } else {
            0
        };
        let first = pass == 0;
        self.set_meta("resolve_pass", &pass.to_string())?;
        if first {
            self.set_meta("cured_ok", "0")?;
            self.forget_theft()?;
            // Which turn the narration about to be written answers: the tracker won't add money to
            // the player's purse on top of what this turn already settled (delta::player_paid_this_turn).
            self.set_meta("resolved_turn", &turn)?;
            self.set_meta("turn_began", &self.now()?.to_string())?;
            if self.meta("rested")?.as_deref() == Some("1") {
                self.set_meta("rested", "0")?;
            }
        }
        let mut held: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let mut me = self.body(pid)?;
        let pname = me.name.clone();
        let mut fought = false;
        let mut fled = false;
        let mut defending = false;
        let mut knocked_out = false;
        // People the player started a fistfight with this turn: they fight back with fists.
        let mut brawlers = std::collections::HashSet::new();
        // Whom the player went for, so companions go for them too.
        let mut focus: Option<i64> = None;
        let player_id = pid;

        // An action's own words, then the player's whole message, for how many of a thing they mean.
        let asked = |a: &Action| format!("{} {} then {}", a.how, a.target_name.clone().unwrap_or_default(), intent.words);

        // Haggling comes before the deal it's about, however the player ordered it.
        let trading = intent.actions.iter().any(|a| matches!(a.kind.as_str(), "buy" | "sell"));
        let mut order: Vec<(usize, &Action)> = intent.actions.iter().enumerate().collect();
        if trading {
            order.sort_by_key(|(_, a)| if a.kind == "bargain" { 0 } else { 1 });
        }
        for (i, a) in order {
            if out.player_died || knocked_out {
                break;
            }
            me = self.body(pid)?;
            // A companion told to do it does it instead, with their own body and skills.
            let actor = a.by.and_then(|l| scene.thing(l)).filter(|t| t.kind == Kind::Person && scene.party.contains(&t.local)).map(|t| t.id);
            let (pid, pname, me) = match actor {
                Some(id) if self.body(id)?.health > 5 => {
                    let b = self.body(id)?;
                    (id, b.name.clone(), b)
                }
                _ => (pid, pname.clone(), me.clone()),
            };
            let here = self.entity_location(pid)?;
            let others = match here {
                Some(l) => self.others_here(l, pid)?,
                None => Vec::new(),
            };
            let foes: Vec<&Body> = others.iter().filter(|b| b.hostile && b.aware).collect();
            let target = a.target.and_then(|t| scene.thing(t));
            let tname = target.map(|t| t.name.clone()).or_else(|| a.target_name.clone());
            // Something on sale stands for the person selling it (haggling over the rum is haggling with Oda).
            let person = target
                .filter(|t| t.kind == Kind::Person)
                .and_then(|t| others.iter().find(|b| b.id == t.id))
                .or_else(|| target.filter(|t| t.kind == Kind::Ware).and_then(|t| t.owner).and_then(|o| others.iter().find(|b| b.id == o)));
            let ability = (me.tier * 3) as f64 - ((100 - me.health.clamp(0, 100)) / 25) as f64 + self.skill_bonus(pid, &a.kind)? - body::fatigue_penalty(me.stamina) + self.effect_bonus(pid)?;
            let how = if a.how.trim().is_empty() { String::new() } else { format!(" ({})", a.how.trim()) };
            let dark = match here {
                Some(l) => clock::is_dark(self.now()?) && matches!(self.location_kind(l)?.as_str(), "wilds" | "waypoint" | "region" | "dungeon"),
                None => false,
            };
            // Only advantages that are real count.
            let claims = |e: &str| a.edge.iter().any(|x| x == e);
            let surprise = claims("surprise") && person.is_some_and(|b| !b.aware);
            let unseen = claims("hidden") && !others.iter().any(|b| b.aware);
            let stealthy = matches!(a.kind.as_str(), "sneak" | "hide" | "steal");
            // Rain, fog and storms outdoors hide people as well as darkness does.
            let cover = stealthy && here.map(|l| self.location_kind(l).map(|k| matches!(k.as_str(), "wilds" | "road" | "waypoint" | "region" | "settlement" | "district" | "street" | "square" | "market" | "dock" | "yard")).unwrap_or(false)).unwrap_or(false) && self.weather_cover()?;
            let bonus = if surprise { 3.0 } else { 0.0 } + if unseen && stealthy { 2.0 } else { 0.0 } + if claims("darkness") && dark && stealthy { 2.0 } else { 0.0 } + if cover { 1.5 } else { 0.0 };
            let key = if first { format!("a{i}") } else { format!("p{pass}a{i}") };

            // Someone held captive goes nowhere until they're out.
            if let Some(b) = person && let Some(line) = self.with_captive(referee, &key, &me, (me.tier * 3) as f64 + self.skill_bonus(pid, "sneak")? + bonus, b, &a.kind, &asked(a))? {
                out.lines.push(line);
                continue;
            }

            match a.kind.as_str() {
                "move" => {
                    let Some(t) = target.filter(|t| t.kind == Kind::Exit) else { continue };
                    if !foes.is_empty() && !fled {
                        // Walking away from people trying to kill you is running.
                        let hardest = foes.iter().map(|b| (b.tier * 3) as f64).fold(0.0, f64::max);
                        self.exert(pid, 10)?;
                        let c = self.check_once(referee, &key, ability, hardest + if me.stamina < 10 { 3.0 } else { 0.0 })?;
                        if !c.degree.succeeded() {
                            out.lines.push(format!("{pname} tries to get away to {}: {}", t.name, verdict(c.degree, "", "", "can't get away")));
                            continue;
                        }
                        fled = true;
                    }
                    // Heading for the town they're already in is staying put; heading into a town
                    // or other area from outside is arriving at the spot the way in reaches.
                    let from = self.entity_location(pid)?;
                    if let Some(f) = from && f != t.id && self.town_of(f)? == Some(t.id) {
                        out.lines.push(format!("{pname} is already in {}, at {}.", t.name, self.location_name(f)?));
                        continue;
                    }
                    let via = t.id;
                    let t = match self.entry_spot(t.id)? {
                        Some(spot) => Thing { id: spot, name: self.location_name(spot)?, ..t.clone() },
                        None => t.clone(),
                    };
                    let t = &t;
                    // A walk across town takes its few minutes; a doorway takes none.
                    let walk = match from {
                        Some(f) => self.km_between(f, t.id)?.or(self.km_between(f, via)?).unwrap_or(0.0),
                        None => 0.0,
                    };
                    self.move_entity(pid, t.id)?;
                    let minutes = (walk / 4.5 * 60.0).round() as i64;
                    if minutes >= 1 {
                        self.advance(minutes)?;
                    }
                    let found = self.enter(referee, t.id, me.perception.max(me.tier * 3) as f64, false)?;
                    let mut line = format!("{pname} goes to {}.", t.name);
                    let noticed: Vec<String> = found.iter().filter(|r| r.state != SENSED && r.subject != "location").map(|r| r.name.clone()).collect();
                    if !noticed.is_empty() {
                        line += &format!(" Noticed there: {}.", noticed.join(", "));
                    }
                    if found.iter().any(|r| r.state == SENSED) {
                        line += " Something there feels off.";
                    }
                    out.lines.push(line);
                    for id in self.ambushers(referee, t.id, me.perception.max(me.tier * 3) as f64)? {
                        let b = self.body(id)?;
                        out.lines.push(format!("{} was lying in wait and strikes first.", b.name));
                    }
                }
                "take" => {
                    if let Some(t) = target.filter(|t| t.kind == Kind::Item) {
                        // Coins lying about go into the purse; money only lives in the ledger.
                        let (cat, value): (String, i64) = self.db.query_row("SELECT category, value FROM items WHERE id = ?1", params![t.id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                        if cat == "coins" {
                            self.db.execute("DELETE FROM items WHERE id = ?1", params![t.id]).map_err(err)?;
                            let purse = self.purse(player_id)?;
                            self.transfer(super::economy::WORLD_ACCOUNT, purse, value, "picked up")?;
                            out.lines.push(format!("{pname} takes {}: {}. {} now has {}.", t.name, self.money(value)?, self.body_name(player_id)?, self.money(self.balance(purse)?)?));
                            continue;
                        }
                        let (n, have) = self.asked_for(t.id, &t.name, &asked(a))?;
                        self.hand_over(t.id, n, To::Person(pid))?;
                        out.lines.push(format!("{pname} takes {}.", some_of(&t.name, n, have)));
                    }
                }
                "drop" => {
                    let item = target.filter(|t| t.kind == Kind::Carried).or_else(|| a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried));
                    if let (Some(t), Some(l)) = (item, here) {
                        let (n, have) = self.asked_for(t.id, &t.name, &asked(a))?;
                        let lying = self.hand_over(t.id, n, To::Ground(l))?;
                        if n < have {
                            self.settle_stack(t.id)?;
                        }
                        // They know where they put it.
                        self.learn("item", lying, KNOWN)?;
                        out.lines.push(format!("{pname} drops {}.", some_of(&t.name, n, have)));
                    }
                }
                "give" => {
                    let item = a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried).or_else(|| target.filter(|t| t.kind == Kind::Carried));
                    if let (Some(it), Some(b)) = (item, person) {
                        let (n, have) = self.asked_for(it.id, &it.name, &asked(a))?;
                        self.hand_over(it.id, n, To::Person(b.id))?;
                        if n < have {
                            self.settle_stack(it.id)?;
                        }
                        out.lines.push(format!("{pname} gives {} to {}.", some_of(&it.name, n, have), b.name));
                    } else if item.is_none() {
                        // Money handed over: as much as they said, if they have it. To someone the
                        // world doesn't track (a beggar in passing), it's simply gone from the purse.
                        let stranger = a.target_name.clone().map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
                        let to = match (person, &stranger) {
                            (Some(b), _) => Some((b.name.clone(), Some(b.id))),
                            (None, Some(n)) => Some((n.clone(), None)),
                            _ => None,
                        };
                        let coins: Vec<(String, i64)> = self.coins()?;
                        let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                        if let (Some((name, id)), Some(amount)) = (to, super::holdings::parse_money(&words, &coins)) {
                            let purse = self.purse(pid)?;
                            let have = self.balance(purse)?;
                            if have < amount {
                                out.lines.push(format!("{pname} means to give {name} {}, but only has {}.", self.money(amount)?, self.money(have)?));
                            } else {
                                let into = match id {
                                    Some(b) => self.purse(b)?,
                                    None => super::economy::WORLD_ACCOUNT,
                                };
                                self.transfer(purse, into, amount, "given")?;
                                out.lines.push(format!("{pname} gives {name} {}; {pname} has {} left.", self.money(amount)?, self.money(self.balance(purse)?)?));
                            }
                        }
                    }
                }
                "equip" | "unequip" => {
                    let on = a.kind == "equip";
                    if let Some(t) = target.filter(|t| t.kind == Kind::Carried).or_else(|| a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried)) {
                        self.db.execute("UPDATE items SET equipped = ?2 WHERE id = ?1", params![t.id, on]).map_err(err)?;
                    }
                }
                "search" => {
                    if let Some(l) = here {
                        let found = self.enter(referee, l, me.perception.max(me.tier * 3) as f64, true)?;
                        let names: Vec<String> = found.iter().filter(|r| r.state != SENSED && r.subject != "location").map(|r| r.name.clone()).collect();
                        let mut line = if names.is_empty() { format!("{pname} searches carefully and finds nothing new.") } else { format!("{pname} searches carefully and finds: {}.", names.join(", ")) };
                        if found.iter().any(|r| r.state == SENSED) {
                            line += " Something still feels off.";
                        }
                        out.lines.push(line);
                    }
                }
                "defend" => defending = true,
                "use" => {
                    // Eating and drinking what they carry; anything else is the narrator's to play.
                    let Some(t) = a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried).or_else(|| target.filter(|t| t.kind == Kind::Carried)) else { continue };
                    let (category, _, _) = self.item_price_basis(t.id)?;
                    if matches!(category.as_str(), "food" | "drink" | "medicine") {
                        // How good it is, read before the last one is used up and gone.
                        let (qty, quality): (i64, i32) = self.db.query_row("SELECT quantity, quality FROM items WHERE id = ?1", params![t.id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                        if qty > 1 {
                            self.db.execute("UPDATE items SET quantity = quantity - 1 WHERE id = ?1", params![t.id]).map_err(err)?;
                            self.settle_stack(t.id)?;
                        } else {
                            self.db.execute("DELETE FROM items WHERE id = ?1", params![t.id]).map_err(err)?;
                        }
                        if category == "medicine" {
                            // A remedy works on whoever takes it: poison and sickness ease, wounds close a little.
                            let patient = person.map(|b| b.id).unwrap_or(pid);
                            let cured = self.cure(patient, "", if quality >= 50 { &["poison", "sickness", "infection"] } else { &["poison"] })?;
                            self.tend(patient, 3)?;
                            self.set_meta("cured_ok", "1")?;
                            let who = person.map(|b| b.name.clone()).unwrap_or_else(|| pname.clone());
                            out.lines.push(format!("{pname} uses the {} on {who}{}.", t.name, if cured > 0 { ", and it takes effect" } else { "" }));
                        } else {
                            self.consume(pid, &category, &t.name)?;
                            out.lines.push(format!("{pname} {} the {}.", if category == "food" { "eats" } else { "drinks" }, t.name));
                        }
                    }
                }
                "craft" => {
                    let Some(l) = here else { continue };
                    let words = format!("{} {}", a.target_name.clone().unwrap_or_default(), a.how).trim().to_string();
                    let with = a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried).map(|t| (t.id, t.name.clone()));
                    out.lines.extend(self.craft(referee, &key, pid, &pname, l, &words, with, ability, !foes.is_empty())?);
                }
                "disguise" => {
                    let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default()).to_lowercase();
                    if super::words::any(&words, &["take off", "take it off", "remove", "drop the", "shed", "stop pretending", "out of the disguise", "out of disguise"]) {
                        if self.drop_disguise()? {
                            out.lines.push(format!("{pname} drops the disguise."));
                        }
                        continue;
                    }
                    // How good it is: the attempt, against the sharpest eyes here if any are watching.
                    let watchers = others.iter().map(|b| b.sharp()).fold(f64::MIN, f64::max);
                    let skill = growth::rank_bonus(self.skill_rank(pid, "deception")?);
                    let base = ability + bonus;
                    let degree = if watchers > f64::MIN { self.check_once(referee, &key, base, watchers + 1.0)?.degree } else { Degree::Success };
                    let as_what = a.how.trim().trim_start_matches("as ").to_string();
                    let as_what = if as_what.is_empty() { a.target_name.clone().unwrap_or_else(|| "someone else".into()) } else { as_what };
                    match degree {
                        Degree::Failure | Degree::CriticalFailure => {
                            out.lines.push(format!("{pname} tries to pass as {as_what}: someone sees through it at once."));
                            for b in &others {
                                self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                            }
                        }
                        d => {
                            let score = base + skill * 0.5 + match d {
                                Degree::CriticalSuccess => 4.0,
                                Degree::Success => 2.0,
                                _ => 0.0,
                            };
                            self.put_on_disguise(&as_what, score)?;
                            out.lines.push(format!("{pname} passes as {as_what}{}.", if d == Degree::Partial { ", though it wouldn't bear a close look" } else { "" }));
                        }
                    }
                    out.lines.extend(self.learn_from(pid, &pname, "disguise", 0.5, !foes.is_empty())?);
                }
                "attack" => {
                    // At no one in particular ("I finish whatever is still coming at me"): the
                    // nearest enemy still in it, or nobody left to fight. Playtest 4 resolved
                    // nothing, and the story killed a bystander instead.
                    let b = match person.or_else(|| if target.is_none() { foes.first().copied() } else { None }) {
                        Some(b) => b,
                        None => {
                            if target.is_none() {
                                out.lines.push(format!("{pname} is ready to fight, but nobody here is fighting them."));
                            }
                            continue;
                        }
                    };
                    fought = true;
                    focus = Some(b.id);
                    // Fists are a brawl, not a killing: nobody dies from a punch, and whoever
                    // starts swinging back at fists swings fists too.
                    let armed = a.with.is_some() || self.has_equipped(pid)?;
                    if !armed && !b.hostile {
                        brawlers.insert(b.id);
                    }
                    // Someone fighting all out leaves openings; someone fighting defensively doesn't.
                    let (_, open) = self.stance_edges(b.id)?;
                    let attacker = self.fighter(&me, if surprise { 15 } else { 0 } + (2.0 * self.skill_bonus(pid, "attack")?).round() as i32 + open)?;
                    let defender = self.fighter(b, 0)?;
                    let e = referee.exchange(&attacker, &defender);
                    self.exert(pid, 8)?;
                    self.exert(b.id, 5)?;
                    self.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                    let them = self.harm(b, e.harm_to_defender, armed)?;
                    let us = self.harm(&me, e.harm_to_attacker, !brawlers.contains(&b.id))?;
                    let scarred = if armed { self.maybe_injure(referee, &key, pid, e.harm_to_attacker)? } else { None };
                    let after = self.body(b.id)?;
                    let mut line = format!("{pname} {} {}{how}{}: ", if armed { "attacks" } else { "throws a punch at" }, b.name, if surprise { ", catching them off guard" } else { "" });
                    line += &match e.check.degree {
                        Degree::CriticalSuccess => "a devastating hit".to_string(),
                        Degree::Success => "a clean hit".to_string(),
                        Degree::Partial => "both land blows".to_string(),
                        Degree::Failure => "the attack fails and the opening is punished".to_string(),
                        Degree::CriticalFailure => "it goes badly wrong".to_string(),
                    };
                    line += ".";
                    match them {
                        Harm::Dead => line += &format!(" {} {} dead.", b.name, if b.kind == "group" { "are all" } else { "is" }),
                        Harm::Out => line += &format!(" {} is knocked senseless and out of the fight.", b.name),
                        Harm::Hurt if b.kind == "group" && after.count < b.count => {
                            line += &format!(" {} lose {} of their number, {} left.", b.name, b.count - after.count, after.count)
                        }
                        Harm::Hurt => line += &format!(" {} is now {}.", b.name, after_hit(after.health)),
                        Harm::None => {}
                    }
                    match us {
                        Harm::Dead => {
                            line += &format!(" {pname} is killed.");
                            if pid == player_id {
                                self.record_death()?;
                                out.player_died = true;
                            }
                        }
                        Harm::Out => {
                            line += &format!(" {pname} is knocked senseless.");
                            knocked_out |= pid == player_id;
                        }
                        Harm::Hurt => line += &format!(" {pname} is hurt, now {}.", after_hit(self.body(pid)?.health)),
                        Harm::None => {}
                    }
                    // Nothing landed hard enough to matter: said outright, so the story doesn't
                    // play a savage brawl the dice scored as misses (playtest 4).
                    if matches!(them, Harm::None) && matches!(us, Harm::None) {
                        line += " Neither is really hurt.";
                    }
                    out.lines.push(line);
                    out.lines.extend(scarred);
                    self.record_violence(pid, &pname, b, &them, armed, here, &others.iter().map(|x| x.id).collect::<Vec<_>>())?;
                    if !out.player_died {
                        let odds = super::referee::chance((me.tier * 3) as f64, (b.tier * 3) as f64);
                        out.lines.extend(self.learn_from(pid, &pname, "attack", odds, true)?);
                        out.lines.extend(self.hardship(pid, &pname, b.tier, me.tier, self.body(pid)?.health)?);
                    }
                }
                "rest" | "wait" => {
                    let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default()).to_lowercase();
                    // A turn that only lets the story carry on is a wait too: no time passes
                    // unless the player says how long.
                    let now = self.now()?;
                    let waited = body::wait_minutes(&words, now);
                    if a.kind == "wait" && waited.is_none() {
                        continue;
                    }
                    if !foes.is_empty() {
                        out.lines.push(format!("{pname} can't rest with enemies at hand."));
                        continue;
                    }
                    let sleep = a.kind == "rest"
                        && super::words::any(&words, &["sleep", "asleep", "nap", "bed", "night", "overnight", "till morning", "until morning", "dawn", "doze", "turn in"]);
                    let minutes = waited.filter(|_| !sleep).unwrap_or_else(|| body::rest_minutes(&words, sleep, now));
                    self.set_resting(if sleep { "sleep" } else if a.kind == "rest" { "rest" } else { "" })?;
                    let t = self.advance(minutes)?;
                    self.set_meta("rested", "1")?;
                    let span = match (minutes / 60, minutes % 60) {
                        (0, m) => format!("{m} minutes"),
                        (h, _) if h >= 48 => clock::span(minutes),
                        (h, 0) => clock::span(h * 60),
                        (h, m) => format!("{} and {}", clock::span(h * 60), clock::span(m)),
                    };
                    out.lines.push(match (sleep, a.kind.as_str()) {
                        (true, _) => format!("{pname} sleeps until {}.", clock::describe(t)),
                        (false, "rest") => format!("{pname} rests for {span}, until {}.", clock::describe(t)),
                        _ => format!("{pname} waits for {span}, until {}.", clock::describe(t)),
                    });
                }
                "treat" => {
                    // Their own wounds unless they're tending someone here.
                    let patient = person.cloned().unwrap_or_else(|| me.clone());
                    let whose = if patient.id == pid { "their own".to_string() } else { format!("{}'s", patient.name) };
                    let ailing: bool = self.db.query_row("SELECT COUNT(*) > 0 FROM effects WHERE entity_id = ?1 AND kind IN ('infection', 'poison', 'sickness')", params![patient.id], |r| r.get(0)).map_err(err)?;
                    if patient.health >= 90 && !ailing {
                        out.lines.push(format!("{pname} looks over {whose} hurts: nothing that needs tending."));
                        continue;
                    }
                    let difficulty = match patient.health {
                        45.. => 4.0,
                        20..=44 => 6.0,
                        5..=19 => 8.0,
                        _ => 10.0,
                    } + if ailing { 1.0 } else { 0.0 };
                    let c = self.check_once(referee, &key, ability, difficulty)?;
                    let result = match c.degree {
                        Degree::CriticalSuccess => {
                            self.tend(patient.id, 12)?;
                            self.cure(patient.id, "", &["infection", "poison", "sickness"])?;
                            self.set_meta("cured_ok", "1")?;
                            "expertly: the wounds are cleaned, closed and bound, and already look better"
                        }
                        Degree::Success => {
                            self.tend(patient.id, 6)?;
                            self.cure(patient.id, "", &["infection", "poison"])?;
                            self.set_meta("cured_ok", "1")?;
                            "the wounds are cleaned and bound"
                        }
                        Degree::Partial => {
                            self.tend(patient.id, 0)?;
                            "roughly, but the bleeding stops and the wounds are bound"
                        }
                        Degree::Failure => "but can't get the wounds properly closed",
                        Degree::CriticalFailure => {
                            self.db.execute("UPDATE entities SET health = MAX(1, health - 4) WHERE id = ?1", params![patient.id]).map_err(err)?;
                            "and makes them worse"
                        }
                    };
                    out.lines.push(format!("{pname} tends {whose} wounds{how}, {result}."));
                    out.lines.extend(self.learn_from(pid, &pname, "treat", super::referee::chance(ability, difficulty), !foes.is_empty())?);
                }
                "train" => {
                    let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                    let ability = a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Ability).map(|t| (growth::ability_skill(t.id), t.name.clone()));
                    let Some((skill, label)) = ability.or_else(|| growth::skill_named(&words).map(|s| (s.to_string(), s.to_string()))) else {
                        out.lines.push(format!("{pname} spends a while practicing, but at nothing in particular."));
                        continue;
                    };
                    if !foes.is_empty() {
                        out.lines.push(format!("{pname} can't train with enemies at hand."));
                        continue;
                    }
                    let minutes = body::rest_minutes(&words.to_lowercase(), false, self.now()?).max(30);
                    let hours = minutes as f64 / 60.0;
                    let mine = self.skill_rank(pid, &skill)?;
                    // A teacher: whoever they train with, as good as their own record says, or
                    // as their strength suggests when it's plainly their trade.
                    let teacher = match person {
                        Some(b) => {
                            let known: Option<i32> =
                                self.db.query_row("SELECT rank FROM skills WHERE entity_id = ?1 AND skill = ?2", params![b.id, skill], |r| r.get(0)).optional().map_err(err)?;
                            let detail: String = self.db.query_row("SELECT detail FROM entities WHERE id = ?1", params![b.id], |r| r.get(0)).map_err(err)?;
                            let trade = growth::skill_named(&detail).is_some_and(|s| s == skill);
                            Some((b.name.clone(), known.unwrap_or(if trade { ((b.tier + 1) / 2).clamp(1, 5) } else { 1 })))
                        }
                        None => None,
                    };
                    let (gain, ceiling, under) = match &teacher {
                        Some((n, r)) if *r > mine => (hours * 2.0, *r, format!(" under {n}")),
                        _ => (hours * 0.7, growth::SELF_TAUGHT_MAX, String::new()),
                    };
                    self.exert(pid, (hours * 6.0).round() as i32)?;
                    let t = self.advance(minutes)?;
                    self.set_meta("rested", "1")?;
                    let grew = self.practice(pid, &skill, gain, true, ceiling)?;
                    let span = if minutes >= 60 { format!("{} hour{}", minutes / 60, if minutes / 60 == 1 { "" } else { "s" }) } else { format!("{minutes} minutes") };
                    let mut line = format!("{pname} trains at {label}{under} for {span}, until {}.", clock::describe(t));
                    match grew {
                        Some(r) => line += &format!(" {pname} is now {r} at {label}."),
                        None if mine >= ceiling => line += " There's nothing more to learn this way; only the real thing will take it further.",
                        None => {}
                    }
                    out.lines.push(line);
                }
                "ability" => {
                    let Some(ab) = a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Ability) else { continue };
                    let (aname, akind, fuel, power): (String, String, String, String) = self
                        .db
                        .query_row("SELECT name, kind, fuel, power FROM abilities WHERE id = ?1", params![ab.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                        .map_err(err)?;
                    // No cost, no numbers: how it goes depends on the body (already in ability)
                    // and the mood the player showed.
                    let mood = self.mood()?;
                    let fueled = fuel.split(',').any(|f| f == mood);
                    let intense = growth::INTENSE.contains(&mood.as_str());
                    let emotion = if fueled {
                        3.0
                    } else if matches!(mood.as_str(), "afraid" | "shaken") {
                        -2.0
                    } else if intense {
                        -1.0
                    } else if fuel.is_empty() && matches!(mood.as_str(), "calm" | "focused" | "steady") {
                        1.0
                    } else {
                        0.0
                    };
                    let skill = growth::ability_skill(ab.id);
                    let score = ability + bonus + growth::rank_bonus(self.skill_rank(pid, &skill)?) + 0.5 * growth::rank_bonus(self.skill_rank(pid, "magic")?) + emotion;
                    let strength = match power.as_str() {
                        "minor" => 1,
                        "moderate" => 2,
                        "major" => 4,
                        _ => 6,
                    };
                    let feeling = growth::mood_noun(&mood);
                    let surge = if fueled {
                        format!(", {feeling} feeding it")
                    } else if emotion < 0.0 {
                        format!(", {feeling} getting in the way")
                    } else {
                        String::new()
                    };
                    if akind == "attack" {
                        let Some(b) = person else {
                            out.lines.push(format!("{pname} calls on {aname}, but there's nothing here to turn it on."));
                            continue;
                        };
                        fought = true;
                        let mut caster = self.fighter(&me, if surprise { 15 } else { 0 } + ((score - ability) * 3.0).round() as i32)?;
                        caster.gear = strength * 2;
                        let e = referee.exchange(&caster, &self.fighter(b, 0)?);
                        self.exert(pid, 6)?;
                        self.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                        let wild = !e.check.degree.succeeded() && intense && self.happens_once(referee, &format!("{key}:wild"), 0.3)?;
                        let mut line = format!("{pname} calls on {aname} against {}{how}{surge}: ", b.name);
                        if wild || e.check.degree == Degree::CriticalFailure {
                            line += "it slips their control and turns on them.";
                            let back = self.harm(&me, strength * 5, strength >= 4)?;
                            line += &match back {
                                Harm::Dead => {
                                    self.record_death()?;
                                    out.player_died = true;
                                    format!(" {pname} is killed by their own power.")
                                }
                                _ => format!(" {pname} is now {}.", after_hit(self.body(pid)?.health)),
                            };
                            self.exert(pid, 20)?;
                            out.lines.push(line);
                            continue;
                        }
                        let them = self.harm(b, e.harm_to_defender, true)?;
                        let after = self.body(b.id)?;
                        line += match e.check.degree {
                            Degree::CriticalSuccess => "it surges beyond what they meant and strikes true",
                            Degree::Success => "it strikes true",
                            Degree::Partial => "it lands, but drains them",
                            _ => "it goes wide",
                        };
                        line += ".";
                        if e.check.degree == Degree::Partial {
                            self.exert(pid, 15)?;
                        }
                        match them {
                            Harm::Dead => line += &format!(" {} {} dead.", b.name, if b.kind == "group" { "are all" } else { "is" }),
                            Harm::Hurt if b.kind == "group" && after.count < b.count => line += &format!(" {} lose {} of their number, {} left.", b.name, b.count - after.count, after.count),
                            Harm::Hurt => line += &format!(" {} is now {}.", b.name, after_hit(after.health)),
                            _ => {}
                        }
                        out.lines.push(line);
                        self.record_violence(pid, &pname, b, &them, true, here, &others.iter().map(|x| x.id).collect::<Vec<_>>())?;
                        let odds = super::referee::chance(score, (b.tier * 3) as f64);
                        if let Some(r) = self.practice(pid, &skill, growth::lesson(odds) * 1.5, false, 5)? {
                            out.lines.push(format!("{pname} has grown {r} with {aname}."));
                        }
                        self.practice(pid, "magic", growth::lesson(odds) * 0.5, false, 5)?;
                        out.lines.extend(self.hardship(pid, &pname, b.tier, me.tier, self.body(pid)?.health)?);
                        continue;
                    }
                    let patient = person.cloned().unwrap_or_else(|| me.clone());
                    let observers: Vec<&Body> = others.iter().collect();
                    let difficulty = match akind.as_str() {
                        "heal" => match patient.health {
                            45.. => 4.0,
                            20..=44 => 6.0,
                            5..=19 => 8.0,
                            _ => 10.0,
                        },
                        "defend" => 5.0,
                        "control" => person.map(|b| b.shrewd().max(b.sharp())).unwrap_or(6.0),
                        "illusion" => observers.iter().map(|b| b.sharp()).fold(5.0, f64::max),
                        _ => 6.0,
                    };
                    let mut c = self.check_once(referee, &key, score, difficulty)?;
                    if !c.degree.succeeded() && intense && self.happens_once(referee, &format!("{key}:wild"), 0.3)? {
                        c.degree = Degree::CriticalFailure;
                    }
                    let on = match (akind.as_str(), person) {
                        ("heal", None) => " on themselves".to_string(),
                        (_, Some(b)) => format!(" on {}", b.name),
                        _ => String::new(),
                    };
                    let mut line = format!("{pname} calls on {aname}{on}{how}{surge}: ");
                    let works = c.degree.succeeded();
                    line += match c.degree {
                        Degree::CriticalSuccess => "it answers fully, more than they asked of it",
                        Degree::Success => "it works",
                        Degree::Partial => "it works, but leaves them drained",
                        Degree::Failure => "nothing answers",
                        Degree::CriticalFailure => "it slips their control and turns on them",
                    };
                    line += ".";
                    match c.degree {
                        Degree::Partial => self.exert(pid, 15)?,
                        Degree::CriticalFailure => {
                            self.exert(pid, 20)?;
                            if self.harm(&me, strength * 5, strength >= 4)? == Harm::Dead {
                                line += &format!(" {pname} is killed by their own power.");
                                self.record_death()?;
                                out.player_died = true;
                            } else {
                                line += &format!(" {pname} is now {}.", after_hit(self.body(pid)?.health));
                            }
                        }
                        _ => {}
                    }
                    if works {
                        match akind.as_str() {
                            "heal" => {
                                let amount = [8, 15, 30, 60][match strength { 1 => 0, 2 => 1, 4 => 2, _ => 3 }];
                                let amount = match c.degree {
                                    Degree::CriticalSuccess => amount * 3 / 2,
                                    Degree::Partial => amount / 2,
                                    _ => amount,
                                };
                                self.tend(patient.id, amount)?;
                                line += &format!(" {} is now {}.", if patient.id == pid { pname.clone() } else { patient.name.clone() }, condition(self.body(patient.id)?.health, true));
                            }
                            "defend" => defending = true,
                            "control" => {
                                if let Some(b) = person {
                                    held.insert(b.id);
                                    line += &format!(" {} is held fast.", b.name);
                                }
                            }
                            "sense" => {
                                if let Some(l) = here {
                                    let found = self.enter(referee, l, me.sharp() + 4.0 + strength as f64, true)?;
                                    let names: Vec<String> = found.iter().filter(|r| r.state != SENSED && r.subject != "location").map(|r| r.name.clone()).collect();
                                    if !names.is_empty() {
                                        line += &format!(" It reveals: {}.", names.join(", "));
                                    } else {
                                        line += " Nothing hidden here answers it.";
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    out.lines.push(line);
                    let odds = super::referee::chance(score, difficulty);
                    if let Some(r) = self.practice(pid, &skill, growth::lesson(odds) * if foes.is_empty() { 1.0 } else { 1.5 }, false, 5)? {
                        out.lines.push(format!("{pname} has grown {r} with {aname}."));
                    }
                    self.practice(pid, "magic", growth::lesson(odds) * 0.5, false, 5)?;
                }
                "recruit" => {
                    let picked = if person.is_none() { self.pick_hand(&others, &format!("{} {}", a.how, a.target_name.clone().unwrap_or_default()))? } else { None };
                    let Some(b) = person.or(picked.as_ref()) else {
                        out.lines.push(format!("{pname} wants someone to come along, but there's nobody here to ask."));
                        continue;
                    };
                    let shift = attitude_shift(target.map(|t| t.attitude.as_str()).unwrap_or(""));
                    out.lines.push(self.recruit(referee, &key, &pname, b, ability, shift)?);
                }
                "hire" | "send" => {
                    let Some(l) = here else { continue };
                    let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default()).trim().to_string();
                    // Nobody in particular ("I look for a deckhand willing to sign on"): the
                    // likeliest person here hears the offer. Playtest 3's offers at a full inn
                    // and a busy quay found nobody at all, three times out of three.
                    let picked = if person.is_none() && a.kind == "hire" { self.pick_hand(&others, &words)? } else { None };
                    let Some(b) = person.or(picked.as_ref()) else {
                        out.lines.push(format!("{pname} wants someone for the job, but there's nobody here to {}.", if a.kind == "hire" { "hire" } else { "send" }));
                        continue;
                    };
                    out.lines.extend(self.hire_or_send(referee, &key, pid, &pname, b, l, &a.kind, &words, a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried).map(|t| t.id), ability)?);
                }
                "dismiss" => {
                    let Some(b) = person else { continue };
                    match self.dismiss_member(&pname, b.id)? {
                        Some(line) => out.lines.push(line),
                        None => out.lines.extend(self.fire_staff(&pname, b.id, pid)?),
                    }
                }
                "order" => {
                    let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                    let Some(b) = person else {
                        // Someone of theirs who isn't here to hear it (playtest 4 resolved nothing).
                        let party = self.party()?;
                        let named: Vec<&super::party::Member> = party.iter().filter(|m| super::minds::mentioned(&words, &m.name)).collect();
                        let away = if named.len() == 1 { Some(named[0]) } else if party.len() == 1 { party.first() } else { None };
                        if let Some(m) = away.filter(|m| m.status != "with") {
                            let line = if m.status == "away" { format!("{} is away on an errand and can't hear {pname}.", m.name) } else { format!("{} is waiting elsewhere and can't hear {pname}.", m.name) };
                            out.lines.push(line);
                        }
                        continue;
                    };
                    out.lines.extend(self.order_member(&pname, b.id, &words)?);
                }
                "acquire" => {
                    let Some(l) = here else { continue };
                    let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                    let place = match target {
                        Some(t) if matches!(t.kind, Kind::Here | Kind::Exit) => Some(t.id),
                        Some(t) if t.kind == Kind::Person => Some(l),
                        _ => None,
                    };
                    out.lines.push(self.acquire(referee, &key, pid, &pname, l, place, person, &words, ability)?);
                }
                "manage" => {
                    let Some(l) = here else { continue };
                    let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                    out.lines.extend(self.manage(referee, &key, pid, &pname, l, &words, ability)?);
                }
                "work" => {
                    let Some(l) = here else { continue };
                    let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                    out.lines.extend(self.work(referee, &key, pid, &pname, l, person, &words, ability, !foes.is_empty())?);
                }
                // "price": a buy the player only asked the price of (see `price_only`).
                "buy" | "price" => {
                    let Some(l) = here else { continue };
                    let ware = target.filter(|t| t.kind == Kind::Ware);
                    let vendors: Vec<&Body> = others.iter().filter(|b| !b.hostile && self.trades(b.id).ok().flatten().is_some()).collect();
                    // What they asked for, by name when they named it. Their wording only helps guess
                    // what kind of thing it is; it never becomes the thing's name.
                    let want = ware.map(|t| t.name.clone()).or_else(|| a.target_name.clone().filter(|n| !n.trim().is_empty()));
                    let said: String = intent.actions.iter().flat_map(|x| [x.target_name.clone().unwrap_or_default(), x.how.clone()]).collect::<Vec<_>>().join(" ");
                    let guessed = want.as_deref().and_then(build::guess_category).or_else(|| build::guess_category(&a.how)).or_else(|| build::guess_category(&said));
                    // Who's selling: whoever owns the thing, the person the player asked, or the
                    // vendor here who deals in it.
                    let seller: Option<&Body> = match ware.and_then(|t| t.owner) {
                        Some(o) => others.iter().find(|b| b.id == o),
                        // The only seller here sells it only if it's what they deal in, or nobody can
                        // tell what it is.
                        None => person.or_else(|| {
                            let deals = |b: &Body| guessed.is_none_or(|g| self.trades(b.id).ok().flatten().unwrap_or_default().iter().any(|t| t == g));
                            vendors.iter().copied().find(|b| deals(b)).or_else(|| if vendors.len() == 1 && guessed.is_none() { Some(vendors[0]) } else { None })
                        }),
                    };
                    let Some(seller) = seller else {
                        let name = want.unwrap_or_else(|| build::generic_name(guessed.unwrap_or("other")).into());
                        out.lines.push(format!("{pname} wants to buy {}, but nobody here is selling it.", the(&name)));
                        continue;
                    };
                    // Someone asked by name for something they don't deal in: no sale. Playtest 4
                    // paid a fishwife for a cork float and a pot of pitch and got neither.
                    if ware.is_none() {
                        let trades = self.trades(seller.id)?.unwrap_or_default();
                        // Someone with no stock list of their own (met in the story, not built as
                        // a seller) is taken at their word, as before.
                        let theirs = match guessed {
                            Some(g) => trades.is_empty() || trades.iter().any(|t| t == g),
                            None => true,
                        };
                        if !theirs {
                            let name = want.clone().unwrap_or_else(|| build::generic_name(guessed.unwrap_or("other")).into());
                            out.lines.push(format!("{pname} asks {} for {}, but {} doesn't sell that; they deal in {}.", seller.name, the(&name), seller.name, trades.join(", ")));
                            continue;
                        }
                    }
                    let (category, base, quality) = match ware {
                        Some(t) => self.item_price_basis(t.id)?,
                        None => {
                            let trades = self.trades(seller.id)?.unwrap_or_default();
                            let cat = guessed.map(String::from).or_else(|| trades.first().cloned()).unwrap_or_else(|| "other".into());
                            let base = build::base_value(&cat, "ordinary");
                            (cat, base, 50)
                        }
                    };
                    let name = want.unwrap_or_else(|| build::generic_name(&category).into());
                    let eye = me.sharp() + self.skill_bonus(pid, "look")?;
                    // A price the Codex states is the price, scams and all.
                    let stated = if ware.is_none() { self.codex_price(&name)? } else { None };
                    let quote = self.quote(referee, l, Some(seller.id), &category, base, quality, eye)?;
                    let honest = (quote.fair as f64 * (1.0 + self.greed(seller.id)? / 400.0)).round().max(1.0) as i64;
                    let caught = stated.is_none() && quote.scam && quote.noticed;
                    let asking = a.kind == "price";
                    let price = self.haggled_price(seller.id, stated.unwrap_or(if caught { honest } else { quote.asked }), true, !asking)?;
                    let base = stated.unwrap_or(base);
                    if a.kind == "price" {
                        let mut line = format!("{} asks {} for {}", seller.name, self.money(price)?, the(&name));
                        if caught {
                            line += &format!(" ({} first said {}, far more than it's worth here, and {pname} caught it)", seller.name, self.money(quote.asked)?);
                        }
                        line += &format!("; nothing is bought yet. {pname} has {}.", self.money(self.balance(self.purse(pid)?)?)?);
                        out.lines.push(line);
                        continue;
                    }
                    // Several of something in stock cost that many times as much.
                    let (count, stock) = match ware {
                        Some(t) => {
                            let stock = self.count_of(t.id)?;
                            match super::amounts::how_many(&asked(a), &t.name, stock) {
                                Said::Count(n) => (n, stock),
                                Said::All => (stock, stock),
                                Said::Nothing => (1, stock),
                            }
                        }
                        None => (1, 1),
                    };
                    let price = price.saturating_mul(count);
                    let what = if stock > 1 { some_of(&name, count, stock) } else { the(&name) };
                    let purse = self.purse(pid)?;
                    let have = self.balance(purse)?;
                    if have < price {
                        out.lines.push(format!("{pname} wants to buy {what} from {} for {}, but only has {}.", seller.name, self.money(price)?, self.money(have)?));
                        continue;
                    }
                    let till = self.purse(seller.id)?;
                    self.transfer(purse, till, price, &format!("bought {name}"))?;
                    match ware {
                        Some(t) => {
                            self.hand_over(t.id, count, To::Person(pid))?;
                        }
                        None if matches!(category.as_str(), "food" | "drink") => {
                            // A meal or a drink bought is had on the spot.
                            self.consume(pid, &category, &name)?;
                        }
                        None if !build::consumed(&category) => {
                            self.db
                                .execute(
                                    "INSERT INTO items (name, owner_id, category, value, quality) VALUES (?1, ?2, ?3, ?4, ?5)",
                                    params![name, pid, category, base, quality],
                                )
                                .map_err(err)?;
                        }
                        None => {}
                    }
                    let mut line = format!("{pname} buys {what} from {} for {}", seller.name, self.money(price)?);
                    if caught {
                        line += &format!(" ({} first asked {}, far more than it's worth here, and {pname} caught it)", seller.name, self.money(quote.asked.saturating_mul(count))?);
                    }
                    line += &format!(". {pname} has {} left.", self.money(have - price)?);
                    out.lines.push(line);
                }
                "sell" => {
                    let Some(l) = here else { continue };
                    let item = a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried).or_else(|| target.filter(|t| t.kind == Kind::Carried));
                    let Some(item) = item else { continue };
                    let (category, base, quality) = self.item_price_basis(item.id)?;
                    let vendors: Vec<&Body> = others.iter().filter(|b| !b.hostile && self.trades(b.id).ok().flatten().is_some()).collect();
                    let buyer = person.or_else(|| {
                        let deals = |b: &Body| self.trades(b.id).ok().flatten().unwrap_or_default().contains(&category);
                        vendors.iter().copied().find(|b| deals(b)).or_else(|| if vendors.len() == 1 { Some(vendors[0]) } else { None })
                    });
                    let Some(buyer) = buyer else {
                        out.lines.push(format!("{pname} wants to sell {}, but nobody here is buying.", the(&item.name)));
                        continue;
                    };
                    let fair = self.fair_price(l, &category, base, quality)?;
                    let offer = (fair as f64 * (0.65 - self.greed(buyer.id)? / 500.0)).round().max(1.0) as i64;
                    // Priced by the piece.
                    let (count, have) = self.asked_for(item.id, &item.name, &asked(a))?;
                    let what = if have > 1 { some_of(&item.name, count, have) } else { the(&item.name) };
                    let offer = self.haggled(buyer.id, offer, false)?.saturating_mul(count);
                    let till = self.purse(buyer.id)?;
                    let cash = self.balance(till)?;
                    if cash <= 0 {
                        out.lines.push(format!("{pname} offers {what} to {}, who has no money to pay for it.", buyer.name));
                        continue;
                    }
                    let paid = offer.min(cash);
                    let purse = self.purse(pid)?;
                    self.transfer(till, purse, paid, &format!("sold {}", item.name))?;
                    let stock = self.trades(buyer.id)?.is_some();
                    self.hand_over(item.id, count, if stock { To::Stock(buyer.id) } else { To::Person(buyer.id) })?;
                    if count < have {
                        self.settle_stack(item.id)?;
                    }
                    let mut line = format!("{pname} sells {what} to {} for {}", buyer.name, self.money(paid)?);
                    if paid < offer {
                        line += ", all the money they have";
                    }
                    line += &format!(". {pname} now has {}.", self.money(self.balance(purse)?)?);
                    out.lines.push(line);
                }
                kind => {
                    let Some((attempt, ok, partial, bad)) = words(kind) else { continue };
                    let observers: Vec<&Body> = others.iter().collect();
                    let sharpest = |list: &[&Body]| list.iter().map(|b| b.sharp()).fold(f64::MIN, f64::max);
                    // A hazard or trap feature this is aimed at: a real drop, current or wall.
                    let hazard: Option<i64> = match target.filter(|t| t.kind == Kind::Feature) {
                        Some(t) => self
                            .db
                            .query_row("SELECT danger FROM features WHERE id = ?1 AND kind IN ('hazard', 'trap')", params![t.id], |r| r.get(0))
                            .optional()
                            .map_err(err)?,
                        None => None,
                    };
                    let difficulty: Option<f64> = match kind {
                        "persuade" | "deceive" | "intimidate" | "bargain" => {
                            person.map(|b| b.shrewd() + attitude_shift(target.map(|t| t.attitude.as_str()).unwrap_or("")) + if b.hostile { 1.0 } else { 0.0 })
                        }
                        "sneak" | "hide" => (!observers.is_empty()).then(|| sharpest(&observers)),
                        // From someone: against them, and anyone else watching. Anything else: against
                        // whoever is around, tracked item or not. Alone, nobody can catch you.
                        "steal" => match person {
                            Some(b) => Some(b.sharp().max(if observers.len() > 1 { sharpest(&observers) - 2.0 } else { 0.0 })),
                            None => (!observers.is_empty()).then(|| sharpest(&observers)),
                        },
                        "pick" => {
                            let trap = match target.filter(|t| t.kind == Kind::Feature) {
                                Some(t) => self
                                    .db
                                    .query_row("SELECT kind, danger FROM features WHERE id = ?1", params![t.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                                    .optional()
                                    .map_err(err)?,
                                None => None,
                            };
                            Some(match trap {
                                Some((k, d)) if k == "trap" => 4.0 + d as f64,
                                _ => 7.0,
                            })
                        }
                        "flee" => (!foes.is_empty()).then(|| foes.iter().map(|b| (b.tier * 3) as f64).fold(0.0, f64::max)),
                        // Bodies doing ordinary things don't roll. Only something at stake does: a
                        // real hazard (its danger sets how hard), something aimed at, enemies at
                        // hand, or a dangerous place. Hopping off a wagon in town rolls nothing.
                        "climb" | "jump" | "swim" | "force" => match hazard {
                            Some(d) => Some(4.0 + d as f64),
                            None if target.is_some() || !foes.is_empty() || here.map(|l| self.danger_of(l)).transpose()?.unwrap_or(0) >= 3 => Some(6.0),
                            None => None,
                        },
                        _ => Some(6.0),
                    };
                    let Some(difficulty) = difficulty else { continue };
                    // The same try at the same thing again is harder each time it has failed.
                    let trying = target.filter(|_| RETRIED.contains(&kind)).map(|t| format!("tried:{kind}:{pid}:{}", t.id));
                    let before = match &trying {
                        Some(k) => self.tries_before(k, &key, &a.how)?,
                        None => 0,
                    };
                    let difficulty = difficulty + 2.0 * before.min(3) as f64;
                    let c = self.check_once(referee, &key, ability + bonus, difficulty)?;
                    if let Some(k) = &trying {
                        self.note_try(k, &key, &a.how, before, if c.degree.succeeded() { 0 } else { before + 1 })?;
                    }
                    self.exert(
                        pid,
                        match kind {
                            "flee" => 10,
                            "climb" | "jump" | "swim" | "force" => 8,
                            "sneak" | "hide" | "steal" => 2,
                            _ => 0,
                        },
                    )?;
                    let tn = tname.as_deref();
                    let lesson = self.learn_from(pid, &pname, kind, super::referee::chance(ability + bonus, difficulty), !foes.is_empty())?;
                    // Stealing a thing reads differently from stealing from someone.
                    let attempt = match (kind, person, tn) {
                        ("steal", None, Some(_)) => "tries to steal {the}",
                        ("steal", None, None) => "tries to steal something",
                        _ => attempt,
                    };
                    let again = match (before, person.is_some()) {
                        (0, _) => "",
                        (_, true) => ", after being turned down already",
                        (_, false) => ", the same way that failed before",
                    };
                    out.lines.push(format!("{pname} {}{how}{again}: {}", fill(attempt, tn), verdict(c.degree, &fill(ok, tn), &fill(partial, tn), &fill(bad, tn))));
                    // What the people who saw it now know. Getting away with it leaves no witness.
                    let place = self.place_name(here)?;
                    let everyone: Vec<i64> = observers.iter().map(|x| x.id).collect();
                    let fact = match (kind, c.degree.succeeded(), person) {
                        ("steal", false, _) => {
                            let what = match (person, tn) {
                                (Some(b), _) => format!("from {}", b.name),
                                (None, Some(t)) => the(t),
                                (None, None) => "something".into(),
                            };
                            let victim = person.map(|b| b.id).or_else(|| target.and_then(|t| t.owner));
                            Some((FactIn { kind: "theft".into(), summary: format!("{pname} was caught trying to steal {what} at {place}."), actor: Some(pid), victim, location: here, juice: 2, crime: true }, everyone.clone()))
                        }
                        ("deceive", false, Some(b)) => {
                            Some((FactIn { kind: "deceit".into(), summary: format!("{pname} lied to {} and was caught at it.", b.name), actor: Some(pid), victim: Some(b.id), location: here, juice: 1, crime: false }, vec![b.id]))
                        }
                        ("intimidate", ok, Some(b)) => Some((
                            FactIn { kind: "threat".into(), summary: format!("{pname} threatened {} at {place}.", b.name), actor: Some(pid), victim: Some(b.id), location: here, juice: if ok { 2 } else { 1 }, crime: false },
                            everyone.clone(),
                        )),
                        _ => None,
                    };
                    if let Some((f, seen)) = fact {
                        self.witnessed(&f, &seen)?;
                    }
                    out.lines.extend(lesson);
                    // What follows from it.
                    if let Some(b) = person {
                        if matches!(kind, "persuade" | "deceive" | "intimidate" | "bargain") {
                            self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                        }
                        // A haggle moves the price of the next deal with them, this turn or the next.
                        if kind == "bargain" {
                            self.set_meta(&format!("haggle:{}", b.id), c.degree.as_str())?;
                        }
                        if c.degree.succeeded() && SOCIAL.contains(&kind) {
                            out.lines.extend(self.released_by(b.id, &asked(a), &pname)?);
                        }
                    }
                    if matches!(kind, "sneak" | "hide" | "steal") && !c.degree.succeeded() {
                        for b in &observers {
                            self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                        }
                    }
                    if kind == "steal" && c.degree.succeeded() && let Some(t) = target.filter(|t| matches!(t.kind, Kind::Item | Kind::Ware)) {
                        let (n, _) = self.asked_for(t.id, &t.name, &asked(a))?;
                        self.hand_over(t.id, n, To::Person(pid))?;
                    } else if kind == "steal" && c.degree.succeeded() {
                        out.lines.extend(self.settle_theft(pid, person.map(|b| b.id), &a.how, a.target_name.as_deref())?);
                    }
                    if kind == "pick" && c.degree.succeeded() && let Some(t) = target.filter(|t| t.kind == Kind::Feature) {
                        self.db.execute("UPDATE features SET active = 0 WHERE id = ?1 AND kind = 'trap'", params![t.id]).map_err(err)?;
                    }
                    if kind == "flee" && c.degree.succeeded() {
                        fled = true;
                    }
                    // A fall only hurts where there's somewhere to fall: a hazard the world has, by
                    // how dangerous it is. Anywhere else a botched jump is just a botched jump.
                    if let (true, Some(d)) = (matches!(kind, "climb" | "jump") && c.degree == Degree::CriticalFailure, hazard.filter(|d| *d > 0)) {
                        if self.harm(&me, (5 + 3 * d as i32).min(35), true)? == Harm::Dead {
                            out.lines.push(format!("{pname} falls and is killed."));
                            if pid == player_id {
                                self.record_death()?;
                                out.player_died = true;
                            }
                        } else {
                            out.lines.push(format!("{pname} falls and is hurt, now {}.", after_hit(self.body(pid)?.health)));
                        }
                    }
                }
            }
        }

        // Then everyone who wants the player dead and knows they're there takes their swing.
        // Someone the player just started a fistfight with swings fists back.
        if !out.player_died && !fled && !knocked_out && let Some(l) = self.entity_location(pid)? {
            // Blood drawn in front of people pulls in whoever is already against the player and
            // whoever stands with the one attacked.
            if fought {
                out.lines.extend(self.rally(l, pid, focus)?);
            }
            // Companions here go for the foes first.
            out.lines.extend(self.party_fights(referee, pid, &pname, focus, l)?);
            for foe in self.others_here(l, pid)?.into_iter().filter(|b| b.hostile && b.aware && b.health > 0) {
                me = self.body(pid)?;
                fought = true;
                if held.contains(&foe.id) {
                    out.lines.push(format!("{} strains against {pname}'s hold and can't act.", foe.name));
                    continue;
                }
                // Hurt and outmatched, people stop wanting to die here.
                if let Some(line) = self.morale(referee, &foe, &me, l)? {
                    out.lines.push(line);
                    continue;
                }
                // Who they go for: their plan's choice if that one's still standing, else
                // the player or a companion.
                let at = match self.planned_target(foe.id, l)? {
                    Some(t) => t,
                    None => self.foe_target(referee, foe.id, pid, l)?,
                };
                let (edge, _) = self.stance_edges(foe.id)?;
                // An ability, when they have one and it fits the moment.
                if let Some((aname, akind, strength)) = self.foe_ability(referee, &format!("foe{}", foe.id), foe.id, foe.health)? {
                    // An ability with no real name of its own (one was once named after its
                    // holder: "Marl turns Marl on Tansy") reads as their strength.
                    let aname = if aname.trim().is_empty() || aname.trim().eq_ignore_ascii_case(foe.name.trim()) { "everything they have".to_string() } else { aname };
                    match akind.as_str() {
                        "heal" => {
                            self.tend(foe.id, [8, 15, 30, 60][match strength { 1 => 0, 2 => 1, 4 => 2, _ => 3 }])?;
                            out.lines.push(format!("{} calls on {aname}, and their wounds close; they're now {}.", foe.name, condition(self.body(foe.id)?.health, true)));
                            continue;
                        }
                        "defend" => {
                            self.add_effect(foe.id, &aname, "ward", 1)?;
                            out.lines.push(format!("{} calls on {aname} and is harder to hurt for it.", foe.name));
                            continue;
                        }
                        "attack" => {
                            let victim = self.body(at)?;
                            let mut caster = self.fighter(&foe, edge + 6)?;
                            caster.gear = strength * 2;
                            let e = referee.exchange(&caster, &self.fighter(&victim, if at == pid && defending { 10 } else { 0 })?);
                            self.exert(foe.id, 6)?;
                            let hit = self.harm(&victim, e.harm_to_defender, true)?;
                            let mut line = if e.harm_to_defender > 0 { format!("{} turns {aname} on {}, and it strikes true.", foe.name, victim.name) } else { format!("{} turns {aname} on {}, and it goes wide.", foe.name, victim.name) };
                            match hit {
                                Harm::Dead if at == pid => {
                                    line += &format!(" {pname} is killed.");
                                    out.lines.push(line);
                                    self.record_death()?;
                                    out.player_died = true;
                                    break;
                                }
                                Harm::Dead => line += &format!(" {} is killed.", victim.name),
                                Harm::Hurt | Harm::Out => line += &format!(" {} is now {}.", victim.name, after_hit(self.body(at)?.health)),
                                Harm::None => {}
                            }
                            out.lines.push(line);
                            if at == pid {
                                out.lines.extend(self.maybe_injure(referee, &format!("foe{}:ab", foe.id), pid, e.harm_to_defender)?);
                            }
                            continue;
                        }
                        _ => {}
                    }
                }
                if at != pid {
                    let mate = self.body(at)?;
                    let e = referee.exchange(&self.fighter(&foe, 0)?, &self.fighter(&mate, 0)?);
                    self.exert(foe.id, 5)?;
                    let hit = self.harm(&mate, e.harm_to_defender, true)?;
                    let back = self.harm(&foe, e.harm_to_attacker, true)?;
                    let mut line = if e.harm_to_defender > 0 { format!("{} turns on {} and lands a blow.", foe.name, mate.name) } else { format!("{} turns on {} and misses.", foe.name, mate.name) };
                    match hit {
                        Harm::Dead => line += &format!(" {} is killed.", mate.name),
                        Harm::Hurt | Harm::Out => line += &format!(" {} is now {}.", mate.name, after_hit(self.body(at)?.health)),
                        Harm::None => {}
                    }
                    if back == Harm::Dead {
                        line += &format!(" {} kills {} in return.", mate.name, foe.name);
                    }
                    out.lines.push(line);
                    continue;
                }
                let lethal = !brawlers.contains(&foe.id);
                let e = referee.exchange(&self.fighter(&foe, edge)?, &self.fighter(&me, if defending { 10 } else { 0 })?);
                self.exert(foe.id, 5)?;
                self.exert(pid, if defending { 3 } else { 5 })?;
                let us = self.harm(&me, e.harm_to_defender, lethal)?;
                let them = self.harm(&foe, e.harm_to_attacker, lethal)?;
                let scarred = if lethal { self.maybe_injure(referee, &format!("foe{}", foe.id), pid, e.harm_to_defender)? } else { None };
                let verb = if lethal { "attacks" } else { "swings at" };
                let mut line = if e.harm_to_defender > 0 { format!("{} {verb} {pname} and lands a blow.", foe.name) } else { format!("{} {verb} {pname} and misses.", foe.name) };
                match them {
                    Harm::Dead => line += &format!(" {pname} hurts {} in return, killing them.", foe.name),
                    Harm::Out => line += &format!(" {pname} hits back and knocks {} senseless.", foe.name),
                    Harm::Hurt => line += &format!(" {pname} hurts {} in return; {} is now {}.", foe.name, foe.name, after_hit(self.body(foe.id)?.health)),
                    Harm::None => {}
                }
                match us {
                    Harm::Dead => {
                        line += &format!(" {pname} is killed.");
                        out.lines.push(line);
                        self.record_death()?;
                        out.player_died = true;
                        break;
                    }
                    Harm::Out => {
                        line += &format!(" {pname} is knocked senseless.");
                        out.lines.push(line);
                        break;
                    }
                    Harm::Hurt => line += &format!(" {pname} is now {}.", after_hit(self.body(pid)?.health)),
                    Harm::None => {}
                }
                out.lines.push(line);
                out.lines.extend(scarred);
                // Holding your own against someone as strong or stronger is how people harden.
                out.lines.extend(self.hardship(pid, &pname, foe.tier, me.tier, self.body(pid)?.health)?);
            }
        }

        // A fight breaking out is a moment worth coming back to.
        // That includes a fight that found the player (walking in on enemies who know them,
        // enemies walking in): those once started already "in combat" and saved no checkpoint,
        // so Try Again rewound to somewhere the same ambush still killed them (playtest 3).
        // Deaths in a fight the player is in are the referee's to settle (delta.rs).
        // A later pass of a travelling turn adds to what the first fought; it never clears it.
        if first || fought {
            self.set_meta("fought", if fought { "1" } else { "0" })?;
        }
        if fought && (!scene.in_combat || self.meta("fight_mark")?.is_none()) {
            self.mark_checkpoint("a fight started")?;
            self.set_meta("fight_mark", "1")?;
        }
        // A fight that's over: everyone's plan for it is forgotten.
        if let Some(l) = self.entity_location(pid)? && !self.danger_lock(l)? {
            self.clear_fight_plans(l)?;
            if self.meta("fight_mark")?.is_some() {
                self.db.execute("DELETE FROM meta WHERE key = 'fight_mark'", []).map_err(err)?;
            }
        }
        // The party keeps up, wages fall due, errands come back.
        if !out.player_died {
            self.bring_party(pid)?;
            out.lines.extend(self.party_upkeep(pid, &pname)?);
        }
        self.resolve_errands(referee)?;
        self.refresh_condition(pid, &mut out)?;
        Ok(out)
    }

    /// A time skip or a meal can change this after the initial resolution.
    pub(crate) fn refresh_condition(&self, pid: i64, out: &mut Resolution) -> Result<()> {
        let now = self.body(pid)?;
        let c = condition(now.health, !out.player_died);
        let mut words: Vec<String> = [(c != "unhurt").then_some(c), if out.player_died { None } else { body::fatigue(now.stamina) }].into_iter().flatten().map(String::from).collect();
        if !out.player_died {
            words.extend(self.effect_words(pid)?);
            if let Some(d) = self.disguise()? {
                words.push(format!("disguised as {}", d.0));
            }
        }
        out.condition = (!words.is_empty()).then(|| words.join(", "));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tavern() -> (World, i64, i64, i64, i64) {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "The Drowned Lantern").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        let street = w.add_location(None, "district", "Harbor Street", 0, "story").unwrap();
        let r = w.add_route(here, street, "door", 0.01, 0).unwrap();
        w.learn("route", r, "known").unwrap();
        w.learn("location", street, "known").unwrap();
        let oda = w.add_entity("npc", "Oda", Some(here), 1).unwrap();
        w.learn("entity", oda, "known").unwrap();
        w.db.execute("INSERT INTO items (id, name, location_id) VALUES (51, 'tallow candle', ?1)", params![here]).unwrap();
        w.learn("item", 51, "known").unwrap();
        w.db.execute("INSERT INTO items (id, name, owner_id) VALUES (41, 'lockpicks', ?1)", params![p]).unwrap();
        w.set_turn("p1", "").unwrap();
        (w, p, here, street, oda)
    }

    fn local(s: &Scene, name: &str) -> i64 {
        s.things.iter().find(|t| t.name == name).unwrap().local
    }

    #[test]
    fn hopping_off_a_wagon_rolls_nothing_and_only_a_real_drop_hurts() {
        let (mut w, p, here, ..) = tavern();
        w.db.execute("UPDATE locations SET danger = 0 WHERE id = ?1", params![here]).unwrap();
        let healthy = w.body(p).unwrap().health;
        for seed in 0..60 {
            w.set_turn(&format!("hop{seed}"), "").unwrap();
            let s = w.scene().unwrap();
            let i = Intent { actions: vec![Action { kind: "jump".into(), how: "hop down from the wagon".into(), ..Default::default() }], ..Default::default() };
            let r = w.resolve_turn(&mut Referee::seeded(seed), &s, &i).unwrap();
            assert!(r.lines.is_empty(), "nothing at stake, nothing rolled: {:?}", r.lines);
        }
        assert_eq!(w.body(p).unwrap().health, healthy);
        // A real drop: a ledge the world has, aimed at. Only its critical failures hurt, by its danger.
        let ledge = w.add_feature(here, "hazard", "Crumbling Ledge", "a sheer drop to the yard below", 0, 6).unwrap();
        w.learn("feature", ledge, "known").unwrap();
        let mut fell = false;
        for seed in 0..400 {
            w.set_turn(&format!("ledge{seed}"), "").unwrap();
            let s = w.scene().unwrap();
            let i = Intent { actions: vec![Action { kind: "jump".into(), target: Some(local(&s, "Crumbling Ledge")), ..Default::default() }], ..Default::default() };
            let before = w.body(p).unwrap().health;
            let r = w.resolve_turn(&mut Referee::seeded(seed), &s, &i).unwrap();
            assert!(r.lines[0].starts_with("Wren tries to jump"), "{:?}", r.lines);
            if r.lines.iter().any(|l| l.contains("falls and is hurt")) {
                assert_eq!(before - w.body(p).unwrap().health, 23, "5 + 3 per point of danger");
                fell = true;
                break;
            }
            assert_eq!(w.body(p).unwrap().health, before, "only a critical failure hurts");
        }
        assert!(fell, "a sheer drop can still hurt");
    }

    #[test]
    fn a_walk_across_town_is_a_step_with_its_minutes_and_a_road_out_is_a_journey() {
        let mut w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Brimford", 1, "authored").unwrap();
        let inn = w.add_location(Some(town), "building", "The Sooth Candle", 1, "authored").unwrap();
        let square = w.add_location(Some(town), "square", "Market Square", 1, "authored").unwrap();
        let ferry = w.add_location(None, "landmark", "Ferry Landing", 1, "authored").unwrap();
        for r in [w.add_route(inn, square, "road", 0.3, 0).unwrap(), w.add_route(inn, ferry, "trail", 0.5, 0).unwrap()] {
            w.learn("route", r, "known").unwrap();
        }
        for l in [inn, square, ferry] {
            w.db.execute("UPDATE locations SET built = 1 WHERE id = ?1", params![l]).unwrap();
            w.learn("location", l, "known").unwrap();
        }
        let p = w.add_entity("player", "Bram", Some(inn), 2).unwrap();
        let s = w.scene().unwrap();
        assert!(!s.thing(local(&s, "Market Square")).unwrap().far, "300 m down the same town's street is a step");
        assert!(s.thing(local(&s, "Ferry Landing")).unwrap().far, "out of town is a road");
        // Named as a journey, a spot in town is still just a step.
        let mut i = Intent { travel: Some(Travel { to: None, to_name: "the market square".into(), method: "walk".into(), place: None }), ..Default::default() };
        i.normalize(&s);
        assert!(i.travel.is_none() && i.actions.iter().any(|a| a.kind == "move"), "{i:?}");
        let before = w.now().unwrap();
        w.set_turn("walk", "").unwrap();
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &i).unwrap();
        assert_eq!(w.entity_location(p).unwrap(), Some(square), "{:?}", r.lines);
        assert_eq!(w.now().unwrap() - before, 4, "300 m at a walk");
    }

    #[test]
    fn heading_for_your_own_town_is_staying_put_and_errands_happen_where_you_go() {
        let mut w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Emberfen", 1, "authored").unwrap();
        let weir = w.add_location(Some(town), "landmark", "The Weir", 1, "authored").unwrap();
        let yard = w.add_location(Some(town), "yard", "Coach Yard", 1, "authored").unwrap();
        for r in [w.add_route(weir, town, "road", 0.4, 0).unwrap(), w.add_route(weir, yard, "road", 0.3, 0).unwrap()] {
            w.learn("route", r, "known").unwrap();
        }
        for l in [town, weir, yard] {
            w.db.execute("UPDATE locations SET built = 1 WHERE id = ?1", params![l]).unwrap();
            w.learn("location", l, "known").unwrap();
        }
        let p = w.add_entity("player", "Odile", Some(weir), 2).unwrap();
        let s = w.scene().unwrap();
        // "I keep walking toward Emberfen" while standing in Emberfen never lands on its empty root.
        w.set_turn("t1", "").unwrap();
        let i = Intent { actions: vec![Action { kind: "move".into(), target: Some(local(&s, "Emberfen")), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &i).unwrap();
        assert_eq!(w.entity_location(p).unwrap(), Some(weir));
        assert!(r.lines[0].contains("already in Emberfen"), "{:?}", r.lines);
        // "I buy a hot pie at the coach yard": the step there comes before the purchase.
        let mut j = Intent {
            actions: vec![Action { kind: "buy".into(), target_name: Some("hot pie".into()), ..Default::default() }],
            travel: Some(Travel { to: None, to_name: "the coach yard".into(), method: "walk".into(), place: None }),
            ..Default::default()
        };
        j.normalize(&s);
        assert_eq!(j.actions.iter().map(|a| a.kind.as_str()).collect::<Vec<_>>(), vec!["move", "buy"], "{:?}", j.actions);
        // Talking to someone here, then going: the talk stays first.
        let oda = w.add_entity("npc", "Oda", Some(weir), 1).unwrap();
        w.learn("entity", oda, "known").unwrap();
        let s = w.scene().unwrap();
        let mut k = Intent {
            actions: vec![Action { kind: "talk".into(), target: Some(local(&s, "Oda")), ..Default::default() }],
            travel: Some(Travel { to: None, to_name: "Coach Yard".into(), method: "walk".into(), place: None }),
            ..Default::default()
        };
        k.normalize(&s);
        assert_eq!(k.actions.iter().map(|a| a.kind.as_str()).collect::<Vec<_>>(), vec!["talk", "move"]);
    }

    #[test]
    fn blood_drawn_brings_in_whoever_stands_with_the_one_attacked() {
        let (w, p, here, _, oda) = tavern();
        let darya = w.add_entity("npc", "Darya Kiln", Some(here), 2).unwrap();
        let men = w.add_entity("group", "Kiln's men", Some(here), 2).unwrap();
        w.db.execute("UPDATE entities SET count = 5 WHERE id = ?1", params![men]).unwrap();
        for e in [darya, men] {
            w.learn("entity", e, "known").unwrap();
        }
        w.db.execute("INSERT INTO items (id, name, owner_id, category, equipped) VALUES (42, 'knife', ?1, 'weapons', 1)", params![p]).unwrap();
        let s = w.scene().unwrap();
        let i = Intent { actions: vec![Action { kind: "attack".into(), target: Some(local(&s, "Darya Kiln")), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(2), &s, &i).unwrap();
        assert!(r.lines.iter().any(|l| l == "Kiln's men join the fight."), "{:?}", r.lines);
        let b = w.body(men).unwrap();
        assert!(b.hostile && b.aware, "her men are in it now");
        let o = w.body(oda).unwrap();
        assert!(!o.hostile && !o.aware, "the barkeep isn't");
    }

    #[test]
    fn sharing_a_place_word_with_a_foe_isnt_taking_their_side() {
        assert_eq!(side_words("Kiln's men"), vec!["kiln".to_string()]);
        assert!(side_words("Dock Thug").iter().all(|w| w != "dock"));
        assert!(side_words("Mill Bandits").iter().all(|w| w != "mill"));
        let (w, p, here, ..) = tavern();
        let thug = w.add_entity("npc", "Dock Thug", Some(here), 2).unwrap();
        let master = w.add_entity("npc", "Dock Master", Some(here), 2).unwrap();
        let mates = w.add_entity("group", "Thugs of the Quay", Some(here), 2).unwrap();
        for e in [thug, master, mates] {
            w.learn("entity", e, "known").unwrap();
        }
        w.db.execute("INSERT INTO items (id, name, owner_id, category, equipped) VALUES (42, 'knife', ?1, 'weapons', 1)", params![p]).unwrap();
        let s = w.scene().unwrap();
        let i = Intent { actions: vec![Action { kind: "attack".into(), target: Some(local(&s, "Dock Thug")), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(2), &s, &i).unwrap();
        let m = w.body(master).unwrap();
        assert!(!m.hostile && !m.aware, "the dock master only works there: {:?}", r.lines);
        assert!(w.body(mates).unwrap().hostile, "the thugs stand with their own: {:?}", r.lines);
    }

    #[test]
    fn words_to_someone_who_trades_can_be_a_purchase_and_nothing_more() {
        let s = Scene { speech_only: true, trades: true, ..Default::default() };
        let kinds = s.action_schema()["properties"]["kind"]["enum"].clone();
        assert!(kinds.as_array().unwrap().iter().any(|k| k == "buy"), "{kinds}");
        assert!(!kinds.as_array().unwrap().iter().any(|k| k == "attack"), "{kinds}");
        let mut i = Intent { actions: vec![Action { kind: "buy".into(), target_name: Some("bowl of stew".into()), ..Default::default() }, Action { kind: "attack".into(), ..Default::default() }], ..Default::default() };
        i.normalize(&s);
        assert_eq!(i.actions[0].kind, "buy");
        assert_eq!(i.actions[1].kind, "talk", "words are never a blow");
        // One order is one purchase, and buying from someone keeps what's bought.
        let (w, ..) = tavern();
        let mut sc = w.scene().unwrap();
        sc.trades = true;
        let oda = local(&sc, "Oda");
        let mut k = Intent {
            actions: vec![
                Action { kind: "buy".into(), target: Some(oda), target_name: Some("bowl of stew".into()), ..Default::default() },
                Action { kind: "buy".into(), target: Some(oda), target_name: Some("Oda".into()), how: "asking the price".into(), ..Default::default() },
                Action { kind: "buy".into(), target_name: Some("Bowl of Stew".into()), ..Default::default() },
            ],
            ..Default::default()
        };
        k.normalize(&sc);
        let buys: Vec<&Action> = k.actions.iter().filter(|a| a.kind == "buy").collect();
        assert_eq!(buys.len(), 1, "{:?}", k.actions);
        assert_eq!((buys[0].target, buys[0].target_name.as_deref()), (Some(oda), Some("bowl of stew")));
        // Nobody selling: the same words are only talking.
        let quiet = Scene { speech_only: true, ..Default::default() };
        let mut j = Intent { actions: vec![Action { kind: "buy".into(), target_name: Some("bowl of stew".into()), ..Default::default() }], ..Default::default() };
        j.normalize(&quiet);
        assert_eq!(j.actions[0].kind, "talk");
    }

    #[test]
    fn staying_put_is_never_a_map_request() {
        assert!(stationary("Stay put, lean in"));
        assert!(stationary("Remain here."));
        assert!(!stationary("The Lean Inn"));
    }

    #[test]
    fn only_companions_act_for_the_player_and_only_at_what_they_can_do() {
        let s = Scene { party: vec![5], ..Default::default() };
        let schema = s.action_schema();
        let shapes = schema["anyOf"].as_array().unwrap();
        assert_eq!(shapes.len(), 2);
        let kinds = |i: usize| -> Vec<String> { shapes[i]["properties"]["kind"]["enum"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().to_string()).collect() };
        assert!(kinds(0).iter().all(|k| ACTABLE.contains(&k.as_str())));
        assert!(kinds(1).iter().all(|k| !ACTABLE.contains(&k.as_str())));
        assert_eq!(kinds(0).len() + kinds(1).len(), KINDS.len());
        assert!(shapes[0]["properties"]["by"].to_string().contains('5'));
        assert_eq!(shapes[1]["properties"]["by"], json!({ "type": "null" }));
        // Nobody to send: no "by" at all.
        assert_eq!(Scene::default().action_schema()["properties"]["by"], json!({ "type": "null" }));
        // A trip goes by id only to somewhere listed (an exit or a known place); with nothing
        // listed it can only be a name. A name beside an id is null, so they can't disagree.
        assert_eq!(s.travel_schema()["anyOf"][1]["properties"]["to"], json!({ "type": "null" }));
    }

    #[test]
    fn the_scene_uses_short_unique_ids_and_the_schema_only_allows_them() {
        let (w, ..) = tavern();
        let s = w.scene().unwrap();
        let locals: Vec<i64> = s.things.iter().map(|t| t.local).collect();
        assert_eq!(locals, (1..=locals.len() as i64).collect::<Vec<_>>());
        let state: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(state["people"][0][1], "Oda");
        assert_eq!(state["carrying"][0][1], "lockpicks");
        let schema = s.schema();
        let with = &schema["properties"]["actions"]["items"]["properties"]["with"]["anyOf"][1]["enum"];
        assert_eq!(with, &json!([local(&s, "lockpicks")]));
    }

    #[test]
    fn the_interpreters_quirks_are_cleaned_up() {
        let (w, ..) = tavern();
        let s = w.scene().unwrap();
        let oda = local(&s, "Oda");
        let candle = local(&s, "tallow candle");
        let mut i = Intent::parse(&format!(
            r#"{{"actions":[{{"kind":"move","target":null,"target_name":"behind the bar","with":null,"how":"","edge":[]}},
            {{"kind":"talk","target":{oda},"target_name":"Oda","with":null,"how":"","edge":[]}},
            {{"kind":"use","target":null,"target_name":null,"with":{candle},"how":"","edge":[]}},
            {{"kind":"move","target":null,"target_name":"the harbor street","with":null,"how":"","edge":[]}}],
            "say":"","travel":null,"ooc":false,"recall":[]}}"#
        ))
        .unwrap();
        i.normalize(&s);
        assert_eq!(i.actions[0].kind, "approach", "moving inside the place isn't leaving it");
        assert_eq!(i.actions[1].target_name, None, "the id wins over the name");
        assert_eq!(i.actions[2].with, None, "the candle isn't carried");
        assert_eq!(i.actions[3].kind, "move");
        assert_eq!(i.actions[3].target, Some(local(&s, "Harbor Street")));
        // A "journey" to the next street over is a move.
        let mut j = Intent { travel: Some(Travel { to: None, to_name: "Harbor Street".into(), method: "walk".into(), place: None }), ..Default::default() };
        j.normalize(&s);
        assert!(j.travel.is_none());
        assert_eq!(j.actions[0].kind, "move");
    }

    #[test]
    fn known_places_are_picked_by_id_and_a_turn_that_stays_goes_nowhere() {
        let (w, _, here, ..) = tavern();
        // Two places that share a name in two towns, and one the player has never heard of.
        let a = w.add_location(None, "settlement", "Ashford", 0, "story").unwrap();
        let inn_a = w.add_location(Some(a), "building", "The Gull", 0, "story").unwrap();
        let b = w.add_location(None, "settlement", "Fenford", 0, "story").unwrap();
        let inn_b = w.add_location(Some(b), "building", "The Gull", 0, "story").unwrap();
        w.add_location(Some(b), "room", "Smugglers' Vault", 0, "story").unwrap();
        w.learn("location", inn_a, "known").unwrap();
        w.learn("location", inn_b, "known").unwrap();
        let s = w.scene().unwrap();
        let places: Vec<&Thing> = s.things.iter().filter(|t| t.kind == Kind::Place).collect();
        assert!(places.iter().any(|t| t.name == "Ashford") && places.iter().any(|t| t.name == "Fenford"), "every town");
        assert!(!places.iter().any(|t| t.name == "Smugglers' Vault"), "never heard of");
        assert!(!places.iter().any(|t| t.id == here || t.name == "Harbor Street"), "here and the exits are listed apart");
        let gull_b = places.iter().find(|t| t.id == inn_b).unwrap();
        assert_eq!(gull_b.attitude, "Fenford", "each with the town it's in");
        let state: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert!(state["places"].as_array().unwrap().iter().any(|p| p[0] == json!(gull_b.local) && p[2] == json!("Fenford")));
        // The schema: "goes" first, a trip by id from the places, and a place is never a target.
        let schema = s.schema();
        assert_eq!(schema["required"][0], json!("goes"));
        assert_eq!(schema["properties"]["goes"]["enum"], json!(GOES));
        let to = &schema["properties"]["travel"]["anyOf"][1]["properties"]["to"]["enum"];
        assert!(to.as_array().unwrap().contains(&json!(gull_b.local)));
        assert_eq!(schema["properties"]["travel"]["anyOf"][1]["properties"]["to_name"], json!({ "type": "null" }), "an id, so no name");
        assert_eq!(schema["properties"]["travel"]["anyOf"][2]["properties"]["to"], json!({ "type": "null" }), "a name, so no id");
        let targets = &schema["properties"]["actions"]["items"]["properties"]["target"]["anyOf"][1]["enum"];
        assert!(!targets.as_array().unwrap().contains(&json!(gull_b.local)));
        // Picked by id: the right Gull, not whichever has that name first.
        let answer = |goes: &str| Intent::parse(&format!(r#"{{"goes":"{goes}","actions":[],"travel":{{"to":{},"to_name":null,"method":"walk"}},"recall":[],"mood":"none"}}"#, gull_b.local)).unwrap();
        let mut i = answer("leaves");
        i.normalize(&s);
        let t = i.travel.as_ref().unwrap();
        assert_eq!((t.place, t.to_name.as_str()), (Some(inn_b), "The Gull"));
        // The same trip from a reading that says it stays: the smaller reading, no trip.
        let mut stay = answer("stays");
        stay.normalize(&s);
        assert!(stay.travel.is_none());
        // Somewhere they've never heard of is still a name.
        let mut new = Intent::parse(r#"{"goes":"leaves","actions":[],"travel":{"to":null,"to_name":"the old mill","method":"walk"},"recall":[],"mood":"none"}"#).unwrap();
        new.normalize(&s);
        assert_eq!(new.travel.as_ref().map(|t| (t.place, t.to_name.as_str())), Some((None, "the old mill")));
        // A turn of only dialogue can only stay.
        let mut talk = s.clone();
        talk.speech_only = true;
        assert_eq!(talk.schema()["properties"]["goes"]["enum"], json!(["stays"]));
    }

    #[test]
    fn upstairs_is_part_of_here_not_a_trip() {
        let (w, ..) = tavern();
        let s = w.scene().unwrap();
        for name in ["upstairs", "Upstairs", "my room", "the back room"] {
            let mut i = Intent { goes: "leaves".into(), travel: Some(Travel { to: None, to_name: name.into(), method: "walk".into(), place: None }), ..Default::default() };
            i.normalize(&s);
            assert!(i.travel.is_none(), "{name}");
        }
        let mut far = Intent { travel: Some(Travel { to: None, to_name: "the upstairs market in Fenford".into(), method: "walk".into(), place: None }), ..Default::default() };
        far.normalize(&s);
        assert!(far.travel.is_some(), "only the whole name is a part of here");
    }

    #[test]
    fn a_real_road_is_a_journey_not_a_step() {
        let (w, _, here, _, _) = tavern();
        // A long road out of the district, unlike the doorway to Harbor Street.
        let city = w.add_location(None, "settlement", "Grimhold", 0, "story").unwrap();
        let r = w.add_route(here, city, "road", 180.0, 7).unwrap();
        w.learn("route", r, "known").unwrap();
        w.learn("location", city, "known").unwrap();
        let s = w.scene().unwrap();
        let grimhold = local(&s, "Grimhold");
        assert!(s.thing(grimhold).unwrap().far, "a 180 km road is not a doorway");

        // "I travel to Grimhold" stays a journey, aimed at the exit's own name.
        let mut j = Intent { travel: Some(Travel { to: None, to_name: "Grimhold".into(), method: "ride".into(), place: None }), ..Default::default() };
        j.normalize(&s);
        assert_eq!(j.travel.as_ref().map(|t| t.to_name.as_str()), Some("Grimhold"), "the road keeps its journey");
        assert!(j.actions.is_empty());

        // So does "I walk the north road to Grimhold" phrased as a move at the exit.
        let mut i = Intent {
            actions: vec![Action { kind: "move".into(), target: Some(grimhold), how: "on my horse".into(), ..Default::default() }],
            ..Default::default()
        };
        i.normalize(&s);
        assert!(i.actions.iter().all(|a| a.kind != "move"), "the move doesn't teleport");
        assert_eq!(i.travel.as_ref().map(|t| t.to_name.as_str()), Some("Grimhold"));
        assert_eq!(i.travel.as_ref().unwrap().method, "", "prose isn't a travel method");
        // And the door to Harbor Street is still one step.
        let mut d = Intent { actions: vec![Action { kind: "move".into(), target: Some(local(&s, "Harbor Street")), ..Default::default() }], ..Default::default() };
        d.normalize(&s);
        assert_eq!(d.actions[0].kind, "move");
        assert!(d.travel.is_none());
    }

    #[test]
    fn a_turn_of_only_dialogue_can_only_be_talk() {
        let (w, ..) = tavern();
        let mut s = w.scene().unwrap();
        s.speech_only = true;
        let schema = s.schema();
        assert_eq!(schema["properties"]["actions"]["items"]["properties"]["kind"]["enum"], json!(SOCIAL));
        assert_eq!(schema["properties"]["travel"], json!({ "type": "null" }));
        // "We're leaving for Harbor Street. Stay out of my way, Oda." said aloud goes nowhere.
        let mut i = Intent {
            actions: vec![
                Action { kind: "move".into(), target: Some(local(&s, "Harbor Street")), ..Default::default() },
                Action { kind: "intimidate".into(), target: Some(local(&s, "Oda")), ..Default::default() },
            ],
            travel: Some(Travel { to: None, to_name: "Saltmarsh".into(), method: "walk".into(), place: None }),
            ..Default::default()
        };
        i.normalize(&s);
        assert_eq!(i.actions.iter().map(|a| a.kind.as_str()).collect::<Vec<_>>(), ["talk", "intimidate"]);
        assert_eq!(i.actions[0].target, None, "words aren't aimed at a street");
        assert_eq!(i.actions[1].target, Some(local(&s, "Oda")));
        assert!(i.travel.is_none());
    }

    #[test]
    fn moving_taking_and_dropping_change_the_world() {
        let (w, p, _, street, _) = tavern();
        let s = w.scene().unwrap();
        let mut i = Intent {
            actions: vec![
                Action { kind: "take".into(), target: Some(local(&s, "tallow candle")), ..Default::default() },
                Action { kind: "move".into(), target: Some(local(&s, "Harbor Street")), ..Default::default() },
            ],
            ..Default::default()
        };
        i.normalize(&s);
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &i).unwrap();
        assert_eq!(r.lines[0], "Wren takes the tallow candle.");
        assert!(r.lines[1].starts_with("Wren goes to Harbor Street."));
        assert_eq!(w.entity_location(p).unwrap(), Some(street));
        let owner: i64 = w.db.query_row("SELECT owner_id FROM items WHERE id = 51", [], |r| r.get(0)).unwrap();
        assert_eq!(owner, p);
    }

    #[test]
    fn coins_change_hands_and_the_dead_leave_theirs_behind() {
        let (w, p, ..) = tavern();
        let oda: i64 = w.db.query_row("SELECT id FROM entities WHERE name = 'Oda'", [], |r| r.get(0)).unwrap();
        w.transfer(crate::world::economy::WORLD_ACCOUNT, w.purse(p).unwrap(), 1000, "test").unwrap();
        let s = w.scene().unwrap();
        let mut i = Intent { actions: vec![Action { kind: "give".into(), target: Some(local(&s, "Oda")), how: "three silver for her trouble".into(), ..Default::default() }], ..Default::default() };
        i.normalize(&s);
        let start = w.balance(w.purse(p).unwrap()).unwrap();
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &i).unwrap();
        assert!(r.lines[0].starts_with("Wren gives Oda"), "{}", r.lines[0]);
        assert_eq!(start - w.balance(w.purse(p).unwrap()).unwrap(), 300);
        // Oda dies; what she had is on the floor, her coins with it, and taking them fills the purse.
        w.db.execute("UPDATE entities SET alive = 0, health = 0 WHERE id = ?1", params![oda]).unwrap();
        w.drop_belongings(oda).unwrap();
        assert_eq!(w.balance(w.purse(oda).unwrap()).unwrap(), 0);
        let s = w.scene().unwrap();
        let mut i = Intent { actions: vec![Action { kind: "take".into(), target: Some(local(&s, "Oda's coins")), ..Default::default() }], ..Default::default() };
        i.normalize(&s);
        let before = w.balance(w.purse(p).unwrap()).unwrap();
        w.resolve_turn(&mut Referee::seeded(2), &s, &i).unwrap();
        assert!(w.balance(w.purse(p).unwrap()).unwrap() >= before + 300);
        let left: i64 = w.db.query_row("SELECT COUNT(*) FROM items WHERE name = 'Oda''s coins' AND (location_id IS NOT NULL OR owner_id IS NOT NULL)", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0, "coins become money, not an item to carry");
    }

    #[test]
    fn talking_someone_around_is_a_roll_and_rerolls_keep_it() {
        let (w, ..) = tavern();
        let s = w.scene().unwrap();
        let i = Intent { actions: vec![Action { kind: "deceive".into(), target: Some(local(&s, "Oda")), how: "with a bored smile".into(), ..Default::default() }], ..Default::default() };
        let a = w.resolve_turn(&mut Referee::new(), &s, &i).unwrap();
        assert!(a.lines[0].starts_with("Wren tries to deceive Oda (with a bored smile): "), "{}", a.lines[0]);
        // The same pass of the same turn resolved again (not a later pass of a travelling turn)
        // reads the dice it already rolled.
        for _ in 0..5 {
            w.set_meta("resolved_turn", "").unwrap();
            assert_eq!(w.resolve_turn(&mut Referee::new(), &s, &i).unwrap().lines, a.lines);
        }
    }

    #[test]
    fn nothing_to_roll_against_means_no_outcome() {
        let (w, ..) = tavern();
        w.db.execute("DELETE FROM entities WHERE kind != 'player'", []).unwrap();
        let s = w.scene().unwrap();
        let i = Intent {
            actions: vec![
                Action { kind: "sneak".into(), ..Default::default() },
                Action { kind: "talk".into(), target_name: Some("the barkeep".into()), ..Default::default() },
                Action { kind: "persuade".into(), target_name: Some("the barkeep".into()), ..Default::default() },
            ],
            ..Default::default()
        };
        assert!(w.resolve_turn(&mut Referee::new(), &s, &i).unwrap().lines.is_empty());
    }

    #[test]
    fn fights_hurt_both_ways_and_can_kill_the_player() {
        let mut deaths = 0;
        for seed in 0..60 {
            let (w, p, here, ..) = tavern();
            w.db.execute("INSERT INTO items (name, owner_id, equipped) VALUES ('short knife', ?1, 1)", params![p]).unwrap();
            let brute = w.add_entity("npc", "Brannock", Some(here), 6).unwrap();
            w.learn("entity", brute, "known").unwrap();
            w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![brute]).unwrap();
            let s = w.scene().unwrap();
            assert!(s.in_combat);
            let i = Intent { actions: vec![Action { kind: "attack".into(), target: Some(local(&s, "Brannock")), ..Default::default() }], ..Default::default() };
            let r = w.resolve_turn(&mut Referee::seeded(seed), &s, &i).unwrap();
            assert!(r.lines.iter().any(|l| l.starts_with("Wren attacks Brannock")));
            if r.player_died {
                deaths += 1;
                assert!(w.fate().unwrap().dead);
                let alive: bool = w.db.query_row("SELECT alive FROM entities WHERE id = ?1", params![p], |r| r.get(0)).unwrap();
                assert!(!alive);
            }
        }
        assert!(deaths > 10, "a tier 6 brute should kill an ordinary courier often, got {deaths} of 60");
    }

    #[test]
    fn fists_knock_people_out_but_never_kill() {
        for seed in 0..80 {
            let (w, ..) = tavern();
            let s = w.scene().unwrap();
            let punch = Action { kind: "attack".into(), target: Some(local(&s, "Oda")), ..Default::default() };
            let i = Intent { actions: vec![punch; 3], ..Default::default() };
            let r = w.resolve_turn(&mut Referee::seeded(seed), &s, &i).unwrap();
            assert!(!r.player_died, "{:?}", r.lines);
            let alive: bool = w.db.query_row("SELECT alive FROM entities WHERE name = 'Oda'", [], |r| r.get(0)).unwrap();
            assert!(alive, "{:?}", r.lines);
            assert!(r.lines[0].starts_with("Wren throws a punch at Oda"), "{:?}", r.lines);
        }
    }

    #[test]
    fn stealing_with_people_around_is_a_roll_even_for_untracked_things() {
        let (w, ..) = tavern();
        let s = w.scene().unwrap();
        let i = Intent { actions: vec![Action { kind: "steal".into(), target_name: Some("tallow stub".into()), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(5), &s, &i).unwrap();
        assert!(r.lines[0].starts_with("Wren tries to steal the tallow stub: "), "{:?}", r.lines);
    }

    #[test]
    fn a_successful_theft_always_leaves_with_something() {
        let (mut took, mut later, mut caught) = (0, 0, 0);
        for seed in 0..40 {
            let (w, p, _, _, oda) = tavern();
            w.db.execute("INSERT INTO items (id, name, owner_id) VALUES (77, 'brass key', ?1)", params![oda]).unwrap();
            let s = w.scene().unwrap();
            let after = if seed % 2 == 0 { "lift the brass key off her belt" } else { "lift the letter from her apron" };
            let i = Intent { actions: vec![Action { kind: "steal".into(), target: Some(local(&s, "Oda")), how: after.into(), ..Default::default() }], ..Default::default() };
            let r = w.resolve_turn(&mut Referee::seeded(seed), &s, &i).unwrap();
            let owner: i64 = w.db.query_row("SELECT owner_id FROM items WHERE id = 77", [], |r| r.get(0)).unwrap();
            let loot = w.loot("p1", "").unwrap();
            if r.lines[0].contains("caught in the act") {
                caught += 1;
                assert!(owner == oda && loot.is_none());
            } else if seed % 2 == 0 {
                took += 1;
                assert!(owner == p && loot.is_none() && r.lines.iter().any(|l| l == "Wren now has the brass key."), "{:?}", r.lines);
            } else {
                later += 1;
                assert!(owner == oda && loot.unwrap().item == "letter");
                assert!(w.loot("p2", "").unwrap().is_none(), "only on the turn it happened");
            }
        }
        assert!(took > 0 && later > 0 && caught > 0);
    }

    #[test]
    fn getting_caught_makes_witnesses_and_getting_away_with_it_leaves_none() {
        let (mut caught, mut clean) = (0, 0);
        for seed in 0..40 {
            let (w, p, ..) = tavern();
            let s = w.scene().unwrap();
            let i = Intent { actions: vec![Action { kind: "steal".into(), target: Some(local(&s, "Oda")), ..Default::default() }], ..Default::default() };
            let r = w.resolve_turn(&mut Referee::seeded(seed), &s, &i).unwrap();
            let facts: i64 = w.db.query_row("SELECT COUNT(*) FROM facts", [], |r| r.get(0)).unwrap();
            if r.lines[0].contains("caught in the act") {
                caught += 1;
                assert_eq!(facts, 1);
                let oda: i64 = w.db.query_row("SELECT id FROM entities WHERE name = 'Oda'", [], |r| r.get(0)).unwrap();
                assert_eq!(w.knows_lines(oda, p, 3).unwrap()[0], "saw it happen: Wren was caught trying to steal from Oda at The Drowned Lantern");
            } else {
                clean += 1;
                assert_eq!(facts, 0, "{:?}", r.lines);
            }
        }
        assert!(caught > 0 && clean > 0, "caught {caught}, clean {clean}");
    }

    #[test]
    fn asking_for_the_dice_again_gets_harder_and_another_way_starts_fresh() {
        let mut w = World::in_memory().unwrap();
        w.ensure_player("Wren", "Inn").unwrap();
        let k = "tried:persuade:1:2";
        w.set_turn("m1", "").unwrap();
        assert_eq!(w.tries_before(k, "a0", "").unwrap(), 0);
        w.note_try(k, "a0", "by offering ten silver", 0, 1).unwrap();
        assert_eq!(w.tries_before(k, "a0", "by offering ten silver").unwrap(), 0, "the same action resolved over doesn't count itself");
        assert_eq!(w.tries_before(k, "a1", "").unwrap(), 1, "twice in one turn does");
        w.set_turn("m2", "").unwrap();
        assert_eq!(w.tries_before(k, "a0", "").unwrap(), 1, "the same thing asked again");
        assert_eq!(w.tries_before(k, "a0", "offering the silver once more").unwrap(), 1);
        assert_eq!(w.tries_before(k, "a0", "by swearing on her brother's grave").unwrap(), 0, "another way");
        w.note_try(k, "a0", "", 1, 0).unwrap();
        w.set_turn("m3", "").unwrap();
        assert_eq!(w.tries_before(k, "a0", "").unwrap(), 0, "it worked, so nothing is held against it");
        w.set_turn("", "").unwrap();
        w.undo(&["m2".to_string()]).unwrap();
        assert_eq!(w.tries_before(k, "a0", "").unwrap(), 1, "and undoing the turn takes that back");
        w.advance(25 * 60).unwrap();
        assert_eq!(w.tries_before(k, "a0", "").unwrap(), 0, "a day later it can be brought up again");
    }

    #[test]
    fn a_travelling_turns_second_pass_rolls_its_own_dice_and_keeps_what_the_first_settled() {
        // "I pick Oda's pocket, then head out and pick another": each half rolls its own check.
        let (mut w, ..) = tavern();
        w.set_turn("m1", "").unwrap();
        let s = w.scene().unwrap();
        let steal = Intent { actions: vec![Action { kind: "steal".into(), target: Some(local(&s, "Oda")), ..Default::default() }], ..Default::default() };
        w.resolve_turn(&mut Referee::seeded(3), &s, &steal).unwrap();
        let s = w.scene().unwrap();
        let steal = Intent { actions: vec![Action { kind: "steal".into(), target: Some(local(&s, "Oda")), ..Default::default() }], ..Default::default() };
        w.resolve_turn(&mut Referee::seeded(4), &s, &steal).unwrap();
        let keys: Vec<String> = w.db.prepare("SELECT key FROM rolls WHERE turn = 'm1' ORDER BY key").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(keys, ["a0", "p1a0"]);

        // "I go for Oda, then walk off": the fight, the rest and the turn's start stay as the first
        // pass left them.
        let (mut w, ..) = tavern();
        w.set_turn("m2", "").unwrap();
        let s = w.scene().unwrap();
        let hit = Intent { actions: vec![Action { kind: "attack".into(), target: Some(local(&s, "Oda")), ..Default::default() }], ..Default::default() };
        w.resolve_turn(&mut Referee::seeded(1), &s, &hit).unwrap();
        assert_eq!(w.meta("fought").unwrap().as_deref(), Some("1"));
        w.set_meta("rested", "1").unwrap();
        let began = w.meta("turn_began").unwrap();
        w.advance(120).unwrap();
        let s = w.scene().unwrap();
        let wait = Intent { actions: vec![Action { kind: "wait".into(), ..Default::default() }], ..Default::default() };
        w.resolve_turn(&mut Referee::seeded(2), &s, &wait).unwrap();
        assert_eq!(w.meta("fought").unwrap().as_deref(), Some("1"), "still fought");
        assert_eq!(w.meta("rested").unwrap().as_deref(), Some("1"), "still rested");
        assert_eq!(w.meta("turn_began").unwrap(), began, "the turn began when it began");

        // The next turn starts over.
        w.set_turn("m3", "").unwrap();
        w.resolve_turn(&mut Referee::seeded(5), &s, &wait).unwrap();
        assert_eq!(w.meta("resolve_pass").unwrap().as_deref(), Some("0"));
        assert_eq!(w.meta("rested").unwrap().as_deref(), Some("0"));
    }

    #[test]
    fn starting_a_fight_is_a_crime_and_the_kill_is_on_whoever_started_it() {
        let (w, p, here, _, oda) = tavern();
        w.db.execute("INSERT INTO items (name, owner_id, equipped, tier) VALUES ('long knife', ?1, 1, 3)", params![p]).unwrap();
        let s = w.scene().unwrap();
        let stab = Intent { actions: vec![Action { kind: "attack".into(), target: Some(local(&s, "Oda")), ..Default::default() }], ..Default::default() };
        let pell = w.add_entity("npc", "Pell", Some(here), 1).unwrap();
        for seed in 0..30 {
            w.resolve_turn(&mut Referee::seeded(seed), &s, &stab).unwrap();
            if !w.db.query_row("SELECT alive FROM entities WHERE id = ?1", params![oda], |r| r.get::<_, bool>(0)).unwrap() {
                break;
            }
        }
        let facts: Vec<(String, bool)> =
            w.db.prepare("SELECT kind, crime FROM facts ORDER BY id").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
        // Either she fell to the first stab (a killing) or it took several (an assault, then the
        // killing). Either way every one of them is a crime, because Wren started it.
        assert!(matches!(facts[0].0.as_str(), "assault" | "killing"), "{facts:?}");
        assert!(facts.iter().all(|(_, crime)| *crime), "{facts:?}");
        assert!(facts.iter().all(|(k, _)| k != "deed"), "fighting back doesn't make her fair game: {facts:?}");
        assert!(w.knows_lines(pell, p, 3).unwrap().iter().any(|l| l.contains("Oda")), "Pell saw it");
    }

    #[test]
    fn sleeping_moves_the_clock_heals_and_the_narration_adds_no_time_on_top() {
        let (w, p, ..) = tavern();
        w.db.execute("UPDATE entities SET health = 60, stamina = 20 WHERE id = ?1", params![p]).unwrap();
        w.set_now(22 * 60).unwrap();
        let s = w.scene().unwrap();
        let i = Intent { actions: vec![Action { kind: "rest".into(), how: "sleep till morning".into(), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &i).unwrap();
        assert_eq!(r.lines[0], "Wren sleeps until Day 2, 07:00.");
        let b = w.body(p).unwrap();
        assert!(b.health > 60 && b.stamina == 100, "{} {}", b.health, b.stamina);
        // The tracker then reads "she slept the night through" and proposes time passing: refused
        // silently, the clock already moved.
        let before = w.now().unwrap();
        let d = crate::world::delta::parse(r#"{"changes":[{"op":"time","minutes":480,"quote":"Wren sleeps"}]}"#).unwrap();
        w.apply_deltas(&d, "Wren sleeps until morning.").unwrap().unwrap();
        assert_eq!(w.now().unwrap(), before);
    }

    #[test]
    fn an_ambush_is_a_checkpoint_too() {
        let (mut w, _p, here, ..) = tavern();
        let brute = w.add_entity("npc", "Brannock", Some(here), 2).unwrap();
        w.learn("entity", brute, "known").unwrap();
        // They were already on the player when the turn began: the scene starts in combat.
        w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![brute]).unwrap();
        let s = w.scene().unwrap();
        assert!(s.in_combat);
        let i = Intent { actions: vec![Action { kind: "talk".into(), target: Some(local(&s, "Brannock")), ..Default::default() }], ..Default::default() };
        w.resolve_turn(&mut Referee::seeded(3), &s, &i).unwrap();
        assert_eq!(w.fate().unwrap().checkpoint.as_deref(), Some("p1"), "Try Again can go back to before the ambush");
        // The next round of the same fight isn't a new checkpoint.
        w.set_turn("p2", "").unwrap();
        let s = w.scene().unwrap();
        if s.in_combat {
            w.resolve_turn(&mut Referee::seeded(4), &s, &i).unwrap();
            assert_eq!(w.fate().unwrap().checkpoint.as_deref(), Some("p1"));
        }
    }

    #[test]
    fn no_resting_with_enemies_at_hand_and_wounds_can_be_tended() {
        let (w, p, here, ..) = tavern();
        let brute = w.add_entity("npc", "Brute", Some(here), 2).unwrap();
        w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![brute]).unwrap();
        let s = w.scene().unwrap();
        let rest = Intent { actions: vec![Action { kind: "rest".into(), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &rest).unwrap();
        assert_eq!(r.lines[0], "Wren can't rest with enemies at hand.");
        w.db.execute("DELETE FROM entities WHERE id = ?1", params![brute]).unwrap();
        w.db.execute("UPDATE entities SET health = 50 WHERE id = ?1", params![p]).unwrap();
        let s = w.scene().unwrap();
        let treat = Intent { actions: vec![Action { kind: "treat".into(), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(3), &s, &treat).unwrap();
        assert!(r.lines[0].starts_with("Wren tends their own wounds"), "{:?}", r.lines);
    }

    #[test]
    fn badly_hurt_foes_can_break_and_run_or_beg() {
        let mut broke = 0;
        for seed in 0..40 {
            let (w, p, here, ..) = tavern();
            w.db.execute("UPDATE entities SET tier = 5 WHERE id = ?1", params![p]).unwrap();
            let thug = w.add_entity("npc", "Thug", Some(here), 2).unwrap();
            w.db.execute("UPDATE entities SET hostile = 1, aware = 1, health = 25 WHERE id = ?1", params![thug]).unwrap();
            let s = w.scene().unwrap();
            let wait = Intent { actions: vec![Action { kind: "defend".into(), ..Default::default() }], ..Default::default() };
            let r = w.resolve_turn(&mut Referee::seeded(seed), &s, &wait).unwrap();
            if r.lines.iter().any(|l| l.contains("flees toward") || l.contains("begs for mercy")) {
                broke += 1;
                assert!(!r.lines.iter().any(|l| l.starts_with("Thug attacks")), "a foe who breaks doesn't also strike");
            }
        }
        assert!(broke > 15, "an outclassed, badly hurt thug usually breaks: {broke}/40");
    }

    fn cast_ember(mood: &str, seed: u64) -> (Resolution, World, i64) {
        let (w, p, ..) = tavern();
        w.db.execute("INSERT INTO abilities (entity_id, name, kind, fuel, power) VALUES (?1, 'Ember', 'other', 'furious', 'moderate')", params![p]).unwrap();
        let s = w.scene().unwrap();
        let i = Intent { actions: vec![Action { kind: "ability".into(), with: Some(local(&s, "Ember")), ..Default::default() }], mood: mood.into(), ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(seed), &s, &i).unwrap();
        (r, w, p)
    }

    #[test]
    fn magic_answers_the_feeling_that_fuels_it_and_fear_chokes_it() {
        let works = |mood: &str| {
            (0..80)
                .filter(|&seed| {
                    let line = cast_ember(mood, seed).0.lines.swap_remove(0);
                    line.contains("it works") || line.contains("answers fully")
                })
                .count()
        };
        let (furious, afraid) = (works("furious"), works("afraid"));
        assert!(furious > afraid + 15, "furious {furious}/80, afraid {afraid}/80");
        let (r, ..) = cast_ember("furious", 1);
        assert!(r.lines[0].contains("fury feeding it"), "{:?}", r.lines);
        let (r, ..) = cast_ember("afraid", 1);
        assert!(r.lines[0].contains("fear getting in the way"), "{:?}", r.lines);
        // A mood the player didn't show isn't one they have.
        let (r, w, _) = cast_ember("none", 1);
        assert_eq!(w.mood().unwrap(), "steady");
        assert!(!r.lines[0].contains("feeding it"));
    }

    #[test]
    fn wild_feelings_can_turn_magic_on_its_caster() {
        let backfired = (0..120).filter(|&seed| cast_ember("desperate", seed).0.lines[0].contains("turns on them")).count();
        assert!(backfired > 0, "desperate magic sometimes backfires");
        let calm = (0..120).filter(|&seed| cast_ember("calm", seed).0.lines[0].contains("turns on them")).count();
        assert!(backfired > calm, "and more often than calm magic: {backfired} vs {calm}");
    }

    #[test]
    fn training_under_someone_better_beats_training_alone_and_enemies_stop_it() {
        let (w, p, here, _, _) = tavern();
        let master = w.add_entity("npc", "Sera", Some(here), 6).unwrap();
        w.db.execute("UPDATE entities SET detail = 'a retired sword master' WHERE id = ?1", params![master]).unwrap();
        w.learn("entity", master, "known").unwrap();
        let s = w.scene().unwrap();
        let alone = Intent { actions: vec![Action { kind: "train".into(), how: "sword forms for two hours".into(), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &alone).unwrap();
        assert!(r.lines[0].starts_with("Wren trains at melee for 2 hours"), "{:?}", r.lines);
        let solo: f64 = w.db.query_row("SELECT practice FROM skills WHERE entity_id = ?1 AND skill = 'melee'", params![p], |r| r.get(0)).unwrap();
        let taught = Intent { actions: vec![Action { kind: "train".into(), target: Some(local(&s, "Sera")), how: "sword drills for two hours".into(), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &taught).unwrap();
        assert!(r.lines[0].contains("under Sera"), "{:?}", r.lines);
        let both: f64 = w.db.query_row("SELECT practice FROM skills WHERE entity_id = ?1 AND skill = 'melee'", params![p], |r| r.get(0)).unwrap();
        assert!(both - solo > solo, "a master teaches faster: alone {solo}, with Sera {}", both - solo);
        let brute = w.add_entity("npc", "Brute", Some(here), 2).unwrap();
        w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![brute]).unwrap();
        let s = w.scene().unwrap();
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &alone).unwrap();
        assert_eq!(r.lines[0], "Wren can't train with enemies at hand.");
    }

    #[test]
    fn a_turn_is_undone_with_its_message() {
        let (mut w, p, here, ..) = tavern();
        let s = w.scene().unwrap();
        let i = Intent { actions: vec![Action { kind: "move".into(), target: Some(local(&s, "Harbor Street")), ..Default::default() }], ..Default::default() };
        w.resolve_turn(&mut Referee::seeded(2), &s, &i).unwrap();
        w.set_turn("", "").unwrap();
        w.undo(&["p1".to_string()]).unwrap();
        assert_eq!(w.entity_location(p).unwrap(), Some(here));
        assert_eq!(w.stored_roll("a0").unwrap().map(|c| c.roll), None);
    }

    #[test]
    fn the_note_has_the_outcome_and_the_players_condition() {
        let r = Resolution { lines: vec!["Wren takes the candle.".into()], condition: Some("wounded".into()), player_died: false };
        assert_eq!(r.note("Wren"), "<outcome>\nWren takes the candle.\n</outcome>\n<condition>Wren: wounded</condition>");
        assert_eq!(Resolution::default().note("Wren"), "");
    }

    #[test]
    fn shopping_moves_money_and_goods() {
        let (mut w, p, _, _, oda) = tavern();
        w.db.execute("INSERT INTO vendors (entity_id, trades) VALUES (?1, '[\"drink\", \"luxury\"]')", params![oda]).unwrap();
        w.db.execute("INSERT INTO items (id, name, owner_id, category, value, for_sale) VALUES (70, 'bottle of rum', ?1, 'drink', 40, 1)", params![oda]).unwrap();
        let purse = w.purse(p).unwrap();
        w.transfer(super::super::economy::WORLD_ACCOUNT, purse, 1000, "test").unwrap();
        let till = w.purse(oda).unwrap();
        w.transfer(super::super::economy::WORLD_ACCOUNT, till, 500, "test").unwrap();
        let s = w.scene().unwrap();
        let rum = local(&s, "bottle of rum");
        assert_eq!(s.thing(rum).unwrap().kind, Kind::Ware);
        let mut i = Intent {
            actions: vec![
                Action { kind: "buy".into(), target: Some(rum), ..Default::default() },
                Action { kind: "buy".into(), target_name: Some("a pint of ale".into()), ..Default::default() },
                Action { kind: "sell".into(), with: Some(local(&s, "lockpicks")), ..Default::default() },
            ],
            ..Default::default()
        };
        i.normalize(&s);
        let r = w.resolve_turn(&mut Referee::seeded(5), &s, &i).unwrap();
        assert!(r.lines[0].starts_with("Wren buys the bottle of rum from Oda for"), "{:?}", r.lines);
        assert!(r.lines[1].contains("pint of ale"), "{:?}", r.lines);
        assert!(r.lines[2].starts_with("Wren sells the lockpicks to Oda"), "{:?}", r.lines);
        let owner: i64 = w.db.query_row("SELECT owner_id FROM items WHERE id = 70", [], |r| r.get(0)).unwrap();
        assert_eq!(owner, p);
        let ales: i64 = w.db.query_row("SELECT COUNT(*) FROM items WHERE name LIKE '%ale%'", [], |r| r.get(0)).unwrap();
        assert_eq!(ales, 0, "a drink is drunk, not carried");
        let picks: i64 = w.db.query_row("SELECT owner_id FROM items WHERE id = 41", [], |r| r.get(0)).unwrap();
        assert_eq!(picks, oda);
        let total = w.balance(purse).unwrap() + w.balance(till).unwrap();
        assert_eq!(total, 1500, "money only changes hands");
        // Undoing the turn puts every coin and item back.
        w.undo(&["p1".to_string()]).unwrap();
        assert_eq!(w.balance(purse).unwrap(), 0, "the test money was given in the same turn");
    }

    #[test]
    fn you_cant_spend_what_you_dont_have() {
        let (w, _, _, _, oda) = tavern();
        w.db.execute("INSERT INTO vendors (entity_id, trades) VALUES (?1, '[\"drink\"]')", params![oda]).unwrap();
        let s = w.scene().unwrap();
        let mut i = Intent { actions: vec![Action { kind: "buy".into(), target_name: Some("ale".into()), ..Default::default() }], ..Default::default() };
        i.normalize(&s);
        let r = w.resolve_turn(&mut Referee::seeded(5), &s, &i).unwrap();
        assert!(r.lines[0].contains("but only has"), "{:?}", r.lines);
    }

    #[test]
    fn words_are_talk_to_whoever_was_named() {
        let (w, ..) = tavern();
        let mut s = w.scene().unwrap();
        s.spoke = true;
        s.addressed = s.find_addressee("\"Oda, a word.\"");
        assert_eq!(s.addressed, Some(local(&s, "Oda")));
        let mut i = Intent::default();
        i.normalize(&s);
        assert_eq!(i.actions.len(), 1);
        assert_eq!(i.actions[0].kind, "talk");
        assert_eq!(i.actions[0].target, Some(local(&s, "Oda")));
    }

    #[test]
    fn a_pinned_choice_survives_a_new_scene() {
        let (w, _, here, _, _) = tavern();
        let s = w.scene().unwrap();
        let i = Intent {
            actions: vec![Action { kind: "take".into(), target: Some(local(&s, "tallow candle")), ..Default::default() }],
            ..Default::default()
        };
        let pinned = s.pin(&i);
        // Someone new arrives and every short id shifts.
        let pell = w.add_entity("npc", "Pell", Some(here), 2).unwrap();
        w.learn("entity", pell, "known").unwrap();
        let s2 = w.scene().unwrap();
        let back = s2.unpin(&pinned);
        assert_eq!(back.actions[0].target, Some(local(&s2, "tallow candle")));
        assert_ne!(local(&s, "tallow candle"), local(&s2, "tallow candle"));
    }

    #[test]
    fn a_choice_only_searches_when_its_words_do() {
        let (w, ..) = tavern();
        let s = w.scene().unwrap();
        let kept = |text: &str| {
            let mut i = Intent { actions: vec![Action { kind: "search".into(), ..Default::default() }, Action { kind: "talk".into(), ..Default::default() }], ..Default::default() };
            i.check_choice(&s, text);
            i.actions.iter().any(|a| a.kind == "search")
        };
        for yes in ["Search the cellar.", "I check behind the barrels.", "Look for another way out.", "Rummage through the crates.", "I'm examining the wall."] {
            assert!(kept(yes), "{yes}");
        }
        for no in ["Offer the ferryman a seat.", "“Search the cellar,” I tell her.", "Lean closer and say nothing."] {
            assert!(!kept(no), "{no}");
        }
    }

    #[test]
    fn only_words_that_could_be_a_deal_are_read_again() {
        let thing = |kind: Kind, name: &str| Thing { local: 1, kind, id: 1, name: name.into(), attitude: String::new(), qty: 1, equipped: false, far: false, owner: None };
        let s = Scene { trades: true, things: vec![thing(Kind::Ware, "smoked eel"), thing(Kind::Carried, "brass sextant")], ..Default::default() };
        let read = |t: &str| may_be_deal(&[t.to_string()], &s);
        for yes in [
            "Two of those, please, and whatever's hot.", "The usual.", "Stew, bread and a corner table.", "Deal.", "Who's buying the first round?", "I'll have what he's having tonight, thanks.",
            "Is that eel as good as it smells from the street outside?", "Would you look at this sextant and tell me who made it?", "Would you guard my wagon as far as Fenford this week?", "Fill it to the top, and one for the captain too.",
            "Keep the rest for yourself, you look like you could use it.", "Any chance of a bed under this roof before the storm breaks?",
        ] {
            assert!(read(yes), "{yes}");
        }
        for no in ["What do you make of the captain by the fire? He hasn't stopped staring.", "Has anyone been asking after a courier since the storm broke?", "Do you know where the harbor master went after the bells rang?"] {
            assert!(!read(no), "{no}");
        }
    }

    #[test]
    fn asking_a_price_buys_nothing() {
        assert!(price_only("I ask the innkeeper what a loft bed costs for the night."));
        assert!(price_only("At the fish market I ask the market keeper what it would cost to rent the empty pitch by the weighbeam for a fortnight, and whether I can take it from today."));
        assert!(price_only("\"How much for the rope?\""));
        assert!(!price_only("I'll take a loft bed for the night."));
        assert!(!price_only("How much for the rope? I'll take it."));
        assert!(!price_only("I pay my tab and go buy a coil of rope at the chandler's."));
        let mut i = Intent { actions: vec![Action { kind: "buy".into(), ..Default::default() }, Action { kind: "acquire".into(), ..Default::default() }], ..Default::default() };
        i.hold_price_questions("I ask what a bed costs.");
        assert_eq!(i.actions.iter().map(|a| a.kind.as_str()).collect::<Vec<_>>(), vec!["price"]);
    }

    #[test]
    fn a_price_question_gets_the_engines_price_and_keeps_the_purse() {
        let (w, p, here, ..) = tavern();
        w.add_settlement(here, 2, 2).unwrap();
        let keeper = w.add_entity("npc", "Harlen", Some(here), 1).unwrap();
        w.learn("entity", keeper, "known").unwrap();
        w.db.execute("UPDATE entities SET detail = 'Runs the inn and lets beds.' WHERE id = ?1", params![keeper]).unwrap();
        w.db.execute("INSERT INTO vendors (entity_id, trades) VALUES (?1, '[\"lodging\"]')", params![keeper]).unwrap();
        w.transfer(0, w.purse(p).unwrap(), 500, "coins").unwrap();
        let before = w.balance(w.purse(p).unwrap()).unwrap();
        let s = w.scene().unwrap();
        let mut i = Intent { actions: vec![Action { kind: "buy".into(), target: Some(local(&s, "Harlen")), target_name: Some("loft bed".into()), ..Default::default() }], ..Default::default() };
        i.normalize(&s);
        i.hold_price_questions("I ask the innkeeper what a loft bed costs for the night.");
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &i).unwrap();
        assert!(r.lines.iter().any(|l| l.starts_with("Harlen asks")), "{:?}", r.lines);
        assert_eq!(w.balance(w.purse(p).unwrap()).unwrap(), before);
    }

    #[test]
    fn a_price_asked_as_talk_is_still_the_engines_price_and_the_codex_sets_it() {
        assert_eq!(price_subject("\"What does the loft bunk cost?\" I ask Tammo.").as_deref(), Some("loft bunk"));
        assert_eq!(price_subject("How much for a private room?").as_deref(), Some("private room"));
        assert_eq!(price_subject("I ask the price of a cork float.").as_deref(), Some("cork float"));
        assert_eq!(price_subject("How much is this?"), None);
        let (mut w, p, here, ..) = tavern();
        w.add_settlement(here, 2, 2).unwrap();
        let keeper = w.add_entity("npc", "Tammo", Some(here), 1).unwrap();
        w.learn("entity", keeper, "known").unwrap();
        w.db.execute("INSERT INTO vendors (entity_id, trades) VALUES (?1, '[\"lodging\", \"food\"]')", params![keeper]).unwrap();
        w.db.execute("INSERT INTO codex (entry, keywords, description) VALUES ('c1', 'Half Tide', 'The Half Tide is the inn on the quay. A loft bunk is three coppers a night; a private room is one silver.')", []).unwrap();
        assert_eq!(w.codex_price("loft bunk").unwrap(), Some(3));
        assert_eq!(w.codex_price("private room").unwrap(), Some(100));
        assert_eq!(w.codex_price("cork float").unwrap(), None);
        w.transfer(0, w.purse(p).unwrap(), 500, "coins").unwrap();
        let before = w.balance(w.purse(p).unwrap()).unwrap();
        let s = w.scene().unwrap();
        let text = "\"What does the loft bunk cost?\" I ask Tammo.";
        let mut i = Intent { actions: vec![Action { kind: "talk".into(), target: Some(local(&s, "Tammo")), ..Default::default() }], ..Default::default() };
        i.normalize(&s);
        i.hold_price_questions(text);
        assert_eq!(i.actions.iter().map(|a| a.kind.as_str()).collect::<Vec<_>>(), vec!["talk", "price"]);
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &i).unwrap();
        assert!(r.lines.iter().any(|l| l.starts_with("Tammo asks 3 copper for the loft bunk")), "{:?}", r.lines);
        assert_eq!(w.balance(w.purse(p).unwrap()).unwrap(), before);
        // Taking it charges what the Codex says, and the bunk is a bed for the night, not a thing.
        w.set_turn("p2", "").unwrap();
        let buy = Intent { actions: vec![Action { kind: "buy".into(), target: Some(local(&s, "Tammo")), target_name: Some("loft bunk".into()), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &buy).unwrap();
        assert!(r.lines.iter().any(|l| l.contains("for 3 copper")), "{:?}", r.lines);
        assert_eq!(w.balance(w.purse(p).unwrap()).unwrap(), before - 3);
    }

    #[test]
    fn a_seller_sells_only_what_they_deal_in_and_a_stall_is_a_holding() {
        let (w, p, here, ..) = tavern();
        w.add_settlement(here, 2, 2).unwrap();
        let wife = w.add_entity("npc", "Fishwife", Some(here), 1).unwrap();
        w.learn("entity", wife, "known").unwrap();
        w.db.execute("INSERT INTO vendors (entity_id, trades) VALUES (?1, '[\"food\"]')", params![wife]).unwrap();
        w.transfer(0, w.purse(p).unwrap(), 500, "coins").unwrap();
        let before = w.balance(w.purse(p).unwrap()).unwrap();
        let s = w.scene().unwrap();
        for (thing, by) in [("spare cork float", None), ("small pot of pitch", Some(local(&s, "Fishwife")))] {
            let i = Intent { actions: vec![Action { kind: "buy".into(), target: by, target_name: Some(thing.into()), ..Default::default() }], ..Default::default() };
            let r = w.resolve_turn(&mut Referee::seeded(1), &s, &i).unwrap();
            assert!(!r.lines.iter().any(|l| l.contains(" buys ")), "{thing}: {:?}", r.lines);
        }
        assert_eq!(w.balance(w.purse(p).unwrap()).unwrap(), before, "no coins for nothing");
        let mut i = Intent { actions: vec![Action { kind: "buy".into(), target_name: Some("the empty stall on the west side".into()), how: "rent it at the rate she names".into(), ..Default::default() }], ..Default::default() };
        i.hold_price_questions("I rent the empty stall on the west side, paying the rate she names.");
        assert_eq!(i.actions[0].kind, "acquire");
        assert!(!property_deal("a loft bunk for the night", ""));
        assert!(!property_deal("a small pot of pitch", ""));
        assert!(property_deal("a pitch at the market", ""));
    }

    #[test]
    fn an_ability_id_is_never_used_as_an_item() {
        // Ids of items and abilities are counted apart: Wren's Ember and Oda's loaf share 77.
        let (w, p, _, _, oda) = tavern();
        w.db.execute("INSERT INTO items (id, name, owner_id) VALUES (77, 'loaf of bread', ?1)", params![oda]).unwrap();
        w.db.execute("INSERT INTO abilities (id, entity_id, name, kind, fuel, power) VALUES (77, ?1, 'Ember', 'other', 'furious', 'moderate')", params![p]).unwrap();
        let s = w.scene().unwrap();
        let ember = local(&s, "Ember");
        for kind in ["use", "drop", "give", "equip"] {
            let target = (kind == "give").then(|| local(&s, "Oda"));
            let i = Intent { actions: vec![Action { kind: kind.into(), target, with: Some(ember), ..Default::default() }], ..Default::default() };
            w.resolve_turn(&mut Referee::seeded(1), &s, &i).unwrap();
            let (owner, place, equipped): (Option<i64>, Option<i64>, bool) =
                w.db.query_row("SELECT owner_id, location_id, equipped FROM items WHERE id = 77", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
            assert_eq!((owner, place, equipped), (Some(oda), None, false), "{kind}");
        }
    }

    #[test]
    fn goods_named_after_a_place_are_still_goods() {
        for goods in ["pint of house ale", "eggs from the farm", "cottage cheese", "field mushrooms", "rope at the shop", "the shop's best rope", "a jar of farm honey"] {
            assert!(!property_deal(goods, "buy it"), "{goods}");
        }
        for place in ["the empty stall", "a house", "the empty stall on the west side", "the old cottage by the mill", "a plot of land", "the baker's shop", "two sheds"] {
            assert!(property_deal(place, "buy it"), "{place}");
        }
        assert!(property_deal("", "buy the old cottage by the mill"));
        assert!(!property_deal("", "buy eggs from the farm"));
        assert!(property_deal("a corner of the market", "rent it by the week"));
        assert!(!property_deal("a corner of the market", "stand there a while"));
        assert!(!property_deal("a house room", "for the night"), "lodging is lodging");
    }

    #[test]
    fn an_attack_at_no_one_finds_the_enemy_or_nobody() {
        let (mut w, _p, here, ..) = tavern();
        let s = w.scene().unwrap();
        let swing = Intent { actions: vec![Action { kind: "attack".into(), how: "finish whatever is still coming at me".into(), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(2), &s, &swing).unwrap();
        assert!(r.lines.iter().any(|l| l.contains("nobody here is fighting them")), "{:?}", r.lines);
        let cutter = w.add_entity("npc", "Cutter", Some(here), 1).unwrap();
        w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![cutter]).unwrap();
        w.learn("entity", cutter, "known").unwrap();
        w.set_turn("p2", "").unwrap();
        let s = w.scene().unwrap();
        let r = w.resolve_turn(&mut Referee::seeded(2), &s, &swing).unwrap();
        assert!(r.lines.iter().any(|l| l.contains("Cutter")), "the one still fighting: {:?}", r.lines);
    }

    #[test]
    fn an_offer_to_nobody_in_particular_reaches_someone_here() {
        let (w, _p, here, ..) = tavern();
        let lad = w.add_entity("npc", "Tam", Some(here), 1).unwrap();
        w.db.execute("UPDATE entities SET detail = 'A young deckhand between boats.' WHERE id = ?1", params![lad]).unwrap();
        w.learn("entity", lad, "known").unwrap();
        let others = w.others_here(here, w.player().unwrap().unwrap()).unwrap();
        let b = w.pick_hand(&others, "a young deckhand to work my boat for a silver a day").unwrap().unwrap();
        assert_eq!(b.name, "Tam", "the one the offer describes");
        let s = w.scene().unwrap();
        let i = Intent { actions: vec![Action { kind: "hire".into(), how: "a deckhand for a silver a day".into(), ..Default::default() }], ..Default::default() };
        let r = w.resolve_turn(&mut Referee::seeded(5), &s, &i).unwrap();
        assert!(!r.lines.iter().any(|l| l.contains("nobody here")), "{:?}", r.lines);
    }

    #[test]
    fn asking_a_price_keeps_the_haggle_for_the_purchase() {
        let (w, _, _, _, oda) = tavern();
        w.set_meta(&format!("haggle:{oda}"), Degree::Success.as_str()).unwrap();
        assert_eq!(w.haggled_price(oda, 100, true, false).unwrap(), 90, "the price asked feels the haggle");
        assert_eq!(w.haggled(oda, 100, true).unwrap(), 90, "and it's still there for the purchase");
        assert_eq!(w.haggled(oda, 100, true).unwrap(), 100, "once");
    }

    fn does(kind: &str, with: Option<i64>, target: Option<i64>, how: &str) -> Intent {
        Intent { actions: vec![Action { kind: kind.into(), with, target, how: how.into(), ..Default::default() }], ..Default::default() }
    }

    fn held(w: &World, owner: i64, name: &str) -> i64 {
        w.db.query_row("SELECT COALESCE(SUM(quantity), 0) FROM items WHERE owner_id = ?1 AND name = ?2", params![owner, name], |r| r.get(0)).unwrap()
    }

    #[test]
    fn part_of_a_stack_changes_hands_and_the_rest_stays() {
        let (mut w, p, here, _, oda) = tavern();
        w.db.execute("INSERT INTO items (id, name, owner_id, quantity, category, value) VALUES (60, 'healing potion', ?1, 5, 'medicine', 100)", params![p]).unwrap();
        let act = |w: &mut World, turn: &str, i: &dyn Fn(&Scene) -> Intent| {
            w.set_turn(turn, "").unwrap();
            let s = w.scene().unwrap();
            w.resolve_turn(&mut Referee::seeded(1), &s, &i(&s)).unwrap()
        };
        let r = act(&mut w, "p1", &|s| does("give", Some(local(s, "healing potion")), Some(local(s, "Oda")), "two healing potions"));
        assert_eq!((held(&w, p, "healing potion"), held(&w, oda, "healing potion")), (3, 2), "{:?}", r.lines);
        // What the engine gave, the reading of the narration doesn't give again.
        let again = crate::world::delta::parse(&format!(r#"{{"changes":[{{"op":"give","from":"player","to":{oda},"item_id":60,"quote":"hands Oda two of the potions"}}]}}"#)).unwrap();
        assert!(w.validate_as(&again, "Wren hands Oda two of the potions.", false).unwrap().len() == 1);
        // Dropped in plain sight, where it can be picked up again.
        act(&mut w, "p2", &|s| does("drop", None, Some(local(s, "healing potion")), "one potion on the table"));
        assert_eq!(held(&w, p, "healing potion"), 2);
        let s = w.scene().unwrap();
        let lying = s.things.iter().find(|t| t.kind == Kind::Item && t.name == "healing potion").expect("seen lying there").local;
        act(&mut w, "p3", &|_| does("take", None, Some(lying), ""));
        assert_eq!(held(&w, p, "healing potion"), 3);
        let on_ground: i64 = w.db.query_row("SELECT COUNT(*) FROM items WHERE location_id = ?1 AND name = 'healing potion'", params![here], |r| r.get(0)).unwrap();
        assert_eq!(on_ground, 0);
        // With no number said, it's all of them.
        act(&mut w, "p4", &|s| does("give", Some(local(s, "healing potion")), Some(local(s, "Oda")), "with a smile"));
        assert_eq!((held(&w, p, "healing potion"), held(&w, oda, "healing potion")), (0, 5));
    }

    #[test]
    fn a_stack_sold_or_bought_is_paid_for_by_the_piece() {
        let price = |how: &str| {
            let (w, p, here, _, oda) = tavern();
            w.add_settlement(here, 2, 2).unwrap();
            w.db.execute("INSERT INTO vendors (entity_id, trades) VALUES (?1, '[\"weapons\"]')", params![oda]).unwrap();
            w.transfer(0, w.purse(oda).unwrap(), 1_000_000, "till").unwrap();
            w.db.execute("INSERT INTO items (id, name, owner_id, quantity, category, value) VALUES (60, 'throwing knife', ?1, 6, 'weapons', 1000)", params![p]).unwrap();
            let before = w.balance(w.purse(p).unwrap()).unwrap();
            let s = w.scene().unwrap();
            w.resolve_turn(&mut Referee::seeded(1), &s, &does("sell", Some(local(&s, "throwing knife")), Some(local(&s, "Oda")), how)).unwrap();
            (w.balance(w.purse(p).unwrap()).unwrap() - before, held(&w, p, "throwing knife"), held(&w, oda, "throwing knife"))
        };
        let one = price("one throwing knife");
        assert_eq!((one.1, one.2), (5, 1));
        assert_eq!(price("three throwing knives"), (one.0 * 3, 3, 3));
        assert_eq!(price("all of them"), (one.0 * 6, 0, 6));

        let cost = |how: &str| {
            let (w, p, here, _, oda) = tavern();
            w.add_settlement(here, 2, 2).unwrap();
            w.db.execute("INSERT INTO vendors (entity_id, trades) VALUES (?1, '[\"tools\"]')", params![oda]).unwrap();
            w.transfer(0, w.purse(p).unwrap(), 1_000_000, "coins").unwrap();
            w.db.execute("INSERT INTO items (id, name, owner_id, quantity, category, value, for_sale) VALUES (60, 'torch', ?1, 8, 'tools', 100, 1)", params![oda]).unwrap();
            w.learn("item", 60, "known").unwrap();
            let before = w.balance(w.purse(p).unwrap()).unwrap();
            let s = w.scene().unwrap();
            w.resolve_turn(&mut Referee::seeded(1), &s, &does("buy", None, Some(local(&s, "torch")), how)).unwrap();
            (before - w.balance(w.purse(p).unwrap()).unwrap(), held(&w, p, "torch"), held(&w, oda, "torch"))
        };
        let one = cost("");
        assert_eq!((one.1, one.2), (1, 7));
        assert_eq!(cost("three torches"), (one.0 * 3, 3, 5));
    }

    #[test]
    fn what_was_left_on_the_dead_stops_being_loose_loot_once_taken() {
        let (w, p, here, _, _) = tavern();
        w.db.execute("INSERT INTO items (id, name, location_id, dropped_at) VALUES (70, 'signet ring', ?1, 0)", params![here]).unwrap();
        w.learn("item", 70, "noticed").unwrap();
        let s = w.scene().unwrap();
        w.resolve_turn(&mut Referee::seeded(1), &s, &does("take", None, Some(local(&s, "signet ring")), "")).unwrap();
        let dropped: Option<i64> = w.db.query_row("SELECT dropped_at FROM items WHERE id = 70 AND owner_id = ?1", params![p], |r| r.get(0)).unwrap();
        assert_eq!(dropped, None);
    }

    #[test]
    fn a_band_wiped_out_leaves_what_it_carried() {
        let (w, _, here, _, _) = tavern();
        let gang = w.add_entity("group", "Cutpurses", Some(here), 2).unwrap();
        w.db.execute("UPDATE entities SET count = 3, hostile = 1 WHERE id = ?1", params![gang]).unwrap();
        w.db.execute("INSERT INTO items (id, name, owner_id) VALUES (71, 'stolen brooch', ?1)", params![gang]).unwrap();
        assert!(w.harm(&w.body(gang).unwrap(), 200, true).unwrap() == Harm::Dead);
        let at: Option<i64> = w.db.query_row("SELECT location_id FROM items WHERE id = 71", [], |r| r.get(0)).unwrap();
        assert_eq!(at, Some(here));
        assert_eq!(w.body(gang).unwrap().health, 0);
    }

    #[test]
    fn a_wait_until_a_time_of_day_lasts_until_then() {
        let (mut w, ..) = tavern();
        w.set_turn("", "").unwrap();
        w.set_now(12 * 60).unwrap();
        w.set_turn("p1", "").unwrap();
        let s = w.scene().unwrap();
        let r = w.resolve_turn(&mut Referee::seeded(1), &s, &does("wait", None, None, "until nightfall")).unwrap();
        assert_eq!(w.now().unwrap(), 20 * 60, "{:?}", r.lines);
        w.set_turn("p2", "").unwrap();
        w.resolve_turn(&mut Referee::seeded(1), &s, &does("wait", None, None, "for her to speak")).unwrap();
        assert_eq!(w.now().unwrap(), 20 * 60, "no time named");
    }

    #[test]
    fn an_old_theft_opens_no_later_fight_to_new_things() {
        let (mut w, _, _, _, oda) = tavern();
        w.settle_theft(w.player().unwrap().unwrap(), Some(oda), "lift the keys off her belt", None).unwrap();
        assert!(w.just_stolen("ring of keys").unwrap());
        let s = w.scene().unwrap();
        w.set_turn("p2", "").unwrap();
        w.resolve_turn(&mut Referee::seeded(1), &s, &does("look", None, None, "")).unwrap();
        assert!(!w.just_stolen("ring of keys").unwrap(), "that was last turn's");
    }
}
