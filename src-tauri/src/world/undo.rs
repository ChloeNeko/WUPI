//! Undo, redo and versions. Every change to the world made during a turn is journaled,
//! automatically, by SQLite triggers on every table: each insert, update and delete writes both
//! the SQL that reverses it and the SQL that makes it again, tagged with the turn (message id)
//! and, for rerolled messages, the version.
//!
//! - Deleting messages undoes their turns, so the trackers never keep facts about things that
//!   no longer happened. That includes death: delete the message where you died and you're alive.
//! - Rerolling a narrator message stashes what the tracker took from the old version instead of
//!   throwing it away. Cycling back restores it instantly. The referee's outcome (journaled under
//!   the player's message) is untouched by rerolls: dice never reroll.
//! - Checkpoints mark major moments, so Try Again can rewind to just before the latest one.
//!
//! Every sync runs in one transaction: if anything fails partway (or the app dies), the world is
//! exactly as it was before the sync started.

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use super::{err, Result, World};

/// Every table that holds story state. Memory has its own cleanup (its search indexes are
/// virtual tables, which can't carry triggers).
const JOURNALED: [&str; 34] = [
    "meta",
    "factions",
    "locations",
    "routes",
    "entities",
    "npc_minds",
    "npc_memories",
    "facts",
    "beliefs",
    "hearsay",
    "wanted",
    "threads",
    "party",
    "errands",
    "jobs",
    "effects",
    "relationships",
    "item_types",
    "items",
    "features",
    "knowledge",
    "settlements",
    "market",
    "accounts",
    "ledger",
    "holdings",
    "projects",
    "events",
    "rolls",
    "checkpoints",
    "skills",
    "abilities",
    "vendors",
    "episodes",
];

/// (Re)creates the journal triggers, matching the current columns of every table.
pub(super) fn install(db: &Connection) -> Result<()> {
    let mut sql = String::new();
    for t in JOURNALED {
        let cols: Vec<String> = {
            let mut stmt = db.prepare(&format!("PRAGMA table_info(\"{t}\")")).map_err(err)?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let names = cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(",");
        let set = |row: &str| cols.iter().map(|c| format!("\"{c}\"='||quote({row}.\"{c}\")||'")).collect::<Vec<_>>().join(",");
        let vals = |row: &str| cols.iter().map(|c| format!("'||quote({row}.\"{c}\")||'")).collect::<Vec<_>>().join(",");
        let insert = |row: &str| format!("'INSERT INTO \"{t}\" (rowid,{names}) VALUES('||{row}.rowid||',{})'", vals(row));
        let update = |row: &str, key: &str| format!("'UPDATE \"{t}\" SET {} WHERE rowid='||{key}.rowid", set(row));
        let delete = |row: &str| format!("'DELETE FROM \"{t}\" WHERE rowid='||{row}.rowid");
        let row = |r: &str| std::iter::once(format!("{r}.rowid")).chain(cols.iter().map(|c| format!("{r}.\"{c}\""))).collect::<Vec<_>>().join(",");
        let when = "WHEN (SELECT turn FROM undo_state WHERE id = 1) IS NOT NULL";
        // An update that leaves the row as it was has nothing to undo, so it isn't journaled.
        let changed = format!("{when} AND ({}) IS NOT ({})", row("OLD"), row("NEW"));
        let log = "INSERT INTO undo_log (turn, variant, sql, redo) SELECT turn, variant,";
        sql += &format!(
            "DROP TRIGGER IF EXISTS undo_{t}_i; DROP TRIGGER IF EXISTS undo_{t}_u; DROP TRIGGER IF EXISTS undo_{t}_d;
             CREATE TRIGGER undo_{t}_i AFTER INSERT ON \"{t}\" {when} BEGIN
               {log} {}, {} FROM undo_state WHERE id = 1; END;
             CREATE TRIGGER undo_{t}_u AFTER UPDATE ON \"{t}\" {changed} BEGIN
               {log} {}, {} FROM undo_state WHERE id = 1; END;
             CREATE TRIGGER undo_{t}_d AFTER DELETE ON \"{t}\" {when} BEGIN
               {log} {}, {} FROM undo_state WHERE id = 1; END;\n",
            delete("NEW"),
            insert("NEW"),
            update("OLD", "OLD"),
            update("NEW", "NEW"),
            insert("OLD"),
            delete("OLD"),
        );
    }
    db.execute_batch(&sql).map_err(err)
}

/// The table and row one journal entry's SQL acts on, as `install` writes it: `INSERT INTO "t"
/// (rowid,...) VALUES(N,...)`, `UPDATE "t" SET ... WHERE rowid=N` or `DELETE FROM "t" WHERE
/// rowid=N`. None for anything else.
fn touched_row(sql: &str) -> Option<(String, i64)> {
    let open = sql.find('"')?;
    let close = open + 1 + sql[open + 1..].find('"')?;
    let table = sql[open + 1..close].to_string();
    let digits = |s: &str| -> Option<i64> {
        let n: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
        n.parse().ok()
    };
    let row = if sql.starts_with("INSERT INTO") {
        digits(&sql[sql.find("VALUES(")? + "VALUES(".len()..])?
    } else if sql.starts_with("UPDATE") || sql.starts_with("DELETE FROM") {
        digits(&sql[sql.rfind("WHERE rowid=")? + "WHERE rowid=".len()..])?
    } else {
        return None;
    };
    Some((table, row))
}

/// A message still in the story. `variant` identifies the version on screen for narrator
/// messages (empty for player messages).
#[derive(Clone, Debug)]
pub struct Live {
    pub id: String,
    pub variant: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SyncReport {
    /// Turns whose changes were undone for good (their messages are gone).
    pub undone: Vec<String>,
    /// (turn, version) put aside because another version is on screen.
    pub stashed: Vec<(String, String)>,
    /// (turn, version) brought back from the stash.
    pub restored: Vec<(String, String)>,
    /// The newest message was reworded and kept what happened (sync_as).
    pub reworded: bool,
}

/// What the story's ending looks like right now.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fate {
    pub dead: bool,
    /// The message whose turn the player died in.
    pub death_turn: Option<String>,
    /// The message to rewind to (and remove) for Try Again: the latest major moment.
    pub checkpoint: Option<String>,
    /// A scenario ending reached: {"name", "kind"}.
    pub ending: Option<serde_json::Value>,
    /// The part of the story's day (night, dawn, morning, midday, afternoon, evening), so the
    /// sky behind the story can follow its clock.
    pub sky: String,
    /// What the tracker just read from the newest reply, for the change notice. Only on the
    /// sync that tracked it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<TrackedChanges>,
    /// The cast's people known to be elsewhere or dead (World::away_of), for the portraits
    /// beside the message box. Only on the syncs and turns that read it (Ai::with_away).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub away: Option<Vec<String>>,
    /// The people who matter that the player character can see now, besides the cast
    /// (World::people_here): their portraits join the cast's. Read with `away`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub here: Option<Vec<String>>,
    /// Something about the save the player should know (Stories::warning). Said once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// What the tracker changed after one reply, in the player's words (delta::notice_lines).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackedChanges {
    /// The reply it read: the notice's Undo names it (ai_untrack).
    pub reply: String,
    pub lines: Vec<String>,
}

impl World {
    /// Starts journaling changes under a turn (a message id) and version. An empty turn stops
    /// journaling, for things that should never be undone, like setting up a new story.
    pub fn set_turn(&mut self, turn: &str, variant: &str) -> Result<()> {
        let t = if turn.is_empty() { None } else { Some(turn) };
        self.db.execute("UPDATE undo_state SET turn = ?1, variant = ?2 WHERE id = 1", params![t, variant]).map_err(err)?;
        self.turn = turn.to_string();
        Ok(())
    }

    /// Turns that have journaled changes, oldest first.
    pub fn logged_turns(&self) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT turn FROM undo_log GROUP BY turn ORDER BY MIN(seq)").map_err(err)?;
        let rows = stmt.query_map([], |r| r.get(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /* Death and checkpoints */

    /// The player died this turn. Journaled like any change, so deleting the turn undoes it.
    /// What can't happen is coming back to life without a reason the world allows; that's for
    /// the tracker's validation to enforce.
    pub fn record_death(&self) -> Result<()> {
        if self.meta("death_turn")?.is_none() {
            self.set_meta("death_turn", &self.turn)?;
        }
        Ok(())
    }

    /// Marks this turn as a major moment: entering a boss chamber, a fight starting, a deadly
    /// encounter. Try Again rewinds to just before the latest one.
    pub fn mark_checkpoint(&self, reason: &str) -> Result<()> {
        self.db
            .execute("INSERT INTO checkpoints (turn, reason, at) VALUES (?1, ?2, ?3)", params![self.turn, reason, self.now()?])
            .map(|_| ())
            .map_err(err)
    }

    pub fn fate(&self) -> Result<Fate> {
        let death_turn = self.meta("death_turn")?;
        let checkpoint = self
            .db
            .query_row("SELECT turn FROM checkpoints ORDER BY id DESC LIMIT 1", [], |r| r.get(0))
            .optional()
            .map_err(err)?;
        let ending = self.meta("ending")?.and_then(|j| serde_json::from_str(&j).ok());
        let sky = format!("{:?}", super::clock::part(self.now()?)).to_lowercase();
        Ok(Fate { dead: death_turn.is_some(), death_turn, checkpoint, ending, sky, changes: None, away: None, here: None, warning: None })
    }

    /// Empties the world so story setup can build it again from a different opening. Only for a
    /// story nobody has played yet (Ai::restart_if_reopened). Its memories go too; the Codex
    /// index is the card's, not the story's, and stays.
    pub fn start_over(&mut self) -> Result<()> {
        self.quietly(|w| {
            for t in JOURNALED.iter().rev() {
                w.db.execute(&format!("DELETE FROM \"{t}\""), []).map_err(err)?;
            }
            w.db
                .execute_batch(
                    "DELETE FROM undo_log; DELETE FROM undo_stash;
                     INSERT OR IGNORE INTO accounts (id, owner_kind, owner_id, name) VALUES (0, 'world', NULL, 'World');",
                )
                .map_err(err)
        })?;
        for t in self.memory_turns("turn")? {
            self.forget_turn(&t)?;
        }
        self.db.execute_batch("DELETE FROM memory_sources; DELETE FROM memory_edits; DELETE FROM story_settings; DELETE FROM personal_vectors; DELETE FROM evidence_notes; DELETE FROM episodes;").map_err(err)?;
        Ok(())
    }

    /* Sync */

    /// Brings the world in line with the messages in the story: undoes turns whose messages are
    /// gone, stashes the version of a rerolled message, and swaps versions of the newest message
    /// when the player cycles between them. All in one transaction.
    #[cfg(test)]
    pub fn sync(&mut self, live: &[Live], reroll_of: Option<&str>) -> Result<SyncReport> {
        self.sync_as(live, reroll_of, None)
    }

    /// `sync`, with `reworded` the newest message the player just reworded with Fix Wording:
    /// its words changed and what happened stays, so what its old wording did becomes the new
    /// wording's, with nothing undone and nothing read again. Read again, a reworded reply had
    /// the tracker re-run and its changes taken apart and put back (friend's logs, Dec 2026).
    pub fn sync_as(&mut self, live: &[Live], reroll_of: Option<&str>, reworded: Option<&str>) -> Result<SyncReport> {
        self.quietly(|w| {
            let ids: HashSet<&str> = live.iter().map(|l| l.id.as_str()).collect();
            let mut dead: Vec<String> = w.logged_turns()?.into_iter().filter(|t| !ids.contains(t.as_str())).collect();
            let mut report = SyncReport::default();

            // A reroll in progress: keep the old version's changes for later.
            if let Some(r) = reroll_of && dead.iter().any(|t| t == r) && w.is_suffix(r)? {
                if let Some(v) = w.logged_variant(r)? {
                    w.stash(r, &v)?;
                    report.stashed.push((r.to_string(), v));
                }
                dead.retain(|t| t != r);
            }

            if !dead.is_empty() {
                report.undone = w.undo_suffix(&dead)?;
                for t in &report.undone {
                    w.db.execute("DELETE FROM undo_stash WHERE turn = ?1", params![t]).map_err(err)?;
                }
            }
            // Stashed versions of messages that no longer exist at all.
            let stale: Vec<String> = {
                let mut stmt = w.db.prepare("SELECT DISTINCT turn FROM undo_stash").map_err(err)?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
                rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)?.into_iter().filter(|t| !ids.contains(t.as_str()) && Some(t.as_str()) != reroll_of).collect()
            };
            for t in stale {
                w.db.execute("DELETE FROM undo_stash WHERE turn = ?1", params![t]).map_err(err)?;
            }

            // Version cycling on the newest message.
            if let Some(last) = live.last().filter(|l| !l.variant.is_empty()) {
                let logged = w.logged_variant(&last.id)?;
                if let Some(old) = logged.as_deref().filter(|v| *v != last.variant && reworded == Some(last.id.as_str())) {
                    w.reword(&last.id, old, &last.variant)?;
                    report.reworded = true;
                } else if logged.as_deref() != Some(last.variant.as_str()) {
                    let free = match &logged {
                        Some(v) if w.is_suffix(&last.id)? => {
                            w.stash(&last.id, v)?;
                            report.stashed.push((last.id.clone(), v.clone()));
                            true
                        }
                        Some(_) => false,
                        None => true,
                    };
                    if free && w.unstash_if_it_fits(&last.id, &last.variant)? {
                        report.restored.push((last.id.clone(), last.variant.clone()));
                    }
                }
            }
            if !report.undone.is_empty() || !report.stashed.is_empty() {
                w.prune_orphans()?;
            }
            Ok(report)
        })
    }

    /// Takes back every turn but these: what a branch of the story keeps (ai_branch_story).
    pub fn cut_to(&mut self, kept: &[String]) -> Result<Vec<String>> {
        let kept: HashSet<&str> = kept.iter().map(String::as_str).collect();
        let gone: Vec<String> = self.logged_turns()?.into_iter().filter(|t| !kept.contains(t.as_str())).collect();
        if gone.is_empty() { Ok(Vec::new()) } else { self.undo(&gone) }
    }

    /// Undoes the given turns and everything journaled after them. Returns every turn undone.
    pub fn undo(&mut self, turns: &[String]) -> Result<Vec<String>> {
        self.quietly(|w| {
            let undone = w.undo_suffix(turns)?;
            w.prune_orphans()?;
            Ok(undone)
        })
    }

    /// After an undo: whatever was built on top of a place the undo took away (the place a
    /// removed turn's journey made, filled in later without journaling) goes with it. Left
    /// behind, it would sit nowhere, or under a new place that reused the id. Runs with foreign
    /// keys off, so cascades are done here by hand.
    fn prune_orphans(&self) -> Result<()> {
        let run = |sql: &str| self.db.execute(sql, []).map_err(err);
        for _ in 0..12 {
            let n = run("DELETE FROM locations WHERE parent_id IS NOT NULL AND parent_id NOT IN (SELECT id FROM locations)")?;
            if n == 0 {
                break;
            }
        }
        const NO_PLACE: &str = "NOT IN (SELECT id FROM locations)";
        run(&format!("DELETE FROM routes WHERE a {NO_PLACE} OR b {NO_PLACE} OR (waypoint_id IS NOT NULL AND waypoint_id {NO_PLACE})"))?;
        run(&format!("DELETE FROM entities WHERE kind != 'player' AND location_id IS NOT NULL AND location_id {NO_PLACE}"))?;
        run(&format!("DELETE FROM features WHERE location_id {NO_PLACE}"))?;
        run(&format!("DELETE FROM settlements WHERE location_id {NO_PLACE}"))?;
        run(&format!("DELETE FROM market WHERE location_id {NO_PLACE}"))?;
        run(&format!("DELETE FROM hearsay WHERE location_id {NO_PLACE}"))?;
        run(&format!("DELETE FROM wanted WHERE location_id {NO_PLACE}"))?;
        run(&format!("DELETE FROM items WHERE location_id IS NOT NULL AND location_id {NO_PLACE}"))?;
        run(&format!("UPDATE npc_minds SET home_id = NULL WHERE home_id IS NOT NULL AND home_id {NO_PLACE}"))?;
        run(&format!("UPDATE facts SET location_id = NULL WHERE location_id IS NOT NULL AND location_id {NO_PLACE}"))?;
        run(&format!("UPDATE events SET location_id = NULL WHERE location_id IS NOT NULL AND location_id {NO_PLACE}"))?;
        run(&format!("UPDATE memories SET location_id = NULL WHERE location_id IS NOT NULL AND location_id {NO_PLACE}"))?;
        const NO_ONE: &str = "NOT IN (SELECT id FROM entities)";
        run(&format!("DELETE FROM items WHERE owner_id IS NOT NULL AND owner_id {NO_ONE}"))?;
        for t in ["npc_minds", "npc_memories", "beliefs", "wanted", "skills", "abilities", "vendors", "party", "effects"] {
            run(&format!("DELETE FROM {t} WHERE entity_id {NO_ONE}"))?;
        }
        run(&format!("DELETE FROM relationships WHERE a {NO_ONE} OR b {NO_ONE}"))?;
        run(&format!("DELETE FROM errands WHERE agent_id {NO_ONE}"))?;
        run(&format!("DELETE FROM jobs WHERE worker_id {NO_ONE}"))?;
        for (subject, table) in [("location", "locations"), ("route", "routes"), ("feature", "features"), ("entity", "entities"), ("item", "items")] {
            run(&format!("DELETE FROM knowledge WHERE subject = '{subject}' AND subject_id NOT IN (SELECT id FROM {table})"))?;
        }
        Ok(())
    }

    /// Runs `f` in one transaction with journaling and foreign keys off, restoring both after.
    fn quietly<T>(&mut self, f: impl FnOnce(&mut World) -> Result<T>) -> Result<T> {
        let keep_turn = self.turn.clone();
        let keep_variant: String = self.db.query_row("SELECT variant FROM undo_state WHERE id = 1", [], |r| r.get(0)).map_err(err)?;
        self.set_turn("", "")?;
        self.db.execute_batch("PRAGMA foreign_keys = OFF; BEGIN IMMEDIATE;").map_err(err)?;
        let out = f(self);
        let end = if out.is_ok() { self.db.execute_batch("COMMIT;") } else { self.db.execute_batch("ROLLBACK;") };
        self.db.execute_batch("PRAGMA foreign_keys = ON;").map_err(err)?;
        self.set_turn(&keep_turn, &keep_variant)?;
        end.map_err(err)?;
        out
    }

    /// What one wording of a message did, handed to its new wording: the journal, and the marks
    /// that say which version was tracked, performed and read for threads.
    fn reword(&self, turn: &str, from: &str, to: &str) -> Result<()> {
        self.db.execute("UPDATE episodes SET variant=?3 WHERE turn=?1 AND variant=?2", params![turn, from, to]).map_err(err)?;
        self.db.execute("UPDATE undo_log SET variant = ?3 WHERE turn = ?1 AND variant = ?2", params![turn, from, to]).map_err(err)?;
        for key in [format!("tracked:{turn}"), format!("performed:{turn}")] {
            if self.meta(&key)?.as_deref() == Some(from) {
                self.set_meta(&key, to)?;
            }
        }
        if self.meta("threads_upto")?.as_deref() == Some(format!("{turn}:{from}").as_str()) {
            self.set_meta("threads_upto", &format!("{turn}:{to}"))?;
        }
        let span = format!("tracked_span:{turn}");
        if let Some(v) = self.meta(&span)? && let Some(head) = v.strip_suffix(&format!(",{from}")) {
            self.set_meta(&span, &format!("{head},{to}"))?;
        }
        Ok(())
    }

    fn logged_variant(&self, turn: &str) -> Result<Option<String>> {
        self.db
            .query_row("SELECT variant FROM undo_log WHERE turn = ?1 ORDER BY seq DESC LIMIT 1", params![turn], |r| r.get(0))
            .optional()
            .map_err(err)
    }

    /// Keeps where the batch the tracker read from a reply sits in the journal ("from,to,variant"),
    /// for the change notice's Undo. Kept outside the journal (call with no turn set), and only
    /// for the newest reply, the only one whose reading can still be taken back.
    pub fn keep_tracked_span(&self, reply: &str, span: &str) -> Result<()> {
        let key = format!("tracked_span:{reply}");
        self.db.execute("DELETE FROM meta WHERE key LIKE 'tracked_span:%' AND key != ?1", params![key]).map_err(err)?;
        self.set_meta(&key, span)
    }

    /// The newest journal entry's position, 0 when the journal is empty. Taken before and after a
    /// batch of changes, it marks which entries that batch wrote (`untrack`).
    pub fn journal_end(&self) -> Result<i64> {
        self.db.query_row("SELECT COALESCE(MAX(seq), 0) FROM undo_log", [], |r| r.get(0)).map_err(err)
    }

    /// Takes back one batch of a turn's changes: the entries after `from` up to `to`, written
    /// under `turn` (what the tracker read from a reply, for the change notice's Undo). False,
    /// changing nothing, when they're gone or another turn has journaled anything since (the
    /// story moved on, and only the newest reply's reading can be taken back).
    ///
    /// Changes made after the batch under the same turn (people's reactions to the same reply)
    /// stay, unless they touched a row the batch touched: then everything from the batch on is
    /// undone together, as deleting the reply would, so no change is left resting on one that's
    /// gone.
    pub fn untrack(&mut self, turn: &str, from: i64, to: i64) -> Result<bool> {
        self.quietly(|w| {
            let others: i64 = w
                .db
                .query_row("SELECT COUNT(*) FROM undo_log WHERE seq > ?1 AND turn != ?2", params![to, turn], |r| r.get(0))
                .map_err(err)?;
            if others > 0 {
                return Ok(false);
            }
            let mine: Vec<(i64, String)> = {
                let mut stmt = w.db.prepare("SELECT seq, sql FROM undo_log WHERE seq > ?1 AND seq <= ?2 AND turn = ?3 ORDER BY seq DESC").map_err(err)?;
                let rows = stmt.query_map(params![from, to, turn], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            if mine.is_empty() {
                return Ok(false);
            }
            let later: HashSet<(String, i64)> = {
                let mut stmt = w.db.prepare("SELECT sql FROM undo_log WHERE seq > ?1").map_err(err)?;
                let rows = stmt.query_map(params![to], |r| r.get::<_, String>(0)).map_err(err)?;
                let sqls: Vec<String> = rows.collect::<std::result::Result<_, _>>().map_err(err)?;
                sqls.iter().filter_map(|s| touched_row(s)).collect()
            };
            let clash = mine.iter().any(|(_, s)| touched_row(s).is_none_or(|k| later.contains(&k)));
            if clash {
                let first = mine.iter().map(|(seq, _)| *seq).min().unwrap_or(from + 1);
                let steps: Vec<String> = {
                    let mut stmt = w.db.prepare("SELECT sql FROM undo_log WHERE seq >= ?1 ORDER BY seq DESC").map_err(err)?;
                    let rows = stmt.query_map(params![first], |r| r.get(0)).map_err(err)?;
                    rows.collect::<std::result::Result<_, _>>().map_err(err)?
                };
                for s in &steps {
                    w.step(s).map_err(|e| format!("undo step failed: {e} ({s})"))?;
                }
                w.db.execute("DELETE FROM undo_log WHERE seq >= ?1", params![first]).map_err(err)?;
            } else {
                for (seq, s) in &mine {
                    w.step(s).map_err(|e| format!("undo step failed: {e} ({s})"))?;
                    w.db.execute("DELETE FROM undo_log WHERE seq = ?1", params![seq]).map_err(err)?;
                }
            }
            w.prune_orphans()?;
            Ok(true)
        })
    }

    /// True when nothing from any other turn was journaled after this turn started.
    fn is_suffix(&self, turn: &str) -> Result<bool> {
        let n: i64 = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM undo_log WHERE turn != ?1 AND seq > (SELECT MIN(seq) FROM undo_log WHERE turn = ?1)",
                params![turn],
                |r| r.get(0),
            )
            .map_err(err)?;
        Ok(n == 0)
    }

    /// Runs one step of taking changes back. Work done outside any turn (a place built ahead of
    /// the player, a note of what was read) gets the numbers of rows the turn deleted, and a row
    /// coming back then found its place taken: every sync after that failed, for good. The one
    /// that came later moves over.
    fn step(&self, sql: &str) -> Result<()> {
        let Some((table, row)) = Some(sql).filter(|s| s.starts_with("INSERT INTO")).and_then(touched_row).filter(|(t, _)| JOURNALED.contains(&t.as_str())) else {
            return self.db.execute_batch(sql).map_err(err);
        };
        if self.make_room(&table, row)? {
            return self.db.execute_batch(sql).map_err(err);
        }
        // Rows known by what they say (a note by its key) and not by their number: the one coming
        // back also takes over from a newer one that says the same.
        self.db.execute_batch(&sql.replacen("INSERT INTO", "INSERT OR REPLACE INTO", 1)).map_err(err)
    }

    /// Gives whatever sits at this row a number of its own, everywhere it's named. Says whether
    /// the table's rows are named by number at all.
    fn make_room(&self, table: &str, row: i64) -> Result<bool> {
        let key: Vec<(String, String)> = {
            let mut stmt = self.db.prepare(&format!("SELECT name, type FROM pragma_table_info('{table}') WHERE pk > 0")).map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let id = match key.as_slice() {
            [(name, kind)] if kind.eq_ignore_ascii_case("INTEGER") => Some(name),
            _ => None,
        };
        let taken: bool = self.db.query_row(&format!("SELECT EXISTS (SELECT 1 FROM \"{table}\" WHERE rowid = ?1)"), params![row], |r| r.get(0)).map_err(err)?;
        // A row numbered by what it belongs to (someone's mind, by who they are) has no other
        // number to take: the one coming back replaces it.
        let own = id.is_some_and(|c| c == "id");
        if !taken {
            return Ok(own);
        }
        if id.is_some() && !own {
            return Ok(false);
        }
        let free: i64 = self.db.query_row(&format!("SELECT MAX(rowid) + 1 FROM \"{table}\""), [], |r| r.get(0)).map_err(err)?;
        self.db.execute(&format!("UPDATE \"{table}\" SET rowid = ?2 WHERE rowid = ?1"), params![row, free]).map_err(err)?;
        if own {
            let refs: Vec<(String, String)> = {
                let mut stmt = self
                    .db
                    .prepare("SELECT m.name, f.\"from\" FROM sqlite_master m, pragma_foreign_key_list(m.name) f WHERE m.type = 'table' AND f.\"table\" = ?1")
                    .map_err(err)?;
                let rows = stmt.query_map(params![table], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (t, column) in refs {
                self.db.execute(&format!("UPDATE \"{t}\" SET \"{column}\" = ?2 WHERE \"{column}\" = ?1"), params![row, free]).map_err(err)?;
            }
            let subject = [("location", "locations"), ("route", "routes"), ("feature", "features"), ("entity", "entities"), ("item", "items")].iter().find(|(_, t)| *t == table);
            if let Some((subject, _)) = subject {
                self.db.execute("UPDATE knowledge SET subject_id = ?2 WHERE subject = ?3 AND subject_id = ?1", params![row, free, subject]).map_err(err)?;
            }
        }
        Ok(own)
    }

    fn undo_suffix(&self, turns: &[String]) -> Result<Vec<String>> {
        let mut from: Option<i64> = None;
        for t in turns {
            let s: Option<i64> = self.db.query_row("SELECT MIN(seq) FROM undo_log WHERE turn = ?1", params![t], |r| r.get(0)).map_err(err)?;
            if let Some(s) = s {
                from = Some(from.map_or(s, |f: i64| f.min(s)));
            }
        }
        let Some(from) = from else { return Ok(Vec::new()) };
        let undone: Vec<String> = {
            let mut stmt = self.db.prepare("SELECT turn FROM undo_log WHERE seq >= ?1 GROUP BY turn ORDER BY MIN(seq)").map_err(err)?;
            let rows = stmt.query_map(params![from], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let steps: Vec<String> = {
            let mut stmt = self.db.prepare("SELECT sql FROM undo_log WHERE seq >= ?1 ORDER BY seq DESC").map_err(err)?;
            let rows = stmt.query_map(params![from], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for s in &steps {
            self.step(s).map_err(|e| format!("undo step failed: {e} ({s})"))?;
        }
        self.db.execute("DELETE FROM undo_log WHERE seq >= ?1", params![from]).map_err(err)?;
        Ok(undone)
    }

    /// Undoes a turn's changes and keeps them aside under its version.
    fn stash(&self, turn: &str, variant: &str) -> Result<()> {
        let rows: Vec<(String, String)> = {
            let mut stmt = self.db.prepare("SELECT sql, redo FROM undo_log WHERE turn = ?1 ORDER BY seq").map_err(err)?;
            let rows = stmt.query_map(params![turn], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (undo, _) in rows.iter().rev() {
            self.step(undo).map_err(|e| format!("stash step failed: {e} ({undo})"))?;
        }
        self.db.execute("DELETE FROM undo_stash WHERE turn = ?1 AND variant = ?2", params![turn, variant]).map_err(err)?;
        for (i, (undo, redo)) in rows.iter().enumerate() {
            self.db
                .execute(
                    "INSERT INTO undo_stash (turn, variant, ord, sql, redo) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![turn, variant, i as i64, undo, redo],
                )
                .map_err(err)?;
        }
        self.db.execute("DELETE FROM undo_log WHERE turn = ?1", params![turn]).map_err(err)?;
        Ok(())
    }

    /// `unstash`, or nothing at all when the world has moved on in a way the version's changes no
    /// longer fit (a place built since took a number they used). They're let go then, and the
    /// version is read again like a new one. Failing the sync instead held up every turn after it.
    fn unstash_if_it_fits(&self, turn: &str, variant: &str) -> Result<bool> {
        self.db.execute_batch("SAVEPOINT version").map_err(err)?;
        match self.unstash(turn, variant) {
            Ok(done) => self.db.execute_batch("RELEASE version").map_err(err).map(|_| done),
            Err(e) => {
                eprintln!("[world] a version of the reply no longer fits and will be read again: {e}");
                self.db.execute_batch("ROLLBACK TO version; RELEASE version").map_err(err)?;
                self.db.execute("DELETE FROM undo_stash WHERE turn = ?1 AND variant = ?2", params![turn, variant]).map_err(err)?;
                Ok(false)
            }
        }
    }

    /// Replays a stashed version's changes. False if there is nothing stashed for it.
    fn unstash(&self, turn: &str, variant: &str) -> Result<bool> {
        let rows: Vec<(String, String)> = {
            let mut stmt = self.db.prepare("SELECT sql, redo FROM undo_stash WHERE turn = ?1 AND variant = ?2 ORDER BY ord").map_err(err)?;
            let rows = stmt.query_map(params![turn, variant], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        if rows.is_empty() {
            return Ok(false);
        }
        for (undo, redo) in &rows {
            self.db.execute_batch(redo).map_err(|e| format!("restore step failed: {e} ({redo})"))?;
            self.db
                .execute("INSERT INTO undo_log (turn, variant, sql, redo) VALUES (?1, ?2, ?3, ?4)", params![turn, variant, undo, redo])
                .map_err(err)?;
        }
        // A wording edit retains the original serialized redo. Reconcile
        // its provenance and idempotency markers with the restored variant.
        self.db.execute("UPDATE episodes SET variant=?2 WHERE turn=?1 AND variant<>?2",params![turn,variant]).map_err(err)?;
        for key in [format!("tracked:{turn}"),format!("performed:{turn}")] {
            if self.meta(&key)?.is_some_and(|v| v != variant) { self.set_meta(&key,variant)?; }
        }
        self.db.execute("DELETE FROM undo_stash WHERE turn = ?1 AND variant = ?2", params![turn, variant]).map_err(err)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::economy::WORLD_ACCOUNT;
    use super::*;

    fn count(w: &World, sql: &str) -> i64 {
        w.db.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn live(ids: &[(&str, &str)]) -> Vec<Live> {
        ids.iter().map(|(i, v)| Live { id: i.to_string(), variant: v.to_string() }).collect()
    }

    #[test]
    fn what_was_read_from_a_reply_can_be_taken_back_on_its_own() {
        assert_eq!(touched_row("INSERT INTO \"items\" (rowid,\"id\") VALUES(12,12)"), Some(("items".into(), 12)));
        assert_eq!(touched_row("UPDATE \"meta\" SET \"value\"='WHERE rowid=9' WHERE rowid=3"), Some(("meta".into(), 3)));
        assert_eq!(touched_row("DELETE FROM \"entities\" WHERE rowid=7"), Some(("entities".into(), 7)));
        assert_eq!(touched_row("VACUUM"), None);

        let mut w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        let p = w.add_entity("player", "Rook", Some(town), 1).unwrap();
        let oda = w.add_entity("npc", "Oda", Some(town), 1).unwrap();
        let t0 = w.now().unwrap();

        // The reply's reading: time passes and a stranger arrives. Then, under the same reply,
        // someone's feelings move (the Performer), on a row the reading never touched.
        w.set_turn("r1", "v1").unwrap();
        let from = w.journal_end().unwrap();
        w.advance(90).unwrap();
        let stranger = w.add_entity("npc", "Stranger", Some(town), 1).unwrap();
        let to = w.journal_end().unwrap();
        w.db.execute("UPDATE entities SET health = 80 WHERE id = ?1", params![oda]).unwrap();
        w.set_turn("", "").unwrap();

        assert!(w.untrack("r1", from, to).unwrap());
        assert_eq!(w.now().unwrap(), t0, "the time it read is taken back");
        assert_eq!(count(&w, &format!("SELECT COUNT(*) FROM entities WHERE id = {stranger}")), 0, "so is the stranger");
        assert_eq!(count(&w, &format!("SELECT health FROM entities WHERE id = {oda}")), 80, "the reaction stays");
        assert!(!w.untrack("r1", from, to).unwrap(), "once");

        // Deleting the reply still undoes what stayed.
        w.sync(&live(&[]), None).unwrap();
        assert_eq!(count(&w, &format!("SELECT health FROM entities WHERE id = {oda}")), 100);

        // A later change to the same row goes with it, rather than resting on what's undone.
        w.set_turn("r2", "v1").unwrap();
        let from = w.journal_end().unwrap();
        w.move_entity(p, town).unwrap();
        w.db.execute("UPDATE entities SET health = 50 WHERE id = ?1", params![p]).unwrap();
        let to = w.journal_end().unwrap();
        w.db.execute("UPDATE entities SET health = 40 WHERE id = ?1", params![p]).unwrap();
        w.set_turn("", "").unwrap();
        assert!(w.untrack("r2", from, to).unwrap());
        assert_eq!(count(&w, &format!("SELECT health FROM entities WHERE id = {p}")), 100);
        assert_eq!(count(&w, "SELECT COUNT(*) FROM undo_log WHERE turn = 'r2'"), 0);

        // Once the story has moved on to another turn, it's too late.
        w.set_turn("r3", "v1").unwrap();
        let from = w.journal_end().unwrap();
        w.advance(30).unwrap();
        let to = w.journal_end().unwrap();
        w.set_turn("p4", "").unwrap();
        w.advance(5).unwrap();
        w.set_turn("", "").unwrap();
        let now = w.now().unwrap();
        assert!(!w.untrack("r3", from, to).unwrap());
        assert_eq!(w.now().unwrap(), now, "nothing changed");
    }

    #[test]
    fn deleting_messages_rewinds_the_world() {
        let mut w = World::in_memory().unwrap();
        // Story setup is permanent.
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        let p = w.add_entity("player", "Rook", Some(town), 1).unwrap();
        let purse = w.purse(p).unwrap();
        w.transfer(WORLD_ACCOUNT, purse, 100, "start").unwrap();
        let t0 = w.now().unwrap();

        w.set_turn("m1", "").unwrap();
        let woods = w.add_location(None, "wilds", "Deep Woods", 6, "generated").unwrap();
        w.move_entity(p, woods).unwrap();
        w.transfer(purse, WORLD_ACCOUNT, 30, "toll").unwrap();
        w.advance(120).unwrap();
        w.learn("location", woods, "known").unwrap();

        w.set_turn("m2", "").unwrap();
        let g = w.add_entity("group", "Wolves", Some(woods), 3).unwrap();
        w.db.execute("UPDATE entities SET health = 40 WHERE id = ?1", params![p]).unwrap();
        w.add_settlement(town, 3, 2).unwrap();
        w.add_settlement(town, 1, 2).unwrap(); // a REPLACE

        assert_eq!(w.sync(&live(&[("m1", "")]), None).unwrap().undone, vec!["m2".to_string()]);
        assert_eq!(count(&w, &format!("SELECT COUNT(*) FROM entities WHERE id = {g}")), 0);
        assert_eq!(count(&w, &format!("SELECT health FROM entities WHERE id = {p}")), 100);
        assert_eq!(count(&w, "SELECT COUNT(*) FROM settlements"), 0);
        assert_eq!(w.entity_location(p).unwrap(), Some(woods));

        w.sync(&[], None).unwrap();
        assert_eq!(w.entity_location(p).unwrap(), Some(town));
        assert_eq!(w.balance(purse).unwrap(), 100);
        assert_eq!(w.now().unwrap(), t0);
        assert_eq!(count(&w, &format!("SELECT COUNT(*) FROM locations WHERE id = {woods}")), 0);
        assert_eq!(count(&w, "SELECT COUNT(*) FROM knowledge"), 0);
        assert!(w.logged_turns().unwrap().is_empty());
    }

    #[test]
    fn taking_back_a_turn_takes_back_the_place_it_made_and_what_was_built_there() {
        // Playtest 4: Replay From Here left a whole phantom town, its road and its people.
        let mut w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Marrowick", 2, "authored").unwrap();
        let p = w.add_entity("player", "Senna", Some(town), 2).unwrap();
        w.set_turn("m1", "").unwrap();
        let far = w.add_location(None, "settlement", "Half Tide", 3, "generated").unwrap();
        let road = w.add_route(town, far, "road", 9.0, 2).unwrap();
        w.move_entity(p, far).unwrap();
        // Built later, off the journal, the way places are filled in.
        w.set_turn("", "").unwrap();
        let cliffs = w.add_location(Some(far), "wilds", "The Cliffs", 4, "generated").unwrap();
        let abbey = w.add_location(Some(cliffs), "dungeon", "The Drowned Abbey", 6, "generated").unwrap();
        w.add_route(far, abbey, "trail", 3.0, 4).unwrap();
        let keeper = w.add_entity("npc", "Keeper", Some(abbey), 2).unwrap();
        w.db.execute("INSERT INTO items (name, owner_id) VALUES ('Lamp', ?1)", params![keeper]).unwrap();
        w.db.execute("INSERT INTO items (name, location_id) VALUES ('Rope', ?1)", params![cliffs]).unwrap();
        w.learn("route", road, "known").unwrap();
        let gone = w.undo(&["m1".into()]).unwrap();
        assert_eq!(gone, vec!["m1".to_string()]);
        assert_eq!(w.entity_location(p).unwrap(), Some(town));
        assert_eq!(count(&w, "SELECT COUNT(*) FROM locations"), 1, "only Marrowick is left");
        assert_eq!(count(&w, "SELECT COUNT(*) FROM routes"), 0);
        assert_eq!(count(&w, "SELECT COUNT(*) FROM entities WHERE kind != 'player'"), 0);
        assert_eq!(count(&w, "SELECT COUNT(*) FROM items"), 0);
        assert_eq!(count(&w, "SELECT COUNT(*) FROM knowledge WHERE subject = 'route'"), 0);
    }

    #[test]
    fn starting_over_empties_the_world_and_it_can_be_set_up_again() {
        let mut w = World::in_memory().unwrap();
        // Setup from the first introduction, then the tracker's read of it.
        let inn = w.add_location(None, "building", "The Drowned Lantern", 1, "generated").unwrap();
        let p = w.add_entity("player", "Wren", Some(inn), 2).unwrap();
        let purse = w.purse(p).unwrap();
        w.transfer(WORLD_ACCOUNT, purse, 15, "starting money").unwrap();
        w.set_meta("opening", "aaa").unwrap();
        w.set_turn("intro", "aaa").unwrap();
        w.advance(30).unwrap();
        w.set_turn("", "").unwrap();
        w.remember_turn("intro", &[("Rain hammers the shutters.".to_string(), None)], Some(inn)).unwrap();

        w.start_over().unwrap();
        assert_eq!(w.player().unwrap(), None);
        assert_eq!(count(&w, "SELECT COUNT(*) FROM locations"), 0);
        assert_eq!(count(&w, "SELECT COUNT(*) FROM ledger"), 0);
        assert_eq!(w.meta("opening").unwrap(), None);
        assert_eq!(w.now().unwrap(), 8 * 60, "the clock is back at the start");
        assert!(w.logged_turns().unwrap().is_empty());
        assert!(w.memory_turns("turn").unwrap().is_empty());

        // The world's own account is still there, so the new start can be paid from it.
        let road = w.add_location(None, "road", "Forest Road", 3, "generated").unwrap();
        let p = w.add_entity("player", "Wren", Some(road), 2).unwrap();
        let purse = w.purse(p).unwrap();
        w.transfer(WORLD_ACCOUNT, purse, 4, "starting money").unwrap();
        assert_eq!(w.balance(purse).unwrap(), 4);
        // And journaling works as before.
        w.set_turn("m1", "").unwrap();
        w.advance(60).unwrap();
        w.sync(&[], None).unwrap();
        assert_eq!(w.now().unwrap(), 8 * 60);
    }

    #[test]
    fn a_reworded_reply_keeps_what_happened_without_reading_it_again() {
        let mut w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        let p = w.add_entity("player", "Rook", Some(town), 1).unwrap();
        w.set_turn("n1", "A").unwrap();
        w.db.execute("INSERT INTO items (name, owner_id) VALUES ('Brass Key', ?1)", params![p]).unwrap();
        w.set_meta("tracked:n1", "A").unwrap();
        w.set_turn("", "").unwrap();
        w.set_meta("threads_upto", "n1:A").unwrap();
        w.set_turn("n1", "A").unwrap();
        w.episode(p, "item", "key", "Brass Key", true, None).unwrap();
        w.set_turn("","").unwrap();
        // Fix Wording: the same reply, new words.
        let rep = w.sync_as(&live(&[("p1", ""), ("n1", "B")]), None, Some("n1")).unwrap();
        assert!(rep.reworded && rep.stashed.is_empty() && rep.undone.is_empty(), "{rep:?}");
        assert_eq!(count(&w, "SELECT COUNT(*) FROM items"), 1, "the key is still there");
        assert_eq!(w.meta("tracked:n1").unwrap().as_deref(), Some("B"), "and it isn't tracked again");
        assert_eq!(w.meta("threads_upto").unwrap().as_deref(), Some("n1:B"));
        assert_eq!(w.logged_variant("n1").unwrap().as_deref(), Some("B"));
        assert_eq!(count(&w, "SELECT COUNT(*) FROM episodes WHERE variant='B'"),1);
        w.sync(&live(&[("p1",""),("n1","C")]), None).unwrap();
        w.sync(&live(&[("p1",""),("n1","B")]), None).unwrap();
        assert_eq!(count(&w, "SELECT COUNT(*) FROM episodes WHERE variant='B'"),1);
        assert_eq!(w.meta("tracked:n1").unwrap().as_deref(), Some("B"));
        // Deleting the reply later still takes the key back.
        w.sync(&live(&[("p1", "")]), None).unwrap();
        assert_eq!(count(&w, "SELECT COUNT(*) FROM items"), 0);
    }

    #[test]
    fn rerolls_keep_every_version_and_the_dice() {
        let mut w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        let p = w.add_entity("player", "Rook", Some(town), 1).unwrap();
        let mut r = super::super::referee::Referee::new();

        // Player message p1: the referee resolves the lockpick.
        w.set_turn("p1", "").unwrap();
        let roll = w.check_once(&mut r, "lockpick", 8.0, 10.0).unwrap();
        // Narrator reply n1, version A: the tracker notes a brass key.
        w.set_turn("n1", "A").unwrap();
        w.db.execute("INSERT INTO items (name, owner_id) VALUES ('Brass Key', ?1)", params![p]).unwrap();
        w.set_turn("", "").unwrap();

        // Reroll: the history no longer has n1.
        let rep = w.sync(&live(&[("p1", "")]), Some("n1")).unwrap();
        assert_eq!(rep.stashed, vec![("n1".to_string(), "A".to_string())]);
        assert_eq!(count(&w, "SELECT COUNT(*) FROM items"), 0);

        // Version B: the tracker notes a silver coin instead.
        w.set_turn("n1", "B").unwrap();
        w.db.execute("INSERT INTO items (name, owner_id) VALUES ('Silver Coin', ?1)", params![p]).unwrap();
        w.set_turn("", "").unwrap();

        // Cycle back to A: the key comes back without redoing anything, the coin is put aside.
        let rep = w.sync(&live(&[("p1", ""), ("n1", "A")]), None).unwrap();
        assert_eq!(rep.restored, vec![("n1".to_string(), "A".to_string())]);
        let names: String = w.db.query_row("SELECT group_concat(name) FROM items", [], |r| r.get(0)).unwrap();
        assert_eq!(names, "Brass Key");
        // And to B again.
        w.sync(&live(&[("p1", ""), ("n1", "B")]), None).unwrap();
        let names: String = w.db.query_row("SELECT group_concat(name) FROM items", [], |r| r.get(0)).unwrap();
        assert_eq!(names, "Silver Coin");

        // The dice never changed.
        w.set_turn("p1", "").unwrap();
        assert_eq!(w.check_once(&mut r, "lockpick", 8.0, 10.0).unwrap().roll, roll.roll);
        w.set_turn("", "").unwrap();

        // Deleting the message drops every version for good.
        w.sync(&live(&[("p1", "")]), None).unwrap();
        assert_eq!(count(&w, "SELECT COUNT(*) FROM items"), 0);
        assert_eq!(count(&w, "SELECT COUNT(*) FROM undo_stash"), 0);
    }

    #[test]
    fn death_and_try_again() {
        let mut w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        let p = w.add_entity("player", "Rook", Some(town), 1).unwrap();
        w.set_turn("m1", "").unwrap();
        w.advance(30).unwrap();
        w.set_turn("m2", "").unwrap();
        w.mark_checkpoint("entered the dragon's lair").unwrap();
        w.set_turn("m3", "").unwrap();
        w.db.execute("UPDATE entities SET health = 0, alive = 0 WHERE id = ?1", params![p]).unwrap();
        w.record_death().unwrap();
        w.set_turn("", "").unwrap();

        let f = w.fate().unwrap();
        assert!(f.dead);
        assert_eq!(f.death_turn.as_deref(), Some("m3"));
        assert_eq!(f.checkpoint.as_deref(), Some("m2"), "try again goes back to before the lair");

        // Try Again: everything from the checkpoint message on is removed.
        w.sync(&live(&[("m1", "")]), None).unwrap();
        let f = w.fate().unwrap();
        assert!(!f.dead && f.checkpoint.is_none());
        assert_eq!(count(&w, &format!("SELECT alive FROM entities WHERE id = {p}")), 1);
    }

    #[test]
    fn a_failed_sync_changes_nothing() {
        let mut w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        w.set_turn("m1", "").unwrap();
        w.add_entity("npc", "Mara", Some(town), 2).unwrap();
        // Corrupt one undo step on purpose.
        w.db.execute("INSERT INTO undo_log (turn, variant, sql, redo) VALUES ('m1', '', 'THIS IS NOT SQL', '')", []).unwrap();
        w.set_turn("", "").unwrap();
        assert!(w.sync(&[], None).is_err());
        assert_eq!(count(&w, "SELECT COUNT(*) FROM entities"), 1, "rolled back, Mara still here");
        assert_eq!(w.logged_turns().unwrap(), vec!["m1".to_string()]);
    }

    #[test]
    fn a_reused_row_never_blocks_taking_a_turn_back() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Rook", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.db.execute("INSERT INTO items (id, name, owner_id) VALUES (40, 'apple', ?1)", params![p]).unwrap();
        w.db.execute("INSERT INTO items (id, name, owner_id) VALUES (39, 'lamp', ?1)", params![p]).unwrap();
        w.set_meta("untended:1", "30").unwrap();
        // The turn uses up the newest item and the newest note. Then work outside any turn (a
        // place built ahead of the player) adds rows, which SQLite gives the freed numbers.
        w.set_turn("p1", "").unwrap();
        w.db.execute("DELETE FROM items WHERE id = 40", []).unwrap();
        w.db.execute("DELETE FROM meta WHERE key = 'untended:1'", []).unwrap();
        w.set_turn("", "").unwrap();
        w.db.execute("INSERT INTO items (name, location_id) VALUES ('anvil', ?1)", params![here]).unwrap();
        let anvil = w.db.last_insert_rowid();
        assert_eq!(anvil, 40, "the freed number is used again");
        w.learn("item", anvil, "known").unwrap();
        w.keep_tracked_span("r0", "1,2,v").unwrap();

        w.sync(&[], None).unwrap();
        let name = |id: i64| w.db.query_row("SELECT name FROM items WHERE id = ?1", params![id], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!(name(40), "apple");
        assert_eq!(w.meta("untended:1").unwrap().as_deref(), Some("30"));
        assert_eq!(w.meta("tracked_span:r0").unwrap().as_deref(), Some("1,2,v"));
        // The anvil is still there, still known, under a number of its own.
        let known: i64 = w.db.query_row("SELECT k.subject_id FROM knowledge k JOIN items i ON i.id = k.subject_id WHERE k.subject = 'item' AND i.name = 'anvil'", [], |r| r.get(0)).unwrap();
        assert_ne!(known, 40);
    }

    #[test]
    fn a_copied_story_still_takes_back_the_right_rows() {
        let dir = std::env::temp_dir().join(format!("wupi-fork-undo-{}", std::process::id()));
        let mut w = World::open(&dir.join("old.db")).unwrap();
        for i in 0..20 {
            w.set_meta(&format!("k{i:02}"), "before").unwrap();
        }
        // Gaps in the numbering, which a copy that packs the rows together would close.
        w.db.execute("DELETE FROM meta WHERE key < 'k10' AND key LIKE 'k%'", []).unwrap();
        w.set_turn("m1", "").unwrap();
        w.set_meta("k15", "after").unwrap();
        w.db.execute("DELETE FROM meta WHERE key = 'k17'", []).unwrap();
        w.set_turn("", "").unwrap();
        w.fork(&dir.join("new.db")).unwrap();
        let mut new = World::open(&dir.join("new.db")).unwrap();
        new.enter_setting(true).unwrap();
        new.undo(&["m1".into()]).unwrap();
        for i in 10..20 {
            assert_eq!(new.meta(&format!("k{i}")).unwrap().as_deref(), Some("before"), "k{i}");
        }
        drop((w, new));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_version_that_no_longer_fits_is_read_again_instead_of_blocking_the_story() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Rook", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.sync(&live(&[("r1", "A")]), None).unwrap();
        w.set_turn("r1", "A").unwrap();
        w.db.execute("INSERT INTO items (name, owner_id) VALUES ('key', ?1)", params![p]).unwrap();
        w.set_turn("", "").unwrap();
        w.sync(&live(&[("r1", "B")]), None).unwrap();
        assert_eq!(count(&w, "SELECT COUNT(*) FROM items"), 0);
        // Built while B is on screen, taking the number A's key had.
        w.db.execute("INSERT INTO items (name, location_id) VALUES ('anvil', ?1)", params![here]).unwrap();
        let r = w.sync(&live(&[("r1", "A")]), None).unwrap();
        assert!(r.restored.is_empty());
        assert_eq!(count(&w, "SELECT COUNT(*) FROM items WHERE name = 'anvil'"), 1);
        assert!(w.logged_turns().unwrap().is_empty(), "nothing half restored");
        // And the story goes on.
        w.sync(&live(&[("r1", "A"), ("p2", "")]), None).unwrap();
    }
}
