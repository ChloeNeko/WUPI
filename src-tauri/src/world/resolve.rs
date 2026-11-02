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

use super::build;
use super::clock;
use super::fog::SENSED;
use super::referee::{condition, Degree, Fighter, Referee};
use super::{err, Result, World};

/// Every kind of action the interpreter may name (its prompt explains each).
pub const KINDS: [&str; 36] = [
    "attack", "defend", "flee", "move", "sneak", "hide", "look", "search", "talk", "persuade", "deceive", "intimidate", "bargain", "buy", "sell", "give",
    "take", "steal", "use", "equip", "unequip", "drop", "ability", "climb", "jump", "swim", "force", "pick", "disguise", "treat", "craft", "study", "track",
    "rest", "wait", "other",
];

/// Advantages the player may claim. Rust only counts the ones that are real.
pub const EDGES: [&str; 10] = ["surprise", "hidden", "high_ground", "cover", "flanking", "darkness", "distraction", "help", "preparation", "terrain"];

pub const METHODS: [&str; 6] = ["walk", "ride", "cart", "ship", "fly", "teleport"];

/// The only kinds a turn made of nothing but dialogue can be: words are never a deed.
pub const SOCIAL: [&str; 5] = ["talk", "persuade", "deceive", "intimidate", "bargain"];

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
    /// This turn is only dialogue (see speech::only_speech): it can only be talking.
    pub speech_only: bool,
    /// The player said something aloud this turn.
    pub spoke: bool,
    /// Who the player is talking to, worked out by Rust from the names they used (or the only
    /// person here). A local id.
    pub addressed: Option<i64>,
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
                })
                .collect(),
            travel: p.travel.as_ref().filter(|t| !t.trim().is_empty()).map(|t| Travel { to: None, to_name: t.clone(), method: p.method.clone() }),
            ..Default::default()
        }
    }

    /// Who a line of dialogue is aimed at: the first person present whose name comes up in what
    /// the player wrote, or the only person here.
    pub fn find_addressee(&self, text: &str) -> Option<i64> {
        let words: Vec<String> = text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
        let mut best: Option<(usize, i64)> = None;
        for t in self.of(Kind::Person) {
            let parts: Vec<String> = t.name.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 3).map(String::from).collect();
            if let Some(pos) = words.iter().position(|w| parts.contains(w)) {
                if best.is_none_or(|(b, _)| pos < b) {
                    best = Some((pos, t.local));
                }
            }
        }
        best.map(|(_, l)| l).or_else(|| {
            let people: Vec<&Thing> = self.of(Kind::Person).collect();
            if people.len() == 1 { Some(people[0].local) } else { None }
        })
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
            "properties": {
                "actions": { "type": "array", "maxItems": 4, "items": self.action_schema() },
                "travel": self.travel_schema(),
                "ooc": { "type": "boolean" },
                "recall": { "type": "array", "maxItems": 4, "items": { "type": "string", "maxLength": 40 } }
            },
            "required": ["actions", "travel", "ooc", "recall"]
        })
    }

    fn ids(v: Vec<i64>) -> Value {
        if v.is_empty() { json!({ "type": "null" }) } else { json!({ "anyOf": [{ "type": "null" }, { "enum": v }] }) }
    }

    /// One action, with its ids limited to this scene. The Director's choices use it too.
    pub fn action_schema(&self) -> Value {
        let kinds: &[&str] = if self.speech_only { &SOCIAL[..] } else { &KINDS[..] };
        json!({
            "type": "object",
            "properties": {
                "kind": { "enum": kinds },
                "target": Self::ids(self.things.iter().filter(|t| t.kind != Kind::Ability).map(|t| t.local).collect()),
                "target_name": { "anyOf": [{ "type": "null" }, { "type": "string", "maxLength": 60 }] },
                "with": Self::ids(self.things.iter().filter(|t| matches!(t.kind, Kind::Carried | Kind::Ability)).map(|t| t.local).collect()),
                "how": { "type": "string", "maxLength": 80 },
                "edge": { "type": "array", "maxItems": 4, "items": { "enum": EDGES } }
            },
            "required": ["kind", "target", "target_name", "with", "how", "edge"]
        })
    }

    pub fn travel_schema(&self) -> Value {
        if self.speech_only {
            return json!({ "type": "null" });
        }
        json!({ "anyOf": [{ "type": "null" }, {
            "type": "object",
            "properties": {
                "to": Self::ids(self.of(Kind::Exit).map(|t| t.local).collect()),
                "to_name": { "type": "string", "maxLength": 60 },
                "method": { "enum": METHODS }
            },
            "required": ["to", "to_name", "method"]
        }] })
    }
}

/// Lowercase words only, without a leading "the", for matching names loosely.
fn simplify(s: &str) -> String {
    let s: String = s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    let words: Vec<&str> = s.split_whitespace().collect();
    let words = if words.first() == Some(&"the") { &words[1..] } else { &words[..] };
    words.join(" ")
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
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Travel {
    #[serde(default)]
    pub to: Option<i64>,
    #[serde(default)]
    pub to_name: String,
    #[serde(default)]
    pub method: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Intent {
    #[serde(default)]
    pub actions: Vec<Action>,
    /// What the player said aloud, filled in by Rust from their dialogue (no AI reads it).
    #[serde(default)]
    pub say: String,
    #[serde(default)]
    pub travel: Option<Travel>,
    #[serde(default)]
    pub ooc: bool,
    #[serde(default)]
    pub recall: Vec<String>,
}

impl Intent {
    pub fn parse(text: &str) -> std::result::Result<Intent, String> {
        serde_json::from_str(text.trim()).map_err(|e| format!("the interpreter's answer wasn't valid: {e}"))
    }

    /// Cleans up the interpreter's small habits before anything is resolved:
    /// - a name next to an id is dropped (the id wins);
    /// - "with" must be something carried;
    /// - "move" with no exit ("slip behind the bar", "walk over to Oda") is getting around inside
    ///   this place, not leaving it, so it becomes "approach", which needs no roll;
    /// - a journey to somewhere that's only through a doorway is just a move, but a move (or a
    ///   journey) aimed at a real road out stays a journey: roads have hours and dangers, and
    ///   walking one is never a single step;
    /// - a turn of only dialogue is only talking, whatever the words say they'll do.
    pub fn normalize(&mut self, scene: &Scene) {
        if scene.speech_only {
            self.travel = None;
        }
        // A road the player set out on by moving at its exit, kept as a journey instead.
        let mut road: Option<(String, String)> = None;
        for a in &mut self.actions {
            a.kind = a.kind.trim().to_lowercase();
            if !KINDS.contains(&a.kind.as_str()) {
                a.kind = "other".into();
            }
            if scene.speech_only {
                if !SOCIAL.contains(&a.kind.as_str()) {
                    a.kind = "talk".into();
                    a.with = None;
                }
                // Words are said to people, not to doors.
                if a.target.and_then(|t| scene.thing(t)).map(|t| t.kind) != Some(Kind::Person) {
                    a.target = None;
                }
            }
            if a.target.is_some_and(|t| scene.thing(t).is_none()) {
                a.target = None;
            }
            if a.target.is_some() || a.target_name.as_deref().is_some_and(|n| n.trim().is_empty()) {
                a.target_name = None;
            }
            if a.with.is_some_and(|w| !matches!(scene.thing(w).map(|t| t.kind), Some(Kind::Carried | Kind::Ability))) {
                a.with = None;
            }
            a.edge.retain(|e| EDGES.contains(&e.as_str()));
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
        if let Some(t) = self.travel.take() {
            let exit = t.to.and_then(|l| scene.thing(l)).or_else(|| scene.find_exit(&t.to_name).and_then(|l| scene.thing(l))).filter(|x| x.kind == Kind::Exit);
            match exit {
                // A doorway is just a step; a real road stays a journey, named as the exit calls it.
                Some(x) if !x.far => self.actions.push(Action { kind: "move".into(), target: Some(x.local), ..Default::default() }),
                Some(x) => {
                    let mut t = t;
                    t.to_name = x.name.clone();
                    self.travel = Some(t);
                }
                None if !t.to_name.trim().is_empty() => self.travel = Some(Travel { to: None, ..t }),
                None => {}
            }
        }
        if let Some((name, method)) = road {
            if self.travel.is_none() {
                self.travel = Some(Travel { to: None, to_name: name, method });
            }
        }
        // Words said aloud are always someone talking, aimed at whoever Rust found they're for.
        if scene.spoke && !self.actions.iter().any(|a| SOCIAL.contains(&a.kind.as_str())) {
            self.actions.insert(0, Action { kind: "talk".into(), target: scene.addressed, ..Default::default() });
        }
        for a in &mut self.actions {
            if SOCIAL.contains(&a.kind.as_str()) && a.target.is_none() && a.target_name.is_none() {
                a.target = scene.addressed;
            }
        }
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
struct Body {
    id: i64,
    name: String,
    kind: String,
    tier: i32,
    health: i32,
    count: i32,
    perception: i32,
    wits: i32,
    hostile: bool,
    aware: bool,
}

impl Body {
    fn sharp(&self) -> f64 {
        self.perception.max(self.tier * 3) as f64
    }
    fn shrewd(&self) -> f64 {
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
        "disguise" => ("tries to pass in disguise", "nobody sees through it", "it holds, but someone looks twice", "someone sees through it"),
        "treat" => ("tries to treat{ t}", "the treatment works", "it helps a little", "it doesn't help"),
        "track" => ("tries to follow the trail {of}", "picks up the trail", "finds a faint trail that's hard to follow", "loses the trail"),
        "flee" => ("tries to get away", "gets away", "gets away, but not cleanly", "can't get away"),
        _ => return None,
    })
}

fn verdict(d: Degree, ok: &str, partial: &str, bad: &str) -> String {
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
fn the(name: &str) -> String {
    let lower = name.to_lowercase();
    let has = ["the ", "a ", "an ", "his ", "her ", "their ", "my ", "some "].iter().any(|a| lower.starts_with(a));
    if has || name.chars().next().is_some_and(char::is_uppercase) { name.to_string() } else { format!("the {name}") }
}

/// The word for how someone is after taking a hit. A hit that barely mattered still shows.
fn after_hit(health: i32) -> &'static str {
    match condition(health, true) {
        "unhurt" => "only grazed",
        c => c,
    }
}

/// What a blow did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Harm {
    None,
    Hurt,
    /// Beaten senseless and out of the fight, but alive (fists, a brawl).
    Out,
    Dead,
}

/// How someone's feelings toward the player change how hard they are to talk around.
fn attitude_shift(attitude: &str) -> f64 {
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

    fn body(&self, id: i64) -> Result<Body> {
        self.db
            .query_row(
                "SELECT id, name, kind, tier, health, count, perception, wits, hostile, aware FROM entities WHERE id = ?1",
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
                    })
                },
            )
            .map_err(err)
    }

    /// Everyone alive here besides the player, noticed by the player or not.
    fn others_here(&self, location: i64, player: i64) -> Result<Vec<Body>> {
        let ids: Vec<i64> = {
            let mut stmt = self.db.prepare("SELECT id FROM entities WHERE location_id = ?1 AND alive = 1 AND id != ?2").map_err(err)?;
            let rows = stmt.query_map(params![location, player], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        ids.into_iter().map(|id| self.body(id)).collect()
    }

    fn gear(&self, id: i64) -> Result<i32> {
        self.db
            .query_row(
                "SELECT COALESCE(SUM(COALESCE(t.tier, i.tier)), 0) FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND i.equipped = 1",
                params![id],
                |r| r.get(0),
            )
            .map_err(err)
    }

    fn fighter(&self, b: &Body, advantage: i32) -> Result<Fighter> {
        Ok(Fighter { tier: b.tier, gear: self.gear(b.id)?, wounds: 100 - b.health.clamp(0, 100), count: b.count.max(1), advantage })
    }

    /// Takes harm. Groups lose members, individuals lose health. A blow that isn't lethal (fists,
    /// a brawl) can beat someone senseless but never kills: they drop out of the fight instead.
    fn harm(&self, b: &Body, amount: i32, lethal: bool) -> Result<Harm> {
        if amount <= 0 {
            return Ok(Harm::None);
        }
        if b.kind == "group" && b.count > 1 {
            let lost = ((amount as f64 / 50.0).round() as i32).max(if amount >= 20 { 1 } else { 0 });
            let left = (b.count - lost).max(0);
            self.db.execute("UPDATE entities SET count = ?2, alive = ?3 WHERE id = ?1", params![b.id, left.max(1), left > 0]).map_err(err)?;
            return Ok(if left == 0 { Harm::Dead } else { Harm::Hurt });
        }
        if !lethal && b.health - amount <= 5 {
            self.db.execute("UPDATE entities SET health = 5, hostile = 0, aware = 0 WHERE id = ?1", params![b.id]).map_err(err)?;
            return Ok(Harm::Out);
        }
        let health = (b.health - amount).max(0);
        self.db.execute("UPDATE entities SET health = ?2, alive = ?3 WHERE id = ?1", params![b.id, health, health > 0]).map_err(err)?;
        Ok(if health == 0 { Harm::Dead } else { Harm::Hurt })
    }

    /// How someone's skills bear on a kind of action: +1 strong, -1 weak, 0 untrained or average.
    fn skill_level(&self, id: i64, kind: &str) -> Result<i32> {
        let skills: &[&str] = match kind {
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
        };
        let mut best: Option<i32> = None;
        for sk in skills {
            let l: Option<i32> = self
                .db
                .query_row("SELECT level FROM skills WHERE entity_id = ?1 AND skill = ?2", params![id, sk], |r| r.get(0))
                .optional()
                .map_err(err)?;
            if let Some(l) = l {
                best = Some(best.map_or(l, |b: i32| b.max(l)));
            }
        }
        Ok(best.unwrap_or(0).clamp(-1, 1))
    }

    fn greed(&self, id: i64) -> Result<f64> {
        Ok(self.db.query_row("SELECT greed FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get::<_, i64>(0)).optional().map_err(err)?.unwrap_or(50) as f64)
    }

    /// A haggle with this vendor earlier in the turn (or the turn before) moves the price, once.
    fn haggled(&self, vendor: i64, price: i64, buying: bool) -> Result<i64> {
        let key = format!("haggle:{vendor}");
        let Some(d) = self.meta(&key)? else { return Ok(price) };
        self.db.execute("DELETE FROM meta WHERE key = ?1", params![key]).map_err(err)?;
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

    fn has_equipped(&self, id: i64) -> Result<bool> {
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
                    if let Some(t) = s.things.last_mut() {
                        // Doorways and passages are steps inside; every other route is a road.
                        t.far = !matches!(e.terrain.as_str(), "door" | "passage");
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
                for (item, name, _) in self.wares_of(e.id)? {
                    push(&mut s, Kind::Ware, item, name, e.name.clone(), 1, false);
                    if let Some(t) = s.things.last_mut() {
                        t.owner = Some(e.id);
                    }
                }
            }
            s.in_combat = self.danger_lock(loc)?;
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
        Ok(s)
    }

    /// Resolves the player's turn against the world. Call with the turn set to the player's
    /// message, so every change and roll is journaled under it.
    pub fn resolve_turn(&self, referee: &mut Referee, scene: &Scene, intent: &Intent) -> Result<Resolution> {
        let mut out = Resolution::default();
        let Some(pid) = scene.player else { return Ok(out) };
        if intent.ooc {
            return Ok(out);
        }
        let mut me = self.body(pid)?;
        let pname = me.name.clone();
        let mut fought = false;
        let mut fled = false;
        let mut defending = false;
        let mut knocked_out = false;
        // People the player started a fistfight with this turn: they fight back with fists.
        let mut brawlers = std::collections::HashSet::new();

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
            let ability = (me.tier * 3) as f64 - ((100 - me.health.clamp(0, 100)) / 25) as f64 + 2.0 * self.skill_level(pid, &a.kind)? as f64;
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
            let bonus = if surprise { 3.0 } else { 0.0 } + if unseen && stealthy { 2.0 } else { 0.0 } + if claims("darkness") && dark && stealthy { 2.0 } else { 0.0 };
            let key = format!("a{i}");

            match a.kind.as_str() {
                "move" => {
                    let Some(t) = target.filter(|t| t.kind == Kind::Exit) else { continue };
                    if !foes.is_empty() && !fled {
                        // Walking away from people trying to kill you is running.
                        let hardest = foes.iter().map(|b| (b.tier * 3) as f64).fold(0.0, f64::max);
                        let c = self.check_once(referee, &key, ability, hardest)?;
                        if !c.degree.succeeded() {
                            out.lines.push(format!("{pname} tries to get away to {}: {}", t.name, verdict(c.degree, "", "", "can't get away")));
                            continue;
                        }
                        fled = true;
                    }
                    self.move_entity(pid, t.id)?;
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
                        self.db.execute("UPDATE items SET owner_id = ?2, location_id = NULL WHERE id = ?1", params![t.id, pid]).map_err(err)?;
                        out.lines.push(format!("{pname} takes the {}.", t.name));
                    }
                }
                "drop" => {
                    let item = target.filter(|t| t.kind == Kind::Carried).or_else(|| a.with.and_then(|w| scene.thing(w)));
                    if let (Some(t), Some(l)) = (item, here) {
                        self.db.execute("UPDATE items SET owner_id = NULL, location_id = ?2, equipped = 0 WHERE id = ?1", params![t.id, l]).map_err(err)?;
                        out.lines.push(format!("{pname} drops the {}.", t.name));
                    }
                }
                "give" => {
                    let item = a.with.and_then(|w| scene.thing(w)).or_else(|| target.filter(|t| t.kind == Kind::Carried));
                    if let (Some(it), Some(b)) = (item, person) {
                        self.db.execute("UPDATE items SET owner_id = ?2, equipped = 0 WHERE id = ?1", params![it.id, b.id]).map_err(err)?;
                        out.lines.push(format!("{pname} gives the {} to {}.", it.name, b.name));
                    }
                }
                "equip" | "unequip" => {
                    let on = a.kind == "equip";
                    if let Some(t) = target.filter(|t| t.kind == Kind::Carried).or_else(|| a.with.and_then(|w| scene.thing(w))) {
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
                "attack" => {
                    let Some(b) = person else { continue };
                    fought = true;
                    // Fists are a brawl, not a killing: nobody dies from a punch, and whoever
                    // starts swinging back at fists swings fists too.
                    let armed = a.with.is_some() || self.has_equipped(pid)?;
                    if !armed && !b.hostile {
                        brawlers.insert(b.id);
                    }
                    let attacker = self.fighter(&me, if surprise { 15 } else { 0 } + 5 * self.skill_level(pid, "attack")?)?;
                    let defender = self.fighter(b, 0)?;
                    let e = referee.exchange(&attacker, &defender);
                    self.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                    let them = self.harm(b, e.harm_to_defender, armed)?;
                    let us = self.harm(&me, e.harm_to_attacker, !brawlers.contains(&b.id))?;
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
                            self.record_death()?;
                            out.player_died = true;
                        }
                        Harm::Out => {
                            line += &format!(" {pname} is knocked senseless.");
                            knocked_out = true;
                        }
                        Harm::Hurt => line += &format!(" {pname} is hurt, now {}.", after_hit(self.body(pid)?.health)),
                        Harm::None => {}
                    }
                    out.lines.push(line);
                }
                "buy" => {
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
                        None => person.or_else(|| {
                            let deals = |b: &Body| guessed.is_none_or(|g| self.trades(b.id).ok().flatten().unwrap_or_default().iter().any(|t| t == g));
                            vendors.iter().copied().find(|b| deals(*b)).or_else(|| if vendors.len() == 1 { Some(vendors[0]) } else { None })
                        }),
                    };
                    let Some(seller) = seller else {
                        let name = want.unwrap_or_else(|| build::generic_name(guessed.unwrap_or("other")).into());
                        out.lines.push(format!("{pname} wants to buy {}, but nobody here is selling it.", the(&name)));
                        continue;
                    };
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
                    let eye = me.sharp() + 2.0 * self.skill_level(pid, "look")? as f64;
                    let quote = self.quote(referee, l, Some(seller.id), &category, base, quality, eye)?;
                    let honest = (quote.fair as f64 * (1.0 + self.greed(seller.id)? / 400.0)).round().max(1.0) as i64;
                    let caught = quote.scam && quote.noticed;
                    let price = self.haggled(seller.id, if caught { honest } else { quote.asked }, true)?;
                    let purse = self.purse(pid)?;
                    let have = self.balance(purse)?;
                    if have < price {
                        out.lines.push(format!("{pname} wants to buy {} from {} for {}, but only has {}.", the(&name), seller.name, self.money(price)?, self.money(have)?));
                        continue;
                    }
                    let till = self.purse(seller.id)?;
                    self.transfer(purse, till, price, &format!("bought {name}"))?;
                    match ware {
                        Some(t) => {
                            self.db.execute("UPDATE items SET owner_id = ?2, for_sale = 0, equipped = 0 WHERE id = ?1", params![t.id, pid]).map_err(err)?;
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
                    let mut line = format!("{pname} buys {} from {} for {}", the(&name), seller.name, self.money(price)?);
                    if caught {
                        line += &format!(" ({} first asked {}, far more than it's worth here, and {pname} caught it)", seller.name, self.money(quote.asked)?);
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
                        let deals = |b: &Body| self.trades(b.id).ok().flatten().unwrap_or_default().iter().any(|t| *t == category);
                        vendors.iter().copied().find(|b| deals(*b)).or_else(|| if vendors.len() == 1 { Some(vendors[0]) } else { None })
                    });
                    let Some(buyer) = buyer else {
                        out.lines.push(format!("{pname} wants to sell {}, but nobody here is buying.", the(&item.name)));
                        continue;
                    };
                    let fair = self.fair_price(l, &category, base, quality)?;
                    let offer = (fair as f64 * (0.65 - self.greed(buyer.id)? / 500.0)).round().max(1.0) as i64;
                    let offer = self.haggled(buyer.id, offer, false)?;
                    let till = self.purse(buyer.id)?;
                    let cash = self.balance(till)?;
                    if cash <= 0 {
                        out.lines.push(format!("{pname} offers {} to {}, who has no money to pay for it.", the(&item.name), buyer.name));
                        continue;
                    }
                    let paid = offer.min(cash);
                    let purse = self.purse(pid)?;
                    self.transfer(till, purse, paid, &format!("sold {}", item.name))?;
                    let stock = self.trades(buyer.id)?.is_some();
                    self.db.execute("UPDATE items SET owner_id = ?2, for_sale = ?3, equipped = 0 WHERE id = ?1", params![item.id, buyer.id, stock]).map_err(err)?;
                    let mut line = format!("{pname} sells {} to {} for {}", the(&item.name), buyer.name, self.money(paid)?);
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
                    let difficulty: Option<f64> = match kind {
                        "persuade" | "deceive" | "intimidate" | "bargain" => {
                            person.map(|b| b.shrewd() + attitude_shift(target.map(|t| t.attitude.as_str()).unwrap_or("")) + if b.hostile { 1.0 } else { 0.0 })
                        }
                        "sneak" | "hide" | "disguise" => (!observers.is_empty()).then(|| sharpest(&observers) + if kind == "disguise" { 1.0 } else { 0.0 }),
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
                        _ => Some(6.0),
                    };
                    let Some(difficulty) = difficulty else { continue };
                    let c = self.check_once(referee, &key, ability + bonus, difficulty)?;
                    let tn = tname.as_deref();
                    // Stealing a thing reads differently from stealing from someone.
                    let attempt = match (kind, person, tn) {
                        ("steal", None, Some(_)) => "tries to steal {the}",
                        ("steal", None, None) => "tries to steal something",
                        _ => attempt,
                    };
                    out.lines.push(format!("{pname} {}{how}: {}", fill(attempt, tn), verdict(c.degree, &fill(ok, tn), &fill(partial, tn), &fill(bad, tn))));
                    // What follows from it.
                    if let Some(b) = person {
                        if matches!(kind, "persuade" | "deceive" | "intimidate" | "bargain") {
                            self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                        }
                        // A haggle moves the price of the next deal with them, this turn or the next.
                        if kind == "bargain" {
                            self.set_meta(&format!("haggle:{}", b.id), c.degree.as_str())?;
                        }
                    }
                    if matches!(kind, "sneak" | "hide" | "steal" | "disguise") && !c.degree.succeeded() {
                        for b in &observers {
                            self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                        }
                    }
                    if kind == "steal" && c.degree.succeeded() {
                        if let Some(t) = target.filter(|t| matches!(t.kind, Kind::Item | Kind::Ware)) {
                            self.db.execute("UPDATE items SET owner_id = ?2, location_id = NULL, for_sale = 0 WHERE id = ?1", params![t.id, pid]).map_err(err)?;
                        }
                    }
                    if kind == "pick" && c.degree.succeeded() {
                        if let Some(t) = target.filter(|t| t.kind == Kind::Feature) {
                            self.db.execute("UPDATE features SET active = 0 WHERE id = ?1 AND kind = 'trap'", params![t.id]).map_err(err)?;
                        }
                    }
                    if kind == "flee" && c.degree.succeeded() {
                        fled = true;
                    }
                    if matches!(kind, "climb" | "jump") && c.degree == Degree::CriticalFailure {
                        if self.harm(&me, 20, true)? == Harm::Dead {
                            out.lines.push(format!("{pname} falls and is killed."));
                            self.record_death()?;
                            out.player_died = true;
                        } else {
                            out.lines.push(format!("{pname} falls and is hurt, now {}.", after_hit(self.body(pid)?.health)));
                        }
                    }
                }
            }
        }

        // Then everyone who wants the player dead and knows they're there takes their swing.
        // Someone the player just started a fistfight with swings fists back.
        if !out.player_died && !fled && !knocked_out {
            if let Some(l) = self.entity_location(pid)? {
                for foe in self.others_here(l, pid)?.into_iter().filter(|b| b.hostile && b.aware) {
                    me = self.body(pid)?;
                    fought = true;
                    let lethal = !brawlers.contains(&foe.id);
                    let e = referee.exchange(&self.fighter(&foe, 0)?, &self.fighter(&me, if defending { 10 } else { 0 })?);
                    let us = self.harm(&me, e.harm_to_defender, lethal)?;
                    let them = self.harm(&foe, e.harm_to_attacker, lethal)?;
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
                }
            }
        }

        // A fight breaking out is a moment worth coming back to.
        if fought && !scene.in_combat {
            self.mark_checkpoint("a fight started")?;
        }
        let health = self.body(pid)?.health;
        let c = condition(health, !out.player_died);
        if c != "unhurt" {
            out.condition = Some(c.to_string());
        }
        Ok(out)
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
        let mut j = Intent { travel: Some(Travel { to: None, to_name: "Harbor Street".into(), method: "walk".into() }), ..Default::default() };
        j.normalize(&s);
        assert!(j.travel.is_none());
        assert_eq!(j.actions[0].kind, "move");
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
        let mut j = Intent { travel: Some(Travel { to: None, to_name: "Grimhold".into(), method: "ride".into() }), ..Default::default() };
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
            travel: Some(Travel { to: None, to_name: "Saltmarsh".into(), method: "walk".into() }),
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
    fn talking_someone_around_is_a_roll_and_rerolls_keep_it() {
        let (w, ..) = tavern();
        let s = w.scene().unwrap();
        let i = Intent { actions: vec![Action { kind: "deceive".into(), target: Some(local(&s, "Oda")), how: "with a bored smile".into(), ..Default::default() }], ..Default::default() };
        let a = w.resolve_turn(&mut Referee::new(), &s, &i).unwrap();
        assert!(a.lines[0].starts_with("Wren tries to deceive Oda (with a bored smile): "), "{}", a.lines[0]);
        for _ in 0..5 {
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
}
