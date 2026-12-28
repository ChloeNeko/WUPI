//! State deltas: how the tracker changes the world.
//!
//! The tracker never rewrites state. It reports only what changed, as a short list of small
//! deltas, and only ever sees the slice of state it needs (`TrackerView`). Rust checks every
//! delta against the current state before anything is applied:
//! - time only moves forward (2pm can't become 1pm),
//! - you can only lose or give what you actually have,
//! - you can only walk to places connected to where you are (longer trips go through travel),
//! - nothing new appears while enemies have you cornered,
//! - money only moves through Rust's ledger, never because the prose said so,
//! - the dead don't get up without a reason the world allows,
//! - every delta quotes the narration it came from, and the quote has to really be there.
//!
//! If any delta is refused, nothing is applied and the reasons go back to the tracker, which
//! tries again (up to three times). A valid batch is applied in one transaction, journaled
//! under the turn, so undo and rerolls work on it like everything else.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::clock::{self, DAY};
use super::items::To;
use super::{err, Result, World};

/// Who a delta is about: the player, or an entity id from the tracker view.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Who {
    Id(i64),
    Name(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Delta {
    /// Time passed, in minutes.
    Time { minutes: i64, quote: String },
    /// The prose names the time of day. Must not be earlier than now.
    Clock { hour: i64, minute: i64, quote: String },
    /// Someone moved to a place next to where they are.
    Move { who: Who, to: i64, quote: String },
    /// The player character's own steps took them somewhere else in this town: `to`, one of
    /// the exits or nearby spots, or `place`, a spot in town the passage names that the world
    /// doesn't have yet. Rust checks it like any other move (same town, never a road, never
    /// while cornered), so the world follows the story for short hops.
    Go { #[serde(default)] to: Option<i64>, #[serde(default)] place: Option<String>, quote: String },
    /// Someone got an item. `item_id` when it was lying here already, otherwise a new item.
    Gain { who: Who, item: String, #[serde(default)] item_id: Option<i64>, #[serde(default = "one")] qty: i64, quote: String },
    /// Someone lost, used up or dropped an item they have.
    Lose { who: Who, item_id: i64, #[serde(default = "one")] qty: i64, quote: String },
    /// An item changed hands.
    Give { from: Who, to: Who, item_id: i64, quote: String },
    /// How an NPC feels about the player now, in a word or two.
    Attitude { who: Who, attitude: String, quote: String },
    /// Someone new shows up here, or a band of them (count above 1).
    Meet { name: String, #[serde(default)] hostile: bool, #[serde(default)] count: Option<i64>, quote: String },
    /// The player now knows about something that already exists in the world.
    Learn { subject: String, id: i64, quote: String },
    /// Someone died.
    Death { who: Who, quote: String },
    /// Someone came back from death, through an item that can do that. In a passage the player
    /// decided, `cause_item` may be left out (0).
    Revive { who: Who, #[serde(default)] cause_item: i64, quote: String },
    /// Someone's wounds are healed and they're whole again. Only in a passage the player decided;
    /// otherwise healing is rest's and treatment's.
    Heal { who: Who, quote: String },
    /// Coins changed hands between two people here (a reward paid, a bribe taken, a debt
    /// settled). Moves through the ledger, so nobody pays what they don't have.
    Money { #[serde(default)] from: Option<Who>, #[serde(default)] to: Option<Who>, #[serde(default)] amount: i64, #[serde(default)] coin: String, quote: String },
    /// Something now affects someone: poison, sickness, drink, a curse (effects.rs). `hours` 0
    /// for the usual span.
    Effect { who: Who, name: String, kind: String, #[serde(default)] hours: i64, quote: String },
    /// Something affecting someone ended.
    Cure { who: Who, name: String, quote: String },
    /// The player character ate or drank.
    Eat { #[serde(default = "yes")] food: bool, #[serde(default)] drink: bool, quote: String },
    /// The passage reveals what something the player character carries really is (the
    /// oilskin-wrapped parchment is the Pale Queen's manifest): its name now.
    Identify { item_id: i64, item: String, quote: String },
    /// The player character slept, and the passage carries them through it. Rust sets how long
    /// (body::rest_minutes) and heals for it, as for a rest action.
    Sleep { quote: String },
    /// The passage gave one of the story's meters a reason to move (meters.rs).
    Meter { name: String, change: String, quote: String },
}

fn yes() -> bool {
    true
}

fn one() -> i64 {
    1
}

impl Delta {
    /// A few words for the log.
    pub fn label(&self) -> String {
        let who = |w: &Who| match w {
            Who::Id(id) => format!("#{id}"),
            Who::Name(n) => n.clone(),
        };
        match self {
            Delta::Time { minutes, .. } => format!("time +{minutes}m"),
            Delta::Clock { hour, minute, .. } => format!("clock {hour:02}:{minute:02}"),
            Delta::Move { who: w, to, .. } => format!("move {} to #{to}", who(w)),
            Delta::Go { to, place, .. } => format!("go {}", to.map(|t| format!("#{t}")).or_else(|| place.clone()).unwrap_or_default()),
            Delta::Gain { who: w, item, .. } => format!("gain {} {item}", who(w)),
            Delta::Lose { who: w, item_id, .. } => format!("lose {} #{item_id}", who(w)),
            Delta::Give { from, to, item_id, .. } => format!("give #{item_id} {} to {}", who(from), who(to)),
            Delta::Attitude { who: w, attitude, .. } => format!("attitude {} {attitude}", who(w)),
            Delta::Meet { name, .. } => format!("meet {name}"),
            Delta::Learn { subject, id, .. } => format!("learn {subject} #{id}"),
            Delta::Death { who: w, .. } => format!("death {}", who(w)),
            Delta::Revive { who: w, .. } => format!("revive {}", who(w)),
            Delta::Heal { who: w, .. } => format!("heal {}", who(w)),
            Delta::Money { .. } => "money".into(),
            Delta::Effect { who: w, name, .. } => format!("effect {} {name}", who(w)),
            Delta::Cure { who: w, name, .. } => format!("cure {} {name}", who(w)),
            Delta::Eat { .. } => "eat".into(),
            Delta::Sleep { .. } => "sleep".into(),
            Delta::Identify { item_id, item, .. } => format!("identify #{item_id} as {item}"),
            Delta::Meter { name, change, .. } => format!("meter {name} {change}"),
        }
    }

    fn quote(&self) -> &str {
        match self {
            Delta::Time { quote, .. }
            | Delta::Clock { quote, .. }
            | Delta::Move { quote, .. }
            | Delta::Go { quote, .. }
            | Delta::Gain { quote, .. }
            | Delta::Lose { quote, .. }
            | Delta::Give { quote, .. }
            | Delta::Attitude { quote, .. }
            | Delta::Meet { quote, .. }
            | Delta::Learn { quote, .. }
            | Delta::Death { quote, .. }
            | Delta::Revive { quote, .. }
            | Delta::Heal { quote, .. }
            | Delta::Money { quote, .. }
            | Delta::Effect { quote, .. }
            | Delta::Cure { quote, .. }
            | Delta::Eat { quote, .. }
            | Delta::Identify { quote, .. }
            | Delta::Meter { quote, .. }
            | Delta::Sleep { quote } => quote,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Rejection {
    pub index: usize,
    pub reason: String,
}

/// The JSON schema the tracker's output is held to for this exact state: every id field is
/// limited to the ids the tracker was shown, so it can't name a thing that isn't there (the
/// grammar makes any other id impossible to write). Kinds of change that have nothing to point
/// at (no exits, nothing carried) are left out entirely. `directed`: the passage was the
/// player's word (validate_as), so the player character can pay, anyone dead can come back
/// with or without an item, and someone can be healed.
#[cfg(test)]
pub fn schema_for(view: &TrackerView, directed: bool) -> Value {
    schema_inner(view, directed, &std::collections::HashSet::new())
}

impl ShownIds {
    /// Suppress only discovery operations that without_noops would discard.
    /// Shown numbers are unique across kinds, persistent database IDs aren't.
    /// Nor is an item the passage never names offered as learned: `tidy` drops every one of those,
    /// and a small model wrote up to twelve of them a reply, each about the person in the scene.
    pub fn schema(&self, world: &World, view: &TrackerView, directed: bool, narration: &str) -> Result<Value> {
        let mut known = std::collections::HashSet::new();
        for (subject, ids) in [("location", &self.places), ("entity", &self.people), ("item", &self.items)] {
            for &(shown, real) in ids {
                if world.noticed(subject, real)? { known.insert(shown); }
            }
        }
        let told = words_of(narration);
        for id in view.carrying.iter().map(|c| c.0).chain(view.items_here.iter().map(|i| i.0)) {
            if !names_item(&names_of(view, "item", id), &told) { known.insert(id); }
        }
        Ok(schema_inner(view, directed, &known))
    }
}

fn schema_inner(view: &TrackerView, directed: bool, known: &std::collections::HashSet<i64>) -> Value {
    let ids = |v: Vec<i64>| -> Option<Value> { if v.is_empty() { None } else { Some(json!({ "enum": v })) } };
    let people = ids(view.people.iter().map(|p| p.0).collect());
    let exits = ids(view.exits.iter().map(|e| e.0).collect());
    let carried = ids(view.carrying.iter().map(|c| c.0).collect());
    let here_items = ids(view.items_here.iter().map(|i| i.0).collect());

    let player = json!({ "const": "player" });
    let who = match &people {
        Some(p) => json!({ "anyOf": [player, p] }),
        None => player.clone(),
    };
    let quote = json!({ "type": "string", "minLength": 3, "maxLength": 200 });
    let op = |name: &str, props: Value, required: &[&str]| {
        let mut p = serde_json::Map::new();
        p.insert("op".into(), json!({ "const": name }));
        p.insert("quote".into(), quote.clone());
        p.extend(props.as_object().cloned().unwrap_or_default());
        let mut req: Vec<&str> = vec!["op", "quote"];
        req.extend_from_slice(required);
        json!({ "type": "object", "properties": p, "required": req })
    };
    let mut ops = vec![
        op("time", json!({ "minutes": { "type": "integer", "minimum": 0, "maximum": 7 * 24 * 60 } }), &["minutes"]),
        op("clock", json!({ "hour": { "type": "integer", "minimum": 0, "maximum": 23 }, "minute": { "type": "integer", "minimum": 0, "maximum": 59 } }), &["hour", "minute"]),
    ];
    // Other people's comings and goings.
    if let (Some(to), Some(p)) = (&exits, &people) {
        ops.push(op("move", json!({ "who": p, "to": to }), &["who", "to"]));
    }
    // The player character's own short walks in town: somewhere in view, or a spot by name.
    if view.in_town {
        let spots = ids(view.exits.iter().map(|e| e.0).chain(view.nearby.iter().map(|n| n.0)).collect());
        if let Some(to) = &spots {
            ops.push(op("go", json!({ "to": to }), &["to"]));
        }
        ops.push(op("go", json!({ "place": { "type": "string", "minLength": 3, "maxLength": 60 } }), &["place"]));
    }
    let mut gain = json!({ "who": who, "item": { "type": "string", "minLength": 1, "maxLength": 60 }, "qty": { "type": "integer", "minimum": 1 } });
    if let Some(items) = &here_items {
        gain["item_id"] = items.clone();
    }
    ops.push(op("gain", gain, &["who", "item"]));
    // "carrying" is only what the player character carries, so only they can lose or hand over
    // one of those ids. Anyone else's things aren't in view, and an item lying here that someone
    // hands over is a gain.
    if let Some(items) = &carried {
        ops.push(op("lose", json!({ "who": player, "item_id": items, "qty": { "type": "integer", "minimum": 1 } }), &["who", "item_id"]));
        ops.push(op("identify", json!({ "item_id": items, "item": { "type": "string", "minLength": 3, "maxLength": 60 } }), &["item_id", "item"]));
        if let Some(p) = &people {
            ops.push(op("give", json!({ "from": player, "to": p, "item_id": items }), &["from", "to", "item_id"]));
        }
    }
    if let Some(p) = &people {
        ops.push(op("attitude", json!({ "who": p, "attitude": { "type": "string", "minLength": 1, "maxLength": 30 } }), &["who", "attitude"]));
    }
    ops.push(op(
        "meet",
        json!({ "name": { "type": "string", "minLength": 1, "maxLength": 60 }, "hostile": { "type": "boolean" }, "count": { "type": "integer", "minimum": 1, "maximum": 50 } }),
        &["name", "count"],
    ));
    // Each subject only with ids of its own kind, so a person can't be learned as a place.
    let unseen = |id: &i64| !known.contains(id);
    let places = ids(view.here.iter().map(|h| h.0).chain(view.exits.iter().map(|e| e.0)).filter(unseen).collect());
    let things = ids(view.carrying.iter().map(|c| c.0).chain(view.items_here.iter().map(|i| i.0)).filter(unseen).collect());
    let strangers = ids(view.people.iter().map(|p| p.0).filter(unseen).collect());
    for (subject, idset) in [("location", &places), ("entity", &strangers), ("item", &things)] {
        if let Some(i) = idset {
            ops.push(op("learn", json!({ "subject": { "const": subject }, "id": i }), &["subject", "id"]));
        }
    }
    ops.push(op("death", json!({ "who": who }), &["who"]));
    // The dead aren't in view, so who comes back is any id; Rust checks it's someone dead.
    let dead = json!({ "anyOf": [{ "type": "integer" }, { "const": "player" }] });
    if directed {
        let mut revive = json!({ "who": dead });
        if let Some(items) = &carried {
            revive["cause_item"] = items.clone();
        }
        ops.push(op("revive", revive, &["who"]));
        ops.push(op("heal", json!({ "who": who }), &["who"]));
    } else if let Some(items) = &carried {
        ops.push(op("revive", json!({ "who": dead, "cause_item": items }), &["who", "cause_item"]));
    }
    ops.push(op(
        "effect",
        json!({ "who": who, "name": { "type": "string", "minLength": 2, "maxLength": 40 }, "kind": { "enum": super::effects::KINDS }, "hours": { "type": "integer", "minimum": 0, "maximum": 720 } }),
        &["who", "name", "kind"],
    ));
    ops.push(op("cure", json!({ "who": who, "name": { "type": "string", "minLength": 2, "maxLength": 40 } }), &["who", "name"]));
    ops.push(op("eat", json!({ "food": { "type": "boolean" }, "drink": { "type": "boolean" } }), &["food", "drink"]));
    ops.push(op("sleep", json!({}), &[]));
    if !view.meters.is_empty() {
        let names: Vec<&str> = view.meters.iter().map(|m| m.0.as_str()).collect();
        ops.push(op("meter", json!({ "name": { "enum": names }, "change": { "enum": super::meters::CHANGES } }), &["name", "change"]));
    }
    // Never from the player character: what they pay goes through their own actions, unless the
    // passage was their word.
    if let Some(p) = &people {
        ops.push(op(
            "money",
            json!({ "from": if directed { who.clone() } else { p.clone() }, "to": who, "amount": { "type": "integer", "minimum": 1, "maximum": 100000 }, "coin": { "enum": view.coins } }),
            &["from", "to", "amount", "coin"],
        ));
    }
    json!({
        "type": "object",
        "properties": { "changes": { "type": "array", "maxItems": 12, "items": { "anyOf": ops } } },
        "required": ["changes"]
    })
}

/// Parses the tracker's JSON. Anything malformed counts as a refusal.
pub fn parse(text: &str) -> std::result::Result<Vec<Delta>, Vec<Rejection>> {
    let v: Value = serde_json::from_str(text.trim()).map_err(|e| vec![Rejection { index: 0, reason: format!("not valid JSON: {e}") }])?;
    let list = v.get("changes").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut out = Vec::new();
    let mut bad = Vec::new();
    for (i, d) in list.into_iter().enumerate() {
        match serde_json::from_value::<Delta>(d) {
            Ok(d) => out.push(d),
            Err(e) => bad.push(Rejection { index: i, reason: format!("unreadable change: {e}") }),
        }
    }
    if bad.is_empty() { Ok(out) } else { Err(bad) }
}

/// The only state the tracker sees: enough to name things by id, nothing more.
#[derive(Clone, Debug, Serialize)]
pub struct TrackerView {
    pub time: String,
    pub here: Option<(i64, String)>,
    pub exits: Vec<(i64, String)>,
    /// Other spots in the same town the player character could walk to (for "go").
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub nearby: Vec<(i64, String)>,
    /// Whether the player character is in a town at all: only then can the passage walk them.
    #[serde(skip)]
    pub in_town: bool,
    pub people: Vec<(i64, String, String)>,
    pub carrying: Vec<(i64, String, i64)>,
    pub items_here: Vec<(i64, String)>,
    /// The story's coins, by name (for money changing hands).
    pub coins: Vec<String>,
    /// The meters the story moves: name, how it stands, what raises it, what lowers it.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub meters: Vec<(String, String, String, String)>,
}

/// The ids the tracker is shown, one number per thing across places, people and items. The
/// world numbers each kind on its own, so person 2, place 2 and item 2 once sat side by side in
/// one view, and Gemma 4 E4B renamed the Visor Helmet (item 2) "Token" after the person 2
/// (friend's logs, Dec 2026). `shown` gives the tracker a view with no number used twice, and
/// `back` turns its answer into the world's own ids again.
#[derive(Clone, Debug, Default)]
pub struct ShownIds {
    places: Vec<(i64, i64)>,
    people: Vec<(i64, i64)>,
    items: Vec<(i64, i64)>,
}

impl TrackerView {
    /// This view with every id renumbered from 1, and the way back.
    pub fn shown(&self) -> (TrackerView, ShownIds) {
        let mut ids = ShownIds::default();
        let mut next = 0i64;
        let mut take = |list: &mut Vec<(i64, i64)>, real: i64| -> i64 {
            if let Some((s, _)) = list.iter().find(|(_, r)| *r == real) {
                return *s;
            }
            next += 1;
            list.push((next, real));
            next
        };
        let mut v = self.clone();
        if let Some(h) = v.here.as_mut() {
            h.0 = take(&mut ids.places, h.0);
        }
        for e in v.exits.iter_mut().chain(v.nearby.iter_mut()) {
            e.0 = take(&mut ids.places, e.0);
        }
        for p in v.people.iter_mut() {
            p.0 = take(&mut ids.people, p.0);
        }
        for c in v.carrying.iter_mut() {
            c.0 = take(&mut ids.items, c.0);
        }
        for i in v.items_here.iter_mut() {
            i.0 = take(&mut ids.items, i.0);
        }
        (v, ids)
    }
}

impl ShownIds {
    fn real(list: &[(i64, i64)], shown: i64) -> Option<i64> {
        list.iter().find(|(s, _)| *s == shown).map(|(_, r)| *r)
    }

    /// A shown number that isn't in the view becomes -1, which names nothing, so the world
    /// refuses it instead of reading it as some other thing that happens to have that id.
    fn place(&self, id: i64) -> i64 {
        Self::real(&self.places, id).unwrap_or(-1)
    }

    fn item(&self, id: i64) -> i64 {
        Self::real(&self.items, id).unwrap_or(-1)
    }

    fn who(&self, w: Who) -> Who {
        match w {
            Who::Id(id) => Who::Id(Self::real(&self.people, id).unwrap_or(-1)),
            n => n,
        }
    }

    /// Changes in the world's ids put back into the ones the tracker was shown, for showing it
    /// its own attempt on a retry.
    pub fn shown_again(&self, deltas: &[Delta]) -> Vec<Delta> {
        let flip = |l: &Vec<(i64, i64)>| l.iter().map(|(a, b)| (*b, *a)).collect();
        ShownIds { places: flip(&self.places), people: flip(&self.people), items: flip(&self.items) }.back(deltas.to_vec())
    }

    /// The tracker's changes in the world's own ids. A learned id says by itself what kind of
    /// thing it is, so the subject follows the id, whatever the answer called it.
    pub fn back(&self, deltas: Vec<Delta>) -> Vec<Delta> {
        deltas
            .into_iter()
            .map(|d| match d {
                Delta::Move { who, to, quote } => Delta::Move { who: self.who(who), to: self.place(to), quote },
                Delta::Go { to, place, quote } => Delta::Go { to: to.map(|t| self.place(t)), place, quote },
                Delta::Gain { who, item, item_id, qty, quote } => Delta::Gain { who: self.who(who), item, item_id: item_id.map(|i| self.item(i)), qty, quote },
                Delta::Lose { who, item_id, qty, quote } => Delta::Lose { who: self.who(who), item_id: self.item(item_id), qty, quote },
                Delta::Give { from, to, item_id, quote } => Delta::Give { from: self.who(from), to: self.who(to), item_id: self.item(item_id), quote },
                Delta::Attitude { who, attitude, quote } => Delta::Attitude { who: self.who(who), attitude, quote },
                Delta::Learn { subject, id, quote } => {
                    let kinds = [("location", &self.places), ("entity", &self.people), ("item", &self.items)];
                    // The kind it was given first (right whenever its id is of that kind), then any.
                    let found = kinds
                        .iter()
                        .filter(|(kind, _)| *kind == subject)
                        .chain(kinds.iter())
                        .find_map(|(kind, list)| Self::real(list, id).map(|r| (kind.to_string(), r)));
                    match found {
                        Some((subject, id)) => Delta::Learn { subject, id, quote },
                        None => Delta::Learn { subject, id: -1, quote },
                    }
                }
                Delta::Death { who, quote } => Delta::Death { who: self.who(who), quote },
                // The dead aren't in the view, so whoever comes back is named by the world's id.
                Delta::Revive { who, cause_item, quote } => Delta::Revive { who, cause_item: if cause_item == 0 { 0 } else { self.item(cause_item) }, quote },
                Delta::Heal { who, quote } => Delta::Heal { who: self.who(who), quote },
                Delta::Money { from, to, amount, coin, quote } => Delta::Money { from: from.map(|w| self.who(w)), to: to.map(|w| self.who(w)), amount, coin, quote },
                Delta::Effect { who, name, kind, hours, quote } => Delta::Effect { who: self.who(who), name, kind, hours, quote },
                Delta::Cure { who, name, quote } => Delta::Cure { who: self.who(who), name, quote },
                Delta::Identify { item_id, item, quote } => Delta::Identify { item_id: self.item(item_id), item, quote },
                d => d,
            })
            .collect()
    }
}

/// How the narration names the player character, and who else says "I" in it.
#[derive(Clone, Debug)]
pub struct Voice {
    /// "first", "second" (the default) or "third": the player's Perspective setting.
    pub perspective: String,
    /// The player character's name, for third person narration.
    pub player: String,
    /// The card's character in the world, when the story is told by them in the first person.
    pub narrator: Option<i64>,
    /// Their name, which stands for their "I" in the narration the tracker reads (compose::as_told).
    pub narrator_name: Option<String>,
}

fn words_of(text: &str) -> Vec<String> {
    normalize(text).split(' ').filter(|w| !w.is_empty()).map(String::from).collect()
}

const FIRST: [&str; 9] = ["i", "i'm", "i've", "i'd", "i'll", "me", "my", "mine", "myself"];
const SECOND: [&str; 9] = ["you", "your", "yours", "yourself", "yourselves", "you're", "you've", "you'd", "you'll"];

impl Voice {
    fn names_player(&self, quote: &str) -> bool {
        let w = words_of(quote);
        match self.perspective.as_str() {
            "first" => w.iter().any(|x| FIRST.contains(&x.as_str())),
            "third" => {
                let name = words_of(&self.player);
                w.iter().any(|x| x.len() >= 3 && name.contains(x))
            }
            _ => w.iter().any(|x| SECOND.contains(&x.as_str())),
        }
    }

    /// A recipient ("to you") is not necessarily the person who ate or drank.
    /// Require a player subject before a completed action in the quoted evidence.
    fn consumed(&self, quote: &str, drink: bool) -> bool {
        let words = words_of(quote);
        let name = words_of(&self.player);
        let mut actor = false;
        let mut uncertain = false;
        for (i, word) in words.iter().enumerate() {
            let word = word.as_str();
            let subject = match self.perspective.as_str() {
                "first" => word == "i",
                "third" => name.iter().any(|n| n == word),
                _ => word == "you",
            };
            if subject {
                actor = true;
                uncertain = false;
                continue;
            }
            if matches!(word, "she" | "he" | "they" | "i" | "you") {
                actor = false;
            }
            if word.ends_with("n't") || matches!(word, "not" | "never" | "without" | "might" | "could" | "would" | "will" | "refuse" | "plan" | "want" | "almost") {
                uncertain = true;
            }
            if !actor || uncertain { continue; }
            let prev = i.checked_sub(1).map(|j| words[j].as_str()).unwrap_or("");
            let action = if drink {
                matches!(word, "drank" | "sipped" | "gulped" | "quaffed" | "chugged")
                    || (matches!(word, "drink" | "drinks" | "sip" | "sips" | "gulp" | "gulps" | "quaff" | "chug")
                        && (!matches!(prev, "a" | "the" | "your" | "my" | "his" | "her" | "to" | "another")
                            || words[..i].iter().any(|w| matches!(w.as_str(), "take" | "takes" | "took")) && word != "drink"))
            } else {
                matches!(word, "eat" | "eats" | "ate" | "devour" | "devours" | "devoured" | "chew" | "chews" | "chewed" | "bit" | "munch" | "munches" | "munched")
                    || (word == "bite" && words[..i].iter().any(|w| matches!(w.as_str(), "take" | "takes" | "took")))
            };
            if action || matches!(word, "swallow" | "swallows" | "swallowed") {
                return true;
            }
        }
        false
    }

    /// Someone other than the player character telling the story in the first person: their
    /// "I", or the name that stands for it.
    fn someone_else_says_i(&self, quote: &str) -> bool {
        let w = words_of(quote);
        let name = self.narrator_name.as_deref().map(words_of).unwrap_or_default();
        self.perspective != "first" && w.iter().any(|x| FIRST.contains(&x.as_str()) || (x.len() >= 3 && name.iter().any(|n| x == n || *x == format!("{n}'s"))))
    }
}

/// Changes the tracker pinned on the player character whose quote isn't about them at all. A
/// character card told in the first person ("my paw reaches into my sleeve") had the small
/// tracker give the player her switchblade, her knife and her mood "still and very silent"
/// (friend's logs, Dec 2026): in second person narration the player character is "you", so a
/// change about them has to say so. One the narrating character says "I" in is theirs instead,
/// when it can be theirs; the rest are dropped. Returns what was kept and a note per change moved
/// or dropped, for the log.
pub fn own_changes(deltas: Vec<Delta>, voice: &Voice, narration: &str) -> (Vec<Delta>, Vec<String>) {
    let is_player = |w: &Who| matches!(w, Who::Name(n) if n.eq_ignore_ascii_case("player"));
    let mut kept = Vec::with_capacity(deltas.len());
    let mut notes = Vec::new();
    for mut d in deltas {
        // In second person "a grin splits your face" describes the player,
        // not a change in an NPC's feelings toward them.
        if let Delta::Attitude { quote, .. } = &d {
            let possessive = match voice.perspective.as_str() {
                "first" => "my",
                "second" => "your",
                _ => "",
            };
            let words = words_of(quote);
            if words.windows(2).enumerate().any(|(i, pair)| pair[0] == possessive &&
                matches!(pair[1].as_str(), "face" | "eyes" | "lips" | "grin" | "smile" | "expression" | "mood") &&
                (i == 0 || matches!(words[i-1].as_str(), "splits" | "crosses" | "spreads" | "creases" | "lights" | "fills" | "across"))) {
                notes.push(format!("dropped {} (player expression)", d.label()));
                continue;
            }
        }
        if let Delta::Eat { food, drink, quote } = &mut d {
            *food &= voice.consumed(quote, false);
            *drink &= voice.consumed(quote, true);
            if !*food && !*drink {
                notes.push("dropped eat (no evidence of player consumption)".into());
                continue;
            }
        }
        let about_player = match &d {
            Delta::Gain { who, .. } | Delta::Effect { who, .. } | Delta::Cure { who, .. } | Delta::Death { who, .. } | Delta::Heal { who, .. } | Delta::Revive { who, .. } | Delta::Lose { who, .. } => is_player(who),
            Delta::Give { from, .. } => is_player(from),
            Delta::Eat { .. } | Delta::Sleep { .. } | Delta::Go { .. } => true,
            _ => false,
        };
        // The whole sentence the quote comes from: a quote of a few words can leave out the
        // "you" its sentence has ("he slides the tin lantern across the bar").
        let around = sentence_of(narration, d.quote());
        // The quote's own words first ("my paw closes on the knife" in a sentence that also
        // looks at "you"), then its sentence's.
        let quote_is_theirs = voice.someone_else_says_i(d.quote()) && !voice.names_player(d.quote());
        if !about_player || (!quote_is_theirs && voice.names_player(&around)) {
            kept.push(d);
            continue;
        }
        let theirs = voice.narrator.filter(|_| quote_is_theirs || voice.someone_else_says_i(&around)).map(Who::Id);
        let moved = match (d, theirs) {
            (Delta::Gain { item, item_id, qty, quote, .. }, Some(w)) => Some(Delta::Gain { who: w, item, item_id, qty, quote }),
            (Delta::Effect { name, kind, hours, quote, .. }, Some(w)) => Some(Delta::Effect { who: w, name, kind, hours, quote }),
            (Delta::Cure { name, quote, .. }, Some(w)) => Some(Delta::Cure { who: w, name, quote }),
            (Delta::Death { quote, .. }, Some(w)) => Some(Delta::Death { who: w, quote }),
            (Delta::Heal { quote, .. }, Some(w)) => Some(Delta::Heal { who: w, quote }),
            (d, _) => {
                notes.push(format!("dropped {} (not about the player character)", d.label()));
                None
            }
        };
        if let Some(m) = moved {
            notes.push(format!("{} belongs to the one telling the story", m.label()));
            kept.push(m);
        }
    }
    (kept, notes)
}

/// The words of what a view calls this place or item.
fn names_of(view: &TrackerView, subject: &str, id: i64) -> Vec<String> {
    let name = match subject {
        "location" => view.here.iter().chain(view.exits.iter()).chain(view.nearby.iter()).find(|p| p.0 == id).map(|p| p.1.clone()),
        _ => view.carrying.iter().find(|c| c.0 == id).map(|c| c.1.clone()).or_else(|| view.items_here.iter().find(|i| i.0 == id).map(|i| i.1.clone())),
    };
    name.map(|n| words_of(&n)).unwrap_or_default()
}

/// The sentence (or two, for a quote across a full stop) of the narration a quote is from, or the
/// quote itself when it can't be found.
fn sentence_of(narration: &str, quote: &str) -> String {
    let q = normalize(quote);
    let sentences: Vec<&str> = narration.split_inclusive(['.', '!', '?', '\n']).filter(|x| !x.trim().is_empty()).collect();
    for span in [1, 2] {
        for i in 0..sentences.len() {
            let Some(group) = sentences.get(i..i + span) else { continue };
            let joined = group.concat();
            if normalize(&joined).contains(&q) {
                return joined;
            }
        }
    }
    quote.to_string()
}

/// Who a sentence naming nobody is about: the one person here the passage was last speaking of,
/// when it says "she" or "his" of them and nobody else has come up since ("Token listens to your
/// song. A broad smile lights her face"), or the only person the whole passage names.
fn spoken_of(view: &TrackerView, narration: &str, quote: &str) -> Option<i64> {
    const PRONOUNS: [&str; 10] = ["she", "her", "hers", "he", "his", "him", "they", "their", "them", "its"];
    const OTHERS: [&str; 24] = ["waiter", "waitress", "man", "woman", "boy", "girl", "guard", "clerk", "stranger", "bartender", "barkeep", "officer", "soldier", "driver", "server", "host", "hostess", "someone",
        "vendor", "merchant", "nurse", "child", "cashier", "bouncer"];
    let named = |s: &str| -> Vec<i64> { view.people.iter().filter(|p| super::words::any(s, &[p.1.as_str()])).map(|p| p.0).collect() };
    let someone = |s: &str| super::words::any(s, &OTHERS);
    let (passage, about) = (super::speech::without(narration), sentence_of(narration, quote));
    if someone(&about) {
        return None;
    }
    if let [only] = named(&passage)[..] && !someone(&passage) && !super::words::any(&about, &["your face", "your lips", "your grin", "your smile", "your mouth"]) {
        return Some(only);
    }
    if !super::words::any(&about, &PRONOUNS) {
        return None;
    }
    let before = &narration[..narration.find(about.trim())?];
    for sentence in super::speech::without(before).split_inclusive(['.', '!', '?', '\n']).rev() {
        match named(sentence)[..] {
            [one] if !someone(sentence) => return Some(one),
            [] if !someone(sentence) => {}
            _ => return None,
        }
    }
    None
}

/// Words in a thing's name that don't tell it from another.
const LINKS: &[&str] = &["a", "an", "the", "of", "some", "small", "old", "with", "and", "pair", "on", "in", "to", "from", "your", "my", "his", "her", "their"];

/// Whether a passage (its words) uses any telling word of an item's name.
fn names_item(item: &[String], passage: &[String]) -> bool {
    item.iter().any(|w| !LINKS.contains(&w.as_str()) && passage.iter().any(|t| t == w || t.strip_suffix("'s") == Some(w)))
}

/// Clears out what a small tracker adds that changes nothing or isn't in the passage: the same
/// thing learned again and again in one answer (item 17 three times, Token six), a "learn" or
/// "identify" quoting a lone name, a new thing named with words the passage never uses (Token's
/// knife came out as the "gutting knife" of the solved examples), and a carried thing
/// "identified" as one of the people present. Kept changes keep their order.
pub fn tidy(deltas: Vec<Delta>, view: &TrackerView, narration: &str) -> (Vec<Delta>, Vec<String>) {
    let people: Vec<String> = view.people.iter().map(|p| super::build::simplify(&p.1)).collect();
    let mut learned: Vec<(String, i64)> = Vec::new();
    let mut kept = Vec::with_capacity(deltas.len());
    let mut notes = Vec::new();
    for d in deltas {
        let short = words_of(d.quote()).len() < 3;
        match d {
            // Nearby motion or a departure out of sight cannot establish a destination.
            Delta::Move { who: Who::Id(actor), to, ref quote } if {
                let sentence = sentence_of(narration, quote);
                let named = |name: &str| super::words::any(&sentence, &[name]);
                let other = view.people.iter().any(|p| p.0 != actor && named(&p.1));
                let subject = view.people.iter().any(|p| p.0 == actor && named(&p.1));
                (other && !subject) || super::words::any(&sentence, &["toward", "towards", "nearer", "closer", "in front of", "stops short"]) ||
                !view.exits.iter().chain(&view.nearby).any(|(id, name)| *id == to &&
                    super::words::any(&sentence, &[name.as_str()])) ||
                !super::words::affirms(&sentence, &["walk", "go", "went", "leave", "left", "head", "step", "enter",
                    "exit", "slip", "return", "move", "shuffle", "run", "ran", "follow", "disappear", "cross", "rush", "pass", "stride", "strode"])
            } => notes.push(format!("dropped {} (no supported transition)", d.label())),
            Delta::Attitude { who: Who::Id(id), ref quote, ref attitude } if {
                let sentence = sentence_of(narration, quote);
                let named = |name: &str| super::words::any(&sentence, &[name]);
                let subject = view.people.iter().any(|p| p.0 == id && named(&p.1));
                let other = view.people.iter().any(|p| p.0 != id && named(&p.1));
                (!subject && other) || (!subject && view.people.len() > 1 && !super::words::any(quote, &[attitude]) && spoken_of(view, narration, quote) != Some(id))
            } => notes.push(format!("dropped {} (ambiguous actor)", d.label())),
            Delta::Meet { ref name, ref quote, .. } if {
                let q = normalize(quote);
                let arrival = super::words::affirms(&q, &["arrive", "enter", "appear", "emerge", "approach", "step", "walk", "burst", "come", "came", "shuffled in", "join", "introduce", "meet", "met", "notice", "discover", "spot", "reveal"]);
                let definite = q.starts_with("the ") || super::words::any(&q, &["glance", "look toward", "nod toward", "point at", "point to"]);
                let object = super::words::any(name, &["switchblade", "knife", "sword", "dagger", "pistol", "coin", "mug", "cup"]);
                !arrival && (short || definite || object)
            } => {
                notes.push(format!("dropped {} (no distinct arrival or discovery)", d.label()));
            }
            Delta::Learn { ref subject, id, .. } if short || learned.contains(&(subject.clone(), id)) => {
                notes.push(format!("dropped {} (again, or no words of its own)", d.label()));
            }
            // A line about a drink was credited to an unrelated item with
            // the same name as an NPC. Require the item in the cited sentence
            // and leave an ambiguous person/item match unresolved.
            Delta::Learn { ref subject, id, ref quote } if subject == "item" && {
                let item = names_of(view, subject, id);
                let sentence = words_of(&sentence_of(narration, quote));
                people.contains(&super::build::simplify(&item.join(" "))) ||
                    !names_item(&item, &sentence)
            } => {
                notes.push(format!("dropped {} (no clear reference to the item)", d.label()));
            }
            // A quote about someone here needn't reveal anything about the place.
            Delta::Learn { ref subject, id, ref quote } if subject == "location" && {
                let q = words_of(quote);
                let thing = names_of(view, subject, id);
                let about_someone = view.people.iter().any(|p| words_of(&p.1).iter().any(|n| n.len() >= 3 && q.iter().any(|w| w == n || *w == format!("{n}'s"))));
                about_someone && !thing.iter().any(|t| t.len() >= 3 && q.iter().any(|w| w.starts_with(t.trim_end_matches('s'))))
            } =>
            {
                notes.push(format!("dropped {} (it's about someone, not the {subject})", d.label()));
            }
            Delta::Learn { ref subject, id, .. } => {
                learned.push((subject.clone(), id));
                kept.push(d);
            }
            // "For a full three seconds" came back as 3 minutes, "one and a half seconds" as 15.
            Delta::Time { ref quote, .. } if {
                let w = words_of(quote);
                let has = |l: &[&str]| w.iter().any(|x| l.contains(&x.as_str()));
                has(&["second", "seconds", "moment", "instant", "heartbeat", "heartbeats", "breath"]) && !has(&["minute", "minutes", "hour", "hours", "day", "days", "night", "week", "weeks"])
            } =>
            {
                notes.push(format!("dropped {} (seconds aren't minutes)", d.label()));
            }
            Delta::Identify { item_id, ref item, ref quote } if {
                // Renaming a carried object is durable. A real quote about a person or
                // a different item is not evidence for the proposed identity.
                let proposed = words_of(item);
                let sentence = words_of(&sentence_of(narration, quote));
                let old = names_of(view, "item", item_id);
                let evidence = |word: &&String| !LINKS.contains(&word.as_str());
                short || people.contains(&super::build::simplify(item))
                    || !names_item(&proposed, &sentence)
                    || proposed.iter().filter(evidence).any(|w| !sentence.contains(w) && !old.contains(w))
                    || (!names_item(&old, &sentence) && !super::words::affirms(&sentence.join(" "),
                        &["turns out", "actually", "really", "revealed", "identify", "identified", "it is", "it's"]))
            } => {
                notes.push(format!("dropped {} (no clear identification in the quoted sentence)", d.label()));
            }
            Delta::Gain { who, item, item_id: None, qty, quote } => {
                // A description elsewhere in the scene is not evidence of a pickup.
                // The quote must name the object. Its sentence can supply the verb.
                let evidence = words_of(&quote);
                let named: Vec<&str> = item.split_whitespace().filter(|w| {
                    let term = normalize(w);
                    !term.is_empty() && evidence.iter().any(|t| t == &term || t.strip_suffix('s') == Some(&term) || term.strip_suffix('s') == Some(t))
                }).collect();
                if named.iter().all(|w| LINKS.contains(&w.to_lowercase().as_str())) {
                    notes.push(format!("dropped gain {item} (the quote never names it)"));
                    continue;
                }
                let sentence = sentence_of(narration, &quote);
                if !super::words::affirms(&sentence, &[
                    "pick", "take", "took", "taken", "grab", "receive", "accept", "handed", "hands", "hand you", "hand me",
                    "give", "gave", "given", "pass", "return with", "pocket", "collect", "gather", "scoop", "stow",
                    "acquire", "recover", "retrieve", "obtain", "keep", "kept", "claim", "catch", "caught", "snatch", "seize",
                    "buy", "bought", "earn", "win", "won", "steal", "stole", "loot", "pull", "tuck", "slip", "press", "drop into",
                    "put", "place", "deposit", "pack", "lift", "draw", "drew", "carry", "carried", "equip", "get", "got",
                ]) && !(super::words::affirms(&sentence, &["slide","slid"]) && {
                    // "The blanket slides around her" describes motion, not
                    // a pickup of the blanket or the chair in the same line.
                    let recipient = match &who {
                        Who::Name(who) => Some(if who == "player" { "you" } else { who.as_str() }),
                        Who::Id(id) => view.people.iter().find(|p|p.0==*id).map(|p|p.1.as_str()),
                    };
                    recipient.is_some_and(|name| {
                        let s=super::words::normalize(&sentence);
                        let name=name.to_lowercase();
                        ["slide", "slides", "slid", "sliding"].iter().any(|v|s.contains(&format!(" {v} {name} ")))
                            || s.contains(&format!(" to {name} ")) || s.contains(&format!(" toward {name} "))
                            || (name=="you" && super::words::any(&s,&["slides me","slid me","to me","into my hand","into your hand","into my bag","into your bag"]))
                    })
                }) {
                    notes.push(format!("dropped gain {item} (no acquisition in the quoted sentence)"));
                    continue;
                }
                let name = named.join(" ");
                let last = named.last().map(|w| normalize(w)).unwrap_or_default();
                if matches!(last.as_str(), "of" | "with" | "and" | "from" | "the" | "a" | "an" | "to" | "in" | "on")
                    || people.contains(&super::build::simplify(&name))
                    || (matches!(normalize(&name).as_str(), "piece" | "bite" | "mouthful" | "piece of food" | "sip")
                        && !super::words::affirms(&sentence, &["pack", "stow", "store", "keep", "pocket", "save"])) {
                    notes.push(format!("dropped gain {item} (incomplete or ambiguous item)"));
                    continue;
                }
                if name != item {
                    notes.push(format!("{item} is named as the passage names it: {name}"));
                }
                kept.push(Delta::Gain { who, item: name, item_id: None, qty, quote });
            }
            d => kept.push(d),
        }
    }
    (kept, notes)
}

/// A "new item" that's really just money: coins, a pouch of silver. A silver dagger is an item.
pub(crate) fn is_money(name: &str) -> bool {
    const MONEY: [&str; 10] = ["coin", "coins", "copper", "coppers", "silver", "silvers", "gold", "golds", "money", "cash"];
    const FILLER: [&str; 14] = ["a", "an", "the", "some", "few", "handful", "of", "pouch", "purse", "bag", "piece", "pieces", "small", "stack"];
    let words: Vec<String> = name.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
    words.iter().any(|w| MONEY.contains(&w.as_str())) && words.iter().all(|w| MONEY.contains(&w.as_str()) || FILLER.contains(&w.as_str()))
}

/// Quotes are compared by their words only: punctuation and quote marks the model drops or
/// changes ("Keep the candle too, she says" for “Keep the candle too,” she says) don't matter,
/// the words have to be there in order.
fn normalize(s: &str) -> String {
    s.to_lowercase()
        .replace(['\u{2018}', '\u{2019}'], "'")
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '\'' { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a sentence shows something put down where it can be picked up again: left on the
/// table, not dropped into the river, thrown on the fire or handed to someone.
fn set_down(sentence: &str) -> bool {
    use super::words::{affirms, any};
    const LET_GO: [&str; 16] = [
        "drop", "set down", "sets down", "put down", "puts down", "lay down", "lays down", "set it down", "put it down", "leave behind", "left behind", "let go of", "clatter", "slips from", "falls from", "slides from",
    ];
    const PLACED: [&str; 9] = ["set", "put", "place", "lay", "laid", "leave", "left", "rest", "prop"];
    const SOMEWHERE: [&str; 7] = ["on the", "onto the", "against the", "beside the", "by the", "under the", "on a"];
    const GONE: [&str; 32] = [
        "fire", "flames", "hearth", "forge", "furnace", "river", "sea", "water", "into the well", "harbor", "canal", "lake", "chasm", "abyss", "pit", "gorge", "cliff", "drain", "sewer", "overboard", "shatter", "break",
        "broke", "broken", "crumble", "dissolve", "burn", "sink", "sank", "vanish", "swallow", "put on",
    ];
    (affirms(sentence, &LET_GO) || (affirms(sentence, &PLACED) && any(sentence, &SOMEWHERE))) && !any(sentence, &GONE)
}

/// Why a change to a stack the engine already took from is refused.
const SETTLED: &str = "the engine already settled that this turn; leave it out";

impl World {
    fn resolve(&self, who: &Who) -> Result<Option<i64>> {
        match who {
            Who::Id(id) => Ok(self.db.query_row("SELECT id FROM entities WHERE id = ?1", params![id], |r| r.get(0)).optional().map_err(err)?),
            Who::Name(n) if n.eq_ignore_ascii_case("player") => self.player(),
            Who::Name(_) => Ok(None),
        }
    }

    /// What one of the story's coins is worth in base units.
    fn coin_value(&self, coin: &str) -> Result<Option<i64>> {
        let coins: Vec<(String, i64)> = self.coins()?;
        let want = coin.trim().to_lowercase();
        Ok(coins.into_iter().find(|(n, _)| n.to_lowercase().trim_end_matches('s') == want.trim_end_matches('s')).map(|c| c.1))
    }

    fn alive(&self, id: i64) -> Result<bool> {
        self.db.query_row("SELECT alive FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
    }

    /// The one living person (not the player) the world knows by this name, if exactly one.
    pub(crate) fn person_named(&self, name: &str) -> Result<Option<i64>> {
        let want = super::build::simplify(name);
        let mut stmt = self.db.prepare("SELECT id, name FROM entities WHERE alive = 1 AND kind IN ('npc', 'creature', 'group')").map_err(err)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
        let mut hits = Vec::new();
        for row in rows {
            let (id, n) = row.map_err(err)?;
            if super::build::simplify(&n) == want {
                hits.push(id);
            }
        }
        Ok(if hits.len() == 1 { Some(hits[0]) } else { None })
    }

    /// An item lying in a place, matched loosely by name.
    fn item_here_named(&self, loc: i64, name: &str) -> Result<Option<i64>> {
        let want = super::build::simplify(name);
        let mut stmt = self.db.prepare("SELECT id, name FROM items WHERE location_id = ?1 AND owner_id IS NULL").map_err(err)?;
        let rows = stmt.query_map(params![loc], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
        for row in rows {
            let (id, n) = row.map_err(err)?;
            if super::build::simplify(&n) == want {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// How many of a stack the narration's words are about, and how many there are.
    fn quoted(&self, item: i64, quote: &str) -> Result<(i64, i64)> {
        let name: String = self.db.query_row("SELECT name FROM items WHERE id = ?1", params![item], |r| r.get(0)).map_err(err)?;
        self.asked_for(item, &name, quote)
    }

    fn owns(&self, who: i64, item: i64) -> Result<Option<i64>> {
        self.db
            .query_row("SELECT quantity FROM items WHERE id = ?1 AND owner_id = ?2", params![item, who], |r| r.get(0))
            .optional()
            .map_err(err)
    }

    /// What the tracker gets to see.
    pub fn tracker_view(&self) -> Result<TrackerView> {
        let player = self.player()?;
        let here = match player {
            Some(p) => self.entity_location(p)?,
            None => None,
        };
        let coins: Vec<(String, i64)> = self.coins()?;
        let mut view = TrackerView {
            time: clock::describe(self.now()?),
            here: None,
            exits: vec![],
            nearby: vec![],
            in_town: false,
            people: vec![],
            carrying: vec![],
            items_here: vec![],
            coins: coins.into_iter().map(|c| c.0).collect(),
            meters: self.story_meters()?,
        };
        if let Some(loc) = here {
            view.here = Some((loc, self.location_name(loc)?));
            let v = self.view(loc)?;
            view.exits = v.exits.iter().filter(|e| e.state != "sensed").map(|e| (e.to, e.to_name.clone())).collect();
            view.in_town = self.town_of(loc)?.is_some();
            if view.in_town {
                let exits: Vec<i64> = view.exits.iter().map(|e| e.0).collect();
                view.nearby = self.hop_spots(loc)?.into_iter().filter(|(id, _)| !exits.contains(id)).take(16).collect();
            }
            view.people = v
                .entities
                .iter()
                .filter(|e| e.state != "sensed" && e.condition != "dead")
                .map(|e| {
                    let attitude: String = self
                        .db
                        .query_row("SELECT attitude FROM npc_minds WHERE entity_id = ?1", params![e.id], |r| r.get(0))
                        .unwrap_or_else(|_| if e.hostile { "hostile".into() } else { "neutral".into() });
                    (e.id, e.name.clone(), attitude)
                })
                .collect();
            view.items_here = v.items.iter().filter(|i| i.state != "sensed").map(|i| (i.id, i.name.clone())).collect();
        }
        if let Some(p) = player {
            let mut stmt = self.db.prepare("SELECT id, name, quantity FROM items WHERE owner_id = ?1").map_err(err)?;
            let rows = stmt.query_map(params![p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
            view.carrying = rows.collect::<std::result::Result<_, _>>().map_err(err)?;
        }
        Ok(view)
    }

    /// Whether the engine already sold the player character something like this item while
    /// resolving the turn this narration answers. A bought billet came twice once: the engine's
    /// and the tracker's (playtest 3).
    pub(crate) fn bought_this_turn(&self, item: &str) -> Result<bool> {
        let Some(turn) = self.meta("resolved_turn")?.filter(|t| !t.is_empty()) else { return Ok(false) };
        let mut stmt = self.db.prepare("SELECT memo FROM ledger WHERE turn = ?1 AND memo LIKE 'bought %'").map_err(err)?;
        let mut memos: Vec<String> = stmt.query_map(params![turn], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
        // And what they made (crafting.rs).
        if self.meta("made_turn")?.as_deref() == Some(turn.as_str()) {
            memos.extend(self.meta("made")?.unwrap_or_default().split('|').map(|m| format!("bought {m}")));
        }
        let words = |t: &str| -> Vec<String> {
            super::build::simplify(t).split(' ').filter(|w| w.len() >= 4 && !["some", "with", "from", "good", "small", "large", "fine", "pair", "handful"].contains(w)).map(|w| w.trim_end_matches('s').to_string()).collect()
        };
        let want = words(item);
        Ok(memos.iter().any(|m| {
            let got = words(m.trim_start_matches("bought "));
            want.iter().any(|w| got.contains(w))
        }))
    }

    /// Whether the engine moved the player character's money while resolving the turn this
    /// narration answers (resolve_turn records which turn that was). Their purse then already
    /// says what changed hands.
    pub(crate) fn player_paid_this_turn(&self) -> Result<bool> {
        let (Some(p), Some(turn)) = (self.player()?, self.meta("resolved_turn")?) else { return Ok(false) };
        if turn.is_empty() {
            return Ok(false);
        }
        let purse = self.purse(p)?;
        let n: i64 = self
            .db
            .query_row("SELECT COUNT(*) FROM ledger WHERE turn = ?1 AND (from_account = ?2 OR to_account = ?2)", params![turn, purse], |r| r.get(0))
            .map_err(err)?;
        Ok(n > 0)
    }

    /// Checks every delta against the current state. Empty means all of them are fine.
    /// `directed`: a passage the player's own word decided (ai/nudge.rs), with nothing rolled.
    /// The world follows it, so the limits that guard the referee's calls are lifted for it:
    /// getting away or someone new arriving while cornered, deaths in a fight, the player's own
    /// death, coming back to life, the player paying, being cured, wounded or blessed. What keeps
    /// the world consistent still holds: the quote is in the passage, time goes forward, things
    /// exist and are where they're said to be, nobody gives or pays what they don't have.
    pub fn validate_as(&self, deltas: &[Delta], narration: &str, directed: bool) -> Result<Vec<Rejection>> {
        // Padded so a quote only matches whole words ("he left" isn't found in "she left").
        let text = format!(" {} ", normalize(narration));
        let now = self.now()?;
        let player = self.player()?;
        let player_loc = match player {
            Some(p) => self.entity_location(p)?,
            None => None,
        };
        // Cornered by enemies, nothing gets away or arrives by narration alone; the player's word
        // gets them out.
        let locked = match player_loc {
            Some(l) if !directed => self.danger_lock(l)?,
            _ => false,
        };
        let mut out = Vec::new();
        let mut no = |i: usize, reason: String| out.push(Rejection { index: i, reason });
        let mut goes = 0;

        for (i, d) in deltas.iter().enumerate() {
            let q = normalize(d.quote());
            if q.chars().count() < 3 || !text.contains(&format!(" {q} ")) {
                no(i, format!("the quote \"{}\" is not in the narration", d.quote()));
                continue;
            }
            match d {
                Delta::Time { minutes, .. } => {
                    if *minutes < 0 {
                        no(i, "time can't go backwards".into());
                    } else if *minutes > 7 * DAY {
                        no(i, "more than a week can't pass in one turn; long journeys and rests go through travel".into());
                    }
                }
                Delta::Clock { hour, minute, .. } => {
                    let today = now - now.rem_euclid(DAY);
                    let mut claimed = today + hour * 60 + minute;
                    // "It's 1am" after 11pm means tomorrow, not earlier today.
                    if claimed < now && now - claimed > 12 * 60 {
                        claimed += DAY;
                    }
                    if claimed < now {
                        no(i, format!("it is already {}, time can't go back to {:02}:{:02}", clock::describe(now), hour, minute));
                    }
                }
                Delta::Move { who, to, .. } => {
                    let Some(id) = self.resolve(who)? else { no(i, "no such person".into()); continue };
                    if !self.alive(id)? {
                        no(i, "the dead don't walk".into());
                        continue;
                    }
                    let exists: Option<i64> = self.db.query_row("SELECT id FROM locations WHERE id = ?1", params![to], |r| r.get(0)).optional().map_err(err)?;
                    if exists.is_none() {
                        no(i, format!("place {to} doesn't exist"));
                        continue;
                    }
                    if Some(id) == player {
                        no(i, "the player character's own walks are \"go\", not \"move\"".into());
                    }
                }
                Delta::Go { to, place, .. } => {
                    let Some(here) = player_loc else { no(i, "the player isn't anywhere yet".into()); continue };
                    if goes > 0 {
                        no(i, "one go per passage: where they ended up".into());
                        continue;
                    }
                    goes += 1;
                    if player.is_some_and(|p| !self.alive(p).unwrap_or(false)) {
                        no(i, "the dead don't walk".into());
                    } else if locked {
                        no(i, "with enemies on them, getting away is the player character's own action, not the passage's".into());
                    } else if let Err(why) = self.hop_target(here, *to, place.as_deref(), narration)? {
                        no(i, why);
                    }
                }
                Delta::Gain { who, item, item_id, qty, .. } => {
                    let Some(id) = self.resolve(who)? else { no(i, "no such person".into()); continue };
                    if item_id.is_none() && is_money(item) {
                        no(i, "money only moves through the ledger, not as an item".into());
                        continue;
                    }
                    if *qty < 1 {
                        no(i, "quantity must be at least 1".into());
                        continue;
                    }
                    match item_id {
                        Some(item) => {
                            let at: Option<(Option<i64>, Option<i64>)> = self
                                .db
                                .query_row("SELECT owner_id, location_id FROM items WHERE id = ?1", params![item], |r| Ok((r.get(0)?, r.get(1)?)))
                                .optional()
                                .map_err(err)?;
                            let here = self.entity_location(id)?;
                            match at {
                                None => no(i, format!("item {item} doesn't exist")),
                                Some((Some(_), _)) => no(i, "someone already has that item; use give".into()),
                                Some((None, loc)) if loc != here => no(i, "that item isn't here".into()),
                                _ => {}
                            }
                        }
                        None if locked && Some(id) == player && !self.just_stolen(item)? => no(i, "nothing new can appear while enemies have the player cornered".into()),
                        None if Some(id) == player && self.bought_this_turn(item)? => {
                            no(i, "the engine already handed over what the player character bought or made this turn; leave it out".into())
                        }
                        None => {}
                    }
                }
                Delta::Lose { who, item_id, qty, .. } => {
                    let Some(id) = self.resolve(who)? else { no(i, "no such person".into()); continue };
                    match self.owns(id, *item_id)? {
                        None => no(i, "they don't have that item".into()),
                        Some(_) if !directed && Some(id) == player && self.settled_stack(*item_id)? => no(i, SETTLED.into()),
                        Some(have) if have < *qty => no(i, format!("they only have {have}")),
                        _ => {}
                    }
                }
                Delta::Give { from, to, item_id, .. } => {
                    let (Some(a), Some(b)) = (self.resolve(from)?, self.resolve(to)?) else { no(i, "no such person".into()); continue };
                    if self.owns(a, *item_id)?.is_none() {
                        no(i, "the giver doesn't have that item".into());
                    } else if !directed && Some(a) == player && self.settled_stack(*item_id)? {
                        no(i, SETTLED.into());
                    } else if self.entity_location(a)? != self.entity_location(b)? {
                        no(i, "they aren't in the same place".into());
                    } else if !self.alive(b)? {
                        no(i, "the dead can't take things".into());
                    }
                }
                Delta::Attitude { who, attitude, .. } => {
                    let Some(id) = self.resolve(who)? else { no(i, "no such person".into()); continue };
                    if Some(id) == player {
                        no(i, "attitude is how NPCs feel about the player".into());
                    } else if attitude.split_whitespace().count() > 3 || attitude.trim().is_empty() {
                        no(i, "attitude must be a word or two".into());
                    }
                }
                Delta::Meet { name, .. } => {
                    if locked {
                        no(i, "nobody new can show up while enemies have the player cornered".into());
                    } else if name.trim().is_empty() {
                        no(i, "a new person needs a name".into());
                    } else if player_loc.is_none() {
                        no(i, "the player isn't anywhere yet".into());
                    }
                }
                Delta::Learn { subject, id, .. } => {
                    let table = match subject.as_str() {
                        "location" => "locations",
                        "route" => "routes",
                        "feature" => "features",
                        "entity" => "entities",
                        "item" => "items",
                        _ => {
                            no(i, format!("unknown kind of thing: {subject}"));
                            continue;
                        }
                    };
                    let found: Option<i64> = self.db.query_row(&format!("SELECT id FROM {table} WHERE id = ?1"), params![id], |r| r.get(0)).optional().map_err(err)?;
                    if found.is_none() {
                        no(i, format!("{subject} {id} doesn't exist"));
                    }
                }
                Delta::Death { who, .. } => {
                    let Some(id) = self.resolve(who)? else { no(i, "no such person".into()); continue };
                    // Already dead (the referee settled it this turn) is simply already recorded.
                    // The player's word settles who dies with no referee to ask.
                    if directed {
                        continue;
                    }
                    if self.alive(id)? && Some(id) == player {
                        let health: i64 = self.db.query_row("SELECT health FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                        let lethal = self.meta("lethal")?.is_some();
                        if health > 20 && !lethal {
                            no(i, "the referee didn't rule this lethal; the player can't die from narration alone".into());
                        }
                    } else if self.alive(id)? && self.meta("fought")?.as_deref() == Some("1") {
                        // The player fought this turn: who falls is the referee's call.
                        let health: i64 = self.db.query_row("SELECT health FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                        if health > 20 {
                            no(i, "the player's fight is the referee's to settle, and it left them standing".into());
                        }
                    }
                }
                Delta::Revive { who, cause_item, .. } => {
                    let Some(id) = self.resolve(who)? else { no(i, "no such person".into()); continue };
                    if self.alive(id)? {
                        no(i, "they aren't dead".into());
                        continue;
                    }
                    // The Crafter writes the category onto the item itself; only items with a
                    // type reference carry it in item_types, so fall back to items.category.
                    let cause: Option<(String, Option<i64>, Option<i64>)> = self
                        .db
                        .query_row(
                            "SELECT COALESCE(t.category, i.category, ''), i.owner_id, i.location_id FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.id = ?1",
                            params![cause_item],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .optional()
                        .map_err(err)?;
                    let magic = |c: &str| c == "magic" || c == "resurrection";
                    match cause {
                        // The player's word brings them back, whatever the passage credits.
                        _ if directed => {}
                        // Carried by the player, or lying right there in the scene.
                        Some((cat, owner, loc)) if magic(&cat) && (owner == player || loc == player_loc) => {}
                        Some((cat, ..)) if magic(&cat) => no(i, "it has to be carried by the player, or be right there".into()),
                        _ => no(i, "the dead stay dead unless something in the world can bring them back".into()),
                    }
                }
                Delta::Heal { who, .. } => {
                    let Some(id) = self.resolve(who)? else { no(i, "no such person".into()); continue };
                    if !directed {
                        no(i, "wounds heal through rest and treatment, which the engine settles".into());
                    } else if !self.alive(id)? {
                        no(i, "the dead aren't healed; they come back with revive".into());
                    }
                }
                Delta::Money { from, to, amount, coin, .. } => {
                    let (Some(Some(a)), Some(Some(b))) = (from.as_ref().map(|w| self.resolve(w)).transpose()?, to.as_ref().map(|w| self.resolve(w)).transpose()?) else {
                        no(i, "money needs who paid and who was paid".into());
                        continue;
                    };
                    let value = self.coin_value(coin)?.map(|v| v.saturating_mul(*amount));
                    // The amount has to be in the words quoted ("hands her three coppers"), and it
                    // has to be the amount claimed: coins counted out without a sum, or a sum
                    // read in the wrong coin, are not a payment the world can record.
                    let coins: Vec<(String, i64)> = self.coins()?;
                    let stated = super::holdings::parse_money(d.quote(), &coins);
                    match value {
                        None => no(i, format!("unknown coin: {coin}")),
                        Some(v) if v <= 0 => no(i, "nothing was paid".into()),
                        Some(_) if a == b => no(i, "nobody pays themselves".into()),
                        Some(_) if Some(a) == player && !directed => no(i, "what the player character pays goes through their own actions (give, buy, hire)".into()),
                        Some(v) if stated != Some(v) => no(i, "the quote must say how much was paid, as the amount and the coin".into()),
                        Some(_) if Some(b) == player && self.player_paid_this_turn()? => {
                            no(i, "the engine already settled the player character's money this turn (a purchase, a wage, a gift); that is the only payment".into())
                        }
                        Some(_) if !self.alive(a)? || !self.alive(b)? => no(i, "the dead don't pay or get paid".into()),
                        Some(_) if self.entity_location(a)? != self.entity_location(b)? => no(i, "they aren't in the same place".into()),
                        Some(v) if self.balance(self.purse(a)?)? < v => no(i, format!("the payer only has {}", self.money(self.balance(self.purse(a)?)?)?)),
                        _ => {}
                    }
                }
                Delta::Effect { who, name, kind, hours, .. } => {
                    let Some(id) = self.resolve(who)? else { no(i, "no such person".into()); continue };
                    if !super::effects::KINDS.contains(&kind.as_str()) {
                        no(i, format!("unknown kind of effect: {kind}"));
                    } else if super::effects::transient_pose(kind, name) {
                        no(i, "a passing expression or pose is not a condition".into());
                    } else if name.trim().len() < 2 {
                        no(i, "an effect needs a name".into());
                    } else if *hours < 0 || *hours > 720 {
                        no(i, "hours must be 0 to 720".into());
                    } else if Some(id) == player && super::effects::GRANTED.contains(&kind.as_str()) && !directed {
                        no(i, "blessings and wards on the player come from abilities and items, not narration".into());
                    } else if kind == "injury" && !directed {
                        no(i, "lasting injuries come from the referee's blows, not narration".into());
                    } else if kind == "injury" && Some(id) == player {
                        // Even in the player's own passage, an injury pinned on the player
                        // character is far likelier the tracker mistaking whose wound it is than
                        // what the player asked for (lab, 2026-12-15: the foe's wound landed on
                        // the hero who won without a scratch).
                        no(i, "the player character's wounds are the engine's; put the injury on the one who was hit, or drop it".into());
                    }
                }
                Delta::Cure { who, name, .. } => {
                    let Some(id) = self.resolve(who)? else { no(i, "no such person".into()); continue };
                    let want = super::build::simplify(name);
                    let found: Vec<String> = {
                        let mut stmt = self.db.prepare("SELECT kind || ' ' || name FROM effects WHERE entity_id = ?1").map_err(err)?;
                        let rows = stmt.query_map(params![id], |r| r.get::<_, String>(0)).map_err(err)?;
                        rows.filter_map(|r| r.ok()).collect()
                    };
                    let hit = found.iter().find(|f| super::build::simplify(f).contains(&want) || want.split(' ').any(|w| w.len() >= 4 && f.contains(w)));
                    match hit {
                        None => no(i, format!("nothing called {name} affects them")),
                        Some(f) if Some(id) == player && !directed && !f.starts_with("drunk") && self.meta("cured_ok")?.as_deref() != Some("1") => {
                            no(i, "the player is only cured through treatment or a remedy the referee resolved".into())
                        }
                        _ => {}
                    }
                }
                Delta::Eat { .. } => {
                    if player.is_none() {
                        no(i, "nobody to eat".into());
                    }
                }
                Delta::Identify { item_id, item, .. } => {
                    let Some(p) = player else { no(i, "nobody carries it".into()); continue };
                    if self.owns(p, *item_id)?.is_none() {
                        no(i, "the player character doesn't carry that item".into());
                    } else if item.trim().len() < 3 {
                        no(i, "give the item's name".into());
                    }
                }
                Delta::Sleep { .. } => {
                    if player.is_none() {
                        no(i, "nobody to sleep".into());
                    } else if locked {
                        no(i, "nobody sleeps while enemies have them cornered".into());
                    } else if self.meta("rested")?.as_deref() == Some("1") {
                        no(i, "the engine already passed this turn's rest or work; drop the sleep".into());
                    }
                }
                Delta::Meter { name, change, .. } => {
                    if !self.meter_moves(name, change)? {
                        no(i, format!("{name} can't change that way now"));
                    }
                }
            }
        }
        Ok(out)
    }

    /// An ordinary passage's changes (apply_deltas_as).
    #[cfg(test)]
    pub fn apply_deltas(&self, deltas: &[Delta], narration: &str) -> Result<std::result::Result<usize, Vec<Rejection>>> {
        self.apply_deltas_as(deltas, narration, false)
    }

    /// The tracker's changes without the ones that would change nothing: learning what the
    /// player character already knows (everyone and everything in <state> is), and no time
    /// passing. Each still needs a quote of its own, and a small model quoting the name it
    /// "learned" ("The Watchman") once had the whole batch refused and asked again three times
    /// over (friend's logs, Dec 2026).
    pub fn without_noops(&self, deltas: Vec<Delta>) -> Result<Vec<Delta>> {
        let mut out = Vec::with_capacity(deltas.len());
        for d in deltas {
            let noop = match &d {
                // Once a passage, and never past its end.
                Delta::Meter { name, change, .. } => out.iter().any(|x| matches!(x, Delta::Meter { name: n, .. } if n == name)) || !self.meter_moves(name, change)?,
                Delta::Learn { subject, id, .. } => self.noticed(subject, *id)?,
                Delta::Time { minutes, .. } => *minutes == 0,
                _ => false,
            };
            if !noop {
                out.push(d);
            }
        }
        Ok(out)
    }

    /// Validates and, if everything passes, applies the whole batch in one transaction under the
    /// current turn. Refusals come back with nothing applied. `directed`: the passage was the
    /// player's word (see validate_as).
    #[cfg(test)]
    pub fn apply_deltas_as(&self, deltas: &[Delta], narration: &str, directed: bool) -> Result<std::result::Result<usize, Vec<Rejection>>> {
        self.apply_tracked(deltas, narration, directed, None)
    }

    pub fn apply_tracked(&self, deltas: &[Delta], narration: &str, directed: bool, marker: Option<(&str,&str)>) -> Result<std::result::Result<usize, Vec<Rejection>>> {
        let bad = self.validate_as(deltas, narration, directed)?;
        if !bad.is_empty() {
            return Ok(Err(bad));
        }
        let tx = self.tx()?;
        let player = self.player()?;
        let player_loc = match player {
            Some(p) => self.entity_location(p)?,
            None => None,
        };
        // Keep the pre-change audience with this reply. The performer runs
        // later, when the tracker may already have moved someone.
        if marker.is_some() && let (Some(pid), Some(loc)) = (player, player_loc) {
            let mut changes = deltas.iter().filter_map(|d| match d {
                Delta::Go {quote,..} | Delta::Move {quote,..} | Delta::Meet {quote,..}
                | Delta::Death {quote,..} | Delta::Revive {quote,..} => Some(quote.as_str()),
                _ => None
            });
            if let Some(first) = changes.next() {
                let boundary = if changes.all(|q| q == first) { first } else { "" };
                let snapshot = serde_json::to_string(&(boundary, self.audience(loc)?)).map_err(err)?;
                self.episode(pid, "audience", "before", &snapshot, false, None)?;
            }
        }
        let rested = self.meta("rested")?.as_deref() == Some("1");
        for d in deltas {
            match d {
                // A rest or sleep this turn already moved the clock (and healed for it): the
                // narration describing it isn't more time on top.
                Delta::Time { .. } | Delta::Clock { .. } if rested => {}
                Delta::Time { minutes, .. } => {
                    self.advance(*minutes)?;
                }
                Delta::Clock { hour, minute, .. } => {
                    // The same reading of the hour as validate_as: past by more than half a day
                    // means tomorrow. Past by less, it names the moment the batch's own time has
                    // just moved beyond ("time +1m" then "clock 08:00" at 08:00), so the clock
                    // stays. Rolling over to tomorrow then once made a passage of a minute or
                    // two last a whole day (friend's logs, Dec 2026: Day 1 08:00 to Day 2 08:00).
                    let now = self.now()?;
                    let today = now - now.rem_euclid(DAY);
                    let mut t = today + hour * 60 + minute;
                    if t < now && now - t > 12 * 60 {
                        t += DAY;
                    }
                    if t > now {
                        self.advance(t - now)?;
                    }
                }
                Delta::Move { who, to, .. } => {
                    if let Some(id) = self.resolve(who)? {
                        self.move_entity(id, *to)?;
                    }
                }
                Delta::Go { to, place, quote: _ } => {
                    if let (Some(p), Some(here)) = (player, player_loc) && let Ok(hop) = self.hop_target(here, *to, place.as_deref(), narration)? {
                        self.walk_hop(p, here, hop, !rested)?;
                    }
                }
                Delta::Gain { who, item, item_id, qty, .. } => {
                    let id = self.resolve(who)?;
                    // A "new" item with the name of one lying right here is that one.
                    let lying = match (item_id, id.map(|i| self.entity_location(i)).transpose()?.flatten()) {
                        (None, Some(loc)) => self.item_here_named(loc, item)?,
                        _ => None,
                    };
                    match (item_id.or(lying), id) {
                        (Some(it), Some(to)) => {
                            let (n, _) = self.quoted(it, d.quote())?;
                            self.hand_over(it, n, To::Person(to))?;
                        }
                        (_, id) => {
                            self.db.execute("INSERT INTO items (name, owner_id, quantity) VALUES (?1, ?2, ?3)", params![item, id, qty]).map_err(err)?;
                        }
                    };
                }
                Delta::Lose { who, item_id, qty, .. } => {
                    let id = self.resolve(who)?;
                    // Put down is not gone: it lies where they left it, to be picked up again.
                    if let Some(here) = player_loc.filter(|_| id == player && set_down(&sentence_of(narration, d.quote()))) {
                        let have = self.count_of(*item_id)?;
                        let (said, _) = self.quoted(*item_id, d.quote())?;
                        let lying = self.hand_over(*item_id, if *qty > 1 { *qty } else { said }.min(have), To::Ground(here))?;
                        self.learn("item", lying, super::fog::KNOWN)?;
                        continue;
                    }
                    self.db.execute("UPDATE items SET quantity = quantity - ?3 WHERE id = ?1 AND owner_id = ?2", params![item_id, id, qty]).map_err(err)?;
                    self.db.execute("DELETE FROM items WHERE id = ?1 AND quantity <= 0", params![item_id]).map_err(err)?;
                }
                Delta::Give { to, item_id, .. } => {
                    if let Some(b) = self.resolve(to)? {
                        let (n, _) = self.quoted(*item_id, d.quote())?;
                        self.hand_over(*item_id, n, To::Person(b))?;
                    }
                }
                Delta::Attitude { who, attitude, .. } => {
                    // People with a mind feel through the Performer (minds.rs), whose shifts Rust
                    // caps; a word from the tracker would bypass that. Accepted, not applied.
                    if let Some(id) = self.resolve(who)?.filter(|id| !self.is_minded(*id).unwrap_or(false)) {
                        self.db
                            .execute(
                                "INSERT INTO npc_minds (entity_id, attitude) VALUES (?1, ?2) ON CONFLICT(entity_id) DO UPDATE SET attitude = excluded.attitude",
                                params![id, attitude.trim()],
                            )
                            .map_err(err)?;
                    }
                }
                Delta::Meet { name, hostile, count, .. } => {
                    // Someone the world already has by that name is that person arriving, not a twin.
                    match self.person_named(&label(name))? {
                        Some(id) => {
                            if let Some(l) = player_loc {
                                self.move_entity(id, l)?;
                            }
                            self.learn("entity", id, "known")?;
                        }
                        None => {
                            // An ordinary adult until someone who knows more says otherwise; several
                            // together are one band that fights and falls as a number.
                            let n = count.unwrap_or(1).clamp(1, 50);
                            let id = self.add_entity(if n > 1 { "group" } else { "npc" }, &label(name), player_loc, 2)?;
                            // Someone who bursts in hostile has seen whom they came for, so they
                            // fight from the next turn; and like any fight that finds the player,
                            // it's a moment Try Again comes back to (once per fight).
                            self.db.execute("UPDATE entities SET hostile = ?2, aware = ?2, count = ?3 WHERE id = ?1", params![id, hostile, n]).map_err(err)?;
                            if *hostile && self.meta("fight_mark")?.is_none() {
                                self.mark_checkpoint("a fight started")?;
                                self.set_meta("fight_mark", "1")?;
                            }
                            self.learn("entity", id, "known")?;
                            // Someone the story brings in by their own name could matter: they get
                            // a mind, first known by the line that brought them in (or by their
                            // Codex entry, which replaces it, see minds_from_codex).
                            if n == 1 && personal_name(&label(name)) {
                                let attitude = if *hostile { "hostile" } else { "neutral" };
                                self.db.execute("INSERT OR IGNORE INTO npc_minds (entity_id, attitude) VALUES (?1, ?2)", params![id, attitude]).map_err(err)?;
                                self.db.execute("UPDATE entities SET important = 1 WHERE id = ?1", params![id]).map_err(err)?;
                                self.seed_mind(id, &format!("As first seen: {}", d.quote()), &[], attitude)?;
                            }
                        }
                    }
                }
                Delta::Learn { subject, id, .. } => {
                    self.learn(subject, *id, "noticed")?;
                }
                Delta::Death { who, .. } => {
                    if let Some(id) = self.resolve(who)?.filter(|id| self.alive(*id).unwrap_or(false)) {
                        self.db.execute("UPDATE entities SET alive = 0, health = 0 WHERE id = ?1", params![id]).map_err(err)?;
                        if Some(id) != player {
                            self.drop_belongings(id)?;
                        }
                        if Some(id) == player {
                            self.record_death()?;
                        }
                    }
                }
                Delta::Revive { who, cause_item, .. } => {
                    if let Some(id) = self.resolve(who)? {
                        self.db.execute("UPDATE entities SET alive = 1, health = 10 WHERE id = ?1", params![id]).map_err(err)?;
                        // The magic that did it is spent. Brought back by the player's word, the
                        // item the passage credits may be anything or nothing, and only magic
                        // carried by the player or lying right there is used up.
                        let cause: Option<(String, Option<i64>, Option<i64>)> = self
                            .db
                            .query_row(
                                "SELECT COALESCE(t.category, i.category, ''), i.owner_id, i.location_id FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.id = ?1",
                                params![cause_item],
                                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                            )
                            .optional()
                            .map_err(err)?;
                        if let Some((cat, owner, loc)) = cause
                            && (cat == "magic" || cat == "resurrection")
                            && (owner == player || (loc.is_some() && loc == player_loc))
                        {
                            self.db.execute("DELETE FROM items WHERE id = ?1", params![cause_item]).map_err(err)?;
                        }
                        if Some(id) == player {
                            self.db.execute("DELETE FROM meta WHERE key = 'death_turn'", []).map_err(err)?;
                        }
                    }
                }
                Delta::Heal { who, .. } => {
                    if let Some(id) = self.resolve(who)? {
                        self.db.execute("UPDATE entities SET health = 100 WHERE id = ?1 AND alive = 1", params![id]).map_err(err)?;
                    }
                }
                Delta::Money { from, to, amount, coin, .. } => {
                    if let (Some(a), Some(b), Some(v)) = (from.as_ref().and_then(|w| self.resolve(w).ok().flatten()), to.as_ref().and_then(|w| self.resolve(w).ok().flatten()), self.coin_value(coin)?) {
                        self.transfer(self.purse(a)?, self.purse(b)?, v.saturating_mul(*amount), "paid")?;
                    }
                }
                Delta::Effect { who, name, kind, hours, .. } => {
                    if let Some(id) = self.resolve(who)? {
                        self.add_effect(id, name, kind, *hours)?;
                    }
                }
                Delta::Cure { who, name, .. } => {
                    if let Some(id) = self.resolve(who)? {
                        self.cure(id, name, &[])?;
                    }
                }
                Delta::Eat { food, drink, .. } => {
                    self.eat(*food, *drink)?;
                }
                Delta::Identify { item_id, item, .. } => {
                    let was: String = self.db.query_row("SELECT name FROM items WHERE id = ?1", params![item_id], |r| r.get(0)).map_err(err)?;
                    let name: String = item.trim().chars().take(60).collect();
                    self.db
                        .execute(
                            "UPDATE items SET name = ?2, detail = CASE WHEN detail = '' THEN ?3 ELSE detail END WHERE id = ?1",
                            params![item_id, name, format!("First found as {was}.")],
                        )
                        .map_err(err)?;
                }
                Delta::Sleep { quote } => {
                    if self.meta("rested")?.as_deref() != Some("1") {
                        // A length only counts from the line that says they sleep ("dozes for an
                        // hour"); the rest of the story's hours ("they talk for an hour first")
                        // are other things. Without one, it's until the morning the story asks for.
                        let minutes = if super::body::slept_for(&quote.to_lowercase()).is_some() {
                            super::body::rest_minutes(quote, true, self.now()?)
                        } else {
                            super::body::night_minutes(&format!("{quote} {narration}"), self.now()?)
                        };
                        self.set_resting("sleep")?;
                        self.advance(minutes)?;
                        self.set_resting("")?;
                        self.set_meta("rested", "1")?;
                    }
                }
                Delta::Meter { name, change, .. } => self.move_meter(name, change)?,
            }
        }
        // A passage always takes a little time: talk, a meal, a scene. Playtest 4's four
        // turns of a night's scenes left the clock where it was.
        let began: Option<i64> = self.meta("turn_began")?.and_then(|t| t.parse().ok());
        if began == Some(self.now()?) {
            let words = narration.split_whitespace().count() as i64;
            self.advance((words / 25).clamp(3, 15))?;
        }
        // The effects and the idempotency marker must survive or roll back together.
        if let Some((key, variant)) = marker {
            self.set_meta(key, variant)?;
            // A fast next turn can index this exchange before recovery has
            // applied its travel or time. Correct metadata in the same commit,
            // leaving text, corrections, ids and embeddings intact.
            if !deltas.is_empty() && let Some(turn) = key.strip_prefix("tracked:") {
                let now = self.now()?;
                let loc = player.map(|p| self.entity_location(p)).transpose()?.flatten();
                let updated = self.db.execute(
                    "UPDATE memory_sources SET at=?2, place=(SELECT name FROM locations WHERE id=?3)
                     WHERE turn=?1 AND substr(revision, -length(?4)-1) = ':'||?4",
                    params![turn, now, loc, variant],
                ).map_err(err)?;
                if updated > 0 {
                    self.db.execute("UPDATE memories SET at=?2, location_id=?3 WHERE turn=?1 AND kind LIKE 'turn.%'",
                        params![turn, now, loc]).map_err(err)?;
                }
            }
        }
        tx.commit().map_err(err)?;
        Ok(Ok(deltas.len()))
    }
}

/// A newcomer's name as the world keeps it: "a mud-caked thief" is "Mud-caked thief", "the
/// collector" is "Collector"; a real name or title ("The Grey Abbess") stays as written.
pub(crate) fn label(name: &str) -> String {
    let t = name.trim();
    let lower = t.to_lowercase();
    let rest = ["a ", "an ", "the "].iter().find(|a| lower.starts_with(*a)).map(|a| t[a.len()..].trim_start());
    let t = match rest {
        Some(r) if r.chars().next().is_some_and(|c| c.is_lowercase()) || !lower.starts_with("the ") => r,
        _ => t,
    };
    // "A pair of weary carters" is "Weary carters": how many is the band's count, not its name.
    let lower = t.to_lowercase();
    let t = ["pair of ", "couple of ", "group of ", "band of ", "handful of ", "bunch of ", "few ", "several ", "some ", "two ", "three ", "four "]
        .iter()
        .find(|q| lower.starts_with(*q) && t.len() > q.len())
        .map(|q| t[q.len()..].trim_start())
        .unwrap_or(t);
    let mut c = t.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Words that describe someone rather than name them.
const NOT_A_NAME: &[&str] = &[
    "guard", "guards", "pilot", "sailor", "merchant", "stranger", "woman", "man", "boy", "girl", "child", "soldier", "thug", "clerk", "keeper", "innkeeper",
    "priest", "beggar", "thief", "captain", "old", "young", "the", "a", "an", "weary", "burly", "hooded", "local", "fisherman", "fishmonger", "carter",
    "laborer", "deckhand", "watchman", "sergeant", "weathered", "grizzled", "scarred", "nervous", "tall", "short", "stout", "elderly", "drunk", "drunken",
    "masked", "armed", "big", "little", "senior", "junior",
    // Roles a scene is full of (the portraits beside the message box show only people of name).
    "dockhand", "patron", "barkeep", "bartender", "barmaid", "cook", "porter", "messenger", "farmer", "hunter", "blacksmith", "smith", "servant", "maid",
    "healer", "peddler", "vendor", "shopkeeper", "tavernkeeper", "ferryman", "boatman", "mercenary", "sellsword", "bandit", "pirate", "smuggler",
    "traveler", "traveller", "pilgrim", "monk", "nun", "acolyte", "fisherwoman", "fishwife", "fishermen", "worker", "labourer", "noble", "regular",
];

/// A name of someone's own ("Bruna Hallow", "Joss", "Captain Hale"), not a description of them
/// ("weary toll collector", "Guard").
pub fn personal_name(name: &str) -> bool {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.is_empty() || words.len() > 4 {
        return false;
    }
    // A role written in two words is still a role: "Dock Hand" once got a portrait (Qwen lab).
    let joined: String = words.concat().to_lowercase();
    if NOT_A_NAME.contains(&joined.as_str()) {
        return false;
    }
    let capital = |w: &&str| w.chars().next().is_some_and(char::is_uppercase) || ["of", "the", "de", "van", "von", "du"].contains(w);
    // "Salt-stained" is a description with a capital; "Anne-Marie" capitalizes every part.
    let named = |w: &&str| w.split('-').all(|p| p.chars().next().is_some_and(char::is_uppercase)) && !NOT_A_NAME.contains(&w.to_lowercase().as_str());
    words.iter().all(capital) && words.iter().any(named)
}

/// Where a passage walked the player character: a spot the world has (with the minutes the
/// walk takes), or a spot in town it names that the world doesn't have yet.
#[derive(Clone, Debug, PartialEq)]
pub enum Hop {
    Spot(i64, i64),
    New(String),
}

/// The longest walk across town that's still a walk (about 40 minutes), in hours.
const HOP_HOURS: f64 = 0.67;

/// Kinds of place a walk across town never ends on: getting there is travel.
const NOT_A_HOP: [&str; 6] = ["road", "wilds", "settlement", "waypoint", "region", "dungeon"];

/// Words that say where someone is without naming a place ("back outside", "the door").
const NOT_A_PLACE: [&str; 20] = [
    "outside", "inside", "door", "doorway", "corner", "room", "street", "road", "path", "alley", "back", "front", "upstairs", "downstairs", "hallway",
    "stairs", "away", "home", "there", "town",
];

/// A new spot's kind from its name ("the weigh house" is a building, "rope row" a street).
fn spot_kind(name: &str) -> &'static str {
    let words: Vec<String> = name.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    if has(&["street", "row", "lane", "alley", "way", "walk", "steps", "stair"]) {
        "street"
    } else if has(&["square", "plaza", "green", "commons"]) {
        "square"
    } else if has(&["market", "bazaar", "fair", "stalls"]) {
        "market"
    } else if has(&["quay", "dock", "docks", "pier", "wharf", "harbor", "harbour", "jetty", "landing"]) {
        "dock"
    } else if has(&["yard", "courtyard"]) {
        "yard"
    } else {
        "building"
    }
}

impl World {
    /// The change notice's lines for a batch `apply_deltas` just applied, leaving out what was
    /// accepted but changed nothing: time the turn's rest already passed (`rested`, as it was
    /// before the batch), a feeling for someone with a mind (the Performer's to move), a walk
    /// that didn't take the player anywhere.
    pub fn notice_for(&self, view: &TrackerView, deltas: &[Delta], rested: bool) -> Result<Vec<String>> {
        let moved = match self.player()? {
            Some(p) => self.entity_location(p)? != view.here.as_ref().map(|h| h.0),
            None => false,
        };
        let mut shown = Vec::new();
        for d in deltas {
            let applied = match d {
                Delta::Time { .. } | Delta::Clock { .. } => !rested,
                Delta::Attitude { who, .. } => match self.resolve(who)? {
                    Some(id) => !self.is_minded(id)?,
                    None => false,
                },
                Delta::Go { .. } => moved,
                _ => true,
            };
            if applied {
                shown.push(d.clone());
            }
        }
        Ok(notice_lines(view, &shown))
    }
}

/// What a batch of changes did, a line each, for the change notice on the play screen (Settings >
/// General > Story Notifications). In the player's terms, from the view the tracker was shown: names,
/// never ids, Title Case, and numbers only for time and money.
pub fn notice_lines(view: &TrackerView, deltas: &[Delta]) -> Vec<String> {
    let who = |w: &Who| -> String {
        match w {
            Who::Name(n) if n.eq_ignore_ascii_case("player") => "You".into(),
            Who::Name(n) => title(n),
            Who::Id(id) => view.people.iter().find(|p| p.0 == *id).map(|p| title(&p.1)).unwrap_or_else(|| "Someone".into()),
        }
    };
    let you = |w: &Who| matches!(w, Who::Name(n) if n.eq_ignore_ascii_case("player"));
    let item = |id: i64| {
        view.carrying.iter().map(|c| (c.0, &c.1)).chain(view.items_here.iter().map(|c| (c.0, &c.1))).find(|c| c.0 == id).map(|c| title(c.1)).unwrap_or_else(|| "Something".into())
    };
    let place = |id: i64| view.exits.iter().chain(view.nearby.iter()).find(|e| e.0 == id).map(|e| title(&e.1));
    let span = |minutes: i64| {
        let (h, m) = (minutes / 60, minutes % 60);
        let hours = match h {
            0 => String::new(),
            1 => "1 Hour".into(),
            n => format!("{n} Hours"),
        };
        let mins = match m {
            0 => String::new(),
            1 => "1 Minute".into(),
            n => format!("{n} Minutes"),
        };
        [hours, mins].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
    };
    deltas
        .iter()
        .filter_map(|d| {
            Some(match d {
                Delta::Time { minutes, .. } if *minutes > 0 => format!("{} Passed", span(*minutes)),
                Delta::Time { .. } => return None,
                Delta::Clock { hour, minute, .. } => format!("Now {hour:02}:{minute:02}"),
                Delta::Move { who: w, .. } => format!("{} Left", who(w)),
                Delta::Go { to, place: named, .. } => format!("Walked to {}", to.and_then(place).or_else(|| named.as_deref().map(title)).unwrap_or_else(|| "Somewhere Else".into())),
                Delta::Gain { who: w, item: name, item_id, .. } => {
                    let thing = item_id.map(item).unwrap_or_else(|| title(name));
                    if you(w) { format!("Picked Up {thing}") } else { format!("{} Took {thing}", who(w)) }
                }
                Delta::Lose { who: w, item_id, .. } => {
                    if you(w) { format!("Lost {}", item(*item_id)) } else { format!("{} Lost {}", who(w), item(*item_id)) }
                }
                Delta::Give { from, to, item_id, .. } => {
                    if you(from) { format!("Gave {} to {}", item(*item_id), who(to)) } else { format!("{} Gave {} to {}", who(from), item(*item_id), who(to)) }
                }
                Delta::Attitude { who: w, attitude, .. } => format!("{} Now Seems {}", who(w), title(attitude)),
                Delta::Meet { name, hostile: true, .. } => format!("{} Appeared, Hostile", title(name)),
                Delta::Meet { name, .. } => format!("Met {}", title(name)),
                Delta::Learn { subject, id, .. } => match subject.as_str() {
                    "entity" => format!("Learned About {}", view.people.iter().find(|p| p.0 == *id).map(|p| title(&p.1)).unwrap_or_else(|| "Someone".into())),
                    "location" => format!("Learned About {}", place(*id).unwrap_or_else(|| "a Place".into())),
                    _ => format!("Learned About {}", item(*id)),
                },
                Delta::Death { who: w, .. } => format!("{} Died", who(w)),
                Delta::Revive { who: w, .. } => format!("{} Came Back", who(w)),
                Delta::Heal { who: w, .. } => {
                    if you(w) { "Wounds Healed".to_string() } else { format!("{} Healed", who(w)) }
                }
                Delta::Money { from, to, amount, coin, .. } => {
                    let coins = format!("{amount} {}", title(coin));
                    match (from, to) {
                        (_, Some(t)) if you(t) => format!("Received {coins}"),
                        (Some(f), Some(t)) if you(f) => format!("Paid {coins} to {}", who(t)),
                        (Some(f), Some(t)) => format!("{} Paid {} {coins}", who(f), who(t)),
                        _ => format!("{coins} Changed Hands"),
                    }
                }
                Delta::Effect { who: w, name, .. } => format!("{}: {}", who(w), title(name)),
                Delta::Cure { who: w, name, .. } => format!("{} Recovered: {}", who(w), title(name)),
                Delta::Eat { food, drink, .. } => match (food, drink) {
                    (true, true) => "Ate and Drank".into(),
                    (false, true) => "Drank".into(),
                    _ => "Ate".into(),
                },
                Delta::Identify { item_id, item: now, .. } => format!("{} Is Really {}", item(*item_id), title(now)),
                Delta::Sleep { .. } => "Slept".into(),
                Delta::Meter { name, change, .. } => format!("{} {}", title(name), title(change)),
            })
        })
        .collect()
}

/// A place name as a name: "the weigh house" is "The Weigh House".
fn title(name: &str) -> String {
    const MINOR: [&str; 12] = ["a", "an", "the", "and", "or", "for", "to", "of", "in", "on", "at", "by"];
    name.split_whitespace()
        .enumerate()
        .map(|(i, w)| {
            if i > 0 && MINOR.contains(&w.to_lowercase().as_str()) {
                w.to_lowercase()
            } else {
                let mut c = w.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl World {
    /// Spots in the same town the player character could walk to from here: not roads or open
    /// country, and close enough that getting there is a walk, not a trip.
    pub fn hop_spots(&self, here: i64) -> Result<Vec<(i64, String)>> {
        let Some(town) = self.town_of(here)? else { return Ok(Vec::new()) };
        // One search on foot from here, then the town's places it reaches.
        let near = self.hours_within(here, super::map::Method::Walk, HOP_HOURS)?;
        Ok(self
            .places_in_town(town)?
            .into_iter()
            .filter(|(id, _, kind)| *id != here && !NOT_A_HOP.contains(&kind.as_str()) && near.contains_key(id))
            .map(|(id, name, _)| (id, name))
            .collect())
    }

    /// Minutes on foot from here to a spot, when it's a walk (under about 40 minutes).
    fn hop_minutes(&self, here: i64, to: i64) -> Result<Option<i64>> {
        let plan = self.plan_travel(here, to, super::map::Method::Walk)?;
        Ok(plan.filter(|p| p.hours <= HOP_HOURS).map(|p| ((p.hours * 60.0).round() as i64).max(2)))
    }

    /// Checks a passage's "go": where it really took the player character, or why it can't
    /// have. A name the world already has (in other words) is that place.
    pub fn hop_target(&self, here: i64, to: Option<i64>, place: Option<&str>, narration: &str) -> Result<std::result::Result<Hop, String>> {
        let Some(town) = self.town_of(here)? else {
            return Ok(Err("outside a town the player character only moves through travel".into()));
        };
        let spot = |id: i64| -> Result<std::result::Result<Hop, String>> {
            if id == here {
                return Ok(Err("they are already there".into()));
            }
            let kind: Option<String> = self.db.query_row("SELECT kind FROM locations WHERE id = ?1", params![id], |r| r.get(0)).optional().map_err(err)?;
            let Some(kind) = kind else { return Ok(Err(format!("place {id} doesn't exist"))) };
            if self.town_of(id)? != Some(town) {
                return Ok(Err("that isn't in this town; going there is travel".into()));
            }
            if NOT_A_HOP.contains(&kind.as_str()) {
                return Ok(Err("roads and open country are travel, not a walk across town".into()));
            }
            Ok(match self.hop_minutes(here, id)? {
                Some(m) => Ok(Hop::Spot(id, m)),
                None => Err("that's too far for a walk from here".into()),
            })
        };
        if let Some(id) = to {
            // The passage has to name where it took them. Given the weigh house, the model once
            // picked an id from the list that wasn't it.
            let name = self.location_name(id)?;
            let (own, kinds) = super::build::place_words(&name);
            let said = format!(" {} ", normalize(narration));
            let named = if own.is_empty() { kinds.iter().any(|k| said.contains(&format!(" {k}"))) } else { own.iter().any(|w| said.contains(&format!(" {w}"))) };
            if !named {
                return Ok(Err(format!("the passage doesn't name {name}; if it names another place, give that as \"place\"")));
            }
            return spot(id);
        }
        let name = place.map(|p| p.trim().trim_matches(|c: char| !c.is_alphanumeric()).to_string()).unwrap_or_default();
        let plain = super::build::simplify(&name);
        if plain.chars().count() < 3 || plain.split(' ').all(|w| NOT_A_PLACE.contains(&w)) {
            return Ok(Err("name the place they went to, as the passage does".into()));
        }
        if !format!(" {} ", normalize(narration)).contains(&format!(" {} ", normalize(&plain))) {
            return Ok(Err(format!("the passage doesn't name \"{name}\"")));
        }
        if let Some(id) = self.find_location(&name)? {
            return spot(id);
        }
        Ok(Ok(Hop::New(title(&name))))
    }

    /// The spot in town the player's own words walk them to ("I walk to the north stair and up to
    /// the Pilot Brotherhood Hall"): the last one they name after a word of going. Only ever
    /// steers a turn the interpreter already read as going somewhere (a "move" through one exit
    /// when the words name a place further on), so it decides where, never whether.
    pub fn named_destination(&self, here: i64, words: &str) -> Result<Option<String>> {
        const GOING: [&str; 16] =
            ["walk", "go", "head", "return", "make my way", "step", "cross", "climb", "hurry", "run", "stroll", "wander", "march", "slip", "duck", "enter"];
        let Some(going) = GOING.iter().filter_map(|c| super::words::first_at(words, c)).min() else { return Ok(None) };
        let mut best: Option<(usize, String)> = None;
        for (_, name) in self.hop_spots(here)? {
            let n = super::words::normalize(&name);
            let n = n.trim();
            let n = n.strip_prefix("the ").unwrap_or(n);
            if n.len() < 4 || n.split(' ').all(|w| NOT_A_PLACE.contains(&w)) {
                continue;
            }
            if let Some(at) = super::words::last_at(words, n).filter(|at| *at > going) && best.as_ref().is_none_or(|b| at > b.0) {
                best = Some((at, name));
            }
        }
        Ok(best.map(|b| b.1))
    }

    /// A trip to a town whose words also name a spot in it ("back in Tarnwick I pay for a bed at
    /// the Nine Cranes"): the spot, so they arrive where they meant to be instead of at the
    /// edge of town with nobody selling anything (playtest 3). Steers a trip already chosen.
    pub fn spot_in_town_named(&self, destination: &str, words: &str) -> Result<Option<String>> {
        let Some(town) = self.find_location(destination)? else { return Ok(None) };
        if self.location_kind(town)? != "settlement" {
            return Ok(None);
        }
        let mut best: Option<(usize, String)> = None;
        for (_, name, kind) in self.places_in_town(town)? {
            if NOT_A_HOP.contains(&kind.as_str()) {
                continue;
            }
            let n = super::words::normalize(&name);
            let n = n.trim();
            let n = n.strip_prefix("the ").unwrap_or(n);
            if n.len() < 4 || n.split(' ').all(|w| NOT_A_PLACE.contains(&w)) {
                continue;
            }
            if let Some(at) = super::words::last_at(words, n) && best.as_ref().is_none_or(|b| at > b.0) {
                best = Some((at, name));
            }
        }
        Ok(best.map(|b| b.1))
    }

    /// Walks the player character there: the walk's minutes pass, and a spot the world didn't
    /// have is made in town (built when they look around, like any place). Call in a turn.
    pub fn walk_hop(&self, player: i64, here: i64, hop: Hop, take_time: bool) -> Result<i64> {
        let (to, minutes) = match hop {
            Hop::Spot(id, m) => (id, m),
            Hop::New(name) => {
                let town = self.town_of(here)?.ok_or("not in a town")?;
                let id = self.add_location(Some(town), spot_kind(&name), &name, self.danger_of(here)?, "generated")?;
                self.db.execute("UPDATE locations SET built = 0 WHERE id = ?1", params![id]).map_err(err)?;
                let route = self.add_route(here, id, "road", 0.2, 0)?;
                self.learn("route", route, super::fog::KNOWN)?;
                (id, 4)
            }
        };
        if take_time {
            self.advance(minutes)?;
        }
        self.move_entity(player, to)?;
        self.learn("location", to, super::fog::KNOWN)?;
        Ok(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The checkpoint scene from the friend's logs (Dec 2026): Token tells the story as "I",
    /// the player is "you", and person 2, place 2 and item 2 all existed at once.
    fn checkpoint() -> TrackerView {
        TrackerView {
            time: "Day 1, 09:24".into(),
            here: Some((2, "Checkpoint Desk".into())),
            exits: vec![(3, "Main Queue".into()), (4, "Back Office".into())],
            nearby: vec![],
            in_town: true,
            people: vec![(2, "Token".into(), "neutral".into())],
            carrying: vec![(1, "Patrol Uniform".into(), 1), (2, "Visor Helmet".into(), 1), (17, "gutting knife".into(), 1)],
            items_here: vec![(10, "Transit Permit".into())],
            coins: vec!["silver".into()],
            meters: vec![],
        }
    }

    fn deltas(v: Value) -> Vec<Delta> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn tracker_skips_repeat_discoveries_without_hiding_people_or_sensed_items() {
        let w = World::in_memory().unwrap();
        w.learn("entity", 2, "noticed").unwrap();
        w.learn("location", 2, "known").unwrap();
        w.learn("item", 2, "sensed").unwrap();
        let (shown, ids) = checkpoint().shown();
        let schema = ids.schema(&w, &shown, false, "The visor of your helmet fogs over. Somebody squints at the permit.").unwrap();
        let ops = schema["properties"]["changes"]["items"]["anyOf"].as_array().unwrap();
        let learn = |kind: &str| ops.iter().find(|o| o["properties"]["subject"]["const"] == kind);
        assert!(learn("entity").is_none());
        assert_eq!(learn("location").unwrap()["properties"]["id"]["enum"], json!([shown.exits[0].0, shown.exits[1].0]));
        // Only the things the passage names: anything else learned would be dropped (tidy).
        assert_eq!(learn("item").unwrap()["properties"]["id"]["enum"], json!([shown.carrying[1].0, shown.items_here[0].0]));
        let quiet = ids.schema(&w, &shown, false, "The rain grows louder.").unwrap();
        assert!(!quiet.to_string().contains(r#""const":"item""#));
        assert!(ops.iter().any(|o| o["properties"]["op"]["const"] == "attitude"));
    }

    #[test]
    fn the_tracker_sees_each_number_once_and_its_answer_comes_back_in_the_worlds_ids() {
        let view = checkpoint();
        let (shown, ids) = view.shown();
        let mut numbers: Vec<i64> = shown.here.iter().map(|h| h.0).chain(shown.exits.iter().map(|e| e.0)).chain(shown.people.iter().map(|p| p.0)).chain(shown.carrying.iter().map(|c| c.0)).chain(shown.items_here.iter().map(|i| i.0)).collect();
        let all = numbers.len();
        numbers.sort();
        numbers.dedup();
        assert_eq!(numbers.len(), all, "no number names two things: {shown:?}");
        let token = shown.people[0].0;
        let helmet = shown.carrying[1].0;
        let queue = shown.exits[0].0;
        let back = ids.back(deltas(json!([
            { "op": "attitude", "who": token, "attitude": "wary", "quote": "q" },
            { "op": "lose", "who": "player", "item_id": helmet, "quote": "q" },
            { "op": "move", "who": token, "to": queue, "quote": "q" },
            // Called an item, but the number is Token's: the id says what it is.
            { "op": "learn", "subject": "item", "id": token, "quote": "q" },
            { "op": "gain", "who": "player", "item": "x", "item_id": 99, "quote": "q" },
        ])));
        assert!(matches!(&back[0], Delta::Attitude { who: Who::Id(2), .. }));
        assert!(matches!(&back[1], Delta::Lose { item_id: 2, .. }));
        assert!(matches!(&back[2], Delta::Move { who: Who::Id(2), to: 3, .. }));
        assert!(matches!(&back[3], Delta::Learn { subject, id: 2, .. } if subject == "entity"));
        assert!(matches!(&back[4], Delta::Gain { item_id: Some(-1), .. }), "a number it wasn't shown names nothing");
        // And a retry shows it its own numbers again.
        let again = ids.shown_again(&back[..3]);
        assert!(matches!(&again[0], Delta::Attitude { who: Who::Id(w), .. } if *w == token));
        assert!(matches!(&again[1], Delta::Lose { item_id, .. } if *item_id == helmet));
    }

    #[test]
    fn require_consumption_and_a_distinct_arrival() {
        let voice = Voice { perspective: "second".into(), player: "Wren".into(), narrator: None, narrator_name: None };
        for (text, expected) in [
            ("Mira slides one across the table to you", false),
            ("Mira drinks her cider beside you", false),
            ("You lift the cup but do not drink", false),
            ("You lift the cup and drink the cider down", true),
            ("You take a sip of the cider", true),
        ] {
            let d = deltas(json!([{ "op":"eat","quote":text,"food":false,"drink":true }]));
            assert_eq!(own_changes(d,&voice,text).0.len(),usize::from(expected),"{text}");
        }
        for (name,text,expected) in [
            ("broad captain","the broad captain by the fire",false),
            ("switchblade","returns with a small, worn switchblade",false),
            ("Lyle","A stranger named Lyle walks in through the front door",true),
            ("another captain","The second captain steps through the door",true),
        ] {
            let d = deltas(json!([{ "op":"meet","quote":text,"name":name }]));
            assert_eq!(tidy(d,&checkpoint(),text).0.len(),usize::from(expected),"{text}");
        }
    }

    #[test]
    fn tracker_marker_failure_rolls_back_the_whole_batch() {
        let (w, ..) = setup();
        let before = w.now().unwrap();
        w.db.execute_batch("CREATE TRIGGER fail_marker BEFORE INSERT ON meta WHEN NEW.key='tracked:broken'
            BEGIN SELECT RAISE(ABORT,'injected write failure'); END;").unwrap();
        let text = "An hour slips by.";
        let batch = deltas(json!([{ "op":"time","minutes":60,"quote":"An hour slips by" }]));
        assert!(w.apply_tracked(&batch,text,false,Some(("tracked:broken","a"))).is_err());
        assert_eq!(w.now().unwrap(),before);
        assert_eq!(w.meta("tracked:broken").unwrap(),None);
        w.db.execute("INSERT INTO memory_sources(turn,revision,at) VALUES ('ok','1:p:b',?1)", [before]).unwrap();
        assert!(w.apply_tracked(&batch,text,false,Some(("tracked:ok","b"))).unwrap().is_ok());
        assert_eq!(w.told_at("ok").unwrap(), Some(before + 60));
        assert_eq!(w.now().unwrap(),before+60);
        assert_eq!(w.meta("tracked:ok").unwrap().as_deref(),Some("b"));
    }

    #[test]
    fn what_the_one_telling_the_story_does_is_theirs_not_the_players() {
        let voice = Voice { perspective: "second".into(), player: "Zakari Stone".into(), narrator: Some(2), narrator_name: Some("Token".into()) };
        let narration = "My eyes are still on you, pupils wide. Under the table, my free paw reaches into the pocket of my sleeve and returns with a small, worn switchblade, which I flip open against the edge of the table without looking at it. The lamplight catches my eyes and, for one flickering half-second, the fog of manic energy drains out of the room. He slides the tin lantern across the bar to you.";
        let (kept, notes) = own_changes(
            deltas(json!([
                { "op": "gain", "who": "player", "item": "switchblade", "quote": "returns with a small, worn switchblade" },
                { "op": "effect", "who": "player", "name": "still and very silent", "kind": "other", "hours": 0, "quote": "the fog of manic energy drains out of the room" },
                // The quote leaves out the "you" its sentence has.
                { "op": "gain", "who": "player", "item": "tin lantern", "quote": "He slides the tin lantern across the bar" },
                { "op": "eat", "food": true, "drink": false, "quote": "my free paw reaches into the pocket" },
            ])),
            &voice,
            narration,
        );
        assert_eq!(kept.len(), 3, "{notes:?}");
        assert!(matches!(&kept[0], Delta::Gain { who: Who::Id(2), item, .. } if item == "switchblade"), "{kept:?}");
        assert!(matches!(&kept[1], Delta::Effect { who: Who::Id(2), .. }));
        assert!(matches!(&kept[2], Delta::Gain { who: Who::Name(n), .. } if n == "player"));
        // Nobody known telling it: changes not about the player are dropped, not given to them.
        let (kept, _) = own_changes(
            deltas(json!([{ "op": "gain", "who": "player", "item": "switchblade", "quote": "returns with a small, worn switchblade" }])),
            &Voice { narrator: None, ..voice.clone() },
            narration,
        );
        assert!(kept.is_empty());
        // A first person story: "I" is the player character.
        let (kept, _) = own_changes(
            deltas(json!([{ "op": "gain", "who": "player", "item": "switchblade", "quote": "returns with a small, worn switchblade" }])),
            &Voice { perspective: "first".into(), ..voice },
            narration,
        );
        assert!(matches!(&kept[0], Delta::Gain { who: Who::Name(n), .. } if n == "player"));
    }

    #[test]
    fn item_discoveries_need_a_specific_object_even_when_a_person_shares_its_name() {
        let mut view = checkpoint();
        view.carrying.push((18, "Token".into(), 1));
        let narration = "The drink tastes of cinnamon. Token smiles at you. The knife bears an engraved seal.";
        let (kept, notes) = tidy(deltas(json!([
            {"op":"learn","subject":"item","id":17,"quote":"The drink tastes of cinnamon"},
            {"op":"learn","subject":"item","id":18,"quote":"Token smiles at you"},
            {"op":"learn","subject":"item","id":17,"quote":"bears an engraved seal"}
        ])), &view, narration);
        assert_eq!(kept.len(), 1, "{notes:?}");
        assert_eq!(kept[0].quote(), "bears an engraved seal");
    }

    #[test]
    fn a_players_grin_is_not_an_npcs_attitude() {
        let voice = Voice { perspective: "second".into(), player: "Rowan".into(), narrator: None, narrator_name: None };
        let text = "A sudden wide grin splits your face. Seeing your smile, Mira finally trusts you.";
        let (kept, _) = own_changes(deltas(json!([
            {"op":"attitude","who":2,"attitude":"excited","quote":"A sudden wide grin splits your face"},
            {"op":"attitude","who":2,"attitude":"trusting","quote":"Seeing your smile, Mira finally trusts you"}
        ])), &voice, text);
        assert_eq!(kept.iter().map(Delta::label).collect::<Vec<_>>(), ["attitude #2 trusting"]);
    }

    #[test]
    fn a_feeling_told_with_a_pronoun_belongs_to_whoever_the_passage_speaks_of() {
        let mut view = checkpoint();
        view.people.push((11, "Maren".into(), "neutral".into()));
        let feel = |who: i64, quote: &str, story: &str| {
            let (kept, _) = tidy(deltas(json!([{"op":"attitude","who":who,"attitude":"euphoric","quote":quote}])), &view, story);
            kept.len() == 1
        };
        let grin = "A broad, helpless smile lights her face";
        let story = "Maren polishes a glass. Token listens closely to your song. The verse means more than that to her. A broad, helpless smile lights her face, showing small teeth.";
        assert!(feel(2, grin, story));
        assert!(!feel(11, grin, story), "Maren isn't who it's about");
        assert!(!feel(2, grin, "Token and Maren listen. A broad, helpless smile lights her face."));
        assert!(!feel(2, grin, "Token listens. The waitress stops. A broad, helpless smile lights her face. Maren waits."));
        assert!(feel(2, "met with a proud, crooked grin", "Token leans in. Your words are met with a proud, crooked grin."));
        assert!(!feel(2, "a crooked grin", "Token leans in. You feel a crooked grin split your face."));
    }

    #[test]
    fn approach_and_ambiguous_objects_do_not_mutate_the_world() {
        let mut view = checkpoint();
        view.people.push((11, "Maren".into(), "neutral".into()));
        let story = "Token takes a step toward you. Token scoops up a piece of whatever is on the plate. The waiter rings up the tab. A flicker of professional anxiety crosses his face. You pick up Token. Maren steps toward the Back Office. Maren walks to the Back Office.";
        let (kept, notes) = tidy(deltas(json!([
            {"op":"move","who":2,"to":3,"quote":"Token takes a step toward you"},
            {"op":"move","who":11,"to":4,"quote":"The waiter rings up the tab"},
            {"op":"gain","who":2,"item":"piece of food","quote":"Token scoops up a piece of whatever"},
            {"op":"gain","who":"player","item":"Token","quote":"You pick up Token"},
            {"op":"attitude","who":11,"attitude":"appreciation","quote":"professional anxiety crosses his face"},
            {"op":"move","who":2,"to":4,"quote":"Maren walks to the Back Office"},
            {"op":"move","who":11,"to":4,"quote":"Maren steps toward the Back Office"},
            {"op":"move","who":11,"to":4,"quote":"Maren walks to the Back Office"}
        ])), &view, story);
        assert_eq!(kept.iter().map(Delta::label).collect::<Vec<_>>(), ["move #11 to #4"], "{notes:?}");
    }

    #[test]
    fn descriptions_are_not_inventory_and_the_quote_must_identify_the_pickup() {
        let narration = "You lower Mira into a chair, and the blue blanket slides around her. You reach out again, resting a paw on the table. Her claw flicks out. A thin line of scarlet blooms. You pick up the key. You never take the map. He slides you two apples.";
        let (kept, notes) = tidy(deltas(json!([
            {"op":"gain","who":"player","item":"chair","quote":"You lower Mira into a chair"},
            {"op":"gain","who":"player","item":"blue blanket","quote":"the blue blanket slides around her"},
            {"op":"gain","who":"player","item":"paw on the table","quote":"You reach out again"},
            {"op":"gain","who":"player","item":"paw on the table","quote":"resting a paw on the table"},
            {"op":"gain","who":2,"item":"thin line of scarlet","quote":"Her claw flicks out"},
            {"op":"gain","who":"player","item":"map","quote":"You pick up the key"},
            {"op":"gain","who":"player","item":"map","quote":"You never take the map"},
            {"op":"gain","who":"player","item":"key","quote":"You pick up the key"},
            {"op":"gain","who":"player","item":"apple","qty":2,"quote":"He slides you two apples"}
        ])), &checkpoint(), narration);
        assert_eq!(kept.iter().map(Delta::label).collect::<Vec<_>>(), ["gain player key", "gain player apple"], "{notes:?}");
    }

    #[test]
    fn the_same_thing_learned_again_a_person_as_an_item_and_borrowed_names_are_cleared() {
        let view = checkpoint();
        let narration = "My paws stay folded on the table, knife tucked safely underneath. I pick up the knife again. For a full three seconds nobody moves. Token. Then an hour goes by in silence. Token's pupils blow wide and bright.";
        let (kept, notes) = tidy(
            deltas(json!([
                { "op": "learn", "subject": "item", "id": 17, "quote": "My paws stay folded on the table" },
                { "op": "learn", "subject": "item", "id": 17, "quote": "knife tucked safely underneath" },
                { "op": "learn", "subject": "entity", "id": 2, "quote": "Token" },
                { "op": "identify", "item_id": 2, "item": "Token", "quote": "My paws stay folded on the table" },
                { "op": "gain", "who": 2, "item": "gutting knife", "quote": "I pick up the knife again" },
                { "op": "gain", "who": 2, "item": "jeweled scepter", "quote": "I pick up the knife again" },
                { "op": "time", "minutes": 3, "quote": "For a full three seconds" },
                { "op": "time", "minutes": 60, "quote": "Then an hour goes by in silence" },
                { "op": "learn", "subject": "item", "id": 10, "quote": "Token's pupils blow wide and bright" },
            ])),
            &view,
            narration,
        );
        let labels: Vec<String> = kept.iter().map(|d| d.label()).collect();
        assert_eq!(labels, ["learn item #17", "gain #2 knife", "time +60m"], "{notes:?}");
    }

    #[test]
    fn a_persons_description_cannot_rename_a_carried_item() {
        let text = "Mira, held aloft, is lighter than expected. Your visor helmet is really a gold helmet.";
        let (kept, _) = tidy(deltas(json!([
            {"op":"identify","item_id":1,"item":"Field Uniform","quote":"lighter than expected"},
            {"op":"identify","item_id":2,"item":"The quiet traveler","quote":"Mira, held aloft"},
            {"op":"identify","item_id":2,"item":"gold helmet","quote":"Your visor helmet is really a gold helmet"}
        ])), &checkpoint(), text);
        assert!(matches!(kept.as_slice(), [Delta::Identify {item_id:2, item,..}] if item=="gold helmet"));
    }

    #[test]
    fn the_change_notice_names_things_and_keeps_numbers_to_time_and_money() {
        let view = TrackerView {
            time: "Day 1, 09:00".into(),
            here: Some((1, "the quay".into())),
            exits: vec![(2, "the fish market".into())],
            nearby: vec![],
            in_town: true,
            people: vec![(7, "old Pell".into(), "wary".into())],
            carrying: vec![(30, "oilskin bundle".into(), 1)],
            items_here: vec![(31, "coil of rope".into())],
            coins: vec!["silver".into()],
            meters: vec![],
        };
        let d: Vec<Delta> = serde_json::from_value(json!([
            { "op": "time", "minutes": 135, "quote": "q" },
            { "op": "gain", "who": "player", "item": "coil of rope", "item_id": 31, "quote": "q" },
            { "op": "give", "from": "player", "to": 7, "item_id": 30, "quote": "q" },
            { "op": "money", "from": 7, "to": "player", "amount": 4, "coin": "silver", "quote": "q" },
            { "op": "attitude", "who": 7, "attitude": "grateful", "quote": "q" },
            { "op": "go", "to": 2, "quote": "q" },
            { "op": "meet", "name": "dock thugs", "hostile": true, "count": 3, "quote": "q" },
            { "op": "sleep", "quote": "q" }
        ]))
        .unwrap();
        assert_eq!(
            notice_lines(&view, &d),
            [
                "2 Hours 15 Minutes Passed",
                "Picked Up Coil of Rope",
                "Gave Oilskin Bundle to Old Pell",
                "Received 4 Silver",
                "Old Pell Now Seems Grateful",
                "Walked to The Fish Market",
                "Dock Thugs Appeared, Hostile",
                "Slept"
            ]
        );
    }

    #[test]
    fn newcomers_are_named_without_an_article() {
        assert_eq!(label("a mud-caked thief"), "Mud-caked thief");
        assert_eq!(label("the collector"), "Collector");
        assert_eq!(label("The Grey Abbess"), "The Grey Abbess");
        assert_eq!(label("Darya Kiln"), "Darya Kiln");
        assert_eq!(label("An old net mender"), "Old net mender");
    }

    const STORY: &str = "The bell tolls two. Mara presses a brass key into your palm and you step into the cellar. \
        It is 1 in the afternoon now. You drop the torch.";

    fn setup() -> (World, i64, i64, i64, i64) {
        let mut w = World::in_memory().unwrap();
        let hall = w.add_location(None, "room", "Hall", 0, "generated").unwrap();
        let cellar = w.add_location(None, "room", "Cellar", 0, "generated").unwrap();
        let far = w.add_location(None, "settlement", "Brightwater", 0, "generated").unwrap();
        let r = w.add_route(hall, cellar, "door", 0.01, 0).unwrap();
        w.learn("route", r, "known").unwrap();
        let p = w.add_entity("player", "Rook", Some(hall), 1).unwrap();
        let mara = w.add_entity("npc", "Mara", Some(hall), 2).unwrap();
        w.set_now(14 * 60).unwrap();
        w.set_turn("n1", "v1").unwrap();
        (w, p, mara, cellar, far)
    }

    #[test]
    fn the_tracker_pays_only_what_the_words_say_and_never_on_top_of_the_engine() {
        let (mut w, _, mara, ..) = setup();
        let till = w.purse(mara).unwrap();
        w.transfer(super::super::economy::WORLD_ACCOUNT, till, 500, "till").unwrap();
        let mine = w.purse(w.player().unwrap().unwrap()).unwrap();
        let story = "Mara counts out the coins one by one into your hand. Then she presses three coppers into your palm.";
        let pay = |coin: &str, quote: &str| parse(&format!(r#"{{"changes":[{{"op":"money","from":{mara},"to":"player","amount":3,"coin":"{coin}","quote":"{quote}"}}]}}"#)).unwrap();
        // Coins counted out with no sum named are no payment the world can record.
        let bad = w.apply_deltas(&pay("copper", "Mara counts out the coins one by one"), story).unwrap().unwrap_err();
        assert!(bad[0].reason.contains("how much"), "{bad:?}");
        // "Three coppers" read as three silver (the 300 for three coppers).
        assert!(w.apply_deltas(&pay("silver", "she presses three coppers into your palm"), story).unwrap().is_err());
        assert_eq!(w.balance(mine).unwrap(), 0);
        // The sum as written is paid.
        assert_eq!(w.apply_deltas(&pay("copper", "she presses three coppers into your palm"), story).unwrap().unwrap(), 1);
        assert_eq!(w.balance(mine).unwrap(), 3);
        // A turn whose wage the engine already paid gets nothing more from the narration.
        w.set_turn("p2", "").unwrap();
        w.set_meta("resolved_turn", "p2").unwrap();
        w.transfer(super::super::economy::WORLD_ACCOUNT, mine, 10, "day wages").unwrap();
        w.set_turn("n2", "v1").unwrap();
        let bad = w.apply_deltas(&pay("copper", "she presses three coppers into your palm"), story).unwrap().unwrap_err();
        assert!(bad[0].reason.contains("already settled"), "{bad:?}");
        assert_eq!(w.balance(mine).unwrap(), 13, "the wage, and nothing on top");
    }

    #[test]
    fn time_never_runs_backwards() {
        let (w, ..) = setup();
        let d = parse(r#"{"changes":[{"op":"clock","hour":13,"minute":0,"quote":"It is 1 in the afternoon now"}]}"#).unwrap();
        let bad = w.apply_deltas(&d, STORY).unwrap().unwrap_err();
        assert!(bad[0].reason.contains("can't go back"));
        assert_eq!(w.now().unwrap(), 14 * 60, "nothing applied");
        let d = parse(r#"{"changes":[{"op":"time","minutes":20,"quote":"The bell tolls two"}]}"#).unwrap();
        assert_eq!(w.apply_deltas(&d, STORY).unwrap().unwrap(), 1);
        assert_eq!(w.now().unwrap(), 14 * 60 + 20);
    }

    #[test]
    fn a_clock_naming_the_hour_it_is_never_skips_a_day() {
        let (w, ..) = setup();
        w.set_now(8 * 60).unwrap();
        // A minute passes, then the passage names the hour it began at: still the same morning.
        let story = "The cold bites at exposed skin. The grey morning light reflects harshly off the snow.";
        let d = parse(r#"{"changes":[{"op":"time","minutes":1,"quote":"The cold bites at exposed skin"},{"op":"clock","hour":8,"minute":0,"quote":"The grey morning light reflects harshly"}]}"#).unwrap();
        assert_eq!(w.apply_deltas(&d, story).unwrap().unwrap(), 2);
        assert_eq!(w.now().unwrap(), 8 * 60 + 1, "a minute, not a day and a minute");
        // Late at night, an hour after midnight is still tomorrow.
        w.set_now(23 * 60).unwrap();
        let late = "The bell tolls one in the morning and the lamps gutter out.";
        let d = parse(r#"{"changes":[{"op":"clock","hour":1,"minute":0,"quote":"The bell tolls one in the morning"}]}"#).unwrap();
        assert_eq!(w.apply_deltas(&d, late).unwrap().unwrap(), 1);
        assert_eq!(w.now().unwrap(), DAY + 60);
    }

    #[test]
    fn coins_are_money_not_items() {
        assert!(is_money("copper coin"));
        assert!(is_money("a pouch of silver"));
        assert!(!is_money("silver dagger"));
        assert!(!is_money("gold ring"));
    }

    #[test]
    fn quotes_must_be_real() {
        let (w, ..) = setup();
        let d = parse(r#"{"changes":[{"op":"time","minutes":20,"quote":"a dragon appears"}]}"#).unwrap();
        assert!(w.apply_deltas(&d, STORY).unwrap().is_err());
    }

    #[test]
    fn only_what_you_have_and_only_next_door() {
        let (w, p, mara, cellar, _) = setup();
        // Can't drop a torch you don't have.
        w.db.execute("INSERT INTO items (id, name, owner_id) VALUES (500, 'Brass Key', ?1)", params![mara]).unwrap();
        let d = parse(r#"{"changes":[{"op":"lose","who":"player","item_id":500,"quote":"You drop the torch"}]}"#).unwrap();
        assert!(w.apply_deltas(&d, STORY).unwrap().is_err());
        // The prose never moves the player: their own actions do.
        let d = parse(&format!(r#"{{"changes":[{{"op":"move","who":"player","to":{cellar},"quote":"you step into the cellar"}}]}}"#)).unwrap();
        assert!(w.apply_deltas(&d, STORY).unwrap().is_err());
        // A real batch: Mara hands over the key and goes down into the cellar.
        let d = parse(&format!(
            r#"{{"changes":[{{"op":"give","from":{mara},"to":"player","item_id":500,"quote":"Mara presses a brass key into your palm"}},{{"op":"move","who":{mara},"to":{cellar},"quote":"you step into the cellar"}}]}}"#
        ))
        .unwrap();
        assert_eq!(w.apply_deltas(&d, STORY).unwrap().unwrap(), 2);
        assert_eq!(w.entity_location(mara).unwrap(), Some(cellar));
        assert_ne!(w.entity_location(p).unwrap(), Some(cellar));
        let owner: i64 = w.db.query_row("SELECT owner_id FROM items WHERE id = 500", [], |r| r.get(0)).unwrap();
        assert_eq!(owner, p);
    }

    #[test]
    fn one_bad_change_blocks_the_whole_batch() {
        let (w, _, mara, cellar, _) = setup();
        let d = parse(&format!(
            r#"{{"changes":[{{"op":"attitude","who":{mara},"attitude":"warm","quote":"Mara presses a brass key"}},{{"op":"money","amount":500,"quote":"brass key"}},{{"op":"move","who":{mara},"to":{cellar},"quote":"step into the cellar"}}]}}"#
        ))
        .unwrap();
        let bad = w.apply_deltas(&d, STORY).unwrap().unwrap_err();
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].index, 1);
        let n: i64 = w.db.query_row("SELECT COUNT(*) FROM npc_minds", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "the good changes weren't applied either");
    }

    #[test]
    fn rewards_are_paid_from_what_the_payer_really_has() {
        let (w, p, mara, ..) = setup();
        let story = "Mara counts five silver into your hand. \"For the trouble,\" she says.";
        let pay = parse(&format!(r#"{{"changes":[{{"op":"money","from":{mara},"to":"player","amount":5,"coin":"silver","quote":"Mara counts five silver into your hand"}}]}}"#)).unwrap();
        assert!(w.apply_deltas(&pay, story).unwrap().is_err(), "Mara has nothing to pay with");
        w.transfer(crate::world::economy::WORLD_ACCOUNT, w.purse(mara).unwrap(), 800, "test").unwrap();
        let before = w.balance(w.purse(p).unwrap()).unwrap();
        assert_eq!(w.apply_deltas(&pay, story).unwrap().unwrap(), 1);
        assert_eq!(w.balance(w.purse(p).unwrap()).unwrap() - before, 500);
        assert_eq!(w.balance(w.purse(mara).unwrap()).unwrap(), 300);
        // What the player pays is their own action's to move, never the prose's.
        let back = parse(&format!(r#"{{"changes":[{{"op":"money","from":"player","to":{mara},"amount":1,"coin":"silver","quote":"Mara counts five silver into your hand"}}]}}"#)).unwrap();
        assert!(w.apply_deltas(&back, story).unwrap().is_err());
        let odd = parse(&format!(r#"{{"changes":[{{"op":"money","from":{mara},"to":"player","amount":1,"coin":"doubloon","quote":"Mara counts five silver into your hand"}}]}}"#)).unwrap();
        assert!(w.apply_deltas(&odd, story).unwrap().is_err(), "not this world's coin");
    }

    #[test]
    fn no_dying_from_prose_alone_and_no_free_resurrections() {
        let (w, p, ..) = setup();
        let story = "The blade finds your heart and you die on the cold stone.";
        let d = parse(r#"{"changes":[{"op":"death","who":"player","quote":"you die on the cold stone"}]}"#).unwrap();
        assert!(w.apply_deltas(&d, story).unwrap().is_err(), "healthy and no lethal ruling");
        w.db.execute("UPDATE entities SET health = 10 WHERE id = ?1", params![p]).unwrap();
        assert!(w.apply_deltas(&d, story).unwrap().is_ok());
        assert!(w.fate().unwrap().dead);
        let back = "You gasp and rise again.";
        let d = parse(r#"{"changes":[{"op":"revive","who":"player","cause_item":999,"quote":"You gasp and rise again"}]}"#).unwrap();
        assert!(w.apply_deltas(&d, back).unwrap().is_err());
        // A magic item the player carries does bring them back, and is spent doing it.
        let feather: i64 = w
            .db
            .query_row(
                "INSERT INTO items (name, category, owner_id, quantity) VALUES ('Phoenix feather', 'magic', ?1, 1) RETURNING id",
                params![p],
                |r| r.get(0),
            )
            .unwrap();
        let d = parse(&format!(
            r#"{{"changes":[{{"op":"revive","who":"player","cause_item":{feather},"quote":"You gasp and rise again"}}]}}"#
        ))
        .unwrap();
        assert_eq!(w.apply_deltas(&d, back).unwrap().unwrap(), 1);
        assert!(!w.fate().unwrap().dead);
        let gone: i64 = w.db.query_row("SELECT COUNT(*) FROM items WHERE id = ?1", params![feather], |r| r.get(0)).unwrap();
        assert_eq!(gone, 0);
    }

    #[test]
    fn the_players_word_lifts_the_referees_limits_but_not_the_worlds() {
        let (w, p, mara, ..) = setup();
        let story = "The blade finds your heart and you die on the cold stone. Mara weeps.";
        let die = parse(r#"{"changes":[{"op":"death","who":"player","quote":"you die on the cold stone"}]}"#).unwrap();
        assert!(w.apply_deltas(&die, story).unwrap().is_err(), "healthy and no lethal ruling");
        assert_eq!(w.apply_deltas_as(&die, story, true).unwrap().unwrap(), 1, "the player said so");
        assert!(w.fate().unwrap().dead);
        // Brought back by the player's word, with whatever the passage credits; only magic is spent.
        let bread: i64 = w
            .db
            .query_row("INSERT INTO items (name, category, owner_id, quantity) VALUES ('Bread', 'food', ?1, 1) RETURNING id", params![mara], |r| r.get(0))
            .unwrap();
        let back = "You gasp and rise again.";
        let up = parse(&format!(r#"{{"changes":[{{"op":"revive","who":"player","cause_item":{bread},"quote":"You gasp and rise again"}}]}}"#)).unwrap();
        assert!(w.apply_deltas(&up, back).unwrap().is_err(), "bread brings nobody back");
        assert_eq!(w.apply_deltas_as(&up, back, true).unwrap().unwrap(), 1);
        assert!(!w.fate().unwrap().dead);
        let kept: i64 = w.db.query_row("SELECT COUNT(*) FROM items WHERE id = ?1", params![bread], |r| r.get(0)).unwrap();
        assert_eq!(kept, 1, "the bread isn't used up");
        // Back from the dead with nothing credited at all, and healed whole.
        w.db.execute("UPDATE entities SET alive = 0, health = 0 WHERE id = ?1", params![p]).unwrap();
        let up = parse(r#"{"changes":[{"op":"revive","who":"player","quote":"You gasp and rise again"}]}"#).unwrap();
        assert!(w.apply_deltas(&up, back).unwrap().is_err());
        assert_eq!(w.apply_deltas_as(&up, back, true).unwrap().unwrap(), 1);
        let whole = parse(r#"{"changes":[{"op":"heal","who":"player","quote":"You gasp and rise again"}]}"#).unwrap();
        assert!(w.apply_deltas(&whole, back).unwrap().is_err(), "healing is rest's and treatment's");
        assert_eq!(w.apply_deltas_as(&whole, back, true).unwrap().unwrap(), 1);
        let health: i64 = w.db.query_row("SELECT health FROM entities WHERE id = ?1", params![p], |r| r.get(0)).unwrap();
        assert_eq!(health, 100);
        // The player can pay in their own passage, but only what they have, and the quote must be there.
        let story = "You press two silver into Mara's hand.";
        let pay = parse(&format!(r#"{{"changes":[{{"op":"money","from":"player","to":{mara},"amount":2,"coin":"silver","quote":"You press two silver into Mara's hand"}}]}}"#)).unwrap();
        assert!(w.apply_deltas(&pay, story).unwrap().is_err());
        let bad = w.apply_deltas_as(&pay, story, true).unwrap().unwrap_err();
        assert!(bad[0].reason.contains("only has"), "{bad:?}");
        w.transfer(crate::world::economy::WORLD_ACCOUNT, w.purse(p).unwrap(), 300, "test").unwrap();
        assert_eq!(w.apply_deltas_as(&pay, story, true).unwrap().unwrap(), 1);
        assert_eq!(w.balance(w.purse(mara).unwrap()).unwrap(), 200);
        let made_up = parse(r#"{"changes":[{"op":"time","minutes":20,"quote":"a dragon appears"}]}"#).unwrap();
        assert!(w.apply_deltas_as(&made_up, story, true).unwrap().is_err(), "the quote still has to be real");
    }

    #[test]
    fn sleep_in_the_story_is_a_nights_sleep_and_scenes_take_time() {
        let (w, _, mara, ..) = setup();
        // A scene of talk after a turn the engine moved no clock on: a few minutes pass.
        w.set_meta("turn_began", &w.now().unwrap().to_string()).unwrap();
        let talk = "Mara laughs and pours another cup, and you talk of nothing much while the rain comes down.";
        w.apply_deltas(&[], talk).unwrap().unwrap();
        assert!(w.now().unwrap() > 14 * 60, "a scene isn't free");
        let after_talk = w.now().unwrap();
        // Falling asleep in the story: to morning.
        let night = "You climb to the loft and sleep until morning.";
        let d = parse(r#"{"changes":[{"op":"sleep","quote":"sleep until morning"}]}"#).unwrap();
        w.apply_deltas(&d, night).unwrap().unwrap();
        assert_eq!(w.now().unwrap(), clock::DAY + 7 * clock::HOUR, "from {after_talk}");
        // Not twice in a turn, and not on top of a rest the engine already ran.
        assert!(w.apply_deltas(&d, night).unwrap().is_err());
        // A fight the player is in: a bystander doesn't die from the prose.
        w.set_meta("rested", "0").unwrap();
        w.set_meta("fought", "1").unwrap();
        let kill = "You drive the blade home and Mara slumps forward.";
        let d = parse(&format!(r#"{{"changes":[{{"op":"death","who":{mara},"quote":"Mara slumps forward"}}]}}"#)).unwrap();
        assert!(w.apply_deltas(&d, kill).unwrap().is_err());
        w.db.execute("UPDATE entities SET health = 12 WHERE id = ?1", params![mara]).unwrap();
        assert!(w.apply_deltas(&d, kill).unwrap().is_ok(), "brought low by the referee, the prose may finish it");
    }

    #[test]
    fn a_band_the_tracker_brings_in_hostile_is_aware() {
        let (w, ..) = setup();
        let text = "The door bangs open and three of Kiln's men burst in, blades out. A tinker shuffles in after them.";
        let d = parse(r#"{"changes":[{"op":"meet","name":"Kiln's men","hostile":true,"count":3,"quote":"three of Kiln's men burst in, blades out"},{"op":"meet","name":"a tinker","quote":"A tinker shuffles in"}]}"#).unwrap();
        w.apply_deltas(&d, text).unwrap().unwrap();
        let aware = |name: &str| -> (bool, bool) { w.db.query_row("SELECT hostile, aware FROM entities WHERE name = ?1", params![name], |r| Ok((r.get(0)?, r.get(1)?))).unwrap() };
        assert_eq!(aware("Kiln's men"), (true, true), "they came for a fight");
        assert_eq!(aware("Tinker"), (false, false));
        let marks = || -> i64 { w.db.query_row("SELECT COUNT(*) FROM checkpoints", [], |r| r.get(0)).unwrap() };
        assert_eq!(marks(), 1, "a fight that found the player is a moment to come back to");
        // Now they count as the enemies they are: the prose can't add more while they have the
        // player cornered, and the fight stays one moment.
        let more = "Two more cutthroats push in behind them.";
        let d = parse(r#"{"changes":[{"op":"meet","name":"cutthroats","hostile":true,"count":2,"quote":"Two more cutthroats push in"}]}"#).unwrap();
        assert!(w.apply_deltas(&d, more).unwrap().is_err());
        assert_eq!(marks(), 1);
    }

    #[test]
    fn a_thing_found_can_turn_out_to_be_what_the_story_says() {
        let (w, p, ..) = setup();
        w.db.execute("INSERT INTO items (id, name, owner_id) VALUES (94, 'oilskin-wrapped parchment', ?1)", params![p]).unwrap();
        let text = "You unroll the parchment by the lamp. It is the Pale Queen's true manifest, every cask of it.";
        let d = parse(r#"{"changes":[{"op":"identify","item_id":94,"item":"Pale Queen's true manifest","quote":"It is the Pale Queen's true manifest"}]}"#).unwrap();
        w.apply_deltas(&d, text).unwrap().unwrap();
        let (name, detail): (String, String) = w.db.query_row("SELECT name, detail FROM items WHERE id = 94", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(name, "Pale Queen's true manifest");
        assert_eq!(detail, "First found as oilskin-wrapped parchment.");
        let theirs = parse(r#"{"changes":[{"op":"identify","item_id":95,"item":"a crown","quote":"It is the Pale Queen's true manifest"}]}"#).unwrap();
        assert!(w.apply_deltas(&theirs, text).unwrap().is_err(), "only what they carry");
    }

    #[test]
    fn deltas_are_undone_with_their_turn() {
        let (mut w, _, mara, ..) = setup();
        let d = parse(&format!(r#"{{"changes":[{{"op":"attitude","who":{mara},"attitude":"warm","quote":"Mara presses"}}]}}"#)).unwrap();
        w.apply_deltas(&d, STORY).unwrap().unwrap();
        w.set_turn("", "").unwrap();
        w.sync(&[], None).unwrap();
        let n: i64 = w.db.query_row("SELECT COUNT(*) FROM npc_minds", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn the_tracker_sees_only_what_it_needs() {
        let (w, ..) = setup();
        let v = w.tracker_view().unwrap();
        assert_eq!(v.here.as_ref().unwrap().1, "Hall");
        assert_eq!(v.exits.len(), 1);
        assert_eq!(v.people.len(), 0, "Mara hasn't been noticed yet");
        assert!(!schema_for(&v, false)["properties"]["changes"]["items"]["anyOf"].as_array().unwrap().is_empty());
    }

    #[test]
    fn the_schema_only_allows_ids_the_tracker_was_shown() {
        let view = TrackerView {
            time: "Day 1, 08:00".into(),
            here: Some((3, "Hall".into())),
            exits: vec![(4, "Cellar".into())],
            nearby: vec![],
            in_town: true,
            people: vec![(11, "Mara".into(), "wary".into())],
            carrying: vec![(40, "knife".into(), 1)],
            items_here: vec![],
            coins: vec!["silver".into()],
            meters: vec![],
        };
        let s = schema_for(&view, false);
        let ops = s["properties"]["changes"]["items"]["anyOf"].as_array().unwrap();
        let find = |name: &str| ops.iter().find(|o| o["properties"]["op"]["const"] == name).cloned();
        assert!(find("heal").is_none(), "healing is rest's and treatment's");
        // A passage the player decided: they can pay, anyone can come back, wounds can heal.
        let d = schema_for(&view, true);
        let dops = d["properties"]["changes"]["items"]["anyOf"].as_array().unwrap();
        let dfind = |name: &str| dops.iter().find(|o| o["properties"]["op"]["const"] == name).cloned();
        assert_eq!(dfind("money").unwrap()["properties"]["from"]["anyOf"][0], json!({ "const": "player" }));
        assert_eq!(dfind("revive").unwrap()["required"], json!(["op", "quote", "who"]));
        assert!(dfind("heal").is_some());
        assert_eq!(find("move").unwrap()["properties"]["to"]["enum"], json!([4]));
        assert_eq!(find("move").unwrap()["properties"]["who"]["enum"], json!([11]), "only other people move by the prose");
        assert_eq!(find("lose").unwrap()["properties"]["item_id"]["enum"], json!([40]));
        assert_eq!(find("attitude").unwrap()["properties"]["who"]["enum"], json!([11]));
        // Each kind of thing is learned by its own ids: a person can't be learned as a place.
        let learn: Vec<(Value, Value)> = ops.iter().filter(|o| o["properties"]["op"]["const"] == "learn").map(|o| (o["properties"]["subject"]["const"].clone(), o["properties"]["id"]["enum"].clone())).collect();
        assert_eq!(learn, vec![(json!("location"), json!([3, 4])), (json!("entity"), json!([11])), (json!("item"), json!([40]))]);
        // Only the player character's own things are in view, so only they lose or hand one over,
        // and money never comes from them.
        assert_eq!(find("lose").unwrap()["properties"]["who"], json!({ "const": "player" }));
        assert_eq!(find("give").unwrap()["properties"]["from"], json!({ "const": "player" }));
        assert_eq!(find("money").unwrap()["properties"]["from"]["enum"], json!([11]));
        assert!(find("gain").unwrap()["properties"].get("item_id").is_none(), "nothing lies here to pick up");
        // Nothing carried and nobody here: those kinds of change aren't offered at all.
        let empty = TrackerView { carrying: vec![], people: vec![], exits: vec![], ..view };
        let s = schema_for(&empty, false);
        let ops = s["properties"]["changes"]["items"]["anyOf"].as_array().unwrap();
        for gone in ["move", "lose", "give", "attitude", "revive"] {
            assert!(!ops.iter().any(|o| o["properties"]["op"]["const"] == gone), "{gone} offered with nothing to point at");
        }
        assert_eq!(ops.iter().find(|o| o["properties"]["op"]["const"] == "death").unwrap()["properties"]["who"], json!({ "const": "player" }));
    }

    /// A small town: inn, quay, the north stair and the hall up it; a road out of town.
    fn town() -> (World, i64, i64, i64, i64, i64, i64) {
        let w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Tarnwick", 2, "authored").unwrap();
        let inn = w.add_location(Some(town), "building", "The Nine Cranes", 2, "authored").unwrap();
        let quay = w.add_location(Some(town), "dock", "Stone Quay", 2, "authored").unwrap();
        let stair = w.add_location(Some(town), "street", "The North Stair", 2, "authored").unwrap();
        let hall = w.add_location(Some(town), "building", "Pilot Brotherhood Hall", 2, "authored").unwrap();
        let road = w.add_location(Some(town), "road", "The Tow Road", 2, "authored").unwrap();
        for (a, b, t, km) in [(inn, quay, "door", 0.01), (quay, stair, "door", 0.01), (stair, hall, "door", 0.01), (quay, road, "road", 0.2)] {
            let r = w.add_route(a, b, t, km, 0).unwrap();
            w.learn("route", r, "known").unwrap();
        }
        let p = w.add_entity("player", "Sefa", Some(inn), 2).unwrap();
        (w, town, inn, quay, hall, road, p)
    }

    #[test]
    fn the_words_say_how_far_a_walk_goes() {
        let (w, _, inn, _, _, _, _) = town();
        let d = w.named_destination(inn, "I walk to the north stair and up to the Pilot Brotherhood Hall to see Bruna.").unwrap();
        assert_eq!(d.as_deref(), Some("Pilot Brotherhood Hall"), "the last place named after a word of going");
        assert_eq!(w.named_destination(inn, "I ask Harlen about the Pilot Brotherhood Hall.").unwrap(), None, "talking about a place isn't going there");
        assert_eq!(w.named_destination(inn, "I head out to the Tow Road.").unwrap(), None, "a road is travel, not a walk across town");
    }

    #[test]
    fn a_trip_to_town_goes_to_the_spot_the_words_name() {
        let (w, ..) = town();
        assert_eq!(w.spot_in_town_named("Tarnwick", "Back in Tarnwick I pay for a bed at the Nine Cranes and sleep.").unwrap().as_deref(), Some("The Nine Cranes"));
        assert_eq!(w.spot_in_town_named("Tarnwick", "I head home to Tarnwick.").unwrap(), None);
        assert_eq!(w.spot_in_town_named("Stone Quay", "the Nine Cranes").unwrap(), None, "only for a trip to a town");
    }

    #[test]
    fn the_world_follows_the_story_for_short_hops() {
        let (mut w, town, inn, _, hall, road, p) = town();
        w.set_turn("r1", "").unwrap();
        let narration = "You climb the stair and step into the Pilot Brotherhood Hall, where the lamps burn low.";
        let go = |to: Option<i64>, place: Option<&str>, quote: &str| Delta::Go { to, place: place.map(String::from), quote: quote.into() };
        // A road is never a walk the prose can take.
        let r = w.apply_deltas(&[go(Some(road), None, "You climb the stair")], narration).unwrap();
        assert!(r.is_err());
        assert_eq!(w.entity_location(p).unwrap(), Some(inn));
        // The hall, two doors on: they're there, and a few minutes passed.
        let before = w.now().unwrap();
        w.apply_deltas(&[go(Some(hall), None, "step into the Pilot Brotherhood Hall")], narration).unwrap().unwrap();
        assert_eq!(w.entity_location(p).unwrap(), Some(hall));
        assert!(w.now().unwrap() > before);
        // A spot the world didn't have, named by the passage: made in town, unbuilt, and they're there.
        let text = "You make your way to the weigh house, a squat grey building with barred windows.";
        let r = w.apply_deltas(&[go(None, Some("the weigh house"), "You make your way to the weigh house")], text).unwrap();
        assert!(r.is_ok(), "{r:?}");
        let at = w.entity_location(p).unwrap().unwrap();
        assert_eq!(w.location_name(at).unwrap(), "The Weigh House");
        assert_eq!(w.town_of(at).unwrap(), Some(town));
        assert!(!w.is_built(at).unwrap());
        // An id the passage never names is refused, whatever the list offered.
        let r = w.apply_deltas(&[go(Some(hall), None, "You make your way to the weigh house")], text).unwrap();
        assert!(r.is_err());
        // A name the passage doesn't have is refused.
        let r = w.apply_deltas(&[go(None, Some("the counting house"), "You make your way to the weigh house")], text).unwrap();
        assert!(r.is_err());
        // Cornered: no walking away in the prose.
        let thug = w.add_entity("npc", "Gaffman", Some(at), 2).unwrap();
        w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![thug]).unwrap();
        let r = w.apply_deltas(&[go(Some(hall), None, "You make your way to the weigh house")], text).unwrap();
        assert!(r.is_err());
        assert_eq!(w.entity_location(p).unwrap(), Some(at));
    }

    #[test]
    fn a_role_is_never_a_name_however_it_is_written() {
        for role in ["Dock Hand", "Dockhand", "Bar Keep", "Fisherman", "Weary Guard", "Salt-stained Captain"] {
            assert!(!personal_name(role), "{role}");
        }
        for name in ["Brenn Osk", "Etta Grell", "Captain Hale", "Joss", "Anne-Marie Dubois"] {
            assert!(personal_name(name), "{name}");
        }
    }

    #[test]
    fn a_thing_put_down_lies_there_and_a_thing_used_up_is_gone() {
        let (mut w, p, _, _, _) = setup();
        w.set_meta("resolved_turn", "p0").unwrap();
        let hall = w.entity_location(p).unwrap().unwrap();
        for (id, name, qty) in [(80, "lantern", 1), (81, "arrow", 9), (82, "letter", 1)] {
            w.db.execute("INSERT INTO items (id, name, owner_id, quantity) VALUES (?1, ?2, ?3, ?4)", params![id, name, p, qty]).unwrap();
        }
        let story = "You set the lantern on the table. Two arrows clatter to the floor. You drop the letter into the fire.";
        let d = parse(
            r#"{"changes":[{"op":"lose","who":"player","item_id":80,"qty":1,"quote":"set the lantern on the table"},
            {"op":"lose","who":"player","item_id":81,"qty":2,"quote":"Two arrows clatter to the floor"},
            {"op":"lose","who":"player","item_id":82,"qty":1,"quote":"drop the letter into the fire"}]}"#,
        )
        .unwrap();
        w.apply_deltas(&d, story).unwrap().unwrap();
        let there = |name: &str| w.db.query_row("SELECT COALESCE(SUM(quantity), 0) FROM items WHERE name = ?1 AND location_id = ?2", params![name, hall], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((there("lantern"), there("arrow"), there("letter")), (1, 2, 0));
        assert_eq!(w.owns(p, 81).unwrap(), Some(7));
        assert!(w.tracker_view().unwrap().items_here.iter().any(|i| i.1 == "lantern"), "still in plain sight");
        assert_eq!(w.db.query_row("SELECT COUNT(*) FROM items WHERE name = 'letter'", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        // Handing over some of a stack, by the passage's own number.
        w.set_turn("n2", "v1").unwrap();
        let mara = w.person_named("Mara").unwrap().unwrap();
        let d = parse(&format!(r#"{{"changes":[{{"op":"give","from":"player","to":{mara},"item_id":81,"quote":"hand Mara three arrows"}}]}}"#)).unwrap();
        w.apply_deltas(&d, "You hand Mara three arrows.").unwrap().unwrap();
        assert_eq!(w.owns(p, 81).unwrap(), Some(4));
    }
}
