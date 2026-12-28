//! Minds: the inner lives of the people who matter. A named NPC with a personality has hidden
//! feelings toward the player (trust, affection, fear), goals, what they're doing, what they feel
//! and intend, and memories of the player. The Performer proposes how each moment lands; Rust
//! caps every shift and applies it under the turn, so deleting or rerolling the message undoes
//! it. Feelings are numbers only in here: every AI and the narrator get them as words.
//!
//! Anti bias rules, all Rust's: a moment shifts a feeling by at most 3; warming up gets harder
//! the warmer someone already is (at most 2 once they trust or like you, 1 once it's deep),
//! while souring never gets harder. Trust is slow to win and quick to lose: warming is also
//! capped at WARM_PER_DAY a story day per person (trust and affection each), so a few good
//! moments in one afternoon don't make a stranger a confidant (playtest 4's Maud went from
//! barely knowing the player to trusting her a lot in two scenes).
//!
//! Nobody is omniscient: a person's "Knows" comes only from their own beliefs (knowledge.rs).
//! They decide what to do with what they know about the player (keep it, tell, report, spread,
//! blackmail). When they mean to deceive the player the narrator is told so it can play the lie
//! well, and nothing more: seeing through it is the player's job, never a roll.

use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

use super::clock::DAY;
use super::fog::SENSED;
use super::{err, Result, World};

pub const FEELING_MAX: i32 = 10;
pub const SHIFT_MAX: i32 = 3;
/// How far trust or affection can warm toward the player in one story day.
pub const WARM_PER_DAY: i32 = 2;
/// Memories of the player each character carries into a prompt (the newest).
const MEMORIES_SHOWN: usize = 6;
/// Memories shown to the narrator in <people>.
const MEMORIES_NOTED: usize = 3;

/// How a moment landed for one character (the Performer's <react>).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Reaction {
    pub id: i64,
    #[serde(skip)]
    pub peer_only: bool,
    #[serde(default)]
    pub feels: String,
    #[serde(default)]
    pub trust: i32,
    #[serde(default)]
    pub affection: i32,
    #[serde(default)]
    pub fear: i32,
    #[serde(default)]
    pub facet: String,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub intent: String,
    #[serde(default)]
    pub secret: String,
    #[serde(default)]
    pub deceiving: bool,
    #[serde(default)]
    pub others: Vec<Toward>,
}


/// How a character now feels about another character in the cast.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Toward {
    pub id: i64,
    #[serde(default)]
    pub feels: String,
}

/// What one character did while the player was away (the Performer's <offscreen>).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Offscreen {
    pub id: i64,
    #[serde(default)]
    pub did: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub moved_to: Option<i64>,
    #[serde(default)]
    pub intent: String,
    #[serde(default)]
    pub secret: String,
}

const SECRET: [&str; 6] = ["none", "keep", "tell", "report", "spread", "blackmail"];


/// Trims, drops dashes the house style bans, and cuts to `max` characters. Text that reaches
/// `max` was cut off there (the schema's maxLength stops a long sentence mid-word: Qwen 4 writes
/// right up to it, "whether he likes what he'."), so it ends on its last whole sentence when
/// that keeps most of it, else on its last whole word, never half a word or a stray escape.
pub(super) fn tidy(s: &str, max: usize) -> String {
    let full = s.trim().replace(['\u{2014}', '\u{2013}'], ", ");
    if full.chars().count() < max {
        return full;
    }
    let cut: String = full.chars().take(max).collect();
    // Ended right on a sentence: nothing was lost.
    if full.chars().count() == max && cut.trim_end().ends_with(['.', '!', '?', '"', '\u{201D}']) {
        return cut.trim().to_string();
    }
    if let Some(i) = cut.rfind(['.', '!', '?']).filter(|&i| i >= cut.len() / 2) {
        return cut[..=i].trim().to_string();
    }
    let cut = match cut.rfind(' ') {
        Some(i) if i > 0 => &cut[..i],
        _ => cut.as_str(),
    };
    cut.trim_end_matches([',', ';', ':', ' ', '\\', '\u{2019}', '\'']).trim().to_string()
}

fn trust_word(v: i32) -> &'static str {
    match v {
        i32::MIN..=-7 => "deeply distrusts",
        -6..=-4 => "distrusts",
        -3..=-1 => "is wary of",
        0 => "neither trusts nor distrusts",
        1..=3 => "somewhat trusts",
        4..=6 => "trusts",
        _ => "trusts completely",
    }
}

fn affection_word(v: i32) -> &'static str {
    match v {
        i32::MIN..=-7 => "hates",
        -6..=-4 => "dislikes",
        -3..=-1 => "is cool toward",
        0 => "has no feelings either way for",
        1..=3 => "likes",
        4..=6 => "is fond of",
        _ => "is deeply attached to",
    }
}

fn fear_word(v: i32) -> &'static str {
    match v {
        i32::MIN..=0 => "isn't afraid of",
        1..=3 => "is uneasy around",
        4..=6 => "is afraid of",
        _ => "is terrified of",
    }
}

/// The one word the interpreter, the tracker and the scene use for how someone takes the player.
pub fn attitude_word(trust: i32, affection: i32, fear: i32, hostile: bool) -> &'static str {
    if hostile {
        "hostile"
    } else if fear >= 4 {
        "afraid"
    } else if affection <= -4 || trust <= -4 {
        "resentful"
    } else if affection >= 4 && trust >= 2 {
        "warm"
    } else if trust < 0 {
        "wary"
    } else if affection > 0 {
        "friendly"
    } else {
        "neutral"
    }
}

/// Starting feelings from the Cartographer's word for how someone takes the player.
pub fn seed_feelings(attitude: &str) -> (i32, i32, i32) {
    let a = attitude.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| a.contains(w));
    if has(&["hostile", "angry", "hateful", "contempt"]) {
        (-4, -4, 0)
    } else if has(&["afraid", "scared", "fearful", "nervous", "terrified"]) {
        (0, 0, 3)
    } else if has(&["suspicious", "wary", "cautious", "distrust", "guarded", "cold"]) {
        (-2, 0, 0)
    } else if has(&["warm", "friendly", "kind", "welcoming", "fond", "cheerful"]) {
        (1, 2, 0)
    } else {
        (0, 0, 0)
    }
}

/// Where someone stands with the player when a story begins, as the cards make it plain
/// (prompt::BONDS). Each starts their feelings as (trust, affection, fear); the story moves
/// them from there as it always does.
pub const BONDS: [(&str, i32, i32, i32); 11] = [
    ("stranger", 0, 0, 0),
    ("friend", 3, 3, 0),
    ("close_friend", 6, 6, 0),
    ("lover", 8, 8, 0),
    ("family", 7, 6, 0),
    ("admirer", 2, 6, 0),
    ("wary", -3, -1, 1),
    ("afraid", -1, 0, 6),
    ("rival", -2, -3, 0),
    ("enemy", -6, -6, 1),
    ("nemesis", -9, -9, 0),
];

/// The starting feelings of a bond, or None for one that isn't in BONDS.
pub fn bond_feelings(bond: &str) -> Option<(i32, i32, i32)> {
    BONDS.iter().find(|(b, ..)| *b == bond).map(|&(_, t, a, f)| (t, a, f))
}

/// The answer to prompt::BONDS: for each card it was given, the name the story calls them by
/// and their bond.
pub fn bonds_schema(cards: &[String]) -> Value {
    let bonds: Vec<&str> = BONDS.iter().map(|(b, ..)| *b).collect();
    json!({
        "type": "object",
        "properties": {
            "people": {
                "type": "array",
                "maxItems": 12,
                "items": {
                    "type": "object",
                    "properties": {
                        "card": { "type": "string", "enum": cards },
                        "name": { "type": "string", "maxLength": 60 },
                        "bond": { "type": "string", "enum": bonds }
                    },
                    "required": ["card", "name", "bond"]
                }
            }
        },
        "required": ["people"]
    })
}

/// The same person by name: the whole name, or a one word name that's the other's first name
/// ("Maddy" and "Maddy Hale").
pub fn same_person(a: &str, b: &str) -> bool {
    let (x, y) = (super::build::simplify(a), super::build::simplify(b));
    if x.len() < 3 || y.len() < 3 {
        return !x.is_empty() && x == y;
    }
    let first = |s: &str| s.split(' ').next().unwrap_or("").to_string();
    x == y || (!x.contains(' ') && first(&y) == x) || (!y.contains(' ') && first(&x) == y)
}

/// A shift as Rust allows it (see the module notes).
pub fn allowed_shift(current: i32, shift: i32) -> i32 {
    let s = shift.clamp(-SHIFT_MAX, SHIFT_MAX);
    if s <= 0 {
        s
    } else if current >= 7 {
        s.min(1)
    } else if current >= 4 {
        s.min(2)
    } else {
        s
    }
}

/// Whether a name comes up in the text: the full name, or any part of it of 3 letters or more
/// that isn't a title, as a whole word.
pub fn mentioned(text: &str, name: &str) -> bool {
    let lower = text.to_lowercase();
    let whole = |w: &str| {
        let mut from = 0;
        while let Some(i) = lower[from..].find(w) {
            let a = from + i;
            let b = a + w.len();
            let before = lower[..a].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
            let after = lower[b..].chars().next().is_none_or(|c| !c.is_alphanumeric());
            if before && after {
                return true;
            }
            from = b;
        }
        false
    };
    let name = name.trim().to_lowercase();
    if name.is_empty() {
        return false;
    }
    whole(&name) || name.split_whitespace().filter(|p| names_someone(p)).any(whole)
}

/// Whether one word of a name, in lower case, can stand for the whole of it.
pub(super) fn names_someone(part: &str) -> bool {
    const TITLES: [&str; 12] = ["the", "old", "young", "lady", "lord", "sir", "watchman", "captain", "master", "mistress", "father", "mother"];
    // Small words in a described name ("Scavenger and former monk") name nobody.
    const SMALL: [&str; 12] = ["and", "with", "from", "for", "who", "her", "his", "their", "its", "one", "two", "former"];
    part.chars().count() >= 3 && !TITLES.contains(&part) && !SMALL.contains(&part)
}

/// "3 days", "2 weeks"...
pub fn span(minutes: i64) -> String {
    let days = minutes / DAY;
    let (n, unit) = if days >= 60 { (days / 30, "month") } else if days >= 14 { (days / 7, "week") } else if days >= 1 { (days, "day") } else { (minutes / 60, "hour") };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// Goals are kept as [{"text", "status"}]; older saves may hold plain strings.
fn parse_goals(json: &str) -> Vec<(String, String)> {
    let v: Value = serde_json::from_str(json).unwrap_or(json!([]));
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|g| match g {
                    Value::String(s) => Some((s.clone(), "active".to_string())),
                    Value::Object(o) => Some((o.get("text")?.as_str()?.to_string(), o.get("status").and_then(Value::as_str).unwrap_or("active").to_string())),
                    _ => None,
                })
                .filter(|(t, _)| !t.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn goals_json(goals: &[(String, String)]) -> String {
    Value::Array(goals.iter().map(|(t, s)| json!({ "text": t, "status": s })).collect()).to_string()
}

fn goals_text(goals: &[(String, String)]) -> String {
    goals
        .iter()
        .map(|(t, s)| if s == "active" { t.trim_end_matches('.').to_string() } else { format!("{} ({s})", t.trim_end_matches('.')) })
        .collect::<Vec<_>>()
        .join("; ")
}

fn ids_schema(ids: &[i64]) -> Value {
    json!({ "type": "integer", "enum": ids })
}

fn s(max: u32) -> Value {
    json!({ "type": "string", "maxLength": max })
}

fn shift() -> Value {
    json!({ "type": "integer", "minimum": -SHIFT_MAX, "maximum": SHIFT_MAX })
}

/// The Performer's <react> answer, with ids limited to the cast it was shown.
pub fn react_schema(ids: &[i64]) -> Value {
    let item = json!({
        "type": "object",
        "properties": {
            "id": ids_schema(ids), "feels": s(200), "trust": shift(), "affection": shift(), "fear": shift(),
            "why": s(100), "intent": s(160),
            "facet": { "enum": ["", "familiarity", "respect", "attraction", "resentment", "obligation", "vulnerability", "repair", "boundary"] },
            "secret": { "enum": SECRET },
            "deceiving": { "type": "boolean" },
            "others": { "type": "array", "maxItems": ids.len().saturating_sub(1), "items": {
                "type": "object", "properties": { "id": ids_schema(ids), "feels": s(60) }, "required": ["id", "feels"]
            } }
        },
        "required": ["id", "feels", "trust", "affection", "fear", "why", "intent", "secret", "deceiving", "others"]
    });
    json!({ "type": "object", "properties": { "cast": { "type": "array", "maxItems": ids.len(), "items": item } }, "required": ["cast"] })
}

/// One character decides. Other named participants may be the target of a
/// relationship change, never a second mind the model can write.
pub fn personal_schema(id: i64, peers: &[i64]) -> Value {
    let mut ids = vec![id];
    ids.extend(peers);
    let mut schema = react_schema(&ids);
    let cast = &mut schema["properties"]["cast"];
    cast["maxItems"] = json!(1);
    let props = &mut cast["items"]["properties"];
    props["id"] = ids_schema(&[id]);
    if !peers.is_empty() {
        props["others"]["items"]["properties"]["id"] = ids_schema(peers);
    }
    schema
}

/// The Performer's <offscreen> answer, with ids and places limited to what it was shown.
pub fn offscreen_schema(ids: &[i64], places: &[i64]) -> Value {
    let moved = if places.is_empty() { json!({ "type": "null" }) } else { json!({ "anyOf": [{ "type": "integer", "enum": places }, { "type": "null" }] }) };
    let item = json!({
        "type": "object",
        "properties": {
            "id": ids_schema(ids), "did": s(240), "goal": { "enum": ["advanced", "stalled", "setback", "done", "abandoned"] },
            "moved_to": moved, "intent": s(160), "secret": { "enum": SECRET }
        },
        "required": ["id", "did", "goal", "moved_to", "intent", "secret"]
    });
    json!({ "type": "object", "properties": { "cast": { "type": "array", "maxItems": ids.len(), "items": item } }, "required": ["cast"] })
}

/// A plan given back unchanged this many times in a row isn't shown again: the next one is new.
/// At two, one plan ran for three turns on end (friend's logs, Dec 2026).
const PLAN_REPEATS: u32 = 1;

/// A plan whatever its case, punctuation and little words: "I will tell him" is "To tell him".
fn plan_mark(intent: &str) -> String {
    const LITTLE: [&str; 21] = ["i", "ill", "will", "would", "to", "the", "a", "an", "my", "he", "she", "they", "him", "her", "them", "his", "their", "is", "am", "are", "going"];
    let plain = super::build::simplify(intent);
    let said = plain.split_whitespace().filter(|w| !LITTLE.contains(w)).collect::<Vec<_>>().join(" ");
    format!("{:x}", fnv(if said.is_empty() { &plain } else { &said }))
}

/// What someone is in the middle of ("tapping a tablet by the door"), unlike where life has them:
/// away on an errand, held, at work for the player or traveling with them. Those last.
fn momentary(activity: &str) -> bool {
    !["held captive by ", "away: ", "working at ", "traveling with "].iter().any(|s| activity.starts_with(s))
}

struct Mind {
    name: String,
    personality: String,
    goals: Vec<(String, String)>,
    activity: String,
    thoughts: String,
    intent: String,
    trust: i32,
    affection: i32,
    fear: i32,
    updated_at: i64,
    deceiving: bool,
}

impl World {
    fn mind(&self, id: i64) -> Result<Option<Mind>> {
        self.db
            .query_row(
                "SELECT e.name, m.personality, m.goals, m.doing, m.feeling, m.intent, m.trust, m.affection, m.fear, m.updated_at, m.deceiving
                 FROM entities e JOIN current_minds m ON m.entity_id = e.id WHERE e.id = ?1",
                params![id],
                |r| {
                    Ok(Mind {
                        name: r.get(0)?,
                        personality: r.get(1)?,
                        goals: parse_goals(&r.get::<_, String>(2)?),
                        activity: r.get(3)?,
                        thoughts: r.get(4)?,
                        intent: r.get(5)?,
                        trust: r.get(6)?,
                        affection: r.get(7)?,
                        fear: r.get(8)?,
                        updated_at: r.get(9)?,
                        deceiving: r.get(10)?,
                    })
                },
            )
            .optional()
            .map_err(err)
    }

    fn memories_of(&self, id: i64, n: usize) -> Result<Vec<String>> {
        let mut stmt = self
            .db
            .prepare_cached(&format!("SELECT text FROM npc_memories m WHERE entity_id = ?1 AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND text NOT LIKE 'Heard % say (question):%' AND {} ORDER BY id DESC LIMIT ?2", super::perceptions::personal("text")))
            .map_err(err)?;
        let rows = stmt.query_map(params![id, n as i64], |r| Ok(super::perceptions::excerpt(&r.get::<_, String>(0)?))).map_err(err)?;
        let mut v: Vec<String> = rows.collect::<std::result::Result<_, _>>().map_err(err)?;
        v.reverse();
        Ok(v)
    }

    #[cfg(test)]
    pub(super) fn memories_shown(&self, id: i64) -> Vec<String> {
        self.memories_of(id, 9).unwrap()
    }

    fn relations_of(&self, id: i64) -> Result<Vec<String>> {
        let mut stmt = self
            .db
            .prepare("SELECT e.name, r.state FROM relationships r JOIN entities e ON e.id = r.b WHERE r.a = ?1 AND e.alive = 1 ORDER BY e.name LIMIT 6")
            .map_err(err)?;
        let rows = stmt.query_map(params![id], |r| Ok(format!("{}: {}", r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Gives someone the Cartographer created a mind worth simulating: a personality, goals, and
    /// starting feelings from how they take the player.
    pub fn seed_mind(&self, id: i64, personality: &str, goals: &[String], attitude: &str) -> Result<()> {
        let personality = tidy(personality, 200);
        if personality.is_empty() {
            return Ok(());
        }
        let goals: Vec<(String, String)> = goals.iter().map(|g| tidy(g, 100)).filter(|g| !g.is_empty()).take(2).map(|g| (g, "active".to_string())).collect();
        let (t, a, f) = seed_feelings(attitude);
        self.db
            .execute(
                // Someone the card gave a bond (apply_bonds) keeps the feelings it gave them.
                "UPDATE npc_minds SET personality = ?2, goals = ?3,
                     trust = CASE WHEN bond IN ('', 'kept') THEN ?4 ELSE trust END,
                     affection = CASE WHEN bond IN ('', 'kept') THEN ?5 ELSE affection END,
                     fear = CASE WHEN bond IN ('', 'kept') THEN ?6 ELSE fear END
                 WHERE entity_id = ?1",
                params![id, personality, goals_json(&goals), t, a, f],
            )
            .map_err(err)?;
        Ok(())
    }

    /// Gives a mind to people the Codex describes who don't have one yet (someone the story
    /// brought in by name, not the Cartographer): who they are comes from their entry. Playtest
    /// 3's Bruna Hallow, the card's strong character, was met through the narration and never
    /// had a mind, so nothing she felt was kept and the trust milestone could never come.
    /// `entries` are (keywords, description). Returns how many got one.
    pub fn minds_from_codex(&self, entries: &[(String, String)]) -> Result<usize> {
        // (id, name, has a mind of its own already). Someone the Cartographer made with a name
        // before the Codex was read (playtest 4's Maud Sandever) keeps how they feel but takes
        // who they are from their entry, once: a meta mark says it's done.
        let people: Vec<(i64, String, bool)> = {
            let mut stmt = self
                .db
                .prepare(
                    "SELECT e.id, e.name, (m.entity_id IS NOT NULL AND m.personality <> '' AND m.personality NOT LIKE 'As first seen:%') FROM entities e
                     LEFT JOIN npc_minds m ON m.entity_id = e.id
                     WHERE e.kind = 'npc' AND e.alive = 1 AND NOT EXISTS (SELECT 1 FROM meta WHERE key = 'codex_mind:' || e.id)",
                )
                .map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
            rows.filter_map(|r| r.ok()).collect()
        };
        let mut n = 0;
        for (id, name, minded) in people {
            let full = super::build::simplify(&name);
            if full.len() < 3 {
                continue;
            }
            let entry = entries.iter().find(|(keys, _)| keys.split(',').map(super::build::simplify).any(|k| !k.is_empty() && (k == full || (k.len() >= 4 && full.split(' ').next() == Some(k.as_str())))));
            let Some((_, about)) = entry else { continue };
            if about.trim().is_empty() {
                continue;
            }
            if minded {
                let personality = tidy(about, 200);
                self.db.execute("UPDATE npc_minds SET personality = ?2 WHERE entity_id = ?1", params![id, personality]).map_err(err)?;
            } else {
                self.db.execute("INSERT OR IGNORE INTO npc_minds (entity_id) VALUES (?1)", params![id]).map_err(err)?;
                let attitude: String = self.db.query_row("SELECT attitude FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                self.seed_mind(id, about, &[], &attitude)?;
            }
            self.db.execute("UPDATE entities SET important = 1 WHERE id = ?1", params![id]).map_err(err)?;
            self.set_meta(&format!("codex_mind:{id}"), "1")?;
            n += 1;
        }
        Ok(n)
    }

    /// Gives the people a story's cards name their bond with the player (BONDS), read from the
    /// cards: each wanted bond is (names it goes by, bond). Given once, to someone who has no
    /// bond yet (people met in saves from before bonds keep how they feel). Not journaled: it's
    /// where they start, like a place's people. Returns who got one, as "name bond".
    pub fn apply_bonds(&self, wanted: &[(Vec<String>, String)]) -> Result<Vec<String>> {
        let people: Vec<(i64, String, String, bool)> = {
            let mut stmt = self
                .db
                .prepare("SELECT e.id, e.name, COALESCE(m.bond, ''), e.hostile FROM entities e LEFT JOIN npc_minds m ON m.entity_id = e.id WHERE e.kind = 'npc' AND e.alive = 1")
                .map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0))).map_err(err)?;
            rows.filter_map(|r| r.ok()).collect()
        };
        let mut out = Vec::new();
        for (id, name, current, hostile) in people {
            if !current.is_empty() {
                continue;
            }
            let Some((_, bond)) = wanted.iter().find(|(names, _)| names.iter().any(|n| same_person(n, &name))) else { continue };
            let Some((t, a, f)) = bond_feelings(bond) else { continue };
            let mark = format!("read:{bond}");
            self.db.execute("INSERT OR IGNORE INTO npc_minds (entity_id) VALUES (?1)", params![id]).map_err(err)?;
            self.db
                .execute(
                    "UPDATE npc_minds SET trust = ?2, affection = ?3, fear = ?4, attitude = ?5, bond = ?6 WHERE entity_id = ?1",
                    params![id, t, a, f, attitude_word(t, a, f, hostile), mark],
                )
                .map_err(err)?;
            self.db.execute("UPDATE entities SET important = 1 WHERE id = ?1", params![id]).map_err(err)?;
            out.push(format!("{name} {bond}"));
        }
        Ok(out)
    }

    pub fn is_minded(&self, id: i64) -> Result<bool> {
        Ok(self
            .db
            .query_row("SELECT personality <> '' FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get::<_, bool>(0))
            .optional()
            .map_err(err)?
            .unwrap_or(false))
    }

    /// What a player's nudge says people now mean to do and feel toward the player character
    /// (ai/nudge.rs), for those with a mind: their intent, and a shift in their feelings
    /// (`feeling`, one of nudge::FEELINGS). It's the player's word, so the Performer's caps and
    /// the day's warming limit don't hold it back; the Performer carries on from it after the
    /// reply. Call with the turn set, so deleting the message takes it back. Returns how many
    /// people it reached.
    pub fn set_aims(&self, aims: &[(i64, String, String)]) -> Result<usize> {
        let mut n = 0;
        for (id, intent, feeling) in aims {
            let Some(m) = self.mind(*id)? else { continue };
            let (dt, da, df) = match feeling.as_str() {
                "warmer" => (2, 2, 0),
                "much warmer" => (5, 5, 0),
                "colder" => (-2, -2, 0),
                "much colder" => (-5, -5, 0),
                "afraid" => (0, 0, 4),
                "at ease" => (0, 0, -4),
                _ => (0, 0, 0),
            };
            let intent = tidy(intent, 160);
            // The player's word starts a plan afresh, even one already being kept to.
            let kept = format!("plan_kept:{id}");
            if !intent.is_empty() && self.meta(&kept)?.is_some() {
                self.set_meta(&kept, "")?;
            }
            let t = (m.trust + dt).clamp(-FEELING_MAX, FEELING_MAX);
            let a = (m.affection + da).clamp(-FEELING_MAX, FEELING_MAX);
            let f = (m.fear + df).clamp(0, FEELING_MAX);
            let hostile: bool = self.db.query_row("SELECT hostile FROM entities WHERE id = ?1", params![id], |x| x.get(0)).map_err(err)?;
            n += self
                .db
                .execute(
                    "UPDATE npc_minds SET trust = ?2, affection = ?3, fear = ?4, intent = ?5, attitude = ?6 WHERE entity_id = ?1 AND personality <> ''",
                    params![id, t, a, f, if intent.is_empty() { m.intent } else { intent }, attitude_word(t, a, f, hostile)],
                )
                .map_err(err)?;
        }
        Ok(n)
    }

    /// The living people with a mind at a place: (id, name).
    pub fn minded_at(&self, loc: i64) -> Result<Vec<(i64, String)>> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT e.id, e.name FROM entities e JOIN npc_minds m ON m.entity_id = e.id WHERE e.location_id = ?1 AND e.alive = 1 AND e.health > 5 AND e.kind = 'npc' AND m.personality <> '' ORDER BY e.id")
            .map_err(err)?;
        let rows = stmt.query_map(params![loc], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// The Performer's <cast>: each character as data, feelings as words. `away` adds how long
    /// each has been out of the player's sight (for <offscreen>).
    pub fn cast_block(&self, ids: &[i64], player: &str, away: bool) -> Result<String> {
        self.cast_lines(ids, player, away, true)
    }

    /// The same for one person about to react, without what they last felt and meant to do. Shown
    /// under the names of the very fields it was to fill, the model gave both back word for word
    /// every turn (friend's logs, Dec 2026): the storyteller heard one mood and one plan for six
    /// replies running. How they feel about the player is still there, and so is the plan, in
    /// words of its own (plan_block).
    pub(super) fn react_block(&self, id: i64, player: &str) -> Result<String> {
        self.cast_lines(&[id], player, false, false)
    }

    /// What someone about to react meant to do before this, as <plan>, or nothing: no plan, or
    /// one they've already given back unchanged so often that its moment is surely gone. One they
    /// hide from the player is never let go of that way.
    pub(super) fn plan_block(&self, id: i64) -> Result<String> {
        let Some(m) = self.mind(id)?.filter(|m| !m.intent.is_empty()) else { return Ok(String::new()) };
        if !m.deceiving && self.plan_repeats(id, &m.intent)? >= PLAN_REPEATS {
            return Ok(String::new());
        }
        Ok(format!("\n<plan>{}</plan>", m.intent.replace(['<', '>'], " ")))
    }

    /// Whether life has them there for good (`momentary`), whoever wrote the words: the
    /// Cartographer's "working at the loom" is only a moment.
    fn lasting(&self, id: i64, activity: &str) -> Result<bool> {
        Ok(!momentary(activity)
            && self
                .db
                .prepare_cached("SELECT 1 FROM party WHERE entity_id=?1 UNION ALL SELECT 1 FROM errands WHERE agent_id=?1 AND status IN('out','held') UNION ALL SELECT 1 FROM jobs WHERE worker_id=?1 AND status='active'")
                .map_err(err)?
                .exists([id])
                .map_err(err)?)
    }

    /// What someone was in the middle of is over once they've answered to something: a first pose
    /// was still being sent many replies after they'd left the room (friend's logs, Dec 2026). What the replies say since is where they are now.
    fn pose_over(&self, id: i64) -> Result<()> {
        let activity: Option<String> = self.db.prepare_cached("SELECT activity FROM npc_minds WHERE entity_id = ?1").map_err(err)?.query_row([id], |r| r.get(0)).optional().map_err(err)?;
        if activity.is_some_and(|a| !a.is_empty() && !self.lasting(id, &a).unwrap_or(true)) {
            self.db.execute("UPDATE npc_minds SET activity = '' WHERE entity_id = ?1", [id]).map_err(err)?;
        }
        Ok(())
    }

    /// What someone is doing, for an arrival: nothing when the storyteller was already told it on
    /// an earlier one (`poses_told`). A routine keeps its own hours, so it always counts.
    pub(super) fn doing_now(&self, id: i64) -> Result<String> {
        let found: Option<(String, String)> = self
            .db
            .prepare_cached("SELECT doing, activity FROM current_minds WHERE entity_id = ?1")
            .map_err(err)?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(err)?;
        let Some((doing, activity)) = found else { return Ok(String::new()) };
        let told = doing == activity && self.meta(&format!("pose_told:{id}"))? == Some(format!("{:x}", fnv(&doing))) && !self.lasting(id, &doing)?;
        Ok(if told { String::new() } else { doing })
    }

    /// Marks what the people here are doing as told. Call after the arrival's note is written,
    /// with the turn set.
    pub(crate) fn poses_told(&self, loc: i64) -> Result<()> {
        let mut stmt = self.db.prepare_cached("SELECT m.entity_id, m.activity FROM npc_minds m JOIN entities e ON e.id = m.entity_id WHERE e.location_id = ?1 AND m.activity <> ''").map_err(err)?;
        let here: Vec<(i64, String)> = stmt.query_map([loc], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)?;
        for (id, activity) in here {
            // Someone out of sight, or on a routine just then, hasn't been told of.
            let routine: bool = self.db.prepare_cached("SELECT doing <> activity FROM current_minds WHERE entity_id = ?1").map_err(err)?.query_row([id], |r| r.get(0)).map_err(err)?;
            if routine || self.knowledge("entity", id)?.is_none_or(|k| k == super::fog::SENSED) {
                continue;
            }
            self.set_meta(&format!("pose_told:{id}"), &format!("{:x}", fnv(&activity)))?;
        }
        Ok(())
    }

    /// How many reactions in a row gave this plan back as it was.
    fn plan_repeats(&self, id: i64, intent: &str) -> Result<u32> {
        let kept = self.meta(&format!("plan_kept:{id}"))?.unwrap_or_default();
        let (plan, times) = kept.split_once(',').unwrap_or_default();
        Ok(if plan == plan_mark(intent) { times.parse().unwrap_or(0) } else { 0 })
    }

    fn cast_lines(&self, ids: &[i64], player: &str, away: bool, inner: bool) -> Result<String> {
        let now = self.now()?;
        let mut out = String::from("<cast>\n");
        for &id in ids {
            let Some(m) = self.mind(id)? else { continue };
            let gone = if away { format!(" away=\"{}\"", span(now - m.updated_at)) } else { String::new() };
            out += &format!("<character id=\"{id}\" name=\"{}\"{gone}>\n", m.name.replace('"', "'"));
            out += &format!("Personality: {}\n", m.personality);
            out += &format!("Goals: {}\n", if m.goals.is_empty() { "none of note".to_string() } else { goals_text(&m.goals) });
            if !m.activity.is_empty() {
                out += &format!("Doing: {}\n", m.activity);
            }
            if let Some(s) = self.standing_line(id, player)? {
                out += &format!("With {player}: {s}\n");
            }
            out += &format!("Toward {player}: {} them, {} them, {} them.\n", trust_word(m.trust), affection_word(m.affection), fear_word(m.fear));
            if inner && !m.thoughts.is_empty() {
                out += &format!("Feels: {}\n", m.thoughts);
            }
            if inner && !m.intent.is_empty() {
                out += &format!("Intends: {}\n", m.intent);
            }
            let mem = self.memories_of(id, MEMORIES_SHOWN)?;
            out += &format!("Remembers: {}\n", if mem.is_empty() { format!("nothing about {player} yet") } else { mem.join(" ") });
            if let Some(pid) = self.player()? {
                let knows = self.knows_lines(id, pid, 4)?;
                out += &format!("Knows about {player}: {}\n", if knows.is_empty() { "nothing beyond their own dealings".to_string() } else { knows.join("; ") });
            }
            let rel = self.relations_of(id)?;
            if !rel.is_empty() {
                out += &format!("Relationships: {}\n", rel.join("; "));
            }
            out += "</character>\n";
        }
        out += "</cast>";
        Ok(out)
    }

    pub(crate) fn commit_reactions(&self, jobs: &[(Reaction, Vec<i64>)], marker: &str, variant: &str) -> Result<usize> {
        let tx = self.tx()?;
        if self.meta(marker)?.as_deref() == Some(variant) {
            return Ok(0);
        }
        let mut n = 0;
        for (r, peers) in jobs {
            let mut allowed = vec![r.id];
            allowed.extend(peers);
            n += self.apply_reactions(std::slice::from_ref(r), &allowed)?;
        }
        self.set_meta(marker, variant)?;
        tx.commit().map_err(err)?;
        Ok(n)
    }

    /// Applies the Performer's reactions, capped (see the module notes). Ids it wasn't shown
    /// are ignored. Journaled like any change: call with the turn set. Returns how many changed.
    pub fn apply_reactions(&self, reactions: &[Reaction], allowed: &[i64]) -> Result<usize> {
        let now = self.now()?;
        let player = self.player()?;
        let mut done = HashSet::new();
        for r in reactions.iter().filter(|r| allowed.contains(&r.id)) {
            if !done.insert(r.id) {
                continue;
            }
            let Some(m) = self.mind(r.id)? else { continue };
            let hostile: bool = self.db.query_row("SELECT hostile FROM entities WHERE id = ?1", params![r.id], |x| x.get(0)).map_err(err)?;
            // What they've warmed already today: "day,trust,affection".
            let key = format!("warm:{}", r.id);
            let today = now.div_euclid(DAY);
            let (mut wt, mut wa) = match self.meta(&key)?.map(|v| v.split(',').map(|x| x.parse::<i64>().unwrap_or(0)).collect::<Vec<_>>()) {
                Some(v) if v.len() == 3 && v[0] == today => (v[1] as i32, v[2] as i32),
                _ => (0, 0),
            };
            let warm = |shift: i32, used: &mut i32| {
                if shift <= 0 {
                    return shift;
                }
                let s = shift.min((WARM_PER_DAY - *used).max(0));
                *used += s;
                s
            };
            let t = (m.trust + warm(allowed_shift(m.trust, r.trust), &mut wt)).clamp(-FEELING_MAX, FEELING_MAX);
            let a = (m.affection + warm(allowed_shift(m.affection, r.affection), &mut wa)).clamp(-FEELING_MAX, FEELING_MAX);
            if wt > 0 || wa > 0 {
                self.set_meta(&key, &format!("{today},{wt},{wa}"))?;
            }
            let f = (m.fear + allowed_shift(m.fear, r.fear)).clamp(0, FEELING_MAX);
            let feels = tidy(&r.feels, 200);
            let intent = tidy(&r.intent, 160);
            if !intent.is_empty() && plan_mark(&intent) == plan_mark(&m.intent) {
                let times = self.plan_repeats(r.id, &m.intent)? + 1;
                self.set_meta(&format!("plan_kept:{}", r.id), &format!("{},{times}", plan_mark(&intent)))?;
            }
            // Felt again in the same words, it lasts on from now.
            if !feels.is_empty() {
                self.episode(r.id, "emotion", "mood", &feels, false, Some(now + 180))?;
            }
            if let Some(p) = player && !r.peer_only {
                let facet = match r.facet.as_str() {
                    "familiarity" | "respect" | "attraction" | "resentment" | "obligation" | "vulnerability" | "repair" | "boundary" => r.facet.as_str(),
                    _ => "",
                };
                let why = tidy(&r.why, 100);
                if !why.is_empty() && (!facet.is_empty() || (t,a,f) != (m.trust,m.affection,m.fear)) {
                    let detail = format!("{facet} (trust {:+}, affection {:+}, fear {:+}) — {why}", t-m.trust, a-m.affection, f-m.fear);
                    self.episode(r.id, "bond", &p.to_string(), detail.trim(), false, None)?;
                }
            }
            self.db
                .execute(
                    "UPDATE npc_minds SET trust = ?2, affection = ?3, fear = ?4, thoughts = ?5, intent = ?6, attitude = ?7, updated_at = ?8, deceiving = ?9 WHERE entity_id = ?1",
                    params![
                        r.id,
                        t,
                        a,
                        f,
                        if feels.is_empty() { m.thoughts } else { feels },
                        if intent.is_empty() { m.intent } else { intent },
                        attitude_word(t, a, f, hostile),
                        now,
                        if r.peer_only { m.deceiving } else { r.deceiving }
                    ],
                )
                .map_err(err)?;
            self.pose_over(r.id)?;
            // Only attributed dialogue and observed events enter long-term evidence.
            if let Some(p) = player {
                self.act_on_secret(r.id, p, &r.secret)?;
            }
            for o in r.others.iter().filter(|o| o.id != r.id && allowed.contains(&o.id)) {
                let feels = tidy(&o.feels, 40);
                if !feels.is_empty() {
                    self.episode(r.id, "bond", &o.id.to_string(), &feels, false, None)?;
                    self.db
                        .execute("INSERT INTO relationships (a, b, state) VALUES (?1, ?2, ?3) ON CONFLICT(a, b) DO UPDATE SET state = excluded.state", params![r.id, o.id, feels])
                        .map_err(err)?;
                }
            }
        }
        Ok(done.len())
    }

    fn person_line(&self, id: i64, player_id: i64, player: &str) -> Result<Option<String>> {
        let Some(m) = self.mind(id)? else { return Ok(None) };
        let mut line = format!("{}: {} {player}, {} {player}, {} {player}.", m.name, trust_word(m.trust), affection_word(m.affection), fear_word(m.fear));
        if !m.goals.is_empty() {
            line += &format!(" Wants: {}.", goals_text(&m.goals));
        }
        if !m.thoughts.is_empty() {
            line += &format!(" Feels: {}", m.thoughts);
            if !line.ends_with(['.', '!', '?']) {
                line.push('.');
            }
        }
        if !m.intent.is_empty() {
            line += &format!(" Intends: {}", m.intent);
            if !line.ends_with(['.', '!', '?']) {
                line.push('.');
            }
        }
        let mem = self.memories_of(id, MEMORIES_NOTED)?;
        if !mem.is_empty() {
            line += &format!(" Remembers: {}", mem.join(" "));
            if !line.ends_with(['.', '!', '?']) {
                line.push('.');
            }
        }
        let relationships = self.relations_of(id)?;
        if !relationships.is_empty() {
            line += &format!(" Relationships: {}.", relationships.join("; "));
        }
        let knows = self.knows_lines(id, player_id, 3)?;
        line += &format!(" Knows about {player}: {}.", if knows.is_empty() { "only their own dealings with them".to_string() } else { knows.join("; ") });
        if m.deceiving {
            line += &format!(" Means to mislead {player}.");
        }
        if let Some(s) = self.standing_line(id, player)? {
            line += &format!(" {s}");
        }
        Ok(Some(line))
    }

    /// One listener's evidence. The caller supplies only words delivered to that
    /// listener. Never use unfiltered recent memories to fill a gap in a question.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn speaker_view(&self, person:(i64,&str), player:&str, query:&str, turn:&str, question:bool, recent:bool, semantic:Option<(&[f32],f32)>) -> Result<String> {
        let (id,name)=person;
        let Some(m) = self.mind(id)? else { return Ok(String::new()) };
        let rel = self.relations_of(id)?.join("; ");
        let mut line = format!("{} toward {player}: {}, {}, {}.",name,trust_word(m.trust),affection_word(m.affection),fear_word(m.fear));
        if !rel.is_empty(){line+=&format!(" Other relationships: {}.",rel.trim_end_matches('.'))}
        // Allow only speech descriptors, never biography or a private goal,
        // to travel with a speaker into an isolated dialogue request.
        let traits = ["terse", "formal", "soft-spoken", "blunt", "wry", "reserved", "polite", "hesitant", "sarcastic", "plainspoken", "playful", "softly"];
        let voice = traits.iter().filter(|word| super::words::affirms(&m.personality, &[*word])).copied().take(2).collect::<Vec<_>>();
        if !voice.is_empty() { line += &format!(" Voice: {}.", voice.join(", ")); }
        let mut evidence=self.earlier_evidence(id,name,query,turn,"")?;
        if question && let Some((q,threshold))=semantic {
            for related in self.semantic_evidence(id,turn,q,threshold)? {
                if !evidence.contains(&related){evidence.push(related);}
            }
            evidence.sort_by_key(|s| s.split_once(" — ").and_then(|(stamp,_)|stamp.split_once(", ")).map(|(d,t)|(d.trim_start_matches("Day ").parse::<i64>().unwrap_or(0),t.to_string())));
        }
        let aloud = if question { self.aloud_evidence(id,name,query,turn)? } else { Vec::new() };
        if question {
            let reports_only = !evidence.is_empty() && evidence.iter().all(|s| s.contains(" — Heard ") || s.contains(" — Told (claim):"));
            let player_reports = evidence.iter().filter(|s| s.contains(&format!(" — Heard {player} say (claim):"))).count();
            let rule = if evidence.is_empty() && !aloud.is_empty() {
                format!("{name} was there for the talk listed below and can repeat it, naming who said it. Lines {name} said are their own words. If the talk does not hold the answer, leave them uncertain.")
            } else if evidence.is_empty() {
                format!("{name} has no recorded answer. Leave them uncertain unless this scene directly showed them the answer.")
            } else if reports_only {
                let source = if player_reports == evidence.len() {
                    format!("{player}, the person asking, is the sole source. In the first line of dialogue have {name} explicitly remind {player} that {player} told them this.")
                } else {
                    "Attribute each report to its recorded speaker when known.".to_string()
                };
                format!("{name} has only secondhand reports here. {source} No personal sighting, visit or physical contact is established.")
            } else if evidence.iter().any(|e| ["sees", "saw", "watches", "watched", "witnesses", "witnessed"].iter()
                .any(|v| e.contains(&format!(" — Witnessed: {name} {v} {player} ")))) {
                format!("{player} performed the witnessed action. {name} only watched. In dialogue {name} addresses {player} as you. Have {name} say they saw {player} do it, then distinguish any later claims. Leave disagreements unresolved. Give at most one short statement per relevant record. Stop the account at the last record. Nothing else about the past is known, including surrounding objects, circumstances and what happened afterward.")
            } else {
                format!("Have {name} distinguish what they witnessed from what they were told. If accounts differ, acknowledge that uncertainty.")
            };
            if !aloud.is_empty() {
                evidence.push(format!("Talk {name} was there for, oldest first:\n{}", aloud.join("\n")));
            }
            evidence.push(format!("{rule} Answer briefly in dialogue. Keep past details strictly to these records. Remain in the current scene. A remembered place is never a change of scene."));
        } else if evidence.is_empty() && recent {
            evidence=self.memories_of(id,2)?;
            if let Some(pid)=self.player()? {evidence.extend(self.knows_lines(id,pid,1)?);}
        }
        let text = format!("{line}\n{}",evidence.join("\n")).replace('<',"‹").replace('>',"›");
        let row = format!("<view id=\"{id}\">\n{text}\n</view>\n");
        Ok(row)
    }

    /// The shared scene gets demeanor, never the personal testimony, goals,
    /// relationship notes or inner monologues used by isolated requests.
    pub(crate) fn public_cast(&self)->Result<String> {
        let Some(pid)=self.player()? else {return Ok(String::new())};
        let Some(loc)=self.entity_location(pid)? else {return Ok(String::new())};
        let disguised=self.disguise()?.is_some();
        let mut out=String::from("<view>Only people present within earshot at the time heard public speech. Being here now proves no past knowledge. Only named witnesses know an observation. Treat private exchanges as inaudible. Do not supply missing dialogue, motives or past events. If nobody has evidence, leave the answer open.\n");
        for (id,name) in self.minded_at(loc)?.into_iter().take(12) {
            if self.knowledge("entity",id)?.is_none_or(|k| k==SENSED) {continue}
            let Some(m)=self.mind(id)? else {continue};
            let name=super::perceptions::excerpt(&name);
            if disguised {out+=&format!("{name} is here.\n");}
            else {out+=&format!("{name} toward the player: {}, {}, {}.\n",trust_word(m.trust),affection_word(m.affection),fear_word(m.fear));}
        }
        out+="</view>";
        Ok(out)
    }

    /// Re-anchor active speakers after a window cut or a long absence. A shared
    /// narrator may know the whole story, but each row belongs to one person.
    pub(crate) fn viewpoints(&self, player: &str, query: &str, cues: &[String], turn: &str) -> Result<String> {
        self.viewpoints_for(player,query,cues,turn,None)
    }
    pub(crate) fn viewpoints_for(&self, player: &str, query: &str, cues: &[String], turn: &str, semantic:Option<(&[f32],f32)>) -> Result<String> {
        let Some(pid) = self.player()? else {return Ok(String::new())};
        let Some(loc) = self.entity_location(pid)? else {return Ok(String::new())};
        let mut people = self.minded_at(loc)?;
        let listener = self.focus_listener(query, cues)?;
        if listener.is_none() && super::speech::dialogue_question(query) {
            return Ok("<view>No single listener is established. Keep private knowledge out of the reply. Respond to the visible moment in character. Clarify the listener only if an answer requires a specific witness.</view>\n".into());
        }
        if let Some(listener) = listener {
            people.retain(|(id,_)| *id == listener);
        }
        let focus = |name: &str| mentioned(query,name) || cues.iter().any(|c| mentioned(c,name));
        people.sort_by_key(|(_,name)| !focus(name));
        let mut block = String::new();
        let mut count = 0;
        for (id,name) in people {
            if self.knowledge("entity",id)?.is_none_or(|k| k==SENSED) {continue}
            let question = listener.is_some() && (query.contains('?') || query.to_lowercase().starts_with("i ask "));
            let row = self.speaker_view((id,&name),player,query,turn,question,focus(&name) || count==0,semantic.filter(|_|listener==Some(id)))?;
            // Never discard the selected witness and fall through to a
            // transcript containing other characters' private knowledge.
            if listener.is_none() && block.len()+row.len()>4200 { continue }
            block+=&row;
            count+=1;
            if count==6 {break}
        }
        Ok(block)
    }

    /// The narrator's <people>: for each person with a mind here whom the player has noticed,
    /// how they feel about the player, what they want, feel and intend, what they remember. Only
    /// people whose inner state changed since the narrator was last told, so a quiet turn adds
    /// nothing. Someone who means to mislead the player is marked so the narrator plays the lie
    /// well; seeing through it is the player's job, never a roll. Call with the turn set: what
    /// was told is journaled with it.
    pub fn people_note(&self, loc: i64, player_id: i64, player: &str) -> Result<Option<String>> {
        self.people_for(loc, player_id, player, None)
    }

    pub(crate) fn people_for(&self, loc: i64, player_id: i64, player: &str, focus: Option<i64>) -> Result<Option<String>> {
        let mut lines = Vec::new();
        for (id, _) in self.minded_at(loc)? {
            if focus.is_some_and(|speaker| speaker!=id) {continue}
            if self.knowledge("entity", id)?.is_none_or(|k| k == SENSED) {
                continue;
            }
            let Some(line) = self.person_line(id, player_id, player)? else { continue };
            let key = format!("shown_mind:{id}");
            let stamp = format!("{:x}", fnv(&line));
            if self.meta(&key)?.as_deref() == Some(stamp.as_str()) {
                continue;
            }
            self.set_meta(&key, &stamp)?;
            lines.push(line);
        }
        Ok((!lines.is_empty()).then(|| format!("<people>\n{}\n</people>", lines.join("\n"))))
    }

    /// People the player has dealt with, out of sight for at least a day of story time, who are
    /// due an offscreen update. Never anyone where the player is.
    pub fn offscreen_due(&self, player_loc: Option<i64>, limit: usize) -> Result<Vec<i64>> {
        let now = self.now()?;
        let mut stmt = self
            .db
            .prepare(
                "SELECT e.id FROM entities e JOIN npc_minds m ON m.entity_id = e.id
                 WHERE e.alive = 1 AND e.kind = 'npc' AND m.personality <> '' AND m.updated_at > 0 AND m.updated_at <= ?1
                 AND (e.location_id IS NULL OR e.location_id <> ?2)
                 AND e.id NOT IN (SELECT entity_id FROM party) AND e.id NOT IN (SELECT agent_id FROM errands WHERE status IN ('out', 'held'))
                 AND e.id NOT IN (SELECT worker_id FROM jobs WHERE status = 'active')
                 AND NOT EXISTS (SELECT 1 FROM episodes x WHERE x.actor=e.id AND x.kind='routine' AND x.subject='activity'
                    AND x.place=e.location_id AND x.until_at>?4)
                 ORDER BY m.updated_at, e.id LIMIT ?3",
            )
            .map_err(err)?;
        let rows = stmt.query_map(params![now - DAY, player_loc.unwrap_or(-1), limit as i64, now], |r| r.get(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Where these people could plausibly have gone: where they are, what that's part of, the
    /// places next to it and their home. As <places> plus the ids allowed.
    pub fn offscreen_places(&self, ids: &[i64], player_loc: Option<i64>) -> Result<(String, Vec<i64>)> {
        let mut places: Vec<i64> = Vec::new();
        let add = |p: Option<i64>, places: &mut Vec<i64>| {
            if let Some(p) = p.filter(|p| Some(*p) != player_loc && !places.contains(p)) {
                places.push(p);
            }
        };
        for &id in ids {
            let (loc, home): (Option<i64>, Option<i64>) = self
                .db
                .query_row("SELECT e.location_id, m.home_id FROM entities e JOIN npc_minds m ON m.entity_id = e.id WHERE e.id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(err)?;
            add(loc, &mut places);
            if let (Some(l),Some(h)) = (loc,home) && self.can_cross(l,h)? { add(home, &mut places); }
            if let Some(l) = loc {
                let parent: Option<i64> = self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![l], |r| r.get(0)).optional().map_err(err)?.flatten();
                if let Some(p) = parent && self.can_cross(l,p)? { add(parent, &mut places); }
                let mut stmt = self.db.prepare("SELECT CASE WHEN a = ?1 THEN b ELSE a END FROM routes WHERE blocked=0 AND requires IS NULL AND concealment=0 AND (a=?1 OR (b=?1 AND one_way=0)) LIMIT 8").map_err(err)?;
                let next: Vec<i64> = stmt.query_map(params![l], |r| r.get(0)).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
                for n in next {
                    add(Some(n), &mut places);
                }
            }
        }
        places.truncate(16);
        let mut block = String::from("<places>\n");
        for &p in &places {
            let (name, kind): (String, String) = self.db.query_row("SELECT name, kind FROM locations WHERE id = ?1", params![p], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            block += &format!("<place id=\"{p}\" name=\"{}\" kind=\"{kind}\"/>\n", name.replace('"', "'"));
        }
        block += "</places>";
        Ok((block, places))
    }

    /// Applies what people did while away. Only ids and places they were shown, never into the
    /// player's place. Returns how many changed.
    pub fn apply_offscreen(&self, outs: &[Offscreen], allowed: &[i64], places: &[i64], player_loc: Option<i64>) -> Result<usize> {
        let now = self.now()?;
        let mut done = HashSet::new();
        for o in outs.iter().filter(|o| allowed.contains(&o.id)) {
            if !done.insert(o.id) {
                continue;
            }
            let Some(m) = self.mind(o.id)? else { continue };
            if self.state_detail(o.id,"routine","activity")?.is_some()
                || self.entity_location(o.id)?.is_some_and(|l|Some(l)==player_loc)
                || self.db.prepare_cached("SELECT 1 FROM party WHERE entity_id=?1 UNION ALL SELECT 1 FROM errands WHERE agent_id=?1 AND status IN('out','held') UNION ALL SELECT 1 FROM jobs WHERE worker_id=?1 AND status='active'").map_err(err)?.exists([o.id]).map_err(err)? {
                continue;
            }
            let mut goals = m.goals.clone();
            if let Some(g) = goals.iter_mut().find(|(_, s)| s != "done" && s != "abandoned") {
                match o.goal.as_str() {
                    "advanced" => g.1 = "advancing".into(),
                    "setback" => g.1 = "setback".into(),
                    "done" => g.1 = "done".into(),
                    "abandoned" => g.1 = "abandoned".into(),
                    _ => {}
                }
            }
            let did = tidy(&o.did, 240);
            let intent = tidy(&o.intent, 160);
            self.db
                .execute(
                    "UPDATE npc_minds SET goals = ?2, activity = ?3, intent = ?4, updated_at = ?5 WHERE entity_id = ?1",
                    params![o.id, goals_json(&goals), if did.is_empty() { m.activity } else { did }, if intent.is_empty() { m.intent } else { intent }, now],
                )
                .map_err(err)?;
            if let Some(p) = o.moved_to.filter(|p| places.contains(p) && Some(*p) != player_loc)
                && let Some(from) = self.entity_location(o.id)? && Some(from) != player_loc && self.can_cross(from,p)? {
                self.db.execute("UPDATE entities SET location_id = ?2 WHERE id = ?1", params![o.id, p]).map_err(err)?;
            }
            if let Some(pl) = self.player()? {
                self.act_on_secret(o.id, pl, &o.secret)?;
            }
        }
        Ok(done.len())
    }
}

/// FNV-1a, stable across Rust versions (saved to the world).
fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_note_cut_off_at_its_limit_ends_on_whole_words() {
        let feels = "Kaito is watching Wren very carefully right now, because the way she's handling it tells him a lot, and he isn't sure whether he likes what he\u{2019}";
        let t = super::tidy(feels, feels.chars().count());
        assert_eq!(t, "Kaito is watching Wren very carefully right now, because the way she's handling it tells him a lot, and he isn't sure whether he likes what", "{t}");
        // A whole sentence wins when it keeps most of the note.
        let two = "She clocks the captain at once and files it away. Now she wonders about the coin she'll spend";
        assert_eq!(super::tidy(two, two.chars().count()), "She clocks the captain at once and files it away.");
        let escaped = "She needs to know whether she's being watched for\\";
        assert_eq!(super::tidy(escaped, escaped.chars().count()), "She needs to know whether she's being watched");
        assert_eq!(super::tidy("Short and done.", 200), "Short and done.");
        assert_eq!(super::tidy("Exactly at the cap.", 19), "Exactly at the cap.");
    }

    use super::*;
    use crate::world::fog::KNOWN;

    #[test]
    fn the_codex_says_who_a_named_person_is_even_after_the_cartographer_did() {
        let (w, town, _, oda) = town();
        w.db.execute("UPDATE npc_minds SET trust = 7 WHERE entity_id = ?1", params![oda]).unwrap();
        let maud = w.add_entity("npc", "Maud Sandever", Some(town), 3).unwrap();
        let codex = vec![("Oda, the landlady".to_string(), "Oda keeps the Lantern; she trusts nobody until they pay twice.".to_string()), ("Maud".to_string(), "Maud Sandever, salvage boss, reads tides and people alike.".to_string())];
        assert_eq!(w.minds_from_codex(&codex).unwrap(), 2);
        let personality = |id: i64| w.db.query_row("SELECT personality FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get::<_, String>(0)).unwrap();
        assert!(personality(oda).starts_with("Oda keeps the Lantern"), "the entry replaces the Cartographer's sketch");
        let trust: f64 = w.db.query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![oda], |r| r.get(0)).unwrap();
        assert_eq!(trust, 7.0, "how she feels is kept");
        assert!(personality(maud).starts_with("Maud Sandever, salvage boss"));
        w.db.execute("UPDATE npc_minds SET personality = 'Changed by the story.' WHERE entity_id = ?1", params![oda]).unwrap();
        assert_eq!(w.minds_from_codex(&codex).unwrap(), 0, "once only");
        assert_eq!(personality(oda), "Changed by the story.");
    }

    #[test]
    fn the_cards_make_a_lover_or_a_nemesis_and_the_story_moves_them_from_there() {
        let (w, town, _, oda) = town();
        let maddy = w.add_entity("npc", "Maddy Hale", Some(town), 2).unwrap();
        let feel = |id: i64| w.db.query_row("SELECT trust, affection, fear, attitude, bond FROM npc_minds WHERE entity_id = ?1", params![id], |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i32>(1)?, r.get::<_, i32>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?))).unwrap();
        // A card's own name finds the person by first name.
        let lover = vec![(vec!["Maddy".to_string()], "lover".to_string())];
        assert_eq!(w.apply_bonds(&lover).unwrap(), vec!["Maddy Hale lover".to_string()]);
        assert_eq!(feel(maddy), (8, 8, 0, "warm".into(), "read:lover".into()));
        // The story moves her on, and the same read never puts her back.
        w.db.execute("UPDATE npc_minds SET trust = 1 WHERE entity_id = ?1", params![maddy]).unwrap();
        assert!(w.apply_bonds(&lover).unwrap().is_empty());
        assert_eq!(feel(maddy).0, 1);
        // Oda from an old save keeps how she feels.
        w.db.execute("UPDATE npc_minds SET bond = 'kept' WHERE entity_id = ?1", params![oda]).unwrap();
        assert!(w.apply_bonds(&[(vec!["Oda".to_string()], "friend".to_string())]).unwrap().is_empty());
        // Someone met later gets theirs when they appear.
        let bram = w.add_entity("npc", "Bram", Some(town), 2).unwrap();
        w.apply_bonds(&[(vec!["Bram".to_string()], "nemesis".to_string())]).unwrap();
        assert_eq!(feel(bram), (-9, -9, 0, "resentful".into(), "read:nemesis".into()));
        // A mind given later keeps the bond's feelings.
        w.seed_mind(bram, "Big, slow to anger.", &[], "warm").unwrap();
        assert_eq!(feel(bram).0, -9);
        assert!(!same_person("Al", "Alma"));
        assert!(same_person("the Duke", "Duke"));
    }

    fn town() -> (World, i64, i64, i64) {
        let w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Harrowmere", 2, "authored").unwrap();
        let p = w.add_entity("player", "Wren", Some(town), 2).unwrap();
        let oda = w.add_entity("npc", "Oda", Some(town), 2).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id, attitude) VALUES (?1, 'wary')", params![oda]).unwrap();
        w.seed_mind(oda, "Dry, careful, loyal to her regulars.", &["Keep the Lantern running".into()], "wary").unwrap();
        w.learn("entity", oda, KNOWN).unwrap();
        (w, town, p, oda)
    }

    fn react(id: i64, trust: i32, affection: i32, fear: i32) -> Reaction {
        Reaction { id, feels: "Something.".into(), trust, affection, fear, intent: "Watch her.".into(), ..Default::default() }
    }

    #[test]
    fn warming_up_gets_harder_souring_never_does() {
        assert_eq!(allowed_shift(0, 3), 3);
        assert_eq!(allowed_shift(5, 3), 2);
        assert_eq!(allowed_shift(8, 3), 1);
        assert_eq!(allowed_shift(8, -3), -3);
        assert_eq!(allowed_shift(0, 9), 3);
        assert_eq!(allowed_shift(0, -9), -3);
    }

    #[test]
    fn reactions_are_capped_applied_and_undone_with_their_turn() {
        let (mut w, _, _, oda) = town();
        assert_eq!(w.mind(oda).unwrap().unwrap().trust, -2, "seeded from 'wary'");
        w.set_turn("m2", "v1").unwrap();
        let r = react(oda, 3, 3, 0);
        w.record_perceptions("Oda receives payment for the tab.", None).unwrap();
        assert_eq!(w.apply_reactions(&[r, react(999, 3, 3, 3)], &[oda]).unwrap(), 1, "ids it wasn't shown are ignored");
        w.set_turn("", "").unwrap();
        let m = w.mind(oda).unwrap().unwrap();
        assert_eq!((m.trust, m.affection), (0, 2), "at most two a day");
        assert_eq!(w.memories_of(oda, 5).unwrap().len(), 1);
        w.set_turn("m3", "v1").unwrap();
        w.apply_reactions(&[react(oda, 3, 3, 0)], &[oda]).unwrap();
        w.set_turn("", "").unwrap();
        let m = w.mind(oda).unwrap().unwrap();
        assert_eq!((m.trust, m.affection), (0, 2), "and no more that day");
        let att: String = w.db.query_row("SELECT attitude FROM npc_minds WHERE entity_id = ?1", params![oda], |r| r.get(0)).unwrap();
        assert_eq!(att, "friendly");

        // Ten days of gushing moments still can't buy unconditional love any faster than this.
        for i in 0..10 {
            w.advance(DAY).unwrap();
            w.set_turn(&format!("g{i}"), "").unwrap();
            w.apply_reactions(&[react(oda, 3, 3, 0)], &[oda]).unwrap();
            w.set_turn("", "").unwrap();
        }
        let m = w.mind(oda).unwrap().unwrap();
        assert_eq!((m.trust, m.affection), (FEELING_MAX, FEELING_MAX));
        // One betrayal costs the full 3.
        w.set_turn("betray", "").unwrap();
        w.apply_reactions(&[react(oda, -3, -3, 0)], &[oda]).unwrap();
        w.set_turn("", "").unwrap();
        assert_eq!(w.mind(oda).unwrap().unwrap().trust, FEELING_MAX - 3);

        // Deleting every one of those messages puts her back exactly as she was.
        let mut turns: Vec<String> = vec!["betray".into()];
        turns.extend((0..10).rev().map(|i| format!("g{i}")));
        turns.push("m2".into());
        w.undo(&turns).unwrap();
        let m = w.mind(oda).unwrap().unwrap();
        assert_eq!((m.trust, m.affection), (-2, 0));
        assert!(w.memories_of(oda, 5).unwrap().is_empty());
    }

    #[test]
    fn the_players_word_moves_a_heart_past_the_days_limit_and_is_undone_with_its_turn() {
        let (mut w, _, _, oda) = town();
        w.set_turn("nudge", "").unwrap();
        let aims = [(oda, "Ask Wren to take her along.".to_string(), "much warmer".to_string()), (999, "Leave.".to_string(), "colder".to_string())];
        assert_eq!(w.set_aims(&aims).unwrap(), 1, "nobody without a mind");
        w.set_turn("", "").unwrap();
        let m = w.mind(oda).unwrap().unwrap();
        assert_eq!((m.trust, m.affection, m.intent.as_str()), (3, 5, "Ask Wren to take her along."));
        let att: String = w.db.query_row("SELECT attitude FROM npc_minds WHERE entity_id = ?1", params![oda], |r| r.get(0)).unwrap();
        assert_eq!(att, "warm");
        // Only a feeling: what she means to do stays as it was.
        w.set_turn("nudge2", "").unwrap();
        w.set_aims(&[(oda, String::new(), "afraid".to_string())]).unwrap();
        w.set_turn("", "").unwrap();
        let m = w.mind(oda).unwrap().unwrap();
        assert_eq!((m.fear, m.intent.as_str()), (4, "Ask Wren to take her along."));
        w.undo(&["nudge2".into(), "nudge".into()]).unwrap();
        let m = w.mind(oda).unwrap().unwrap();
        assert_eq!((m.trust, m.affection, m.fear), (-2, 0, 0));
    }

    #[test]
    fn someone_reacting_is_not_handed_their_last_answer_to_give_back() {
        let (mut w, town, p, oda) = town();
        let answer = |feels: &str, intent: &str| Reaction { feels: feels.into(), intent: intent.into(), ..react(oda, 0, 0, 0) };
        let mut turn = 0;
        let mut take = |w: &mut World, r: Reaction| {
            turn += 1;
            w.set_turn(&format!("n{turn}"), "").unwrap();
            w.apply_reactions(&[r], &[oda]).unwrap();
            w.set_turn("", "").unwrap();
        };
        take(&mut w, answer("The rain has her on edge.", "Bar the cellar door."));
        let asked = w.react_block(oda, "Wren").unwrap();
        assert!(asked.contains("Toward Wren:") && !asked.contains("on edge") && !asked.contains("Bar the cellar"), "{asked}");
        assert_eq!(w.plan_block(oda).unwrap(), "\n<plan>Bar the cellar door.</plan>");
        // Those who plan fights and days away, and the storyteller, still get both.
        assert!(w.cast_block(&[oda], "Wren", false).unwrap().contains("Feels: The rain has her on edge.\nIntends: Bar the cellar door."));
        assert!(w.people_note(town, p, "Wren").unwrap().unwrap().contains("Intends: Bar the cellar door."));

        // One with something new in it is its next step, and goes on.
        take(&mut w, answer("Wren is stalling.", "Bar the cellar door, then wake Pell."));
        assert!(w.plan_block(oda).unwrap().contains("wake Pell"));
        take(&mut w, answer("Wren is stalling.", "Bar the cellar door."));
        assert!(!w.plan_block(oda).unwrap().is_empty());
        // Given back as it was, its moment is gone: the next plan is a new one.
        take(&mut w, answer("Enough of this.", "I will bar the cellar door"));
        assert!(w.plan_block(oda).unwrap().is_empty());
        w.undo(&["n4".into()]).unwrap();
        assert!(!w.plan_block(oda).unwrap().is_empty(), "taken back with its turn");
        take(&mut w, answer("Enough of this.", "Bar the cellar door."));
        assert!(w.plan_block(oda).unwrap().is_empty());
        // The player's word starts it afresh, and a plan hidden from the player is kept.
        w.set_turn("nudge", "").unwrap();
        w.set_aims(&[(oda, "Bar the cellar door.".into(), String::new())]).unwrap();
        w.set_turn("", "").unwrap();
        assert!(!w.plan_block(oda).unwrap().is_empty());
        for _ in 0..4 {
            take(&mut w, Reaction { deceiving: true, ..answer("Wren suspects nothing.", "Bar the cellar door.") });
        }
        assert!(!w.plan_block(oda).unwrap().is_empty());
    }

    #[test]
    fn a_first_pose_ends_and_a_way_of_life_does_not() {
        let (mut w, town, _, oda) = town();
        let pose = |w: &World, words: &str| w.db.execute("UPDATE npc_minds SET activity = ?2 WHERE entity_id = ?1", params![oda, words]).unwrap();
        let (told, asked) = (|w: &World| w.scene_note(town).unwrap(), |w: &World| w.react_block(oda, "Wren").unwrap());
        pose(&w, "Shaking the rain from her coat.");
        // The arrival tells it once, and she still has it while she first answers.
        assert!(told(&w).contains("Shaking the rain") && asked(&w).contains("Doing: Shaking"));
        w.set_turn("n1", "").unwrap();
        w.poses_told(town).unwrap();
        w.set_turn("", "").unwrap();
        assert!(!told(&w).contains("Shaking the rain") && asked(&w).contains("Doing: Shaking"), "{}", told(&w));
        // Once she has answered, it's over.
        w.set_turn("n2", "").unwrap();
        w.apply_reactions(&[react(oda, 0, 0, 0)], &[oda]).unwrap();
        w.set_turn("", "").unwrap();
        assert!(!asked(&w).contains("Doing:"), "{}", asked(&w));
        w.undo(&["n2".into(), "n1".into()]).unwrap();
        assert!(told(&w).contains("Shaking the rain") && asked(&w).contains("Doing: Shaking"), "taken back with its turns");
        // Something new to be doing is told again.
        w.poses_told(town).unwrap();
        pose(&w, "Counting the takings.");
        assert!(told(&w).contains("Counting the takings"));
        // Traveling with the player lasts, however often she answers. Working a loom does not.
        w.db.execute("INSERT INTO party (entity_id, role, status, joined_at) VALUES (?1, 'companion', 'with', 0)", [oda]).unwrap();
        for (words, lasts) in [("traveling with Wren", true), ("back from an errand", false)] {
            pose(&w, words);
            w.poses_told(town).unwrap();
            w.apply_reactions(&[react(oda, 0, 0, 0)], &[oda]).unwrap();
            assert_eq!((told(&w).contains(words), asked(&w).contains(words)), (lasts, lasts), "{words}");
        }
        w.db.execute("DELETE FROM party", []).unwrap();
        pose(&w, "working at the loom");
        w.apply_reactions(&[react(oda, 0, 0, 0)], &[oda]).unwrap();
        assert!(!asked(&w).contains("loom"));
    }

    #[test]
    fn a_mood_felt_again_lasts_on() {
        let (mut w, _, _, oda) = town();
        let calm = Reaction { feels: "Glad of the quiet.".into(), ..react(oda, 0, 0, 0) };
        for turn in ["n1", "n2"] {
            w.set_turn(turn, "").unwrap();
            w.apply_reactions(std::slice::from_ref(&calm), &[oda]).unwrap();
            w.advance(120).unwrap();
            w.set_turn("", "").unwrap();
        }
        assert_eq!(w.mind(oda).unwrap().unwrap().thoughts, "Glad of the quiet.");
        w.advance(120).unwrap();
        assert!(w.mind(oda).unwrap().unwrap().thoughts.is_empty());
    }

    #[test]
    fn the_narrator_hears_about_people_only_when_something_changed() {
        let (mut w, town, p, oda) = town();
        w.set_turn("m1", "").unwrap();
        let first = w.people_note(town, p, "Wren").unwrap().unwrap();
        assert!(first.contains("Oda: is wary of Wren"));
        assert!(first.contains("Wants: Keep the Lantern running."));
        assert!(w.people_note(town, p, "Wren").unwrap().is_none(), "nothing changed");
        w.apply_reactions(&[react(oda, 3, 0, 0)], &[oda]).unwrap();
        assert!(w.people_note(town, p, "Wren").unwrap().unwrap().contains("neither trusts nor distrusts"));
        w.set_turn("", "").unwrap();
    }

    #[test]
    fn people_the_player_has_not_noticed_stay_out_of_the_note() {
        let (w, town, p, _) = town();
        let hidden = w.add_entity("npc", "Spy", Some(town), 3).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![hidden]).unwrap();
        w.seed_mind(hidden, "Patient and cruel.", &[], "").unwrap();
        let note = w.people_note(town, p, "Wren").unwrap().unwrap();
        assert!(!note.contains("Spy"));
    }

    #[test]
    fn people_live_on_while_the_player_is_away() {
        let (w, town, p, oda) = town();
        let mill = w.add_location(None, "building", "Old Mill", 1, "generated").unwrap();
        w.add_route(town, mill, "road", 2.0, 1).unwrap();
        assert!(w.offscreen_due(Some(town), 5).unwrap().is_empty(), "never dealt with the player");
        w.apply_reactions(&[react(oda, 1, 0, 0)], &[oda]).unwrap();
        assert!(w.offscreen_due(Some(town), 5).unwrap().is_empty(), "she's right here");
        w.db.execute("UPDATE entities SET location_id = ?2 WHERE id = ?1", params![p, mill]).unwrap();
        assert!(w.offscreen_due(Some(mill), 5).unwrap().is_empty(), "not a day yet");
        w.advance(3 * DAY).unwrap();
        let due = w.offscreen_due(Some(mill), 5).unwrap();
        assert_eq!(due, vec![oda]);
        let cast = w.cast_block(&due, "Wren", true).unwrap();
        assert!(cast.contains("away=\"3 days\""));
        let (block, places) = w.offscreen_places(&due, Some(mill)).unwrap();
        assert!(block.contains("Harrowmere") && !block.contains("Old Mill"), "never into the player's place");
        let out = Offscreen { id: oda, did: "Kept the tavern open through a storm.".into(), goal: "advanced".into(), moved_to: Some(mill), intent: "Ask Wren about the ledger.".into(), secret: "none".into() };
        assert_eq!(w.apply_offscreen(&[out], &due, &places, Some(mill)).unwrap(), 1);
        let m = w.mind(oda).unwrap().unwrap();
        assert_eq!(m.goals[0].1, "advancing");
        assert_eq!(w.entity_location(oda).unwrap(), Some(town), "the mill wasn't offered");
        assert!(w.offscreen_due(Some(mill), 5).unwrap().is_empty(), "caught up");
    }

    #[test]
    fn a_witness_can_choose_blackmail_and_the_narrator_hears_only_what_they_know() {
        let (mut w, town, p, oda) = town();
        let f = crate::world::knowledge::FactIn {
            kind: "theft".into(),
            summary: "Wren was caught stealing the harbormaster's seal.".into(),
            actor: Some(p),
            victim: None,
            location: Some(town),
            juice: 3,
            crime: true,
        };
        w.witnessed(&f, &[oda]).unwrap();
        w.set_turn("m1", "").unwrap();
        let r = Reaction { secret: "blackmail".into(), deceiving: true, intent: "Make Wren pay for her silence.".into(), ..react(oda, 0, -1, 0) };
        w.apply_reactions(&[r], &[oda]).unwrap();
        let acted: String = w.db.query_row("SELECT acted FROM beliefs WHERE entity_id = ?1", params![oda], |r| r.get(0)).unwrap();
        assert_eq!(acted, "blackmail");
        let wanted: i64 = w.db.query_row("SELECT COUNT(*) FROM wanted", [], |r| r.get(0)).unwrap();
        assert_eq!(wanted, 0, "she kept it to herself, for a price");
        let note = w.people_note(town, p, "Wren").unwrap().unwrap();
        assert!(note.contains("Knows about Wren: saw it happen: Wren was caught stealing the harbormaster's seal"), "{note}");
        assert!(note.contains("Means to mislead Wren."));
        // Seeing through her is the player's job: no roll, no hint in the note.
        assert!(!note.contains("can tell") && !note.contains("sit right"), "{note}");
        w.set_turn("", "").unwrap();
        let cast = w.cast_block(&[oda], "Wren", false).unwrap();
        assert!(cast.contains("Knows about Wren: saw it happen"));
    }

    #[test]
    fn what_people_are_told_becomes_what_they_believe() {
        let (w, _, p, oda) = town();
        w.learn_claim(oda, "Wren says she works for the harbormaster.", 35, Some(p), false, 1).unwrap();
        assert_eq!(w.knows_lines(oda, p, 3).unwrap(), vec!["was told, and doubts it: Wren says she works for the harbormaster".to_string()]);
    }

    #[test]
    fn people_in_a_scene_can_change_how_they_see_each_other() {
        let (w, town, _, oda) = town();
        let pell = w.add_entity("npc", "Pell", Some(town), 2).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![pell]).unwrap();
        w.seed_mind(pell, "Lazy and vain.", &[], "").unwrap();
        let r = Reaction { others: vec![Toward { id: pell, feels: "contempt".into() }, Toward { id: 999, feels: "love".into() }], ..react(oda, 0, 0, 0) };
        w.apply_reactions(&[r], &[oda, pell]).unwrap();
        assert!(w.cast_block(&[oda], "Wren", false).unwrap().contains("Relationships: Pell: contempt"));
        let n: i64 = w.db.query_row("SELECT COUNT(*) FROM relationships", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "only people it was shown");
    }

    #[test]
    fn names_count_as_mentioned_by_any_real_part() {
        assert!(mentioned("Oda slams the mug down.", "Oda"));
        assert!(mentioned("pell is grinning", "Watchman Pell"));
        assert!(!mentioned("the watchman at the gate", "Watchman Pell"));
        assert!(!mentioned("Odalys waves", "Oda"));
    }

    #[test]
    fn schemas_only_allow_what_was_shown() {
        let s = react_schema(&[11, 12]);
        assert_eq!(s["properties"]["cast"]["items"]["properties"]["id"]["enum"], json!([11, 12]));
        assert_eq!(react_schema(&[11])["properties"]["cast"]["items"]["properties"]["others"]["maxItems"], json!(0));
        let o = offscreen_schema(&[11], &[]);
        assert_eq!(o["properties"]["cast"]["items"]["properties"]["moved_to"], json!({ "type": "null" }));
        assert_eq!(seed_feelings("Hostile"), (-4, -4, 0));
        assert_eq!(attitude_word(0, 0, 5, false), "afraid");
    }
}
