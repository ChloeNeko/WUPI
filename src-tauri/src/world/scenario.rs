//! Scenario goals, milestones, endings and a timeline: somewhere to get to without the AI
//! dragging the player there.
//!
//! - **Authoring.** A card's description can carry sections headed Goal, Milestones, Endings and
//!   Timeline (the Situation stays part of the world). They're cut out of what the narrator
//!   sees, so nothing can speedrun what it doesn't know about, and the Scenarist turns the text
//!   into structured conditions once per version of the card.
//! - **Milestones** complete only from world facts Rust can check: carrying something, someone
//!   dead or alive, being somewhere, someone trusting the player enough, a day reached, a
//!   thread done, another milestone. Each one is a checkpoint for Try Again.
//! - **Endings** are sets of conditions too. Reaching one is recorded (for the ending card).
//! - **The timeline** happens whether or not the player acts: on its day and hour, an entry
//!   becomes news at its place, or an event if the player is there (or it has no place).
//!
//! Journaled under the turn, so deleting messages takes milestones back.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::clock::{self, DAY, HOUR};
use super::{err, Result, World};

/// Section headings that hold the scenario's structure, hidden from the narrator.
const HIDDEN: [&str; 4] = ["goal", "milestones", "endings", "timeline"];
const ALL: [&str; 5] = ["goal", "milestones", "endings", "timeline", "situation"];

fn heading(line: &str) -> Option<&'static str> {
    let l = line.trim().trim_start_matches('#').trim().trim_start_matches("**").to_lowercase();
    ALL.iter().find(|h| l.starts_with(*h) && l[h.len()..].trim_start().trim_start_matches("**").trim_start().starts_with(':') || l.trim_end_matches(['*', ':']).trim() == **h).copied()
}

/// How a line is set as a heading, whatever it says: "## Setting" or "**Setting**".
#[derive(Clone, Copy, PartialEq, Debug)]
enum Style {
    Hash(usize),
    Bold,
    Plain,
}

fn style(line: &str) -> Option<Style> {
    let t = line.trim();
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if hashes > 0 {
        return (!t[hashes..].trim().is_empty()).then_some(Style::Hash(hashes));
    }
    let inner = t.strip_prefix("**")?.trim_end_matches(':').strip_suffix("**")?.trim_end_matches(':');
    (!inner.trim().is_empty() && !inner.contains("**") && inner.split_whitespace().count() <= 8).then_some(Style::Bold)
}

/// Whether a heading set like `next` closes a hidden section opened by a heading set like
/// `opened`: one at the same level or above, so a timeline's own "### Day 2" stays in it.
fn closes(opened: Style, next: Style) -> bool {
    match (opened, next) {
        (Style::Hash(a), Style::Hash(b)) => b <= a,
        (Style::Bold | Style::Plain, Style::Hash(_)) => true,
        (Style::Bold, Style::Bold) => true,
        _ => false,
    }
}

/// Splits a card description into what the narrator may see and the scenario sections it
/// mustn't (None when there are none). A hidden section runs until the next heading like its
/// own, so "## Milestones" followed by "## Setting" keeps the Setting in the story.
pub fn split(description: &str) -> (String, Option<String>) {
    let mut open = String::new();
    let mut hidden = String::new();
    let mut in_hidden = false;
    let mut opened = Style::Plain;
    for line in description.lines() {
        match heading(line) {
            Some(h) => {
                in_hidden = HIDDEN.contains(&h);
                opened = style(line).unwrap_or(Style::Plain);
                if in_hidden {
                    hidden.push_str(line);
                    hidden.push('\n');
                } else {
                    open.push_str(line);
                    open.push('\n');
                }
            }
            None if in_hidden && !style(line).is_some_and(|s| closes(opened, s)) => {
                hidden.push_str(line);
                hidden.push('\n');
            }
            None if in_hidden => {
                in_hidden = false;
                open.push_str(line);
                open.push('\n');
            }
            None => {
                open.push_str(line);
                open.push('\n');
            }
        }
    }
    let hidden = hidden.trim().to_string();
    (open.trim_end().to_string(), (!hidden.is_empty()).then_some(hidden))
}

/// Words that describe the state of a thing rather than which thing it is: "the stolen
/// manifest" is still the manifest a goal asks for, "Gull's manifest" is not.
const DESCRIBING: [&str; 40] = [
    "stolen", "true", "real", "original", "old", "torn", "wet", "damp", "soaked", "sealed", "folded", "rolled", "wrapped", "oilskin", "waxed", "leather",
    "small", "crumpled", "battered", "missing", "secret", "hidden", "lost", "rusted", "rusty", "broken", "cracked", "worn", "dusty", "bloodstained",
    "stained", "the", "a", "an", "faded", "signed", "unsigned", "genuine", "precious", "heavy",
];

/// Whether something carried is the thing a goal names: the same words, or the same kind of
/// thing ("manifest") with nothing in its name that makes it a different one. Playtest 4's
/// heir carried a "stolen manifest" and the goal's "Pale Queen's true manifest" never counted.
pub fn is_the_thing(carried: &str, wanted: &str) -> bool {
    let n = super::build::simplify(carried);
    let w = super::build::simplify(wanted);
    if n.is_empty() || w.is_empty() {
        return false;
    }
    if n.contains(&w) || w.contains(&n) {
        return true;
    }
    let stem = |s: &str| s.trim_end_matches('s').to_string();
    let words = |s: &str| s.split(' ').filter(|x| !x.is_empty()).map(stem).collect::<Vec<_>>();
    let (have, want) = (words(&n), words(&w));
    let (Some(head), Some(want_head)) = (have.last(), want.last()) else { return false };
    if head.len() < 3 || head != want_head {
        return false;
    }
    // Words in the thing's own name, with their case: a capitalized one names whose or which it
    // is ("Gull's manifest"), unless the whole name is in title case and case says nothing.
    let raw: Vec<&str> = carried.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|x| x.len() > 1).collect();
    let titled = raw.iter().all(|x| x.chars().next().is_some_and(char::is_uppercase));
    let proper = |x: &str| !titled && raw.iter().any(|r| stem(&super::build::simplify(r.trim_end_matches("'s").trim_end_matches('\''))) == x && r.chars().next().is_some_and(char::is_uppercase));
    const NOT_IT: [&str; 10] = ["fake", "forged", "forgery", "copy", "false", "blank", "empty", "counterfeit", "replica", "other"];
    have[..have.len() - 1].iter().all(|x| {
        want.contains(x) || x.len() < 3 || DESCRIBING.contains(&x.as_str()) || (!NOT_IT.contains(&x.as_str()) && !titled && !proper(x))
    })
}

/// The paragraph of the card's hidden sections about an ending, by its name, for the narrator
/// when it's reached (about 600 characters at most).
pub fn ending_text(hidden: &str, name: &str) -> String {
    let want = name.trim().to_lowercase();
    if want.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = hidden.lines().collect();
    let Some(at) = lines.iter().position(|l| l.to_lowercase().contains(&want)) else { return String::new() };
    let mut out = vec![lines[at].trim().trim_start_matches(['-', '*']).trim().to_string()];
    for l in &lines[at + 1..] {
        let t = l.trim();
        if t.is_empty() || t.starts_with(['-', '*', '#']) || heading(t).is_some() {
            break;
        }
        out.push(t.to_string());
    }
    let text = out.join(" ");
    if text.chars().count() > 600 { text.chars().take(600).collect::<String>() + "..." } else { text }
}

pub const CONDITIONS: [&str; 11] = ["has_item", "lacks", "dead", "alive", "at", "trusts", "knows_place", "day", "before_day", "thread_done", "milestone"];
pub const ENDING_KINDS: [&str; 4] = ["good", "bad", "secret", "failure"];

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Condition {
    pub kind: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub value: i64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Milestone {
    pub name: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub not_before_day: i64,
    #[serde(default)]
    pub when: Vec<Condition>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Ending {
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub when: Vec<Condition>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct TimelineEntry {
    pub day: i64,
    #[serde(default)]
    pub hour: i64,
    #[serde(default)]
    pub place: String,
    pub what: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Scenario {
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub milestones: Vec<Milestone>,
    #[serde(default)]
    pub endings: Vec<Ending>,
    #[serde(default)]
    pub timeline: Vec<TimelineEntry>,
}

/// The Scenarist's answer shape.
pub fn scenario_schema() -> Value {
    let cond = json!({
        "type": "object",
        "properties": { "kind": { "enum": CONDITIONS }, "subject": { "type": "string", "maxLength": 80 }, "value": { "type": "integer", "minimum": -10, "maximum": 1000 } },
        "required": ["kind", "subject", "value"]
    });
    let conds = json!({ "type": "array", "minItems": 1, "maxItems": 4, "items": cond });
    json!({
        "type": "object",
        "properties": {
            "goal": { "type": "string", "maxLength": 300 },
            "milestones": { "type": "array", "maxItems": 12, "items": { "type": "object",
                "properties": { "name": { "type": "string", "maxLength": 80 }, "hidden": { "type": "boolean" }, "requires": { "type": "array", "maxItems": 3, "items": { "type": "string", "maxLength": 80 } }, "not_before_day": { "type": "integer", "minimum": 0, "maximum": 1000 }, "when": conds },
                "required": ["name", "hidden", "requires", "not_before_day", "when"] } },
            "endings": { "type": "array", "maxItems": 8, "items": { "type": "object",
                "properties": { "name": { "type": "string", "maxLength": 80 }, "kind": { "enum": ENDING_KINDS }, "when": conds },
                "required": ["name", "kind", "when"] } },
            "timeline": { "type": "array", "maxItems": 16, "items": { "type": "object",
                "properties": { "day": { "type": "integer", "minimum": 1, "maximum": 1000 }, "hour": { "type": "integer", "minimum": 0, "maximum": 23 }, "place": { "type": "string", "maxLength": 80 }, "what": { "type": "string", "maxLength": 300 } },
                "required": ["day", "hour", "place", "what"] } }
        },
        "required": ["goal", "milestones", "endings", "timeline"]
    })
}

fn hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:x}")
}

/// What the player can see of the scenario: the goal, and the milestones that aren't hidden
/// (done or not), plus the ending if one was reached.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScenarioView {
    pub goal: String,
    pub milestones: Vec<(String, bool)>,
    pub ending: Option<(String, String)>,
}

impl World {
    /// Whether the card's scenario sections need compiling (new or changed since last time).
    pub fn scenario_stale(&self, sections: &str) -> Result<bool> {
        Ok(self.meta("scenario_hash")?.as_deref() != Some(hash(sections).as_str()))
    }

    /// Stores a compiled scenario, cleaned: names trimmed, conditions and kinds checked.
    pub fn set_scenario(&self, sections: &str, mut s: Scenario) -> Result<()> {
        // One with a condition the engine can't judge goes whole. With only that condition taken
        // out, whatever was left decided it alone, and with nothing left it held at once: a story
        // could reach its ending on the first turn.
        let judged = |name: &str, when: &[Condition]| {
            let ok = !when.is_empty() && when.iter().all(|c| CONDITIONS.contains(&c.kind.as_str()));
            if !ok && !name.trim().is_empty() {
                eprintln!("[ai] scenario: {name:?} left out, its conditions can't be checked");
            }
            ok && !name.trim().is_empty()
        };
        s.milestones.retain(|m| judged(&m.name, &m.when));
        s.endings.retain(|e| judged(&e.name, &e.when));
        for e in &mut s.endings {
            if !ENDING_KINDS.contains(&e.kind.as_str()) {
                e.kind = "good".into();
            }
        }
        s.timeline.retain(|t| !t.what.trim().is_empty() && t.day >= 1);
        self.set_meta("scenario", &serde_json::to_string(&s).map_err(err)?)?;
        self.set_meta("scenario_hash", &hash(sections))
    }

    pub fn scenario(&self) -> Result<Option<Scenario>> {
        Ok(self.meta("scenario")?.and_then(|j| serde_json::from_str(&j).ok()))
    }

    fn marked(&self, kind: &str, name: &str) -> Result<bool> {
        Ok(self.meta(&format!("scn:{kind}:{name}"))?.is_some())
    }

    fn mark(&self, kind: &str, name: &str) -> Result<()> {
        self.set_meta(&format!("scn:{kind}:{name}"), &self.now()?.to_string())
    }

    fn entity_named_any(&self, name: &str) -> Result<Option<(i64, bool)>> {
        let want = super::build::simplify(name);
        let mut stmt = self.db.prepare("SELECT id, name, alive FROM entities WHERE kind <> 'player'").map_err(err)?;
        let rows: Vec<(i64, String, bool)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
        Ok(rows.into_iter().find(|(_, n, _)| {
            let n = super::build::simplify(n);
            !want.is_empty() && (n == want || n.contains(&want) || want.contains(&n))
        }).map(|(id, _, alive)| (id, alive)))
    }

    /// The scenario's day: Day 1 is the first day of this life. A New Life starts its own count
    /// (meta `scenario_day0`, set at the fork), so an heir arriving years later isn't already past
    /// every deadline the card set.
    fn scenario_day(&self) -> Result<i64> {
        let day0: i64 = self.meta("scenario_day0")?.and_then(|v| v.parse().ok()).unwrap_or(0);
        Ok(clock::day(self.now()?) - day0)
    }

    /// Whether a condition holds right now.
    pub fn holds(&self, c: &Condition) -> Result<bool> {
        let Some(pid) = self.player()? else { return Ok(false) };
        let want = super::build::simplify(&c.subject);
        Ok(match c.kind.as_str() {
            "lacks" => !self.holds(&Condition { kind: "has_item".into(), ..c.clone() })?,
            "before_day" => self.scenario_day()? < c.value,
            "has_item" => {
                let mut stmt = self.db.prepare("SELECT name FROM items WHERE owner_id = ?1").map_err(err)?;
                let names: Vec<String> = stmt.query_map(params![pid], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
                names.iter().any(|n| is_the_thing(n, &c.subject))
            }
            "dead" => self.entity_named_any(&c.subject)?.is_some_and(|(_, alive)| !alive),
            "alive" => self.entity_named_any(&c.subject)?.is_some_and(|(_, alive)| alive),
            "at" => {
                let mut at = self.entity_location(pid)?;
                let mut hit = false;
                let mut guard = 0;
                while let Some(l) = at {
                    let n = super::build::simplify(&self.location_name(l)?);
                    if !want.is_empty() && (n == want || n.contains(&want)) {
                        hit = true;
                        break;
                    }
                    guard += 1;
                    if guard > 8 {
                        break;
                    }
                    at = self.parent_of(l)?;
                }
                hit
            }
            "trusts" => match self.entity_named_any(&c.subject)? {
                Some((id, true)) => self.db.query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get::<_, i64>(0)).optional().map_err(err)?.is_some_and(|t| t >= c.value),
                _ => false,
            },
            "knows_place" => {
                let mut stmt = self.db.prepare("SELECT l.name FROM locations l JOIN knowledge k ON k.subject = 'location' AND k.subject_id = l.id").map_err(err)?;
                let names: Vec<String> = stmt.query_map([], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
                names.iter().any(|n| {
                    let n = super::build::simplify(n);
                    !want.is_empty() && (n == want || n.contains(&want))
                })
            }
            "day" => self.scenario_day()? >= c.value,
            "thread_done" => {
                let mut stmt = self.db.prepare("SELECT text FROM threads WHERE status = 'done'").map_err(err)?;
                let texts: Vec<String> = stmt.query_map([], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
                texts.iter().any(|t| super::build::simplify(t).contains(&want))
            }
            "milestone" => self.marked("milestone", c.subject.trim())?,
            _ => false,
        })
    }

    /// Moves the scenario on: milestones reached, an ending reached, timeline entries that came
    /// due. Returns lines for the <event> note (timeline entries the player is there for).
    /// Call with the turn set to the player's message.
    pub fn advance_scenario(&self) -> Result<Vec<String>> {
        let Some(s) = self.scenario()? else { return Ok(vec![]) };
        let now = self.now()?;
        let mut lines = Vec::new();
        // Milestones, in order, as many as now hold (one can unlock the next).
        let mut progressed = true;
        while progressed {
            progressed = false;
            for m in &s.milestones {
                if self.marked("milestone", &m.name)? || self.scenario_day()? < m.not_before_day {
                    continue;
                }
                if !m.requires.iter().all(|r| self.marked("milestone", r.trim()).unwrap_or(false)) {
                    continue;
                }
                // No conditions (a scenario saved before set_scenario checked): never, not always.
                let mut ok = !m.when.is_empty();
                for c in &m.when {
                    ok &= self.holds(c)?;
                }
                if ok {
                    self.mark("milestone", &m.name)?;
                    self.mark_checkpoint(&format!("milestone: {}", m.name))?;
                    progressed = true;
                }
            }
        }
        // An ending, the first that holds.
        if self.meta("ending")?.is_none() {
            for e in &s.endings {
                let mut ok = !e.when.is_empty();
                for c in &e.when {
                    ok &= self.holds(c)?;
                }
                if ok {
                    self.set_meta("ending", &json!({ "name": e.name, "kind": e.kind }).to_string())?;
                    // The narrator is told once, on this turn (ending_note).
                    self.set_meta("ending_untold", "1")?;
                    break;
                }
            }
        }
        // The timeline: whatever's come due happens, seen or not.
        let pid = self.player()?;
        let here = match pid {
            Some(p) => self.entity_location(p)?,
            None => None,
        };
        // Counted from this life's Day 1, like every other day the card names (scenario_day): an
        // heir arriving years later would otherwise get every entry still to come at once.
        let day0: i64 = self.meta("scenario_day0")?.and_then(|v| v.parse().ok()).unwrap_or(0);
        for (i, t) in s.timeline.iter().enumerate() {
            let at = (day0 + t.day - 1) * DAY + t.hour.clamp(0, 23) * HOUR;
            let key = format!("{i}");
            if at > now || self.marked("timeline", &key)? {
                continue;
            }
            self.mark("timeline", &key)?;
            let place = if t.place.trim().is_empty() { None } else { self.find_location(&t.place)? };
            match place {
                Some(p) => {
                    self.log_event("development", Some(p), json!({ "name": t.what }))?;
                    let there = here.is_some_and(|h| h == p || self.settlement_of(h).ok().flatten().map(|s| s.location_id) == Some(p));
                    if there {
                        lines.push(t.what.trim().to_string());
                    }
                }
                None => lines.push(t.what.trim().to_string()),
            }
        }
        Ok(lines)
    }

    /// The story just reached an ending: `<ending>` for this turn's GM note, once. `hidden` is the
    /// card's scenario sections (split), where the ending's own words are.
    pub fn ending_note(&self, hidden: Option<&str>) -> Result<Option<String>> {
        if self.meta("ending_untold")?.is_none() {
            return Ok(None);
        }
        self.db.execute("DELETE FROM meta WHERE key = 'ending_untold'", []).map_err(err)?;
        let Some(v) = self.meta("ending")?.and_then(|j| serde_json::from_str::<Value>(&j).ok()) else { return Ok(None) };
        let name = v["name"].as_str().unwrap_or("").to_string();
        let kind = v["kind"].as_str().unwrap_or("").to_string();
        let about = hidden.map(|h| ending_text(h, &name)).unwrap_or_default();
        let attr = |s: &str| s.replace('"', "'");
        Ok(Some(format!("<ending name=\"{}\" kind=\"{}\">{}</ending>", attr(&name), attr(&kind), about)))
    }

    /// For the player (a quest log, later in the UI) and the ending card.
    pub fn scenario_view(&self) -> Result<Option<ScenarioView>> {
        let Some(s) = self.scenario()? else { return Ok(None) };
        let mut milestones = Vec::new();
        for m in s.milestones.iter().filter(|m| !m.hidden || self.marked("milestone", &m.name).unwrap_or(false)) {
            milestones.push((m.name.clone(), self.marked("milestone", &m.name)?));
        }
        let ending = self.meta("ending")?.and_then(|j| serde_json::from_str::<Value>(&j).ok()).map(|v| (v["name"].as_str().unwrap_or("").to_string(), v["kind"].as_str().unwrap_or("").to_string()));
        Ok(Some(ScenarioView { goal: s.goal, milestones, ending }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: &str = "A plague port on the edge of the empire.\n\nSituation: The governor is the one poisoning the wells.\n\nGoal: Find out who is poisoning the wells and stop them.\n\nMilestones:\n- Get the well-keeper's ledger.\n\nEndings:\n- Good: the governor is dead.\n\nTimeline:\n- Day 3, the riots start.";

    #[test]
    fn an_ending_that_cant_be_checked_never_comes_by_itself() {
        let w = World::in_memory().unwrap();
        w.ensure_player("Wren", "Dock").unwrap();
        let odd = || Condition { kind: "feels_right".into(), ..Default::default() };
        let day = || Condition { kind: "day".into(), subject: String::new(), value: 1 };
        w.set_scenario(CARD, Scenario {
            milestones: vec![Milestone { name: "Odd".into(), when: vec![odd()], ..Default::default() }],
            endings: vec![
                Ending { name: "Only odd".into(), kind: "good".into(), when: vec![odd()] },
                Ending { name: "Half odd".into(), kind: "good".into(), when: vec![day(), odd()] },
            ],
            ..Default::default()
        }).unwrap();
        let s = w.scenario().unwrap().unwrap();
        assert!(s.milestones.is_empty() && s.endings.is_empty());
        // One saved before this was checked holds no conditions at all.
        let old = Scenario { milestones: vec![Milestone { name: "Bare".into(), ..Default::default() }], endings: vec![Ending { name: "Bare".into(), kind: "good".into(), when: vec![] }], ..Default::default() };
        w.set_meta("scenario", &serde_json::to_string(&old).unwrap()).unwrap();
        w.advance_scenario().unwrap();
        assert!(w.meta("ending").unwrap().is_none() && !w.marked("milestone", "Bare").unwrap());
    }

    #[test]
    fn the_narrator_never_sees_the_goal_or_the_endings() {
        let (open, hidden) = split(CARD);
        assert!(open.contains("plague port") && open.contains("governor is the one"), "{open}");
        assert!(!open.contains("Find out who") && !open.contains("riots"), "{open}");
        let hidden = hidden.unwrap();
        assert!(hidden.contains("Goal:") && hidden.contains("Timeline:"), "{hidden}");
        assert_eq!(split("Just a story.").1, None);
    }

    #[test]
    fn the_goal_field_stays_hidden_whatever_it_holds() {
        // narrator.ts adds a Scenario's Goal field as a level 1 "# Goal" section at the end.
        let card = "A plague port.\n\n## Setting\nOld docks.\n\n# Goal\nStop the poisoner.\n## Why\nThe wells.";
        let (open, hidden) = split(card);
        assert!(open.contains("Old docks.") && !open.contains("poisoner") && !open.contains("The wells."), "{open}");
        assert!(hidden.unwrap().contains("Stop the poisoner.\n## Why\nThe wells."));
    }

    #[test]
    fn a_section_after_the_hidden_ones_is_shown() {
        let card = "## Goal\nStop the poisoner.\n\n## Milestones\n- Get the ledger.\n\n## Setting\nA plague port.\n\n## Timeline\n### Day 2\nRiots.\n### Day 3\nThe fleet.\n\n# People\nOld Pell.";
        let (open, hidden) = split(card);
        assert!(open.contains("## Setting\nA plague port.") && open.contains("Old Pell"), "{open}");
        assert!(!open.contains("ledger") && !open.contains("Riots") && !open.contains("fleet"), "{open}");
        let hidden = hidden.unwrap();
        assert!(hidden.contains("### Day 3\nThe fleet."), "a timeline's own days stay in it: {hidden}");
        let bold = "**Milestones**\n- Get the ledger.\n**Setting**\nA plague port.";
        assert_eq!(split(bold).0, "**Setting**\nA plague port.");
        // Plain "Timeline:" sections keep their bold days.
        let plain = "Timeline:\n**Day 2**\nRiots.";
        assert_eq!(split(plain).0, "");
    }

    #[test]
    fn the_thing_a_goal_asks_for_is_known_by_what_it_is() {
        assert!(is_the_thing("stolen manifest", "Pale Queen's true manifest"));
        assert!(is_the_thing("the Pale Queen's manifest", "Pale Queen's true manifest"));
        assert!(!is_the_thing("Gull's manifest", "Pale Queen's true manifest"), "someone else's");
        assert!(!is_the_thing("cargo manifest copy", "Pale Queen's true manifest"));
        assert!(!is_the_thing("oilskin-wrapped parchment", "Pale Queen's true manifest"));
        assert!(is_the_thing("ship's manifest", "Pale Queen's true manifest"), "a plain word about it");
        assert!(!is_the_thing("forged manifest", "Pale Queen's true manifest"));
        assert!(!is_the_thing("Ship's Manifest Copy", "Pale Queen's true manifest"));
        assert!(is_the_thing("the well-keeper's ledger", "ledger"));
        let hidden = "Endings:\n- Slack Water (good): the manifest reaches the Registry in daylight\n  and the wreckers hang.\n- The Undertow Takes (failure): Maud dies.";
        assert_eq!(ending_text(hidden, "Slack Water"), "Slack Water (good): the manifest reaches the Registry in daylight and the wreckers hang.");
    }

    #[test]
    fn deadlines_count_from_this_life_and_missing_things_count_too() {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Saltgate").unwrap();
        let c = |kind: &str, subject: &str, value: i64| Condition { kind: kind.into(), subject: subject.into(), value };
        assert!(w.holds(&c("lacks", "manifest", 0)).unwrap());
        w.db.execute("INSERT INTO items (name, owner_id) VALUES ('stolen manifest', ?1)", params![p]).unwrap();
        assert!(!w.holds(&c("lacks", "manifest", 0)).unwrap());
        assert!(w.holds(&c("before_day", "", 6)).unwrap());
        w.advance(7 * DAY).unwrap();
        assert!(!w.holds(&c("before_day", "", 6)).unwrap() && w.holds(&c("day", "", 6)).unwrap());
        // A new life a week on starts the card's days again.
        w.set_meta("scenario_day0", &(clock::day(w.now().unwrap()) - 1).to_string()).unwrap();
        assert!(w.holds(&c("before_day", "", 6)).unwrap() && !w.holds(&c("day", "", 6)).unwrap());
    }

    #[test]
    fn milestones_follow_the_world_and_the_timeline_runs_on_its_own() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Saltgate").unwrap();
        let gov = w.add_entity("npc", "Governor Vell", w.entity_location(p).unwrap(), 4).unwrap();
        w.set_turn("t1", "").unwrap();
        let s = Scenario {
            goal: "Stop the poisoner.".into(),
            milestones: vec![
                Milestone { name: "The ledger".into(), when: vec![Condition { kind: "has_item".into(), subject: "ledger".into(), value: 0 }], ..Default::default() },
                Milestone { name: "Justice".into(), requires: vec!["The ledger".into()], when: vec![Condition { kind: "dead".into(), subject: "Governor Vell".into(), value: 0 }], ..Default::default() },
            ],
            endings: vec![Ending { name: "The wells run clean".into(), kind: "good".into(), when: vec![Condition { kind: "milestone".into(), subject: "Justice".into(), value: 0 }] }],
            timeline: vec![TimelineEntry { day: 3, hour: 0, place: String::new(), what: "Riots break out across the port.".into() }],
        };
        w.set_scenario(CARD, s).unwrap();
        assert!(!w.scenario_stale(CARD).unwrap());
        assert!(w.advance_scenario().unwrap().is_empty());
        // Killing him first isn't enough: the ledger comes first.
        w.db.execute("UPDATE entities SET alive = 0 WHERE id = ?1", params![gov]).unwrap();
        w.advance_scenario().unwrap();
        assert_eq!(w.scenario_view().unwrap().unwrap().milestones, vec![("The ledger".to_string(), false), ("Justice".to_string(), false)]);
        w.db.execute("INSERT INTO items (name, owner_id) VALUES ('the well-keeper''s ledger', ?1)", params![p]).unwrap();
        w.advance_scenario().unwrap();
        let v = w.scenario_view().unwrap().unwrap();
        assert!(v.milestones.iter().all(|m| m.1), "{:?}", v.milestones);
        assert_eq!(v.ending.unwrap().0, "The wells run clean");
        let told = w.ending_note(split(CARD).1.as_deref()).unwrap().unwrap();
        assert!(told.starts_with("<ending name=\"The wells run clean\" kind=\"good\">"), "{told}");
        assert!(w.ending_note(None).unwrap().is_none(), "told once");
        w.advance(3 * DAY).unwrap();
        let lines = w.advance_scenario().unwrap();
        assert_eq!(lines, vec!["Riots break out across the port.".to_string()]);
        assert!(w.advance_scenario().unwrap().is_empty(), "once");
        // Deleting the turn takes it all back.
        w.set_turn("", "").unwrap();
        w.undo(&["t1".to_string()]).unwrap();
        assert!(w.scenario().unwrap().is_none());
    }
}
