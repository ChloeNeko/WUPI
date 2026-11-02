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
const JOURNALED: [&str; 23] = [
    "meta",
    "factions",
    "locations",
    "routes",
    "entities",
    "npc_minds",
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
        let when = "WHEN (SELECT turn FROM undo_state WHERE id = 1) IS NOT NULL";
        let log = "INSERT INTO undo_log (turn, variant, sql, redo) SELECT turn, variant,";
        sql += &format!(
            "DROP TRIGGER IF EXISTS undo_{t}_i; DROP TRIGGER IF EXISTS undo_{t}_u; DROP TRIGGER IF EXISTS undo_{t}_d;
             CREATE TRIGGER undo_{t}_i AFTER INSERT ON \"{t}\" {when} BEGIN
               {log} {}, {} FROM undo_state WHERE id = 1; END;
             CREATE TRIGGER undo_{t}_u AFTER UPDATE ON \"{t}\" {when} BEGIN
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
        Ok(Fate { dead: death_turn.is_some(), death_turn, checkpoint })
    }

    /* Sync */

    /// Brings the world in line with the messages in the story: undoes turns whose messages are
    /// gone, stashes the version of a rerolled message, and swaps versions of the newest message
    /// when the player cycles between them. All in one transaction.
    pub fn sync(&mut self, live: &[Live], reroll_of: Option<&str>) -> Result<SyncReport> {
        self.quietly(|w| {
            let ids: HashSet<&str> = live.iter().map(|l| l.id.as_str()).collect();
            let mut dead: Vec<String> = w.logged_turns()?.into_iter().filter(|t| !ids.contains(t.as_str())).collect();
            let mut report = SyncReport::default();

            // A reroll in progress: keep the old version's changes for later.
            if let Some(r) = reroll_of {
                if dead.iter().any(|t| t == r) && w.is_suffix(r)? {
                    if let Some(v) = w.logged_variant(r)? {
                        w.stash(r, &v)?;
                        report.stashed.push((r.to_string(), v));
                    }
                    dead.retain(|t| t != r);
                }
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
                if logged.as_deref() != Some(last.variant.as_str()) {
                    let free = match &logged {
                        Some(v) if w.is_suffix(&last.id)? => {
                            w.stash(&last.id, v)?;
                            report.stashed.push((last.id.clone(), v.clone()));
                            true
                        }
                        Some(_) => false,
                        None => true,
                    };
                    if free && w.unstash(&last.id, &last.variant)? {
                        report.restored.push((last.id.clone(), last.variant.clone()));
                    }
                }
            }
            Ok(report)
        })
    }

    /// Undoes the given turns and everything journaled after them. Returns every turn undone.
    pub fn undo(&mut self, turns: &[String]) -> Result<Vec<String>> {
        self.quietly(|w| w.undo_suffix(turns))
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

    fn logged_variant(&self, turn: &str) -> Result<Option<String>> {
        self.db
            .query_row("SELECT variant FROM undo_log WHERE turn = ?1 ORDER BY seq DESC LIMIT 1", params![turn], |r| r.get(0))
            .optional()
            .map_err(err)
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
            self.db.execute_batch(s).map_err(|e| format!("undo step failed: {e} ({s})"))?;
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
            self.db.execute_batch(undo).map_err(|e| format!("stash step failed: {e} ({undo})"))?;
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
}
