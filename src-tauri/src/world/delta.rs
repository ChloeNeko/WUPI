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
    /// Someone got an item. `item_id` when it was lying here already, otherwise a new item.
    Gain { who: Who, item: String, #[serde(default)] item_id: Option<i64>, #[serde(default = "one")] qty: i64, quote: String },
    /// Someone lost, used up or dropped an item they have.
    Lose { who: Who, item_id: i64, #[serde(default = "one")] qty: i64, quote: String },
    /// An item changed hands.
    Give { from: Who, to: Who, item_id: i64, quote: String },
    /// How an NPC feels about the player now, in a word or two.
    Attitude { who: Who, attitude: String, quote: String },
    /// Someone new shows up here.
    Meet { name: String, #[serde(default)] hostile: bool, quote: String },
    /// The player now knows about something that already exists in the world.
    Learn { subject: String, id: i64, quote: String },
    /// Someone died.
    Death { who: Who, quote: String },
    /// Someone came back from death, through an item that can do that.
    Revive { who: Who, cause_item: i64, quote: String },
    /// Money changed hands. Always refused: money moves through Rust's ledger only.
    Money { #[serde(default)] amount: i64, quote: String },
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
            Delta::Gain { who: w, item, .. } => format!("gain {} {item}", who(w)),
            Delta::Lose { who: w, item_id, .. } => format!("lose {} #{item_id}", who(w)),
            Delta::Give { from, to, item_id, .. } => format!("give #{item_id} {} to {}", who(from), who(to)),
            Delta::Attitude { who: w, attitude, .. } => format!("attitude {} {attitude}", who(w)),
            Delta::Meet { name, .. } => format!("meet {name}"),
            Delta::Learn { subject, id, .. } => format!("learn {subject} #{id}"),
            Delta::Death { who: w, .. } => format!("death {}", who(w)),
            Delta::Revive { who: w, .. } => format!("revive {}", who(w)),
            Delta::Money { .. } => "money".into(),
        }
    }

    fn quote(&self) -> &str {
        match self {
            Delta::Time { quote, .. }
            | Delta::Clock { quote, .. }
            | Delta::Move { quote, .. }
            | Delta::Gain { quote, .. }
            | Delta::Lose { quote, .. }
            | Delta::Give { quote, .. }
            | Delta::Attitude { quote, .. }
            | Delta::Meet { quote, .. }
            | Delta::Learn { quote, .. }
            | Delta::Death { quote, .. }
            | Delta::Revive { quote, .. }
            | Delta::Money { quote, .. } => quote,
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
/// at (no exits, nothing carried) are left out entirely.
pub fn schema_for(view: &TrackerView) -> Value {
    let ids = |v: Vec<i64>| -> Option<Value> { if v.is_empty() { None } else { Some(json!({ "enum": v })) } };
    let people = ids(view.people.iter().map(|p| p.0).collect());
    let exits = ids(view.exits.iter().map(|e| e.0).collect());
    let carried = ids(view.carrying.iter().map(|c| c.0).collect());
    let here_items = ids(view.items_here.iter().map(|i| i.0).collect());
    let mut all: Vec<i64> = view.here.iter().map(|h| h.0).collect();
    all.extend(view.exits.iter().map(|e| e.0));
    all.extend(view.people.iter().map(|p| p.0));
    all.extend(view.carrying.iter().map(|c| c.0));
    all.extend(view.items_here.iter().map(|i| i.0));
    all.sort_unstable();
    all.dedup();
    let anything = ids(all);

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
    // Other people's comings and goings. The player only moves through their own actions.
    if let (Some(to), Some(p)) = (&exits, &people) {
        ops.push(op("move", json!({ "who": p, "to": to }), &["who", "to"]));
    }
    let mut gain = json!({ "who": who, "item": { "type": "string", "minLength": 1, "maxLength": 60 }, "qty": { "type": "integer", "minimum": 1 } });
    if let Some(items) = &here_items {
        gain["item_id"] = items.clone();
    }
    ops.push(op("gain", gain, &["who", "item"]));
    if let Some(items) = &carried {
        ops.push(op("lose", json!({ "who": who, "item_id": items, "qty": { "type": "integer", "minimum": 1 } }), &["who", "item_id"]));
        ops.push(op("give", json!({ "from": who, "to": who, "item_id": items }), &["from", "to", "item_id"]));
    }
    if let Some(p) = &people {
        ops.push(op("attitude", json!({ "who": p, "attitude": { "type": "string", "minLength": 1, "maxLength": 30 } }), &["who", "attitude"]));
    }
    ops.push(op("meet", json!({ "name": { "type": "string", "minLength": 1, "maxLength": 60 }, "hostile": { "type": "boolean" } }), &["name"]));
    if let Some(any) = &anything {
        ops.push(op("learn", json!({ "subject": { "enum": ["location", "route", "feature", "entity", "item"] }, "id": any }), &["subject", "id"]));
    }
    ops.push(op("death", json!({ "who": who }), &["who"]));
    if let Some(items) = &carried {
        // The dead aren't in view, so who comes back is any id; Rust checks it's someone dead.
        ops.push(op("revive", json!({ "who": { "anyOf": [{ "type": "integer" }, { "const": "player" }] }, "cause_item": items }), &["who", "cause_item"]));
    }
    json!({
        "type": "object",
        "properties": { "changes": { "type": "array", "maxItems": 12, "items": { "anyOf": ops } } },
        "required": ["changes"]
    })
}

/// The general JSON schema the tracker's output is held to (any ids). The tracker itself uses
/// `schema_for`, which limits the ids to what it was shown.
pub fn schema() -> Value {
    let who = json!({ "anyOf": [{ "type": "integer" }, { "const": "player" }] });
    let quote = json!({ "type": "string", "minLength": 3, "maxLength": 200 });
    // Field order is the order the model writes them in (serde_json keeps insertion order):
    // what kind of change, then the evidence, then the details.
    let op = |name: &str, props: Value, required: &[&str]| {
        let mut p = serde_json::Map::new();
        p.insert("op".into(), json!({ "const": name }));
        p.insert("quote".into(), quote.clone());
        p.extend(props.as_object().cloned().unwrap_or_default());
        let mut req: Vec<&str> = vec!["op", "quote"];
        req.extend_from_slice(required);
        json!({ "type": "object", "properties": p, "required": req })
    };
    json!({
        "type": "object",
        "properties": {
            "changes": {
                "type": "array",
                "maxItems": 12,
                "items": { "anyOf": [
                    op("time", json!({ "minutes": { "type": "integer", "minimum": 0 } }), &["minutes"]),
                    op("clock", json!({ "hour": { "type": "integer", "minimum": 0, "maximum": 23 }, "minute": { "type": "integer", "minimum": 0, "maximum": 59 } }), &["hour", "minute"]),
                    op("move", json!({ "who": who, "to": { "type": "integer" } }), &["who", "to"]),
                    op("gain", json!({ "who": who, "item": { "type": "string" }, "item_id": { "type": "integer" }, "qty": { "type": "integer", "minimum": 1 } }), &["who", "item"]),
                    op("lose", json!({ "who": who, "item_id": { "type": "integer" }, "qty": { "type": "integer", "minimum": 1 } }), &["who", "item_id"]),
                    op("give", json!({ "from": who, "to": who, "item_id": { "type": "integer" } }), &["from", "to", "item_id"]),
                    op("attitude", json!({ "who": who, "attitude": { "type": "string", "maxLength": 30 } }), &["who", "attitude"]),
                    op("meet", json!({ "name": { "type": "string", "maxLength": 60 }, "hostile": { "type": "boolean" } }), &["name"]),
                    op("learn", json!({ "subject": { "enum": ["location", "route", "feature", "entity", "item"] }, "id": { "type": "integer" } }), &["subject", "id"]),
                    op("death", json!({ "who": who }), &["who"]),
                    op("revive", json!({ "who": who, "cause_item": { "type": "integer" } }), &["who", "cause_item"])
                ]}
            }
        },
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
    pub people: Vec<(i64, String, String)>,
    pub carrying: Vec<(i64, String, i64)>,
    pub items_here: Vec<(i64, String)>,
}

/// A "new item" that's really just money: coins, a pouch of silver. A silver dagger is an item.
fn is_money(name: &str) -> bool {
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

impl World {
    fn resolve(&self, who: &Who) -> Result<Option<i64>> {
        match who {
            Who::Id(id) => Ok(self.db.query_row("SELECT id FROM entities WHERE id = ?1", params![id], |r| r.get(0)).optional().map_err(err)?),
            Who::Name(n) if n.eq_ignore_ascii_case("player") => self.player(),
            Who::Name(_) => Ok(None),
        }
    }

    fn alive(&self, id: i64) -> Result<bool> {
        self.db.query_row("SELECT alive FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
    }

    /// The one living person (not the player) the world knows by this name, if exactly one.
    fn person_named(&self, name: &str) -> Result<Option<i64>> {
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
        let mut view = TrackerView { time: clock::describe(self.now()?), here: None, exits: vec![], people: vec![], carrying: vec![], items_here: vec![] };
        if let Some(loc) = here {
            view.here = Some((loc, self.location_name(loc)?));
            let v = self.view(loc)?;
            view.exits = v.exits.iter().filter(|e| e.state != "sensed").map(|e| (e.to, e.to_name.clone())).collect();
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

    /// Checks every delta against the current state. Empty means all of them are fine.
    pub fn validate(&self, deltas: &[Delta], narration: &str) -> Result<Vec<Rejection>> {
        // Padded so a quote only matches whole words ("he left" isn't found in "she left").
        let text = format!(" {} ", normalize(narration));
        let now = self.now()?;
        let player = self.player()?;
        let player_loc = match player {
            Some(p) => self.entity_location(p)?,
            None => None,
        };
        let locked = match player_loc {
            Some(l) => self.danger_lock(l)?,
            None => false,
        };
        let mut out = Vec::new();
        let mut no = |i: usize, reason: String| out.push(Rejection { index: i, reason });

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
                    // Where the player goes is settled by their own actions, never by the prose.
                    if Some(id) == player {
                        no(i, "the player character only moves through their own actions; leave their movement out".into());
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
                        None if locked && Some(id) == player => no(i, "nothing new can appear while enemies have the player cornered".into()),
                        None => {}
                    }
                }
                Delta::Lose { who, item_id, qty, .. } => {
                    let Some(id) = self.resolve(who)? else { no(i, "no such person".into()); continue };
                    match self.owns(id, *item_id)? {
                        None => no(i, "they don't have that item".into()),
                        Some(have) if have < *qty => no(i, format!("they only have {have}")),
                        _ => {}
                    }
                }
                Delta::Give { from, to, item_id, .. } => {
                    let (Some(a), Some(b)) = (self.resolve(from)?, self.resolve(to)?) else { no(i, "no such person".into()); continue };
                    if self.owns(a, *item_id)?.is_none() {
                        no(i, "the giver doesn't have that item".into());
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
                    if self.alive(id)? && Some(id) == player {
                        let health: i64 = self.db.query_row("SELECT health FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                        let lethal = self.meta("lethal")?.is_some();
                        if health > 20 && !lethal {
                            no(i, "the referee didn't rule this lethal; the player can't die from narration alone".into());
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
                        // Carried by the player, or lying right there in the scene.
                        Some((cat, owner, loc)) if magic(&cat) && (owner == player || loc == player_loc) => {}
                        Some((cat, ..)) if magic(&cat) => no(i, "it has to be carried by the player, or be right there".into()),
                        _ => no(i, "the dead stay dead unless something in the world can bring them back".into()),
                    }
                }
                Delta::Money { .. } => no(i, "money only moves through the ledger, not through narration".into()),
            }
        }
        Ok(out)
    }

    /// Validates and, if everything passes, applies the whole batch in one transaction under the
    /// current turn. Refusals come back with nothing applied.
    pub fn apply_deltas(&self, deltas: &[Delta], narration: &str) -> Result<std::result::Result<usize, Vec<Rejection>>> {
        let bad = self.validate(deltas, narration)?;
        if !bad.is_empty() {
            return Ok(Err(bad));
        }
        let tx = self.db.unchecked_transaction().map_err(err)?;
        let player = self.player()?;
        let player_loc = match player {
            Some(p) => self.entity_location(p)?,
            None => None,
        };
        for d in deltas {
            match d {
                Delta::Time { minutes, .. } => {
                    self.advance(*minutes)?;
                }
                Delta::Clock { hour, minute, .. } => {
                    let now = self.now()?;
                    let today = now - now.rem_euclid(DAY);
                    let mut t = today + hour * 60 + minute;
                    if t < now {
                        t += DAY;
                    }
                    self.set_now(t)?;
                }
                Delta::Move { who, to, .. } => {
                    if let Some(id) = self.resolve(who)? {
                        self.move_entity(id, *to)?;
                    }
                }
                Delta::Gain { who, item, item_id, qty, .. } => {
                    let id = self.resolve(who)?;
                    // A "new" item with the name of one lying right here is that one.
                    let lying = match (item_id, id.map(|i| self.entity_location(i)).transpose()?.flatten()) {
                        (None, Some(loc)) => self.item_here_named(loc, item)?,
                        _ => None,
                    };
                    match item_id.or(lying) {
                        Some(it) => self.db.execute("UPDATE items SET owner_id = ?2, location_id = NULL WHERE id = ?1", params![it, id]).map_err(err)?,
                        None => self.db.execute("INSERT INTO items (name, owner_id, quantity) VALUES (?1, ?2, ?3)", params![item, id, qty]).map_err(err)?,
                    };
                }
                Delta::Lose { who, item_id, qty, .. } => {
                    let id = self.resolve(who)?;
                    self.db.execute("UPDATE items SET quantity = quantity - ?3 WHERE id = ?1 AND owner_id = ?2", params![item_id, id, qty]).map_err(err)?;
                    self.db.execute("DELETE FROM items WHERE id = ?1 AND quantity <= 0", params![item_id]).map_err(err)?;
                }
                Delta::Give { to, item_id, .. } => {
                    let b = self.resolve(to)?;
                    self.db.execute("UPDATE items SET owner_id = ?2 WHERE id = ?1", params![item_id, b]).map_err(err)?;
                }
                Delta::Attitude { who, attitude, .. } => {
                    if let Some(id) = self.resolve(who)? {
                        self.db
                            .execute(
                                "INSERT INTO npc_minds (entity_id, attitude) VALUES (?1, ?2) ON CONFLICT(entity_id) DO UPDATE SET attitude = excluded.attitude",
                                params![id, attitude.trim()],
                            )
                            .map_err(err)?;
                    }
                }
                Delta::Meet { name, hostile, .. } => {
                    // Someone the world already has by that name is that person arriving, not a twin.
                    match self.person_named(name)? {
                        Some(id) => {
                            if let Some(l) = player_loc {
                                self.move_entity(id, l)?;
                            }
                            self.learn("entity", id, "known")?;
                        }
                        None => {
                            // An ordinary adult until someone who knows more says otherwise.
                            let id = self.add_entity("npc", name.trim(), player_loc, 2)?;
                            self.db.execute("UPDATE entities SET hostile = ?2 WHERE id = ?1", params![id, hostile]).map_err(err)?;
                            self.learn("entity", id, "known")?;
                        }
                    }
                }
                Delta::Learn { subject, id, .. } => {
                    self.learn(subject, *id, "noticed")?;
                }
                Delta::Death { who, .. } => {
                    if let Some(id) = self.resolve(who)?.filter(|id| self.alive(*id).unwrap_or(false)) {
                        self.db.execute("UPDATE entities SET alive = 0, health = 0 WHERE id = ?1", params![id]).map_err(err)?;
                        if Some(id) == player {
                            self.record_death()?;
                        }
                    }
                }
                Delta::Revive { who, cause_item, .. } => {
                    if let Some(id) = self.resolve(who)? {
                        self.db.execute("UPDATE entities SET alive = 1, health = 10 WHERE id = ?1", params![id]).map_err(err)?;
                        self.db.execute("DELETE FROM items WHERE id = ?1", params![cause_item]).map_err(err)?;
                        if Some(id) == player {
                            self.db.execute("DELETE FROM meta WHERE key = 'death_turn'", []).map_err(err)?;
                        }
                    }
                }
                Delta::Money { .. } => {}
            }
        }
        tx.commit().map_err(err)?;
        Ok(Ok(deltas.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let _ = far;
        (w, p, mara, cellar, far)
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
        let (w, p, mara, cellar, far) = setup();
        // Can't drop a torch you don't have.
        w.db.execute("INSERT INTO items (id, name, owner_id) VALUES (500, 'Brass Key', ?1)", params![mara]).unwrap();
        let d = parse(&format!(r#"{{"changes":[{{"op":"lose","who":"player","item_id":500,"quote":"You drop the torch"}}]}}"#)).unwrap();
        assert!(w.apply_deltas(&d, STORY).unwrap().is_err());
        // The prose never moves the player: their own actions do.
        let d = parse(&format!(r#"{{"changes":[{{"op":"move","who":"player","to":{cellar},"quote":"you step into the cellar"}}]}}"#)).unwrap();
        assert!(w.apply_deltas(&d, STORY).unwrap().is_err());
        let _ = far;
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
        assert!(schema()["properties"]["changes"]["items"]["anyOf"].as_array().unwrap().len() >= 10);
    }

    #[test]
    fn the_schema_only_allows_ids_the_tracker_was_shown() {
        let view = TrackerView {
            time: "Day 1, 08:00".into(),
            here: Some((3, "Hall".into())),
            exits: vec![(4, "Cellar".into())],
            people: vec![(11, "Mara".into(), "wary".into())],
            carrying: vec![(40, "knife".into(), 1)],
            items_here: vec![],
        };
        let s = schema_for(&view);
        let ops = s["properties"]["changes"]["items"]["anyOf"].as_array().unwrap();
        let find = |name: &str| ops.iter().find(|o| o["properties"]["op"]["const"] == name).cloned();
        assert_eq!(find("move").unwrap()["properties"]["to"]["enum"], json!([4]));
        assert_eq!(find("move").unwrap()["properties"]["who"]["enum"], json!([11]), "only other people move by the prose");
        assert_eq!(find("lose").unwrap()["properties"]["item_id"]["enum"], json!([40]));
        assert_eq!(find("attitude").unwrap()["properties"]["who"]["enum"], json!([11]));
        assert_eq!(find("learn").unwrap()["properties"]["id"]["enum"], json!([3, 4, 11, 40]));
        assert!(find("gain").unwrap()["properties"].get("item_id").is_none(), "nothing lies here to pick up");
        // Nothing carried and nobody here: those kinds of change aren't offered at all.
        let empty = TrackerView { carrying: vec![], people: vec![], exits: vec![], ..view };
        let s = schema_for(&empty);
        let ops = s["properties"]["changes"]["items"]["anyOf"].as_array().unwrap();
        for gone in ["move", "lose", "give", "attitude", "revive"] {
            assert!(!ops.iter().any(|o| o["properties"]["op"]["const"] == gone), "{gone} offered with nothing to point at");
        }
        assert_eq!(ops.iter().find(|o| o["properties"]["op"]["const"] == "death").unwrap()["properties"]["who"], json!({ "const": "player" }));
    }
}
