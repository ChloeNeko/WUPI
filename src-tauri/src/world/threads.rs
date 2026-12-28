//! Threads: what the story is carrying. The player character's objectives, promises made by or
//! to them, debts, grudges, open mysteries and looming threats, each with an optional deadline.
//! This replaces a prose "story so far": a few lines of structure instead of a wall of summary.
//!
//! - The Archivist proposes changes after each exchange, from what the player character knows
//!   (claims stay claims). Rust checks ids, refuses duplicates, caps how many stay open, and turns
//!   "within N hours" into a due minute.
//! - The narrator gets the open threads in its system block, refreshed only at an epoch cut so
//!   the prompt stays append-only, and what changed since the last turn in that turn's GM note.
//! - Rust flags a deadline the moment it passes; the story decides what that costs.
//!
//! Journaled like everything else, so deleting or rerolling a message undoes its thread changes.

use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

use super::clock::{self, DAY};
use super::{err, Result, World};

pub const KINDS: [&str; 6] = ["objective", "promise", "debt", "grudge", "mystery", "threat"];
pub const STATUSES: [&str; 4] = ["open", "done", "failed", "dropped"];
/// Open threads past this many are refused: a story carrying more than this has lost the plot.
pub const MAX_OPEN: usize = 12;
const MAX_NEW: usize = 3;
const MAX_UPDATES: usize = 6;
const TEXT_MAX: usize = 200;
const NOTE_MAX: usize = 160;
const WHO_MAX: usize = 80;
const SETTLED_SHOWN: usize = 20;

#[derive(Debug, Clone)]
pub struct Thread {
    pub id: i64,
    pub kind: String,
    pub text: String,
    pub who: String,
    pub status: String,
    pub note: String,
    pub due_at: Option<i64>,
    pub overdue: bool,
    pub closed_at: Option<i64>,
    pub rev: i64,
    pub opened_rev: i64,
}

/// A new thread, as the Archivist proposes it.
#[derive(Deserialize, Default, Debug, Clone)]
pub struct ThreadIn {
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub who: String,
    /// Hours of story time until it's due; 0 for no deadline.
    #[serde(default)]
    pub due_hours: i64,
    /// It's the player character who has to do it or pay it (not something owed to them).
    #[serde(default = "yes")]
    pub on_player: bool,
}

fn yes() -> bool {
    true
}

/// A change to an open thread.
#[derive(Deserialize, Default, Debug, Clone)]
pub struct UpdateIn {
    pub id: i64,
    pub status: String,
    #[serde(default)]
    pub note: String,
}

/// The Archivist's whole answer.
#[derive(Deserialize, Default, Debug, Clone)]
pub struct Keeping {
    #[serde(default)]
    pub update: Vec<UpdateIn>,
    #[serde(default)]
    pub open: Vec<ThreadIn>,
}

fn s(max: usize) -> Value {
    json!({ "type": "string", "maxLength": max })
}

/// The Archivist's answer shape, with update ids limited to the open threads it was shown.
pub fn keeper_schema(ids: &[i64]) -> Value {
    let open = json!({
        "type": "array", "maxItems": MAX_NEW,
        "items": {
            "type": "object",
            "properties": { "kind": { "enum": KINDS }, "text": s(TEXT_MAX), "who": s(WHO_MAX), "due_hours": { "type": "integer", "minimum": 0, "maximum": 8760 }, "on_player": { "type": "boolean" } },
            "required": ["kind", "text", "who", "due_hours", "on_player"]
        }
    });
    if ids.is_empty() {
        return json!({ "type": "object", "properties": { "open": open }, "required": ["open"] });
    }
    let update = json!({
        "type": "array", "maxItems": MAX_UPDATES.min(ids.len()),
        "items": {
            "type": "object",
            "properties": { "id": { "type": "integer", "enum": ids }, "status": { "enum": STATUSES }, "note": s(NOTE_MAX) },
            "required": ["id", "status", "note"]
        }
    });
    json!({ "type": "object", "properties": { "update": update, "open": open }, "required": ["update", "open"] })
}

fn tidy(t: &str, max: usize) -> String {
    let t: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.replace(['\u{2014}', '\u{2013}'], ", ").replace(['<', '>'], "");
    if t.chars().count() > max {
        t.chars().take(max).collect::<String>().trim_end().to_string()
    } else {
        t
    }
}

fn words(t: &str) -> HashSet<String> {
    t.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(|w| w.trim_end_matches('s').to_string())
        .collect()
}

/// An inferred inner state cannot become a standing instruction to the
/// narrator. Keep old entries recoverable in the journal without resurfacing them.
fn invented_objective(kind: &str, text: &str) -> bool {
    if !kind.trim().eq_ignore_ascii_case("objective") { return false; }
    let text = text.trim().to_lowercase();
    ["react to ", "write a response ", "narrate ", "continue the scene", "decide what to order",
        "choose what to order", "respond to the player", "respond to the narrator",
        "continue the discussion", "continue the conversation", "continue the exchange", "continue the intense", "continue the intimate",
        "continue talking", "continue discussing", "engage in physical", "engage in intima", "fulfill the current thread"]
        .iter().any(|prefix| text.starts_with(prefix)) ||
        // A narrator's inference about a glance is not a request the player
        // accepted. Do not feed it back as an obligation on every turn.
        (text.contains("unspoken question") && (text.contains("respond to") || text.contains("answer "))) ||
        (text.starts_with("determine ") && text.contains("response to the question") && text.contains("emotional state")) ||
        ((text.starts_with("admit that ") || text.starts_with("confess that ")) &&
            super::words::any(&text, &["feel", "fear", "secretly", "emotion"])) ||
        (["respond to ", "reply to ", "answer "].iter().any(|p| text.starts_with(p)) && super::words::any(&text, &["utterance", "trailing words", "text message", "texts"])) ||
        // What someone makes of their dinner is small talk. Poison in it isn't.
        (["determine ", "confirm ", "figure out ", "decide "].iter().any(|p| text.starts_with(p)) &&
            super::words::any(&text, &["drink", "drinks", "meal", "flavor", "flavour", "taste", "dish", "dessert", "snack"]) &&
            !super::words::any(&text, &["poison", "poisoned", "drugged", "spiked", "who", "whose", "cure", "antidote", "stolen", "missing", "source", "recipe", "cursed"]))
}

/// Two threads saying the same thing in other words.
fn same_thread(a: &str, b: &str) -> bool {
    let (wa, wb) = (words(a), words(b));
    if wa.is_empty() || wb.is_empty() {
        return a.trim().eq_ignore_ascii_case(b.trim());
    }
    let shared = wa.intersection(&wb).count() as f64;
    shared / (wa.len().min(wb.len()) as f64) >= 0.75 || shared / (wa.union(&wb).count() as f64) >= 0.6
}

/// Whether the player is shown it.
pub(super) fn shown(t: &Thread) -> bool {
    !invented_objective(&t.kind, &t.text)
}

/// "in about 5 hours", "in 2 days", "within the hour".
pub(super) fn due_words(due: i64, now: i64) -> String {
    let left = due - now;
    if left <= 0 {
        return "deadline passed".into();
    }
    let when = clock::describe(due);
    let span = if left < 60 {
        "within the hour".to_string()
    } else if left < DAY {
        let h = (left + 30) / 60;
        format!("in about {h} hour{}", if h == 1 { "" } else { "s" })
    } else {
        let d = (left + DAY / 2) / DAY;
        format!("in about {d} day{}", if d == 1 { "" } else { "s" })
    };
    format!("due {when}, {span}")
}

fn line(t: &Thread, now: i64) -> String {
    let who = if t.who.is_empty() { String::new() } else { format!(", {}", t.who) };
    let mut out = format!("- [{}{who}] {}", t.kind, t.text);
    if t.status == "open" {
        if let Some(d) = t.due_at {
            out += &format!(" ({})", due_words(d, now));
        }
        if !t.note.is_empty() {
            out += &format!(" Latest: {}", t.note);
        }
    } else if !t.note.is_empty() {
        out += &format!(" ({}: {})", t.status, t.note);
    } else {
        out += &format!(" ({})", t.status);
    }
    out
}

impl World {
    fn thread_rows(&self, filter: &str) -> Result<Vec<Thread>> {
        let mut stmt = self
            .db
            .prepare(&format!(
                "SELECT id, kind, text, who, status, note, due_at, overdue, closed_at, rev, opened_rev FROM threads {filter} ORDER BY id"
            ))
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Thread {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    text: r.get(2)?,
                    who: r.get(3)?,
                    status: r.get(4)?,
                    note: r.get(5)?,
                    due_at: r.get(6)?,
                    overdue: r.get::<_, i64>(7)? != 0,
                    closed_at: r.get(8)?,
                    rev: r.get(9)?,
                    opened_rev: r.get(10)?,
                })
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    pub fn open_threads(&self) -> Result<Vec<Thread>> {
        self.thread_rows("WHERE status = 'open'")
    }

    pub fn all_threads(&self) -> Result<Vec<Thread>> {
        self.thread_rows("")
    }

    /// Every thread change gets the next number, so the GM note can say what changed since.
    pub(crate) fn next_thread_rev(&self) -> Result<i64> {
        let n = self.meta("threads_rev")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0) + 1;
        self.set_meta("threads_rev", &n.to_string())?;
        Ok(n)
    }

    /// Opens a thread unless it's a duplicate, unknown, empty or one too many. Returns its id.
    pub fn open_thread(&self, t: &ThreadIn) -> Result<Option<i64>> {
        self.open_thread_at(t, self.now()?)
    }

    /// `open_thread` for something that began at `now`, which may be a while ago: "before nightfall"
    /// counts from when it was said, not from when it was read.
    fn open_thread_at(&self, t: &ThreadIn, now: i64) -> Result<Option<i64>> {
        let kind = t.kind.trim().to_lowercase();
        let text = tidy(&t.text, TEXT_MAX);
        if !KINDS.contains(&kind.as_str()) || text.chars().count() < 4 {
            return Ok(None);
        }
        let open = self.open_threads()?;
        if open.len() >= MAX_OPEN || open.iter().any(|o| same_thread(&o.text, &text)) {
            return Ok(None);
        }
        let due = (t.due_hours > 0).then(|| now + t.due_hours.min(8760) * 60);
        let rev = self.next_thread_rev()?;
        self.db
            .execute(
                "INSERT INTO threads (kind, text, who, status, note, due_at, overdue, opened_at, closed_at, rev, opened_rev, on_player) VALUES (?1, ?2, ?3, 'open', '', ?4, 0, ?5, NULL, ?6, ?6, ?7)",
                params![kind, text, tidy(&t.who, WHO_MAX), due, now, rev, t.on_player],
            )
            .map_err(err)?;
        let id = self.db.last_insert_rowid();
        if let Some(pid) = self.player()? {
            self.episode(pid, "thread", &id.to_string(), &format!("New {kind}: {text}"), true, None)?;
        }
        Ok(Some(id))
    }

    /// Moves an open thread on (status "open" with a note) or settles it. Only threads that were
    /// shown (`allowed`) and are still open can change. Returns whether anything changed.
    pub fn update_thread(&self, u: &UpdateIn, allowed: &[i64]) -> Result<bool> {
        let status = u.status.trim().to_lowercase();
        if !allowed.contains(&u.id) || !STATUSES.contains(&status.as_str()) {
            return Ok(false);
        }
        let Some(t) = self.open_threads()?.into_iter().find(|t| t.id == u.id) else { return Ok(false) };
        let note = tidy(&u.note, NOTE_MAX);
        if note.is_empty() || note.eq_ignore_ascii_case(&t.note) || note.eq_ignore_ascii_case(&t.text) {
            return Ok(false);
        }
        let rev = self.next_thread_rev()?;
        let closed = (status != "open").then(|| self.now()).transpose()?;
        // Keeping your word to someone, on time, counts with them; breaking it costs.
        if t.kind != "mystery" && t.kind != "threat" && t.kind != "grudge" {
            let on_player: bool = self.db.query_row("SELECT on_player FROM threads WHERE id = ?1", params![u.id], |r| r.get(0)).map_err(err)?;
            if on_player && let Some(owed) = self.person_named_in(&t.who, &[])? {
                match status.as_str() {
                    "done" if !t.overdue => {
                        self.word_kept(owed, &t.text, 1)?;
                    }
                    "failed" | "dropped" => {
                        let penalized: i32 = self.db.query_row("SELECT penalized FROM threads WHERE id = ?1", params![u.id], |r| r.get(0)).map_err(err)?;
                        if penalized == 0 {
                            self.word_kept(owed, &t.text, -2)?;
                        }
                    }
                    _ => {}
                }
            }
        }
        self.db
            .execute(
                "UPDATE threads SET status = ?2, note = CASE WHEN ?3 = '' THEN note ELSE ?3 END, closed_at = ?4, rev = ?5 WHERE id = ?1",
                params![u.id, status, note, closed, rev],
            )
            .map_err(err)?;
        if let Some(pid) = self.player()? {
            self.episode(pid, "thread", &u.id.to_string(), &format!("{} ({status}): {note}", t.text), true, None)?;
        }
        Ok(true)
    }

    /// Applies the Archivist's answer: updates first (they were shown), then new threads.
    /// Returns which of them the world took, as indexes into `k.update` and `k.open`: a new
    /// thread repeating one already open isn't opened.
    #[cfg(test)]
    pub fn keep_threads(&self, k: &Keeping, allowed: &[i64]) -> Result<(Vec<usize>, Vec<usize>)> {
        self.keep_threads_at(k, allowed, self.now()?)
    }

    /// One reading by the Archivist and how far it got (`upto`, the last message it covered), both
    /// or neither: a reading half written and then read again would count a kept promise twice.
    /// `at` is the story's time when that message was told.
    pub fn keep_reading(&self, k: &Keeping, allowed: &[i64], at: i64, upto: &str) -> Result<(Vec<usize>, Vec<usize>)> {
        let tx = self.tx()?;
        let r = self.keep_threads_at(k, allowed, at)?;
        self.set_meta("threads_upto", upto)?;
        tx.commit().map_err(err)?;
        Ok(r)
    }

    fn keep_threads_at(&self, k: &Keeping, allowed: &[i64], at: i64) -> Result<(Vec<usize>, Vec<usize>)> {
        let mut changed = Vec::new();
        let mut seen = HashSet::new();
        for (i, u) in k.update.iter().enumerate().take(MAX_UPDATES) {
            if seen.insert(u.id) && self.update_thread(u, allowed)? {
                changed.push(i);
            }
        }
        let mut opened = Vec::new();
        for (i, t) in k.open.iter().enumerate().take(MAX_NEW) {
            // The Archivist sometimes turns the narrator's assignment or
            // the next conversational beat into a lasting player goal.
            if invented_objective(&t.kind, &t.text) { continue; }
            if self.open_thread_at(t, at)?.is_some() {
                opened.push(i);
            }
        }
        Ok((changed, opened))
    }

    /// The Archivist's view: every open thread by id, with deadlines in words.
    pub fn threads_for_keeper(&self) -> Result<(Vec<i64>, String)> {
        let now = self.now()?;
        let mut open = self.open_threads()?;
        open.retain(|t| !invented_objective(&t.kind, &t.text));
        if open.is_empty() {
            return Ok((vec![], "<threads>\nnone yet\n</threads>".into()));
        }
        let lines: Vec<String> = open.iter().map(|t| format!("id {}: {}", t.id, line(t, now).trim_start_matches("- "))).collect();
        Ok((open.iter().map(|t| t.id).collect(), format!("<threads>\n{}\n</threads>", lines.join("\n"))))
    }

    /// The narrator's standing view, for its system block: what the story is carrying.
    /// Empty when nothing is open.
    pub fn threads_block(&self) -> Result<String> {
        let now = self.now()?;
        let mut open = self.open_threads()?;
        open.retain(|t| !invented_objective(&t.kind, &t.text));
        if open.is_empty() {
            return Ok(String::new());
        }
        let lines: Vec<String> = open.iter().map(|t| line(t, now)).collect();
        Ok(format!("<threads>\n{}\n</threads>\n", lines.join("\n")))
    }

    /// What changed in the threads since the narrator was last told: new ones, progress, settled
    /// ones, and deadlines that just passed (flagged here, the moment the clock crosses them).
    /// Call under the player's turn, so deleting the turn tells it again.
    pub fn threads_note(&self) -> Result<Option<String>> {
        let now = self.now()?;
        for t in self.open_threads()?.iter().filter(|t| !t.overdue && t.due_at.is_some_and(|d| d <= now)) {
            let rev = self.next_thread_rev()?;
            self.db.execute("UPDATE threads SET overdue = 1, rev = ?2 WHERE id = ?1", params![t.id, rev]).map_err(err)?;
        }
        // Whoever is left waiting past a deadline the player owes them loses patience: a little
        // at once, more the longer it drags on, up to a point. Someone who trusts the player gives
        // them longer, someone who doesn't gives them less, and whoever isn't here to show it has
        // it waiting for the next time they meet.
        for t in self.open_threads()?.iter().filter(|t| t.due_at.is_some_and(|d| d <= now) && !matches!(t.kind.as_str(), "mystery" | "threat" | "grudge")) {
            let (on_player, penalized): (bool, i32) = self.db.query_row("SELECT on_player, penalized FROM threads WHERE id = ?1", params![t.id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            if !on_player {
                continue;
            }
            let Some(owed) = self.person_named_in(&t.who, &[])? else { continue };
            let late_days = (now - t.due_at.unwrap_or(now)) / DAY;
            let trust: i32 = self.db.query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![owed], |r| r.get(0)).optional().map_err(err)?.unwrap_or(0);
            let patience = if trust >= 5 { 3 } else if trust <= -3 { 1 } else { 2 };
            let due = (1 + late_days / patience).min(3) as i32;
            if due > penalized && self.word_kept(owed, &t.text, -(due - penalized))? {
                self.db.execute("UPDATE threads SET penalized = ?2 WHERE id = ?1", params![t.id, due]).map_err(err)?;
            }
        }
        let told = self.meta("threads_told")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        let changed: Vec<Thread> = self.all_threads()?.into_iter().filter(|t| t.rev > told && !invented_objective(&t.kind, &t.text)).collect();
        if changed.is_empty() {
            return Ok(None);
        }
        let latest = changed.iter().map(|t| t.rev).max().unwrap_or(told);
        self.set_meta("threads_told", &latest.to_string())?;
        let lines: Vec<String> = changed
            .iter()
            .map(|t| {
                let what = if t.status != "open" {
                    t.status.as_str()
                } else if t.opened_rev > told {
                    "new"
                } else if t.overdue && t.due_at.is_some_and(|d| d <= now) {
                    "deadline passed"
                } else {
                    "moved"
                };
                format!("{what}: {}", line(t, now).trim_start_matches("- "))
            })
            .collect();
        Ok(Some(format!("<threads>\n{}\n</threads>", lines.join("\n"))))
    }

    /// Someone the player owed something to sees how it went: trust moves, and they remember.
    /// Returns whether they were there to.
    fn word_kept(&self, owed: i64, what: &str, shift: i32) -> Result<bool> {
        if !self.is_minded(owed)? {
            return Ok(false);
        }
        let player: String = match self.player()? {
            Some(p) => {
                // An Archivist status change is not a notification to an absent creditor.
                let Some(here) = self.entity_location(p)? else { return Ok(false) };
                if self.entity_location(owed)? != Some(here) {
                    return Ok(false);
                }
                self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![p], |r| r.get(0)).map_err(err)?
            }
            None => return Ok(false),
        };
        let trust: i32 = self.db.query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![owed], |r| r.get(0)).map_err(err)?;
        let moved = if shift > 0 { super::minds::allowed_shift(trust, shift) } else { shift };
        self.db.execute("UPDATE npc_minds SET trust = MAX(-10, MIN(10, trust + ?2)) WHERE entity_id = ?1", params![owed, moved]).map_err(err)?;
        let memory = if shift > 0 { format!("{player} kept their word: {what}") } else { format!("{player} didn't keep their word: {what}") };
        let already: bool = self.db.query_row("SELECT COUNT(*) > 0 FROM npc_memories WHERE entity_id = ?1 AND text = ?2", params![owed, memory], |r| r.get(0)).map_err(err)?;
        if !already {
            self.db.execute("INSERT INTO npc_memories (entity_id, at, text) VALUES (?1, ?2, ?3)", params![owed, self.now()?, memory]).map_err(err)?;
        }
        Ok(true)
    }

    /// For the player's "Previously" recap: everything open, and what was settled in the last
    /// few days of story time.
    pub fn threads_for_recap(&self) -> Result<String> {
        let now = self.now()?;
        let recent = now - 3 * DAY;
        let ts: Vec<String> = self
            .all_threads()?
            .iter()
            .filter(|t| !invented_objective(&t.kind, &t.text))
            .filter(|t| t.status == "open" || t.closed_at.is_some_and(|c| c >= recent))
            .map(|t| line(t, now))
            .collect();
        Ok(if ts.is_empty() { String::new() } else { format!("<threads>\n{}\n</threads>", ts.join("\n")) })
    }

    /// For the Chronicle: what's open with when it's due, and the last things settled, newest first.
    pub(super) fn threads_shown(&self) -> Result<(Vec<Value>, Vec<Value>)> {
        let now = self.now()?;
        let (open, mut settled): (Vec<Thread>, Vec<Thread>) = self.all_threads()?.into_iter().filter(shown).partition(|t| t.status == "open");
        settled.sort_by_key(|t| std::cmp::Reverse((t.closed_at, t.rev)));
        Ok((
            open.into_iter().map(|t| json!({ "text": t.text, "due": t.due_at.map(|d| due_words(d, now)), "note": t.note })).collect(),
            settled.into_iter().take(SETTLED_SHOWN).map(|t| json!({ "text": t.text, "status": t.status, "at": t.closed_at.map(clock::describe), "note": t.note })).collect(),
        ))
    }

    /// A new life starts with nothing on its plate; the old hero's threads end with them.
    pub fn end_all_threads(&self) -> Result<()> {
        let now = self.now()?;
        self.db.execute("UPDATE threads SET status = 'dropped', closed_at = ?1 WHERE status = 'open'", params![now]).map_err(err)?;
        self.db.execute("DELETE FROM meta WHERE key = 'threads_upto'", []).map_err(err)?;
        let rev = self.meta("threads_rev")?.unwrap_or_else(|| "0".into());
        self.set_meta("threads_told", &rev)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(kind: &str, text: &str, due: i64) -> ThreadIn {
        ThreadIn { kind: kind.into(), text: text.into(), who: "Mira".into(), due_hours: due, on_player: true }
    }

    #[test]
    fn writing_directions_and_routine_choices_are_not_goals() {
        let w = World::in_memory().unwrap();
        let k = Keeping { open: vec![
            t("objective", "React to the news with surprise", 0),
            t("objective", "Decide what to order at the café", 0),
            t("objective", "Deliver the medicine to the café before sundown", 5),
        ], ..Default::default() };
        assert_eq!(w.keep_threads(&k, &[]).unwrap().1, [2]);
        assert_eq!(w.open_threads().unwrap().len(), 1);
    }

    #[test]
    fn a_broken_promise_costs_trust_and_keeping_one_earns_it() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        let mira = w.add_entity("npc", "Mira", Some(here), 2).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![mira]).unwrap();
        w.seed_mind(mira, "Proud.", &[], "neutral").unwrap();
        w.learn("entity", mira, "known").unwrap();
        w.set_turn("t", "").unwrap();
        let trust = |w: &World| -> i32 { w.db.query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![mira], |r| r.get(0)).unwrap() };
        let start = trust(&w);
        w.open_thread(&t("promise", "Bring Mira the herbs by nightfall", 4)).unwrap();
        w.advance(5 * 60).unwrap();
        w.threads_note().unwrap();
        assert_eq!(trust(&w), start - 1, "late");
        w.advance(5 * DAY).unwrap();
        w.threads_note().unwrap();
        assert_eq!(trust(&w), start - 3, "much later, capped");
        w.threads_note().unwrap();
        assert_eq!(trust(&w), start - 3, "once");
        let id = w.open_thread(&t("debt", "Pay Mira back the ten silver", 0)).unwrap().unwrap();
        w.update_thread(&UpdateIn { id, status: "done".into(), note: "Paid her back.".into() }, &[id]).unwrap();
        assert_eq!(trust(&w), start - 2, "kept");
        let away = w.add_location(None, "settlement", "Farwick", 2, "authored").unwrap();
        w.move_entity(mira, away).unwrap();
        let id = w.open_thread(&t("promise", "Deliver the private parcel", 0)).unwrap().unwrap();
        w.update_thread(&UpdateIn { id, status: "done".into(), note: "Delivered.".into() }, &[id]).unwrap();
        assert_eq!(trust(&w), start - 2, "an absent person has not learned of the delivery");
        assert!(w.recollections(mira,"Mira","parcel").unwrap().is_empty());
        // Kept waiting while the player was away: it's there when they next meet.
        w.open_thread(&t("promise", "Bring Mira the lamp oil", 4)).unwrap();
        w.advance(DAY).unwrap();
        w.threads_note().unwrap();
        assert_eq!(trust(&w), start - 2, "nobody has shown the player anything yet");
        w.move_entity(mira, here).unwrap();
        w.threads_note().unwrap();
        assert_eq!(trust(&w), start - 3, "and she hasn't forgotten");
    }

    #[test]
    fn a_friend_waits_longer_than_someone_who_never_trusted_the_player() {
        let lost = |trust: i32| {
            let mut w = World::in_memory().unwrap();
            let p = w.ensure_player("Wren", "Ashford").unwrap();
            let mira = w.add_entity("npc", "Mira", w.entity_location(p).unwrap(), 2).unwrap();
            w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![mira]).unwrap();
            w.seed_mind(mira, "Proud.", &[], "neutral").unwrap();
            w.learn("entity", mira, "known").unwrap();
            w.db.execute("UPDATE npc_minds SET trust = ?2 WHERE entity_id = ?1", params![mira, trust]).unwrap();
            w.set_turn("t", "").unwrap();
            w.open_thread(&t("promise", "Bring Mira the herbs", 4)).unwrap();
            w.advance(2 * DAY + 5 * 60).unwrap();
            w.threads_note().unwrap();
            trust - w.db.query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![mira], |r| r.get::<_, i32>(0)).unwrap()
        };
        assert_eq!((lost(6), lost(0), lost(-4)), (1, 2, 3));
    }

    #[test]
    fn repeated_progress_is_not_fresh_evidence_of_completion() {
        let w = World::in_memory().unwrap();
        let id = w.open_thread(&t("promise", "Bring Mira the herbs", 0)).unwrap().unwrap();
        let mut update = UpdateIn { id, status: "open".into(), note: "The search began.".into() };
        assert!(w.update_thread(&update, &[id]).unwrap());
        update.status = "done".into();
        assert!(!w.update_thread(&update, &[id]).unwrap());
        assert!(invented_objective("objective", "Respond to her unspoken question about the coast."));
        assert!(invented_objective("objective", "Determine Mira's response to the question and gauge her emotional state."));
        assert!(!invented_objective("objective", "Answer the council's question under oath tomorrow."));
        assert!(invented_objective("objective", "Admit that Wren feels a tremor of fear."));
        assert!(!invented_objective("promise", "Admit that the mayor fears the sea."));
        // Filler the Architect kept opening (friend's logs, Dec 2026), and goals that look like it.
        for text in ["Continue the discussion about the tolls Mira is dodging.", "Continue the conversation about her rank and the mood of the town.", "Respond to Mira's text message asking if Wren slept well.",
            "Determine the nature of the 'smoky' drink.", "Confirm if the current meal is proof enough of the theory.", "Continue the intense bond formed on the road."] {
            assert!(invented_objective("objective", text), "{text}");
        }
        for text in ["Figure out the real reason Pell is here.", "Navigate to the Gilded Eel and order a smoky drink for Mira.", "Take Mira to dinner and discuss the tolls she is dodging.", "Respond to the Duke's letter before the feast.",
            "Determine who poisoned the drink.", "Continue the search for Mira's brother.", "Determine the nature of the curse.", "Discuss the treaty with the ambassador."] {
            assert!(!invented_objective("objective", text), "{text}");
        }
    }

    #[test]
    fn threads_open_dedupe_and_cap() {
        let w = World::in_memory().unwrap();
        assert!(w.open_thread(&t("promise", "Bring Mira's brother's sword back from the barrow", 0)).unwrap().is_some());
        // The same promise in other words is refused.
        assert!(w.open_thread(&t("promise", "Bring back the sword of Mira's brother from the barrow", 0)).unwrap().is_none());
        assert!(w.open_thread(&t("quest", "Something unknown", 0)).unwrap().is_none());
        assert!(w.open_thread(&t("mystery", "", 0)).unwrap().is_none());
        let nouns = ["apple", "bridge", "candle", "dagger", "ember", "falcon", "garnet", "harbor", "island", "jasper", "kettle", "lantern", "marble", "needle", "orchid", "pepper", "quartz", "raven", "saddle", "timber"];
        for i in 0..20 {
            w.open_thread(&t("objective", &format!("Fetch {} from {}town", nouns[i], nouns[19 - i]), 0)).unwrap();
        }
        assert_eq!(w.open_threads().unwrap().len(), MAX_OPEN);
    }

    #[test]
    fn threads_update_only_what_was_shown_and_still_open() {
        let w = World::in_memory().unwrap();
        let a = w.open_thread(&t("debt", "Owes Gorran forty silver", 0)).unwrap().unwrap();
        let b = w.open_thread(&t("threat", "The Gray Tide is hunting the courier", 0)).unwrap().unwrap();
        let k = Keeping {
            update: vec![
                UpdateIn { id: a, status: "done".into(), note: "Paid Gorran in full.".into() },
                UpdateIn { id: b, status: "done".into(), note: "Not shown, refused.".into() },
                UpdateIn { id: 999, status: "failed".into(), note: String::new() },
            ],
            open: vec![],
        };
        assert_eq!(w.keep_threads(&k, &[a]).unwrap(), (vec![0], vec![]));
        let all = w.all_threads().unwrap();
        assert_eq!(all.iter().find(|x| x.id == a).unwrap().status, "done");
        assert_eq!(all.iter().find(|x| x.id == b).unwrap().status, "open");
        // A settled thread can't be moved again.
        assert!(!w.update_thread(&UpdateIn { id: a, status: "failed".into(), note: "x".into() }, &[a]).unwrap());
        assert!(!w.update_thread(&UpdateIn { id: b, status: "done".into(), note: String::new() }, &[b]).unwrap());
        assert!(!w.update_thread(&UpdateIn { id: b, status: "done".into(), note: "The Gray Tide is hunting the courier".into() }, &[b]).unwrap());
        // Progress needs a note.
        assert!(!w.update_thread(&UpdateIn { id: b, status: "open".into(), note: String::new() }, &[b]).unwrap());
        assert!(w.update_thread(&UpdateIn { id: b, status: "open".into(), note: "Spotted two of them at the docks.".into() }, &[b]).unwrap());
    }

    #[test]
    fn the_note_tells_each_change_once_and_flags_passed_deadlines() {
        let w = World::in_memory().unwrap();
        let id = w.open_thread(&t("promise", "Meet Mira at the mill by nightfall", 5)).unwrap().unwrap();
        let first = w.threads_note().unwrap().unwrap();
        assert!(first.contains("new: [promise, Mira] Meet Mira at the mill by nightfall"), "{first}");
        assert!(first.contains("in about 5 hours"), "{first}");
        assert!(w.threads_note().unwrap().is_none(), "told once");
        assert!(w.threads_block().unwrap().contains("Meet Mira"));
        w.advance(6 * 60).unwrap();
        let late = w.threads_note().unwrap().unwrap();
        assert!(late.contains("deadline passed: "), "{late}");
        assert!(w.threads_note().unwrap().is_none());
        w.update_thread(&UpdateIn { id, status: "failed".into(), note: "Never made it to the mill.".into() }, &[id]).unwrap();
        let failed = w.threads_note().unwrap().unwrap();
        assert!(failed.contains("failed: [promise, Mira]") && failed.contains("Never made it"), "{failed}");
        assert!(w.threads_block().unwrap().is_empty());
        assert!(w.threads_for_recap().unwrap().contains("Never made it"));
    }

    #[test]
    fn deleting_the_turn_undoes_its_threads() {
        let mut w = World::in_memory().unwrap();
        w.set_turn("m1", "v1").unwrap();
        w.open_thread(&t("mystery", "Who signed the lost ships' manifests", 0)).unwrap();
        w.set_turn("", "").unwrap();
        assert_eq!(w.open_threads().unwrap().len(), 1);
        w.undo(&["m1".to_string()]).unwrap();
        assert!(w.open_threads().unwrap().is_empty());
    }

    #[test]
    fn the_keeper_schema_limits_ids() {
        let s = keeper_schema(&[3, 7]);
        assert_eq!(s["properties"]["update"]["items"]["properties"]["id"]["enum"], json!([3, 7]));
        assert!(keeper_schema(&[])["properties"].get("update").is_none());
        let k: Keeping = serde_json::from_str(r#"{"open":[{"kind":"debt","text":"Owes the ferryman a favor","who":"","due_hours":0}]}"#).unwrap();
        assert!(k.update.is_empty() && k.open.len() == 1);
    }
}
