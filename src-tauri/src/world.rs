//! Story state and tracking. Each section folds independently.
//! - Database, migrations, undo, journal and edits
//! - Locations, travel and discovery
//! - Inventory, economy and work
//! - Time, scenarios and background events
//! - Memory, story threads and continuity
//! - Scene changes, world updates and synchronization
//! - SQLite schema

// region: Story database and migrations

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

/// Bump when the schema changes; the schema is written with IF NOT EXISTS so it reapplies safely,
/// and the undo triggers are rebuilt to match the new columns.
// v5: the Codex search index (new tables only, made by the schema).
// v6: NPC minds: hidden feelings, intent, memories of the player.
// v7: facts, beliefs, hearsay, wanted; minds can be deceiving.
// v8: bodies heal: tended wounds, fractional healing and rest.
// v9: skills grow (ranks and practice), hardship, abilities with kind, fuel and power.
// v10: threads (new table only, made by the schema).
// v11: party, errands, jobs; holdings are run (level, policy, reputation, tenants).
// v12: effects; threads know who owes them; fight plans.
// v13: what's left on the dead is marked, for scavengers.
// v14: indexes on who did what (facts) and who knows it (beliefs), read every turn; journal
// triggers rebuilt so an update that changes nothing isn't journaled.
// v16: revision-aware memory, manual corrections and resumable vector indexing.
// v17: searchable personal memories with turn provenance.
// v18: reversible scene, relationship and item histories, indexed evidence and story preferences.
const VERSION: i64 = 18;

pub type Result<T> = std::result::Result<T, String>;

pub(crate) fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub struct World {
    pub db: Connection,
    /// The turn being resolved. Rolls are stored under it so rerolling the prose keeps the dice.
    pub turn: String,
}

/// True for SQLite's "the file is busy" refusals, which are worth trying again a moment later.
pub fn is_busy(e: &str) -> bool {
    e.contains("database is locked") || e.contains("database table is locked")
}

/// Whether a save can be played: it opens, reads through as sound, and isn't from a newer WUPI,
/// whose tables this one wouldn't know. Changes nothing in it.
pub fn check_save(path: &Path) -> Result<()> {
    memory::register_vec();
    let db =
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(err)?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e| format!("its world is damaged: {e}"))?;
    if version > VERSION {
        return Err("it was saved by a newer WUPI".into());
    }
    let mut stmt = db.prepare("PRAGMA quick_check").map_err(|e| format!("its world is damaged: {e}"))?;
    let found = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .and_then(|rows| rows.collect::<std::result::Result<Vec<_>, _>>())
        .map_err(|e| format!("its world is damaged: {e}"))?;
    // A search index that has slipped isn't a damaged save: it's made from the rows beside it.
    match found.iter().find(|l| *l != "ok" && !l.contains("inverted index")) {
        Some(l) => Err(format!("its world is damaged: {l}")),
        None => Ok(()),
    }
}

/// See `World::tx`. Dropped without a commit, everything since it began is taken back.
pub(crate) struct Tx<'a> {
    db: &'a Connection,
    part: bool,
    done: bool,
}

impl Tx<'_> {
    pub(crate) fn commit(mut self) -> rusqlite::Result<()> {
        self.db.execute_batch(if self.part { "RELEASE part" } else { "COMMIT" })?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Tx<'_> {
    fn drop(&mut self) {
        // An error can have ended the transaction already; there's nothing left to take back then.
        if !self.done && !self.db.is_autocommit() {
            let _ = self.db.execute_batch(if self.part { "ROLLBACK TO part; RELEASE part" } else { "ROLLBACK" });
        }
    }
}

impl World {
    /// A write transaction holding the write lock from its first statement (BEGIN IMMEDIATE), or
    /// a part of the one already open. All of it happens or none does.
    pub(crate) fn tx(&self) -> Result<Tx<'_>> {
        let part = !self.db.is_autocommit();
        self.db.execute_batch(if part { "SAVEPOINT part" } else { "BEGIN IMMEDIATE" }).map_err(err)?;
        Ok(Tx { db: &self.db, part, done: false })
    }

    pub fn open(path: &Path) -> Result<World> {
        memory::register_vec();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        Self::init(Connection::open(path).map_err(err)?)
    }

    fn init(db: Connection) -> Result<World> {
        // Recursive triggers make INSERT OR REPLACE journal the row it replaces. A writer that
        // finds the file busy (another program reading the save, a New Life copying it) waits up
        // to 10 s instead of failing on the spot ("memory index failed: database is locked").
        // Every multi-statement write takes the write lock up front (`World::tx`), so the wait
        // always applies: a transaction that read first and wrote second could be refused
        // outright, with no wait at all, when the file changed in between.
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(err)?;
        if version > VERSION {
            return Err("This world was saved by a newer WUPI.".into());
        }
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON; PRAGMA busy_timeout=10000;",
        )
        .map_err(err)?;
        // Room for the statements every turn runs over and over.
        db.set_prepared_statement_cache_capacity(96);
        if version < VERSION {
            // A failed schema installation must leave the previous version usable.
            let migration = db.unchecked_transaction().map_err(err)?;
            // Columns added since a save was made. On a new save the tables don't exist yet and
            // these fail harmlessly; the schema below creates them with every column.
            let mut alters: Vec<&str> = Vec::new();
            if version > 0 && version < 3 {
                // v3: versions and redo in the journal.
                alters.extend([
                    "ALTER TABLE undo_state ADD COLUMN variant TEXT NOT NULL DEFAULT ''",
                    "ALTER TABLE undo_log ADD COLUMN variant TEXT NOT NULL DEFAULT ''",
                    "ALTER TABLE undo_log ADD COLUMN redo TEXT NOT NULL DEFAULT ''",
                ]);
            }
            if version > 0 && version < 4 {
                // v4: places built ahead of the player, shops, character sheets.
                alters.extend([
                    "ALTER TABLE locations ADD COLUMN built INTEGER NOT NULL DEFAULT 1",
                    "ALTER TABLE locations ADD COLUMN light TEXT NOT NULL DEFAULT ''",
                    "ALTER TABLE entities ADD COLUMN detail TEXT NOT NULL DEFAULT ''",
                    "ALTER TABLE items ADD COLUMN category TEXT NOT NULL DEFAULT ''",
                    "ALTER TABLE items ADD COLUMN value INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE items ADD COLUMN tier INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE items ADD COLUMN for_sale INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE items ADD COLUMN detail TEXT NOT NULL DEFAULT ''",
                ]);
            }
            if version > 0 && version < 6 {
                // v6: NPC minds.
                alters.extend([
                    "ALTER TABLE npc_minds ADD COLUMN trust INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE npc_minds ADD COLUMN affection INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE npc_minds ADD COLUMN fear INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE npc_minds ADD COLUMN intent TEXT NOT NULL DEFAULT ''",
                ]);
            }
            if version > 0 && version < 7 {
                // v7: knowledge (new tables come from the schema).
                alters.push("ALTER TABLE npc_minds ADD COLUMN deceiving INTEGER NOT NULL DEFAULT 0");
            }
            if version > 0 && version < 8 {
                // v8: bodies heal.
                alters.extend([
                    "ALTER TABLE entities ADD COLUMN tended INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE entities ADD COLUMN heal_carry REAL NOT NULL DEFAULT 0",
                    "ALTER TABLE entities ADD COLUMN rest_carry REAL NOT NULL DEFAULT 0",
                ]);
            }
            if version > 0 && version < 9 {
                // v9: growth. Old strong and weak skills become skilled and untrained.
                alters.extend([
                    "ALTER TABLE skills ADD COLUMN rank INTEGER NOT NULL DEFAULT 1",
                    "ALTER TABLE skills ADD COLUMN practice REAL NOT NULL DEFAULT 0",
                    "ALTER TABLE skills ADD COLUMN practice_day INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE skills ADD COLUMN field_today REAL NOT NULL DEFAULT 0",
                    "ALTER TABLE skills ADD COLUMN trained_today REAL NOT NULL DEFAULT 0",
                    "UPDATE skills SET rank = 3 WHERE level = 1",
                    "UPDATE skills SET rank = 0 WHERE level = -1",
                    "ALTER TABLE entities ADD COLUMN hardship REAL NOT NULL DEFAULT 0",
                    "ALTER TABLE abilities ADD COLUMN kind TEXT NOT NULL DEFAULT 'other'",
                    "ALTER TABLE abilities ADD COLUMN fuel TEXT NOT NULL DEFAULT ''",
                    "ALTER TABLE abilities ADD COLUMN power TEXT NOT NULL DEFAULT 'moderate'",
                ]);
            }
            if version > 0 && version < 11 {
                // v11: holdings are run.
                alters.extend([
                    "ALTER TABLE holdings ADD COLUMN level INTEGER NOT NULL DEFAULT 1",
                    "ALTER TABLE holdings ADD COLUMN policy TEXT NOT NULL DEFAULT 'fair'",
                    "ALTER TABLE holdings ADD COLUMN reputation REAL NOT NULL DEFAULT 5",
                    "ALTER TABLE holdings ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE holdings ADD COLUMN tenant_id INTEGER REFERENCES entities(id)",
                    "ALTER TABLE holdings ADD COLUMN rent INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE holdings ADD COLUMN recent TEXT NOT NULL DEFAULT '{}'",
                ]);
            }
            if version > 0 && version < 12 {
                alters.extend([
                    "ALTER TABLE threads ADD COLUMN on_player INTEGER NOT NULL DEFAULT 1",
                    "ALTER TABLE threads ADD COLUMN penalized INTEGER NOT NULL DEFAULT 0",
                    "ALTER TABLE npc_minds ADD COLUMN fight TEXT NOT NULL DEFAULT ''",
                ]);
            }
            if version > 0 && version < 13 {
                alters.push("ALTER TABLE items ADD COLUMN dropped_at INTEGER");
            }
            if version > 0 && version < 15 {
                // v15: where the card's characters stand with the player (minds::BONDS). Everyone
                // already in a save keeps how they feel: only a bond set on the card changes it.
                alters.extend(["ALTER TABLE npc_minds ADD COLUMN bond TEXT NOT NULL DEFAULT ''", "UPDATE npc_minds SET bond = 'kept'"]);
            }
            if version > 0 && version < 17 {
                alters.push("ALTER TABLE npc_memories ADD COLUMN source_turn TEXT");
                alters.push("ALTER TABLE beliefs ADD COLUMN source_turn TEXT");
            }
            for s in alters {
                // Already there, or a table the schema below makes whole. Anything else (a full
                // disk, a damaged page) must not be marked as a finished upgrade.
                if let Err(e) = db.execute(s, [])
                    && !["duplicate column", "no such table"].iter().any(|k| e.to_string().contains(k))
                {
                    return Err(format!("this save couldn't be brought up to date: {e}"));
                }
            }
            db.execute_batch(SCHEMA).map_err(err)?;
            if version > 0 && version < 17 {
                db.execute_batch(
                    "INSERT INTO npc_memory_fts(npc_memory_fts) VALUES('rebuild');
                                  INSERT INTO fact_fts(fact_fts) VALUES('rebuild');",
                )
                .map_err(err)?;
            }
            undo::install(&db)?;
            db.execute_batch(&format!("PRAGMA user_version = {VERSION}")).map_err(err)?;
            migration.commit().map_err(err)?;
        }
        // Show temporary routines and moods consistently to the performer,
        // assistant, scouts and scene builder without replacing long-term activity.
        db.execute_batch(
            "CREATE TEMP VIEW IF NOT EXISTS current_minds AS
          SELECT m.*,
          COALESCE((SELECT CASE WHEN x.until_at > COALESCE((SELECT CAST(value AS INTEGER) FROM meta WHERE key='clock'),480)
                    AND x.place=(SELECT location_id FROM entities WHERE id=m.entity_id) THEN x.detail END
                    FROM episodes x WHERE x.actor=m.entity_id AND x.kind='routine' AND x.subject='activity'
                    ORDER BY x.id DESC LIMIT 1), m.activity) AS doing,
          CASE WHEN (SELECT x.until_at <= COALESCE((SELECT CAST(value AS INTEGER) FROM meta WHERE key='clock'),480)
              AND x.detail=m.thoughts FROM episodes x WHERE x.actor=m.entity_id AND x.kind='emotion' AND x.subject='mood'
              ORDER BY x.id DESC LIMIT 1) THEN '' ELSE m.thoughts END AS feeling
          FROM npc_minds m;",
        )
        .map_err(err)?;
        // Never leave journaling on from a crash mid turn.
        db.execute("UPDATE undo_state SET turn = NULL WHERE id = 1", []).map_err(err)?;
        Ok(World { db, turn: String::new() })
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.db.prepare_cached("SELECT value FROM meta WHERE key = ?1").map_err(err)?.query_row(params![key], |r| r.get(0)).optional().map_err(err)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.db
            .prepare_cached("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
            .and_then(|mut q| q.execute(params![key, value]))
            .map(|_| ())
            .map_err(err)
    }

    /// Writes a world event. Unseen events surface when the player next sees that place.
    pub fn log_event(&self, kind: &str, location: Option<i64>, data: serde_json::Value) -> Result<i64> {
        self.db
            .execute(
                "INSERT INTO events (at, turn, kind, location_id, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![self.now()?, self.turn, kind, location, data.to_string()],
            )
            .map_err(err)?;
        Ok(self.db.last_insert_rowid())
    }

    /// The player's entity id, if one exists yet.
    pub fn player(&self) -> Result<Option<i64>> {
        self.db.query_row("SELECT id FROM entities WHERE kind = 'player' ORDER BY id LIMIT 1", [], |r| r.get(0)).optional().map_err(err)
    }

    pub fn add_entity(&self, kind: &str, name: &str, location: Option<i64>, tier: i32) -> Result<i64> {
        self.db
            .execute(
                "INSERT INTO entities (kind, name, location_id, tier, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![kind, name, location, tier, self.now()?],
            )
            .map_err(err)?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn entity_location(&self, id: i64) -> Result<Option<i64>> {
        self.db.query_row("SELECT location_id FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
    }

    pub fn move_entity(&self, id: i64, location: i64) -> Result<()> {
        if self.player()? == Some(id)
            && let Some(from) = self.entity_location(id)?
        {
            self.leave(from, location)?;
        }
        self.put(id, location)
    }

    /// `move_entity` for someone already on their way: the road, and not the place they left when
    /// they set out, is where the time since went.
    pub(super) fn put(&self, id: i64, location: i64) -> Result<()> {
        self.db.execute("UPDATE entities SET location_id = ?2 WHERE id = ?1", params![id, location]).map(|_| ()).map_err(err)
    }
}

// endregion

// region: Undo, journal and edits

pub(crate) mod undo {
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

    use rusqlite::{Connection, OptionalExtension, params};
    use serde::Serialize;

    use crate::world::{Result, World, err};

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
    pub(in crate::narration) fn install(db: &Connection) -> Result<()> {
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
            let row =
                |r: &str| std::iter::once(format!("{r}.rowid")).chain(cols.iter().map(|c| format!("{r}.\"{c}\""))).collect::<Vec<_>>().join(",");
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
            let checkpoint = self.db.query_row("SELECT turn FROM checkpoints ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).optional().map_err(err)?;
            let ending = self.meta("ending")?.and_then(|j| serde_json::from_str(&j).ok());
            let sky = format!("{:?}", crate::world::clock::part(self.now()?)).to_lowercase();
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
                w.db.execute_batch(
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
                if let Some(r) = reroll_of
                    && dead.iter().any(|t| t == r)
                    && w.is_suffix(r)?
                {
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
                    rows.collect::<std::result::Result<Vec<_>, _>>()
                        .map_err(err)?
                        .into_iter()
                        .filter(|t| !ids.contains(t.as_str()) && Some(t.as_str()) != reroll_of)
                        .collect()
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
            for (subject, table) in
                [("location", "locations"), ("route", "routes"), ("feature", "features"), ("entity", "entities"), ("item", "items")]
            {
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
            if let Some(v) = self.meta(&span)?
                && let Some(head) = v.strip_suffix(&format!(",{from}"))
            {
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
                let others: i64 =
                    w.db.query_row("SELECT COUNT(*) FROM undo_log WHERE seq > ?1 AND turn != ?2", params![to, turn], |r| r.get(0)).map_err(err)?;
                if others > 0 {
                    return Ok(false);
                }
                let mine: Vec<(i64, String)> = {
                    let mut stmt =
                        w.db.prepare("SELECT seq, sql FROM undo_log WHERE seq > ?1 AND seq <= ?2 AND turn = ?3 ORDER BY seq DESC").map_err(err)?;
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
            let Some((table, row)) =
                Some(sql).filter(|s| s.starts_with("INSERT INTO")).and_then(touched_row).filter(|(t, _)| JOURNALED.contains(&t.as_str()))
            else {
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
            let taken: bool =
                self.db.query_row(&format!("SELECT EXISTS (SELECT 1 FROM \"{table}\" WHERE rowid = ?1)"), params![row], |r| r.get(0)).map_err(err)?;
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
                let subject = [("location", "locations"), ("route", "routes"), ("feature", "features"), ("entity", "entities"), ("item", "items")]
                    .iter()
                    .find(|(_, t)| *t == table);
                if let Some((subject, _)) = subject {
                    self.db
                        .execute("UPDATE knowledge SET subject_id = ?2 WHERE subject = ?3 AND subject_id = ?1", params![row, free, subject])
                        .map_err(err)?;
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
            self.db.execute("UPDATE episodes SET variant=?2 WHERE turn=?1 AND variant<>?2", params![turn, variant]).map_err(err)?;
            for key in [format!("tracked:{turn}"), format!("performed:{turn}")] {
                if self.meta(&key)?.is_some_and(|v| v != variant) {
                    self.set_meta(&key, variant)?;
                }
            }
            self.db.execute("DELETE FROM undo_stash WHERE turn = ?1 AND variant = ?2", params![turn, variant]).map_err(err)?;
            Ok(true)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A highlighted passage written again is a new version of the newest reply.
        #[test]
        fn a_regenerated_reply_swaps_what_it_did_in_the_world() {
            crate::world::memory::register_vec();
            let mut w = World::init(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
            let did = |w: &mut World, turn: &str, variant: &str, item: &str| {
                w.set_turn(turn, variant).unwrap();
                w.db.execute("INSERT INTO items (name) VALUES (?1)", [item]).unwrap();
                w.set_meta(&format!("tracked:{turn}"), variant).unwrap();
                w.set_turn("", "").unwrap();
            };
            let world = |w: &World| -> (Vec<String>, Option<String>) {
                let mut q = w.db.prepare("SELECT name FROM items ORDER BY name").unwrap();
                let items = q.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
                (items, w.meta("tracked:reply").unwrap())
            };
            let shown = |v: &str| [("move", ""), ("reply", v)].map(|(id, variant)| Live { id: id.into(), variant: variant.into() });
            did(&mut w, "move", "", "lantern");
            did(&mut w, "reply", "old", "key");

            w.sync_as(&shown("new"), None, None).unwrap();
            assert_eq!(world(&w), (vec!["lantern".to_string()], None));
            did(&mut w, "reply", "new", "coin");

            w.sync_as(&shown("old"), None, None).unwrap();
            assert_eq!(world(&w), (vec!["key".to_string(), "lantern".into()], Some("old".into())));
            w.sync_as(&shown("new"), None, None).unwrap();
            assert_eq!(world(&w), (vec!["coin".to_string(), "lantern".into()], Some("new".into())));
        }
    }
}

pub(crate) mod journal {
    //! Player-facing queries and story-specific settings.
    use crate::world::{Result, World, clock, err};
    use rusqlite::{OptionalExtension, params};
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};
    use std::collections::{HashMap, HashSet};

    #[derive(Deserialize, Serialize, Clone, Default, Debug)]
    pub struct Options {
        pub pace: String,
        pub counters: Vec<Counter>,
        pub routines: Vec<Routine>,
    }
    #[derive(Deserialize, Serialize, Clone, Debug)]
    pub struct Counter {
        pub id: String,
        pub label: String,
        pub initial: i64,
        pub min: i64,
        pub max: i64,
        pub daily: i64,
        pub enabled: bool,
        /// What raises it and what lowers it in the story, in the player's words (npc.rs).
        #[serde(default)]
        pub rises: String,
        #[serde(default)]
        pub falls: String,
        /// Words for how it stands, lowest first.
        #[serde(default)]
        pub levels: Vec<String>,
        /// The end that weighs on what the player character does: "low", "high" or neither.
        #[serde(default)]
        pub weighs: String,
    }
    #[derive(Deserialize, Serialize, Clone, Debug)]
    pub struct Routine {
        pub actor: i64,
        pub name: String,
        pub place: i64,
        pub destination: String,
        pub hour: i64,
        pub task: String,
    }
    #[derive(Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    pub enum Change {
        Save { revision: i64, options: Options },
        Dispute { owner: i64, source: String, original: String, exclude: bool },
    }

    impl Options {
        /// A pace the player chose for quiet: no chance dangers, and nothing presses in on a stall.
        pub fn patient(&self) -> bool {
            matches!(self.pace.as_str(), "slow" | "slice")
        }
        pub fn pace(&self) -> &str {
            match self.pace.as_str() {
                p @ ("slow" | "slice" | "agency" | "cinematic" | "fast" | "simulation") => p,
                _ => "",
            }
        }
    }
    pub(in crate::narration) fn label(s: &str) -> bool {
        !s.is_empty()
            && s.chars().count() <= 36
            && s.trim() == s
            && s.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '\''))
            && s.chars().next().is_some_and(char::is_alphabetic)
    }

    const PEOPLE: &str =
        "SELECT e.id,e.name FROM entities e JOIN knowledge k ON k.subject='entity' AND k.subject_id=e.id WHERE k.state='known' AND e.kind='npc'";
    const PLACES: &str = "SELECT l.id,l.name FROM locations l WHERE l.visited=1 OR l.id IN(SELECT subject_id FROM knowledge WHERE subject='location' AND state='known') OR l.id IN (SELECT location_id FROM entities WHERE kind='player')";
    const EVIDENCE:&str=" FROM npc_memories m JOIN entities e ON e.id=m.entity_id
 JOIN knowledge k ON k.subject='entity' AND k.subject_id=e.id AND k.state='known'
 WHERE m.source_turn IS NOT NULL AND m.source_turn<>'' AND instr(m.text,'Heard '||(SELECT name FROM entities WHERE kind='player' LIMIT 1)||' say (')=1";

    impl World {
        pub(crate) fn options(&self) -> Result<(i64, Options)> {
            let row = self
                .db
                .prepare_cached("SELECT revision,options FROM story_settings WHERE id=1")
                .map_err(err)?
                .query_row([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .optional()
                .map_err(err)?;
            match row {
                Some((revision, data)) => Ok((revision, serde_json::from_str(&data).map_err(|e| e.to_string())?)),
                None => Ok((0, Options::default())),
            }
        }
        fn choices(&self, sql: &str) -> Result<Vec<(i64, String)>> {
            self.db
                .prepare(sql)
                .map_err(err)?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(err)?
                .collect::<rusqlite::Result<_>>()
                .map_err(err)
        }
        pub(crate) fn change_journal(&self, change: Change) -> Result<()> {
            let tx = self.tx()?;
            match change {
                Change::Save { revision, options } => {
                    let (current, prev) = self.options()?;
                    if revision != current {
                        return Err("Settings changed. Reopen the Chronicle.".into());
                    }
                    if (!options.pace.is_empty() && options.pace().is_empty())
                        || options.counters.len() > crate::npc::meters::MOST
                        || options.routines.len() > 24
                    {
                        return Err("Unknown pace or too many entries.".into());
                    }
                    let mut ids = HashSet::new();
                    let mut labels = HashSet::new();
                    for c in &options.counters {
                        if !c.sound() || !ids.insert(&c.id) || !labels.insert(c.label.to_lowercase()) {
                            return Err(
                                "Each meter needs a name of its own in plain letters, a start inside its range, and two or more levels or none."
                                    .into(),
                            );
                        }
                        if let Some(old) = prev.counters.iter().find(|x| x.id == c.id) {
                            if old.label != c.label || old.initial != c.initial || old.min != c.min || old.max != c.max {
                                return Err("Add a new meter to change a name or a range.".into());
                            }
                        } else if self
                            .db
                            .query_row("SELECT EXISTS(SELECT 1 FROM episodes WHERE kind='resource' AND subject=?1)", [&c.id], |r| r.get::<_, bool>(0))
                            .map_err(err)?
                        {
                            return Err("That meter was used before. Add it again.".into());
                        }
                    }
                    let people = self.choices(PEOPLE)?;
                    let places = self.choices(PLACES)?;
                    let mut slots = HashSet::new();
                    for r in &options.routines {
                        if !label(&r.task)
                            || !(0..24).contains(&r.hour)
                            || !slots.insert((r.actor, r.hour))
                            || !people.contains(&(r.actor, r.name.clone()))
                            || !places.contains(&(r.place, r.destination.clone()))
                        {
                            return Err("Choose a known person and place, one activity per hour and a short name.".into());
                        }
                    }
                    self.save_options(current + 1, &options)?;
                }
                Change::Dispute { owner, source, original, exclude } => {
                    let key = params![owner, source, original];
                    if !self
                        .db
                        .prepare(&format!("SELECT 1 {EVIDENCE} AND m.entity_id=?1 AND m.source_turn=?2 AND m.text=?3"))
                        .map_err(err)?
                        .exists(key)
                        .map_err(err)?
                    {
                        return Err("That record is no longer on this branch.".into());
                    }
                    self.db
                        .execute(
                            if exclude {
                                "INSERT OR IGNORE INTO evidence_notes(owner,source,original,correction) VALUES(?1,?2,?3,'excluded')"
                            } else {
                                "DELETE FROM evidence_notes WHERE owner=?1 AND source=?2 AND original=?3"
                            },
                            key,
                        )
                        .map_err(err)?;
                }
            }
            tx.commit().map_err(err)
        }
        pub(in crate::narration) fn save_options(&self, revision: i64, options: &Options) -> Result<()> {
            self.db
                .execute(
                    "INSERT OR REPLACE INTO story_settings VALUES(1,?1,?2)",
                    params![revision, serde_json::to_string(options).map_err(|e| e.to_string())?],
                )
                .map(|_| ())
                .map_err(err)
        }
        pub(in crate::narration) fn value_of(&self, pid: i64, c: &Counter) -> Result<i64> {
            Ok(self.state_detail(pid, "resource", &c.id)?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(c.initial))
        }
        /// Who travels with the player and where they are, as far as the player knows.
        fn company(&self) -> Result<Vec<Value>> {
            let mut out = Vec::new();
            for m in self.party()? {
                let place = || -> Result<String> { Ok(self.entity_location(m.id)?.map(|l| self.location_name(l)).transpose()?.unwrap_or_default()) };
                let doing = match m.status.as_str() {
                    "waiting" => format!("Waiting at {}", place()?),
                    "away" if self.captivity_known(m.id)? => format!("Held captive at {}", place()?),
                    "away" => match self.errand_due(m.id)? {
                        Some(due) if due < self.now()? => format!("Away on an errand, should have been back {}", clock::describe(due)),
                        Some(due) => format!("Away on an errand, due back around {}", clock::describe(due)),
                        None => "Away on an errand".into(),
                    },
                    _ => "With you".into(),
                };
                out.push(json!({ "id": m.id, "name": m.name, "hired": m.role == "hireling", "doing": doing }));
            }
            Ok(out)
        }
        /// Someone the player knows as a card's name and description: who they are and how they act.
        /// How they feel about this player, what they're after and what happened here stay behind.
        pub(crate) fn identity(&self, who: i64) -> Result<(String, String)> {
            let Some((_, name)) = self.choices(PEOPLE)?.into_iter().find(|(id, _)| *id == who) else { return Err("You don't know them yet.".into()) };
            let (detail, personality): (String, String) = self
                .db
                .query_row(
                    "SELECT e.detail, COALESCE(m.personality, '') FROM entities e LEFT JOIN npc_minds m ON m.entity_id = e.id WHERE e.id = ?1",
                    [who],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(err)?;
            // What a companion can do is no secret to who they travel with.
            let abilities = self
                .db
                .prepare("SELECT name, detail FROM abilities WHERE entity_id = ?1 AND entity_id IN (SELECT entity_id FROM party) ORDER BY id")
                .map_err(err)?
                .query_map([who], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(err)?
                .map(|r| r.map(|(n, d)| if d.trim().is_empty() { n } else { format!("{n}: {d}") }))
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(err)?
                .join("\n");
            let personality = personality.trim_start_matches("As first seen:");
            let description = [("identity", detail.as_str()), ("personality", personality), ("background", abilities.as_str())]
                .iter()
                .filter(|(_, text)| !text.trim().is_empty())
                .map(|(tag, text)| format!("<{tag}>\n{}\n</{tag}>", text.trim().replace(['<', '>'], " ")))
                .collect::<Vec<_>>()
                .join("\n\n");
            Ok((name, description))
        }
        /// The people the player knows by a name of their own, each with the ways the story can write
        /// them: the whole name, then any word of it that means nobody and nowhere else they know.
        pub(crate) fn called(&self) -> Result<Vec<(i64, Vec<String>)>> {
            // What people are called by, not named: "Doctor" alone could be any doctor.
            const CALLED: [&str; 22] = [
                "brother",
                "sister",
                "uncle",
                "aunt",
                "miss",
                "mister",
                "missus",
                "madam",
                "madame",
                "doctor",
                "professor",
                "king",
                "queen",
                "prince",
                "princess",
                "duke",
                "duchess",
                "baron",
                "baroness",
                "count",
                "countess",
                "sergeant",
            ];
            let people: Vec<(i64, String)> = self.choices(PEOPLE)?.into_iter().filter(|(_, n)| crate::world::delta::personal_name(n)).collect();
            let player: String = self
                .db
                .query_row("SELECT name FROM entities WHERE kind='player' LIMIT 1", [], |r| r.get(0))
                .optional()
                .map_err(err)?
                .unwrap_or_default();
            let places = self.choices(PLACES)?;
            let words = |name: &str| -> HashSet<String> { name.to_lowercase().split_whitespace().map(str::to_string).collect() };
            let mut shared: HashMap<String, usize> = HashMap::new();
            for name in people.iter().chain(&places).map(|(_, n)| n).chain([&player]) {
                for w in words(name) {
                    *shared.entry(w).or_default() += 1;
                }
            }
            Ok(people
                .into_iter()
                .filter(|(_, name)| !name.eq_ignore_ascii_case(&player))
                .map(|(id, name)| {
                    let parts: Vec<String> = name
                        .split_whitespace()
                        .filter(|p| {
                            let low = p.to_lowercase();
                            **p != name
                                && crate::npc::minds::names_someone(&low)
                                && !CALLED.contains(&low.as_str())
                                && crate::world::delta::personal_name(p)
                                && shared.get(&low) == Some(&1)
                        })
                        .map(str::to_string)
                        .collect();
                    (id, std::iter::once(name).chain(parts).collect())
                })
                .collect())
        }
        /// What the player character knows of one person: where they are as far as they know, when
        /// they met, what they've seen happen with them and what's still open between them. Never who
        /// they really are, what they feel or what they're up to out of sight.
        pub(crate) fn acquaintance(&self, who: i64) -> Result<Value> {
            let Some((_, name)) = self.choices(PEOPLE)?.into_iter().find(|(id, _)| *id == who) else { return Err("You don't know them yet.".into()) };
            let died: bool = self
            .db
            .query_row("SELECT EXISTS(SELECT 1 FROM episodes x JOIN entities e ON e.id=x.actor AND e.alive=0 WHERE x.actor=?1 AND x.kind='death' AND x.visible=1)", [who], |r| r.get(0))
            .map_err(err)?;
            let now = if died {
                Some("Dead".to_string())
            } else if let Some(m) = self.company()?.iter().find(|m| m["id"] == who) {
                m["doing"].as_str().map(str::to_string)
            } else {
                let here = self.player()?.map(|p| self.entity_location(p)).transpose()?.flatten();
                let present = here
                    .map(|l| self.view(l))
                    .transpose()?
                    .is_some_and(|v| v.entities.iter().any(|e| e.id == who && e.state != crate::world::fog::SENSED));
                present.then(|| "Here with you".to_string())
            };
            let sighting = |which: &str| -> Result<Option<Value>> {
                self.db
                    .prepare_cached(&format!(
                        "SELECT x.turn,x.at,l.name FROM episodes x LEFT JOIN locations l ON l.id=x.place
                     WHERE x.id=(SELECT {which}(id) FROM episodes WHERE actor=?1 AND kind='sighting' AND visible=1)"
                    ))
                    .map_err(err)?
                    .query_row([who], |r| {
                        Ok(json!({ "turn": r.get::<_, String>(0)?, "at": clock::describe(r.get(1)?), "place": r.get::<_, Option<String>>(2)? }))
                    })
                    .optional()
                    .map_err(err)
            };
            let at = self.now()?;
            let threads: Vec<Value> = self
                .open_threads()?
                .into_iter()
                .filter(|t| {
                    crate::world::threads::shown(t) && (crate::npc::party::same_person(&t.who, &name) || crate::npc::minds::mentioned(&t.text, &name))
                })
                .map(|t| json!({ "text": t.text, "due": t.due_at.map(|d| crate::world::threads::due_words(d, at)) }))
                .collect();
            Ok(json!({ "now": now, "met": sighting("min")?, "seen": sighting("max")?, "happened": self.history(who, false)?, "threads": threads }))
        }
        /// What the player has seen happen with one person, newest first, `sightings` of them included
        /// or not.
        fn history(&self, who: i64, sightings: bool) -> Result<Vec<Value>> {
            let Some((_, name)) = self.choices(PEOPLE)?.into_iter().find(|(id, _)| *id == who) else { return Ok(Vec::new()) };
            let rows = self
            .db
            .prepare("SELECT turn,at,kind,detail,actor FROM episodes WHERE visible=1 AND (?3 OR kind<>'sighting') AND (actor=?1 OR instr(lower(detail),lower(?2))>0) ORDER BY id DESC LIMIT 200")
            .map_err(err)?
            .query_map(params![who, name, sightings], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?)))
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
            Ok(rows
                .into_iter()
                .filter(|(_, _, _, text, actor)| *actor == who || crate::npc::minds::mentioned(text, &name))
                .take(40)
                .map(|(turn, at, kind, text, _)| json!({ "turn": turn, "at": clock::describe(at), "kind": kind, "text": text }))
                .collect())
        }
        /// What the player has seen happen at one place, newest first.
        fn seen_at(&self, place: i64) -> Result<Vec<Value>> {
            self.db
            .prepare("SELECT turn,at,kind,detail FROM episodes WHERE visible=1 AND place=?1 ORDER BY id DESC LIMIT 20")
            .map_err(err)?
            .query_map([place], |r| Ok(json!({ "turn": r.get::<_, String>(0)?, "at": clock::describe(r.get(1)?), "kind": r.get::<_, String>(2)?, "text": r.get::<_, String>(3)? })))
            .map_err(err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(err)
        }
        /// The Chronicle: `who` and `place` open one person's and one place's own history. With no
        /// place picked, it's the one the player is at.
        pub(crate) fn journal(&self, search: &str, page: u32, who: Option<i64>, place: Option<i64>) -> Result<Value> {
            let (revision, options) = self.options()?;
            let player = self.player()?.unwrap_or_default();
            let mut values = Vec::new();
            for c in &options.counters {
                let v = self.value_of(player, c)?;
                values.push(json!({ "at": v, "level": if c.graded() { c.level(v) } else { "" } }));
            }
            let people = self.choices(&format!("SELECT * FROM ({PEOPLE}) ORDER BY name"))?;
            let places = self.choices(&format!("SELECT * FROM ({PLACES}) ORDER BY name"))?;
            let sightings = self
            .db
            .prepare(&format!(
                "SELECT x.actor,x.detail,x.at,x.turn FROM ({PEOPLE}) p JOIN episodes x
          ON x.id=(SELECT max(id) FROM episodes WHERE actor=p.id AND kind='sighting' AND subject='seen')
          WHERE x.visible=1 ORDER BY x.id DESC"
            ))
            .map_err(err)?
            .query_map([], |r| {
                Ok(json!({"owner":r.get::<_,i64>(0)?,"text":r.get::<_,String>(1)?,"at":clock::describe(r.get(2)?),"source":r.get::<_,String>(3)?}))
            })
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
            let items = self
                .db
                .prepare("SELECT id,name,quantity,equipped FROM items WHERE owner_id=?1 ORDER BY equipped DESC,name")
                .map_err(err)?
                .query_map([player], |r| {
                    Ok(json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?,"count":r.get::<_,i64>(2)?,"worn":r.get::<_,bool>(3)?}))
                })
                .map_err(err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(err)?;
            let here = self.entity_location(player)?;
            let account: Option<i64> = self
                .db
                .query_row("SELECT id FROM accounts WHERE owner_kind='entity' AND owner_id=?1 ORDER BY id LIMIT 1", [player], |r| r.get(0))
                .optional()
                .map_err(err)?;
            let purse = self.money(account.map_or(Ok(0), |a| self.balance(a))?)?;
            let now =
                json!({ "at": clock::describe(self.now()?), "weather": self.weather()?, "place": here.map(|l| self.location_name(l)).transpose()? });
            let history = who.map_or_else(|| Ok(Vec::new()), |id| self.history(id, true))?;
            let routes=self.db.prepare(&format!("WITH seen AS ({PLACES}) SELECT CASE WHEN a IN(SELECT id FROM seen) THEN a END,CASE WHEN b IN(SELECT id FROM seen) THEN b END,r.one_way,r.terrain,r.distance_km FROM routes r
            JOIN knowledge k ON k.subject='route' AND k.subject_id=r.id AND k.state IN('noticed','known')
            WHERE a IN(SELECT id FROM seen) OR b IN(SELECT id FROM seen)")).map_err(err)?
            .query_map([],|r|Ok((r.get::<_,Option<i64>>(0)?,r.get::<_,Option<i64>>(1)?,r.get::<_,bool>(2)?,r.get::<_,String>(3)?,r.get::<_,f64>(4)?))).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
            let search = search.trim().chars().take(100).collect::<String>();
            let args = params![search, i64::from(page) * 40];
            let heard = params![search, i64::from(page) * 40, who];
            let timeline=self.db.prepare("SELECT turn,at,kind,detail FROM episodes WHERE visible=1 AND (?1='' OR instr(lower(detail),lower(?1))>0) ORDER BY id DESC LIMIT 41 OFFSET ?2").map_err(err)?
            .query_map(args,|r|Ok(json!({"turn":r.get::<_,String>(0)?,"at":clock::describe(r.get(1)?),"kind":r.get::<_,String>(2)?,"text":r.get::<_,String>(3)?}))).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
            let evidence=self.db.prepare(&format!("SELECT m.entity_id,e.name,m.source_turn,m.text,m.at,
          EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text)
          {EVIDENCE} AND (?3 IS NULL OR m.entity_id=?3) AND (?1='' OR instr(lower(m.text),lower(?1))>0 OR instr(lower(e.name),lower(?1))>0) ORDER BY m.id DESC LIMIT 41 OFFSET ?2")).map_err(err)?
            .query_map(heard,|r|Ok(json!({"owner":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?,"source":r.get::<_,String>(2)?,"original":r.get::<_,String>(3)?,"at":clock::describe(r.get(4)?),"excluded":r.get::<_,bool>(5)?}))).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
            let (threads, settled) = self.threads_shown()?;
            let spot = place.or(here).filter(|id| places.iter().any(|(p, _)| p == id));
            let there = spot.map_or_else(|| Ok(Vec::new()), |id| self.seen_at(id))?;
            Ok(
                json!({ "revision":revision,"options":options,"values":values,"people":people,"sightings":sightings,"places":places,"routes":routes,"here":here,"items":items,"now":now,"purse":purse,"property":self.holdings_of(player)?,"company":self.company()?,"history":history,"threads":threads,"settled":settled,"spot":spot,"there":there,"timeline":timeline,"evidence":evidence }),
            )
        }
    }
}

pub(crate) mod assist {
    //! What WUPI (the assistant cat) can read and change inside a story's world, when the user asks.
    //!
    //! These are author's edits, not story events, so they're made with the turn journal off
    //! (`untracked`): rerolling or deleting a message never quietly takes one back. Every change
    //! hands back what it replaced, so the assistant chat can offer Undo.
    //!
    //! Numbers stay in here. Feelings, honesty and greed go in and out as words on fixed scales, the
    //! same way every other AI sees them.

    use rusqlite::{OptionalExtension, params};
    use serde_json::{Value, json};

    use crate::npc::minds::{attitude_word, tidy};
    use crate::world::clock;
    use crate::world::fog::{KNOWN, NOTICED};
    use crate::world::threads::{KINDS as THREAD_KINDS, STATUSES as THREAD_STATUSES, ThreadIn};
    use crate::world::{Result, World, err};

    /// Word scales, each word standing for the middle of its band.
    pub const TRUST: [(&str, i32); 7] =
        [("deeply distrusts", -8), ("distrusts", -5), ("wary", -2), ("neutral", 0), ("somewhat trusts", 2), ("trusts", 5), ("trusts completely", 8)];
    pub const AFFECTION: [(&str, i32); 7] =
        [("hates", -8), ("dislikes", -5), ("cool", -2), ("neutral", 0), ("likes", 2), ("fond", 5), ("deeply attached", 8)];
    pub const FEAR: [(&str, i32); 4] = [("unafraid", 0), ("uneasy", 2), ("afraid", 5), ("terrified", 8)];
    pub const HONESTY: [(&str, i32); 5] = [("liar", 10), ("shifty", 30), ("average", 50), ("honest", 70), ("saintly", 90)];
    pub const GREED: [(&str, i32); 5] = [("generous", 10), ("fair", 30), ("average", 50), ("greedy", 70), ("grasping", 90)];

    pub fn words(scale: &[(&'static str, i32)]) -> Vec<&'static str> {
        scale.iter().map(|s| s.0).collect()
    }

    /// The word for a value: the nearest on the scale, a tie going away from zero (1 trust is
    /// "somewhat trusts" and 1 fear "uneasy", as npc.rs says them).
    pub fn word_for(scale: &[(&'static str, i32)], v: i32) -> &'static str {
        scale.iter().min_by_key(|(_, x)| ((x - v).abs(), -x.abs())).map(|s| s.0).unwrap_or("neutral")
    }

    fn value_of(scale: &[(&'static str, i32)], w: &str) -> Option<i32> {
        let w = w.trim().to_lowercase();
        scale.iter().find(|s| s.0 == w).map(|s| s.1)
    }

    fn goals_of(json_text: &str) -> Vec<(String, String)> {
        let v: Value = serde_json::from_str(json_text).unwrap_or(json!([]));
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|g| match g {
                        Value::String(s) => Some((s.clone(), "active".to_string())),
                        Value::Object(o) => {
                            Some((o.get("text")?.as_str()?.to_string(), o.get("status").and_then(Value::as_str).unwrap_or("active").to_string()))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// One field of a patch, when it's there.
    fn text(args: &Value, key: &str) -> Option<String> {
        args.get(key).and_then(Value::as_str).map(str::to_string)
    }

    impl World {
        /// Runs an edit with the turn journal off, then puts the journal back as it was.
        pub fn untracked<T>(&self, f: impl FnOnce(&World) -> Result<T>) -> Result<T> {
            let (turn, variant): (Option<String>, String) =
                self.db.query_row("SELECT turn, variant FROM undo_state WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            self.db.execute("UPDATE undo_state SET turn = NULL WHERE id = 1", []).map_err(err)?;
            let out = f(self);
            self.db.execute("UPDATE undo_state SET turn = ?1, variant = ?2 WHERE id = 1", params![turn, variant]).map_err(err)?;
            out
        }

        fn place_of(&self, loc: Option<i64>) -> Result<Option<String>> {
            match loc {
                Some(l) => Ok(self.db.query_row("SELECT name FROM locations WHERE id = ?1", params![l], |r| r.get(0)).optional().map_err(err)?),
                None => Ok(None),
            }
        }

        fn the_player(&self) -> Result<i64> {
            self.player()?.ok_or_else(|| "this story has no player character yet".to_string())
        }

        /// Where the story stands, as the player character knows it.
        pub fn wupi_status(&self) -> Result<Value> {
            let p = self.the_player()?;
            let (name, health, stamina, alive, loc): (String, i32, i32, bool, Option<i64>) = self
                .db
                .query_row("SELECT name, health, stamina, alive, location_id FROM entities WHERE id = ?1", params![p], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(err)?;
            let purse = self.purse(p)?;
            let mut carrying = Vec::new();
            {
                let mut stmt = self.db.prepare("SELECT id, name, quantity, equipped FROM items WHERE owner_id = ?1 ORDER BY id").map_err(err)?;
                let rows = stmt
                    .query_map(params![p], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, bool>(3)?)))
                    .map_err(err)?;
                for row in rows {
                    let (id, n, q, e) = row.map_err(err)?;
                    carrying.push(json!({ "item": id, "name": n, "count": q, "in_use": e }));
                }
            }
            let mut here = Vec::new();
            if let Some(l) = loc {
                for e in self.view(l)?.entities.iter().filter(|e| e.state != crate::world::fog::SENSED && e.condition != "dead") {
                    let attitude: String = self
                        .db
                        .query_row("SELECT attitude FROM npc_minds WHERE entity_id = ?1", params![e.id], |r| r.get(0))
                        .optional()
                        .map_err(err)?
                        .unwrap_or_else(|| if e.hostile { "hostile".into() } else { "neutral".into() });
                    here.push(json!({ "person": e.id, "name": e.name, "attitude": attitude, "condition": e.condition }));
                }
            }
            let party: Vec<Value> =
                self.party()?.into_iter().map(|m| json!({ "person": m.id, "name": m.name, "role": m.role, "status": m.status })).collect();
            let now = self.now()?;
            let threads: Vec<Value> = self
            .open_threads()?
            .into_iter()
            .map(|t| json!({ "thread": t.id, "kind": t.kind, "text": t.text, "who": t.who, "due": t.due_at.map(clock::describe), "overdue": t.due_at.is_some_and(|d| d <= now) }))
            .collect();
            Ok(json!({
                "player_character": name,
                "time": clock::describe(now),
                "place": self.place_of(loc)?,
                "condition": crate::npc::referee::condition(health, alive),
                "tiredness": crate::npc::body::fatigue(stamina).unwrap_or("rested"),
                "mood": self.mood()?,
                "money": self.money(self.balance(purse)?)?,
                "carrying": carrying,
                "here": here,
                "party": party,
                "open_threads": threads,
                "meters": self.meter_readings(p)?,
                "dead": self.meta("death_turn")?.is_some(),
            }))
        }

        /// People in the story. "known": met, seen or remembering the player; "here": who the player
        /// can see now; "all": everyone, the unmet too.
        pub fn wupi_people(&self, scope: &str, search: &str) -> Result<Value> {
            let p = self.the_player()?;
            let filter = match scope {
            "here" => {
                let Some(l) = self.entity_location(p)? else { return Ok(json!([])) };
                let ids: Vec<String> = self.view(l)?.entities.iter().filter(|e| e.state != crate::world::fog::SENSED).map(|e| e.id.to_string()).collect();
                if ids.is_empty() {
                    return Ok(json!([]));
                }
                format!("e.id IN ({})", ids.join(","))
            }
            "all" => "1".to_string(),
            _ => format!(
                "(EXISTS (SELECT 1 FROM knowledge k WHERE k.subject = 'entity' AND k.subject_id = e.id AND k.state IN ('{NOTICED}', '{KNOWN}'))
                  OR EXISTS (SELECT 1 FROM npc_memories m WHERE m.entity_id = e.id AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND {}))",
                crate::npc::perceptions::personal("m.text")
            ),
        };
            let like = format!("%{}%", search.trim().to_lowercase());
            let sql = format!(
                "SELECT e.id, e.name, e.kind, e.alive, e.hostile, l.name, m.attitude, COALESCE(m.personality, '') <> ''
             FROM entities e LEFT JOIN npc_minds m ON m.entity_id = e.id LEFT JOIN locations l ON l.id = e.location_id
             WHERE e.kind != 'player' AND {filter} AND (?1 = '%%' OR lower(e.name) LIKE ?1 OR lower(e.detail) LIKE ?1)
             ORDER BY e.alive DESC, (m.personality IS NOT NULL AND m.personality <> '') DESC, e.id LIMIT 40"
            );
            let mut stmt = self.db.prepare(&sql).map_err(err)?;
            let rows = stmt
                .query_map(params![like], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, bool>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, bool>(7)?,
                    ))
                })
                .map_err(err)?;
            let mut out = Vec::new();
            for row in rows {
                let (id, name, kind, alive, hostile, place, attitude, minded) = row.map_err(err)?;
                out.push(json!({
                    "person": id,
                    "name": name,
                    "kind": kind,
                    "alive": alive,
                    "where": place,
                    "attitude": attitude.unwrap_or_else(|| if hostile { "hostile".into() } else { "neutral".into() }),
                    "has_mind": minded,
                }));
            }
            Ok(Value::Array(out))
        }

        fn entity_exists(&self, id: i64) -> Result<bool> {
            Ok(self
                .db
                .query_row("SELECT 1 FROM entities WHERE id = ?1 AND kind != 'player'", params![id], |_| Ok(()))
                .optional()
                .map_err(err)?
                .is_some())
        }

        /// Everything about one person, hidden parts kept apart under "hidden".
        pub fn wupi_person(&self, id: i64) -> Result<Value> {
            if !self.entity_exists(id)? {
                return Err(format!("there's no person {id} in this story"));
            }
            let (name, kind, detail, alive, health, hostile, loc, count): (String, String, String, bool, i32, bool, Option<i64>, i64) = self
                .db
                .query_row("SELECT name, kind, detail, alive, health, hostile, location_id, count FROM entities WHERE id = ?1", params![id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
                })
                .map_err(err)?;
            let mut out = json!({
                "person": id,
                "name": name,
                "kind": kind,
                "description": detail,
                "alive": alive,
                "condition": crate::npc::referee::condition(health, alive),
                "hostile": hostile,
                "where": self.place_of(loc)?,
            });
            if count > 1 {
                out["count"] = json!(count);
            }
            type MindRow = (String, String, String, String, String, i32, i32, i32, i32, i32, bool);
            let mind: Option<MindRow> = self
            .db
            .query_row(
                "SELECT personality, goals, doing, feeling, intent, trust, affection, fear, honesty, greed, deceiving FROM current_minds WHERE entity_id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)),
            )
            .optional()
            .map_err(err)?;
            let memories: Vec<String> = {
                let mut stmt = self.db.prepare(&format!("SELECT text FROM npc_memories m WHERE entity_id = ?1 AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND {} ORDER BY id DESC LIMIT 8", crate::npc::perceptions::personal("text"))).map_err(err)?;
                let rows = stmt.query_map(params![id], |r| r.get::<_, String>(0)).map_err(err)?;
                let mut v: Vec<String> = rows.collect::<std::result::Result<_, _>>().map_err(err)?;
                v.reverse();
                v
            };
            let relationships: Vec<String> = {
                let mut stmt = self
                    .db
                    .prepare("SELECT e.name, r.state FROM relationships r JOIN entities e ON e.id = r.b WHERE r.a = ?1 ORDER BY e.name LIMIT 8")
                    .map_err(err)?;
                let rows = stmt.query_map(params![id], |r| Ok(format!("{}: {}", r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            match mind.filter(|m| !m.0.is_empty()) {
                Some((personality, goals, activity, thoughts, intent, trust, affection, fear, honesty, greed, deceiving)) => {
                    let goals: Vec<String> =
                        goals_of(&goals).into_iter().map(|(t, s)| if s == "active" { t } else { format!("{t} ({s})") }).collect();
                    out["personality"] = json!(personality);
                    out["goals"] = json!(goals);
                    out["doing"] = json!(activity);
                    out["feels"] = json!(thoughts);
                    out["toward_player"] = json!({
                        "trust": word_for(&TRUST, trust),
                        "affection": word_for(&AFFECTION, affection),
                        "fear": word_for(&FEAR, fear),
                    });
                    out["honesty"] = json!(word_for(&HONESTY, honesty));
                    out["greed"] = json!(word_for(&GREED, greed));
                    let knows = match self.player()? {
                        Some(pid) => self.knows_lines(id, pid, 6)?,
                        None => Vec::new(),
                    };
                    out["hidden"] = json!({ "intends": intent, "deceiving_the_player": deceiving, "knows_about_player": knows });
                }
                None => {
                    out["has_mind"] = json!(false);
                }
            }
            out["remembers_about_player"] = json!(memories);
            out["relationships"] = json!(relationships);
            Ok(out)
        }

        /// Changes only the fields given. Returns the fields as they were, for Undo. A person without
        /// a mind gets one as soon as they're given a personality.
        pub fn wupi_change_person(&self, id: i64, args: &Value) -> Result<Value> {
            if !self.entity_exists(id)? {
                return Err(format!("there's no person {id} in this story"));
            }
            let before = self.wupi_person(id)?;
            let had_mind = before.get("personality").is_some();
            let given = |key: &str| args.get(key).is_some_and(|v| !v.is_null());

            // Everything is checked before anything is written, so a bad field changes nothing.
            let scales: [(&str, &[(&'static str, i32)]); 5] =
                [("trust", &TRUST), ("affection", &AFFECTION), ("fear", &FEAR), ("honesty", &HONESTY), ("greed", &GREED)];
            let mut feelings = Vec::new();
            for (key, scale) in scales {
                if let Some(word) = text(args, key) {
                    let v = value_of(scale, &word).ok_or_else(|| format!("{key} must be one of: {}", words(scale).join(", ")))?;
                    feelings.push((key, v));
                }
            }
            let mind_keys = ["personality", "goals", "doing", "feels", "intends", "remember", "trust", "affection", "fear", "honesty", "greed"];
            let touches_mind = mind_keys.iter().any(|k| given(k));
            if touches_mind && !had_mind && text(args, "personality").is_none_or(|p| p.trim().is_empty()) {
                return Err(format!("{} has no mind yet: give them a personality too", before["name"].as_str().unwrap_or("they")));
            }

            let toward = before.get("toward_player").cloned().unwrap_or(json!({}));
            let hidden = before.get("hidden").cloned().unwrap_or(json!({}));
            // What Undo puts back: the old value, or empty for a mind that didn't exist.
            let old = |key: &str| -> Value {
                let v = match key {
                    "trust" | "affection" | "fear" => toward[key].clone(),
                    "intends" => hidden["intends"].clone(),
                    _ => before[key].clone(),
                };
                if v.is_null() { if key == "goals" { json!([]) } else { json!("") } } else { v }
            };
            let mut undo = serde_json::Map::new();
            let mut changed: Vec<&str> = Vec::new();
            self.untracked(|w| {
            let note = |key: &'static str, undo: &mut serde_json::Map<String, Value>, changed: &mut Vec<&str>| {
                undo.insert(key.into(), old(key));
                changed.push(key);
            };
            if let Some(v) = text(args, "name").map(|v| tidy(&v, 60)).filter(|v| !v.is_empty()) {
                w.db.execute("UPDATE entities SET name = ?2 WHERE id = ?1", params![id, v]).map_err(err)?;
                note("name", &mut undo, &mut changed);
            }
            if let Some(v) = text(args, "description") {
                w.db.execute("UPDATE entities SET detail = ?2 WHERE id = ?1", params![id, tidy(&v, 400)]).map_err(err)?;
                note("description", &mut undo, &mut changed);
            }
            if let Some(h) = args.get("hostile").and_then(Value::as_bool) {
                w.db.execute("UPDATE entities SET hostile = ?2 WHERE id = ?1", params![id, h]).map_err(err)?;
                undo.insert("hostile".into(), before["hostile"].clone());
                changed.push("hostile");
            }
            if touches_mind {
                w.db.execute("INSERT OR IGNORE INTO npc_minds (entity_id) VALUES (?1)", params![id]).map_err(err)?;
                w.db.execute("UPDATE entities SET important = 1 WHERE id = ?1", params![id]).map_err(err)?;
            }
            for (key, col, max) in [("personality", "personality", 400), ("doing", "activity", 160), ("feels", "thoughts", 200), ("intends", "intent", 200)] {
                if let Some(v) = text(args, key) {
                    w.db.execute(&format!("UPDATE npc_minds SET {col} = ?2 WHERE entity_id = ?1"), params![id, tidy(&v, max)]).map_err(err)?;
                    note(key, &mut undo, &mut changed);
                }
            }
            if let Some(list) = args.get("goals").and_then(Value::as_array) {
                let goals: Vec<Value> =
                    list.iter().filter_map(Value::as_str).map(|g| tidy(g, 120)).filter(|g| !g.is_empty()).take(4).map(|g| json!({ "text": g, "status": "active" })).collect();
                w.db.execute("UPDATE npc_minds SET goals = ?2 WHERE entity_id = ?1", params![id, Value::Array(goals).to_string()]).map_err(err)?;
                note("goals", &mut undo, &mut changed);
            }
            // Something they now remember about the player, kept with their other memories.
            if let Some(t) = text(args, "remember").map(|t| tidy(&t, 200)).filter(|t| t.chars().count() >= 3) {
                w.db.execute("INSERT INTO npc_memories (entity_id, at, text) VALUES (?1, ?2, ?3)", params![id, w.now()?, t]).map_err(err)?;
                undo.insert("_unremember".into(), json!(w.db.last_insert_rowid()));
                changed.push("remember");
            }
            // Undo of the above.
            if let Some(row) = args.get("_unremember").and_then(Value::as_i64) {
                w.db.execute("DELETE FROM npc_memories WHERE id = ?1 AND entity_id = ?2", params![row, id]).map_err(err)?;
                changed.push("remember");
            }
            for (key, v) in &feelings {
                w.db.execute(&format!("UPDATE npc_minds SET {key} = ?2 WHERE entity_id = ?1"), params![id, v]).map_err(err)?;
                if had_mind {
                    undo.insert((*key).into(), old(key));
                }
                changed.push(*key);
            }
            // The one word everyone else reads for how they take the player.
            let feel: Option<(i32, i32, i32, bool)> = w
                .db
                .query_row("SELECT m.trust, m.affection, m.fear, e.hostile FROM npc_minds m JOIN entities e ON e.id = m.entity_id WHERE m.entity_id = ?1", params![id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()
                .map_err(err)?;
            if let Some((t, a, f, h)) = feel {
                w.db.execute("UPDATE npc_minds SET attitude = ?2 WHERE entity_id = ?1", params![id, attitude_word(t, a, f, h)]).map_err(err)?;
            }
            Ok(())
        })?;
            if changed.is_empty() {
                return Err("nothing to change: give at least one field".into());
            }
            Ok(json!({ "changed": changed, "before": Value::Object(undo) }))
        }

        /* Memory */

        pub fn wupi_memory(&self, id: i64) -> Result<Option<(String, String)>> {
            self.db.query_row("SELECT text, kind FROM memories WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(err)
        }

        /// A fact added by hand. Kept under its own turn, so nothing that cleans up after deleted
        /// messages ever removes it.
        pub fn wupi_add_memory(&self, text: &str, vec: Option<&[f32]>) -> Result<i64> {
            let text = tidy(text, 1200);
            if text.chars().count() < 3 {
                return Err("the memory is empty".into());
            }
            let turn = format!("wupi-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
            let here = match self.player()? {
                Some(p) => self.entity_location(p)?,
                None => None,
            };
            self.remember(&turn, "fact", &text, 3, here, vec)
        }

        /// Rewrites a memory in place. Returns the old text.
        pub fn wupi_edit_memory(&self, id: i64, text: &str, vec: Option<&[f32]>) -> Result<String> {
            let tx = self.tx()?;
            let (old, _) = self.wupi_memory(id)?.ok_or_else(|| format!("there's no memory {id}"))?;
            let text = tidy(text, 1200);
            if text.chars().count() < 3 {
                return Err("the memory is empty".into());
            }
            self.db.execute("INSERT INTO memories_fts (memories_fts, rowid, text) VALUES ('delete', ?1, ?2)", params![id, old]).map_err(err)?;
            self.override_passage(id, Some(&text))?;
            self.db.execute("UPDATE memories SET text = ?2 WHERE id = ?1", params![id, text]).map_err(err)?;
            self.db.execute("INSERT INTO memories_fts (rowid, text) VALUES (?1, ?2)", params![id, text]).map_err(err)?;
            self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
            if let Some(v) = vec {
                self.db
                    .execute("INSERT INTO memories_vec (rowid, embedding) VALUES (?1, ?2)", params![id, crate::world::memory::blob(v)])
                    .map_err(err)?;
                self.db.execute("DELETE FROM memory_pending WHERE id=?1", [id]).map_err(err)?;
            } else {
                self.db.execute("INSERT OR IGNORE INTO memory_pending VALUES (?1)", [id]).map_err(err)?;
            }
            tx.commit().map_err(err)?;
            Ok(old)
        }

        /// Removes a memory. Returns its text.
        pub fn wupi_forget_memory(&self, id: i64) -> Result<String> {
            let tx = self.tx()?;
            let (old, _) = self.wupi_memory(id)?.ok_or_else(|| format!("there's no memory {id}"))?;
            self.override_passage(id, None)?;
            self.db.execute("INSERT INTO memories_fts (memories_fts, rowid, text) VALUES ('delete', ?1, ?2)", params![id, old]).map_err(err)?;
            self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
            self.db.execute("DELETE FROM memories WHERE id = ?1", params![id]).map_err(err)?;
            tx.commit().map_err(err)?;
            Ok(old)
        }

        /* Threads */

        pub fn wupi_add_thread(&self, kind: &str, text: &str, who: &str, due_hours: i64) -> Result<i64> {
            if !THREAD_KINDS.contains(&kind) {
                return Err(format!("kind must be one of: {}", THREAD_KINDS.join(", ")));
            }
            let t = ThreadIn { kind: kind.into(), text: text.into(), who: who.into(), due_hours: due_hours.max(0), on_player: true };
            self.untracked(|w| w.open_thread(&t))?
                .ok_or_else(|| "it wasn't added: it's empty, already open, or there are already 12 open threads".to_string())
        }

        /// Sets a thread's status and note directly (no trust won or lost over it, as when the story
        /// settles one). Returns (status, note) as they were.
        pub fn wupi_set_thread(&self, id: i64, status: &str, note: &str) -> Result<(String, String)> {
            if !THREAD_STATUSES.contains(&status) {
                return Err(format!("status must be one of: {}", THREAD_STATUSES.join(", ")));
            }
            let old: (String, String) = self
                .db
                .query_row("SELECT status, note FROM threads WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(err)?
                .ok_or_else(|| format!("there's no thread {id}"))?;
            if status == "open" && old.0 != "open" && self.open_threads()?.len() >= crate::world::threads::MAX_OPEN {
                return Err("there are already 12 open threads".into());
            }
            self.untracked(|w| {
                let rev = w.next_thread_rev()?;
                let closed = if status == "open" { None } else { Some(w.now()?) };
                w.db.execute(
                    "UPDATE threads SET status = ?2, note = CASE WHEN ?3 = '' THEN note ELSE ?3 END, closed_at = ?4, rev = ?5 WHERE id = ?1",
                    params![id, status, tidy(note, 160), closed, rev],
                )
                .map_err(err)?;
                Ok(())
            })?;
            Ok(old)
        }

        pub fn wupi_remove_thread(&self, id: i64) -> Result<()> {
            self.untracked(|w| {
                w.next_thread_rev()?;
                w.db.execute("DELETE FROM threads WHERE id = ?1", params![id]).map(|_| ()).map_err(err)
            })
        }

        /* Items and money */

        /// Something new the player character carries. Returns its id.
        pub fn wupi_give_item(&self, name: &str, count: i64, detail: &str) -> Result<i64> {
            let p = self.the_player()?;
            let name = tidy(name, 60);
            if name.is_empty() {
                return Err("the item needs a name".into());
            }
            if crate::world::delta::is_money(&name) {
                return Err("that's money: use change_money".into());
            }
            self.untracked(|w| {
                w.db.execute(
                    "INSERT INTO items (name, owner_id, quantity, detail) VALUES (?1, ?2, ?3, ?4)",
                    params![name, p, count.clamp(1, 9999), tidy(detail, 300)],
                )
                .map_err(err)?;
                Ok(w.db.last_insert_rowid())
            })
        }

        /// Takes some or all of something the player character carries. Returns the item as it was,
        /// so Undo can put it back.
        pub fn wupi_take_item(&self, id: i64, count: Option<i64>) -> Result<Value> {
            let p = self.the_player()?;
            type Row = (Option<i64>, String, i64, i32, bool, String, i64, i32, String);
            let row: Row = self
                .db
                .query_row(
                    "SELECT type_id, name, quantity, quality, equipped, category, value, tier, detail FROM items WHERE id = ?1 AND owner_id = ?2",
                    params![id, p],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
                )
                .optional()
                .map_err(err)?
                .ok_or_else(|| format!("the player character isn't carrying item {id}"))?;
            let take = count.unwrap_or(row.2).clamp(1, row.2);
            self.untracked(|w| {
                if take < row.2 {
                    w.db.execute("UPDATE items SET quantity = quantity - ?2 WHERE id = ?1", params![id, take]).map(|_| ()).map_err(err)
                } else {
                    w.db.execute("DELETE FROM items WHERE id = ?1", params![id]).map(|_| ()).map_err(err)
                }
            })?;
            Ok(json!({
                "item": id, "name": row.1, "taken": take, "left": row.2 - take,
                "row": { "type_id": row.0, "name": row.1, "quantity": take, "quality": row.3, "equipped": row.4, "category": row.5, "value": row.6, "tier": row.7, "detail": row.8 },
                "whole": take == row.2,
            }))
        }

        /// Undo for taking an item: the same item back, or the count back onto what's left.
        pub fn wupi_restore_item(&self, id: i64, row: &Value, whole: bool) -> Result<i64> {
            let p = self.the_player()?;
            let qty = row["quantity"].as_i64().unwrap_or(1);
            self.untracked(|w| {
            if !whole && w.db.execute("UPDATE items SET quantity = quantity + ?2 WHERE id = ?1 AND owner_id = ?3", params![id, qty, p]).map_err(err)? > 0 {
                return Ok(id);
            }
            w.db.execute(
                "INSERT INTO items (type_id, name, owner_id, quantity, quality, equipped, category, value, tier, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    row["type_id"].as_i64(),
                    row["name"].as_str().unwrap_or("item"),
                    p,
                    qty,
                    row["quality"].as_i64().unwrap_or(50),
                    row["equipped"].as_bool().unwrap_or(false),
                    row["category"].as_str().unwrap_or(""),
                    row["value"].as_i64().unwrap_or(0),
                    row["tier"].as_i64().unwrap_or(0),
                    row["detail"].as_str().unwrap_or(""),
                ],
            )
            .map_err(err)?;
            Ok(w.db.last_insert_rowid())
        })
        }

        pub fn wupi_delete_item(&self, id: i64) -> Result<()> {
            self.untracked(|w| w.db.execute("DELETE FROM items WHERE id = ?1", params![id]).map(|_| ()).map_err(err))
        }

        pub fn coin_names(&self) -> Result<Vec<String>> {
            Ok(self.coins()?.into_iter().map(|c| c.0).collect())
        }

        /// Gives the player character coins from nowhere, or takes them away, through the ledger.
        /// Returns what their purse holds afterwards.
        pub fn wupi_money(&self, give: bool, amount: i64, coin: &str) -> Result<String> {
            let p = self.the_player()?;
            let want = coin.trim().to_lowercase();
            let value = self
                .coins()?
                .into_iter()
                .find(|(n, _)| n.to_lowercase().trim_end_matches('s') == want.trim_end_matches('s'))
                .map(|c| c.1)
                .ok_or_else(|| format!("this story's coins are {}", self.coin_names().unwrap_or_default().join(", ")))?;
            let base = amount.max(1).saturating_mul(value);
            let purse = self.purse(p)?;
            if !give && self.balance(purse)? < base {
                return Err(format!("they only have {}", self.money(self.balance(purse)?)?));
            }
            let (from, to) = if give { (crate::world::economy::WORLD_ACCOUNT, purse) } else { (purse, crate::world::economy::WORLD_ACCOUNT) };
            self.untracked(|w| {
                w.db.execute(
                    "INSERT INTO ledger (at, turn, from_account, to_account, amount, memo) VALUES (?1, 'wupi', ?2, ?3, ?4, 'set by WUPI')",
                    params![w.now()?, from, to, base],
                )
                .map(|_| ())
                .map_err(err)
            })?;
            self.money(self.balance(purse)?)
        }
    }
}

// endregion

// region: Geography, travel and discovery

pub(crate) mod build {
    //! Building the world. The Crafter and the Cartographer propose; this module checks and caps every
    //! part of the proposal and writes it.
    //!
    //! - Character sheets (Crafter): tier, skills, gear, abilities and starting money.
    //! - Places (Cartographer): the starting scene from the story's opening, then each place one step
    //!   ahead of the player, built before they get there. Until then a place is only a name and the
    //!   way to it (built = 0). Everything in a place exists before it's seen, and the fog decides
    //!   what the player notices.
    //! - Journeys: a far destination and the legs of the road to it. Travel walks them hour by hour.
    //! - Encounters: who or what stops a journey, at the strength the referee rolled.

    use rusqlite::{OptionalExtension, params};
    use serde::Deserialize;
    use serde_json::{Value, json};

    use crate::npc::compose::attr;
    use crate::npc::referee::{Referee, condition};
    use crate::world::economy::{WEALTH, WORLD_ACCOUNT};
    use crate::world::fog::{KNOWN, SENSED};
    use crate::world::map::{Encounter, Method, Nature};
    use crate::world::{Result, World, err};

    pub const SKILLS: [&str; 20] = [
        "melee",
        "archery",
        "athletics",
        "acrobatics",
        "stealth",
        "perception",
        "insight",
        "persuasion",
        "deception",
        "intimidation",
        "lockpicking",
        "sleight of hand",
        "survival",
        "medicine",
        "lore",
        "crafting",
        "riding",
        "sailing",
        "swimming",
        "magic",
    ];
    pub const CATEGORIES: [&str; 14] = [
        "food",
        "drink",
        "lodging",
        "service",
        "clothing",
        "tools",
        "weapons",
        "armor",
        "materials",
        "luxury",
        "medicine",
        "magic",
        "animals",
        "other",
    ];
    pub const VALUES: [&str; 5] = ["cheap", "ordinary", "costly", "precious", "priceless"];
    pub const QUALITY: [&str; 4] = ["crude", "ordinary", "fine", "masterwork"];
    pub const GEAR_KINDS: [&str; 6] = ["weapon", "armor", "shield", "tool", "clothing", "other"];
    pub const AREA_KINDS: [&str; 5] = ["settlement", "wilds", "dungeon", "landmark", "region"];
    pub const PLACE_KINDS: [&str; 16] = [
        "building",
        "room",
        "hall",
        "street",
        "square",
        "yard",
        "market",
        "dock",
        "road",
        "wilds",
        "cave",
        "dungeon",
        "ship",
        "landmark",
        "settlement",
        "other",
    ];
    pub const SIZES: [&str; 6] = ["hamlet", "village", "town", "large town", "city", "capital"];
    pub const WAYS: [&str; 11] = ["door", "archway", "stairs", "ladder", "passage", "street", "path", "road", "gate", "bridge", "tunnel"];
    pub const FEATURE_KINDS: [&str; 5] = ["object", "trap", "clue", "hazard", "cache"];
    pub const TERRAIN: [&str; 11] = ["road", "trail", "forest", "hills", "mountain", "swamp", "desert", "snow", "river", "sea", "tunnel"];

    /// Names models reach for over and over. Never shown to the model up front (that would only
    /// plant them); a Cartographer answer that uses one is asked again with just the names it used.
    pub const OVERUSED: [&str; 28] = [
        "elara",
        "lyra",
        "kael",
        "kaelen",
        "caelan",
        "seraphina",
        "thorne",
        "elias",
        "silas",
        "aria",
        "lysandra",
        "zephyr",
        "eldrin",
        "aldric",
        "vex",
        "elowen",
        "lirael",
        "liora",
        "nyx",
        "theron",
        "cassian",
        "isolde",
        "valerius",
        "aurelia",
        "evander",
        "sylas",
        // This model's own habit: nine of one world's 28 named people were Bram or Bramley.
        "bram",
        "bramley",
    ];

    /// A built place's summary as the Cartographer wrote it, without what it copied of its <place>
    /// brief beyond the place itself: the wider place's line ("Part of Moscow (settlement): ...")
    /// and the list of where it connects. Copied, they filled most of the 400 characters a summary
    /// may have and cut it off mid sentence (friend's logs, Dec 2026).
    fn own_summary(written: &str, parent: Option<&str>) -> String {
        let mut cut = written.len();
        let mut marks = vec!["Already connected to:".to_string()];
        if let Some(p) = parent.map(str::trim).filter(|p| !p.is_empty()) {
            marks.push(format!("Part of {p} ("));
        }
        for m in &marks {
            if let Some(i) = written.find(m.as_str()) {
                cut = cut.min(i);
            }
        }
        written[..cut].trim().to_string()
    }

    /// The names people in the world already go by, newest first and at most `limit`, for the
    /// Cartographer's <names_taken>: told none, it named the people of three streets built side by
    /// side after the same two people already standing in the square (friend's logs, Dec 2026).
    pub fn names_taken(existing: &[String], limit: usize) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for n in existing.iter().rev().map(|n| n.trim()).filter(|n| crate::world::delta::personal_name(n)) {
            if out.len() == limit {
                break;
            }
            if !out.iter().any(|o| o.eq_ignore_ascii_case(n)) {
                out.push(n.to_string());
            }
        }
        out
    }

    /// After the retry, anyone whose first name still clashes is known by what they are.
    pub fn unname_taken(people: &mut [CastIn], existing: &[String]) {
        for i in clashes(people, existing) {
            people[i].name = plain_name(&people[i].what);
        }
    }

    fn first_word(n: &str) -> &str {
        n.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()).unwrap_or("")
    }

    /// Which of a cast clash with a first name already in the world, or with someone earlier in the
    /// same cast.
    pub(crate) fn clashes(cast: &[CastIn], existing: &[String]) -> Vec<usize> {
        // Everyone already in the world with a name of their own, then each new person in turn, so
        // two in one cast clash too. Names, not descriptions: two "Fish Sellers" don't clash.
        let mut theirs: Vec<String> = existing
            .iter()
            .filter(|n| crate::world::delta::personal_name(n))
            .map(|n| first_word(n).to_lowercase())
            .filter(|w| w.len() >= 3)
            .collect();
        let mut out = Vec::new();
        // Anyone with a name of their own, mind or not: playtest 3 had four Garricks, most of them
        // without a mind, so the check never saw them.
        let named = |p: &CastIn| {
            let first = first_word(&p.name).to_lowercase();
            !p.personality.trim().is_empty() || (crate::world::delta::personal_name(&p.name) && !crate::npc::words::mentions(&p.what, &first))
        };
        for (i, p) in cast.iter().enumerate().filter(|(_, p)| named(p)) {
            let mine = first_word(&p.name).to_lowercase();
            // The very same full name is that person (someone the card or Codex already has), not a
            // clash. A lone first name isn't enough to say so: four different Garricks once came in
            // that way.
            let same = p.name.split_whitespace().count() >= 2 && existing.iter().any(|e| e.trim().eq_ignore_ascii_case(p.name.trim()));
            let clash = !same
                && mine.len() >= 3
                && theirs.iter().any(|t| *t == mine || (t.len().min(mine.len()) >= 4 && (t.starts_with(&mine) || mine.starts_with(t.as_str()))));
            if clash {
                out.push(i);
            } else if mine.len() >= 3 {
                theirs.push(mine);
            }
        }
        out
    }

    /// The overused names in these names, once each, as they were written.
    pub fn overused<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for n in names {
            for w in n.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
                if OVERUSED.contains(&w.to_lowercase().as_str()) && !out.iter().any(|x| x.eq_ignore_ascii_case(w)) {
                    out.push(w.to_string());
                }
            }
        }
        out
    }

    /// "a nervous clerk, ink on his cuffs" as a name: "Nervous clerk".
    /// The head of the description: past a lone word before a comma ("Weary, sun-beaten traveler"),
    /// stopped where it starts describing ("in a grease-stained apron", "with a pack mule"), at
    /// most four whole words.
    pub fn plain_name(what: &str) -> String {
        let t = what.trim();
        let t = t.split([';', '.']).next().unwrap_or("").trim();
        let parts: Vec<&str> = t.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
        let head = match parts.as_slice() {
            [one, two, ..] if one.split_whitespace().count() < 2 => format!("{one} {two}"),
            [one, ..] => one.to_string(),
            [] => String::new(),
        };
        // "for the", "of the": a name that ran on into what they do ("Junior clerk for the toll
        // house" was cut to "Junior clerk for the" in playtest 3).
        const STOPS: [&str; 17] =
            ["who", "that", "with", "in", "from", "carrying", "wearing", "holding", "whose", "at", "for", "of", "to", "on", "by", "near", "behind"];
        let mut words: Vec<&str> = Vec::new();
        for (i, w) in head.split_whitespace().enumerate() {
            if i == 0 && ["a", "an", "the"].contains(&w.to_lowercase().as_str()) {
                continue;
            }
            let lw = w.to_lowercase();
            // "with a pack mule", or what they're doing ("looking for scrap", "traveling alone").
            if words.len() >= 2 && STOPS.contains(&lw.as_str()) || !words.is_empty() && lw.len() > 5 && lw.ends_with("ing") || words.len() >= 4 {
                break;
            }
            words.push(w);
        }
        while words
            .last()
            .is_some_and(|w| ["a", "an", "the", "and", "or", "of", "for", "to", "at", "by", "on", "in"].contains(&w.to_lowercase().as_str()))
        {
            words.pop();
        }
        let t = words.join(" ");
        let mut c = t.chars();
        let name: String = match c.next() {
            Some(f) => f.to_uppercase().chain(c).collect(),
            None => String::new(),
        };
        if name.is_empty() { "Stranger".into() } else { name }
    }

    /* Small helpers */

    fn pick<'a>(list: &[&'a str], v: &str, fallback: &'a str) -> &'a str {
        let v = v.trim().to_lowercase();
        list.iter().find(|x| **x == v).copied().unwrap_or(fallback)
    }

    fn clean(s: &str, max: usize) -> String {
        let t: String = s.trim().chars().filter(|c| !c.is_control()).collect();
        if t.chars().count() > max { t.chars().take(max).collect::<String>().trim_end().to_string() } else { t }
    }

    /// Lowercase words only, without a leading "the", for matching names loosely.
    pub fn simplify(s: &str) -> String {
        let s: String = s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
        let words: Vec<&str> = s.split_whitespace().collect();
        let words = if words.first() == Some(&"the") { &words[1..] } else { &words[..] };
        words.join(" ")
    }

    /// A category's base value in base units at an ordinary town, before quality.
    fn category_base(category: &str) -> i64 {
        match category {
            "food" => 8,
            "drink" => 4,
            "lodging" => 50,
            "service" => 30,
            "clothing" => 150,
            "tools" => 120,
            "weapons" => 1500,
            "armor" => 2500,
            "materials" => 60,
            "luxury" => 800,
            "medicine" => 200,
            "magic" => 5000,
            "animals" => 3000,
            _ => 50,
        }
    }

    pub fn base_value(category: &str, value: &str) -> i64 {
        let m = match value {
            "cheap" => 0.3,
            "costly" => 4.0,
            "precious" => 20.0,
            "priceless" => 100.0,
            _ => 1.0,
        };
        ((category_base(category) as f64) * m).round().max(1.0) as i64
    }

    /// The words that tell a place apart, without articles, "old", or what kind of place it is:
    /// "The Old Saltery" and "the Saltery" are both {saltery}, "Sarn River" and "The River Sarn"
    /// are {sarn}. Possessives keep their name ("Mother Ock's" is {mother, ock}).
    pub(crate) fn place_words(name: &str) -> (std::collections::BTreeSet<String>, std::collections::BTreeSet<String>) {
        const FILLER: [&str; 8] = ["the", "a", "an", "of", "and", "old", "ye", "olde"];
        const PLAIN: &[&str] = &[
            "river",
            "street",
            "row",
            "lane",
            "road",
            "square",
            "market",
            "inn",
            "tavern",
            "house",
            "hall",
            "shop",
            "cookshop",
            "yard",
            "quay",
            "dock",
            "docks",
            "wharf",
            "pier",
            "bridge",
            "gate",
            "tower",
            "keep",
            "chapel",
            "temple",
            "church",
            "mill",
            "store",
            "warehouse",
            "stall",
            "stalls",
            "office",
            "stair",
            "stairs",
            "steps",
            "walk",
            "way",
            "alley",
            "place",
            "corner",
            "end",
            "side",
            "lodge",
            "beach",
            "shore",
            "strand",
            "sands",
            "cove",
            "bay",
            "harbor",
            "harbour",
            "bath",
            "baths",
            "bathhouse",
            "spa",
        ];
        static KINDS: std::sync::LazyLock<std::collections::HashSet<&'static str>> =
            std::sync::LazyLock::new(|| PLAIN.iter().map(|p| p.trim_end_matches('s')).collect());
        simplify(name)
            .split(' ')
            .filter(|w| !w.is_empty() && *w != "s" && !FILLER.contains(w))
            .map(|w| w.trim_end_matches('s').to_string())
            .partition(|w| !KINDS.contains(w.as_str()))
    }

    /// A name every building can have a place by ("the Cellar", "Back Room", "the Kitchen"): it
    /// names a part of somewhere, so it's only the same place as one close by.
    pub(crate) fn room_like(name: &str) -> bool {
        const ROOMS: &[&str] = &[
            "cellar",
            "kitchen",
            "loft",
            "hayloft",
            "attic",
            "back",
            "front",
            "room",
            "common",
            "storeroom",
            "store",
            "pantry",
            "larder",
            "scullery",
            "courtyard",
            "yard",
            "garden",
            "upstair",
            "downstair",
            "basement",
            "vault",
            "chamber",
            "study",
            "bedroom",
            "parlor",
            "parlour",
            "taproom",
            "tap",
            "privy",
            "landing",
            "corridor",
            "hallway",
            "hall",
            "stairwell",
            "stair",
            "balcony",
            "roof",
            "rooftop",
            "washroom",
            "bunkroom",
            "dormitory",
            "gallery",
            "cloister",
            "undercroft",
            "crypt",
            "cell",
            "office",
            "upper",
            "lower",
            "main",
            "private",
            "guest",
            "servant",
            "quarter",
            "floor",
            "ground",
            "first",
            "second",
            "top",
        ];
        let words: Vec<String> = simplify(name)
            .split(' ')
            .filter(|w| !w.is_empty() && !["the", "a", "an", "of", "s"].contains(w))
            .map(|w| w.trim_end_matches('s').to_string())
            .collect();
        !words.is_empty() && words.iter().all(|w| ROOMS.contains(&w.as_str()))
    }

    /// Whether a name that find_location reads as `place` is a part of it rather than the place in
    /// other words: "The Saltery Yard" of The Saltery is (it adds a kind of place), "the old
    /// Saltery" isn't.
    fn names_a_part(name: &str, place: &str) -> bool {
        place_words(name).1 != place_words(place).1
    }

    /// A shop is a holding. Its key, ledger and deed can still be carried.
    fn names_premises(name: &str) -> bool {
        let words = crate::npc::words::normalize(name);
        let head = words.split_whitespace().next_back().unwrap_or("");
        matches!(
            head,
            "shop"
                | "store"
                | "tavern"
                | "inn"
                | "bakery"
                | "brewery"
                | "workshop"
                | "warehouse"
                | "farm"
                | "ranch"
                | "estate"
                | "restaurant"
                | "business"
                | "clinic"
                | "bookshop"
        ) && !["portable", "miniature", "toy", "model", "deed", "map", "key", "keys", "title", "license", "permit", "picture", "photo", "painting"]
            .iter()
            .any(|w| words.split_whitespace().any(|t| t == *w))
    }

    /// Everyday tools and sticks people fight with when they have to.
    fn improvised(name: &str) -> bool {
        const TOOLS: [&str; 24] = [
            "hook",
            "boathook",
            "gaff",
            "knife",
            "club",
            "cudgel",
            "staff",
            "pole",
            "pitchfork",
            "sickle",
            "hammer",
            "crowbar",
            "hatchet",
            "cleaver",
            "shovel",
            "spade",
            "oar",
            "quarterstaff",
            "stick",
            "rod",
            "scythe",
            "billhook",
            "mallet",
            "wrench",
        ];
        let n = name.to_lowercase();
        n.split(|c: char| !c.is_alphanumeric()).any(|w| TOOLS.contains(&w) || w.ends_with("hook"))
    }

    /// Letters to change to turn one word into the other.
    fn edits(a: &str, b: &str) -> usize {
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for i in 1..=a.len() {
            let mut prev = row[0];
            row[0] = i;
            for j in 1..=b.len() {
                let cur = row[j];
                row[j] = (row[j] + 1).min(row[j - 1] + 1).min(prev + usize::from(a[i - 1] != b[j - 1]));
                prev = cur;
            }
        }
        row[b.len()]
    }

    /// The Crafter now and then misspells a thing from the description it was given ("boohook" for
    /// the boathook). A long word that isn't in the description but is a letter or two off one
    /// that is, starting the same, is that word.
    pub fn mend_names(sheet: &mut SheetIn, source: &str) {
        let known: Vec<String> = source.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 5).map(String::from).collect();
        let mend = |name: &str| -> String {
            name.split(' ')
                .map(|w| {
                    let lw = w.to_lowercase();
                    if lw.len() < 5 || !lw.chars().all(char::is_alphabetic) || known.contains(&lw) {
                        return w.to_string();
                    }
                    match known
                        .iter()
                        .filter(|k| k.chars().next() == lw.chars().next() && k.len().abs_diff(lw.len()) <= 2 && edits(k, &lw) <= 2)
                        .min_by_key(|k| edits(k, &lw))
                    {
                        Some(k) if w.chars().next().is_some_and(char::is_uppercase) => {
                            let mut c = k.chars();
                            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
                        }
                        Some(k) => k.clone(),
                        None => w.to_string(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        for g in &mut sheet.gear {
            g.name = mend(&g.name);
        }
        for a in &mut sheet.abilities {
            a.name = mend(&a.name);
        }
    }

    fn quality_number(q: &str) -> i32 {
        match q {
            "crude" => 25,
            "fine" => 75,
            "masterwork" => 95,
            _ => 50,
        }
    }

    /// Everyday things people buy by name, for when the player asks for something nobody listed.
    pub fn guess_category(name: &str) -> Option<&'static str> {
        let n = name.to_lowercase();
        let has = |w: &[&str]| w.iter().any(|x| n.split(|c: char| !c.is_alphanumeric()).any(|word| word == *x));
        if has(&[
            "ale", "beer", "wine", "mead", "cider", "whisky", "whiskey", "rum", "drink", "drinks", "pint", "mug", "cup", "tea", "coffee", "grog",
            "brandy", "gin", "vodka", "sake",
        ]) {
            Some("drink")
        } else if has(&[
            "bread",
            "meal",
            "stew",
            "food",
            "soup",
            "pie",
            "cheese",
            "meat",
            "fish",
            "apple",
            "supper",
            "breakfast",
            "dinner",
            "lunch",
            "loaf",
            "rations",
            "porridge",
        ]) {
            Some("food")
        } else if has(&["room", "bed", "bunk", "cot", "hammock", "loft", "lodging", "stay", "night", "nights"]) {
            Some("lodging")
        } else if has(&["bath", "shave", "haircut", "passage", "ride", "fare"]) {
            Some("service")
        } else if has(&["sword", "knife", "dagger", "axe", "bow", "arrows", "spear", "mace", "club", "crossbow", "pistol", "gun", "rifle"]) {
            Some("weapons")
        } else if has(&["armor", "armour", "helmet", "shield", "mail", "breastplate", "gambeson"]) {
            Some("armor")
        } else if has(&[
            "rope",
            "torch",
            "lantern",
            "hammer",
            "pick",
            "shovel",
            "lockpicks",
            "tools",
            "flint",
            "oil",
            "float",
            "net",
            "nets",
            "hook",
            "hooks",
            "line",
            "bucket",
            "sack",
            "bag",
            "pot",
            "needle",
            "saw",
            "chisel",
            "chain",
            "lock",
            "candle",
            "candles",
            "tinderbox",
            "pole",
            "oar",
            "oars",
            "ladder",
            "crowbar",
        ]) {
            Some("tools")
        } else if has(&[
            "pitch",
            "tar",
            "cork",
            "timber",
            "wood",
            "plank",
            "planks",
            "canvas",
            "sailcloth",
            "cloth",
            "leather",
            "nails",
            "twine",
            "cord",
            "thread",
            "wax",
            "glue",
            "iron",
            "copper",
            "tin",
            "resin",
            "hide",
            "hides",
        ]) {
            Some("materials")
        } else if has(&["cloak", "coat", "boots", "hat", "shirt", "dress", "clothes", "gloves", "trousers"]) {
            Some("clothing")
        } else if has(&["potion", "salve", "bandage", "bandages", "herbs", "medicine", "tonic", "remedy"]) {
            Some("medicine")
        } else if has(&["horse", "mule", "pony", "donkey", "dog", "goat", "ox"]) {
            Some("animals")
        } else {
            None
        }
    }

    /// What to call something bought without a name, by its category.
    pub fn generic_name(category: &str) -> &'static str {
        match category {
            "drink" => "a drink",
            "food" => "a meal",
            "lodging" => "a room for the night",
            "service" => "a service",
            "clothing" => "some clothes",
            "tools" => "some tools",
            "weapons" => "a weapon",
            "armor" => "some armor",
            "medicine" => "some medicine",
            "animals" => "an animal",
            _ => "some goods",
        }
    }

    /// Things bought to use up on the spot (a drink, a meal, a room) don't become items.
    pub fn consumed(category: &str) -> bool {
        matches!(category, "food" | "drink" | "lodging" | "service")
    }

    fn size_index(s: &str) -> usize {
        SIZES.iter().position(|x| *x == s.trim().to_lowercase()).unwrap_or(2)
    }

    fn wealth_index(s: &str) -> usize {
        WEALTH.iter().position(|x| *x == s.trim().to_lowercase()).unwrap_or(2)
    }

    fn way_terrain(way: &str) -> (&'static str, f64) {
        match way {
            "door" | "archway" | "stairs" | "ladder" => ("door", 0.01),
            "passage" | "tunnel" => ("passage", 0.05),
            "street" | "bridge" | "gate" => ("road", 0.2),
            "path" => ("trail", 0.5),
            _ => ("road", 1.0),
        }
    }

    fn wild_kind(kind: &str) -> bool {
        matches!(kind, "wilds" | "cave" | "dungeon" | "road")
    }

    /* What the jobs answer */

    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct GearIn {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub kind: String,
        #[serde(default)]
        pub quality: String,
        #[serde(default)]
        pub equipped: bool,
    }

    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct AbilityIn {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub what: String,
        #[serde(default)]
        pub kind: String,
        /// Moods that strengthen it.
        #[serde(default)]
        pub fuel: Vec<String>,
        #[serde(default)]
        pub power: String,
    }

    pub const ABILITY_KINDS: [&str; 8] = ["attack", "defend", "heal", "move", "sense", "control", "illusion", "other"];
    pub const ABILITY_POWER: [&str; 4] = ["minor", "moderate", "major", "legendary"];

    /// A character sheet from the Crafter.
    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct SheetIn {
        #[serde(default)]
        pub tier: i32,
        #[serde(default)]
        pub strong: Vec<String>,
        #[serde(default)]
        pub weak: Vec<String>,
        #[serde(default)]
        pub gear: Vec<GearIn>,
        #[serde(default)]
        pub abilities: Vec<AbilityIn>,
        /// The coins the description or the opening says they have, as written; empty when unsaid.
        #[serde(default)]
        pub money: String,
        #[serde(default)]
        pub wealth: String,
    }

    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct AreaIn {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub kind: String,
        #[serde(default)]
        pub wealth: String,
        #[serde(default)]
        pub size: String,
        #[serde(default)]
        pub danger: i32,
        #[serde(default)]
        pub summary: String,
    }

    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct PlaceIn {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub kind: String,
        #[serde(default)]
        pub light: String,
        #[serde(default)]
        pub summary: String,
    }

    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct ExitIn {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub kind: String,
        #[serde(default)]
        pub way: String,
        #[serde(default)]
        pub summary: String,
        #[serde(default)]
        pub hidden: i32,
    }

    #[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
    pub struct CastIn {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub what: String,
        #[serde(default)]
        pub doing: String,
        #[serde(default)]
        pub tier: i32,
        #[serde(default)]
        pub attitude: String,
        #[serde(default)]
        pub hostile: bool,
        #[serde(default)]
        pub hidden: bool,
        #[serde(default)]
        pub trade: Vec<String>,
        /// Only for people who could matter; they get a mind (see npc.rs).
        #[serde(default)]
        pub personality: String,
        #[serde(default)]
        pub goals: Vec<String>,
        /// The rare person or creature who can do something extraordinary.
        #[serde(default)]
        pub abilities: Vec<NpcAbilityIn>,
    }

    #[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
    pub struct NpcAbilityIn {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub kind: String,
        #[serde(default)]
        pub power: String,
    }

    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct ItemIn {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub what: String,
        #[serde(default)]
        pub category: String,
        #[serde(default)]
        pub value: String,
        #[serde(default)]
        pub holder: Option<usize>,
        #[serde(default)]
        pub for_sale: bool,
        #[serde(default)]
        pub hidden: i32,
    }

    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct FeatureIn {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub what: String,
        #[serde(default)]
        pub kind: String,
        #[serde(default)]
        pub hidden: i32,
        #[serde(default)]
        pub danger: i32,
    }

    /// The place the story opens in, from the Cartographer.
    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct StartIn {
        #[serde(default)]
        pub area: AreaIn,
        #[serde(default)]
        pub place: PlaceIn,
        #[serde(default)]
        pub exits: Vec<ExitIn>,
        #[serde(default)]
        pub people: Vec<CastIn>,
        #[serde(default)]
        pub items: Vec<ItemIn>,
        #[serde(default)]
        pub features: Vec<FeatureIn>,
    }

    impl StartIn {
        /// The player already has a sheet. A duplicate here is neither a new
        /// person nor a reason to redraw the whole location. Holder numbers
        /// are one-based indices in the original people array.
        pub(crate) fn exclude_player(&mut self, player: &str) {
            let key = simplify(player);
            if key.is_empty() {
                return;
            }
            let mut holders = Vec::with_capacity(self.people.len());
            let mut next = 0;
            self.people.retain(|p| {
                if simplify(&p.name) == key {
                    holders.push(None);
                    return false;
                }
                next += 1;
                holders.push(Some(next));
                true
            });
            if self.people.len() == holders.len() {
                return;
            }
            self.items.retain_mut(|item| {
                let Some(index) = item.holder.and_then(|h| h.checked_sub(1)) else { return true };
                match holders.get(index) {
                    Some(None) => false, // the player's own gear comes from their sheet
                    Some(&Some(id)) => {
                        item.holder = Some(id);
                        true
                    }
                    None => true,
                }
            });
        }
    }

    impl StartIn {
        /// The opening as its first request answers it, for the second to carry on from when the
        /// answer itself no longer matches (a name put right, the player's own entry dropped).
        pub(crate) fn outline(&self) -> String {
            let (a, p) = (&self.area, &self.place);
            json!({
            "area": { "name": a.name, "kind": a.kind, "wealth": a.wealth, "size": a.size, "danger": a.danger },
            "place": { "name": p.name, "kind": p.kind, "light": p.light, "summary": p.summary },
            "exits": self.exits.iter().map(|e| json!({ "name": e.name, "kind": e.kind, "way": e.way, "hidden": e.hidden })).collect::<Vec<_>>(),
            "people": self.people,
            "items": self.items.iter().map(|i| json!({ "name": i.name, "category": i.category, "value": i.value, "holder": i.holder, "for_sale": i.for_sale, "hidden": i.hidden })).collect::<Vec<_>>(),
            "features": self.features.iter().map(|f| json!({ "name": f.name, "kind": f.kind, "hidden": f.hidden, "danger": f.danger })).collect::<Vec<_>>()
        })
        .to_string()
        }

        /// The ways on, by name, for `details_schema`.
        pub(crate) fn exit_names(&self) -> Vec<String> {
            self.exits.iter().map(|e| clean(&e.name, 60)).filter(|n| !n.is_empty()).collect()
        }

        /// Puts the second request's answer where it belongs.
        pub(crate) fn fill(&mut self, d: &DetailsIn) {
            self.area.summary = d.area.clone();
            for e in &mut self.exits {
                e.summary = d.exit(&e.name).unwrap_or_default().to_string();
            }
        }
    }

    /// What an opening leaves out until its first reply is written, because nothing in that reply
    /// reads it: what the wider place is like, and each place a way on leads to. Only the places
    /// built next are made from it (place_brief).
    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct DetailsIn {
        #[serde(default)]
        pub area: String,
        /// By the exit's name.
        #[serde(default)]
        pub exits: std::collections::HashMap<String, String>,
    }

    impl DetailsIn {
        fn exit(&self, name: &str) -> Option<&str> {
            let key = simplify(name);
            self.exits.get(name).or_else(|| self.exits.iter().find(|(n, _)| simplify(n) == key).map(|(_, s)| s)).map(String::as_str)
        }
    }

    /// The places around an opening that still have no words of their own (World::blanks).
    #[derive(Clone, Debug, Default, PartialEq, Deserialize, serde::Serialize)]
    pub struct Blanks {
        pub area: Option<i64>,
        pub exits: Vec<(i64, String)>,
    }

    /// A place filled in ahead of the player, from the Cartographer.
    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct BuildIn {
        #[serde(default)]
        pub place: PlaceIn,
        #[serde(default)]
        pub exits: Vec<ExitIn>,
        #[serde(default)]
        pub people: Vec<CastIn>,
        #[serde(default)]
        pub items: Vec<ItemIn>,
        #[serde(default)]
        pub features: Vec<FeatureIn>,
    }

    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct LegIn {
        #[serde(default)]
        pub through: Option<String>,
        #[serde(default)]
        pub kind: String,
        #[serde(default)]
        pub terrain: String,
        #[serde(default)]
        pub km: f64,
        #[serde(default)]
        pub danger: i32,
        #[serde(default)]
        pub summary: String,
    }

    /// A far destination and the road to it, from the Cartographer.
    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct JourneyIn {
        #[serde(default = "yes")]
        pub exists: bool,
        /// A spot a short walk away inside the place the player is in: no road to lay.
        #[serde(default)]
        pub nearby: bool,
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub kind: String,
        #[serde(default)]
        pub wealth: String,
        #[serde(default)]
        pub size: String,
        #[serde(default)]
        pub danger: i32,
        #[serde(default)]
        pub summary: String,
        #[serde(default)]
        pub legs: Vec<LegIn>,
    }

    fn yes() -> bool {
        true
    }

    /// Who or what a journey runs into, from the Cartographer.
    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct EncounterIn {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub kind: String,
        #[serde(default)]
        pub count: i32,
        #[serde(default)]
        pub what: String,
        #[serde(default)]
        pub doing: String,
        #[serde(default)]
        pub attitude: String,
        #[serde(default)]
        pub approach: String,
    }

    /// What a new place may hold, rolled by Rust before the Cartographer fills it.
    #[derive(Clone, Debug)]
    pub struct Budget {
        pub people_max: usize,
        /// Exactly this many of them want to hurt the player, at this tier.
        pub hostiles: usize,
        pub hostile_tier: i32,
        pub items_max: usize,
        pub features_max: usize,
        pub exits_min: usize,
        pub exits_max: usize,
        /// How many things in the place may be hidden.
        pub hidden: usize,
        /// The most any one thing here is worth, goods for sale aside (one of VALUES).
        pub finest: &'static str,
    }

    /// How fine the finest thing in a place is. Mostly what its people could own; now and then luck,
    /// or the danger that kept others away, left something better.
    fn roll_finest(referee: &mut Referee, wealth: usize, danger: i32) -> &'static str {
        let luck = referee.rarity().threat_bonus();
        let kept = if danger >= 7 {
            2
        } else if danger >= 4 {
            1
        } else {
            0
        };
        match luck
            + kept
            + if wealth >= 5 {
                2
            } else if wealth >= 3 {
                1
            } else {
                0
            } {
            0 => "ordinary",
            1 | 2 => "costly",
            3 | 4 => "precious",
            _ => "priceless",
        }
    }

    /// Holds a place's things to its finest. What's for sale is a trader's business, and what the
    /// story already told of (`told`: the request, with the card and the Codex) is as fine as it says.
    pub fn temper(items: &mut [ItemIn], finest: &str, told: &str) {
        let rank = |v: &str| VALUES.iter().position(|x| *x == v).unwrap_or(1);
        let told = format!(" {} ", simplify(told));
        for it in items.iter_mut().filter(|i| !i.for_sale && rank(&i.value) > rank(finest)) {
            let name = simplify(&it.name);
            if name.is_empty() || !told.contains(&format!(" {name} ")) {
                it.value = finest.into();
            }
        }
    }

    /// Rolls what a place may hold from what kind of place it is and how dangerous.
    pub fn roll_budget(referee: &mut Referee, kind: &str, danger: i32, wealth: usize) -> Budget {
        let d = danger.clamp(0, 10);
        let busy = matches!(kind, "street" | "square" | "market" | "dock" | "settlement" | "hall");
        let wild = wild_kind(kind);
        let people_max = if busy {
            4
        } else if wild {
            1
        } else {
            3
        };
        let p_hostile = d as f64 * 0.07 + if matches!(kind, "dungeon" | "cave") { 0.2 } else { 0.0 };
        let hostiles = if referee.happens(p_hostile) { 1 + referee.range(0, (d / 3) as i64) as usize } else { 0 };
        let rarity = referee.rarity();
        let hostile_tier = (d / 2 + 1 + rarity.threat_bonus() + referee.range(-1, 1) as i32).clamp(1, 10);
        Budget {
            people_max,
            hostiles: hostiles.min(4),
            hostile_tier,
            items_max: if wild { 2 } else { 5 },
            features_max: 4,
            exits_min: if wild { 1 } else { 0 },
            exits_max: if busy || wild { 4 } else { 3 },
            hidden: if d >= 3 || wild { 2 } else { 1 },
            finest: roll_finest(referee, wealth, d),
        }
    }

    /* Schemas: the grammar holds every answer to these shapes */

    fn text(n: u32) -> Value {
        json!({ "type": "string", "maxLength": n })
    }

    fn name() -> Value {
        json!({ "type": "string", "minLength": 1, "maxLength": 60 })
    }

    fn int(lo: i64, hi: i64) -> Value {
        json!({ "type": "integer", "minimum": lo, "maximum": hi })
    }

    fn obj(props: Value) -> Value {
        let required: Vec<String> = props.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
        json!({ "type": "object", "properties": props, "required": required })
    }

    fn arr(items: Value, min: usize, max: usize) -> Value {
        json!({ "type": "array", "items": items, "minItems": min, "maxItems": max })
    }

    pub fn sheet_schema() -> Value {
        obj(json!({
            "tier": int(1, 10),
            "strong": arr(json!({ "enum": SKILLS }), 0, 4),
            "weak": arr(json!({ "enum": SKILLS }), 0, 3),
            "gear": arr(obj(json!({ "name": name(), "kind": { "enum": GEAR_KINDS }, "quality": { "enum": QUALITY }, "equipped": { "type": "boolean" } })), 0, 10),
            "abilities": arr(
                obj(json!({
                    "name": name(),
                    "what": text(240),
                    "kind": { "enum": ABILITY_KINDS },
                    "fuel": arr(json!({ "enum": &crate::npc::growth::MOODS[1..] }), 0, 3),
                    "power": { "enum": ABILITY_POWER }
                })),
                0,
                4
            ),
            "money": text(40),
            "wealth": { "enum": WEALTH }
        }))
    }

    fn exit_schema() -> Value {
        obj(json!({ "name": name(), "kind": { "enum": PLACE_KINDS }, "way": { "enum": WAYS }, "summary": text(200), "hidden": int(0, 10) }))
    }

    /// A way on in the opening: what's there comes with the opening's details.
    fn start_exit_schema() -> Value {
        obj(json!({ "name": name(), "kind": { "enum": PLACE_KINDS }, "way": { "enum": WAYS }, "hidden": int(0, 10) }))
    }

    fn cast_schema(max_tier: i64) -> Value {
        obj(json!({
            "name": name(),
            "what": text(200),
            "doing": text(120),
            "tier": int(1, max_tier),
            "attitude": text(24),
            "hostile": { "type": "boolean" },
            "hidden": { "type": "boolean" },
            "trade": arr(json!({ "enum": CATEGORIES }), 0, 4),
            "personality": text(200),
            "goals": arr(text(100), 0, 2),
            "abilities": arr(obj(json!({ "name": text(40), "kind": { "enum": ABILITY_KINDS }, "power": { "enum": ABILITY_POWER } })), 0, 2)
        }))
    }

    /// An item is its name and what the engine needs to know of it. It was once asked for a sentence
    /// about itself too, and so was every feature: nothing ever read them, and they were half of what
    /// a place's furnishings took to write.
    fn item_schema(people: usize) -> Value {
        // Counted from 1: the model counts people the way people do (it was off by one from 0).
        let holder = if people == 0 { json!({ "type": "null" }) } else { json!({ "anyOf": [{ "type": "null" }, int(1, people as i64)] }) };
        obj(json!({
            "name": name(),
            "category": { "enum": CATEGORIES },
            "value": { "enum": VALUES },
            "holder": holder,
            "for_sale": { "type": "boolean" },
            "hidden": int(0, 10)
        }))
    }

    fn feature_schema() -> Value {
        obj(json!({ "name": name(), "kind": { "enum": FEATURE_KINDS }, "hidden": int(0, 10), "danger": int(0, 10) }))
    }

    /// The opening's first request: everything its first reply can show or act on. What's left is
    /// `details_schema`.
    pub fn start_schema() -> Value {
        obj(json!({
            "area": obj(json!({ "name": name(), "kind": { "enum": AREA_KINDS }, "wealth": { "enum": WEALTH }, "size": { "enum": SIZES }, "danger": int(0, 10) })),
            "place": obj(json!({ "name": name(), "kind": { "enum": PLACE_KINDS }, "light": { "enum": ["bright", "dim", "dark"] }, "summary": text(400) })),
            "exits": arr(start_exit_schema(), 1, 5),
            "people": arr(cast_schema(10), 0, 8),
            "items": arr(item_schema(8), 0, 10),
            "features": arr(feature_schema(), 0, 6)
        }))
    }

    /// The opening's second request, with a line for each of these exits under its own name.
    pub fn details_schema(exits: &[String]) -> Value {
        let mut props = serde_json::Map::new();
        props.insert("area".into(), text(400));
        let ways: serde_json::Map<String, Value> = exits.iter().map(|n| (n.clone(), text(200))).collect();
        // An object with nothing in it would let the model write anything there.
        if !ways.is_empty() {
            props.insert("exits".into(), obj(Value::Object(ways)));
        }
        obj(Value::Object(props))
    }

    /// Token room for `details_schema`'s answer at its longest.
    pub fn details_tokens(exits: usize) -> u32 {
        140 + 80 * exits as u32
    }

    /* A place is built in three calls (Ai::build_place), so idle work interrupted for the player's
    turn loses one stage at most: the place and its ways on, then its people, then what's in it.
    Each later stage reads the earlier answers as its own conversation. */

    pub fn build_place_schema(b: &Budget) -> Value {
        obj(json!({
            "place": obj(json!({ "light": { "enum": ["bright", "dim", "dark"] }, "summary": text(400) })),
            "exits": arr(exit_schema(), b.exits_min, b.exits_max)
        }))
    }

    pub fn build_people_schema(b: &Budget) -> Value {
        let people = b.people_max + b.hostiles;
        obj(json!({ "people": arr(cast_schema(10), b.hostiles, people.max(b.hostiles)) }))
    }

    /// `people` is how many the people stage really made, so a "holder" can't point past them.
    pub fn build_things_schema(b: &Budget, people: usize) -> Value {
        obj(json!({ "items": arr(item_schema(people), 0, b.items_max), "features": arr(feature_schema(), 0, b.features_max) }))
    }

    impl Budget {
        /// The same roll, trimmed for a place the player is walking into right now and waiting on:
        /// fewer bystanders and furnishings to write, so the story carries on sooner. The danger is
        /// never trimmed (hostiles stay as rolled), nor the ways on a place must have.
        pub fn hurried(mut self) -> Budget {
            self.people_max = self.people_max.min(2);
            self.items_max = self.items_max.min(3);
            self.features_max = self.features_max.min(2);
            self.exits_max = self.exits_max.min(3).max(self.exits_min);
            self
        }

        /// Token room for each stage's answer: enough for every part at its longest.
        pub fn place_tokens(&self) -> u32 {
            180 + 90 * self.exits_max as u32
        }
        pub fn people_tokens(&self) -> u32 {
            80 + 260 * (self.people_max + self.hostiles) as u32
        }
        pub fn things_tokens(&self) -> u32 {
            60 + 60 * self.items_max as u32 + 50 * self.features_max as u32
        }
    }

    /// The kinds of spot a short walk inside a town can reach.
    pub const SPOT_KINDS: [&str; 8] = ["building", "street", "square", "yard", "market", "dock", "landmark", "other"];

    /// A "far" answer whose whole road is a short walk, asked from inside a town, is a spot in that
    /// town ("the eel house behind the quay" once came back as its own settlement half an hour
    /// away). Anything with a real road stays a journey.
    pub fn short_trip_in_town(mut j: JourneyIn, in_town: bool) -> JourneyIn {
        let km: f64 = j.legs.iter().map(|l| l.km).sum();
        if in_town && j.exists && !j.nearby && !j.legs.is_empty() && km < 3.0 {
            j.nearby = true;
            j.kind = if j.kind == "landmark" { "landmark".into() } else { "building".into() };
            j.legs.clear();
        }
        j
    }

    /// The kind of spot in a town a name says it is ("the Half Tide inn", "Cordage Street", "the
    /// fish market", "Salt Lantern Baths"), or None when the name doesn't say.
    pub fn spot_kind_of(name: &str) -> Option<&'static str> {
        let words: Vec<String> = name.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
        let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
        if has(&[
            "inn",
            "tavern",
            "alehouse",
            "taproom",
            "pub",
            "house",
            "hall",
            "shop",
            "chandlery",
            "chandler",
            "cookshop",
            "bakery",
            "smithy",
            "forge",
            "temple",
            "shrine",
            "chapel",
            "church",
            "registry",
            "office",
            "bank",
            "guildhall",
            "warehouse",
            "baths",
            "bathhouse",
            "brothel",
            "stable",
            "stables",
            "apothecary",
            "workshop",
            "store",
            "emporium",
            "lodge",
            "hostel",
            "counting",
            "customs",
            "tannery",
            "brewery",
            "mill",
            "jail",
            "gaol",
            "barracks",
        ]) {
            Some("building")
        } else if has(&["street", "row", "lane", "alley", "steps", "stair", "stairs"]) {
            Some("street")
        } else if has(&["square", "plaza", "green"]) {
            Some("square")
        } else if has(&["market", "bazaar", "fair", "stalls"]) {
            Some("market")
        } else if has(&["quay", "dock", "docks", "wharf", "pier", "jetty", "landing", "waterfront"]) {
            Some("dock")
        } else if has(&["yard", "courtyard"]) {
            Some("yard")
        } else {
            None
        }
    }

    /// In a town, somewhere named as a spot in a town is in this one, a short walk away, whatever
    /// the Cartographer says, unless the words name another town ("the inn at Fenford"). Playtest 4's
    /// first turn, "push into the Half Tide" (the card's inn on the quay), became a settlement two
    /// hours away past the cliffs, and every later visit to the inn went there.
    pub fn in_town_spot(mut j: JourneyIn, in_town: bool, asked: &str) -> JourneyIn {
        // A known but unrelated place selected by the cartographer must not
        // replace the room the player named or supply its description.
        let name = simplify(asked);
        if in_town
            && j.exists
            && (matches!(name.as_str(), "elevator" | "lift")
                || [" room", " lab", " laboratory", " chamber", " office"].iter().any(|suffix| name.ends_with(suffix)))
        {
            if !crate::world::scene_change::may_mean(asked, &j.name) {
                j.name = clean(asked, 60);
                j.summary.clear();
                j.kind = spot_kind_of(asked).unwrap_or("other").into();
            } else if !j.nearby {
                j.kind = spot_kind_of(asked).unwrap_or("other").into();
            }
            j.nearby = true;
            j.legs.clear();
            return j;
        }
        if !in_town || j.nearby || !j.exists {
            return j;
        }
        let Some(kind) = spot_kind_of(asked).or_else(|| spot_kind_of(&j.name)) else { return j };
        j.nearby = true;
        j.kind = kind.into();
        j.legs.clear();
        j
    }

    /// Two shapes: a spot a short walk away inside the place the player is in ("nearby" true, no
    /// road to lay), or a far destination with the legs of the road there.
    pub fn journey_schema() -> Value {
        let far = obj(json!({
            "exists": { "type": "boolean" },
            "nearby": { "const": false },
            "name": name(),
            "kind": { "enum": AREA_KINDS },
            "wealth": { "enum": WEALTH },
            "size": { "enum": SIZES },
            "danger": int(0, 10),
            "summary": text(400),
            "legs": arr(obj(json!({
                "through": { "anyOf": [{ "type": "null" }, name()] },
                "kind": { "enum": AREA_KINDS },
                "terrain": { "enum": TERRAIN },
                "km": { "type": "number", "minimum": 0.5, "maximum": 3000 },
                "danger": int(0, 10),
                "summary": text(200)
            })), 1, 4)
        }));
        let near = obj(json!({
            "exists": { "type": "boolean" },
            "nearby": { "const": true },
            "name": name(),
            "kind": { "enum": SPOT_KINDS },
            "summary": text(300)
        }));
        json!({ "anyOf": [near, far] })
    }

    pub fn encounter_schema(e: &Encounter) -> Value {
        let kinds: &[&str] = match e.nature {
            Nature::Hazard => &["hazard"],
            Nature::Discovery => &["discovery"],
            _ => &["person", "creature", "group"],
        };
        let attitudes: &[&str] = match e.nature {
            Nature::Hostile => &["hostile"],
            Nature::Friendly => &["friendly", "desperate"],
            Nature::Neutral => &["wary", "neutral", "desperate"],
            _ => &["neutral"],
        };
        obj(json!({
            "name": name(),
            "kind": { "enum": kinds },
            "count": int(1, 20),
            "what": text(240),
            "doing": text(160),
            "attitude": { "enum": attitudes },
            "approach": text(200)
        }))
    }

    /// What a journey came to.
    #[derive(Clone, Debug, Default)]
    pub struct JourneyOut {
        pub lines: Vec<String>,
        pub arrived: bool,
        /// Where the player is now.
        pub at: Option<i64>,
        pub encounter: Option<Encounter>,
    }

    impl World {
        /* Character sheets */

        /// Whether this character already has a sheet.
        pub fn crafted(&self, entity: i64) -> Result<bool> {
            Ok(self.meta(&format!("crafted:{entity}"))?.is_some())
        }

        /// Writes a character sheet: tier, skills, gear, abilities, and starting money from their
        /// wealth. Story setup: call with no turn set.
        pub fn apply_sheet(&self, referee: &mut Referee, entity: i64, s: &SheetIn) -> Result<()> {
            if self.crafted(entity)? {
                return Ok(());
            }
            let tx = self.tx()?;
            let tier = s.tier.clamp(1, 10);
            let level = |skill: &str| -> i32 {
                if s.strong.iter().any(|x| x == skill) {
                    1
                } else if s.weak.iter().any(|x| x == skill) {
                    -1
                } else {
                    0
                }
            };
            // Strong is skilled, weak is untrained; the rest start where everyone does (npc.rs).
            for skill in SKILLS {
                match level(skill) {
                    1 => self.set_skill_rank(entity, skill, 3)?,
                    -1 => self.set_skill_rank(entity, skill, 0)?,
                    _ => {}
                }
            }
            let base = tier * 3;
            let sense = |skill: &str| -> Result<i32> { Ok(base + crate::npc::growth::rank_bonus(self.skill_rank(entity, skill)?).round() as i32) };
            self.db
                .execute(
                    "UPDATE entities SET tier = ?2, perception = ?3, stealth = ?4, wits = ?5 WHERE id = ?1",
                    params![entity, tier, sense("perception")?, sense("stealth")?, sense("insight")?],
                )
                .map_err(err)?;
            let mut weapon_drawn = false;
            for g in s.gear.iter().take(10) {
                let n = clean(&g.name, 60);
                if n.is_empty() || names_premises(&n) {
                    continue;
                }
                let kind = pick(&GEAR_KINDS, &g.kind, "other");
                let quality = pick(&QUALITY, &g.quality, "ordinary");
                let category = match kind {
                    "weapon" => "weapons",
                    "armor" | "shield" => "armor",
                    "tool" => "tools",
                    "clothing" => "clothing",
                    _ => "other",
                };
                let step = match quality {
                    "crude" => -1,
                    "fine" => 1,
                    "masterwork" => 2,
                    _ => 0,
                };
                let gear_tier = match kind {
                    "weapon" | "armor" => (2 + step).max(1),
                    "shield" => (1 + step).max(1),
                    _ => 0,
                };
                // One weapon in hand at a time; armor is simply worn.
                let equipped = match kind {
                    "weapon" if g.equipped && !weapon_drawn => {
                        weapon_drawn = true;
                        true
                    }
                    "weapon" => false,
                    _ => g.equipped,
                };
                // A working tool carried as a weapon (a boathook, a cudgel, a cleaver) is worth what
                // the tool is: playtest 3's deckhand started with a boathook priced as a sword and
                // sold it on day one for more than a week's wages.
                let value = base_value(if kind == "weapon" && improvised(&n) { "tools" } else { category }, "ordinary");
                self.db
                    .execute(
                        "INSERT INTO items (name, owner_id, quality, equipped, category, value, tier) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![n, entity, quality_number(quality), equipped, category, value, gear_tier],
                    )
                    .map_err(err)?;
            }
            for a in s.abilities.iter().take(4) {
                let n = clean(&a.name, 60);
                if !n.is_empty() {
                    let fuel: Vec<&str> = a.fuel.iter().map(|f| f.trim()).filter(|f| crate::npc::growth::MOODS.contains(f)).take(3).collect();
                    self.db
                        .execute(
                            "INSERT INTO abilities (entity_id, name, detail, kind, fuel, power) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![
                                entity,
                                n,
                                clean(&a.what, 240),
                                pick(&ABILITY_KINDS, &a.kind, "other"),
                                fuel.join(","),
                                pick(&ABILITY_POWER, &a.power, "moderate")
                            ],
                        )
                        .map_err(err)?;
                }
            }
            let (lo, hi) = match wealth_index(&s.wealth) {
                0 => (5, 30),
                1 => (40, 150),
                2 => (300, 900),
                3 => (1500, 4000),
                4 => (8000, 20000),
                5 => (40000, 100000),
                _ => (150000, 400000),
            };
            // As much as they're said to have, when it's said; otherwise what their wealth suggests.
            let currency: Vec<(String, i64)> = self.coins()?;
            let coins = crate::world::holdings::parse_money(&s.money, &currency).unwrap_or_else(|| referee.range(lo, hi));
            let purse = self.purse(entity)?;
            self.transfer(WORLD_ACCOUNT, purse, coins, "starting money")?;
            self.set_meta(&format!("crafted:{entity}"), "1")?;
            tx.commit().map_err(err)
        }

        /* Places */

        pub fn find_location(&self, name: &str) -> Result<Option<i64>> {
            let want = simplify(name);
            if want.is_empty() {
                return Ok(None);
            }
            let mut stmt = self.db.prepare("SELECT id, name FROM locations WHERE kind != 'waypoint' ORDER BY id").map_err(err)?;
            let rows: Vec<(i64, String)> =
                stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
            if let Some((id, _)) = rows.iter().find(|(_, n)| simplify(n) == want) {
                return Ok(Some(*id));
            }
            // The same place in other words: "the old Saltery" is The Saltery, "Sarn River" is The
            // River Sarn, "Mother Ock's Cookshop" is Mother Ock's. Only when exactly one place fits
            // (or one of several is named as the same kind of place), and never on the generic words
            // alone ("the market" isn't the Fish Market).
            let (mine, kinds) = place_words(name);
            if mine.is_empty() {
                return Ok(None);
            }
            // What kind of place it is may be left out, but can't differ: the North Gate is not the
            // North Stair.
            let fits: Vec<(i64, bool)> = rows
                .iter()
                .filter_map(|(id, n)| {
                    let (theirs, their_kinds) = place_words(n);
                    (theirs == mine && (kinds.is_subset(&their_kinds) || their_kinds.is_subset(&kinds))).then_some((*id, their_kinds == kinds))
                })
                .collect();
            if fits.len() == 1 {
                return Ok(Some(fits[0].0));
            }
            // Several could be meant ("the old Saltery" fits The Saltery and The Saltery Yard): the
            // one named as the same kind of place, if just one is.
            let same: Vec<i64> = fits.iter().filter(|f| f.1).map(|f| f.0).collect();
            Ok(if same.len() == 1 { Some(same[0]) } else { None })
        }

        fn set_place(&self, id: i64, summary: &str, light: &str) -> Result<()> {
            self.db
                .execute("UPDATE locations SET summary = ?2, light = ?3 WHERE id = ?1", params![id, clean(summary, 400), light])
                .map(|_| ())
                .map_err(err)
        }

        pub fn is_built(&self, id: i64) -> Result<bool> {
            self.db.query_row("SELECT built FROM locations WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
        }

        pub fn danger_of(&self, id: i64) -> Result<i32> {
            self.db.query_row("SELECT danger FROM locations WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
        }

        /// The nearest place above (or at) this one that's an area: a settlement, the wilds, a dungeon.
        pub fn area_of(&self, id: i64) -> Result<i64> {
            let mut cur = id;
            for _ in 0..12 {
                let (kind, parent): (String, Option<i64>) = self
                    .db
                    .query_row("SELECT kind, parent_id FROM locations WHERE id = ?1", params![cur], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(err)?;
                if AREA_KINDS.contains(&kind.as_str()) || kind == "waypoint" {
                    return Ok(cur);
                }
                match parent {
                    Some(p) => cur = p,
                    None => return Ok(cur),
                }
            }
            Ok(cur)
        }

        /// Every person's name the world has, living or dead, the player included.
        pub fn people_names(&self) -> Result<Vec<String>> {
            let mut stmt = self.db.prepare("SELECT name FROM entities").map_err(err)?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// Where someone arriving at an area actually stands: the spot inside it that the way in
        /// reaches (a road straight from the area to one of its own places), built ones first. None
        /// when this isn't an area, when the area itself is where its people are (built as a place),
        /// or when nothing inside it is joined to it.
        pub fn entry_spot(&self, id: i64) -> Result<Option<i64>> {
            let kind = self.location_kind(id)?;
            if !AREA_KINDS.contains(&kind.as_str()) {
                return Ok(None);
            }
            let people: i64 = self
                .db
                .query_row("SELECT COUNT(*) FROM entities WHERE location_id = ?1 AND alive = 1 AND kind != 'player'", params![id], |r| r.get(0))
                .map_err(err)?;
            if people > 0 {
                return Ok(None);
            }
            self.db
                .query_row(
                    "SELECT l.id FROM locations l JOIN routes r ON (r.a = ?1 AND r.b = l.id) OR (r.b = ?1 AND r.a = l.id)
                 WHERE l.parent_id = ?1 AND r.blocked = 0 ORDER BY l.built DESC, l.id LIMIT 1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)
        }

        /// Places a route joins to this one: (location, name).
        fn neighbors(&self, id: i64) -> Result<Vec<(i64, String)>> {
            let mut stmt = self
            .db
            .prepare("SELECT l.id, l.name FROM routes r JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END WHERE r.a = ?1 OR r.b = ?1")
            .map_err(err)?;
            let rows = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// A known place by this name that the words can mean from `here`. A room's name ("the
        /// Cellar") only means one right by: joined to here, or to a place joined to here (the inn's
        /// kitchen and its common room share one cellar; the smithy down the street has its own).
        /// Any other name means the place with that name wherever it is (find_location), for the
        /// caller to judge whether it's near enough.
        pub fn place_meant_from(&self, here: i64, name: &str) -> Result<Option<i64>> {
            if !room_like(name) {
                return self.find_location(name);
            }
            let want = simplify(name);
            let first = self.neighbors(here)?;
            if let Some((id, _)) = first.iter().find(|(id, n)| *id != here && simplify(n) == want) {
                return Ok(Some(*id));
            }
            for (next, _) in &first {
                if let Some((id, _)) = self.neighbors(*next)?.iter().find(|(id, n)| *id != here && simplify(n) == want) {
                    return Ok(Some(*id));
                }
            }
            Ok(None)
        }

        /// Places the player knows a way to from here that haven't been filled in yet.
        pub fn unbuilt_exits(&self, id: i64) -> Result<Vec<i64>> {
            let mut stmt = self
                .db
                .prepare(
                    "SELECT DISTINCT l.id FROM routes r
                 JOIN knowledge k ON k.subject = 'route' AND k.subject_id = r.id AND k.state IN ('noticed', 'known')
                 JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END
                 WHERE (r.a = ?1 OR (r.b = ?1 AND r.one_way = 0)) AND l.built = 0",
                )
                .map_err(err)?;
            let rows = stmt.query_map(params![id], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// A place that's only a name so far, with the way to it.
        fn add_stub(&self, from: i64, parent: Option<i64>, e: &ExitIn, danger: i32) -> Result<Option<i64>> {
            let n = clean(&e.name, 60);
            if n.is_empty() {
                return Ok(None);
            }
            let kind = pick(&PLACE_KINDS, &e.kind, "other");
            let danger = (danger + if wild_kind(kind) { 2 } else { 0 }).clamp(0, 10);
            // Another town down the road sits beside this one, not inside it.
            let parent = match (kind, self.town_of(from)?) {
                ("settlement", Some(town)) => {
                    self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![town], |r| r.get::<_, Option<i64>>(0)).map_err(err)?
                }
                _ => parent,
            };
            let id = self.add_location(parent, kind, &n, danger, "generated")?;
            self.db.execute("UPDATE locations SET built = 0, summary = ?2 WHERE id = ?1", params![id, clean(&e.summary, 200)]).map_err(err)?;
            let (terrain, km) = way_terrain(pick(&WAYS, &e.way, "path"));
            let r = self.add_route(from, id, terrain, km, 0)?;
            let hidden = e.hidden.clamp(0, 10);
            if hidden > 0 {
                self.db.execute("UPDATE routes SET concealment = ?2 WHERE id = ?1", params![r, hidden]).map_err(err)?;
            }
            Ok(Some(id))
        }

        /// A vendor's till, with money in it to match where they work.
        fn open_shop(&self, entity: i64, trades: &[String], location: i64, referee: &mut Referee) -> Result<()> {
            let trades: Vec<&str> = trades.iter().map(|t| pick(&CATEGORIES, t, "")).filter(|t| !t.is_empty()).collect();
            if trades.is_empty() {
                return Ok(());
            }
            self.db
                .execute(
                    "INSERT OR REPLACE INTO vendors (entity_id, trades) VALUES (?1, ?2)",
                    params![entity, serde_json::to_string(&trades).unwrap_or_default()],
                )
                .map_err(err)?;
            let wealth = self.settlement_of(location)?.map(|s| s.wealth).unwrap_or(1);
            let till = [300, 800, 3000, 8000, 25000, 80000, 300000][wealth.min(6)];
            let purse = self.purse(entity)?;
            self.transfer(WORLD_ACCOUNT, purse, (till as f64 * referee.variance(0.4)).round().max(10.0) as i64, "till")?;
            Ok(())
        }

        /// The people, items and features the Cartographer put in a place. Hostiles beyond the
        /// budget come out friendly, and every hostile is as strong as the referee rolled.
        fn furnish(
            &self,
            referee: &mut Referee,
            loc: i64,
            people: &[CastIn],
            items: &[ItemIn],
            features: &[FeatureIn],
            budget: Option<&Budget>,
            seen: bool,
        ) -> Result<()> {
            let mut ids: Vec<Option<i64>> = Vec::new();
            let mut hostiles = 0;
            let cap = budget.map(|b| b.people_max + b.hostiles).unwrap_or(8);
            for p in people.iter().take(cap) {
                // A name, never "A traveling peddler" (playtest 3).
                let n = crate::world::delta::label(&clean(&p.name, 60));
                if n.is_empty() {
                    ids.push(None);
                    continue;
                }
                // Someone the world already has by their full name is that person, not a twin.
                if crate::world::delta::personal_name(&n) && n.split_whitespace().count() >= 2 && self.person_named(&n)?.is_some() {
                    ids.push(None);
                    continue;
                }
                let mut hostile = p.hostile;
                let mut tier = p.tier.clamp(1, 10);
                if let Some(b) = budget {
                    if hostile && hostiles >= b.hostiles {
                        hostile = false;
                    }
                    if hostile {
                        tier = b.hostile_tier;
                    } else {
                        tier = tier.min(6);
                    }
                }
                if hostile {
                    hostiles += 1;
                }
                let id = self.add_entity("npc", &n, Some(loc), tier)?;
                let stealth = if p.hidden { tier * 3 + 4 } else { 0 };
                self.db
                    .execute(
                        "UPDATE entities SET hostile = ?2, perception = ?3, wits = ?3, stealth = ?4, detail = ?5 WHERE id = ?1",
                        params![id, hostile, tier * 3, stealth, clean(&p.what, 200)],
                    )
                    .map_err(err)?;
                let attitude = clean(&p.attitude, 24);
                let attitude = if hostile {
                    "hostile".to_string()
                } else if attitude.is_empty() {
                    "neutral".to_string()
                } else {
                    attitude
                };
                self.db
                    .execute(
                        "INSERT OR REPLACE INTO npc_minds (entity_id, attitude, activity, honesty, greed) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![id, attitude, clean(&p.doing, 120), referee.range(25, 90), referee.range(20, 80)],
                    )
                    .map_err(err)?;
                // Someone who could matter gets a mind: the Performer gives them an inner life.
                self.seed_mind(id, &p.personality, &p.goals, &attitude)?;
                // An ability named after the person isn't a name for an ability.
                for a in p.abilities.iter().take(2).filter(|a| !a.name.trim().is_empty() && simplify(&a.name) != simplify(&p.name)) {
                    let kind = if ABILITY_KINDS.contains(&a.kind.as_str()) { a.kind.as_str() } else { "other" };
                    let power = if ABILITY_POWER.contains(&a.power.as_str()) { a.power.as_str() } else { "moderate" };
                    // Power follows strength: a common thug can't wield a legend's gift.
                    let most = match tier {
                        ..=2 => 0,
                        3..=4 => 1,
                        5..=6 => 2,
                        _ => 3,
                    };
                    let power = ABILITY_POWER[ABILITY_POWER.iter().position(|p| *p == power).unwrap_or(1).min(most)];
                    self.db
                        .execute(
                            "INSERT INTO abilities (entity_id, name, kind, power) VALUES (?1, ?2, ?3, ?4)",
                            params![id, clean(&a.name, 40), kind, power],
                        )
                        .map_err(err)?;
                }
                if !hostile {
                    self.open_shop(id, &p.trade, loc, referee)?;
                }
                if seen && !p.hidden {
                    self.learn("entity", id, KNOWN)?;
                }
                ids.push(Some(id));
            }
            // In the opening scene (no budget), what the player character already carries is theirs,
            // not a copy in someone else's hands; and coins are never things, only the ledger holds
            // money.
            let theirs: Vec<String> = match self.player()?.filter(|_| budget.is_none()) {
                Some(p) => {
                    let mut stmt = self.db.prepare("SELECT name FROM items WHERE owner_id = ?1").map_err(err)?;
                    let rows = stmt.query_map(params![p], |r| r.get::<_, String>(0)).map_err(err)?;
                    rows.collect::<std::result::Result<Vec<String>, _>>().map_err(err)?.iter().map(|n| simplify(n)).collect()
                }
                None => Vec::new(),
            };
            for it in items.iter().take(budget.map(|b| b.items_max).unwrap_or(10)) {
                let n = clean(&it.name, 60);
                let s = simplify(&n);
                let copy = theirs.iter().any(|t| *t == s || (t.len() >= 4 && s.contains(t.as_str())) || (s.len() >= 4 && t.contains(s.as_str())));
                if n.is_empty() || crate::world::delta::is_money(&n) || copy {
                    continue;
                }
                let category = pick(&CATEGORIES, &it.category, "other");
                // Everyday goods top out at costly; only fine things can be precious or priceless.
                let worth = match pick(&VALUES, &it.value, "ordinary") {
                    "precious" | "priceless" if !matches!(category, "luxury" | "magic" | "weapons" | "armor" | "animals") => "costly",
                    w => w,
                };
                let value = base_value(category, worth);
                let holder = it.holder.and_then(|h| h.checked_sub(1)).and_then(|h| ids.get(h).copied().flatten());
                let vendor = match holder {
                    Some(h) => {
                        self.db.query_row("SELECT COUNT(*) FROM vendors WHERE entity_id = ?1", params![h], |r| r.get::<_, i64>(0)).map_err(err)? > 0
                    }
                    None => false,
                };
                let hidden = if holder.is_some() { 0 } else { it.hidden.clamp(0, 10) };
                self.db
                .execute(
                    "INSERT INTO items (name, owner_id, location_id, concealment, category, value, for_sale, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![n, holder, if holder.is_some() { None } else { Some(loc) }, hidden, category, value, it.for_sale && vendor, clean(&it.what, 200)],
                )
                .map_err(err)?;
                let id = self.db.last_insert_rowid();
                if seen && holder.is_none() && hidden == 0 {
                    self.learn("item", id, KNOWN)?;
                }
            }
            for f in features.iter().take(budget.map(|b| b.features_max).unwrap_or(6)) {
                let n = clean(&f.name, 60);
                if n.is_empty() {
                    continue;
                }
                let kind = pick(&FEATURE_KINDS, &f.kind, "object");
                let danger = if kind == "trap" || kind == "hazard" { f.danger.clamp(1, 10) } else { 0 };
                let id = self.add_feature(loc, kind, &n, &clean(&f.what, 200), f.hidden.clamp(0, 10), danger)?;
                if seen && f.hidden <= 0 {
                    self.learn("feature", id, KNOWN)?;
                }
            }
            Ok(())
        }

        /// The scene the story opens in: the wider area (a town, the wilds), the place the player
        /// stands, its ways out (names only for now), and who and what is there. What the opening
        /// shows is known; anything hidden waits for the player's eyes. Story setup: no turn set.
        pub fn apply_start(&self, referee: &mut Referee, player: i64, s: &StartIn) -> Result<i64> {
            let tx = self.tx()?;
            let area_name = clean(&s.area.name, 60);
            let area_kind = pick(&AREA_KINDS, &s.area.kind, "region");
            let danger = s.area.danger.clamp(0, 10);
            let area = match self.find_location(&area_name)? {
                Some(id) => id,
                None => {
                    // Somewhere new inside a town the world already has (a New Life opening in a
                    // yard on the beach of the last life's town) goes in that town, not beside it.
                    let said = format!("{} {}", s.area.summary, s.place.summary);
                    let parent = if area_kind == "settlement" || area_kind == "region" { None } else { self.town_named_in(&said)? };
                    let id =
                        self.add_location(parent, area_kind, if area_name.is_empty() { "The Region" } else { &area_name }, danger, "generated")?;
                    self.set_place(id, &s.area.summary, "")?;
                    if area_kind == "settlement" {
                        self.add_settlement(id, wealth_index(&s.area.wealth), size_index(&s.area.size))?;
                    }
                    id
                }
            };
            let place_name = clean(&s.place.name, 60);
            // A place the world already has (a New Life opening where the last life walked) is that
            // place, not a second one built beside it.
            let existing = if place_name.is_empty() { None } else { self.find_location(&place_name)? };
            let place = if place_name.is_empty() || simplify(&place_name) == simplify(&self.location_name(area)?) {
                area
            } else if let Some(id) = existing {
                id
            } else {
                self.add_location(Some(area), pick(&PLACE_KINDS, &s.place.kind, "other"), &place_name, danger, "generated")?
            };
            let was_built = self.is_built(place)? && (existing.is_some() || place == area);
            if !was_built {
                self.set_place(place, &s.place.summary, pick(&["bright", "dim", "dark"], &s.place.light, "dim"))?;
            }
            let mut names: Vec<String> = self.neighbors(place)?.iter().map(|(_, n)| simplify(n)).collect();
            names.push(simplify(&self.location_name(place)?));
            for e in s.exits.iter().take(5) {
                let key = simplify(&e.name);
                if key.is_empty() || names.contains(&key) {
                    continue;
                }
                names.push(key);
                // A way to somewhere the world already has joins up with it, if it's in this town;
                // a namesake in another town is somewhere else. A room's name only means a place
                // right by, and a name that comes back as this very place is it in other words or a
                // part of it of its own (see apply_build).
                let known = match self.place_meant_from(place, &e.name)? {
                    Some(there) if there != place && !self.same_town(place, there)? && self.town_of(place)?.is_some() => None,
                    other => other,
                };
                match known {
                    Some(there) if there != place => {
                        let (terrain, km) = way_terrain(pick(&WAYS, &e.way, "path"));
                        let r = self.add_route(place, there, terrain, km, 0)?;
                        self.learn("route", r, KNOWN)?;
                    }
                    Some(_) if !names_a_part(&e.name, &self.location_name(place)?) => {}
                    _ => {
                        self.add_stub(place, Some(area), e, danger)?;
                    }
                }
            }
            if was_built {
                // Already furnished: only people the opening adds who aren't there already.
                let here: Vec<String> = self.present_names(place)?.iter().map(|n| simplify(n)).collect();
                let newcomers: Vec<CastIn> = s
                    .people
                    .iter()
                    .filter(|p| !here.contains(&simplify(&p.name)) && self.person_named(&p.name).ok().flatten().is_none())
                    .cloned()
                    .collect();
                self.furnish(referee, place, &newcomers, &[], &[], None, true)?;
            } else {
                self.furnish(referee, place, &s.people, &s.items, &s.features, None, true)?;
            }
            self.db.execute("UPDATE locations SET built = 1 WHERE id = ?1", params![place]).map_err(err)?;
            self.move_entity(player, place)?;
            let eye: i64 =
                self.db.query_row("SELECT MAX(perception, tier * 3) FROM entities WHERE id = ?1", params![player], |r| r.get(0)).map_err(err)?;
            self.enter(referee, place, eye as f64, false)?;
            tx.commit().map_err(err)?;
            Ok(place)
        }

        /// What `apply_start` left without words: the area around this place and the places its ways
        /// on lead to, those the world only knows by name.
        pub fn blanks(&self, place: i64) -> Result<Blanks> {
            let area = self
                .db
                .query_row(
                    "SELECT a.id FROM locations p JOIN locations a ON a.id = p.parent_id WHERE p.id = ?1 AND a.summary = ''",
                    params![place],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)?;
            let mut stmt = self
                .db
                .prepare(
                    "SELECT DISTINCT l.id, l.name FROM routes r JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END
                 WHERE (r.a = ?1 OR r.b = ?1) AND l.built = 0 AND l.summary = '' ORDER BY l.id",
                )
                .map_err(err)?;
            let rows = stmt.query_map(params![place], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            Ok(Blanks { area, exits: rows.collect::<std::result::Result<_, _>>().map_err(err)? })
        }

        /// Fills those in, except any that got words of their own meanwhile. Call with the turn set.
        pub fn describe(&self, b: &Blanks, d: &DetailsIn) -> Result<()> {
            let tx = self.tx()?;
            let put = |id: i64, name: Option<&str>, said: &str| {
                self.db
                    .execute(
                        "UPDATE locations SET summary = ?2 WHERE id = ?1 AND summary = '' AND name = COALESCE(?3, name)",
                        params![id, said, name],
                    )
                    .map_err(err)
            };
            if let Some(id) = b.area {
                put(id, None, &clean(&d.area, 400))?;
            }
            for (id, name) in &b.exits {
                put(*id, Some(name), &clean(d.exit(name).unwrap_or_default(), 200))?;
            }
            tx.commit().map_err(err)
        }

        /// A place filled in ahead of the player. Returns false (and changes nothing) if it was
        /// already built, so two builds of the same place can't both land.
        pub fn apply_build(&self, referee: &mut Referee, loc: i64, b: &BuildIn, budget: &Budget) -> Result<bool> {
            if self.is_built(loc)? {
                return Ok(false);
            }
            let tx = self.tx()?;
            let summary: String = self.db.query_row("SELECT summary FROM locations WHERE id = ?1", params![loc], |r| r.get(0)).map_err(err)?;
            let parent: Option<i64> = self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![loc], |r| r.get(0)).map_err(err)?;
            let parent_name = match parent {
                Some(p) => Some(self.location_name(p)?),
                None => None,
            };
            let written = own_summary(&b.place.summary, parent_name.as_deref());
            let summary = if written.is_empty() { summary } else { written };
            self.set_place(loc, &summary, pick(&["bright", "dim", "dark"], &b.place.light, "dim"))?;
            let danger = self.danger_of(loc)?;
            let mut names: Vec<String> = self.neighbors(loc)?.iter().map(|(_, n)| simplify(n)).collect();
            names.push(simplify(&self.location_name(loc)?));
            let mut added = 0;
            for e in &b.exits {
                if added >= budget.exits_max {
                    break;
                }
                let key = simplify(&e.name);
                if key.is_empty() || names.contains(&key) {
                    continue;
                }
                // A place with this name elsewhere in the world is the same place: link to it, when
                // it's really next door. Somewhere in another town or out on the road is reached by
                // travel, the long way: a doorway from Ostermill's square onto the Tow Road once
                // made the four hour walk home take half an hour (playtest 3).
                // A name that comes back as this very place is never a way from here to here: "the
                // old Saltery" is this place in other words, "The Saltery Yard" a part of it of its
                // own. A room's name is only a place right by (place_meant_from).
                match self.place_meant_from(loc, &e.name)? {
                    Some(existing) if existing != loc => {
                        if self.same_town(loc, existing)? {
                            let (terrain, km) = way_terrain(pick(&WAYS, &e.way, "path"));
                            self.add_route(loc, existing, terrain, km, 0)?;
                        }
                    }
                    Some(_) if !names_a_part(&e.name, &self.location_name(loc)?) => {}
                    _ => {
                        self.add_stub(loc, parent.or(Some(loc)), e, danger)?;
                    }
                }
                names.push(key);
                added += 1;
            }
            // Checked again against the world as it is now: two places built side by side each
            // checked against the world before the other was in it.
            let mut people = b.people.clone();
            let existing = self.people_names()?;
            // The Cartographer already checked style against the card and lore.
            // Only actual collisions can have changed since then.
            unname_taken(&mut people, &existing);
            self.furnish(referee, loc, &people, &b.items, &b.features, Some(budget), false)?;
            self.db.execute("UPDATE locations SET built = 1 WHERE id = ?1", params![loc]).map_err(err)?;
            tx.commit().map_err(err)?;
            Ok(true)
        }

        /// What the Cartographer needs to know about a place before building it.
        pub fn place_brief(&self, loc: i64) -> Result<String> {
            let (name, kind, summary, danger, parent): (String, String, String, i32, Option<i64>) = self
                .db
                .query_row("SELECT name, kind, summary, danger, parent_id FROM locations WHERE id = ?1", params![loc], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(err)?;
            let wealth = self.settlement_of(loc)?.map(|s| WEALTH[s.wealth.min(6)]).unwrap_or("poor");
            let mut out = format!("<place name=\"{}\" kind=\"{kind}\" danger=\"{danger}\" wealth=\"{wealth}\">\n{}\n", attr(&name), summary.trim());
            if let Some(p) = parent {
                let (pn, pk, ps): (String, String, String) = self
                    .db
                    .query_row("SELECT name, kind, summary FROM locations WHERE id = ?1", params![p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(err)?;
                out += &format!("Part of {} ({pk}): {}\n", pn, ps.trim());
            }
            let near: Vec<String> = self.neighbors(loc)?.into_iter().map(|(_, n)| n).collect();
            if !near.is_empty() {
                out += &format!("Already connected to: {}\n", near.join(", "));
            }
            out += "</place>";
            Ok(out)
        }

        /// The places that already exist around an area, so new ones don't repeat them.
        pub fn known_place_names(&self, limit: usize) -> Result<Vec<String>> {
            let mut stmt = self.db.prepare("SELECT name FROM locations WHERE kind != 'waypoint' ORDER BY id DESC LIMIT ?1").map_err(err)?;
            let rows = stmt.query_map(params![limit as i64], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// What the narrator gets when the player arrives somewhere: the place and everything in it
        /// the player knows about, nothing hidden.
        pub fn scene_note(&self, loc: i64) -> Result<String> {
            let v = self.view(loc)?;
            let (summary, light): (String, String) =
                self.db.query_row("SELECT summary, light FROM locations WHERE id = ?1", params![loc], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            let mut lines = Vec::new();
            if !summary.trim().is_empty() {
                lines.push(summary.trim().to_string());
            }
            if light == "dark" {
                lines.push("It's dark here.".into());
            }
            let mut people = Vec::new();
            for e in v.entities.iter().filter(|e| e.state != SENSED && e.condition != "dead") {
                let detail: String = self.db.query_row("SELECT detail FROM entities WHERE id = ?1", params![e.id], |r| r.get(0)).map_err(err)?;
                let activity = self.doing_now(e.id)?;
                let mut s = e.name.clone();
                if e.kind == "group" && e.count > 1 {
                    s += &format!(" ({} of them)", e.count);
                }
                let mut bits = Vec::new();
                if !detail.trim().is_empty() {
                    bits.push(detail.trim().trim_end_matches('.').to_string());
                }
                if !activity.trim().is_empty() {
                    bits.push(activity.trim().trim_end_matches('.').to_string());
                }
                if e.condition != "unhurt" {
                    bits.push(e.condition.clone());
                }
                if e.hostile {
                    bits.push("hostile".into());
                }
                let wares = self.wares_of(e.id)?;
                if !wares.is_empty() {
                    let list: Vec<String> =
                        wares.iter().map(|(_, n, price)| format!("{n} for about {}", self.money(*price).unwrap_or_default())).collect();
                    bits.push(format!("selling {}", list.join(", ")));
                }
                if !bits.is_empty() {
                    s += &format!(": {}", bits.join("; "));
                }
                people.push(s);
            }
            if !people.is_empty() {
                lines.push(format!("People here: {}.", people.join(" | ")));
            }
            let items: Vec<String> = v.items.iter().filter(|i| i.state != SENSED).map(|i| i.name.clone()).collect();
            if !items.is_empty() {
                lines.push(format!("Things in view: {}.", items.join(", ")));
            }
            let features: Vec<String> = v.features.iter().filter(|f| f.state != SENSED).map(|f| f.name.clone()).collect();
            if !features.is_empty() {
                lines.push(format!("Notable: {}.", features.join(", ")));
            }
            let mut exits: Vec<String> = Vec::new();
            for e in v.exits.iter().filter(|e| e.state != SENSED) {
                if !exits.contains(&e.to_name) {
                    exits.push(e.to_name.clone());
                }
            }
            if !exits.is_empty() {
                lines.push(format!("Ways on: {}.", exits.join(", ")));
            }
            let sensed = v.entities.iter().any(|e| e.state == SENSED)
                || v.items.iter().any(|i| i.state == SENSED)
                || v.features.iter().any(|f| f.state == SENSED);
            if sensed {
                lines.push("Something here feels off, though the player can't say what.".into());
            }
            Ok(format!("<scene place=\"{}\">\n{}\n</scene>", attr(&v.name), lines.join("\n")))
        }

        /* Shops */

        /// What a vendor sells and roughly what they ask: (item, name, price).
        pub fn wares_of(&self, vendor: i64) -> Result<Vec<(i64, String, i64)>> {
            let rows: Vec<(i64, String, String, i64, i32, Option<String>, Option<i64>)> = {
                let mut stmt = self
                    .db
                    .prepare(
                        "SELECT i.id, i.name, i.category, i.value, i.quality, t.category, t.base_value FROM items i
                     LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND i.for_sale = 1 ORDER BY i.id",
                    )
                    .map_err(err)?;
                let rows = stmt
                    .query_map(params![vendor], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
                    .map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let Some(loc) = self.entity_location(vendor)? else { return Ok(Vec::new()) };
            let greed: f64 = self
                .db
                .query_row("SELECT greed FROM npc_minds WHERE entity_id = ?1", params![vendor], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(err)?
                .unwrap_or(50) as f64;
            let things: Vec<(String, i64, i32)> = rows
                .iter()
                .map(|(_, _, cat, value, quality, tcat, tval)| (tcat.clone().unwrap_or_else(|| cat.clone()), tval.unwrap_or(*value).max(1), *quality))
                .collect();
            let fair = self.fair_prices(loc, &things.iter().map(|(c, b, q)| (c.as_str(), *b, *q)).collect::<Vec<_>>())?;
            Ok(rows.into_iter().zip(fair).map(|((id, name, ..), fair)| (id, name, (fair as f64 * (1.0 + greed / 400.0)).round() as i64)).collect())
        }

        /// What a vendor deals in, or None if they aren't one.
        pub fn trades(&self, entity: i64) -> Result<Option<Vec<String>>> {
            let t: Option<String> =
                self.db.query_row("SELECT trades FROM vendors WHERE entity_id = ?1", params![entity], |r| r.get(0)).optional().map_err(err)?;
            Ok(t.map(|t| serde_json::from_str(&t).unwrap_or_default()))
        }

        /// An item's category, base value and quality, for pricing.
        pub fn item_price_basis(&self, item: i64) -> Result<(String, i64, i32)> {
            let (cat, value, quality, tcat, tval): (String, i64, i32, Option<String>, Option<i64>) = self
            .db
            .query_row(
                "SELECT i.category, i.value, i.quality, t.category, t.base_value FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.id = ?1",
                params![item],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(err)?;
            let category = tcat.unwrap_or(cat);
            let category = if category.is_empty() { "other".to_string() } else { category };
            let base = tval.unwrap_or(value);
            let base = if base > 0 { base } else { base_value(&category, "ordinary") };
            Ok((category, base, quality))
        }

        /* Journeys */

        /// Writes the road to a far destination: the places along the way and the destination
        /// itself (a name for now; it's built when the player gets there). Returns the destination.
        /// None means the Cartographer found no such place in this world.
        pub fn apply_journey(&self, from_area: i64, j: &JourneyIn, method: &str) -> Result<Option<i64>> {
            if !j.exists || clean(&j.name, 60).is_empty() {
                return Ok(None);
            }
            let tx = self.tx()?;
            let dest = match self.find_location(&j.name)? {
                Some(id) => id,
                None => {
                    let kind = pick(&AREA_KINDS, &j.kind, "settlement");
                    let id = self.add_location(None, kind, &clean(&j.name, 60), j.danger.clamp(0, 10), "generated")?;
                    self.db
                        .execute("UPDATE locations SET built = 0, summary = ?2 WHERE id = ?1", params![id, clean(&j.summary, 400)])
                        .map_err(err)?;
                    if kind == "settlement" {
                        self.add_settlement(id, wealth_index(&j.wealth), size_index(&j.size))?;
                    }
                    id
                }
            };
            self.learn("location", dest, KNOWN)?;
            let legs: Vec<&LegIn> = j.legs.iter().take(4).collect();
            let mut at = from_area;
            for (i, leg) in legs.iter().enumerate() {
                let last = i + 1 == legs.len();
                let next = if last {
                    dest
                } else {
                    match leg.through.as_deref().map(|t| clean(t, 60)).filter(|t| !t.is_empty()) {
                        None => continue,
                        Some(t) => match self.find_location(&t)? {
                            Some(id) => id,
                            None => {
                                let id = self.add_location(None, pick(&AREA_KINDS, &leg.kind, "wilds"), &t, leg.danger.clamp(0, 10), "generated")?;
                                self.db
                                    .execute("UPDATE locations SET built = 0, summary = ?2 WHERE id = ?1", params![id, clean(&leg.summary, 200)])
                                    .map_err(err)?;
                                id
                            }
                        },
                    }
                };
                if next == at {
                    continue;
                }
                let terrain = pick(&TERRAIN, &leg.terrain, "road");
                // Someone going on foot, by horse or by cart takes the shore path, not the open water.
                let terrain = if matches!(terrain, "sea" | "river") && !matches!(method, "ship" | "fly") { "trail" } else { terrain };
                let r = self.add_route(at, next, terrain, leg.km.clamp(0.5, 3000.0), leg.danger.clamp(0, 10))?;
                self.learn("route", r, KNOWN)?;
                self.learn("location", next, KNOWN)?;
                at = next;
            }
            tx.commit().map_err(err)?;
            Ok(Some(dest))
        }

        /// A spot a short walk from where the player stands, in the same town or place: made if it
        /// isn't known yet (a name for now; built when they get there), with a short way to it.
        /// Returns the spot.
        pub fn apply_nearby(&self, here: i64, j: &JourneyIn) -> Result<Option<i64>> {
            let n = clean(&j.name, 60);
            if !j.exists || n.is_empty() {
                return Ok(None);
            }
            let tx = self.tx()?;
            // Only a place in this town (or right by, for a room's name) is a short walk away: a
            // known place of that name somewhere else gets no 300 m road from here; a spot by that
            // name is made here instead.
            let known = match self.place_meant_from(here, &n)? {
                Some(id) if id == here || self.same_town(here, id)? => Some(id),
                _ => None,
            };
            let spot = match known {
                Some(id) => id,
                None => {
                    let parent = match self.town_of(here)? {
                        Some(t) => Some(t),
                        None => self
                            .db
                            .query_row("SELECT parent_id FROM locations WHERE id = ?1", params![here], |r| r.get::<_, Option<i64>>(0))
                            .map_err(err)?
                            .or(Some(here)),
                    };
                    let id = self.add_location(parent, pick(&SPOT_KINDS, &j.kind, "other"), &n, self.danger_of(here)?, "generated")?;
                    self.db
                        .execute("UPDATE locations SET built = 0, summary = ?2 WHERE id = ?1", params![id, clean(&j.summary, 300)])
                        .map_err(err)?;
                    id
                }
            };
            if spot != here && self.km_between(here, spot)?.is_none() {
                let r = self.add_route(here, spot, "road", 0.3, 0)?;
                self.learn("route", r, KNOWN)?;
            }
            self.learn("location", spot, KNOWN)?;
            tx.commit().map_err(err)?;
            Ok(Some(spot))
        }

        /// Sets out for a far place: out to the open area first, then leg by leg along known roads,
        /// hour by hour, until they arrive or something stops them. Call with the turn set.
        pub fn journey(&self, referee: &mut Referee, player: i64, dest: i64, method: &str) -> Result<JourneyOut> {
            let mut out = JourneyOut::default();
            let pname: String = self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![player], |r| r.get(0)).map_err(err)?;
            let dest_name = self.location_name(dest)?;
            let Some(here) = self.entity_location(player)? else { return Ok(out) };
            let start = self.area_of(here)?;
            // Already there: nothing to tell. Told "is already in Enclave Transit Annex" as the
            // outcome of seeing someone out through a door, the narrator was handed a line that
            // says nothing happened, beside a <here> naming the spot (friend's logs, Dec 2026).
            if start == dest {
                eprintln!("[world] {pname} is already in {dest_name}: no journey");
                return Ok(out);
            }
            let method = match method {
                "ride" => Method::Ride,
                "cart" => Method::Cart,
                "ship" => Method::Ship,
                "fly" => Method::Fly,
                "teleport" => Method::Teleport,
                _ => Method::Walk,
            };
            // The way they asked for, or else whatever gets them there: from where they stand, or
            // else out through the wider area they're in. Each way is tried once, from each start
            // once; journeys never teleport.
            let mut methods: Vec<Method> = Vec::with_capacity(4);
            for m in [method, Method::Walk, Method::Ride, Method::Ship] {
                if m != Method::Teleport && !methods.contains(&m) {
                    methods.push(m);
                }
            }
            let froms: &[i64] = if here == start { &[here] } else { &[here, start] };
            let mut plan = None;
            'find: for &from in froms {
                for &m in &methods {
                    if let Some(p) = self.plan_travel(from, dest, m)? {
                        plan = Some((from, p));
                        break 'find;
                    }
                }
            }
            let Some((from, plan)) = plan else {
                out.lines.push(format!("{pname} wants to go to {dest_name}, but knows no way there."));
                return Ok(out);
            };
            self.move_entity(player, from)?;
            let before = self.now()?;
            let mut trip = self.travel(referee, player, &plan)?;
            // A town or other area is a container: arriving puts them at the spot the way in reaches.
            let mut entry = None;
            if trip.arrived
                && let Some(spot) = self.entry_spot(trip.location)?
            {
                self.move_entity(player, spot)?;
                trip.location = spot;
                entry = Some(self.location_name(spot)?);
            }
            let took = describe_span(self.now()? - before, trip.nights);
            let how = match plan.method {
                Method::Ride => "riding",
                Method::Cart => "by cart",
                Method::Ship => "by ship",
                Method::Fly => "flying",
                _ => "on foot",
            };
            // Whoever travels with the player is there too.
            self.bring_party(player)?;
            if trip.arrived {
                let at = entry.map(|e| format!(", arriving at {e}")).unwrap_or_default();
                if plan.hours < 0.75 && trip.nights == 0 {
                    out.lines.push(format!("{pname} goes to {dest_name} {how}, {took}{at}."));
                } else {
                    out.lines.push(format!("{pname} travels to {dest_name} {how}, {took} on the road{at}."));
                }
                out.arrived = true;
                out.at = Some(trip.location);
            } else {
                let at = self.location_name(trip.location)?;
                out.lines.push(format!("{pname} sets out for {dest_name} {how}. After {took}, at {at}, the journey is interrupted."));
                out.at = Some(trip.location);
                out.encounter = trip.encounter;
            }
            Ok(out)
        }

        /// Puts whoever or whatever the journey ran into where the player stopped. Journaled with the
        /// turn: delete the message and it never happened.
        pub fn apply_encounter(&self, referee: &mut Referee, at: i64, e: &Encounter, x: &EncounterIn) -> Result<String> {
            let n = crate::world::delta::label(&clean(&x.name, 60));
            // Who they are, never where they are: a name that's a place in the world ("The swamp
            // between Grelt Fen and Sunken Abbey") becomes what they are.
            let n = if n.is_empty() || self.find_location(&n)?.is_some() || simplify(&n) == simplify(&self.location_name(at)?) {
                plain_name(&x.what)
            } else {
                n
            };
            let what = clean(&x.what, 240);
            let approach = clean(&x.approach, 200);
            let kind = x.kind.as_str();
            if matches!(kind, "hazard" | "discovery") || matches!(e.nature, Nature::Hazard | Nature::Discovery) {
                let fkind = if e.nature == Nature::Hazard { "hazard" } else { "cache" };
                let id = self.add_feature(at, fkind, &n, &what, 0, if fkind == "hazard" { e.danger.clamp(1, 10) } else { 0 })?;
                self.learn("feature", id, KNOWN)?;
            } else {
                let group = x.count > 1 || kind == "group";
                let id = self.add_entity(if group { "group" } else { "npc" }, &n, Some(at), e.threat_tier)?;
                let hostile = e.nature == Nature::Hostile || x.attitude == "hostile";
                self.db
                    .execute(
                        "UPDATE entities SET hostile = ?2, aware = ?2, count = ?3, perception = ?4, wits = ?4, detail = ?5 WHERE id = ?1",
                        params![id, hostile, if group { x.count.clamp(2, 20) } else { 1 }, e.threat_tier * 3, what],
                    )
                    .map_err(err)?;
                self.db
                    .execute(
                        "INSERT OR REPLACE INTO npc_minds (entity_id, attitude, activity, honesty, greed) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            id,
                            if hostile { "hostile".to_string() } else { clean(&x.attitude, 24) },
                            clean(&x.doing, 160),
                            referee.range(20, 90),
                            referee.range(20, 80)
                        ],
                    )
                    .map_err(err)?;
                self.learn("entity", id, KNOWN)?;
                // A fight the player didn't start is still a fight: Try Again goes back to the moment
                // it began, not further.
                if hostile {
                    self.mark_checkpoint("a fight started")?;
                }
            }
            let mut line = format!("They run into {n}");
            if !what.is_empty() {
                line += &format!(": {}", what.trim_end_matches('.'));
            }
            line.push('.');
            if !approach.is_empty() {
                line += &format!(" {}", approach);
            }
            Ok(line)
        }

        /// Who the player can see at a place, as words, for prompts that need it.
        pub fn present_names(&self, loc: i64) -> Result<Vec<String>> {
            let v = self.view(loc)?;
            Ok(v.entities.iter().filter(|e| e.state != SENSED && e.condition != "dead").map(|e| e.name.clone()).collect())
        }

        /// How someone is, as a word.
        pub fn condition_of(&self, id: i64) -> Result<String> {
            let (h, alive): (i32, bool) =
                self.db.query_row("SELECT health, alive FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            Ok(condition(h, alive).to_string())
        }

        pub fn body_name(&self, id: i64) -> Result<String> {
            self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
        }

        /// How sharp someone's eyes are, for perception rolls.
        pub fn eye(&self, id: i64) -> Result<f64> {
            let v: i64 = self.db.query_row("SELECT MAX(perception, tier * 3) FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
            Ok(v as f64)
        }
    }

    /// "two days", "five hours", "about an hour", "a few minutes".
    fn describe_span(minutes: i64, nights: u32) -> String {
        let hours = (minutes as f64 / 60.0).round() as i64;
        if nights > 0 || hours >= 24 {
            let days = (minutes as f64 / 1440.0).ceil().max(1.0) as i64;
            if days == 1 { "a day".into() } else { format!("{days} days") }
        } else if minutes < 15 {
            "a few minutes".into()
        } else if minutes < 45 {
            "about half an hour".into()
        } else if hours <= 1 {
            "about an hour".into()
        } else {
            format!("{hours} hours")
        }
    }
}

pub(crate) mod map {
    //! The map and travel. Places are nodes, routes are edges with terrain, distance and danger.
    //!
    //! Travel is never a skip: going from city 1 to city 2 means walking every leg in between,
    //! hour by hour, with the referee rolling for what happens on each one (more on dangerous
    //! routes, more at night, less when camped or flying). The journey stops where something
    //! happens, and the player is standing there. Only real shortcuts change that: a known
    //! secret passage, a ship, flight, or a teleport the player actually has.

    use std::cmp::Ordering;
    use std::collections::{BinaryHeap, HashMap};

    use rusqlite::{OptionalExtension, params};
    use serde::{Deserialize, Serialize};

    use crate::npc::referee::{Rarity, Referee};
    use crate::world::clock::{self, HOUR};
    use crate::world::{Result, World, err};

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Method {
        Walk,
        Ride,
        Cart,
        Ship,
        Fly,
        Teleport,
    }

    /// Travel speed in km/h, or None if this method can't cross this terrain.
    pub fn speed(method: Method, terrain: &str) -> Option<f64> {
        use Method::*;
        if matches!(terrain, "door" | "passage") {
            return match method {
                Walk | Ride => Some(3.0),
                _ => None,
            };
        }
        let kmh = match (method, terrain) {
            (Walk, "road") => 5.0,
            (Walk, "trail") => 4.0,
            (Walk, "forest") => 2.5,
            (Walk, "hills") => 3.0,
            (Walk, "mountain") => 1.5,
            (Walk, "swamp") => 1.5,
            (Walk, "desert") => 3.0,
            (Walk, "snow") => 2.0,
            (Walk, "tunnel") => 3.0,
            (Ride, "road") => 10.0,
            (Ride, "trail") => 8.0,
            (Ride, "forest") => 4.0,
            (Ride, "hills") => 6.0,
            (Ride, "mountain") => 2.0,
            (Ride, "desert") => 6.0,
            (Ride, "snow") => 3.0,
            (Cart, "road") => 6.0,
            (Cart, "trail") => 4.0,
            (Ship, "river") => 8.0,
            (Ship, "sea") => 9.0,
            (Fly, t) if !matches!(t, "tunnel") => 40.0,
            _ => return None,
        };
        Some(kmh)
    }

    /// How long a day of travel lasts before camping.
    pub fn daily_hours(method: Method) -> f64 {
        match method {
            Method::Walk | Method::Cart => 8.0,
            Method::Ride => 9.0,
            Method::Fly => 10.0,
            Method::Ship | Method::Teleport => 24.0,
        }
    }

    /// How exposed a traveler is. Flying past is safer than walking through.
    fn exposure(method: Method) -> f64 {
        match method {
            Method::Walk | Method::Cart => 1.0,
            Method::Ride => 0.8,
            Method::Ship => 0.6,
            Method::Fly => 0.3,
            Method::Teleport => 0.0,
        }
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct Leg {
        pub route: i64,
        pub from: i64,
        pub to: i64,
        pub terrain: String,
        pub hours: f64,
        pub danger: i32,
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct TravelPlan {
        pub method: Method,
        pub legs: Vec<Leg>,
        pub hours: f64,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Nature {
        Hostile,
        Neutral,
        Friendly,
        Hazard,
        Discovery,
    }

    /// What the referee rolled. Rust decides the kind and how dangerous; the AI fills in who or what.
    #[derive(Clone, Debug, Serialize)]
    pub struct Encounter {
        pub rarity: Rarity,
        pub nature: Nature,
        pub threat_tier: i32,
        pub danger: i32,
        pub terrain: String,
        pub at_night: bool,
        pub camping: bool,
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct TravelOutcome {
        pub arrived: bool,
        /// Where the traveler is now.
        pub location: i64,
        pub minutes: i64,
        pub legs_done: usize,
        pub nights: u32,
        /// What interrupted the journey, if anything.
        pub encounter: Option<Encounter>,
    }

    #[derive(Clone, Debug)]
    struct Edge {
        route: i64,
        to: i64,
        terrain: String,
        km: f64,
        danger: i32,
    }

    #[derive(PartialEq)]
    struct Node(f64, i64);
    impl Eq for Node {}
    impl PartialOrd for Node {
        fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
            Some(self.cmp(o))
        }
    }
    impl Ord for Node {
        fn cmp(&self, o: &Self) -> Ordering {
            o.0.partial_cmp(&self.0).unwrap_or(Ordering::Equal)
        }
    }

    /// Rolls what kind of thing happens. Dangerous places lean hostile, safe roads lean friendly.
    pub fn roll_encounter(referee: &mut Referee, danger: i32, terrain: &str, at_night: bool, camping: bool) -> Encounter {
        let rarity = referee.rarity();
        let d = danger.clamp(0, 10) as f64;
        let table = [
            (0.10 + d * 0.07, Nature::Hostile),
            (0.35, Nature::Neutral),
            ((0.30 - d * 0.025).max(0.02), Nature::Friendly),
            (0.15, Nature::Hazard),
            (0.12 + rarity.threat_bonus() as f64 * 0.04, Nature::Discovery),
        ];
        let nature = *referee.pick(&table).unwrap_or(&Nature::Neutral);
        // The same scale places use for their hostiles (build::roll_budget): danger 5 country breeds
        // tier 3 trouble, and only rare finds run to legends. Danger counted one for one once made
        // four human smugglers in a swamp tier 7.
        let threat_tier = (danger.max(0) / 2 + 1 + rarity.threat_bonus() + referee.range(-1, 1) as i32).clamp(1, 10);
        Encounter { rarity, nature, threat_tier, danger, terrain: terrain.to_string(), at_night, camping }
    }

    impl World {
        pub fn add_location(&self, parent: Option<i64>, kind: &str, name: &str, danger: i32, origin: &str) -> Result<i64> {
            self.db
                .execute(
                    "INSERT INTO locations (parent_id, kind, name, danger, origin, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![parent, kind, name, danger, origin, self.now()?],
                )
                .map_err(err)?;
            Ok(self.db.last_insert_rowid())
        }

        /// The way between two places. Two places are joined once: a second way between the same
        /// two (a journey's leg laid over a street the Cartographer already made) is the same way.
        pub fn add_route(&self, a: i64, b: i64, terrain: &str, km: f64, danger: i32) -> Result<i64> {
            // A way from a place to itself goes nowhere; callers check before asking for one.
            if a == b {
                return Err("a way from a place to itself".into());
            }
            let existing: Option<i64> = self
            .db
            .query_row(
                "SELECT id FROM routes WHERE ((a = ?1 AND b = ?2) OR (a = ?2 AND b = ?1)) AND concealment = 0 AND one_way = 0 ORDER BY id LIMIT 1",
                params![a, b],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
            match existing {
                Some(id) => Ok(id),
                None => self.insert_route(a, b, terrain, km, danger),
            }
        }

        fn insert_route(&self, a: i64, b: i64, terrain: &str, km: f64, danger: i32) -> Result<i64> {
            self.db
                .execute("INSERT INTO routes (a, b, terrain, distance_km, danger) VALUES (?1, ?2, ?3, ?4, ?5)", params![a, b, terrain, km, danger])
                .map_err(err)?;
            Ok(self.db.last_insert_rowid())
        }

        pub fn route_km(&self, route: i64) -> Result<f64> {
            self.db.query_row("SELECT distance_km FROM routes WHERE id = ?1", params![route], |r| r.get(0)).map_err(err)
        }

        /// The shortest known route straight between two places, in km.
        pub fn km_between(&self, a: i64, b: i64) -> Result<Option<f64>> {
            self.db
                .query_row("SELECT MIN(distance_km) FROM routes WHERE (a = ?1 AND b = ?2) OR (a = ?2 AND b = ?1)", params![a, b], |r| {
                    r.get::<_, Option<f64>>(0)
                })
                .map_err(err)
        }

        /// The settlement a place is in (itself, when it's one), up to twelve places up: one query
        /// for the whole chain.
        pub fn town_of(&self, id: i64) -> Result<Option<i64>> {
            self.db
                .query_row(
                    "WITH RECURSIVE up(id, depth) AS (
                     SELECT ?1, 0
                     UNION ALL
                     SELECT l.parent_id, up.depth + 1 FROM locations l JOIN up ON l.id = up.id WHERE l.parent_id IS NOT NULL AND up.depth < 11
                 )
                 SELECT l.id FROM up JOIN locations l ON l.id = up.id WHERE l.kind = 'settlement' ORDER BY up.depth LIMIT 1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)
        }

        /// The one settlement these words name, if exactly one.
        pub fn town_named_in(&self, words: &str) -> Result<Option<i64>> {
            let mut stmt = self.db.prepare("SELECT id, name FROM locations WHERE kind = 'settlement'").map_err(err)?;
            let towns: Vec<(i64, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
            let said = format!(" {} ", crate::world::build::simplify(words));
            let hits: Vec<i64> = towns
                .iter()
                .filter(|(_, n)| {
                    let n = crate::world::build::simplify(n);
                    n.len() >= 3 && said.contains(&format!(" {n} "))
                })
                .map(|(id, _)| *id)
                .collect();
            Ok(if hits.len() == 1 { Some(hits[0]) } else { None })
        }

        /// Whether these words name a settlement other than `town` ("the inn at Fenford").
        pub fn names_other_town(&self, words: &str, town: Option<i64>) -> Result<bool> {
            let mut stmt = self.db.prepare("SELECT id, name FROM locations WHERE kind = 'settlement'").map_err(err)?;
            let towns: Vec<(i64, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
            let said = format!(" {} ", crate::world::build::simplify(words));
            Ok(towns.iter().filter(|(id, _)| Some(*id) != town).any(|(_, n)| {
                let n = crate::world::build::simplify(n);
                n.len() >= 3 && said.contains(&format!(" {n} "))
            }))
        }

        /// Two spots in one town, or side by side in the same place.
        pub fn same_town(&self, a: i64, b: i64) -> Result<bool> {
            if let (Some(x), Some(y)) = (self.town_of(a)?, self.town_of(b)?) {
                return Ok(x == y);
            }
            let parent = |id: i64| {
                self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![id], |r| r.get::<_, Option<i64>>(0)).map_err(err)
            };
            let (pa, pb) = (parent(a)?, parent(b)?);
            Ok(pa.is_some() && pa == pb || pa == Some(b) || pb == Some(a))
        }

        pub fn location_name(&self, id: i64) -> Result<String> {
            self.db.query_row("SELECT name FROM locations WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
        }

        pub fn location_kind(&self, id: i64) -> Result<String> {
            self.db.query_row("SELECT kind FROM locations WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
        }

        /// Every route the traveler knows about, as a graph. Unknown and blocked routes don't exist
        /// as far as planning goes.
        fn graph(&self, method: Method) -> Result<HashMap<i64, Vec<Edge>>> {
            let mut stmt = self
                .db
                .prepare(
                    "SELECT r.id, r.a, r.b, r.terrain, r.distance_km, r.danger, r.one_way FROM routes r
                 JOIN knowledge k ON k.subject = 'route' AND k.subject_id = r.id AND k.state IN ('noticed', 'known')
                 WHERE r.blocked = 0",
                )
                .map_err(err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, f64>(4)?,
                        r.get::<_, i32>(5)?,
                        r.get::<_, bool>(6)?,
                    ))
                })
                .map_err(err)?;
            let mut g: HashMap<i64, Vec<Edge>> = HashMap::new();
            for row in rows {
                let (route, a, b, terrain, km, danger, one_way) = row.map_err(err)?;
                if speed(method, &terrain).is_none() {
                    continue;
                }
                g.entry(a).or_default().push(Edge { route, to: b, terrain: terrain.clone(), km, danger });
                if !one_way {
                    g.entry(b).or_default().push(Edge { route, to: a, terrain, km, danger });
                }
            }
            Ok(g)
        }

        /// The fastest known way from one place to another, or None if the traveler knows no way.
        pub fn plan_travel(&self, from: i64, to: i64, method: Method) -> Result<Option<TravelPlan>> {
            if method == Method::Teleport {
                // Only to places the traveler has actually been.
                let visited: bool = self
                    .db
                    .query_row("SELECT visited FROM locations WHERE id = ?1", params![to], |r| r.get(0))
                    .optional()
                    .map_err(err)?
                    .unwrap_or(false);
                return Ok(visited.then(|| TravelPlan { method, legs: Vec::new(), hours: 0.0 }));
            }
            let g = self.graph(method)?;
            let mut best: HashMap<i64, f64> = HashMap::new();
            let mut prev: HashMap<i64, (i64, Edge)> = HashMap::new();
            let mut heap = BinaryHeap::new();
            best.insert(from, 0.0);
            heap.push(Node(0.0, from));
            while let Some(Node(cost, at)) = heap.pop() {
                if at == to {
                    break;
                }
                if cost > *best.get(&at).unwrap_or(&f64::INFINITY) {
                    continue;
                }
                for e in g.get(&at).into_iter().flatten() {
                    let hours = e.km / speed(method, &e.terrain).unwrap_or(1.0);
                    let next = cost + hours;
                    if next < *best.get(&e.to).unwrap_or(&f64::INFINITY) {
                        best.insert(e.to, next);
                        prev.insert(e.to, (at, e.clone()));
                        heap.push(Node(next, e.to));
                    }
                }
            }
            if !best.contains_key(&to) {
                return Ok(None);
            }
            let mut legs = Vec::new();
            let mut cur = to;
            while cur != from {
                let (p, e) = prev.get(&cur).cloned().ok_or("broken path")?;
                let hours = e.km / speed(method, &e.terrain).unwrap_or(1.0);
                legs.push(Leg { route: e.route, from: p, to: cur, terrain: e.terrain, hours, danger: e.danger });
                cur = p;
            }
            legs.reverse();
            let hours = legs.iter().map(|l| l.hours).sum();
            Ok(Some(TravelPlan { method, legs, hours }))
        }

        /// Hours by known roads from one place to every place this method reaches within `limit`
        /// hours: one search for many destinations, where `plan_travel` finds one.
        pub fn hours_within(&self, from: i64, method: Method, limit: f64) -> Result<HashMap<i64, f64>> {
            let g = self.graph(method)?;
            let mut best: HashMap<i64, f64> = HashMap::new();
            let mut heap = BinaryHeap::new();
            best.insert(from, 0.0);
            heap.push(Node(0.0, from));
            while let Some(Node(cost, at)) = heap.pop() {
                if cost > *best.get(&at).unwrap_or(&f64::INFINITY) {
                    continue;
                }
                for e in g.get(&at).into_iter().flatten() {
                    let next = cost + e.km / speed(method, &e.terrain).unwrap_or(1.0);
                    if next <= limit && next < *best.get(&e.to).unwrap_or(&f64::INFINITY) {
                        best.insert(e.to, next);
                        heap.push(Node(next, e.to));
                    }
                }
            }
            Ok(best)
        }

        /// Every place in a settlement, at any depth, that isn't inside another settlement in it
        /// (the places whose `town_of` is this one), as (id, name, kind) by id. One query.
        pub fn places_in_town(&self, town: i64) -> Result<Vec<(i64, String, String)>> {
            let mut stmt = self
                .db
                .prepare(
                    "WITH RECURSIVE down(id, depth) AS (
                     SELECT id, 1 FROM locations WHERE parent_id = ?1 AND kind <> 'settlement'
                     UNION
                     SELECT l.id, down.depth + 1 FROM locations l JOIN down ON l.parent_id = down.id WHERE l.kind <> 'settlement' AND down.depth < 11
                 )
                 SELECT l.id, l.name, l.kind FROM locations l WHERE l.id IN (SELECT id FROM down) ORDER BY l.id",
                )
                .map_err(err)?;
            let rows = stmt.query_map(params![town], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// The spot partway along a route, created the first time someone gets stopped there.
        pub fn waypoint(&self, route: i64) -> Result<i64> {
            let (a, b, terrain, km, danger, wp): (i64, i64, String, f64, i32, Option<i64>) = self
                .db
                .query_row("SELECT a, b, terrain, distance_km, danger, waypoint_id FROM routes WHERE id = ?1", params![route], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
                })
                .map_err(err)?;
            if let Some(id) = wp {
                return Ok(id);
            }
            let parent: Option<i64> = self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![a], |r| r.get(0)).map_err(err)?;
            let name = format!("The {terrain} between {} and {}", self.location_name(a)?, self.location_name(b)?);
            let id = self.add_location(parent, "waypoint", &name, danger, "generated")?;
            self.db.execute("UPDATE routes SET waypoint_id = ?2 WHERE id = ?1", params![route, id]).map_err(err)?;
            // From here you can go on or turn back.
            for end in [a, b] {
                let r = self.add_route(id, end, &terrain, km / 2.0, danger)?;
                self.learn("route", r, "known")?;
            }
            self.learn("location", id, "known")?;
            Ok(id)
        }

        /// Walks the plan hour by hour. Time passes, nights are spent camping, and the referee rolls
        /// for every hour on the road. The first encounter stops the journey right there.
        pub fn travel(&self, referee: &mut Referee, traveler: i64, plan: &TravelPlan) -> Result<TravelOutcome> {
            let start = self.now()?;
            let origin = self.entity_location(traveler)?.unwrap_or(0);
            if plan.method == Method::Teleport || plan.legs.is_empty() {
                let dest = plan.legs.last().map(|l| l.to);
                let dest = match (plan.method, dest) {
                    (Method::Teleport, _) => return Err("a teleport plan has no legs to walk".into()),
                    (_, Some(d)) => d,
                    (_, None) => origin,
                };
                return Ok(TravelOutcome { arrived: true, location: dest, minutes: 0, legs_done: 0, nights: 0, encounter: None });
            }
            let per_day = daily_hours(plan.method);
            let mut today = 0.0;
            let mut nights = 0;
            for (i, leg) in plan.legs.iter().enumerate() {
                let mut left = leg.hours;
                let from = self.entity_location(traveler)?.unwrap_or(leg.from);
                self.leave(from, leg.to)?;
                while left > 1e-6 {
                    if today >= per_day {
                        // Make camp for the night, out where the traveler is. A night's sleep, unless
                        // something finds the camp first.
                        nights += 1;
                        today = 0.0;
                        self.set_resting("sleep")?;
                        for _ in 0..10 {
                            let t = self.advance(HOUR)?;
                            let p = leg.danger as f64 * 0.015 * 0.5 * if clock::is_dark(t) { 1.6 } else { 1.0 };
                            if referee.happens(p) {
                                self.set_resting("")?;
                                let enc = roll_encounter(referee, leg.danger, &leg.terrain, clock::is_dark(t), true);
                                return self.stop(traveler, leg, i, start, nights, enc);
                            }
                        }
                        self.set_resting("")?;
                    }
                    let step = left.min(1.0).min(per_day - today);
                    // A day on the road wears the traveler down, on foot most of all.
                    let tiring = match plan.method {
                        Method::Walk => "walk",
                        Method::Ride => "ride",
                        _ => "other",
                    };
                    self.exert(traveler, (crate::npc::body::travel_exertion(tiring) as f64 * step).round() as i32)?;
                    let t = self.advance((step * HOUR as f64).round() as i64)?;
                    left -= step;
                    today += step;
                    let dark = clock::is_dark(t);
                    let p = leg.danger as f64 * 0.015 * exposure(plan.method) * step * if dark { 1.6 } else { 1.0 };
                    if referee.happens(p) {
                        let enc = roll_encounter(referee, leg.danger, &leg.terrain, dark, false);
                        return self.stop(traveler, leg, i, start, nights, enc);
                    }
                }
                self.put(traveler, leg.to)?;
            }
            let end = plan.legs.last().map(|l| l.to).unwrap_or(origin);
            Ok(TravelOutcome { arrived: true, location: end, minutes: self.now()? - start, legs_done: plan.legs.len(), nights, encounter: None })
        }

        fn stop(&self, traveler: i64, leg: &Leg, index: usize, start: i64, nights: u32, enc: Encounter) -> Result<TravelOutcome> {
            // Inside a building you're just in the room you left; outdoors you're stuck out there.
            let here = if matches!(leg.terrain.as_str(), "door" | "passage") { leg.from } else { self.waypoint(leg.route)? };
            self.put(traveler, here)?;
            Ok(TravelOutcome { arrived: false, location: here, minutes: self.now()? - start, legs_done: index, nights, encounter: Some(enc) })
        }
    }
}

pub(crate) mod fog {
    //! Fog of war. Everything in a place exists in Rust before the player sees it (traps, secret
    //! doors, the goblin behind the crates), and the player only learns about it by noticing it.
    //! The narrator is only ever handed what the player knows.
    //!
    //! Because the room's contents are fixed when the player arrives, nothing can appear later to
    //! rescue (or doom) them: if they're cornered with no exit, there is no exit. While hostile,
    //! aware enemies are present, `danger_lock` tells the tracker to refuse any new exits, items
    //! or allies the narrator tries to invent.

    use rusqlite::params;
    use serde::Serialize;

    use crate::npc::referee::{Degree, Referee};
    use crate::world::clock;
    use crate::world::{Result, World, err};

    pub const SENSED: &str = "sensed";
    pub const NOTICED: &str = "noticed";
    pub const KNOWN: &str = "known";

    fn rank(state: &str) -> i32 {
        match state {
            SENSED => 1,
            NOTICED => 2,
            KNOWN => 3,
            _ => 0,
        }
    }

    /// What a perception roll turns into.
    fn state_for(d: Degree) -> Option<&'static str> {
        match d {
            Degree::CriticalSuccess => Some(KNOWN),
            Degree::Success => Some(NOTICED),
            Degree::Partial => Some(SENSED),
            _ => None,
        }
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct Revealed {
        pub subject: String,
        pub id: i64,
        pub name: String,
        pub state: String,
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct Seen {
        pub id: i64,
        pub name: String,
        pub kind: String,
        pub state: String,
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct SeenEntity {
        pub id: i64,
        pub name: String,
        pub kind: String,
        pub condition: String,
        pub hostile: bool,
        pub count: i32,
        pub state: String,
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct Exit {
        pub route: i64,
        pub to: i64,
        pub to_name: String,
        pub terrain: String,
        pub state: String,
    }

    /// Everything the player knows about the place they're in. This is all the narrator gets.
    #[derive(Clone, Debug, Serialize)]
    pub struct View {
        pub location: i64,
        pub name: String,
        pub kind: String,
        pub features: Vec<Seen>,
        pub entities: Vec<SeenEntity>,
        pub exits: Vec<Exit>,
        pub items: Vec<Seen>,
    }

    impl World {
        pub fn knowledge(&self, subject: &str, id: i64) -> Result<Option<String>> {
            use rusqlite::OptionalExtension;
            self.db
                .prepare_cached("SELECT state FROM knowledge WHERE subject = ?1 AND subject_id = ?2")
                .map_err(err)?
                .query_row(params![subject, id], |r| r.get(0))
                .optional()
                .map_err(err)
        }

        /// Whether the player character has at least noticed this already: learning it again
        /// changes nothing.
        pub fn noticed(&self, subject: &str, id: i64) -> Result<bool> {
            Ok(self.knowledge(subject, id)?.as_deref().map(rank).unwrap_or(0) >= rank(NOTICED))
        }

        /// Records that the player knows something. Knowledge only ever grows.
        pub fn learn(&self, subject: &str, id: i64, state: &str) -> Result<bool> {
            let old = self.knowledge(subject, id)?;
            if old.as_deref().map(rank).unwrap_or(0) >= rank(state) {
                return Ok(false);
            }
            self.db
                .execute(
                    "INSERT INTO knowledge (subject, subject_id, state, since) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(subject, subject_id) DO UPDATE SET state = excluded.state",
                    params![subject, id, state, self.now()?],
                )
                .map_err(err)?;
            if state == KNOWN && subject == "entity" {
                self.note_sighting(id)?;
            }
            Ok(true)
        }

        pub fn add_feature(&self, location: i64, kind: &str, name: &str, detail: &str, concealment: i32, danger: i32) -> Result<i64> {
            self.db
                .execute(
                    "INSERT INTO features (location_id, kind, name, detail, concealment, danger) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![location, kind, name, detail, concealment, danger],
                )
                .map_err(err)?;
            Ok(self.db.last_insert_rowid())
        }

        /// Light and conditions: dungeons are dark, the outdoors is dark at night.
        fn sight_penalty(&self, location: i64) -> Result<f64> {
            let kind = self.location_kind(location)?;
            let night = clock::is_dark(self.now()?);
            Ok(match kind.as_str() {
                "dungeon" => 2.0,
                "wilds" | "waypoint" | "region" if night => 3.0,
                _ => 0.0,
            })
        }

        /// The player arrives somewhere (or searches it, which takes ten minutes and helps a lot).
        /// Obvious things are seen, hidden things get a perception roll each.
        pub fn enter(&self, referee: &mut Referee, location: i64, perception: f64, searching: bool) -> Result<Vec<Revealed>> {
            if searching {
                self.advance(10)?;
            }
            self.db.execute("UPDATE locations SET visited = 1 WHERE id = ?1", params![location]).map_err(err)?;
            self.learn("location", location, KNOWN)?;
            let eye = perception + if searching { 4.0 } else { 0.0 } - self.sight_penalty(location)?;
            let mut out = Vec::new();

            let mut look = |subject: &str, id: i64, name: String, hidden: f64| -> Result<()> {
                let state = if hidden <= 0.0 { Some(KNOWN) } else { state_for(referee.check(eye, hidden).degree) };
                if let Some(s) = state
                    && self.learn(subject, id, s)?
                {
                    out.push(Revealed { subject: subject.into(), id, name, state: s.into() });
                } else if subject == "entity" && state == Some(KNOWN) {
                    self.note_sighting(id)?;
                }
                Ok(())
            };

            for (id, name, c) in rows3(self, "SELECT id, name, concealment FROM features WHERE location_id = ?1 AND active = 1", location)? {
                look("feature", id, name, c)?;
            }
            for (id, name, c) in
                rows3(self, "SELECT id, name, stealth FROM entities WHERE location_id = ?1 AND alive = 1 AND kind != 'player'", location)?
            {
                look("entity", id, name, c)?;
            }
            for (id, name, c) in rows3(self, "SELECT id, name, concealment FROM items WHERE location_id = ?1 AND owner_id IS NULL", location)? {
                look("item", id, name, c)?;
            }
            let exits = rows3(
                self,
                "SELECT r.id, l.name, r.concealment FROM routes r JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END
             WHERE r.a = ?1 OR (r.b = ?1 AND r.one_way = 0)",
                location,
            )?;
            for (id, name, c) in exits {
                look("route", id, name, c)?;
            }
            // Seeing a way out also means knowing where it leads.
            let known_routes: Vec<i64> = out.iter().filter(|r| r.subject == "route" && r.state != SENSED).map(|r| r.id).collect();
            for r in known_routes {
                let (a, b): (i64, i64) =
                    self.db.query_row("SELECT a, b FROM routes WHERE id = ?1", params![r], |x| Ok((x.get(0)?, x.get(1)?))).map_err(err)?;
                self.learn("location", if a == location { b } else { a }, KNOWN)?;
            }
            Ok(out)
        }

        /// Hidden hostiles who spot the player before the player spots them. They get the first move.
        pub fn ambushers(&self, referee: &mut Referee, location: i64, player_stealth: f64) -> Result<Vec<i64>> {
            let hidden: Vec<(i64, f64)> = {
                let mut stmt = self
                    .db
                    .prepare(
                        "SELECT e.id, e.perception FROM entities e
                     LEFT JOIN knowledge k ON k.subject = 'entity' AND k.subject_id = e.id
                     WHERE e.location_id = ?1 AND e.alive = 1 AND e.hostile = 1 AND e.kind != 'player'
                       AND (k.state IS NULL OR k.state = 'sensed')",
                    )
                    .map_err(err)?;
                let rows = stmt.query_map(params![location], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as f64))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let mut out = Vec::new();
            for (id, perception) in hidden {
                if referee.check(perception, player_stealth).degree.succeeded() {
                    self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![id]).map_err(err)?;
                    out.push(id);
                }
            }
            Ok(out)
        }

        /// True while hostile enemies who know the player is there are in the room. Nothing new may
        /// appear: no convenient trapdoor, no sudden ally, no forgotten sword.
        pub fn danger_lock(&self, location: i64) -> Result<bool> {
            let n: i64 = self
                .db
                .query_row(
                    "SELECT COUNT(*) FROM entities WHERE location_id = ?1 AND alive = 1 AND hostile = 1 AND aware = 1 AND kind != 'player'",
                    params![location],
                    |r| r.get(0),
                )
                .map_err(err)?;
            Ok(n > 0)
        }

        /// What the player knows about where they are.
        pub fn view(&self, location: i64) -> Result<View> {
            let (name, kind): (String, String) = self
                .db
                .query_row("SELECT name, kind FROM locations WHERE id = ?1", params![location], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(err)?;
            let seen = |sql: &str| -> Result<Vec<Seen>> {
                let mut stmt = self.db.prepare(sql).map_err(err)?;
                let rows = stmt
                    .query_map(params![location], |r| Ok(Seen { id: r.get(0)?, name: r.get(1)?, kind: r.get(2)?, state: r.get(3)? }))
                    .map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)
            };
            let features = seen(
                "SELECT f.id, f.name, f.kind, k.state FROM features f JOIN knowledge k ON k.subject = 'feature' AND k.subject_id = f.id
             WHERE f.location_id = ?1 AND f.active = 1",
            )?;
            let items = seen(
                "SELECT i.id, i.name, 'item', k.state FROM items i JOIN knowledge k ON k.subject = 'item' AND k.subject_id = i.id
             WHERE i.location_id = ?1 AND i.owner_id IS NULL",
            )?;
            let entities = {
                let mut stmt = self
                    .db
                    .prepare(
                        "SELECT e.id, e.name, e.kind, e.health, e.alive, e.hostile, e.count, k.state FROM entities e
                     JOIN knowledge k ON k.subject = 'entity' AND k.subject_id = e.id
                     WHERE e.location_id = ?1 AND e.kind != 'player'",
                    )
                    .map_err(err)?;
                let rows = stmt
                    .query_map(params![location], |r| {
                        let health: i32 = r.get(3)?;
                        let alive: bool = r.get(4)?;
                        Ok(SeenEntity {
                            id: r.get(0)?,
                            name: r.get(1)?,
                            kind: r.get(2)?,
                            condition: crate::npc::referee::condition(health, alive).to_string(),
                            hostile: r.get(5)?,
                            count: r.get(6)?,
                            state: r.get(7)?,
                        })
                    })
                    .map_err(err)?;
                rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)?
            };
            let exits = {
                let mut stmt = self
                    .db
                    .prepare(
                        "SELECT r.id, l.id, l.name, r.terrain, k.state FROM routes r
                     JOIN knowledge k ON k.subject = 'route' AND k.subject_id = r.id
                     JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END
                     WHERE (r.a = ?1 OR (r.b = ?1 AND r.one_way = 0)) AND r.blocked = 0",
                    )
                    .map_err(err)?;
                let rows = stmt
                    .query_map(params![location], |r| {
                        Ok(Exit { route: r.get(0)?, to: r.get(1)?, to_name: r.get(2)?, terrain: r.get(3)?, state: r.get(4)? })
                    })
                    .map_err(err)?;
                rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)?
            };
            Ok(View { location, name, kind, features, entities, exits, items })
        }
    }

    fn rows3(w: &World, sql: &str, location: i64) -> Result<Vec<(i64, String, f64)>> {
        let mut stmt = w.db.prepare(sql).map_err(err)?;
        let rows =
            stmt.query_map(params![location], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? as f64))).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }
}

// endregion

// region: Inventory, economy and work

pub(crate) mod amounts {
    //! Amounts as people write them: "two hundred gold", "forty-five minutes", "an hour and a half",
    //! "a couple of the arrows", "1,500". Every number the engine reads from words goes through here.
    //! Each reader used to look at the one word before the unit, so "two hundred gold" paid a
    //! hundred and "forty-five minutes later" passed five.

    /// Lowercase words and numbers. "1,500" and "2.5" stay whole; anything else that isn't a letter
    /// or a digit splits, so "forty-five" is two words.
    pub fn tokens(text: &str) -> Vec<String> {
        let c: Vec<char> = text.to_lowercase().chars().collect();
        let digit = |i: usize| c.get(i).is_some_and(|x| x.is_ascii_digit());
        let mut out = Vec::new();
        let mut word = String::new();
        for (i, &ch) in c.iter().enumerate() {
            // Digits before and after: a thousands comma has exactly three after it.
            let inside = i > 0 && digit(i - 1) && digit(i + 1);
            if ch.is_alphanumeric() || (ch == '.' && inside && !word.contains('.')) {
                word.push(ch);
            } else if ch == ',' && inside && digit(i + 2) && digit(i + 3) && !digit(i + 4) {
                // Left out: "1,500" is 1500.
            } else if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
        }
        if !word.is_empty() {
            out.push(word);
        }
        out
    }

    fn small(w: &str) -> Option<f64> {
        const ONES: [&str; 9] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
        ONES.iter().position(|o| *o == w).map(|i| i as f64 + 1.0)
    }

    fn teen(w: &str) -> Option<f64> {
        const TEENS: [&str; 10] = ["ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
        TEENS.iter().position(|o| *o == w).map(|i| i as f64 + 10.0)
    }

    fn tens(w: &str) -> Option<f64> {
        const TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
        TENS.iter().position(|o| *o == w).map(|i| i as f64 * 10.0 + 20.0)
    }

    fn is_a(w: &str) -> bool {
        matches!(w, "a" | "an")
    }

    /// A whole run of words as one number, or None when they aren't one.
    fn number(t: &[String]) -> Option<f64> {
        let w: Vec<&str> = t.iter().map(String::as_str).collect();
        match w.as_slice() {
            [] => return None,
            ["another"] => return Some(1.0),
            ["half"] | ["half", "a" | "an" | "the"] | ["a" | "one", "half"] => return Some(0.5),
            ["half", "dozen"] | ["half", "a", "dozen"] | ["a", "half", "dozen"] => return Some(6.0),
            ["quarter"] | ["a" | "one", "quarter"] | ["quarter", "of", "a" | "an"] | ["a" | "one", "quarter", "of", "a" | "an"] => return Some(0.25),
            ["three", "quarters", "of", "a" | "an"] => return Some(0.75),
            [n @ .., "and", "a", "half"] if !n.is_empty() => return number(&t[..n.len()]).filter(|n| *n >= 1.0).map(|n| n + 0.5),
            // "A couple of hours", "dozens of arrows".
            [n @ .., "of"] if n.last().is_some_and(|l| matches!(*l, "couple" | "dozen" | "dozens")) => return number(&t[..n.len()]),
            _ => {}
        }
        // What the last word was, which decides what may follow it.
        #[derive(PartialEq, Clone, Copy)]
        enum Last {
            Start,
            A,
            Unit,
            Tens,
            Vague,
            Hundred,
            Thousand,
            And,
            Done,
        }
        let (mut total, mut group, mut last) = (0.0f64, 0.0f64, Last::Start);
        for (i, w) in w.iter().enumerate() {
            let open = matches!(last, Last::Start | Last::Hundred | Last::Thousand | Last::And);
            last = if is_a(w) && i == 0 {
                group = 1.0;
                Last::A
            } else if *w == "and" && matches!(last, Last::Hundred | Last::Thousand) {
                Last::And
            } else if let Some(n) = small(w).filter(|_| open || last == Last::Tens) {
                group += n;
                Last::Unit
            } else if let Some(n) = teen(w).filter(|_| open) {
                group += n;
                Last::Unit
            } else if let Some(n) = tens(w).filter(|_| open) {
                group += n;
                Last::Tens
            } else if w.starts_with(|c: char| c.is_ascii_digit()) && open {
                // "A hundred and 50": the digits fill what the word before left empty.
                let n = w.parse::<f64>().ok().filter(|n| i == 0 || *n < if group > 0.0 { 100.0 } else { 1000.0 })?;
                group += n;
                Last::Unit
            } else if matches!(*w, "few" | "couple" | "several") && matches!(last, Last::Start | Last::A) {
                group = match *w {
                    "few" => 3.0,
                    "couple" => 2.0,
                    _ => 4.0,
                };
                Last::Vague
            } else if matches!(*w, "hundred" | "hundreds")
                && (matches!(last, Last::Start | Last::A | Last::Unit | Last::Tens | Last::Vague) || (last == Last::Thousand && group == 0.0))
            {
                group = group.max(1.0) * 100.0;
                Last::Hundred
            } else if matches!(*w, "dozen" | "dozens") && matches!(last, Last::Start | Last::A | Last::Unit | Last::Tens | Last::Vague) {
                group = group.max(1.0) * 12.0;
                Last::Done
            } else if matches!(*w, "thousand" | "thousands") && total == 0.0 && !matches!(last, Last::Thousand | Last::And | Last::Done) {
                total = group.max(1.0) * 1000.0;
                group = 0.0;
                Last::Thousand
            } else {
                return None;
            };
        }
        (last != Last::And).then_some(total + group)
    }

    /// Whether this word alone is part of a number (never "a", which is mostly just "a").
    pub fn is_number(w: &str) -> bool {
        number(std::slice::from_ref(&w.to_string())).is_some() && !is_a(w)
    }

    /// Words that say nothing about how many: "a good two hours", "three whole days".
    const FILLER: [&str; 9] = ["good", "full", "whole", "solid", "long", "short", "more", "extra", "further"];

    /// The number said right before word `i`, and where it starts: the longest run of words there
    /// that reads as one.
    pub fn before(t: &[String], i: usize) -> Option<(f64, usize)> {
        let mut end = i.min(t.len());
        while end > 0 && FILLER.contains(&t[end - 1].as_str()) {
            end -= 1;
        }
        let (n, mut start) = (end.saturating_sub(9)..end).find_map(|s| number(&t[s..end]).map(|n| (n, s)))?;
        // "A good two hours", "another three days".
        if start >= 2 && FILLER.contains(&t[start - 1].as_str()) && is_a(&t[start - 2]) {
            start -= 2;
        }
        if start >= 1 && t[start - 1] == "another" {
            start -= 1;
        }
        Some((n, start))
    }

    /// A length of time read from words: "two hours and thirty minutes", "an hour and a half".
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Length {
        pub minutes: f64,
        /// Whether a number was said with it. "Hours later" has none and counts as one.
        pub counted: bool,
        /// Its first word, and the one after its last.
        pub start: usize,
        pub end: usize,
    }

    /// The length of time whose first unit is word `i`; `unit` says how many minutes a unit word is.
    pub fn length(t: &[String], i: usize, unit: &dyn Fn(&str) -> Option<i64>) -> Option<Length> {
        let mut last = unit(t.get(i)?)? as f64;
        let said = before(t, i);
        let mut out = Length { minutes: said.map_or(1.0, |s| s.0) * last, counted: said.is_some(), start: said.map_or(i, |s| s.1), end: i + 1 };
        loop {
            let rest = &t[out.end..];
            if matches!(rest, [a, b, c, after @ ..] if a == "and" && b == "a" && c == "half" && !after.first().is_some_and(|w| unit(w).is_some())) {
                out.minutes += last / 2.0;
                out.end += 3;
                return Some(out);
            }
            // Smaller units after it are part of it, when they have a number of their own.
            let from = out.end + usize::from(rest.first().is_some_and(|w| w == "and"));
            let more = (from + 1..t.len().min(from + 8)).find_map(|j| {
                let u = unit(&t[j])? as f64;
                let (n, start) = before(t, j)?;
                (start == from && u < last).then_some((n, u, j + 1))
            });
            let Some((n, u, end)) = more else { return Some(out) };
            out.minutes += n * u;
            out.end = end;
            last = u;
        }
    }

    /// One form for a thing's singular and plural: "torches" and "torch", "knives" and "knife".
    fn stem(w: &str) -> String {
        let cut = |end: &str, put: &str| w.strip_suffix(end).filter(|s| s.len() >= 2).map(|s| format!("{s}{put}"));
        match w {
            "staves" | "staffs" => "staff".into(),
            "feet" => "foot".into(),
            "teeth" => "tooth".into(),
            _ => ["ches", "shes", "xes", "sses"]
                .iter()
                .find_map(|e| cut(e, &e[..e.len() - 2]))
                .or_else(|| ["knives", "loaves", "leaves", "scarves", "wolves", "halves"].contains(&w).then(|| w[..w.len() - 3].to_string() + "f"))
                .or_else(|| w.strip_suffix("ies").filter(|s| s.len() >= 3).map(|s| format!("{s}y")))
                .or_else(|| (!w.ends_with("ss") && !w.ends_with("us")).then(|| cut("s", "")).flatten())
                .unwrap_or_else(|| if w == "knife" { "knif".into() } else { w.into() }),
        }
    }

    /// Things there's no single one of: "the bread" is all of it, however many it's counted as.
    const MASS: [&str; 34] = [
        "ale",
        "ammo",
        "ammunition",
        "beer",
        "bread",
        "cash",
        "cheese",
        "cloth",
        "clothing",
        "coal",
        "dust",
        "equipment",
        "flour",
        "food",
        "firewood",
        "fish",
        "gear",
        "grain",
        "hay",
        "iron",
        "jerky",
        "leather",
        "loot",
        "meat",
        "oil",
        "ore",
        "powder",
        "rice",
        "rope",
        "salt",
        "timber",
        "water",
        "wine",
        "wood",
    ];

    const MEASURES: [&str; 32] = [
        "bag",
        "barrel",
        "bottle",
        "bowl",
        "box",
        "bundle",
        "coil",
        "crate",
        "cup",
        "flask",
        "glass",
        "handful",
        "jar",
        "jug",
        "keg",
        "loaf",
        "mug",
        "pack",
        "piece",
        "pint",
        "plate",
        "pot",
        "pouch",
        "roll",
        "sack",
        "skin",
        "slice",
        "strip",
        "tankard",
        "tin",
        "vial",
        "waterskin",
    ];

    /// What words say about how many of something.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Said {
        Count(i64),
        /// Every one: "all my arrows", "the arrows".
        All,
        /// The words never speak of it.
        Nothing,
    }

    /// A number that is all a taking or handing over says: "buy one", "give her two", "grab a few and
    /// go". One with a thing after it ("buy two ales") is about that thing.
    fn bare(t: &[String]) -> Option<f64> {
        const DEALS: [&str; 24] = [
            "buy",
            "buys",
            "purchase",
            "purchases",
            "take",
            "takes",
            "grab",
            "grabs",
            "get",
            "gets",
            "steal",
            "steals",
            "sell",
            "sells",
            "give",
            "gives",
            "hand",
            "hands",
            "drop",
            "drops",
            "leave",
            "leaves",
            "pocket",
            "pockets",
        ];
        const AFTER: [&str; 18] =
            ["and", "then", "for", "from", "with", "to", "before", "off", "please", "more", "at", "as", "so", "but", "on", "in", "while", "back"];
        (1..t.len()).find_map(|i| {
            let verb = i - usize::from(i >= 2 && matches!(t[i - 1].as_str(), "him" | "her" | "them" | "me" | "back"));
            if !DEALS.contains(&t[verb - 1].as_str()) {
                return None;
            }
            (i + 1..=t.len().min(i + 5)).rev().find_map(|e| {
                let ends = t.get(e).is_none_or(|w| AFTER.contains(&w.as_str()));
                (ends && !(e == i + 1 && is_a(&t[i]))).then(|| number(&t[i..e])).flatten()
            })
        })
    }

    /// How many of `name` the words say, out of `have`: "two of the healing potions", "half my
    /// arrows", "a torch".
    pub fn how_many(text: &str, name: &str, have: i64) -> Said {
        let lower = text.to_lowercase();
        let t = tokens(text);
        let named = tokens(name);
        let head = named.iter().position(|w| w == "of").filter(|at| *at > 0).map_or(named.last(), |at| named.get(at - 1)).map(|w| stem(w));
        let Some(head) = head else { return Said::Nothing };
        let at = |i: usize| t.get(i).map_or("", String::as_str);
        let determiner = |w: &str| matches!(w, "the" | "my" | "his" | "her" | "their" | "our" | "your" | "its" | "these" | "those" | "this" | "that");
        let count = |i: usize| -> Option<i64> {
            let (n, start) = before(&t, i)?;
            // "A two-handed sword" is one sword.
            if i > 0 && t.get(i).is_some() && lower.contains(&format!("{}-{}", t[i - 1], t[i])) {
                return None;
            }
            if n < 1.0 {
                // Half a loaf is one loaf broken; half the arrows is half of them.
                return Some(if t[start..i].iter().any(|w| is_a(w)) { 1 } else { (have as f64 * n).ceil() as i64 });
            }
            Some(n.round() as i64)
        };
        let (mut one, mut all) = (false, false);
        for k in 0..t.len() {
            if stem(&t[k]) != head {
                continue;
            }
            let plural = t[k] != head && t[k].ends_with('s');
            // Back over the rest of its name, then over a word or two describing it.
            let mut j = k;
            while j > 0 && named.contains(&t[j - 1]) && !is_number(at(j - 1)) {
                j -= 1;
            }
            if j >= 2 && at(j - 1) == "of" && MEASURES.contains(&stem(at(j - 2)).as_str()) {
                j -= 2;
            }
            let mut found = None;
            for back in 0..=2 {
                if j < back
                    || (back > 0
                        && (determiner(at(j - back)) || matches!(at(j - back), "of" | "to" | "and" | "for" | "with" | "from" | "at" | "then")))
                {
                    break;
                }
                let here = j - back;
                found = count(here).filter(|n| *n > 1 || !plural);
                // "Two of the arrows", "half my arrows", "both the potions".
                if found.is_none() && here >= 1 && determiner(at(here - 1)) {
                    let of = here - 1;
                    let from = if of >= 1 && at(of - 1) == "of" { of - 1 } else { of };
                    found = if from < of || of >= 1 && at(of - 1) == "half" { count(from) } else { None };
                    if found.is_none() && of >= 1 && at(of - 1) == "both" {
                        found = Some(2);
                    }
                }
                if found.is_none() && here >= 1 && at(here - 1) == "both" {
                    found = Some(2);
                }
                if found.is_some() {
                    break;
                }
            }
            if let Some(n) = found.filter(|n| *n >= 1) {
                return Said::Count(n.min(have.max(1)));
            }
            if plural || MASS.contains(&head.as_str()) { all = true } else { one = true }
        }
        // "Three of them".
        for i in 1..t.len() {
            if at(i) == "of"
                && matches!(at(i + 1), "them" | "these" | "those")
                && let Some(n) = count(i).filter(|n| *n >= 1)
            {
                return Said::Count(n.min(have.max(1)));
            }
        }
        // "I look over her torches and buy one": the number stands for what was just named.
        if (one || all)
            && let Some(n) = bare(&t).filter(|n| *n >= 1.0)
        {
            return Said::Count((n.round() as i64).min(have.max(1)));
        }
        all |= (0..t.len()).any(|i| match at(i) {
            "everything" => true,
            "all" => matches!(at(i + 1), "" | "of" | "them" | "the"),
            _ => false,
        });
        if all {
            Said::All
        } else if one {
            Said::Count(1)
        } else {
            Said::Nothing
        }
    }
}

pub(crate) mod economy {
    //! Money that makes sense. Every price starts from a base value (what it costs in an ordinary
    //! town) and is scaled by where you are: how rich the place is, how big, how much of the thing
    //! is around, how badly people want it. A night at an inn in a destitute hamlet and in an
    //! opulent capital can differ by more than 100 times.
    //!
    //! Vendors are people. Greedy ones mark up, dishonest ones in poor towns try to scam, and the
    //! player only catches it with a good eye. All money moves through a double entry ledger, so
    //! properties, businesses and whole cities can be owned and earn or bleed money over time.

    use rusqlite::{OptionalExtension, params};
    use serde::Serialize;

    use crate::npc::referee::Referee;
    use crate::world::{Result, World, err};

    pub const WEALTH: [&str; 7] = ["destitute", "poor", "modest", "comfortable", "wealthy", "rich", "opulent"];
    const WEALTH_LEVEL: [f64; 7] = [0.35, 0.6, 1.0, 1.6, 3.0, 7.0, 20.0];
    const SIZE_LEVEL: [f64; 6] = [0.8, 0.9, 1.0, 1.3, 1.8, 3.0];

    /// The account money comes from and goes to when it enters or leaves the economy.
    pub const WORLD_ACCOUNT: i64 = 0;

    /// How strongly a category follows the local cost of living. Rooms and meals follow it fully,
    /// a sword far less (it's made somewhere and carried in).
    fn wealth_sensitivity(category: &str) -> f64 {
        match category {
            "lodging" | "food" | "drink" | "service" | "labor" | "property" => 1.0,
            "luxury" | "magic" => 0.8,
            "clothing" | "tools" | "animals" => 0.6,
            "weapons" | "armor" => 0.5,
            "materials" => 0.4,
            _ => 0.6,
        }
    }

    /// Big cities charge extra for things that need space and staff.
    fn size_sensitivity(category: &str) -> f64 {
        match category {
            "lodging" | "food" | "drink" | "service" | "property" => 1.0,
            _ => 0.3,
        }
    }

    /// Masterwork costs about 4x ordinary, junk about a quarter.
    fn quality_factor(quality: i32) -> f64 {
        2f64.powf((quality.clamp(0, 100) as f64 - 50.0) / 25.0)
    }

    #[derive(Clone, Copy, Debug, Serialize)]
    pub struct Settlement {
        pub location_id: i64,
        pub wealth: usize,
        pub size: usize,
        pub prosperity: f64,
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct Quote {
        /// What it's really worth here.
        pub fair: i64,
        /// What the vendor asks.
        pub asked: i64,
        pub scam: bool,
        /// The player caught the inflated price.
        pub noticed: bool,
    }

    impl World {
        pub fn add_settlement(&self, location: i64, wealth: usize, size: usize) -> Result<()> {
            self.db
                .execute(
                    "INSERT OR REPLACE INTO settlements (location_id, wealth, size) VALUES (?1, ?2, ?3)",
                    params![location, wealth.min(6) as i64, size.min(5) as i64],
                )
                .map(|_| ())
                .map_err(err)
        }

        /// The settlement a place belongs to (a shop belongs to its town): the place itself or the
        /// nearest place above it that is one. One query up the whole chain, which also can't loop
        /// forever should a save ever hold a place that is its own ancestor.
        pub fn settlement_of(&self, location: i64) -> Result<Option<Settlement>> {
            self.db
                .query_row(
                    "WITH RECURSIVE up(id, depth) AS (
                     SELECT ?1, 0
                     UNION ALL
                     SELECT l.parent_id, up.depth + 1 FROM locations l JOIN up ON l.id = up.id WHERE l.parent_id IS NOT NULL AND up.depth < 32
                 )
                 SELECT s.location_id, s.wealth, s.size, s.prosperity FROM up JOIN settlements s ON s.location_id = up.id ORDER BY up.depth LIMIT 1",
                    params![location],
                    |r| {
                        Ok(Settlement {
                            location_id: r.get(0)?,
                            wealth: r.get::<_, i64>(1)? as usize,
                            size: r.get::<_, i64>(2)? as usize,
                            prosperity: r.get(3)?,
                        })
                    },
                )
                .optional()
                .map_err(err)
        }

        pub fn set_market(&self, location: i64, category: &str, supply: f64, demand: f64) -> Result<()> {
            self.db
                .execute(
                    "INSERT OR REPLACE INTO market (location_id, category, supply, demand) VALUES (?1, ?2, ?3, ?4)",
                    params![location, category, supply, demand],
                )
                .map(|_| ())
                .map_err(err)
        }

        /// The multiplier on base value for a category at a place.
        pub fn price_level(&self, location: i64, category: &str) -> Result<f64> {
            // Out in the wilds there's no market; treat it like a poor hamlet.
            let s = self.settlement_of(location)?.unwrap_or(Settlement { location_id: location, wealth: 1, size: 0, prosperity: 1.0 });
            let ws = wealth_sensitivity(category);
            let mut level =
                WEALTH_LEVEL[s.wealth.min(6)].powf(ws) * SIZE_LEVEL[s.size.min(5)].powf(size_sensitivity(category)) * s.prosperity.powf(ws);
            let market: Option<(f64, f64)> = self
                .db
                .query_row("SELECT supply, demand FROM market WHERE location_id = ?1 AND category = ?2", params![s.location_id, category], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()
                .map_err(err)?;
            if let Some((supply, demand)) = market {
                level *= (demand.max(0.05) / supply.max(0.05)).powf(0.7);
            }
            Ok(level)
        }

        pub fn fair_price(&self, location: i64, category: &str, base_value: i64, quality: i32) -> Result<i64> {
            Ok(((base_value as f64) * self.price_level(location, category)? * quality_factor(quality)).round().max(1.0) as i64)
        }

        /// `fair_price` for many things at one place, given as (category, base value, quality):
        /// each category's price level is worked out once, not once per thing.
        pub fn fair_prices(&self, location: i64, things: &[(&str, i64, i32)]) -> Result<Vec<i64>> {
            let mut levels: Vec<(&str, f64)> = Vec::new();
            let mut out = Vec::with_capacity(things.len());
            for &(category, base_value, quality) in things {
                let level = match levels.iter().find(|l| l.0 == category) {
                    Some(l) => l.1,
                    None => {
                        let l = self.price_level(location, category)?;
                        levels.push((category, l));
                        l
                    }
                };
                out.push(((base_value as f64) * level * quality_factor(quality)).round().max(1.0) as i64);
            }
            Ok(out)
        }

        /// What a vendor asks. Greed marks up; a dishonest vendor in a poor town will often try a
        /// scam, and the player only notices with a good enough eye.
        pub fn quote(
            &self,
            referee: &mut Referee,
            location: i64,
            vendor: Option<i64>,
            category: &str,
            base_value: i64,
            quality: i32,
            buyer_eye: f64,
        ) -> Result<Quote> {
            let fair = self.fair_price(location, category, base_value, quality)?;
            let (honesty, greed, wits) = match vendor {
            Some(v) => self
                .db
                .query_row(
                    "SELECT COALESCE(m.honesty, 50), COALESCE(m.greed, 50), e.wits FROM entities e LEFT JOIN npc_minds m ON m.entity_id = e.id WHERE e.id = ?1",
                    params![v],
                    |r| Ok((r.get::<_, i64>(0)? as f64, r.get::<_, i64>(1)? as f64, r.get::<_, i64>(2)? as f64)),
                )
                .optional()
                .map_err(err)?
                .unwrap_or((50.0, 50.0, 0.0)),
            None => (50.0, 50.0, 0.0),
        };
            let wealth = self.settlement_of(location)?.map(|s| s.wealth).unwrap_or(1);
            let poverty = (2.0 - wealth as f64).max(0.0) / 2.0;
            let markup = 1.0 + greed / 400.0;
            let scam_chance = ((100.0 - honesty) / 100.0).powf(1.5) * (0.15 + 0.85 * poverty);
            // The same seller asks the same for the same thing all day: three asks for a bed once got
            // 56, 55 and 57 copper (playtest 3). Their dice for it are fixed per day; whether the
            // buyer spots a scam is still their own roll.
            let mut fixed = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (location, vendor, category, base_value, quality, self.now()?.div_euclid(crate::world::clock::DAY)).hash(&mut h);
                Referee::seeded(h.finish())
            };
            let scam = fixed.happens(scam_chance);
            let mut asked = fair as f64 * markup * fixed.variance(0.1);
            let mut noticed = false;
            if scam {
                asked *= 1.5 + fixed.unit() * 2.5;
                noticed = referee.check(buyer_eye, 8.0 + wits).degree.succeeded();
            }
            Ok(Quote { fair, asked: asked.round().max(1.0) as i64, scam, noticed })
        }

        /* Ledger */

        pub fn open_account(&self, owner_kind: &str, owner_id: Option<i64>, name: &str) -> Result<i64> {
            self.db
                .execute("INSERT INTO accounts (owner_kind, owner_id, name) VALUES (?1, ?2, ?3)", params![owner_kind, owner_id, name])
                .map_err(err)?;
            Ok(self.db.last_insert_rowid())
        }

        /// Someone's purse, opened the first time it's needed.
        pub fn purse(&self, entity: i64) -> Result<i64> {
            let found: Option<i64> = self
                .db
                .query_row("SELECT id FROM accounts WHERE owner_kind = 'entity' AND owner_id = ?1 ORDER BY id LIMIT 1", params![entity], |r| r.get(0))
                .optional()
                .map_err(err)?;
            match found {
                Some(id) => Ok(id),
                None => self.open_account("entity", Some(entity), "Purse"),
            }
        }

        pub fn balance(&self, account: i64) -> Result<i64> {
            self.db
            .query_row(
                "SELECT COALESCE((SELECT SUM(amount) FROM ledger WHERE to_account = ?1), 0) - COALESCE((SELECT SUM(amount) FROM ledger WHERE from_account = ?1), 0)",
                params![account],
                |r| r.get(0),
            )
            .map_err(err)
        }

        /// Moves money. Nobody but the world can spend what they don't have.
        pub fn transfer(&self, from: i64, to: i64, amount: i64, memo: &str) -> Result<()> {
            if amount <= 0 {
                return Err("amount must be positive".into());
            }
            if from != WORLD_ACCOUNT && self.balance(from)? < amount {
                return Err("not enough money".into());
            }
            self.db
                .execute(
                    "INSERT INTO ledger (at, turn, from_account, to_account, amount, memo) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![self.now()?, self.turn, from, to, amount, memo],
                )
                .map(|_| ())
                .map_err(err)
        }

        /// A property, business, ship or whole settlement, with its own account for income and upkeep.
        pub fn add_holding(
            &self,
            kind: &str,
            name: &str,
            location: Option<i64>,
            owner: Option<i64>,
            value: i64,
            income: i64,
            upkeep: i64,
        ) -> Result<i64> {
            let account = self.open_account("holding", None, name)?;
            self.db
            .execute(
                "INSERT INTO holdings (kind, name, location_id, owner_id, account_id, value, income, upkeep) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![kind, name, location, owner, account, value, income, upkeep],
            )
            .map_err(err)?;
            let id = self.db.last_insert_rowid();
            self.db.execute("UPDATE accounts SET owner_id = ?2 WHERE id = ?1", params![account, id]).map_err(err)?;
            Ok(id)
        }

        /// The story's coins as [name, value in base units] pairs, biggest first (gold, silver and
        /// copper unless the card set its own).
        pub(crate) fn coins(&self) -> Result<Vec<(String, i64)>> {
            Ok(self
                .meta("currency")?
                .and_then(|j| serde_json::from_str(&j).ok())
                .unwrap_or_else(|| vec![("gold".into(), 10_000), ("silver".into(), 100), ("copper".into(), 1)]))
        }

        /// What the story's Codex says something costs ("a bowl of stew is 3 coppers at the Half
        /// Tide"): the amount nearest a mention of the thing's last word, in base units. The card is
        /// the truth the story is told from, so a stated price beats the engine's own. Playtest 4's
        /// narrator quoted the Codex's 3 coppers while the engine charged 26.
        pub fn codex_price(&self, thing: &str) -> Result<Option<i64>> {
            let coins = self.coins()?;
            let stem = |w: &str| w.trim_end_matches('s').to_string();
            let Some(head) = crate::world::build::simplify(thing).split(' ').rfind(|w| w.len() >= 3).map(stem) else { return Ok(None) };
            let descriptions: Vec<String> = {
                let mut stmt = self.db.prepare("SELECT description FROM codex").map_err(err)?;
                let rows = stmt.query_map([], |r| r.get(0)).map_err(err)?;
                rows.filter_map(|r| r.ok()).collect()
            };
            for d in descriptions {
                let lower = d.to_lowercase();
                // Most entries never mention the thing at all: skip them before splitting them up.
                if !lower.contains(head.as_str()) {
                    continue;
                }
                for sentence in lower.split(['.', ';', '!', '?', '\n']) {
                    let tokens = crate::world::amounts::tokens(sentence);
                    let Some(at) = tokens.iter().position(|t| stem(t) == head) else { continue };
                    let mut best: Option<(usize, i64)> = None;
                    for i in 1..tokens.len() {
                        let Some(amount) = crate::world::holdings::coins_at(&tokens, i, &coins) else { continue };
                        let far = at.abs_diff(i);
                        if best.is_none_or(|(d, _)| far < d) {
                            best = Some((far, amount));
                        }
                    }
                    if let Some((_, amount)) = best.filter(|(far, _)| *far <= 8) {
                        return Ok(Some(amount));
                    }
                }
            }
            Ok(None)
        }

        /// "3 gold, 12 silver" using the story's coins.
        pub fn money(&self, amount: i64) -> Result<String> {
            let coins = self.coins()?;
            if amount == 0 {
                return Ok(format!("0 {}", coins.last().map(|c| c.0.as_str()).unwrap_or("coins")));
            }
            let mut left = amount.abs();
            let mut parts = Vec::new();
            for (name, value) in &coins {
                if *value > 0 && left >= *value {
                    parts.push(format!("{} {}", left / value, name));
                    left %= value;
                }
            }
            Ok(parts.join(", "))
        }

        /// The narrator's <lore> line on what the story's coins are worth against each other, for
        /// a question asked out of character.
        pub fn currency_note(&self) -> Result<String> {
            let coins = self.coins()?;
            let pairs: Vec<String> =
                coins.windows(2).filter(|w| w[1].1 > 0).map(|w| format!("1 {} is {} {}", w[0].0, w[0].1 / w[1].1, w[1].0)).collect();
            Ok(format!(
                "<lore>Coins: {}.</lore>",
                if pairs.is_empty() { coins.iter().map(|c| c.0.clone()).collect::<Vec<_>>().join(", ") } else { pairs.join(", ") }
            ))
        }
    }
}

pub(crate) mod items {
    //! Things changing hands. A stack is one row with a count, so handing over part of it splits
    //! the row: "I give her two potions" once handed over all five, and selling one of six knives
    //! sold the six for the price of one.

    use rusqlite::{OptionalExtension, params};

    use crate::world::amounts::Said;
    use crate::world::{Result, World, err};

    /// Where something goes.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) enum To {
        Person(i64),
        /// A seller's stock.
        Stock(i64),
        /// Lying in a place.
        Ground(i64),
    }

    /// Stacks the engine itself took from this turn, as "turn|id,id": the narration tells of it, and
    /// reading it must not take from them again (`settled_stack`).
    const SETTLED: &str = "settled_stacks";

    /// A name for more than one of something: "loaves of bread", "torches", "arrows".
    fn plural(name: &str) -> String {
        let (head, rest) = name.find(" of ").map_or((name, ""), |i| name.split_at(i));
        let more = if head.ends_with('s') && !head.ends_with("ss") {
            head.to_string()
        } else if head.ends_with("knife") {
            format!("{}ves", &head[..head.len() - 2])
        } else if head.ends_with("loaf") {
            format!("{}ves", &head[..head.len() - 1])
        } else if ["ch", "sh", "x", "ss"].iter().any(|e| head.ends_with(e)) {
            format!("{head}es")
        } else if let Some(stem) = head.strip_suffix('y').filter(|s| !s.ends_with(['a', 'e', 'i', 'o', 'u'])) {
            format!("{stem}ies")
        } else {
            format!("{head}s")
        };
        more + rest
    }

    /// How the engine's lines name some of a stack: "the torch", "one torch", "3 torches".
    pub(crate) fn some_of(name: &str, n: i64, have: i64) -> String {
        match n {
            1 if have <= 1 => format!("the {name}"),
            1 if plural(name) == name => format!("one of the {name}"),
            1 => format!("one {name}"),
            n if n >= have => format!("all {n} {}", plural(name)),
            n => format!("{n} {}", plural(name)),
        }
    }

    impl World {
        /// Mends what older versions wrote into a save by mistake, once: things the player carries
        /// that a small tracker renamed or invented as someone in the story ("Token", three times),
        /// and the "gutting knife" of its own worked example (friend's logs, Dec 2026). A renamed
        /// thing gets its name back, and only a thing with nothing to it but a person's name goes.
        /// `told`: whether the story itself uses a word.
        pub fn mend_items(&self, told: impl Fn(&str) -> bool) -> Result<Vec<String>> {
            const MENDED: &str = "items_mended";
            const EXAMPLE: &str = "gutting knife";
            let Some(player) = self.player()? else { return Ok(Vec::new()) };
            if self.meta(MENDED)?.is_some() {
                return Ok(Vec::new());
            }
            let odd: Vec<(i64, String, String, bool)> = {
                let mut stmt = self
                    .db
                    .prepare(
                        "SELECT id, name, detail, type_id IS NULL AND category = '' AND value = 0 AND tier = 0 AND equipped = 0 AND for_sale = 0
                 FROM items WHERE owner_id = ?1 AND (lower(name) = ?2 OR name IN (SELECT name FROM entities WHERE kind IN ('npc', 'creature')))",
                    )
                    .map_err(err)?;
                let rows = stmt.query_map(params![player, EXAMPLE], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            self.untracked(|w| {
                let tx = w.tx()?;
                let mut notes = Vec::new();
                for (id, name, detail, bare) in odd {
                    let example = name.eq_ignore_ascii_case(EXAMPLE);
                    if example && told("gutting") {
                        continue;
                    }
                    // What "identify" noted down when it renamed it.
                    let was = detail.strip_prefix("First found as ").and_then(|d| d.strip_suffix('.')).filter(|d| !d.trim().is_empty() && *d != name);
                    if let Some(was) = was {
                        w.db.execute("UPDATE items SET name = ?2, detail = '' WHERE id = ?1", params![id, was]).map_err(err)?;
                        notes.push(format!("{name} is {was} again"));
                    } else if bare && example {
                        w.db.execute("UPDATE items SET name = 'knife' WHERE id = ?1", params![id]).map_err(err)?;
                        notes.push(format!("{name} is a knife"));
                    } else if bare && detail.is_empty() {
                        w.db.execute("DELETE FROM items WHERE id = ?1", params![id]).map_err(err)?;
                        notes.push(format!("{name} is a person, not a thing carried"));
                    }
                }
                w.set_meta(MENDED, "1")?;
                tx.commit().map_err(err)?;
                Ok(notes)
            })
        }

        pub(crate) fn count_of(&self, item: i64) -> Result<i64> {
            Ok(self
                .db
                .query_row("SELECT quantity FROM items WHERE id = ?1", params![item], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(err)?
                .unwrap_or(1)
                .max(1))
        }

        /// How many of a stack these words are about: everything, unless they say a number.
        pub(crate) fn asked_for(&self, item: i64, name: &str, words: &str) -> Result<(i64, i64)> {
            let have = self.count_of(item)?;
            let n = match crate::world::amounts::how_many(words, name, have) {
                Said::Count(n) => n.clamp(1, have),
                Said::All | Said::Nothing => have,
            };
            Ok((n, have))
        }

        /// Moves `n` of an item to someone or somewhere, and returns the row they're in now. Whoever
        /// takes part of a stack has it with the rest of the same thing they carry. What's picked up
        /// isn't loose loot anymore (world.rs `scavenge`), nor worn or for sale unless it's stock.
        pub(crate) fn hand_over(&self, item: i64, n: i64, to: To) -> Result<i64> {
            let have = self.count_of(item)?;
            let (owner, place, stock) = match to {
                To::Person(p) => (Some(p), None, false),
                To::Stock(p) => (Some(p), None, true),
                To::Ground(l) => (None, Some(l), false),
            };
            let part = n < have;
            if !self.turn.is_empty()
                && let Some(pid) = self.player()?
            {
                let (was, name): (Option<i64>, String) =
                    self.db.query_row("SELECT owner_id,name FROM items WHERE id=?1", [item], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                if was != owner && (was == Some(pid) || owner == Some(pid)) {
                    let action = if owner == Some(pid) {
                        "Received"
                    } else if place.is_some() {
                        "Put down"
                    } else {
                        "Handed over"
                    };
                    self.episode(pid, "item", &item.to_string(), &format!("{action} {name} × {n}"), true, None)?;
                    if !part && was == Some(pid) {
                        self.episode(pid, "prop", &item.to_string(), "clear", false, Some(self.now()?))?;
                        let mut q = self
                            .db
                            .prepare_cached(
                                "SELECT subject FROM episodes x WHERE actor=?1 AND kind='container' AND detail=?2
                        AND id=(SELECT max(id) FROM episodes WHERE actor=?1 AND kind='container' AND subject=x.subject)",
                            )
                            .map_err(err)?;
                        let contents = q
                            .query_map(params![pid, item.to_string()], |r| r.get::<_, String>(0))
                            .map_err(err)?
                            .collect::<rusqlite::Result<Vec<_>>>()
                            .map_err(err)?;
                        for key in contents {
                            self.episode(pid, "prop", &key, "clear", false, Some(self.now()?))?;
                        }
                    }
                }
            }
            let moved = if part {
                self.db.execute("UPDATE items SET quantity = quantity - ?2 WHERE id = ?1", params![item, n]).map_err(err)?;
                self.db
                .execute(
                    "INSERT INTO items (type_id, name, owner_id, location_id, quantity, quality, concealment, category, value, tier, for_sale, detail)
                     SELECT type_id, name, ?2, ?3, ?4, quality, concealment, category, value, tier, ?5, detail FROM items WHERE id = ?1",
                    params![item, owner, place, n, stock],
                )
                .map_err(err)?;
                self.db.last_insert_rowid()
            } else {
                self.db
                    .execute(
                        "UPDATE items SET owner_id = ?2, location_id = ?3, equipped = 0, for_sale = ?4, dropped_at = NULL WHERE id = ?1",
                        params![item, owner, place, stock],
                    )
                    .map_err(err)?;
                item
            };
            let Some(owner) = owner else { return Ok(moved) };
            let same: Option<(i64, i64)> = self
            .db
            .query_row(
                "SELECT o.id, o.quantity FROM items o JOIN items i ON i.id = ?1 WHERE o.owner_id = ?2 AND o.id <> i.id AND o.equipped = 0 AND o.for_sale = i.for_sale AND o.name = i.name
                 AND o.type_id IS i.type_id AND o.quality = i.quality AND o.category = i.category AND o.value = i.value AND o.tier = i.tier AND o.detail = i.detail ORDER BY o.id LIMIT 1",
                params![moved, owner],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
            // Two single swords stay two swords, each to wear or sell on its own.
            let Some((into, _)) = same.filter(|(_, more)| part || n > 1 || *more > 1) else { return Ok(moved) };
            self.db.execute("UPDATE items SET quantity = quantity + ?2 WHERE id = ?1", params![into, n]).map_err(err)?;
            self.db.execute("DELETE FROM items WHERE id = ?1", params![moved]).map_err(err)?;
            Ok(into)
        }

        /// Notes that the engine took from this stack on this turn, when some of it is left.
        pub(crate) fn settle_stack(&self, item: i64) -> Result<()> {
            let kept = self
                .meta(SETTLED)?
                .and_then(|v| v.split_once('|').filter(|(t, _)| *t == self.turn).map(|(_, ids)| format!("{ids},")))
                .unwrap_or_default();
            self.set_meta(SETTLED, &format!("{}|{kept}{item}", self.turn))
        }

        /// Whether the engine already took from this stack on the turn being told now.
        pub(crate) fn settled_stack(&self, item: i64) -> Result<bool> {
            let Some(turn) = self.meta("resolved_turn")?.filter(|t| !t.is_empty()) else { return Ok(false) };
            let id = item.to_string();
            Ok(self.meta(SETTLED)?.is_some_and(|v| v.split_once('|').is_some_and(|(t, ids)| t == turn && ids.split(',').any(|i| i == id))))
        }
    }
}

pub(crate) mod crafting {
    //! Making things: real materials, real tools, real time.
    //!
    //! - What's being made comes from the player's words (a spear, a healing salve, a stew), and so
    //!   does how good they're aiming for. Each kind of thing needs its own stuff: metal, wood and
    //!   cloth for gear (materials), herbs for medicine, food to cook. Enough of it, by worth, is
    //!   used up from what they carry; without it, nothing gets made.
    //! - Without tools (carried, or a forge, workshop or kitchen here) it's much harder.
    //! - It takes hours, more for finer work. The skill check decides how good it comes out; a bad
    //!   failure wastes the materials. Repairs mend something carried, for less material.
    //! - Magic things need someone who actually knows magic.

    use rusqlite::params;

    use crate::npc::growth;
    use crate::npc::referee::{Degree, Referee};
    use crate::world::clock;
    use crate::world::{Result, World, err};

    /// What kind of thing some words describe, for crafting.
    const MAKES: [(&[&str], &str); 9] = [
        (
            &["sword", "spear", "knife", "dagger", "axe", "bow", "arrow", "mace", "club", "blade", "hammer of war", "crossbow", "bolts", "javelin"],
            "weapons",
        ),
        (&["armor", "armour", "shield", "helm", "helmet", "mail", "gambeson", "brigandine", "gauntlet", "bracer"], "armor"),
        (&["potion", "salve", "poultice", "remedy", "antidote", "bandage", "tonic", "medicine", "draught", "elixir"], "medicine"),
        (&["stew", "bread", "meal", "roast", "soup", "pie", "cook", "rations", "jerky", "porridge"], "food"),
        (&["brew", "ale", "beer", "tea", "wine", "mead"], "drink"),
        (&["cloak", "coat", "boots", "dress", "shirt", "clothes", "gloves", "hat", "robe", "trousers"], "clothing"),
        (&["enchant", "rune", "charm", "talisman", "scroll", "amulet", "wand", "focus"], "magic"),
        (&["ring", "necklace", "jewel", "carving", "painting", "figurine", "bracelet"], "luxury"),
        (&["rope", "lockpick", "tool", "net", "trap", "lantern", "bucket", "chest", "box", "ladder", "cart", "raft", "torch"], "tools"),
    ];

    pub fn makes(words: &str) -> &'static str {
        MAKES.iter().find(|(keys, _)| crate::npc::words::any(words, keys)).map(|(_, c)| *c).unwrap_or("tools")
    }

    /// The stuff each kind of thing is made from.
    fn inputs(category: &str) -> &'static [&'static str] {
        match category {
            "medicine" => &["medicine", "materials"],
            "food" => &["food"],
            "drink" => &["food", "drink"],
            "magic" => &["magic", "materials", "luxury"],
            _ => &["materials"],
        }
    }

    fn hours_for(category: &str) -> f64 {
        match category {
            "weapons" => 8.0,
            "armor" => 12.0,
            "clothing" => 6.0,
            "medicine" => 2.0,
            "food" => 1.0,
            "drink" => 2.0,
            "magic" => 10.0,
            "luxury" => 8.0,
            _ => 4.0,
        }
    }

    /// The name of what's made, from the player's words, without the verb.
    fn product_name(words: &str) -> String {
        let w = words.trim();
        let lower = w.to_lowercase();
        let verbs = [
            "make ", "craft ", "forge ", "brew ", "cook ", "build ", "sew ", "carve ", "mix ", "prepare ", "fashion ", "whittle ", "repair ",
            "mend ", "fix ",
        ];
        let start = verbs.iter().filter_map(|v| lower.find(v).map(|i| i + v.len())).min().unwrap_or(0);
        // The offset is found in the lowercased text; a letter whose lowercase is longer or shorter
        // (a Turkish dotted I) would put it somewhere else in the original, so it's cut from that.
        let from = if lower.len() == w.len() { w } else { lower.as_str() };
        let name: String = from.get(start..).unwrap_or("").split([',', '.', ';']).next().unwrap_or("").trim().chars().take(40).collect();
        if name.is_empty() { "something".into() } else { name }
    }

    const QUALITY: [(&str, i32, f64, f64); 4] =
        [("crude", 25, -2.0, 0.6), ("ordinary", 50, 0.0, 1.0), ("fine", 75, 3.0, 1.5), ("masterwork", 95, 6.0, 2.5)];

    impl World {
        /// The player makes or repairs something.
        pub fn craft(
            &self,
            referee: &mut Referee,
            key: &str,
            pid: i64,
            pname: &str,
            here: i64,
            words: &str,
            with: Option<(i64, String)>,
            ability: f64,
            foes: bool,
        ) -> Result<Vec<String>> {
            if foes {
                return Ok(vec![format!("{pname} can't settle down to make anything with enemies at hand.")]);
            }
            use crate::npc::words::any;
            let repairing = any(words, &["repair", "mend", "fix", "patch", "sharpen"]) && with.is_some();
            let category = match &with {
                Some((id, _)) if repairing => self.item_price_basis(*id)?.0,
                _ => makes(words).to_string(),
            };
            let aim = if any(words, &["masterwork", "masterpiece"]) {
                3
            } else if any(words, &["fine", "quality", "best", "excellent", "sturdy", "well made"]) {
                2
            } else if any(words, &["crude", "rough", "quick", "makeshift", "simple"]) {
                0
            } else {
                1
            };
            let skill = match category.as_str() {
                "medicine" => "medicine",
                "magic" => "magic",
                _ => "crafting",
            };
            if category == "magic" && self.skill_rank(pid, "magic")? < 2 {
                return Ok(vec![format!(
                    "{pname} tries to make something with magic in it, but doesn't know how magic works well enough to bind it into anything."
                )]);
            }
            // Materials, by worth, from what they carry.
            let base = crate::world::build::base_value(&category, "ordinary") as f64 * QUALITY[aim].3;
            let needed = (base * if repairing { 0.2 } else { 0.4 }).round().max(1.0) as i64;
            let mut stock: Vec<(i64, String, i64, i64)> = Vec::new();
            for c in inputs(&category) {
                let mut stmt = self
                .db
                .prepare("SELECT i.id, i.name, i.quantity, MAX(1, COALESCE(t.base_value, i.value)) FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND COALESCE(t.category, i.category) = ?2 AND i.equipped = 0 ORDER BY i.id")
                .map_err(err)?;
                let rows = stmt.query_map(params![pid, c], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?;
                for row in rows {
                    let row = row.map_err(err)?;
                    if Some(row.0) != with.as_ref().map(|w| w.0) {
                        stock.push(row);
                    }
                }
            }
            let have: i64 = stock.iter().map(|s| s.2 * s.3).sum();
            let what = match &with {
                Some((_, n)) if repairing => format!("the {n}"),
                _ => product_name(words),
            };
            if have < needed {
                let kinds = inputs(&category).join(" or ");
                return Ok(vec![format!(
                    "{pname} sets out to {} {what}, but doesn't have enough to make it from ({kinds}).",
                    if repairing { "repair" } else { "make" }
                )]);
            }
            // Tools: carried, or a proper place to work.
            let has_tools: bool = self
            .db
            .query_row("SELECT COUNT(*) > 0 FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND COALESCE(t.category, i.category) = 'tools'", params![pid], |r| r.get(0))
            .map_err(err)?;
            let place: String =
                self.db.query_row("SELECT lower(name || ' ' || summary) FROM locations WHERE id = ?1", params![here], |r| r.get(0)).map_err(err)?;
            let workshop = ["forge", "smithy", "workshop", "kitchen", "laboratory", "alchem", "workbench", "apothecar", "tannery", "bakery"]
                .iter()
                .any(|w| place.contains(w));
            let tools = has_tools || workshop;
            let difficulty = 5.0 + QUALITY[aim].2 + if tools { 0.0 } else { 3.0 } + if repairing { -1.0 } else { 0.0 };
            let rank = self.effective_rank(pid, skill)?;
            let score = ability + growth::rank_bonus(rank);
            let c = self.check_once(referee, key, score, difficulty)?;
            let minutes = (hours_for(&category) * if repairing { 0.4 } else { 1.0 } * QUALITY[aim].3.max(1.0) * 60.0).round() as i64;
            // Materials go in whatever comes out; a bad failure wastes them.
            let use_up = if c.degree == Degree::Failure { needed / 2 } else { needed };
            let mut left = use_up;
            for (id, _, qty, value) in &stock {
                if left <= 0 {
                    break;
                }
                let take = ((left as f64 / *value as f64).ceil() as i64).min(*qty);
                if take >= *qty {
                    self.db.execute("DELETE FROM items WHERE id = ?1", params![id]).map_err(err)?;
                } else {
                    self.db.execute("UPDATE items SET quantity = quantity - ?2 WHERE id = ?1", params![id, take]).map_err(err)?;
                }
                left -= take * value;
            }
            self.exert(pid, (minutes as f64 / 60.0 * 4.0).round() as i32)?;
            let t = self.advance(minutes)?;
            self.set_meta("rested", "1")?;
            let span = if minutes >= 60 { format!("{} hours", (minutes as f64 / 60.0).round()) } else { format!("{minutes} minutes") };
            let tier = |q: usize| [1, 2, 3, 4][q.min(3)];
            let outcome = match c.degree {
                Degree::CriticalSuccess => Some((aim + 1).min(3)),
                Degree::Success => Some(aim),
                Degree::Partial => Some(aim.saturating_sub(1)),
                Degree::Failure if aim > 0 && !repairing => Some(0),
                _ => None,
            };
            let mut line = format!(
                "{pname} works at {} {what} for {span}, until {}{}: ",
                if repairing { "repairing" } else { "making" },
                clock::describe(t),
                if tools { "" } else { ", without proper tools" }
            );
            match outcome {
                Some(q) if repairing => {
                    let (id, _) = with.unwrap_or_default();
                    self.db.execute("UPDATE items SET quality = MAX(quality, ?2) WHERE id = ?1", params![id, QUALITY[q].1]).map_err(err)?;
                    line += &format!("it's mended, now {}.", QUALITY[q].0);
                }
                Some(q) => {
                    let gear = matches!(category.as_str(), "weapons" | "armor");
                    self.db
                        .execute(
                            "INSERT INTO items (name, owner_id, category, value, quality, tier) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![
                                what,
                                pid,
                                category,
                                crate::world::build::base_value(&category, "ordinary"),
                                QUALITY[q].1,
                                if gear { tier(q) } else { 0 }
                            ],
                        )
                        .map_err(err)?;
                    line += &format!("it comes out {}.", QUALITY[q].0);
                    // The tracker mustn't hand over a second one when the narration shows it made.
                    let made = match self.meta("made")? {
                        Some(m) if self.meta("made_turn")?.as_deref() == Some(self.turn.as_str()) => format!("{m}|{what}"),
                        _ => what,
                    };
                    self.set_meta("made_turn", &self.turn)?;
                    self.set_meta("made", &made)?;
                }
                None if c.degree == Degree::CriticalFailure => line += "it goes badly wrong, and the materials are ruined.",
                None => line += "it doesn't come together, and some of the materials are wasted.",
            }
            let mut lines = vec![line];
            if let Some(r) = self.practice(
                pid,
                skill,
                growth::lesson(crate::npc::referee::chance(score, difficulty)) * (minutes as f64 / 240.0).max(0.5),
                false,
                5,
            )? {
                lines.push(format!("{pname} has grown {r} at {skill}."));
            }
            Ok(lines)
        }
    }
}

pub(crate) mod errands {
    //! Errands: anyone can be sent or hired to do something somewhere else (a companion to scout
    //! the old mill, a street kid to carry a letter, a spy to watch the harbormaster).
    //!
    //! - **When it's due** is Rust's: the road there and back at walking pace (the map's real
    //!   routes), plus however long the task takes (a span the player gave, or the task's usual
    //!   time), give or take a quarter.
    //! - **How it went** is rolled when it comes due, never before: the one sent, by their strength,
    //!   body and the skill the task needs (their trade counts), against how hard it is there (the
    //!   place's danger, the sharpness of whoever they're spying on, an unknown destination).
    //!   Hired hands who don't trust the player and aren't honest may just take the money and run.
    //! - **What comes of it is real:** scouting reveals what's really at a place, spying reports
    //!   what someone is really up to, a delivered item changes hands and a message becomes what
    //!   the recipient was told, a theft moves the goods, a fight is fought blow by blow. A
    //!   disaster can get them hurt, caught or killed, and a caught spy or thief can give away who
    //!   sent them. Someone caught may be kept there, for the player to get out (npc.rs).
    //! - **The report** reaches the player when the one sent is back in front of them (companions
    //!   find the player wherever they are). Someone long overdue is noticed once.

    use rusqlite::{OptionalExtension, params};

    use crate::npc::growth;
    use crate::npc::knowledge::FactIn;
    use crate::npc::referee::{Degree, Referee};
    use crate::npc::resolve::{Harm, the};
    use crate::world::clock::{self, DAY, HOUR};
    use crate::world::{Result, World, err};

    /// Kinds of task, the words that ask for them, the skill each needs and its usual time.
    /// Guarding comes before spying, so "watch over the gate" is guarding it. Theft and violence
    /// need words that can't mean anything else ("lift the crate" or "deal with the merchant" is
    /// no crime).
    const TASKS: [(&str, &[&str], &str, i64); 9] = [
        ("guard", &["guard", "protect", "watch over", "stand watch", "keep watch", "defend"], "perception", 24 * HOUR),
        ("spy", &["spy", "watch", "shadow", "eavesdrop", "keep an eye", "follow", "find out what", "dig up"], "stealth", 24 * HOUR),
        ("scout", &["scout", "explore", "look around", "check out", "survey", "recon", "case the"], "perception", 3 * HOUR),
        ("deliver", &["deliver", "carry", "take this", "bring this", "message", "letter", "note to", "tell"], "survival", HOUR),
        ("fetch", &["fetch", "buy me", "get me", "bring me", "pick up", "purchase", "go buy", "collect"], "persuasion", 2 * HOUR),
        ("find", &["find", "search for", "track down", "locate", "look for", "hunt down"], "survival", 12 * HOUR),
        ("persuade", &["convince", "persuade", "negotiate", "talk to", "ask", "invite", "warn", "recruit"], "persuasion", 4 * HOUR),
        ("steal", &["steal", "rob", "swipe", "pickpocket", "burgle", "make off with"], "sleight of hand", 6 * HOUR),
        ("fight", &["kill", "attack", "raid", "clear out", "rough up", "beat up", "assassinate", "slay", "murder"], "melee", 2 * HOUR),
    ];

    /// The kind of task some words describe, if they describe one.
    pub fn errand_kind(words: &str) -> Option<&'static str> {
        TASKS.iter().find(|(_, keys, _, _)| crate::npc::words::any(words, keys)).map(|t| t.0)
    }

    fn task_info(kind: &str) -> (&'static str, i64) {
        TASKS.iter().find(|t| t.0 == kind).map(|t| (t.2, t.3)).unwrap_or(("perception", 6 * HOUR))
    }

    #[derive(Clone, Debug)]
    struct Errand {
        agent: i64,
        kind: String,
        task: String,
        target_loc: Option<i64>,
        target_entity: Option<i64>,
        item: Option<i64>,
        return_to: Option<i64>,
        fee: i64,
    }

    impl World {
        /// A known place whose name the words mention, the longest name first.
        pub fn place_named_in(&self, words: &str) -> Result<Option<i64>> {
            let w = crate::world::build::simplify(words);
            let mut stmt = self
                .db
                .prepare("SELECT l.id, l.name FROM locations l JOIN knowledge k ON k.subject = 'location' AND k.subject_id = l.id")
                .map_err(err)?;
            let mut rows: Vec<(i64, String)> =
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
            rows.sort_by_key(|(_, n)| std::cmp::Reverse(n.len()));
            Ok(rows
                .into_iter()
                .find(|(_, n)| {
                    let n = crate::world::build::simplify(n);
                    n.len() >= 4 && format!(" {w} ").contains(&format!(" {n} "))
                })
                .map(|(id, _)| id))
        }

        /// A known person whose name the words mention (minds::mentioned: never by a title or a
        /// small word; playtest 4 sent an errand after "Scavenger and former monk" for its "and").
        pub fn person_named_in(&self, words: &str, except: &[i64]) -> Result<Option<i64>> {
            let mut stmt = self
            .db
            .prepare("SELECT e.id, e.name FROM entities e JOIN knowledge k ON k.subject = 'entity' AND k.subject_id = e.id WHERE e.kind IN ('npc', 'group') AND e.alive = 1")
            .map_err(err)?;
            let rows: Vec<(i64, String)> =
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
            Ok(rows.into_iter().filter(|(id, _)| !except.contains(id)).find(|(_, n)| crate::npc::minds::mentioned(words, n)).map(|(id, _)| id))
        }

        /// Hours on foot from one place to another by known roads, if there's a way.
        fn walk_hours(&self, from: i64, to: i64) -> Result<Option<f64>> {
            let (a, b) = (self.area_of(from)?, self.area_of(to)?);
            if a == b {
                return Ok(Some(0.5));
            }
            Ok(self.plan_travel(a, b, crate::world::map::Method::Walk)?.map(|p| p.hours))
        }

        /// What it costs to have someone do a task: their wage for the days it takes, more for risk,
        /// plus the price of anything they're to buy.
        pub fn errand_fee(&self, here: i64, agent: i64, kind: &str, minutes: i64, danger: i32, words: &str) -> Result<i64> {
            let (skill, _) = task_info(kind);
            let days = ((minutes as f64) / DAY as f64).ceil().max(1.0);
            let wage = self.wage_of(here, agent, skill, kind == "fight" || kind == "guard")? as f64;
            let risk = 1.0 + danger.max(0) as f64 / 5.0 + if matches!(kind, "fight" | "steal" | "spy") { 0.5 } else { 0.0 };
            let goods = if kind == "fetch" {
                let cat = crate::world::build::guess_category(words).unwrap_or("other");
                self.fair_price(here, cat, crate::world::build::base_value(cat, "ordinary"), 50)? as f64
            } else {
                0.0
            };
            Ok((wage * days * risk + goods).round().max(1.0) as i64)
        }

        /// Sends someone off. `fee` is what they were paid for it (0 for a favor or a companion).
        pub fn send_errand(
            &self,
            referee: &mut Referee,
            agent: i64,
            kind: &str,
            words: &str,
            here: i64,
            target_loc: Option<i64>,
            target_entity: Option<i64>,
            item: Option<i64>,
            fee: i64,
        ) -> Result<String> {
            let now = self.now()?;
            let (_, usual) = task_info(kind);
            let task_minutes = crate::world::work::span_minutes(words, now).unwrap_or(usual).clamp(HOUR / 2, 60 * DAY);
            let place = target_loc.or(match target_entity {
                Some(e) => self.entity_location(e)?,
                None => None,
            });
            let travel = match place {
                Some(p) => self.walk_hours(here, p)?.map(|h| (h * 60.0) as i64),
                None => None,
            };
            // Somewhere they have to find first takes longer.
            let road = travel.unwrap_or(if place.is_some() || target_entity.is_some() { 12 * HOUR } else { 0 });
            let there_and_back = if kind == "guard" { road } else { road * 2 };
            let minutes = ((there_and_back + task_minutes) as f64 * (0.85 + 0.3 * referee.unit())).round() as i64;
            let due = now + minutes.max(30);
            if let Some(i) = item {
                self.db
                    .execute("UPDATE items SET owner_id = ?2, equipped = 0, location_id = NULL, dropped_at = NULL WHERE id = ?1", params![i, agent])
                    .map_err(err)?;
            }
            self.db
            .execute(
                "INSERT INTO errands (agent_id, kind, task, target_loc, target_entity, item_id, return_to, sent_at, due_at, fee) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![agent, kind, words.trim(), place, target_entity, item, here, now, due, fee],
            )
            .map_err(err)?;
            self.db.execute("UPDATE party SET status = 'away' WHERE entity_id = ?1", params![agent]).map_err(err)?;
            // Out of the scene while they're gone: where they went, or nowhere anyone can see.
            self.db.execute("UPDATE entities SET location_id = ?2 WHERE id = ?1", params![agent, place]).map_err(err)?;
            let name = self.body_name(agent)?;
            self.db
                .execute("UPDATE npc_minds SET activity = ?2 WHERE entity_id = ?1", params![agent, format!("away: {}", words.trim())])
                .map_err(err)?;
            Ok(format!("{name} sets off ({}), expected back around {}.", words.trim(), clock::describe(due)))
        }

        fn errand(&self, id: i64) -> Result<Errand> {
            self.db
                .query_row(
                    "SELECT agent_id, kind, task, target_loc, target_entity, item_id, return_to, fee FROM errands WHERE id = ?1",
                    params![id],
                    |r| {
                        Ok(Errand {
                            agent: r.get(0)?,
                            kind: r.get(1)?,
                            task: r.get(2)?,
                            target_loc: r.get(3)?,
                            target_entity: r.get(4)?,
                            item: r.get(5)?,
                            return_to: r.get(6)?,
                            fee: r.get(7)?,
                        })
                    },
                )
                .map_err(err)
        }

        /// Rolls every errand that has come due. Call with the turn set.
        pub fn resolve_errands(&self, referee: &mut Referee) -> Result<()> {
            let now = self.now()?;
            let due: Vec<i64> = {
                let mut stmt = self.db.prepare("SELECT id FROM errands WHERE status = 'out' AND due_at <= ?1 ORDER BY due_at").map_err(err)?;
                let rows = stmt.query_map(params![now], |r| r.get(0)).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for id in due {
                self.resolve_errand(referee, id)?;
            }
            self.captivity_goes_on(referee)
        }

        fn resolve_errand(&self, referee: &mut Referee, id: i64) -> Result<()> {
            let e = self.errand(id)?;
            let pid = self.player()?.unwrap_or(0);
            let pname = self.body_name(pid).unwrap_or_default();
            let agent = self.body(e.agent)?;
            if agent.health <= 0 {
                // Died out there: lost, and out of the party like anyone killed on the job below.
                self.db.execute("UPDATE errands SET status = 'lost', report = 'never came back' WHERE id = ?1", params![id]).map_err(err)?;
                self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![e.agent]).map_err(err)?;
                return Ok(());
            }
            let (skill, _) = task_info(&e.kind);
            let key = format!("errand:{id}");
            // Paid strangers who don't trust the player and aren't honest may just run.
            let member = self.member(e.agent)?.is_some();
            let (honesty, trust): (i64, i64) = self
                .db
                .query_row("SELECT honesty, trust FROM npc_minds WHERE entity_id = ?1", params![e.agent], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(err)?
                .unwrap_or((50, 0));
            if !member && e.fee > 0 && trust < 3 && honesty < 40 && self.happens_once(referee, &format!("{key}:run"), (40 - honesty) as f64 / 80.0)? {
                self.db.execute("UPDATE errands SET status = 'absconded', degree = 'critical_failure' WHERE id = ?1", params![id]).map_err(err)?;
                return Ok(());
            }
            let place = e.target_loc;
            let danger = match place {
                Some(p) => self.danger_of(p)?,
                None => 2,
            };
            let target = match e.target_entity {
                Some(t) => self.body(t).ok().filter(|b| b.health > 0),
                None => None,
            };
            let ability = (agent.tier * 3) as f64 - ((100 - agent.health.clamp(0, 100)) / 25) as f64
                + growth::rank_bonus(self.effective_rank(e.agent, skill)?)
                - crate::npc::body::fatigue_penalty(agent.stamina);
            let mut difficulty = 5.0
                + 0.7 * danger as f64
                + if place.is_none() && e.target_entity.is_none() && matches!(e.kind.as_str(), "find" | "scout") { 2.0 } else { 0.0 };
            if let Some(t) = &target {
                difficulty += match e.kind.as_str() {
                    "spy" | "steal" => t.sharp() - 4.0,
                    "persuade" => t.shrewd() - 4.0,
                    _ => 0.0,
                };
            }
            let mut report;
            let mut held = false;
            let mut degree = Degree::Success;
            if e.kind == "fight" {
                // A fight is fought, blow by blow.
                match &target {
                    None => report = "found nobody to fight".into(),
                    Some(t) => {
                        let mut won = false;
                        for _ in 0..8 {
                            let a = self.body(e.agent)?;
                            let b = self.body(t.id)?;
                            if a.health <= 5 || b.health <= 0 {
                                break;
                            }
                            let x = referee.exchange(&self.fighter(&a, 0)?, &self.fighter(&b, 0)?);
                            let them = self.harm(&b, x.harm_to_defender, true)?;
                            let us = self.harm(&a, x.harm_to_attacker, true)?;
                            if them == Harm::Dead {
                                won = true;
                                break;
                            }
                            if us == Harm::Dead {
                                break;
                            }
                        }
                        let a = self.body(e.agent)?;
                        degree = if won && a.health >= 60 {
                            Degree::Success
                        } else if won {
                            Degree::Partial
                        } else if a.health > 0 {
                            Degree::Failure
                        } else {
                            Degree::CriticalFailure
                        };
                        report = match degree {
                            Degree::Success => format!("dealt with {}: they're dead", t.name),
                            Degree::Partial => format!("killed {}, but came out of it badly hurt", t.name),
                            Degree::Failure => format!("went after {} and was beaten off", t.name),
                            _ => format!("went after {} and was killed", t.name),
                        };
                        if won {
                            let f = FactIn {
                                kind: "killing".into(),
                                summary: format!("{} killed {}.", agent.name, t.name),
                                actor: Some(e.agent),
                                victim: Some(t.id),
                                location: t_location(self, t.id),
                                juice: 4,
                                crime: true,
                            };
                            self.witnessed(&f, &[])?;
                        }
                    }
                }
            } else {
                degree = self.check_once(referee, &key, ability, difficulty)?.degree;
                let ok = degree.succeeded();
                let crit = degree == Degree::CriticalSuccess;
                report = match e.kind.as_str() {
                    "scout" => match place {
                        Some(p) if ok => {
                            let reach = if crit {
                                8
                            } else if degree == Degree::Partial {
                                2
                            } else {
                                5
                            };
                            let found = self.scout_place(p, reach)?;
                            let pn = self.location_name(p)?;
                            if found.is_empty() {
                                format!("scouted {pn} and saw nothing worth telling")
                            } else {
                                format!("scouted {pn}: {}", found.join(", "))
                            }
                        }
                        Some(p) => format!("couldn't get a proper look at {}", self.location_name(p)?),
                        None => "never found the place".into(),
                    },
                    "spy" => match &target {
                        Some(t) if ok => {
                            let (activity, intent, goals): (String, String, String) = self
                                .db
                                .query_row("SELECT doing, intent, goals FROM current_minds WHERE entity_id = ?1", params![t.id], |r| {
                                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                                })
                                .optional()
                                .map_err(err)?
                                .unwrap_or_default();
                            let mut said = vec![format!("watched {}", t.name)];
                            if !activity.is_empty() {
                                said.push(format!("they've been {activity}"));
                            }
                            if degree != Degree::Partial && !intent.is_empty() {
                                said.push(format!("they mean to {}", intent.trim_end_matches('.').trim_start_matches("to ")));
                            }
                            if crit {
                                let goals: Vec<String> = serde_json::from_str::<Vec<serde_json::Value>>(&goals)
                                    .unwrap_or_default()
                                    .iter()
                                    .filter_map(|g| g["text"].as_str().or(g.as_str()).map(String::from))
                                    .collect();
                                if !goals.is_empty() {
                                    said.push(format!("what they're after: {}", goals.join("; ")));
                                }
                            }
                            if let Some(l) = self.entity_location(t.id)? {
                                self.learn("location", l, "known")?;
                                said.push(format!("they're at {}", self.location_name(l)?));
                            }
                            said.join("; ")
                        }
                        Some(t) => format!("couldn't get close enough to {} to learn anything", t.name),
                        None => "never found who they were meant to watch".into(),
                    },
                    "deliver" => match (&target, ok) {
                        (Some(t), true) => {
                            if let Some(i) = e.item {
                                self.db
                                    .execute("UPDATE items SET owner_id = ?2 WHERE id = ?1 AND owner_id = ?3", params![i, t.id, e.agent])
                                    .map_err(err)?;
                            }
                            let message = e.task.trim().to_string();
                            self.learn_claim(t.id, &format!("{pname} sent word by {}: {message}", agent.name), 90, Some(pid), false, 1)?;
                            format!("delivered it to {}", t.name)
                        }
                        (Some(t), false) => format!("couldn't get it to {}", t.name),
                        (None, _) => "found nobody to deliver it to".into(),
                    },
                    "fetch" if ok => {
                        let cat = crate::world::build::guess_category(&e.task).unwrap_or("other");
                        let name = fetched_thing(&e.task);
                        self.db
                            .execute(
                                "INSERT INTO items (name, owner_id, category, value, quality) VALUES (?1, ?2, ?3, ?4, ?5)",
                                params![name, e.agent, cat, crate::world::build::base_value(cat, "ordinary"), if crit { 75 } else { 50 }],
                            )
                            .map_err(err)?;
                        self.db.execute("UPDATE errands SET item_id = ?2 WHERE id = ?1", params![id, self.db.last_insert_rowid()]).map_err(err)?;
                        format!("got what was wanted ({name})")
                    }
                    "fetch" => "came back empty handed".into(),
                    "find" => match (&target, place) {
                        (Some(t), _) if ok => match self.entity_location(t.id)? {
                            Some(l) => {
                                self.learn("location", l, "known")?;
                                self.learn("entity", t.id, "known")?;
                                format!("found {}: they're at {}", t.name, self.location_name(l)?)
                            }
                            None => format!("learned {} is somewhere out of reach", t.name),
                        },
                        (None, Some(p)) if ok => {
                            self.learn("location", p, "known")?;
                            format!("found the way to {}", self.location_name(p)?)
                        }
                        (Some(t), _) => format!("couldn't find {}", t.name),
                        _ => "couldn't find it".into(),
                    },
                    "persuade" => match &target {
                        Some(t) if ok => {
                            self.db.execute("UPDATE npc_minds SET trust = MIN(10, trust + 1) WHERE entity_id = ?1", params![t.id]).map_err(err)?;
                            self.learn_claim(t.id, &format!("{} came on {pname}'s behalf: {}", agent.name, e.task.trim()), 80, Some(pid), false, 1)?;
                            format!("talked with {}, who {}", t.name, if crit { "was won over" } else { "heard them out and seemed open to it" })
                        }
                        Some(t) => format!("talked with {}, who wasn't having it", t.name),
                        None => "never found who they were meant to talk to".into(),
                    },
                    "steal" => match (&target, ok) {
                        (Some(t), true) => {
                            let item: Option<(i64, String)> = self
                                .db
                                .query_row("SELECT id, name FROM items WHERE owner_id = ?1 ORDER BY value DESC LIMIT 1", params![t.id], |r| {
                                    Ok((r.get(0)?, r.get(1)?))
                                })
                                .optional()
                                .map_err(err)?;
                            match item {
                                Some((i, n)) => {
                                    self.db
                                        .execute("UPDATE items SET owner_id = ?2, for_sale = 0, equipped = 0 WHERE id = ?1", params![i, e.agent])
                                        .map_err(err)?;
                                    self.db.execute("UPDATE errands SET item_id = ?2 WHERE id = ?1", params![id, i]).map_err(err)?;
                                    format!("lifted {} from {}", the(&n), t.name)
                                }
                                None => format!("got to {}, but there was nothing worth taking", t.name),
                            }
                        }
                        (Some(t), false) => {
                            let f = FactIn {
                                kind: "theft".into(),
                                summary: format!("{} was caught trying to rob {}.", agent.name, t.name),
                                actor: Some(e.agent),
                                victim: Some(t.id),
                                location: t_location(self, t.id),
                                juice: 2,
                                crime: true,
                            };
                            self.witnessed(&f, &[t.id])?;
                            format!("was caught trying to rob {}", t.name)
                        }
                        (None, _) => "never found who to rob".into(),
                    },
                    "guard" => {
                        if ok {
                            "kept watch the whole time; nothing got past".into()
                        } else {
                            "kept watch, but can't swear nothing got past".into()
                        }
                    }
                    _ => {
                        if ok {
                            format!("did it ({})", e.task.trim())
                        } else {
                            format!("didn't manage it ({})", e.task.trim())
                        }
                    }
                };
                let caught = degree == Degree::CriticalFailure;
                if caught {
                    // A disaster: hurt or worse, and a caught spy or thief can name who sent them.
                    let a = self.body(e.agent)?;
                    let lethal = danger >= 5 || matches!(e.kind.as_str(), "spy" | "steal");
                    let hurt = self.harm(&a, if lethal { 70 } else { 40 }, true)?;
                    if matches!(e.kind.as_str(), "spy" | "steal")
                        && let Some(t) = &target
                    {
                        self.learn_claim(
                            t.id,
                            &format!("{} was caught {} them, sent by {pname}.", agent.name, if e.kind == "spy" { "spying on" } else { "robbing" }),
                            80,
                            Some(pid),
                            true,
                            3,
                        )?;
                        self.db.execute("UPDATE npc_minds SET trust = MAX(-10, trust - 3) WHERE entity_id = ?1", params![t.id]).map_err(err)?;
                    }
                    report += &match hurt {
                        Harm::Dead => ", and it got them killed".to_string(),
                        _ => ", and they got badly hurt".to_string(),
                    };
                    // Whoever caught them may not let them go.
                    let sent_after = target.as_ref().filter(|_| matches!(e.kind.as_str(), "spy" | "steal")).map(|t| t.id);
                    if hurt != Harm::Dead
                        && let Some(by) = place.map(|p| self.captor_for(e.agent, p, sent_after)).transpose()?.flatten()
                        && self.happens_once(referee, &format!("{key}:held"), 0.6)?
                    {
                        report = format!("was caught, and is held captive by {}", self.hold_captive(e.agent, by)?);
                        held = true;
                    }
                }
            }
            if e.kind != "fight" && degree == Degree::Partial {
                report += ", though it took more out of them than expected";
                self.exert(e.agent, 30)?;
            }
            let status = if self.body(e.agent)?.health <= 0 {
                "lost"
            } else if held {
                "held"
            } else {
                "back"
            };
            self.db
                .execute("UPDATE errands SET status = ?2, degree = ?3, report = ?4 WHERE id = ?1", params![id, status, degree.as_str(), report])
                .map_err(err)?;
            if status == "back" {
                // Back where they set out from; companions come to find the player.
                let home = if self.member(e.agent)?.is_some() { self.entity_location(pid)? } else { e.return_to };
                if let Some(h) = home {
                    self.move_entity(e.agent, h)?;
                }
                self.db.execute("UPDATE party SET status = 'with' WHERE entity_id = ?1", params![e.agent]).map_err(err)?;
                self.db.execute("UPDATE npc_minds SET activity = 'back from an errand' WHERE entity_id = ?1", params![e.agent]).map_err(err)?;
            } else if status == "lost" {
                self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![e.agent]).map_err(err)?;
            }
            Ok(())
        }

        /// What someone sent to look at a place would really see there.
        fn scout_place(&self, loc: i64, reach: i32) -> Result<Vec<String>> {
            let mut found = Vec::new();
            self.learn("location", loc, "known")?;
            let ents: Vec<(i64, String, i32, i32, bool)> = {
                let mut stmt = self
                    .db
                    .prepare("SELECT id, name, stealth, count, hostile FROM entities WHERE location_id = ?1 AND alive = 1 AND kind <> 'player'")
                    .map_err(err)?;
                let rows = stmt.query_map(params![loc], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (id, name, stealth, count, hostile) in ents {
                if stealth <= reach {
                    self.learn("entity", id, "noticed")?;
                    let n = if count > 1 { format!("{name} ({count} of them)") } else { name };
                    found.push(if hostile { format!("{n}, hostile") } else { n });
                }
            }
            let feats: Vec<(i64, String, i32)> = {
                let mut stmt = self.db.prepare("SELECT id, name, concealment FROM features WHERE location_id = ?1 AND active = 1").map_err(err)?;
                let rows = stmt.query_map(params![loc], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (id, name, c) in feats {
                if c <= reach {
                    self.learn("feature", id, "noticed")?;
                    found.push(name);
                }
            }
            Ok(found)
        }

        /// Reports from people back in front of the player, and anyone long overdue. Marks them
        /// told. Call with the turn set.
        pub fn errand_reports(&self, pid: i64, pname: &str) -> Result<Vec<String>> {
            let now = self.now()?;
            let here = self.entity_location(pid)?;
            let mut lines = match here {
                Some(h) => self.free_unguarded(h, pname)?,
                None => Vec::new(),
            };
            let back: Vec<(i64, i64, String, String, String)> = {
                let mut stmt = self.db.prepare("SELECT r.id, r.agent_id, e.name, r.task, r.report FROM errands r JOIN entities e ON e.id = r.agent_id WHERE r.status = 'back' AND r.told = 0").map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (id, agent, name, task, report) in back {
                if self.entity_location(agent)? != here {
                    continue;
                }
                self.db.execute("UPDATE errands SET told = 1 WHERE id = ?1", params![id]).map_err(err)?;
                // Whatever they brought back is handed over.
                self.db
                    .execute(
                        "UPDATE items SET owner_id = ?2 WHERE owner_id = ?1 AND id = (SELECT item_id FROM errands WHERE id = ?3)",
                        params![agent, pid, id],
                    )
                    .map_err(err)?;
                self.learn("entity", agent, "known")?;
                lines.push(format!("{name} is back from the errand ({task}) and tells {pname} how it went: {report}."));
            }
            // Gone well past when they were due: noticed once.
            let late: Vec<(i64, String, String)> = {
                let mut stmt = self
                .db
                .prepare("SELECT r.id, e.name, r.task FROM errands r JOIN entities e ON e.id = r.agent_id WHERE r.status IN ('out', 'lost', 'absconded') AND r.overdue_told = 0 AND r.due_at + ?1 <= ?2")
                .map_err(err)?;
                let rows = stmt.query_map(params![DAY, now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (id, name, task) in late {
                self.db.execute("UPDATE errands SET overdue_told = 1 WHERE id = ?1", params![id]).map_err(err)?;
                lines.push(format!("{name} should have been back from the errand ({task}) by now, and there's been no word."));
            }
            lines.extend(self.captive_news(pname)?);
            Ok(lines)
        }

        /// When someone sent off was expected back, whatever has become of them since.
        pub(in crate::narration) fn errand_due(&self, id: i64) -> Result<Option<i64>> {
            self.db
                .query_row("SELECT due_at FROM errands WHERE agent_id = ?1 AND status <> 'back' ORDER BY id DESC LIMIT 1", params![id], |r| r.get(0))
                .optional()
                .map_err(err)
        }

        /// One line for someone out on an errand for the player.
        pub fn errand_line(&self, id: i64, player: &str) -> Result<Option<String>> {
            if let Some(by) = self.captor_of(id)? {
                return Ok(Some(format!(
                    "Caught on an errand for {player}, and held captive by {}.",
                    self.body_name(by).unwrap_or_else(|_| "someone".into())
                )));
            }
            let row: Option<(String, i64)> = self
                .db
                .query_row("SELECT task, due_at FROM errands WHERE agent_id = ?1 AND status = 'out' ORDER BY id DESC LIMIT 1", params![id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()
                .map_err(err)?;
            Ok(row.map(|(task, due)| format!("Away on an errand for {player} ({task}), due back around {}.", clock::describe(due))))
        }

        /// "hire" and "send": staff for the player's business here, a hireling to travel with, or
        /// someone off on a task, paid by the job, done as a favor, or on the player's say so.
        pub fn hire_or_send(
            &self,
            referee: &mut Referee,
            key: &str,
            pid: i64,
            pname: &str,
            b: &crate::npc::resolve::Body,
            here: i64,
            kind: &str,
            words: &str,
            item: Option<i64>,
            ability: f64,
        ) -> Result<Vec<String>> {
            // "Run an errand" names no kind of task, but it is one.
            let task = errand_kind(words).or_else(|| crate::npc::words::any(words, &["errand", "errands"]).then_some("other"));
            // Hired where the player owns or rents something: staff for it, unless the words name an
            // errand ("hire Pell to deliver my letter" is a delivery, even standing in their own
            // stall). An errand is still staffing when the words plainly take them on at the place,
            // or set them to guard it by name or kind ("guard my stall").
            let holding = if kind == "hire" { self.holding_here(here, pid)? } else { None };
            // Hired to come along (a bodyguard, a guide) is joining, not an errand or a post.
            let joining = crate::npc::words::any(
                words,
                &[
                    "bodyguard",
                    "come with",
                    "come along",
                    "travel with",
                    "join",
                    "escort me",
                    "guide",
                    "porter",
                    "sellsword",
                    "mercenary",
                    "protect me",
                    "guard me",
                    "with me",
                ],
            );
            let staffing = match (holding, task) {
                (None, _) => false,
                (Some(_), None) => !joining,
                (Some(h), Some(task)) => {
                    let named = {
                        let (business, _) = self.business_kind_of(h)?;
                        let name = crate::world::build::simplify(&self.holding_name(h)?);
                        crate::npc::words::any(words, &[business]) || (!name.is_empty() && crate::world::build::simplify(words).contains(&name))
                    };
                    crate::npc::words::any(
                        words,
                        &[
                            "work at",
                            "work in",
                            "work for my",
                            "staff",
                            "manage",
                            "behind the bar",
                            "behind the counter",
                            "tend bar",
                            "tend the bar",
                            "serve customers",
                            "wait tables",
                        ],
                    ) || (task == "guard" && named)
                }
            };
            if let (true, Some(h)) = (staffing, holding) {
                return Ok(vec![self.hire_staff(referee, key, pid, pname, b, h, words)?]);
            }
            let task = if kind == "hire" && joining { None } else { task };
            let Some(task) = task.or(if kind == "send" { Some("other") } else { None }) else {
                return Ok(vec![self.hire_member(referee, key, pid, pname, b, here, words)?]);
            };
            if self.captor_of(b.id)?.is_some() {
                return Ok(vec![format!("{} is held captive and can't go anywhere.", b.name)]);
            }
            if b.hostile || b.kind == "creature" {
                return Ok(vec![format!("{pname} tries to send {} on an errand; that's not going to happen.", b.name)]);
            }
            let target_loc = self.place_named_in(words)?;
            let target_entity = self.person_named_in(words, &[b.id, pid])?;
            let member = self.member(b.id)?;
            if member.as_ref().is_some_and(|m| m.status == "away") {
                return Ok(vec![format!("{} is away and can't be sent anywhere.", b.name)]);
            }
            let staff = self.staff_line(b.id, pname)?.is_some();
            let (trust, affection): (i32, i32) = self
                .db
                .query_row("SELECT trust, affection FROM npc_minds WHERE entity_id = ?1", params![b.id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(err)?
                .unwrap_or((0, 0));
            let mut fee = 0;
            if kind == "hire" && member.as_ref().is_none_or(|m| m.role != "hireling") {
                // Paid by the job: their days, the risk, and anything to buy.
                let danger = target_loc.map(|t| self.danger_of(t)).transpose()?.unwrap_or(2);
                let (_, usual) = task_info(task);
                let est = crate::world::work::span_minutes(words, self.now()?).unwrap_or(usual) + 12 * HOUR;
                fee = self.haggled(b.id, self.errand_fee(here, b.id, task, est, danger, words)?, true)?;
                let purse = self.purse(pid)?;
                let have = self.balance(purse)?;
                if have < fee {
                    return Ok(vec![format!("{} would want {} for that, and {pname} only has {}.", b.name, self.money(fee)?, self.money(have)?)]);
                }
                let difficulty = b.shrewd() - 3.0 - (self.greed(b.id)? - 50.0) / 25.0 - 0.3 * trust as f64 + if task == "fight" { 3.0 } else { 0.0 };
                if trust <= -4 || !self.check_once(referee, key, 6.0, difficulty)?.degree.succeeded() {
                    return Ok(vec![format!("{pname} offers {} {} to {words}; they turn it down.", b.name, self.money(fee)?)]);
                }
                self.transfer(purse, self.purse(b.id)?, fee, "paid for an errand")?;
            } else if member.is_none() && !staff {
                // A favor: only for someone who cares enough, or is talked into it.
                let difficulty = b.shrewd() + 2.0 - 0.4 * (trust + affection) as f64 + if task == "fight" { 4.0 } else { 0.0 };
                if !self.check_once(referee, key, ability, difficulty)?.degree.succeeded() {
                    return Ok(vec![format!("{pname} asks {} to {words}; they won't do it for nothing.", b.name)]);
                }
            } else if trust <= -3 {
                return Ok(vec![format!("{pname} tells {} to {words}; they refuse.", b.name)]);
            }
            let paid = if fee > 0 { format!(" {pname} pays {} for it.", self.money(fee)?) } else { String::new() };
            Ok(vec![format!("{}{paid}", self.send_errand(referee, b.id, task, words, here, target_loc, target_entity, item, fee)?)])
        }
    }

    /// What an errand was sent to fetch, from its words: "fetch my oilskins from the loft and bring
    /// them back" is "oilskins". Playtest 4's companion came back with an item named after the
    /// whole sentence.
    pub fn fetched_thing(task: &str) -> String {
        const LEAD: [&str; 26] = [
            "go", "and", "fetch", "get", "bring", "buy", "pick", "up", "grab", "collect", "retrieve", "find", "me", "us", "back", "some", "a", "an",
            "the", "my", "our", "his", "her", "their", "fresh", "new",
        ];
        const STOP: [&str; 16] =
            ["from", "at", "and", "for", "to", "in", "on", "off", "by", "with", "before", "after", "then", "out", "back", "that"];
        let lead = |w: &&str| LEAD.contains(&w.to_lowercase().as_str());
        // The first clause that names something ("go buy me some rope, fifty feet": the rope).
        let clause = task.split([',', '.', ';']).find(|c| c.split_whitespace().any(|w| !lead(&w))).unwrap_or("");
        let words: Vec<&str> = clause.split_whitespace().collect();
        let start = words.iter().position(|w| !lead(w)).unwrap_or(words.len());
        let thing: Vec<&str> = words[start..].iter().take_while(|w| !STOP.contains(&w.to_lowercase().as_str())).take(5).copied().collect();
        if thing.is_empty() { "what they were sent for".into() } else { thing.join(" ") }
    }

    fn t_location(w: &World, id: i64) -> Option<i64> {
        w.entity_location(id).ok().flatten()
    }
}

pub(crate) mod holdings {
    //! Owning things: houses, businesses, land, whole towns (world.rs keeps the money).
    //!
    //! - **Buying or renting.** A building has an owner (whoever runs it or lives there) or stands
    //!   vacant and is sold by the town. Owners have to be talked into selling (greed helps); the
    //!   price follows the local cost of living. Asking for "a house in town" when none is named
    //!   finds one for sale. Renting pays a daily rent to the owner instead.
    //! - **Businesses run themselves, day by day,** when Rust catches them up: takings from the
    //!   town's size, wealth, prosperity, unrest and demand for what it sells, the business's size,
    //!   pricing and reputation, and how well it's staffed (and by whom). Costs are upkeep and
    //!   wages, paid from the business's own till. Unpaid staff quit. Without a manager or the
    //!   owner working there, it runs at three quarters, and dishonest staff skim, which only an
    //!   audit can catch. Bad weeks happen: break-ins, spoiled stock, fires.
    //! - **Running it** (`manage`): collect the takings, put money in, set prices, expand, repair,
    //!   audit the books, sell it.
    //! - **Towns** are holdings too: taxes instead of takings. Heavy taxes pay more and breed
    //!   unrest; unrest saps prosperity, brings riots and in the end can throw the owner out. Funding
    //!   walls, a watch, a market or roads changes the town itself once built.

    use rusqlite::{OptionalExtension, params};
    use serde_json::{Value, json};

    use crate::npc::referee::Referee;
    use crate::npc::resolve::Body;
    use crate::world::clock::DAY;
    use crate::world::economy::WORLD_ACCOUNT;
    use crate::world::{Result, World, err};

    /// Kinds of holding: words that name it, base value in a modest town, daily takings and upkeep
    /// as shares of its value, staff needed per size, the skill its work needs, what it sells.
    struct BusinessKind {
        kind: &'static str,
        words: &'static [&'static str],
        value: i64,
        takings: f64,
        upkeep: f64,
        staff: f64,
        skill: &'static str,
        sells: &'static str,
    }

    const KINDS: [BusinessKind; 16] = [
        BusinessKind {
            kind: "inn",
            words: &["inn", "lodge", "hostel", "guesthouse"],
            value: 60_000,
            takings: 0.008,
            upkeep: 0.002,
            staff: 3.0,
            skill: "persuasion",
            sells: "lodging",
        },
        BusinessKind {
            kind: "tavern",
            words: &["tavern", "pub", "alehouse", "bar", "taproom", "saloon"],
            value: 40_000,
            takings: 0.008,
            upkeep: 0.002,
            staff: 2.0,
            skill: "persuasion",
            sells: "drink",
        },
        BusinessKind {
            kind: "smithy",
            words: &["smithy", "forge", "blacksmith", "armory", "armourer"],
            value: 35_000,
            takings: 0.008,
            upkeep: 0.0018,
            staff: 1.0,
            skill: "crafting",
            sells: "weapons",
        },
        BusinessKind {
            kind: "clinic",
            words: &["clinic", "apothecary", "infirmary", "herbalist"],
            value: 30_000,
            takings: 0.007,
            upkeep: 0.0015,
            staff: 1.0,
            skill: "medicine",
            sells: "medicine",
        },
        BusinessKind {
            kind: "stable",
            words: &["stable", "stables", "livery"],
            value: 25_000,
            takings: 0.006,
            upkeep: 0.0015,
            staff: 1.0,
            skill: "riding",
            sells: "animals",
        },
        BusinessKind {
            kind: "mill",
            words: &["mill", "bakery", "brewery"],
            value: 30_000,
            takings: 0.006,
            upkeep: 0.0015,
            staff: 1.0,
            skill: "crafting",
            sells: "food",
        },
        BusinessKind {
            kind: "workshop",
            words: &["workshop", "carpenter", "tannery", "weaver", "tailor", "potter"],
            value: 25_000,
            takings: 0.007,
            upkeep: 0.0015,
            staff: 1.0,
            skill: "crafting",
            sells: "tools",
        },
        // A pitch at a market: a stall, rented by the week for little, not a shop's whole building.
        BusinessKind {
            kind: "stall",
            words: &["stall", "pitch", "booth", "stand", "kiosk", "barrow"],
            value: 4_000,
            takings: 0.01,
            upkeep: 0.001,
            staff: 1.0,
            skill: "persuasion",
            sells: "food",
        },
        BusinessKind {
            kind: "shop",
            words: &["shop", "store", "emporium", "market", "boutique", "trading post"],
            value: 30_000,
            takings: 0.007,
            upkeep: 0.0015,
            staff: 1.0,
            skill: "persuasion",
            sells: "tools",
        },
        BusinessKind {
            kind: "warehouse",
            words: &["warehouse", "storehouse", "granary", "depot"],
            value: 20_000,
            takings: 0.004,
            upkeep: 0.001,
            staff: 1.0,
            skill: "",
            sells: "materials",
        },
        BusinessKind {
            kind: "farm",
            words: &["farm", "orchard", "vineyard", "ranch", "homestead", "fields"],
            value: 25_000,
            takings: 0.006,
            upkeep: 0.0015,
            staff: 2.0,
            skill: "survival",
            sells: "food",
        },
        BusinessKind {
            kind: "mine",
            words: &["mine", "quarry"],
            value: 100_000,
            takings: 0.007,
            upkeep: 0.002,
            staff: 6.0,
            skill: "athletics",
            sells: "materials",
        },
        BusinessKind {
            kind: "ship",
            words: &["ship", "boat", "vessel", "barge"],
            value: 80_000,
            takings: 0.007,
            upkeep: 0.002,
            staff: 4.0,
            skill: "sailing",
            sells: "materials",
        },
        BusinessKind {
            kind: "manor",
            words: &["manor", "estate", "villa", "mansion", "keep", "castle", "hall"],
            value: 150_000,
            takings: 0.002,
            upkeep: 0.001,
            staff: 2.0,
            skill: "",
            sells: "luxury",
        },
        BusinessKind {
            kind: "house",
            words: &["house", "home", "cottage", "hut", "cabin", "apartment", "flat", "room", "townhouse", "shack"],
            value: 15_000,
            takings: 0.0,
            upkeep: 0.0004,
            staff: 0.0,
            skill: "",
            sells: "lodging",
        },
        BusinessKind {
            kind: "settlement",
            words: &["town", "village", "city", "hamlet", "barony", "lordship", "fief", "domain"],
            value: 0,
            takings: 0.0,
            upkeep: 0.0,
            staff: 0.0,
            skill: "",
            sells: "",
        },
    ];

    /// What a whole settlement is worth, by size, and its daily taxes at a fair rate.
    const TOWN_VALUE: [i64; 6] = [150_000, 500_000, 2_000_000, 5_000_000, 15_000_000, 50_000_000];
    const TOWN_TAX: [i64; 6] = [150, 500, 2_000, 5_000, 15_000, 50_000];
    const SIZE_TRADE: [f64; 6] = [0.4, 0.6, 0.85, 1.0, 1.2, 1.4];
    /// Words for a ruler, for who can sell a town.
    const RULER: [&str; 12] = ["lord", "lady", "mayor", "elder", "chief", "baron", "baroness", "count", "duke", "king", "queen", "reeve"];

    fn kind_info(kind: &str) -> &'static BusinessKind {
        KINDS.iter().find(|k| k.kind == kind).or_else(|| KINDS.iter().find(|k| k.kind == "house")).expect("house is a kind")
    }

    /// The kind of holding some words describe.
    pub fn kind_from(words: &str) -> Option<&'static str> {
        let w = words.to_lowercase();
        let has =
            |x: &str| w.split(|c: char| !c.is_alphanumeric()).any(|t| t == x || t.trim_end_matches('s') == x) || (x.contains(' ') && w.contains(x));
        KINDS.iter().find(|k| k.words.iter().any(|x| has(x))).map(|k| k.kind)
    }

    /// What to call a property nobody has named yet: a name, never "A house for sale".
    fn generic_property(kind: &str) -> String {
        let mut c = kind.chars();
        let kind = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
        format!("Empty {kind}")
    }

    fn has_any(words: &str, list: &[&str]) -> bool {
        crate::npc::words::any(words, list)
    }

    /// The money named at word `i`, in base units, when that word is one of the story's coins with a
    /// number before it: "two hundred gold". Something made of it ("a gold ring") is no money.
    pub(crate) fn coins_at(t: &[String], i: usize, coins: &[(String, i64)]) -> Option<i64> {
        const MADE: [&str; 34] = [
            "amulet",
            "band",
            "bangle",
            "bar",
            "bell",
            "bowl",
            "bracelet",
            "brooch",
            "button",
            "candlestick",
            "chain",
            "chalice",
            "charm",
            "circlet",
            "cup",
            "dagger",
            "earring",
            "goblet",
            "ingot",
            "key",
            "locket",
            "medal",
            "medallion",
            "necklace",
            "ore",
            "pendant",
            "pin",
            "plate",
            "ring",
            "spoon",
            "statue",
            "thread",
            "tooth",
            "watch",
        ];
        let name = t[i].trim_end_matches('s');
        let (_, value) = coins.iter().find(|(n, _)| n.to_lowercase().trim_end_matches('s') == name)?;
        if t.get(i + 1).is_some_and(|w| MADE.contains(&w.as_str()) || w.strip_suffix('s').is_some_and(|w| MADE.contains(&w))) {
            return None;
        }
        let (n, _) = crate::world::amounts::before(t, i)?;
        Some((n * *value as f64).round() as i64)
    }

    /// An amount of money in words ("50 gold", "3 silver and 20 copper"), in base units, using the
    /// story's coins. None when the words name no amount.
    pub fn parse_money(words: &str, coins: &[(String, i64)]) -> Option<i64> {
        let t = crate::world::amounts::tokens(words);
        let total = (0..t.len()).filter_map(|i| coins_at(&t, i, coins)).fold(0i64, i64::saturating_add);
        (total > 0).then_some(total)
    }

    #[derive(Clone, Debug)]
    struct Holding {
        kind: String,
        name: String,
        location: Option<i64>,
        owner: Option<i64>,
        account: i64,
        value: i64,
        income: i64,
        upkeep: i64,
        condition: String,
        level: i32,
        policy: String,
        reputation: f64,
        updated_at: i64,
        tenant: Option<i64>,
        rent: i64,
        recent: Value,
    }

    impl World {
        fn holding(&self, id: i64) -> Result<Holding> {
            self.db
            .query_row(
                "SELECT kind, name, location_id, owner_id, COALESCE(account_id, 0), value, condition, level, policy, reputation, updated_at, tenant_id, rent, recent, income, upkeep FROM holdings WHERE id = ?1",
                params![id],
                |r| {
                    Ok(Holding {
                        kind: r.get(0)?,
                        name: r.get(1)?,
                        location: r.get(2)?,
                        owner: r.get(3)?,
                        account: r.get(4)?,
                        value: r.get(5)?,
                        condition: r.get(6)?,
                        level: r.get(7)?,
                        policy: r.get(8)?,
                        reputation: r.get(9)?,
                        updated_at: r.get(10)?,
                        tenant: r.get(11)?,
                        rent: r.get(12)?,
                        recent: serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or(json!({})),
                        income: r.get(14)?,
                        upkeep: r.get(15)?,
                    })
                },
            )
            .map_err(err)
        }

        pub fn holding_name(&self, id: i64) -> Result<String> {
            Ok(self.holding(id)?.name)
        }

        /// The business kind of a holding and the skill its work needs.
        pub fn business_kind_of(&self, id: i64) -> Result<(&'static str, &'static str)> {
            let h = self.holding(id)?;
            let k = kind_info(&h.kind);
            Ok((k.kind, k.skill))
        }

        /// The holding at this place the player owns or rents, if any; at a settlement, the town itself.
        pub fn holding_here(&self, here: i64, pid: i64) -> Result<Option<i64>> {
            let direct: Option<i64> = self
                .db
                .query_row(
                    "SELECT id FROM holdings WHERE location_id = ?1 AND (owner_id = ?2 OR tenant_id = ?2) ORDER BY kind = 'settlement' LIMIT 1",
                    params![here, pid],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)?;
            if direct.is_some() {
                return Ok(direct);
            }
            let Some(s) = self.settlement_of(here)? else { return Ok(None) };
            self.db
                .query_row(
                    "SELECT id FROM holdings WHERE location_id = ?1 AND kind = 'settlement' AND owner_id = ?2",
                    params![s.location_id, pid],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)
        }

        pub fn add_owner_hours(&self, id: i64, hours: f64) -> Result<()> {
            let mut h = self.holding(id)?;
            let before = h.recent["owner_hours"].as_f64().unwrap_or(0.0);
            h.recent["owner_hours"] = json!(before + hours);
            self.db.execute("UPDATE holdings SET recent = ?2 WHERE id = ?1", params![id, h.recent.to_string()]).map_err(err)?;
            Ok(())
        }

        /// What a holding of this kind is worth at this place.
        fn worth(&self, loc: i64, kind: &str) -> Result<i64> {
            if kind == "settlement" {
                let size = self.settlement_of(loc)?.map(|s| s.size).unwrap_or(0).min(5);
                return Ok(TOWN_VALUE[size]);
            }
            Ok((kind_info(kind).value as f64 * self.price_level(loc, "lodging")?).round().max(1.0) as i64)
        }

        fn staff_of(&self, holding: i64) -> Result<Vec<(i64, i64, String, String, i64)>> {
            let mut stmt = self
            .db
            .prepare("SELECT j.id, j.worker_id, j.role, e.name, j.wage FROM jobs j JOIN entities e ON e.id = j.worker_id WHERE j.holding_id = ?1 AND j.status = 'active' AND e.alive = 1")
            .map_err(err)?;
            let rows = stmt.query_map(params![holding], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        fn honesty(&self, id: i64) -> Result<f64> {
            Ok(self
                .db
                .query_row("SELECT honesty FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(err)?
                .unwrap_or(50) as f64)
        }

        /// Brings a holding up to the present, a day at a time. Returns world events it produced.
        /// Money moves day by day against a running count of the till, then goes into the ledger
        /// once per kind and payee, so catching up after a long absence writes a handful of rows,
        /// not one per day.
        pub fn run_holding(&self, referee: &mut Referee, id: i64) -> Result<Vec<i64>> {
            let mut h = self.holding(id)?;
            let now = self.now()?;
            if h.updated_at == 0 {
                self.db.execute("UPDATE holdings SET updated_at = ?2 WHERE id = ?1", params![id, now]).map_err(err)?;
                return Ok(Vec::new());
            }
            let days = (now - h.updated_at) / DAY;
            if days < 1 {
                return Ok(Vec::new());
            }
            let loc = h.location.unwrap_or(0);
            let town = self.settlement_of(loc)?;
            let size = town.map(|s| s.size).unwrap_or(0).min(5);
            let prosperity = town.map(|s| s.prosperity).unwrap_or(0.8);
            let mut unrest: i32 = match town {
                Some(s) => {
                    self.db.query_row("SELECT unrest FROM settlements WHERE location_id = ?1", params![s.location_id], |r| r.get(0)).map_err(err)?
                }
                None => 0,
            };
            let k = kind_info(&h.kind);
            let legacy = !KINDS.iter().any(|x| x.kind == h.kind);
            let business = !legacy && h.kind != "settlement" && k.takings > 0.0;
            let staff = self.staff_of(id)?;
            let owner_days = h.recent["owner_hours"].as_f64().unwrap_or(0.0) / 8.0;
            let mut events = Vec::new();
            let (mut takings, mut costs, mut wages, mut skim, mut trouble) = (0i64, 0i64, 0i64, 0i64, Vec::<String>::new());
            let mut quit: Vec<(i64, String)> = Vec::new();
            let level_factor = 1.0 + 0.6 * (h.level - 1).max(0) as f64;
            let ran = days.min(400);
            // What a business day earns before the day's luck: none of it changes while catching up.
            let managed = owner_days > 0.0 || staff.iter().any(|s| s.2 == "manager");
            let (earning, honesty) = if business {
                let needed = k.staff * h.level as f64;
                let working = staff.len() as f64 + owner_days / ran as f64;
                let staffing = if needed > 0.0 { (working / needed).min(1.2) } else { 1.0 };
                let skill = if staff.is_empty() {
                    1.0
                } else {
                    staff.iter().map(|s| 0.8 + 0.1 * self.effective_rank(s.1, k.skill).unwrap_or(1) as f64).sum::<f64>() / staff.len() as f64
                };
                let supervision = if managed || needed == 0.0 { 1.0 } else { 0.75 };
                let pricing = match h.policy.as_str() {
                    "cheap" => 0.9,
                    "dear" => 1.1,
                    _ => 1.0,
                };
                let demand = match town {
                    Some(s) => self
                        .db
                        .query_row(
                            "SELECT demand / MAX(supply, 0.05) FROM market WHERE location_id = ?1 AND category = ?2",
                            params![s.location_id, k.sells],
                            |r| r.get::<_, f64>(0),
                        )
                        .optional()
                        .map_err(err)?
                        .unwrap_or(1.0)
                        .powf(0.5),
                    None => 0.6,
                };
                let damaged = if h.condition == "damaged" { 0.7 } else { 1.0 };
                let earning = h.value as f64
                    * k.takings
                    * level_factor
                    * staffing
                    * skill
                    * supervision
                    * pricing
                    * (0.75 + 0.05 * h.reputation)
                    * demand
                    * SIZE_TRADE[size]
                    * prosperity
                    * damaged;
                // Unsupervised, dishonest hands take a cut.
                let honesty: Vec<f64> = if managed { Vec::new() } else { staff.iter().map(|s| self.honesty(s.1)).collect::<Result<_>>()? };
                (earning, honesty)
            } else {
                (0.0, Vec::new())
            };
            // The till as it stands, and what each staff member is owed in unpaid days.
            let mut till = self.balance(h.account)?;
            let mut unpaid: Vec<i64> = Vec::with_capacity(staff.len());
            for s in &staff {
                unpaid.push(self.db.query_row("SELECT unpaid FROM jobs WHERE id = ?1", params![s.0], |r| r.get(0)).map_err(err)?);
            }
            let unpaid_before = unpaid.clone();
            let (mut skims, mut pay) = (vec![0i64; staff.len()], vec![0i64; staff.len()]);
            let (mut upkeep_paid, mut rent_paid) = (0i64, 0i64);
            let mut losses: Vec<(&'static str, i64)> = Vec::new();
            let mut lose = |what: &'static str, amount: i64| match losses.iter_mut().find(|l| l.0 == what) {
                Some(l) => l.1 += amount,
                None => losses.push((what, amount)),
            };
            for day in 0..ran {
                let mut revenue = 0.0;
                if h.kind == "settlement" {
                    let rate = match h.policy.as_str() {
                        "low" => 0.6,
                        "high" => 1.5,
                        "crushing" => 2.2,
                        _ => 1.0,
                    };
                    revenue = TOWN_TAX[size] as f64 * rate * prosperity * (1.0 - 0.05 * unrest as f64).max(0.2) * referee.variance(0.15);
                } else if legacy {
                    // Holdings made before businesses had kinds: their own takings and upkeep.
                    revenue = h.income as f64 * prosperity * referee.variance(0.4);
                } else if business {
                    revenue = earning * (1.0 - 0.04 * unrest as f64).max(0.3) * referee.variance(0.3);
                    for (i, honest) in honesty.iter().enumerate() {
                        if *honest < 45.0 {
                            let cut = (revenue * (45.0 - honest) / 300.0).round() as i64;
                            if cut > 0 {
                                revenue -= cut as f64;
                                skim += cut;
                                skims[i] += cut;
                            }
                        }
                    }
                }
                let revenue = revenue.round().max(0.0) as i64;
                if revenue > 0 {
                    till += revenue;
                    takings += revenue;
                }
                let upkeep = if legacy {
                    h.upkeep
                } else {
                    (h.value as f64 * k.upkeep * level_factor).round() as i64 + if h.kind == "settlement" { TOWN_TAX[size] / 5 } else { 0 }
                };
                if upkeep > 0 {
                    let paid = upkeep.min(till);
                    till -= paid;
                    upkeep_paid += paid;
                    costs += paid;
                    if paid < upkeep && h.condition != "struggling" {
                        h.condition = "struggling".into();
                    }
                }
                for (i, s) in staff.iter().enumerate() {
                    if quit.iter().any(|q| q.0 == s.0) {
                        continue;
                    }
                    if till >= s.4 {
                        till -= s.4;
                        pay[i] += s.4;
                        wages += s.4;
                        unpaid[i] = 0;
                    } else {
                        unpaid[i] += 1;
                        if unpaid[i] >= 3 {
                            quit.push((s.0, s.3.clone()));
                        }
                    }
                }
                // The tenant's rent goes to the owner.
                if h.tenant.is_some() && h.rent > 0 {
                    let paid = h.rent.min(till);
                    till -= paid;
                    rent_paid += paid;
                    costs += paid;
                }
                // Weekly: reputation drifts, towns stir, bad weeks happen.
                if (day + 1) % 7 == 0 {
                    h.reputation = (h.reputation
                        + match h.policy.as_str() {
                            "cheap" => 0.3,
                            "dear" => -0.3,
                            _ => (5.0 - h.reputation) * 0.1,
                        })
                    .clamp(0.0, 10.0);
                    if h.kind == "settlement" {
                        if let Some(s) = town {
                            let push = match h.policy.as_str() {
                                "low" => -1,
                                "high" => 1,
                                "crushing" => 2,
                                _ => {
                                    if unrest > 2 {
                                        -1
                                    } else {
                                        0
                                    }
                                }
                            };
                            let guards = staff.iter().filter(|x| x.2 == "guard").count() as i32 / 3;
                            self.db
                            .execute("UPDATE settlements SET unrest = MAX(0, MIN(10, unrest + ?2)), prosperity = MAX(0.5, prosperity - 0.02 * MAX(0, unrest - 5)) WHERE location_id = ?1", params![s.location_id, push - guards])
                            .map_err(err)?;
                            // The taxes of the days to come feel the town's mood as it is now.
                            unrest = self
                                .db
                                .query_row("SELECT unrest FROM settlements WHERE location_id = ?1", params![s.location_id], |r| r.get(0))
                                .map_err(err)?;
                            if unrest >= 9 && referee.happens(0.15) {
                                self.db.execute("UPDATE holdings SET owner_id = NULL WHERE id = ?1", params![id]).map_err(err)?;
                                events.push(self.log_event("rebellion", Some(s.location_id), json!({ "name": h.name, "holding": id }))?);
                                trouble.push("the townsfolk rose up and threw off their ruler".into());
                                break;
                            } else if unrest >= 7 && referee.happens(0.25) {
                                let cost = (TOWN_TAX[size] as f64 * referee.range(2, 6) as f64) as i64;
                                let paid = cost.min(till);
                                till -= paid;
                                lose("riot damage", paid);
                                trouble.push("riots in the streets".into());
                            }
                        }
                    } else if k.takings > 0.0 && referee.happens(0.06 + 0.01 * unrest as f64) {
                        let what = ["a break-in", "spoiled stock", "a brawl that smashed the place up", "a fire in the back", "a cheating supplier"]
                            [referee.range(0, 4) as usize];
                        let cost = (h.value as f64 * (0.005 + 0.025 * referee.unit())).round() as i64;
                        let paid = cost.min(till);
                        till -= paid;
                        lose(what, paid);
                        costs += paid;
                        if cost as f64 > h.value as f64 * 0.02 {
                            h.condition = "damaged".into();
                        }
                        trouble.push(what.into());
                    }
                }
            }
            // Into the ledger: what came in first, so the till always covers what goes out.
            if takings > 0 {
                self.transfer(WORLD_ACCOUNT, h.account, takings, "takings")?;
            }
            for (i, s) in staff.iter().enumerate() {
                if skims[i] > 0 {
                    self.transfer(WORLD_ACCOUNT, self.purse(s.1)?, skims[i], "skimmed")?;
                }
            }
            if upkeep_paid > 0 {
                self.transfer(h.account, WORLD_ACCOUNT, upkeep_paid, "upkeep")?;
            }
            for (i, s) in staff.iter().enumerate() {
                if pay[i] > 0 {
                    self.transfer(h.account, self.purse(s.1)?, pay[i], "wages")?;
                }
            }
            if rent_paid > 0 {
                let to = match h.owner {
                    Some(o) => self.purse(o)?,
                    None => WORLD_ACCOUNT,
                };
                self.transfer(h.account, to, rent_paid, "rent")?;
            }
            for (what, amount) in losses.into_iter().filter(|l| l.1 > 0) {
                self.transfer(h.account, WORLD_ACCOUNT, amount, what)?;
            }
            for (i, s) in staff.iter().enumerate() {
                if quit.iter().any(|q| q.0 == s.0) {
                    self.db.execute("UPDATE jobs SET status = 'quit', unpaid = ?2 WHERE id = ?1", params![s.0, unpaid[i]]).map_err(err)?;
                } else if unpaid[i] != unpaid_before[i] {
                    self.db.execute("UPDATE jobs SET unpaid = ?2 WHERE id = ?1", params![s.0, unpaid[i]]).map_err(err)?;
                }
            }
            if h.condition == "struggling" && till > 0 && costs < takings {
                h.condition = "sound".into();
            }
            for (_, name) in &quit {
                events.push(self.log_event("staff_quit", h.location, json!({ "name": name, "holding": id }))?);
            }
            let recent = json!({ "days": days, "takings": takings, "costs": costs, "wages": wages, "skim": skim, "trouble": trouble, "quit": quit.iter().map(|q| q.1.clone()).collect::<Vec<_>>(), "owner_hours": 0.0 });
            self.db
                .execute(
                    "UPDATE holdings SET updated_at = ?2, reputation = ?3, condition = ?4, recent = ?5 WHERE id = ?1",
                    params![id, h.updated_at + days * DAY, h.reputation, h.condition, recent.to_string()],
                )
                .map_err(err)?;
            Ok(events)
        }

        /// Every holding at a place, brought up to the present (world.rs calls this when catching up).
        pub fn run_holdings_at(&self, referee: &mut Referee, location: i64) -> Result<Vec<i64>> {
            let ids: Vec<i64> = {
                let mut stmt = self.db.prepare("SELECT id FROM holdings WHERE location_id = ?1").map_err(err)?;
                let rows = stmt.query_map(params![location], |r| r.get(0)).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let mut events = Vec::new();
            for id in ids {
                events.extend(self.run_holding(referee, id)?);
            }
            Ok(events)
        }

        fn size_word(level: i32) -> &'static str {
            ["small", "modest", "sizable", "large", "grand"][(level - 1).clamp(0, 4) as usize]
        }

        /// How a holding is doing, in words, with what's in its till.
        fn report(&self, id: i64, pname: &str) -> Result<String> {
            let h = self.holding(id)?;
            let till = self.money(self.balance(h.account)?)?;
            let mut line = if h.kind == "settlement" {
                let (unrest, prosperity): (i32, f64) = self
                    .db
                    .query_row("SELECT unrest, prosperity FROM settlements WHERE location_id = ?1", params![h.location.unwrap_or(0)], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()
                    .map_err(err)?
                    .unwrap_or((0, 1.0));
                let mood = match unrest {
                    0..=2 => "content",
                    3..=4 => "grumbling",
                    5..=6 => "restless",
                    7..=8 => "angry",
                    _ => "on the edge of revolt",
                };
                let fortunes = if prosperity >= 1.15 {
                    "thriving"
                } else if prosperity >= 0.95 {
                    "getting by"
                } else {
                    "struggling"
                };
                format!(
                    "{} is {pname}'s to rule: taxes are {}, the people are {mood}, the town is {fortunes}. The treasury holds {till}.",
                    h.name, h.policy
                )
            } else {
                let k = kind_info(&h.kind);
                let rep = match h.reputation {
                    r if r >= 7.5 => "well liked",
                    r if r >= 4.0 => "known well enough",
                    _ => "poorly thought of",
                };
                let prices = if k.takings > 0.0 { format!(", its prices {}", h.policy) } else { String::new() };
                let whose =
                    if h.tenant.is_some() && h.owner.map(|o| Some(o) != self.player().ok().flatten()).unwrap_or(true) { "rents" } else { "owns" };
                format!(
                    "{pname} {whose} {} ({}, {}): {}, {rep}{prices}. Its till holds {till}.",
                    h.name,
                    Self::size_word(h.level),
                    k.kind,
                    h.condition
                )
            };
            let days = h.recent["days"].as_i64().unwrap_or(0);
            if days > 0 {
                line += &format!(
                    " Over the last {days} day{}: takings {}, costs {}{}.",
                    if days == 1 { "" } else { "s" },
                    self.money(h.recent["takings"].as_i64().unwrap_or(0))?,
                    self.money(h.recent["costs"].as_i64().unwrap_or(0))?,
                    match h.recent["wages"].as_i64().unwrap_or(0) {
                        0 => String::new(),
                        w => format!(", wages {}", self.money(w)?),
                    }
                );
            }
            let trouble: Vec<String> =
                h.recent["trouble"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default();
            if !trouble.is_empty() {
                line += &format!(" Trouble: {}.", trouble.join(", "));
            }
            let quit: Vec<String> =
                h.recent["quit"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default();
            if !quit.is_empty() {
                line += &format!(" Quit over unpaid wages: {}.", quit.join(", "));
            }
            let staff = self.staff_of(id)?;
            if !staff.is_empty() {
                line += &format!(" Staff: {}.", staff.iter().map(|s| format!("{} ({})", s.3, s.2)).collect::<Vec<_>>().join(", "));
            } else if kind_info(&h.kind).staff > 0.0 {
                line += " Nobody works there.";
            }
            Ok(line)
        }

        /// For the scene when the player arrives somewhere they own or rent.
        pub fn holding_note(&self, referee: &mut Referee, here: i64, pid: i64, pname: &str) -> Result<Option<String>> {
            let ids: Vec<i64> = {
                let mut stmt =
                    self.db.prepare("SELECT id FROM holdings WHERE location_id = ?1 AND (owner_id = ?2 OR tenant_id = ?2)").map_err(err)?;
                let rows = stmt.query_map(params![here, pid], |r| r.get(0)).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let mut lines = Vec::new();
            for id in ids {
                self.run_holding(referee, id)?;
                lines.push(self.report(id, pname)?);
            }
            Ok((!lines.is_empty()).then(|| format!("<holding>\n{}\n</holding>", lines.join("\n"))))
        }

        /// A vacant or for sale place named in a town: an existing building there by name, or one
        /// found on the market ("a house").
        fn property_for(&self, here: i64, words: &str) -> Result<Option<i64>> {
            let want = crate::world::build::simplify(words);
            if want.len() >= 3 {
                let mut stmt = self.db.prepare("SELECT l.id, l.name FROM locations l JOIN knowledge k ON k.subject = 'location' AND k.subject_id = l.id WHERE l.kind IN ('building', 'other', 'dock', 'yard', 'market', 'hall', 'ship')").map_err(err)?;
                let rows: Vec<(i64, String)> =
                    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
                let town = self.settlement_of(here)?.map(|s| s.location_id);
                for (id, name) in rows {
                    let n = crate::world::build::simplify(&name);
                    if n.len() >= 3 && (want.contains(&n) || n.contains(&want)) && self.settlement_of(id)?.map(|s| s.location_id) == town {
                        return Ok(Some(id));
                    }
                }
            }
            Ok(None)
        }

        /// Who owns a place: its holding's owner, whoever runs a business there, or whoever lives
        /// there. None when it stands vacant.
        fn owner_of_place(&self, loc: i64) -> Result<Option<i64>> {
            if let Some(o) = self
                .db
                .query_row("SELECT owner_id FROM holdings WHERE location_id = ?1 AND kind <> 'settlement'", params![loc], |r| {
                    r.get::<_, Option<i64>>(0)
                })
                .optional()
                .map_err(err)?
            {
                return Ok(o);
            }
            let vendor: Option<i64> = self
                .db
                .query_row(
                    "SELECT e.id FROM entities e JOIN vendors v ON v.entity_id = e.id WHERE e.location_id = ?1 AND e.alive = 1 ORDER BY e.id LIMIT 1",
                    params![loc],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)?;
            if vendor.is_some() {
                return Ok(vendor);
            }
            self.db
                .query_row("SELECT entity_id FROM npc_minds WHERE home_id = ?1 ORDER BY entity_id LIMIT 1", params![loc], |r| r.get(0))
                .optional()
                .map_err(err)
        }

        /// Buys or rents a place. `place` is where it is when the player pointed at it, `seller` the
        /// person here they're dealing with.
        pub fn acquire(
            &self,
            referee: &mut Referee,
            key: &str,
            pid: i64,
            pname: &str,
            here: i64,
            place: Option<i64>,
            seller: Option<&Body>,
            words: &str,
            ability: f64,
        ) -> Result<String> {
            let renting = has_any(words, &["rent", "lease", "to let"]);
            let wanted_kind = kind_from(words);
            // A town, from whoever rules it.
            if wanted_kind == Some("settlement") {
                let Some(town) = self.settlement_of(here)? else {
                    return Ok(format!("{pname} wants to buy the land here, but there's no town to buy."));
                };
                let Some(ruler) = seller.filter(|b| {
                    let d: String = self
                        .db
                        .query_row("SELECT detail || ' ' || name FROM entities WHERE id = ?1", params![b.id], |r| r.get(0))
                        .unwrap_or_default();
                    has_any(&d, &RULER)
                }) else {
                    return Ok(format!("{pname} would have to deal with whoever rules {} for that.", self.location_name(town.location_id)?));
                };
                return self.buy(referee, key, pid, pname, town.location_id, "settlement", Some(ruler), false, ability, 4.0);
            }
            // A place that's plainly something else isn't what they asked for: renting "the empty
            // pitch by the weighbeam" from the market keeper is a stall, not the whole market, and
            // never a house (playtest 3).
            let fits = |l: i64| -> Result<bool> {
                let Some(want) = wanted_kind else { return Ok(true) };
                let about: String =
                    self.db.query_row("SELECT name || ' ' || summary FROM locations WHERE id = ?1", params![l], |r| r.get(0)).map_err(err)?;
                Ok(kind_from(&about).is_none_or(|k| k == want))
            };
            let pointed = match place {
                Some(l) if fits(l)? => Some(l),
                _ => None,
            };
            let named = match self.property_for(here, words)? {
                Some(l) if fits(l)? => Some(l),
                _ => None,
            };
            let mut loc = pointed.or(named);
            // Rooms belong to their building.
            if let Some(l) = loc
                && self.location_kind(l)? == "room"
            {
                loc = self.parent_of(l)?.or(Some(l));
            }
            let loc = match loc {
                Some(l) => l,
                None => {
                    // Nothing named: something of the kind they want, on the market in this town.
                    if self.settlement_of(here)?.is_none() {
                        return Ok(format!("{pname} wants to buy property, but there's nothing for sale out here."));
                    }
                    let kind = wanted_kind.unwrap_or("house");
                    let name = generic_property(kind);
                    let spot = if kind == "stall" { "other" } else { "building" };
                    let id = self.add_location(Some(here), spot, &name, 0, "generated")?;
                    let up = if renting { "to let" } else { "up for sale" };
                    self.db
                        .execute("UPDATE locations SET summary = ?2 WHERE id = ?1", params![id, format!("A {kind} standing empty, {up}.")])
                        .map_err(err)?;
                    self.add_route(here, id, "door", 0.05, 0)?;
                    self.learn("location", id, "known")?;
                    id
                }
            };
            let summary: String =
                self.db.query_row("SELECT name || ' ' || summary FROM locations WHERE id = ?1", params![loc], |r| r.get(0)).map_err(err)?;
            let kind = kind_from(&summary).filter(|k| *k != "settlement").or(wanted_kind.filter(|k| *k != "settlement")).unwrap_or("house");
            let owner = self.owner_of_place(loc)?;
            if owner == Some(pid) {
                return Ok(format!("{} is already {pname}'s.", self.location_name(loc)?));
            }
            let owner_body = match owner {
                Some(o) => match seller.filter(|b| b.id == o) {
                    Some(b) => Some(b.clone()),
                    None => {
                        let name = self.body_name(o)?;
                        return Ok(format!("{pname} would have to deal with {name}, who owns {}.", self.location_name(loc)?));
                    }
                },
                None => None,
            };
            self.buy(referee, key, pid, pname, loc, kind, owner_body.as_ref(), renting, ability, 2.0)
        }

        fn buy(
            &self,
            referee: &mut Referee,
            key: &str,
            pid: i64,
            pname: &str,
            loc: i64,
            kind: &str,
            owner: Option<&Body>,
            renting: bool,
            ability: f64,
            attachment: f64,
        ) -> Result<String> {
            let place = self.location_name(loc)?;
            let value = self.worth(loc, kind)?;
            let greed = match owner {
                Some(o) => self.greed(o.id)?,
                None => 50.0,
            };
            let daily_rent = (value as f64 * 0.0025).round().max(1.0) as i64;
            let ask = if renting { daily_rent * 7 } else { (value as f64 * (1.0 + greed / 300.0)).round() as i64 };
            let price = match owner {
                Some(o) => self.haggled(o.id, ask, true)?,
                None => ask,
            };
            let purse = self.purse(pid)?;
            let have = self.balance(purse)?;
            let what = if renting { format!("{} a week to rent {place}", self.money(price)?) } else { format!("{} for {place}", self.money(price)?) };
            if have < price {
                return Ok(format!("{pname} would need {what}, and only has {}.", self.money(have)?));
            }
            if let Some(o) = owner {
                // Owners have to be talked into it; greed and a fat offer help.
                let difficulty = o.shrewd() + attachment - (greed - 50.0) / 20.0 - if renting { 2.0 } else { 0.0 };
                let c = self.check_once(referee, key, ability, difficulty)?;
                if !c.degree.succeeded() {
                    return Ok(format!("{pname} offers {what} to {}, who won't {}.", o.name, if renting { "let it" } else { "sell" }));
                }
            }
            let now = self.now()?;
            let existing: Option<i64> = self
                .db
                .query_row("SELECT id FROM holdings WHERE location_id = ?1 AND kind = ?2", params![loc, kind], |r| r.get(0))
                .optional()
                .map_err(err)?;
            let id = match existing {
                Some(id) => id,
                None => self.add_holding(kind, &place, Some(loc), owner.map(|o| o.id), value, 0, 0)?,
            };
            if renting {
                // A week paid ahead goes into the place's till, and the rent comes out of it daily.
                let account: i64 = self.db.query_row("SELECT account_id FROM holdings WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                self.transfer(purse, account, price, &format!("rent for {place}"))?;
                self.db
                    .execute("UPDATE holdings SET tenant_id = ?2, rent = ?3, updated_at = ?4 WHERE id = ?1", params![id, pid, daily_rent, now])
                    .map_err(err)?;
            } else {
                let to = match owner {
                    Some(o) => self.purse(o.id)?,
                    None => WORLD_ACCOUNT,
                };
                self.transfer(purse, to, price, &format!("bought {place}"))?;
                self.db
                    .execute(
                        "UPDATE holdings SET owner_id = ?2, tenant_id = NULL, rent = 0, value = ?3, updated_at = ?4 WHERE id = ?1",
                        params![id, pid, value, now],
                    )
                    .map_err(err)?;
            }
            self.learn("location", loc, "known")?;
            let mut line = if renting {
                format!("{pname} rents {place} for {}, a week paid ahead.", self.money(price)?)
            } else {
                format!("{pname} buys {place} for {}. It's theirs now.", self.money(price)?)
            };
            if let Some(o) = owner
                && kind != "settlement"
                && kind_info(kind).takings > 0.0
                && !renting
            {
                line += &format!(" {}'s own goods stay {}'s; the place itself is {pname}'s.", o.name, o.name);
            }
            line += &format!(" {pname} has {} left.", self.money(self.balance(purse)?)?);
            Ok(line)
        }

        /// Takes someone on to work at the player's holding here.
        pub fn hire_staff(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, who: &Body, holding: i64, words: &str) -> Result<String> {
            let h = self.holding(holding)?;
            let k = kind_info(&h.kind);
            if who.hostile || who.kind == "creature" {
                return Ok(format!("{pname} offers {} work at {}; that's not going to happen.", who.name, h.name));
            }
            let active: Option<i64> = self
                .db
                .query_row("SELECT id FROM jobs WHERE worker_id = ?1 AND holding_id = ?2 AND status = 'active'", params![who.id, holding], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(err)?;
            if active.is_some() {
                return Ok(format!("{} already works at {}.", who.name, h.name));
            }
            let role = if has_any(words, &["manage", "manager", "run", "steward", "in charge"]) {
                "manager"
            } else if has_any(words, &["guard", "watch", "protect", "bouncer", "garrison"]) {
                "guard"
            } else {
                "worker"
            };
            let skill = if role == "guard" { "melee" } else { k.skill };
            let wage = self.haggled(
                who.id,
                (self.wage_of(h.location.unwrap_or(0), who.id, skill, role == "guard")? as f64 * if role == "manager" { 1.5 } else { 1.0 }).round()
                    as i64,
                true,
            )?;
            let purse = self.purse(pid)?;
            if self.balance(purse)? < wage {
                return Ok(format!("{} would want {} a day, more than {pname} has.", who.name, self.money(wage)?));
            }
            if let Some(t) = self
                .db
                .query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![who.id], |r| r.get::<_, i32>(0))
                .optional()
                .map_err(err)?
            {
                let difficulty = who.shrewd() - 3.0 - (self.greed(who.id)? - 50.0) / 25.0 - 0.3 * t as f64;
                if t <= -4 || !self.check_once(referee, key, 6.0, difficulty)?.degree.succeeded() {
                    return Ok(format!("{pname} offers {} work at {} for {} a day; they turn it down.", who.name, h.name, self.money(wage)?));
                }
            }
            self.transfer(purse, self.purse(who.id)?, wage, "a day's wages")?;
            let now = self.now()?;
            self.db
                .execute(
                    "INSERT INTO jobs (worker_id, holding_id, role, skill, wage, since) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![who.id, holding, role, skill, wage, now],
                )
                .map_err(err)?;
            self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![who.id]).map_err(err)?;
            if let Some(l) = h.location {
                self.move_entity(who.id, l)?;
            }
            self.db
                .execute("UPDATE npc_minds SET activity = ?2 WHERE entity_id = ?1", params![who.id, format!("working at {} for {pname}", h.name)])
                .map_err(err)?;
            if self.balance(h.account)? < wage * 3 {
                return Ok(format!(
                    "{pname} takes {} on at {} as {role} for {} a day, the first day paid now. Wages come out of its till, which is nearly empty.",
                    who.name,
                    h.name,
                    self.money(wage)?
                ));
            }
            Ok(format!(
                "{pname} takes {} on at {} as {role} for {} a day, the first day paid now; after that wages come out of its till.",
                who.name,
                h.name,
                self.money(wage)?
            ))
        }

        /// Lets someone go from a holding of the player's.
        pub fn fire_staff(&self, pname: &str, id: i64, pid: i64) -> Result<Option<String>> {
            let row: Option<(i64, String, String)> = self
            .db
            .query_row(
                "SELECT j.id, e.name, h.name FROM jobs j JOIN holdings h ON h.id = j.holding_id JOIN entities e ON e.id = j.worker_id WHERE j.worker_id = ?1 AND j.status = 'active' AND (h.owner_id = ?2 OR h.tenant_id = ?2)",
                params![id, pid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(err)?;
            let Some((job, name, place)) = row else { return Ok(None) };
            self.db.execute("UPDATE jobs SET status = 'fired' WHERE id = ?1", params![job]).map_err(err)?;
            self.db.execute("UPDATE npc_minds SET activity = '', trust = MAX(-10, trust - 1) WHERE entity_id = ?1", params![id]).map_err(err)?;
            Ok(Some(format!("{pname} lets {name} go from {place}.")))
        }

        /// Runs something the player owns or rents here. `words` says what they do.
        pub fn manage(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, here: i64, words: &str, ability: f64) -> Result<Vec<String>> {
            let Some(id) = self.holding_here(here, pid)? else { return Ok(vec![format!("{pname} has nothing of their own to run here.")]) };
            self.run_holding(referee, id)?;
            let mut h = self.holding(id)?;
            let k = kind_info(&h.kind);
            let mut lines = Vec::new();
            let purse = self.purse(pid)?;
            let coins: Vec<(String, i64)> = self.coins()?;
            let daily_costs = (h.value as f64 * k.upkeep).round() as i64 + self.staff_of(id)?.iter().map(|s| s.4).sum::<i64>() + h.rent;
            let owner = h.owner == Some(pid);
            // Selling it comes first; nothing else matters after.
            if owner && has_any(words, &["sell it", "sell the", "sell my", "put it up for sale", "get rid of", "sell up"]) {
                let offer = (self.worth(h.location.unwrap_or(here), &h.kind)? as f64 * (0.75 + 0.1 * referee.unit())).round() as i64;
                self.transfer(WORLD_ACCOUNT, purse, offer, &format!("sold {}", h.name))?;
                let till = self.balance(h.account)?;
                if till > 0 {
                    self.transfer(h.account, purse, till, "the till, on selling")?;
                }
                self.db.execute("UPDATE holdings SET owner_id = NULL, tenant_id = NULL WHERE id = ?1", params![id]).map_err(err)?;
                self.db.execute("UPDATE jobs SET status = 'quit' WHERE holding_id = ?1 AND status = 'active'", params![id]).map_err(err)?;
                return Ok(vec![format!(
                    "{pname} sells {} for {}, plus what was in its till. {pname} now has {}.",
                    h.name,
                    self.money(offer)?,
                    self.money(self.balance(purse)?)?
                )]);
            }
            if has_any(words, &["collect", "takings", "profit", "earnings", "withdraw", "take the money", "empty the till", "cash out", "take what"])
            {
                let float = daily_costs * 3;
                let take = (self.balance(h.account)? - float).max(0);
                if take > 0 {
                    self.transfer(h.account, purse, take, "collected takings")?;
                    lines.push(format!(
                        "{pname} takes {} from {}, leaving enough for a few days' costs. {pname} now has {}.",
                        self.money(take)?,
                        h.name,
                        self.money(self.balance(purse)?)?
                    ));
                } else {
                    lines.push(format!("{pname} looks in the till at {}: there's nothing to spare beyond a few days' costs.", h.name));
                }
            }
            if has_any(words, &["deposit", "put in", "pay in", "top up", "fund the", "add money", "put money", "leave money"]) {
                let amount = parse_money(words, &coins).unwrap_or(daily_costs.max(1) * 7).min(self.balance(purse)?);
                if amount > 0 {
                    self.transfer(purse, h.account, amount, "paid in")?;
                    lines.push(format!("{pname} puts {} into {}'s till.", self.money(amount)?, h.name));
                } else {
                    lines.push(format!("{pname} has nothing to put into {}.", h.name));
                }
            }
            let policy = if h.kind == "settlement" {
                if has_any(words, &["lower tax", "cut tax", "low tax", "ease tax", "reduce tax"]) {
                    Some("low")
                } else if has_any(words, &["crushing", "squeeze", "bleed them"]) {
                    Some("crushing")
                } else if has_any(words, &["raise tax", "higher tax", "high tax", "increase tax"]) {
                    Some(if h.policy == "high" { "crushing" } else { "high" })
                } else if has_any(words, &["fair tax", "normal tax"]) {
                    Some("fair")
                } else {
                    None
                }
            } else if k.takings > 0.0 {
                if has_any(words, &["cheap", "lower price", "cut price", "undercut", "discount"]) {
                    Some("cheap")
                } else if has_any(words, &["dearer", "raise price", "raise the price", "higher price", "premium", "expensive"]) {
                    Some("dear")
                } else if has_any(words, &["fair price", "normal price"]) {
                    Some("fair")
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(p) = policy {
                h.policy = p.into();
                self.db.execute("UPDATE holdings SET policy = ?2 WHERE id = ?1", params![id, p]).map_err(err)?;
                lines.push(if h.kind == "settlement" {
                    format!("{pname} sets taxes in {} to {p}.", h.name)
                } else {
                    format!("{pname} sets {}'s prices to {p}.", h.name)
                });
            }
            if has_any(words, &["repair", "fix up", "rebuild", "mend"]) && h.condition == "damaged" {
                let cost = (h.value as f64 * 0.02).round() as i64;
                if self.balance(purse)? >= cost {
                    self.transfer(purse, WORLD_ACCOUNT, cost, "repairs")?;
                    self.db.execute("UPDATE holdings SET condition = 'sound' WHERE id = ?1", params![id]).map_err(err)?;
                    lines.push(format!("{pname} pays {} to have {} repaired.", self.money(cost)?, h.name));
                } else {
                    lines.push(format!("Repairs to {} would cost {}, more than {pname} has.", h.name, self.money(cost)?));
                }
            }
            // Building something: bigger premises, or works for a town.
            let town_works: [(&[&str], &str, Value); 4] = [
                (&["wall", "palisade", "fortif*", "defenses", "defences"], "walls", json!({ "danger": -1 })),
                (&["watch", "garrison", "patrol", "barracks", "militia"], "a town watch", json!({ "unrest": -2 })),
                (&["market", "road", "bridge", "harbor", "harbour", "port", "trade"], "better trade", json!({ "prosperity": 0.08 })),
                (
                    &["temple", "shrine", "school", "hospital", "a well", "wells", "granary"],
                    "public works",
                    json!({ "unrest": -1, "prosperity": 0.03 }),
                ),
            ];
            let building =
                has_any(words, &["build", "fund", "construct", "commission", "expand", "upgrade", "enlarge", "renovate", "improve", "extend"]);
            if building && h.kind == "settlement" {
                if let Some((_, what, effect)) = town_works.iter().find(|(w, _, _)| has_any(words, w)) {
                    let size = self.settlement_of(here)?.map(|s| s.size).unwrap_or(0).min(5);
                    let cost = TOWN_TAX[size] * 30;
                    if self.balance(h.account)? + self.balance(purse)? < cost {
                        lines.push(format!("{what} would cost {}, more than {pname} and the treasury have.", self.money(cost)?));
                    } else {
                        let from_treasury = cost.min(self.balance(h.account)?);
                        if from_treasury > 0 {
                            self.transfer(h.account, WORLD_ACCOUNT, from_treasury, what)?;
                        }
                        if cost > from_treasury {
                            self.transfer(purse, WORLD_ACCOUNT, cost - from_treasury, what)?;
                        }
                        self.add_project(
                            "build",
                            what,
                            h.location.unwrap_or(here),
                            Some(pid),
                            60.0 + 20.0 * size as f64,
                            10,
                            json!({ "settle": effect, "town": h.location }),
                        )?;
                        lines.push(format!("{pname} pays {} to have {what} built in {}. It will take weeks.", self.money(cost)?, h.name));
                    }
                }
            } else if building && h.kind != "settlement" {
                if h.level >= 5 {
                    lines.push(format!("{} is as big as it can get.", h.name));
                } else {
                    let cost = (self.worth(h.location.unwrap_or(here), &h.kind)? as f64 * 0.5 * h.level as f64).round() as i64;
                    if self.balance(purse)? < cost {
                        lines.push(format!("Expanding {} would cost {}, more than {pname} has.", h.name, self.money(cost)?));
                    } else {
                        self.transfer(purse, WORLD_ACCOUNT, cost, "expansion")?;
                        self.add_project(
                            "build",
                            &format!("expanding {}", h.name),
                            h.location.unwrap_or(here),
                            Some(pid),
                            12.0 * h.level as f64,
                            3,
                            json!({ "upgrade": id }),
                        )?;
                        lines.push(format!("{pname} pays {} to have {} expanded. The work will take a while.", self.money(cost)?, h.name));
                    }
                }
            }
            if has_any(words, &["audit", "books", "ledger", "accounts", "inspect", "check on the staff", "look into"]) {
                let staff = self.staff_of(id)?;
                let mut caught = Vec::new();
                for s in &staff {
                    if self.honesty(s.1)? >= 45.0 {
                        continue;
                    }
                    let hide = self.effective_rank(s.1, "deception")? as f64 * 1.5 + self.body(s.1)?.tier as f64 * 2.0;
                    let eye = ability + crate::npc::growth::rank_bonus(self.effective_rank(pid, "lore")?);
                    if self.check_once(referee, &format!("{key}:audit:{}", s.1), eye, 4.0 + hide)?.degree.succeeded() {
                        caught.push(s.3.clone());
                        let f = crate::npc::knowledge::FactIn {
                            kind: "theft".into(),
                            summary: format!("{} has been skimming from {}.", s.3, h.name),
                            actor: Some(s.1),
                            victim: Some(pid),
                            location: h.location,
                            juice: 2,
                            crime: true,
                        };
                        self.witnessed(&f, &[pid])?;
                    }
                }
                lines.push(if caught.is_empty() {
                    format!("{pname} goes over the books at {}: nothing looks wrong.", h.name)
                } else {
                    format!("{pname} goes over the books at {} and finds money missing: {} has been skimming.", h.name, caught.join(" and "))
                });
            }
            lines.push(self.report(id, pname)?);
            Ok(lines)
        }

        /// A finished project that changes a holding or a town (world.rs).
        pub fn apply_project_result(&self, result: &Value) -> Result<()> {
            if let Some(id) = result["upgrade"].as_i64() {
                self.db.execute("UPDATE holdings SET level = MIN(5, level + 1) WHERE id = ?1", params![id]).map_err(err)?;
            }
            if let (Some(e), Some(town)) = (result.get("settle"), result["town"].as_i64()) {
                if let Some(d) = e["danger"].as_i64() {
                    self.db.execute("UPDATE locations SET danger = MAX(0, MIN(10, danger + ?2)) WHERE id = ?1", params![town, d]).map_err(err)?;
                }
                if let Some(u) = e["unrest"].as_i64() {
                    self.db
                        .execute("UPDATE settlements SET unrest = MAX(0, MIN(10, unrest + ?2)) WHERE location_id = ?1", params![town, u])
                        .map_err(err)?;
                }
                if let Some(p) = e["prosperity"].as_f64() {
                    self.db
                        .execute("UPDATE settlements SET prosperity = MAX(0.5, MIN(1.8, prosperity + ?2)) WHERE location_id = ?1", params![town, p])
                        .map_err(err)?;
                }
            }
            Ok(())
        }

        /// Holdings someone owns, for the narrator's picture of a person (and the player's own).
        pub fn holdings_of(&self, owner: i64) -> Result<Vec<String>> {
            let mut stmt = self.db.prepare("SELECT name, kind FROM holdings WHERE owner_id = ?1 OR tenant_id = ?1 ORDER BY id").map_err(err)?;
            let rows = stmt.query_map(params![owner], |r| Ok(format!("{} ({})", r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }
    }
}

pub(crate) mod work {
    //! Work and wages (shared by the party, errands, staff and the player's own jobs).
    //!
    //! - **Wages** follow the local cost of living (a day's labor costs what a day of service does
    //!   there), scaled by skill rank, and by strength for anyone hired to fight.
    //! - **The player works** a job for hours: for someone here (their employer, who pays from their
    //!   own purse and only what they have), at their own business (it counts as being there), or
    //!   for day wages in a town. How it goes is a check of the skill the work needs: good work pays
    //!   a bonus and builds trust, bad work pays less, a disaster pays nothing and can get them
    //!   fired or hurt. It moves the clock, tires them and teaches the skill like any field practice.
    //! - Nobody in a town hires someone its law is looking for.

    use rusqlite::{OptionalExtension, params};

    use crate::npc::growth;
    use crate::npc::referee::{Degree, Referee};
    use crate::npc::resolve::Body;
    use crate::world::clock;
    use crate::world::{Result, World, err};

    /// What a day's work at each skill rank is worth, against an ordinary day's labor.
    const RANK_PAY: [f64; 6] = [0.7, 1.0, 1.4, 2.0, 3.0, 4.5];
    /// An ordinary day's labor in base units, in a modest town (the price of a day of service).
    const DAY_LABOR: i64 = 30;

    /// Roles by the words people use for them, with the skill each one needs.
    const ROLES: [(&[&str], &str, &str); 16] = [
        (&["guard", "watchman", "bouncer", "bodyguard", "sentry"], "guard", "melee"),
        (&["soldier", "mercenary", "sellsword", "fight"], "sellsword", "melee"),
        (&["cook", "kitchen", "bake", "baker"], "cook", "crafting"),
        (&["smith", "forge", "blacksmith", "carpent*", "build", "repair", "craft", "mason"], "craftsman", "crafting"),
        (&["clerk", "scribe", "bookkeep*", "accounts", "ledger", "copy", "tutor", "teach"], "clerk", "lore"),
        (&["heal", "physician", "nurse", "medic", "apothecar*", "herbal*"], "healer", "medicine"),
        (
            &["haul", "carry", "dock", "labor", "labour", "load", "dig", "farm", "field", "harvest", "the mine", "mines", "miner", "mining", "chop"],
            "laborer",
            "athletics",
        ),
        (&["sing", "bard", "perform", "play music", "dance", "entertain", "juggl*"], "performer", "persuasion"),
        (&["serve", "barmaid", "barkeep", "bartend*", "waiter", "wait tables", "pour", "server"], "server", "persuasion"),
        (&["sell", "shop", "stall", "trade", "merchant", "hawk"], "seller", "persuasion"),
        (&["hunt", "trap", "forage", "track"], "hunter", "survival"),
        (&["sail", "deckhand", "crew", "fish"], "deckhand", "sailing"),
        (&["courier", "messenger", "ride", "stable", "groom"], "courier", "riding"),
        (&["clean", "scrub", "sweep", "wash", "chores", "errand"], "laborer", "athletics"),
        (&["manage", "run the", "oversee", "steward"], "manager", "persuasion"),
        (&["magic", "enchant", "ward", "spell"], "mage", "magic"),
    ];

    /// The role and skill some words describe, if any.
    pub fn role_of(words: &str) -> Option<(&'static str, &'static str)> {
        ROLES.iter().find(|(keys, _, _)| crate::npc::words::any(words, keys)).map(|(_, role, skill)| (*role, *skill))
    }

    /// A stretch of time in words ("three hours", "2 days", "a week", "all day", "until dawn"), in
    /// minutes. None when the words name no span.
    pub fn span_minutes(words: &str, now: i64) -> Option<i64> {
        let w = words.to_lowercase();
        // Until a time of day ("the rest of the day", "until dark"), read before the units: "the
        // rest of the day" said in the evening is an hour or two, not a whole day (playtest 3 worked
        // a night through on it).
        let today = now.rem_euclid(clock::DAY);
        let until = |hour: i64| {
            let left = (hour * clock::HOUR - today).rem_euclid(clock::DAY);
            Some(if left == 0 { clock::HOUR } else { left.max(clock::HOUR) })
        };
        let said = |phrases: &[&str]| phrases.iter().any(|p| w.contains(p));
        let to_noon = said(&["rest of the morning"]) || (said(&["noon", "midday"]) && said(&["until", "till", "to the", "through to", "up to"]));
        if to_noon {
            // Said after noon and before evening, that noon is gone: an hour, not a shift through
            // the night to the next one.
            return if (12 * clock::HOUR..18 * clock::HOUR).contains(&today) { Some(clock::HOUR) } else { until(12) };
        }
        if said(&[
            "rest of the day",
            "rest of the afternoon",
            "until evening",
            "till evening",
            "until dark",
            "till dark",
            "until sundown",
            "till sundown",
            "until sunset",
            "till sunset",
            "until dusk",
            "till dusk",
        ]) {
            // Already evening: the day is all but done.
            return if !(5 * clock::HOUR..19 * clock::HOUR).contains(&today) { Some(clock::HOUR) } else { until(19) };
        }
        // "The rest of the night" in broad day: there's none left.
        if said(&["rest of the night"]) && (7 * clock::HOUR..17 * clock::HOUR).contains(&today) {
            return Some(clock::HOUR);
        }
        if said(&["rest of the night", "until morning", "till morning"]) {
            return until(7);
        }
        let unit = |t: &str| {
            Some(match t.trim_end_matches('s') {
                "minute" | "min" => 1,
                "hour" | "hr" => clock::HOUR,
                "day" => clock::DAY,
                "night" => 10 * clock::HOUR,
                "week" => clock::WEEK,
                "fortnight" => 2 * clock::WEEK,
                "month" => 30 * clock::DAY,
                "shift" => 8 * clock::HOUR,
                _ => return None,
            })
        };
        let t = crate::world::amounts::tokens(&w);
        if let Some(l) = (0..t.len()).find_map(|i| crate::world::amounts::length(&t, i, &unit)) {
            return Some((l.minutes.round() as i64).max(1));
        }
        if w.contains("all day") || w.contains("whole day") {
            return Some(10 * clock::HOUR);
        }
        if w.contains("tonight") || w.contains("by nightfall") || w.contains("by evening") {
            return Some((20 * clock::HOUR - today).max(clock::HOUR));
        }
        // Until the morning. A bare "tomorrow" says when, not how long ("I'll work tomorrow" is a
        // working day tomorrow, morning_start), so it names no span.
        if said(&["until tomorrow", "till tomorrow", "by tomorrow", "by morning", "by dawn", "until dawn", "till dawn", "overnight"]) {
            return until(7);
        }
        None
    }

    /// Minutes to wait before work the words put in the morning ("the morning tide", "at first
    /// light", "tomorrow") when it's evening or night now, or before work put "tomorrow" said in the
    /// day; 0 otherwise, or when the work is meant to run through the night.
    pub fn morning_start(words: &str, now: i64) -> i64 {
        let w = words.to_lowercase();
        let tod = now.rem_euclid(clock::DAY);
        let evening = !(4 * clock::HOUR..17 * clock::HOUR).contains(&tod);
        let morning = ["morning", "dawn", "first light", "tomorrow", "daybreak", "sunrise", "at six", "early tide"].iter().any(|p| w.contains(p));
        let through = [
            "until morning",
            "till morning",
            "until dawn",
            "till dawn",
            "until tomorrow",
            "till tomorrow",
            "through the night",
            "overnight",
            "all night",
            "tonight",
            "night shift",
        ]
        .iter()
        .any(|p| w.contains(p));
        if through {
            0
        } else if evening && morning {
            (6 * clock::HOUR - tod).rem_euclid(clock::DAY)
        } else if w.contains("tomorrow") {
            // Said in the day: first light the day after.
            clock::DAY + 6 * clock::HOUR - tod
        } else {
            0
        }
    }

    impl World {
        /// The night before work that starts in the morning: slept through, the clock to first light.
        fn wait_for_morning(&self, pname: &str, wait: i64) -> Result<Vec<String>> {
            if wait <= 0 {
                return Ok(Vec::new());
            }
            // Asked in the day for work tomorrow: the rest of the day passes awake, and only the night
            // is slept.
            let tod = self.now()?.rem_euclid(clock::DAY);
            let awake = if (6 * clock::HOUR..21 * clock::HOUR).contains(&tod) { (21 * clock::HOUR - tod).min(wait) } else { 0 };
            if awake > 0 {
                self.advance(awake)?;
            }
            self.set_resting("sleep")?;
            let t = self.advance(wait - awake)?;
            self.set_resting("")?;
            Ok(vec![if awake > 0 {
                format!("{pname} sees out the day, turns in and is up for work at {}.", clock::describe(t))
            } else {
                format!("{pname} turns in and is up for work at {}.", clock::describe(t))
            }])
        }

        /// Someone's rank at a skill, counting their trade: a smith is at least skilled at smithing
        /// even if nobody wrote it down.
        pub fn effective_rank(&self, id: i64, skill: &str) -> Result<i32> {
            if skill.is_empty() {
                return Ok(1);
            }
            let known: Option<i32> = self
                .db
                .query_row("SELECT rank FROM skills WHERE entity_id = ?1 AND skill = ?2", params![id, skill], |r| r.get(0))
                .optional()
                .map_err(err)?;
            let (detail, tier): (String, i32) =
                self.db.query_row("SELECT detail, tier FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            let trade = growth::skill_named(&detail).is_some_and(|s| s == skill) || role_of(&detail).is_some_and(|(_, s)| s == skill);
            let base = known.unwrap_or_else(|| self.skill_rank(id, skill).unwrap_or(1));
            Ok(if trade { base.max(((tier + 1) / 2).clamp(2, 4)) } else { base })
        }

        /// What a day of someone's work is worth here.
        pub fn wage_of(&self, loc: i64, id: i64, skill: &str, fighting: bool) -> Result<i64> {
            let day = self.fair_price(loc, "service", DAY_LABOR, 50)? as f64;
            let rank = self.effective_rank(id, skill)?.clamp(0, 5) as usize;
            let tier: i32 = self.db.query_row("SELECT tier FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
            let strength = if fighting { 1.0 + 0.35 * (tier - 2).max(0) as f64 } else { 1.0 };
            Ok((day * RANK_PAY[rank] * strength).round().max(1.0) as i64)
        }

        /// Whether the law of the settlement around `loc` is looking for someone.
        pub fn wanted_here(&self, loc: i64, who: i64) -> Result<bool> {
            let Some(s) = self.settlement_of(loc)? else { return Ok(false) };
            self.db
                .query_row("SELECT COUNT(*) > 0 FROM wanted WHERE location_id = ?1 AND entity_id = ?2", params![s.location_id, who], |r| r.get(0))
                .map_err(err)
        }

        /// The player works for a while. `employer` is who they work for, if anyone here.
        pub fn work(
            &self,
            referee: &mut Referee,
            key: &str,
            pid: i64,
            pname: &str,
            here: i64,
            employer: Option<&Body>,
            words: &str,
            ability: f64,
            foes: bool,
        ) -> Result<Vec<String>> {
            if foes {
                return Ok(vec![format!("{pname} can't work with enemies at hand.")]);
            }
            // Work for the morning asked for in the evening starts at first light: playtest 4's "work
            // the morning tide until the noon bell", sent at 19:19, worked fourteen hours overnight.
            let wait = morning_start(words, self.now()?);
            let now = self.now()? + wait;
            // A day's work is a working day, not twenty four hours of it.
            let minutes = match span_minutes(words, now).unwrap_or(8 * clock::HOUR) {
                m if m >= clock::DAY && m % clock::DAY == 0 => 10 * clock::HOUR,
                m => m,
            }
            .clamp(clock::HOUR, 14 * clock::HOUR);
            let hours = minutes as f64 / 60.0;
            // Their own business here: working it is being there.
            if employer.is_none()
                && let Some(h) = self.holding_here(here, pid)?
            {
                let (_, skill) = self.business_kind_of(h)?;
                self.add_owner_hours(h, hours)?;
                let mut lines = self.wait_for_morning(pname, wait)?;
                self.exert(pid, (hours * 4.0).round() as i32)?;
                let t = self.advance(minutes)?;
                self.set_meta("rested", "1")?;
                lines.push(format!("{pname} works at {} for {} hours, until {}.", self.holding_name(h)?, hours.round(), clock::describe(t)));
                if !skill.is_empty()
                    && let Some(r) = self.practice(pid, skill, growth::lesson(0.6) * hours / 4.0, false, 5)?
                {
                    lines.push(format!("{pname} has grown {r} at {skill}."));
                }
                return Ok(lines);
            }
            let detail = match employer {
                Some(b) => self.db.query_row("SELECT detail FROM entities WHERE id = ?1", params![b.id], |r| r.get::<_, String>(0)).map_err(err)?,
                None => String::new(),
            };
            let (role, skill) = role_of(words).or_else(|| role_of(&detail)).unwrap_or(("laborer", "athletics"));
            if self.wanted_here(here, pid)? {
                let friendly = match employer {
                    Some(b) => {
                        self.db
                            .query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![b.id], |r| r.get::<_, i32>(0))
                            .optional()
                            .map_err(err)?
                            .unwrap_or(0)
                            >= 4
                    }
                    None => false,
                };
                if !friendly {
                    return Ok(vec![format!("{pname} looks for work as a {role}, but nobody here will take on someone the law is looking for.")]);
                }
            }
            if employer.is_none() && self.settlement_of(here)?.is_none() {
                return Ok(vec![format!("{pname} looks for work, but there's nobody out here to work for.")]);
            }
            if let Some(b) = employer
                && b.hostile
            {
                return Ok(vec![format!("{pname} offers to work for {}, who has other ideas.", b.name)]);
            }
            // Already working for them, or asking to start.
            let existing: Option<i64> = match employer {
                Some(b) => self
                    .db
                    .query_row("SELECT id FROM jobs WHERE worker_id = ?1 AND employer_id = ?2 AND status = 'active'", params![pid, b.id], |r| {
                        r.get(0)
                    })
                    .optional()
                    .map_err(err)?,
                None => None,
            };
            let rank = self.effective_rank(pid, skill)?;
            if let (Some(b), None) = (employer, existing) {
                let trust = self
                    .db
                    .query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![b.id], |r| r.get::<_, i32>(0))
                    .optional()
                    .map_err(err)?
                    .unwrap_or(0);
                let difficulty = b.shrewd() - 2.0 - 0.3 * trust as f64 - growth::rank_bonus(rank);
                let c = self.check_once(referee, &format!("{key}:hired"), ability, difficulty)?;
                if !c.degree.succeeded() {
                    return Ok(vec![format!("{pname} asks {} for work as a {role}; {} has nothing for them.", b.name, b.name)]);
                }
                self.db
                    .execute(
                        "INSERT INTO jobs (worker_id, employer_id, role, skill, wage, since) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![pid, b.id, role, skill, self.wage_of(here, pid, skill, role == "guard" || role == "sellsword")?, now],
                    )
                    .map_err(err)?;
            }
            let c = self.check_once(referee, key, ability + growth::rank_bonus(rank), 5.0)?;
            let wage = self.wage_of(here, pid, skill, role == "guard" || role == "sellsword")? as f64 * hours / 8.0;
            let (factor, how) = match c.degree {
                Degree::CriticalSuccess => (1.3, "excellent work, and it's noticed"),
                Degree::Success => (1.0, "solid work"),
                Degree::Partial => (0.8, "passable work, nothing more"),
                Degree::Failure => (0.4, "poor work, and the pay is docked"),
                Degree::CriticalFailure => (0.0, "it goes badly wrong"),
            };
            let before = self.wait_for_morning(pname, wait)?;
            self.exert(pid, (hours * 5.0).round() as i32)?;
            let t = self.advance(minutes)?;
            self.set_meta("rested", "1")?;
            let mut pay = (wage * factor).round() as i64;
            let purse = self.purse(pid)?;
            let mut short = false;
            if pay > 0 {
                match employer {
                    Some(b) => {
                        let till = self.purse(b.id)?;
                        let have = self.balance(till)?;
                        if have < pay {
                            short = true;
                            pay = have;
                        }
                        if pay > 0 {
                            self.transfer(till, purse, pay, &format!("wages as a {role}"))?;
                        }
                    }
                    None => self.transfer(crate::world::economy::WORLD_ACCOUNT, purse, pay, &format!("day wages as a {role}"))?,
                }
            }
            let boss = employer.map(|b| format!(" for {}", b.name)).unwrap_or_default();
            let mut line = format!("{pname} works {} hours as a {role}{boss}, until {}: {how}.", hours.round(), clock::describe(t));
            if pay > 0 {
                line += &format!(" Paid {}", self.money(pay)?);
                if short {
                    line += ", all the money there is to pay them";
                }
                line += &format!("; {pname} now has {}.", self.money(self.balance(purse)?)?);
            } else {
                line += " No pay.";
            }
            if let Some(b) = employer {
                match c.degree {
                    Degree::CriticalSuccess => {
                        self.db.execute("UPDATE npc_minds SET trust = MIN(10, trust + 1) WHERE entity_id = ?1", params![b.id]).map_err(err)?;
                    }
                    Degree::CriticalFailure => {
                        self.db
                            .execute(
                                "UPDATE jobs SET status = 'fired' WHERE worker_id = ?1 AND employer_id = ?2 AND status = 'active'",
                                params![pid, b.id],
                            )
                            .map_err(err)?;
                        self.db.execute("UPDATE npc_minds SET trust = MAX(-10, trust - 1) WHERE entity_id = ?1", params![b.id]).map_err(err)?;
                        line += &format!(" {} lets them go.", b.name);
                    }
                    _ => {}
                }
            }
            if c.degree == Degree::CriticalFailure && matches!(role, "laborer" | "guard" | "sellsword" | "deckhand" | "craftsman") {
                let me = self.body(pid)?;
                self.harm(&me, 10, true)?;
                line += &format!(" {pname} gets hurt doing it, now {}.", crate::npc::resolve::after_hit(self.body(pid)?.health));
            }
            let mut lines = before;
            lines.push(line);
            if let Some(r) = self.practice(
                pid,
                skill,
                growth::lesson(crate::npc::referee::chance(ability + growth::rank_bonus(rank), 5.0)) * hours / 4.0,
                false,
                5,
            )? {
                lines.push(format!("{pname} has grown {r} at {skill}."));
            }
            Ok(lines)
        }

        /// One line for someone who works at one of the player's holdings.
        pub fn staff_line(&self, id: i64, player: &str) -> Result<Option<String>> {
            let row: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT j.role, h.name FROM jobs j JOIN holdings h ON h.id = j.holding_id WHERE j.worker_id = ?1 AND j.status = 'active' AND (h.owner_id = (SELECT id FROM entities WHERE kind = 'player' LIMIT 1) OR h.tenant_id = (SELECT id FROM entities WHERE kind = 'player' LIMIT 1)) LIMIT 1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
            Ok(row.map(|(role, name)| format!("Works at {player}'s {name} as {}.", if role == "manager" { "its manager" } else { &role })))
        }
    }
}

// endregion

// region: Time, scenarios and events

pub(crate) mod clock {
    //! World time. Minutes since the story began; days start at midnight. Time is one of the few
    //! numbers the player is allowed to see.

    use serde::Serialize;

    use crate::world::{Result, World};

    pub const HOUR: i64 = 60;
    pub const DAY: i64 = 24 * HOUR;
    pub const WEEK: i64 = 7 * DAY;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
    pub enum DayPart {
        Night,
        Dawn,
        Morning,
        Midday,
        Afternoon,
        Evening,
    }

    /// The time of day an opening scene is set at, from the first word for one it uses ("the
    /// evening tide", "at first light"), as minutes into the first day. None when it says none.
    /// Playtest 4's card opened at the evening tide and the world started at half past nine in the
    /// morning.
    pub fn opening_time(text: &str) -> Option<i64> {
        const WORDS: [(&str, i64); 19] = [
            ("first light", 6 * HOUR),
            ("daybreak", 6 * HOUR),
            ("sunrise", 6 * HOUR),
            ("dawn", 6 * HOUR),
            ("morning", 8 * HOUR + 30),
            ("midday", 12 * HOUR),
            ("noon", 12 * HOUR),
            ("afternoon", 15 * HOUR),
            ("evening", 18 * HOUR + 30),
            ("dusk", 19 * HOUR),
            ("sunset", 19 * HOUR),
            ("sundown", 19 * HOUR),
            ("twilight", 19 * HOUR),
            ("nightfall", 19 * HOUR + 30),
            ("tonight", 20 * HOUR),
            ("midnight", 23 * HOUR + 30),
            ("small hours", 23 * HOUR + 30),
            ("night", 21 * HOUR + 30),
            ("moonlight", 22 * HOUR),
        ];
        let mut t = crate::npc::words::normalize(text);
        // "The eveing bell": a letter left out of one of the long ones.
        for (word, _) in WORDS.iter().filter(|(w, _)| w.len() >= 7 && !w.contains(' ')) {
            for i in 1..word.len() {
                t = t.replace(&format!(" {}{} ", &word[..i], &word[i + 1..]), &format!(" {word} "));
            }
        }
        WORDS
            .iter()
            .filter_map(|(w, at)| crate::npc::words::positions(&t, w).into_iter().min().map(|p| (p, *at)))
            .min_by_key(|(p, _)| *p)
            .map(|(_, at)| at)
    }

    /// How far a player's turn jumps the story ahead, when it says so itself: "Time skip 8 hours
    /// later", "Two days later, ...", "The next morning ...", "Later that night ...". Rust reads it
    /// (no AI guesses it), from the words outside quotes, and only from the opening of the turn or
    /// after an explicit "time skip", so a line like "I'll be back in two hours" never moves the
    /// clock. Twice the friend's player wrote "Time skip 8 hours later" and the story's clock didn't
    /// move at all (friend's logs, Dec 2026). Minutes from `now`, at most a year.
    pub fn skip_ahead(text: &str, now: i64) -> Option<i64> {
        if crate::npc::speech::is_ooc(text) {
            return None;
        }
        let t = crate::npc::words::normalize(&crate::npc::speech::without(text));
        let words: Vec<&str> = t.split_whitespace().collect();
        let marked = ["time skip", "timeskip", "time jump", "skip ahead", "fast forward", "fastforward", "skip forward"]
            .iter()
            .any(|m| t.contains(&format!(" {m} ")));
        // Where a skip can be read from: anywhere after an explicit mark, else the first few words.
        let from = if marked { words.len() } else { words.len().min(8) };
        let head = &words[..from];
        let unit = |w: &str| -> Option<i64> {
            match w.trim_end_matches('s') {
                "minute" | "min" => Some(1),
                "hour" | "hr" => Some(HOUR),
                "day" => Some(DAY),
                "week" => Some(WEEK),
                "fortnight" => Some(2 * WEEK),
                "month" => Some(30 * DAY),
                "year" => Some(365 * DAY),
                _ => None,
            }
        };
        // "8 hours later", "two days later", "a couple of weeks later", "half an hour later";
        // after an explicit mark, the amount alone ("time skip, 3 hours"). Hours or days with no
        // number are a few of them.
        let said = crate::world::amounts::tokens(&crate::npc::speech::without(text));
        let near = if marked { said.len() } else { said.len().min(8) };
        for i in 0..near {
            let Some(l) = crate::world::amounts::length(&said, i, &unit) else { continue };
            let later = said
                .get(l.end)
                .is_some_and(|w| matches!(w.as_str(), "later" | "pass" | "passed" | "go" | "goes" | "went" | "after" | "afterward" | "afterwards"));
            if !later && !marked {
                continue;
            }
            let n = if !l.counted && later && said[i].ends_with('s') { 3.0 } else { 1.0 };
            return Some(((l.minutes * n).round() as i64).clamp(1, 365 * DAY));
        }
        // Parts of the day and the next one: to the next time it is that.
        let next = |at: i64| -> i64 {
            let today = now - now.rem_euclid(DAY);
            let mut t = today + at;
            while t <= now {
                t += DAY;
            }
            t - now
        };
        let has = |p: &str| -> bool {
            let pw: Vec<&str> = p.split(' ').collect();
            head.windows(pw.len()).any(|w| w == pw.as_slice())
        };
        let transition = marked || matches!(head, ["next" | "following", ..] | ["the", "next" | "following", ..] | ["the", "morning", "after", ..]);
        if transition && (has("next morning") || has("following morning") || has("next day") || has("following day") || has("the morning after")) {
            return Some(next(8 * HOUR));
        }
        for (p, at) in [
            ("that evening", 18 * HOUR + 30),
            ("that night", 21 * HOUR + 30),
            ("later that day", now.rem_euclid(DAY) + 3 * HOUR),
            ("that afternoon", 15 * HOUR),
        ] {
            if has(p) && (marked || head.first().is_some_and(|w| matches!(*w, "later" | "that"))) {
                return Some(next(at.min(DAY - 1)));
            }
        }
        None
    }

    /// A stretch of time in words: "45 minutes", "8 hours", "2 days".
    pub fn span(minutes: i64) -> String {
        let (n, unit) = if minutes >= 2 * DAY && minutes % DAY == 0 || minutes >= 3 * DAY {
            ((minutes + DAY / 2) / DAY, "day")
        } else if minutes >= HOUR {
            ((minutes + HOUR / 2) / HOUR, "hour")
        } else {
            (minutes, "minute")
        };
        format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
    }

    pub fn day(minute: i64) -> i64 {
        minute.div_euclid(DAY) + 1
    }

    pub fn hour(minute: i64) -> i64 {
        minute.rem_euclid(DAY) / HOUR
    }

    pub fn part(minute: i64) -> DayPart {
        match hour(minute) {
            5..=6 => DayPart::Dawn,
            7..=11 => DayPart::Morning,
            12..=13 => DayPart::Midday,
            14..=17 => DayPart::Afternoon,
            18..=20 => DayPart::Evening,
            _ => DayPart::Night,
        }
    }

    pub fn is_dark(minute: i64) -> bool {
        matches!(part(minute), DayPart::Night)
    }

    /// "Day 3, 14:05"
    pub fn describe(minute: i64) -> String {
        let m = minute.rem_euclid(DAY);
        format!("Day {}, {:02}:{:02}", day(minute), m / HOUR, m % HOUR)
    }

    impl World {
        /// The narrator's <time>, whenever the day or the part of the day changed since it was last
        /// told (and on the first turn). Call with the turn set: what was told is journaled with it.
        pub fn time_note(&self) -> Result<Option<String>> {
            let now = self.now()?;
            let part = format!("{:?}", part(now)).to_lowercase();
            let mark = format!("{}:{part}", day(now));
            if self.meta("time_told")?.as_deref() == Some(mark.as_str()) {
                return Ok(None);
            }
            self.set_meta("time_told", &mark)?;
            Ok(Some(format!("<time>{}, {part}</time>", describe(now))))
        }

        pub fn now(&self) -> Result<i64> {
            Ok(self.meta("clock")?.and_then(|v| v.parse().ok()).unwrap_or(8 * HOUR))
        }

        pub fn set_now(&self, minute: i64) -> Result<()> {
            self.set_meta("clock", &minute.to_string())
        }

        /// Moves time forward and returns the new time. Time never runs backwards. Every living body
        /// heals and gets its breath back for the time that passed (npc.rs).
        pub fn advance(&self, minutes: i64) -> Result<i64> {
            let tx = self.tx()?;
            let t = self.now()? + minutes.max(0);
            self.set_now(t)?;
            self.recover(minutes)?;
            self.advance_calendar(t - minutes.max(0), t)?;
            tx.commit().map_err(crate::world::err)?;
            Ok(t)
        }
    }
}

pub(crate) mod developer {
    //! The Developer: the wider world moving at the scale of towns and factions, every few days of
    //! story time. The AI judges how places and groups shifted and what people are saying; Rust
    //! turns that into capped numbers (prosperity, unrest, danger, scarcity, faction strength) and
    //! into hearsay that spreads like any other. What happened is logged at each place, unseen, and
    //! surfaces when the player is there to hear of it.
    //!
    //! Places rotate: the ones longest without a report go first, so a big world stays cheap.

    use rusqlite::{OptionalExtension, params};
    use serde::Deserialize;
    use serde_json::{Value, json};

    use crate::npc::referee::Referee;
    use crate::world::clock::DAY;
    use crate::world::{Result, World, err};

    pub const GOODS: [&str; 10] = ["food", "drink", "tools", "weapons", "armor", "materials", "luxury", "medicine", "labor", "lodging"];
    const PLACES_PER_REPORT: usize = 5;
    const DEFAULT_EVERY_DAYS: i64 = 3;

    #[derive(Deserialize, Default, Debug, Clone)]
    pub struct PlaceShift {
        pub id: i64,
        #[serde(default)]
        pub prosperity: i32,
        #[serde(default)]
        pub unrest: i32,
        #[serde(default)]
        pub danger: i32,
        #[serde(default)]
        pub short: Vec<String>,
        #[serde(default)]
        pub plenty: Vec<String>,
        #[serde(default)]
        pub what: String,
    }

    #[derive(Deserialize, Default, Debug, Clone)]
    pub struct FactionShift {
        pub id: i64,
        #[serde(default)]
        pub strength: i32,
        #[serde(rename = "move", default)]
        pub moved: String,
    }

    #[derive(Deserialize, Default, Debug, Clone)]
    pub struct RumorIn {
        pub place: i64,
        pub text: String,
        /// Asked for so the Developer weighs how true its rumor is; never written down where anyone
        /// in the world could read it (the whole answer is in the session log).
        #[serde(default)]
        #[allow(dead_code)]
        pub truth: String,
    }

    #[derive(Deserialize, Default, Debug, Clone)]
    pub struct Development {
        #[serde(default)]
        pub places: Vec<PlaceShift>,
        #[serde(default)]
        pub factions: Vec<FactionShift>,
        #[serde(default)]
        pub rumors: Vec<RumorIn>,
    }

    fn ids(v: &[i64]) -> Value {
        if v.is_empty() { json!({ "type": "integer", "enum": [0] }) } else { json!({ "type": "integer", "enum": v }) }
    }

    /// The Developer's answer, with ids limited to what it was shown.
    pub fn dev_schema(places: &[i64], factions: &[i64]) -> Value {
        let shift = json!({ "type": "integer", "minimum": -2, "maximum": 2 });
        let goods = json!({ "type": "array", "maxItems": 3, "items": { "enum": GOODS } });
        let mut props = json!({
            "places": { "type": "array", "maxItems": places.len().max(1), "items": {
                "type": "object",
                "properties": { "id": ids(places), "prosperity": shift, "unrest": shift, "danger": shift, "short": goods, "plenty": goods, "what": { "type": "string", "maxLength": 300 } },
                "required": ["id", "prosperity", "unrest", "danger", "short", "plenty", "what"]
            } },
            "rumors": { "type": "array", "maxItems": 4, "items": {
                "type": "object",
                "properties": { "place": ids(places), "text": { "type": "string", "maxLength": 200 }, "truth": { "enum": ["true", "half", "false"] } },
                "required": ["place", "text", "truth"]
            } }
        });
        let mut required = vec!["places", "rumors"];
        if !factions.is_empty() {
            props["factions"] = json!({ "type": "array", "maxItems": factions.len(), "items": {
            "type": "object",
            "properties": { "id": ids(factions), "strength": { "type": "integer", "minimum": -1, "maximum": 1 }, "move": { "type": "string", "maxLength": 200 } },
            "required": ["id", "strength", "move"]
        } });
            required.insert(1, "factions");
        }
        json!({ "type": "object", "properties": props, "required": required })
    }

    fn word(v: f64, bands: &[(f64, &'static str)]) -> &'static str {
        bands.iter().find(|(limit, _)| v <= *limit).map(|b| b.1).unwrap_or(bands.last().map(|b| b.1).unwrap_or(""))
    }

    fn tidy(t: &str, max: usize) -> String {
        let t: String = t.split_whitespace().collect::<Vec<_>>().join(" ").replace(['\u{2014}', '\u{2013}'], ", ").replace(['<', '>'], "");
        if t.chars().count() > max { t.chars().take(max).collect() } else { t }
    }

    /// Which way a stretch of time went for a place. The dice say, not the Developer: left to itself
    /// it makes every report a little worse than the last. A troubled place is likelier to ease and a
    /// thriving one to slip, and only something already under way can turn or settle.
    fn course(referee: &mut Referee, prosperity: f64, unrest: i32, under_way: bool, days: i64) -> &'static str {
        let troubled = unrest >= 6 || prosperity < 0.85;
        let old = if under_way { 1.0 } else { 0.0 };
        referee
            .pick(&[
                (if days >= 10 { 0.2 } else { 0.4 }, "holds"),
                (if troubled { 0.25 } else { 0.15 }, "better"),
                (
                    if troubled {
                        0.1
                    } else if prosperity > 1.3 {
                        0.25
                    } else {
                        0.15
                    },
                    "worse",
                ),
                (0.1 * old, "turns"),
                (if troubled { 0.2 } else { 0.12 } * old, "settles"),
                (0.1, "new"),
            ])
            .copied()
            .unwrap_or("holds")
    }

    /// What a development is about, so the news of a region isn't the same story of trade and
    /// taxes every few days.
    const ABOUT: [&str; 12] = [
        "trade",
        "weather and harvest",
        "who holds power",
        "faith and custom",
        "crime",
        "sickness and health",
        "building and repair",
        "newcomers",
        "craft and learning",
        "wild things nearby",
        "neighbors and borders",
        "an old matter resurfacing",
    ];
    /// How many of the last subjects can't come again.
    const FRESH: usize = 5;

    impl World {
        /// What sort of thing moved a place this time and how strongly, as attributes of its
        /// <place>. Nothing for a place where everyday life goes on, and no subject for most of what
        /// carries on from before: that already has one.
        fn moved_by(&self, referee: &mut Referee, course: &str) -> Result<String> {
            if course == "holds" {
                return Ok(String::new());
            }
            let force = referee.pick(&[(0.55, "slight"), (0.35, "clear"), (0.1, "great")]).copied().unwrap_or("slight");
            let mut out = format!(" force=\"{force}\"");
            if course == "new" || (matches!(course, "better" | "worse") && referee.happens(0.5)) {
                let told: Vec<String> = self.meta("dev_about")?.unwrap_or_default().split('|').filter(|a| !a.is_empty()).map(String::from).collect();
                let open: Vec<(f64, &str)> = ABOUT.iter().filter(|a| !told.iter().any(|t| t == *a)).map(|a| (1.0, *a)).collect();
                if let Some(about) = referee.pick(&open).copied() {
                    out += &format!(" about=\"{about}\"");
                    let mut told = told;
                    told.push(about.into());
                    self.set_meta("dev_about", &told[told.len().saturating_sub(FRESH)..].join("|"))?;
                }
            }
            Ok(out)
        }

        /// Whether a report is due. The first look only sets the clock going.
        pub fn developer_due(&self) -> Result<bool> {
            let now = self.now()?;
            let every = self.meta("dev_every_days")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(DEFAULT_EVERY_DAYS).max(1) * DAY;
            match self.meta("dev_at")?.and_then(|v| v.parse::<i64>().ok()) {
                None => {
                    self.set_meta("dev_at", &now.to_string())?;
                    Ok(false)
                }
                Some(at) => Ok(now - at >= every),
            }
        }

        /// What the Developer sees: <period>, <places>, <factions>, <previous>, <deeds>. With the
        /// place and faction ids it may answer about. None when there's nowhere to report on.
        pub fn developer_input(&self, referee: &mut Referee, player: &str) -> Result<Option<(Vec<i64>, Vec<i64>, String)>> {
            let now = self.now()?;
            let from = self.meta("dev_at")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(now - DEFAULT_EVERY_DAYS * DAY);
            let pid = self.player()?;
            let current = match pid {
                Some(p) => match self.entity_location(p)? {
                    Some(l) => self.settlement_of(l)?.map(|s| s.location_id),
                    None => None,
                },
                None => None,
            };
            let mut towns: Vec<(i64, i64)> = {
                let mut stmt = self
                .db
                .prepare("SELECT s.location_id FROM settlements s WHERE s.location_id IN (SELECT subject_id FROM knowledge WHERE subject = 'location') OR s.location_id = ?1")
                .map_err(err)?;
                let rows: Vec<i64> =
                    stmt.query_map(params![current.unwrap_or(-1)], |r| r.get(0)).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
                rows.into_iter()
                    .map(|id| (id, self.meta(&format!("dev_seen:{id}")).ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(0)))
                    .collect()
            };
            if towns.is_empty() {
                return Ok(None);
            }
            // The player's own town always; then the longest without a report.
            towns.sort_by_key(|(id, seen)| (Some(*id) != current, *seen));
            towns.truncate(PLACES_PER_REPORT);
            let mut places = String::from("<places>\n");
            let mut place_ids = Vec::new();
            for (id, _) in &towns {
                let (name, danger): (String, i32) = self
                    .db
                    .query_row("SELECT name, danger FROM locations WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(err)?;
                let (wealth, size, prosperity, unrest): (i64, i64, f64, i32) = self
                    .db
                    .query_row("SELECT wealth, size, prosperity, unrest FROM settlements WHERE location_id = ?1", params![id], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })
                    .map_err(err)?;
                let held: Option<String> = self
                    .db
                    .query_row(
                        "SELECT e.name FROM holdings h JOIN entities e ON e.id = h.owner_id WHERE h.location_id = ?1 AND h.kind = 'settlement'",
                        params![id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(err)?;
                let occupant: Option<String> = self
                    .db
                    .query_row("SELECT f.name FROM locations l JOIN factions f ON f.id = l.occupant WHERE l.id = ?1", params![id], |r| r.get(0))
                    .optional()
                    .map_err(err)?;
                let recent: Vec<String> = {
                    let mut stmt =
                        self.db.prepare("SELECT kind, data FROM events WHERE location_id = ?1 AND at >= ?2 ORDER BY at DESC LIMIT 4").map_err(err)?;
                    let rows = stmt
                        .query_map(params![id, from - DEFAULT_EVERY_DAYS * DAY], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                        .map_err(err)?;
                    rows.filter_map(|r| r.ok())
                        .filter_map(|(k, d)| {
                            let v: Value = serde_json::from_str(&d).unwrap_or(json!({}));
                            let n = v["name"].as_str().unwrap_or("").to_string();
                            Some(match k.as_str() {
                                "development" => n,
                                "project_done" => format!("{n} was finished"),
                                "occupied" => format!("{n} moved in nearby"),
                                "rebellion" => "the townsfolk rose up against their ruler".into(),
                                _ => return None,
                            })
                        })
                        .filter(|s| !s.is_empty())
                        .collect()
                };
                let short: Vec<String> = {
                    let mut stmt = self.db.prepare("SELECT category FROM market WHERE location_id = ?1 AND supply < 0.8").map_err(err)?;
                    stmt.query_map(params![id], |r| r.get::<_, String>(0)).map_err(err)?.filter_map(|r| r.ok()).collect()
                };
                let went = course(referee, prosperity, unrest, !recent.is_empty() || !short.is_empty(), (now - from) / DAY);
                places += &format!(
                    "<place id=\"{id}\" name=\"{}\" kind=\"{}\" wealth=\"{}\" prosperity=\"{}\" unrest=\"{}\" danger=\"{}\" held_by=\"{}\" course=\"{went}\"{}>",
                    name.replace('"', "'"),
                    crate::world::build::SIZES[(size as usize).min(5)],
                    crate::world::economy::WEALTH[(wealth as usize).min(6)],
                    word(prosperity, &[(0.85, "falling"), (1.1, "steady"), (9.0, "rising")]),
                    word(unrest as f64, &[(2.0, "calm"), (4.0, "simmering"), (6.0, "restless"), (8.0, "angry"), (10.0, "on the edge of revolt")]),
                    word(danger as f64, &[(2.0, "low"), (4.0, "moderate"), (6.0, "high"), (10.0, "deadly")]),
                    held.or(occupant).unwrap_or_else(|| "its own people".into()).replace('"', "'"),
                    self.moved_by(referee, went)?,
                );
                let mut bits = Vec::new();
                if !recent.is_empty() {
                    bits.push(format!("Recent: {}.", recent.join("; ")));
                }
                if !short.is_empty() {
                    bits.push(format!("Short of: {}.", short.join(", ")));
                }
                places += &bits.join(" ");
                places += "</place>\n";
                place_ids.push(*id);
            }
            places += "</places>";
            let factions: Vec<(i64, String, String, i32, bool)> = {
                let mut stmt =
                    self.db.prepare("SELECT id, name, kind, strength, hostile FROM factions ORDER BY strength DESC LIMIT 8").map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let mut fblock = String::from("<factions>\n");
            for (id, name, kind, strength, hostile) in &factions {
                fblock += &format!(
                    "<faction id=\"{id}\" name=\"{}\" kind=\"{kind}\" strength=\"{}\"{}></faction>\n",
                    name.replace('"', "'"),
                    word(*strength as f64, &[(2.0, "weak"), (5.0, "moderate"), (8.0, "strong"), (10.0, "dominant")]),
                    if *hostile { " hostile=\"true\"" } else { "" }
                );
            }
            fblock += "</factions>";
            let previous = self.meta("dev_last")?.unwrap_or_else(|| "First report.".into());
            let deeds: Vec<String> = match pid {
                Some(p) => {
                    let mut stmt = self
                        .db
                        .prepare("SELECT summary FROM facts WHERE actor_id = ?1 AND at >= ?2 AND juice >= 2 ORDER BY juice DESC LIMIT 5")
                        .map_err(err)?;
                    let mut d: Vec<String> = stmt.query_map(params![p, from - DAY], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
                    let owns = self.holdings_of(p)?;
                    if !owns.is_empty() {
                        d.push(format!("{player} owns {}.", owns.join(", ")));
                    }
                    d
                }
                None => Vec::new(),
            };
            let text = format!(
                "<period from=\"{}\" to=\"{}\"/>\n{places}\n{fblock}\n<previous>{previous}</previous>\n<deeds>{}</deeds>",
                crate::world::clock::describe(from),
                crate::world::clock::describe(now),
                if deeds.is_empty() { "Nothing people talk about.".to_string() } else { deeds.join(" ") }
            );
            Ok(Some((place_ids, factions.iter().map(|f| f.0).collect(), text)))
        }

        /// Applies a report, capped. Call with the turn set. Returns how many places changed.
        pub fn apply_development(&self, d: &Development, places: &[i64], factions: &[i64]) -> Result<usize> {
            let now = self.now()?;
            let mut changed = 0;
            let mut whats = Vec::new();
            let mut done = std::collections::HashSet::new();
            for p in d.places.iter().filter(|p| places.contains(&p.id)) {
                if !done.insert(p.id) {
                    continue;
                }
                let (pr, un, da) = (p.prosperity.clamp(-2, 2), p.unrest.clamp(-2, 2), p.danger.clamp(-2, 2));
                self.db
                .execute(
                    "UPDATE settlements SET prosperity = MAX(0.5, MIN(1.8, prosperity * (1.0 + 0.05 * ?2))), unrest = MAX(0, MIN(10, unrest + ?3)) WHERE location_id = ?1",
                    params![p.id, pr, un],
                )
                .map_err(err)?;
                self.db.execute("UPDATE locations SET danger = MAX(0, MIN(10, danger + ?2)) WHERE id = ?1", params![p.id, da]).map_err(err)?;
                for (list, f) in [(&p.short, 0.65), (&p.plenty, 1.4)] {
                    for g in list.iter().filter(|g| GOODS.contains(&g.as_str())).take(3) {
                        let cat = if g == "labor" { "service" } else { g.as_str() };
                        let (s, dm): (f64, f64) = self
                            .db
                            .query_row("SELECT supply, demand FROM market WHERE location_id = ?1 AND category = ?2", params![p.id, cat], |r| {
                                Ok((r.get(0)?, r.get(1)?))
                            })
                            .optional()
                            .map_err(err)?
                            .unwrap_or((1.0, 1.0));
                        self.set_market(p.id, cat, (s * f).clamp(0.2, 4.0), dm)?;
                    }
                }
                let what = tidy(&p.what, 300);
                if !what.is_empty() {
                    self.log_event("development", Some(p.id), json!({ "name": what }))?;
                    whats.push(format!("{}: {what}", self.location_name(p.id)?));
                }
                self.set_meta(&format!("dev_seen:{}", p.id), &now.to_string())?;
                if pr != 0 || un != 0 || da != 0 || !p.short.is_empty() || !p.plenty.is_empty() {
                    changed += 1;
                }
            }
            for f in d.factions.iter().filter(|f| factions.contains(&f.id)) {
                self.db
                    .execute("UPDATE factions SET strength = MAX(1, MIN(10, strength + ?2)) WHERE id = ?1", params![f.id, f.strength.clamp(-1, 1)])
                    .map_err(err)?;
                let m = tidy(&f.moved, 200);
                if !m.is_empty() {
                    let name: String = self.db.query_row("SELECT name FROM factions WHERE id = ?1", params![f.id], |r| r.get(0)).map_err(err)?;
                    self.log_event("faction_move", None, json!({ "name": format!("{name}: {m}") }))?;
                    whats.push(format!("{name}: {m}"));
                }
            }
            for r in d.rumors.iter().filter(|r| places.contains(&r.place)).take(4) {
                let text = tidy(&r.text, 200);
                if text.is_empty() {
                    continue;
                }
                // What people say, true or not; the truth isn't written down where anyone can read it.
                self.db
                    .execute(
                        "INSERT INTO facts (at, kind, summary, location_id, publicity, juice, crime) VALUES (?1, 'rumor', ?2, ?3, 'public', 2, 0)",
                        params![now, text, r.place],
                    )
                    .map_err(err)?;
                let fact = self.db.last_insert_rowid();
                self.seed_hearsay(r.place, fact, 0.35)?;
            }
            let mut last = whats.join(" ");
            if last.chars().count() > 1200 {
                last = last.chars().take(1200).collect();
            }
            if !last.is_empty() {
                self.set_meta("dev_last", &last)?;
            }
            self.set_meta("dev_at", &now.to_string())?;
            Ok(changed)
        }

        /// Developments at the player's own town they haven't heard of yet, as lines. Marks them seen.
        pub fn local_news(&self, loc: i64) -> Result<Vec<String>> {
            let Some(town) = self.settlement_of(loc)? else { return Ok(Vec::new()) };
            let mut lines = Vec::new();
            for (id, kind, data) in self.unseen_events(town.location_id)? {
                if kind == "development" {
                    if let Some(what) = data["name"].as_str().filter(|w| !w.is_empty()) {
                        lines.push(format!("Word around town: {what}"));
                    }
                    self.mark_seen(id)?;
                }
            }
            Ok(lines)
        }
    }
}

pub(crate) mod events {
    //! Things that come to the player: the world acting on them instead of waiting to be acted on.
    //! Rolled by Rust each turn, scaled by how much time passed, and kept with the turn so a reroll
    //! of the prose keeps them. At most one big thing a turn; the narrator gets it as <event>.
    //!
    //! - **The law** comes for someone wanted here, out in the open.
    //! - **Grudges walk in:** someone in town who hates the player comes looking for them.
    //! - **People who mean to find the player** (their intent says so) do. So do friends, in the hours
    //!   people are about. They come by ways they can walk, and wait at the door of a private room.
    //! - **Payback:** a gang, guild or cult whose people the player killed or beat, once its own
    //!   members know, sends a crew to settle it (a day or more later; stronger factions sooner).
    //! - **Danger wanders:** in dangerous places, hostiles in the next room or passage come in,
    //!   more often during a long rest or a night's sleep.
    //! - **Pickpockets** work crowded towns, more in poor or restless ones. Caught, they're right
    //!   there to chase; not caught, the purse is just lighter, and nobody says so.
    //! - **Weather** changes outdoors, and the narrator is told when it does. Rain, fog and storms
    //!   help anyone trying not to be seen.
    //! - **Unrest** boils over in angry towns.
    //! - **Everyday happenings,** good and bad, when nothing else came (world.rs).
    //! - Plus reports from people back from errands, and anyone long overdue.

    use rusqlite::{OptionalExtension, params};

    use crate::npc::referee::Referee;
    use crate::npc::words;
    use crate::world::clock::{self, HOUR};
    use crate::world::{Result, World, err};

    /// Kinds of place open to the sky (weather) and open to the public (the law, crowds).
    const OUTDOORS: [&str; 13] =
        ["wilds", "road", "waypoint", "region", "settlement", "district", "street", "square", "market", "dock", "yard", "landmark", "other"];
    const PUBLIC: [&str; 9] = ["settlement", "district", "street", "square", "market", "dock", "yard", "hall", "building"];

    /// Weather, and what tends to follow it.
    const WEATHER: [(&str, &[(f64, &str)]); 6] = [
        ("clear", &[(0.5, "clear"), (0.3, "cloudy"), (0.1, "windy"), (0.1, "fog")]),
        ("cloudy", &[(0.3, "clear"), (0.3, "cloudy"), (0.3, "rain"), (0.1, "fog")]),
        ("rain", &[(0.4, "rain"), (0.15, "storm"), (0.4, "cloudy"), (0.05, "clear")]),
        ("storm", &[(0.6, "rain"), (0.4, "cloudy")]),
        ("fog", &[(0.5, "clear"), (0.5, "cloudy")]),
        ("windy", &[(0.5, "clear"), (0.5, "cloudy")]),
    ];

    fn weather_line(w: &str) -> &'static str {
        match w {
            "clear" => "The sky clears.",
            "cloudy" => "Clouds roll in and cover the sky.",
            "rain" => "Rain sets in.",
            "storm" => "A storm breaks: hard rain, wind and thunder.",
            "fog" => "Fog creeps in and thickens.",
            _ => "The wind picks up.",
        }
    }

    /// Words in an intent that mean someone is coming for the player, kindly or not.
    const SEEKING: [&str; 14] =
        ["find", "visit", "see", "meet", "talk to", "speak with", "warn", "repay", "return to", "bring", "deliver", "ask", "thank", "look for"];
    const VIOLENT: [&str; 8] = ["kill", "attack", "hurt", "revenge", "avenge", "make them pay", "ambush", "murder"];

    pub(in crate::narration) fn chance_over(per_hour: f64, hours: f64) -> f64 {
        (1.0 - (1.0 - per_hour.clamp(0.0, 0.95)).powf(hours)).clamp(0.0, 0.85)
    }

    /// The turn's <event> note with the scenario's lines first (its timeline entries the player is
    /// there for), whether Events made a note of its own or not.
    pub fn with_event_lines(first: Vec<String>, note: Option<String>) -> Option<String> {
        if first.is_empty() {
            return note;
        }
        let lines = first.join("\n");
        Some(match note.as_deref().and_then(|n| n.strip_prefix("<event>\n")) {
            Some(rest) => format!("<event>\n{lines}\n{rest}"),
            None => format!("<event>\n{lines}\n</event>"),
        })
    }

    impl World {
        /// The weather now, and whether it's the kind that hides people.
        pub fn weather(&self) -> Result<String> {
            Ok(self.meta("weather")?.unwrap_or_else(|| "clear".into()))
        }

        pub fn weather_cover(&self) -> Result<bool> {
            Ok(matches!(self.weather()?.as_str(), "rain" | "storm" | "fog"))
        }

        /// Moves the weather on if it's due. Returns the line when it changed.
        fn step_weather(&self, referee: &mut Referee) -> Result<Option<String>> {
            let now = self.now()?;
            let until = self.meta("weather_until")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
            if until > now {
                return Ok(None);
            }
            let current = self.weather()?;
            let table = WEATHER.iter().find(|w| w.0 == current).map(|w| w.1).unwrap_or(WEATHER[0].1);
            let next = referee.pick(&table.iter().map(|(p, w)| (*p, *w)).collect::<Vec<_>>()).copied().unwrap_or("clear");
            self.set_meta("weather", next)?;
            self.set_meta("weather_until", &(now + referee.range(3, 9) * HOUR).to_string())?;
            Ok((next != current && until > 0).then(|| weather_line(next).to_string()))
        }

        /// A bedroom, a cell, somebody's kitchen: not a taproom or a shop, where anyone may walk in.
        fn private_room(&self, loc: i64) -> Result<bool> {
            self.db
            .query_row(
                "SELECT l.kind, l.name, EXISTS(SELECT 1 FROM vendors v JOIN entities e ON e.id = v.entity_id WHERE e.location_id = l.id AND e.alive = 1) FROM locations l WHERE l.id = ?1",
                params![loc],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)),
            )
            .map(|(kind, name, sells)| kind == "room" && !sells && !words::any(&name, &["taproom", "common room", "dining room", "bar", "shop", "store", "lobby", "restaurant", "office", "hall", "parlor", "parlour"]))
            .map_err(err)
        }

        /// Whether anyone could walk in here: some way in stands open, or none was ever drawn.
        fn has_way_in(&self, loc: i64) -> Result<bool> {
            self.db
            .query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM routes WHERE a = ?1 OR b = ?1) OR EXISTS(SELECT 1 FROM routes WHERE blocked = 0 AND requires IS NULL AND concealment = 0 AND (b = ?1 OR (a = ?1 AND one_way = 0)))",
                params![loc],
                |r| r.get(0),
            )
            .map_err(err)
        }

        /// Everything that comes to the player this turn, as <event>. Call with the turn set, after
        /// the player's own actions are resolved.
        pub fn turn_events(&self, referee: &mut Referee, pid: i64, pname: &str) -> Result<Option<String>> {
            let now = self.now()?;
            let last = self.meta("events_at")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(now);
            self.set_meta("events_at", &now.to_string())?;
            let hours = ((now - last).max(0) as f64 / 60.0).min(24.0);
            let mut lines = self.errand_reports(pid, pname)?;
            let Some(here) = self.entity_location(pid)? else { return Ok(None) };
            // What the wider world did, as it reaches the town the player is in. The scenario's own
            // timeline, milestones and endings move on in the turn pipeline under the Scenario Goals
            // switch (Ai::resolve_turn), not here: tied to Events, they never moved with it off.
            lines.extend(self.local_news(here)?);
            let kind = self.location_kind(here)?;
            // The weather moves on everywhere; only someone outdoors is told.
            if let Some(w) = self.step_weather(referee)?
                && OUTDOORS.contains(&kind.as_str())
            {
                lines.push(w);
            }
            let in_fight = self.danger_lock(here)?;
            let town = self.settlement_of(here)?;
            let public = PUBLIC.contains(&kind.as_str()) && town.is_some();
            let sleeping = self.meta("resting")?.unwrap_or_default();
            // Nobody sleeps in a disguise; and people who know the player get a look at them.
            if sleeping == "sleep" {
                self.drop_disguise()?;
            }
            lines.extend(self.disguise_looks(referee, pid, pname)?);
            if !in_fight {
                lines.extend(self.routine_lines(here)?);
            }
            // Reports above don't wait on the clock; chance does.
            if hours == 0.0 {
                return Ok(with_event_lines(lines, None));
            }
            let mut big = None;
            // The law, for someone wanted here, out in the open.
            if big.is_none()
                && public
                && !in_fight
                && let Some(t) = town
            {
                let crime: Option<String> = self
                .db
                .query_row("SELECT f.summary FROM wanted w JOIN facts f ON f.id = w.fact_id WHERE w.location_id = ?1 AND w.entity_id = ?2 ORDER BY f.juice DESC LIMIT 1", params![t.location_id, pid], |r| r.get(0))
                .optional()
                .map_err(err)?;
                // A good disguise keeps the watch from knowing who they're looking at.
                let hidden = match self.disguise()? {
                    Some((_, score, _)) => !self.check_once(referee, "ev:law:disguise", 8.0, score)?.degree.succeeded(),
                    None => false,
                };
                if let Some(crime) = crime.filter(|_| !hidden)
                    && self.happens_once(referee, "ev:law", chance_over(0.08 + 0.02 * t.size as f64, hours))?
                {
                    let town_name = self.location_name(t.location_id)?;
                    let watch = self.add_entity("group", &format!("{town_name} Watch"), Some(here), (2 + t.size as i32 / 2).clamp(2, 5))?;
                    self.db
                    .execute("UPDATE entities SET count = ?2, aware = 1, perception = 6, detail = 'Town guards, come to arrest a wanted criminal.' WHERE id = ?1", params![watch, 2 + t.size as i32])
                    .map_err(err)?;
                    self.learn("entity", watch, "noticed")?;
                    big = Some(format!(
                        "Guards of the {town_name} watch come into view, and they're looking for {pname}: {}",
                        crime.trim_end_matches('.')
                    ));
                }
            }
            // Someone who hates the player, or means to find them, and is in town.
            if big.is_none()
                && !sleeping.eq("sleep")
                && let Some(t) = town
            {
                type Near = (i64, String, i32, i32, i32, String, i64, i64);
                let near: Vec<Near> = {
                    let mut stmt = self
                    .db
                    .prepare(
                        "SELECT e.id, e.name, m.trust, m.affection, m.fear, m.intent, e.location_id, m.updated_at FROM entities e JOIN npc_minds m ON m.entity_id = e.id
                             WHERE e.alive = 1 AND e.kind = 'npc' AND e.location_id IS NOT NULL AND e.location_id <> ?1
                             AND e.id NOT IN (SELECT entity_id FROM party) AND e.id NOT IN (SELECT agent_id FROM errands WHERE status IN ('out', 'held'))
                             AND e.id NOT IN (SELECT worker_id FROM jobs WHERE status = 'active' AND holding_id IS NOT NULL)",
                    )
                    .map_err(err)?;
                    let rows = stmt
                        .query_map(params![here], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))
                        .map_err(err)?;
                    rows.collect::<std::result::Result<_, _>>().map_err(err)?
                };
                let first = pname.split_whitespace().next().unwrap_or(pname).to_lowercase();
                for (id, name, trust, affection, fear, intent, at, since) in near {
                    let about_player = words::mentions(&intent, &first) || words::mentions(&intent, "the player");
                    let hates = trust <= -6 && affection <= -5 && fear <= 4;
                    // Coming to hurt the player takes both: an intent that says so (not "would never
                    // hurt her") and real ill will. Words alone never make a friend an enemy.
                    let violent = about_player && words::affirms(&intent, &VIOLENT) && (trust <= -3 || affection <= -3);
                    let seeking = about_player && words::affirms(&intent, &SEEKING);
                    let fond = trust >= 4 && affection >= 5 && !clock::is_dark(now);
                    let p = if hates || violent {
                        0.05
                    } else if seeking {
                        0.15
                    } else if fond {
                        0.03
                    } else {
                        continue;
                    };
                    // Only now, for the few with a reason to come, where in the world they are.
                    if self.settlement_of(at)?.map(|s| s.location_id) != Some(t.location_id) {
                        continue;
                    }
                    // They've been on their way since they made up their mind, by ways they can walk.
                    let Some(from) = self.way_in(at, here, (now - since).max(now - last).min(clock::DAY))? else { continue };
                    if self.state_detail(id, "routine", "activity")?.is_some()
                        || self.state_detail(id, "visit", "waiting")?.is_some()
                        || !self.happens_once(referee, &format!("ev:seek:{id}"), chance_over(p, hours))?
                    {
                        continue;
                    }
                    // Nobody walks in on the player in a room: they come as far as the door, and the
                    // player decides, or they do.
                    if self.private_room(here)? {
                        if at != from {
                            self.move_entity(id, from)?;
                        }
                        self.episode(id, "visit", "waiting", "at the door", false, Some(now + HOUR))?;
                        self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![id]).map_err(err)?;
                        big = Some(if hates || violent {
                            format!("Someone is right outside the door: {name}, who has clearly come looking for {pname}.")
                        } else if seeking {
                            format!("There's a knock at the door: {name}, looking for {pname}.")
                        } else {
                            format!("There's a knock at the door: {name}, come to see how {pname} is.")
                        });
                        break;
                    }
                    self.move_entity(id, here)?;
                    self.learn("entity", id, "known")?;
                    if hates || violent {
                        self.db.execute("UPDATE entities SET aware = 1, hostile = ?2 WHERE id = ?1", params![id, violent]).map_err(err)?;
                        big = Some(format!("{name} turns up here, and has clearly come looking for {pname}."));
                    } else {
                        self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![id]).map_err(err)?;
                        big = Some(if seeking {
                            format!("{name} arrives, looking for {pname}.")
                        } else {
                            format!("{name} happens by, glad to see {pname}.")
                        });
                    }
                    break;
                }
            }
            // Payback, from a faction whose people the player killed or beat, once its own know.
            if big.is_none() && !in_fight && (public || OUTDOORS.contains(&kind.as_str()) || self.has_way_in(here)?) {
                let owed: Option<(i64, i64, String, String, i32)> = self
                .db
                .query_row(
                    "SELECT f.id, fa.id, fa.name, f.kind, fa.strength FROM facts f JOIN entities v ON v.id = f.victim_id JOIN factions fa ON fa.id = v.faction_id
                     WHERE f.actor_id = ?1 AND f.kind IN ('killing', 'assault') AND f.at <= ?2 AND fa.strength >= 2
                     AND fa.kind NOT IN ('monsters', 'beasts', 'kingdom')
                     AND EXISTS (SELECT 1 FROM beliefs b JOIN entities k ON k.id = b.entity_id WHERE b.fact_id = f.id AND k.faction_id = fa.id AND k.alive = 1 AND k.id <> v.id)
                     AND NOT EXISTS (SELECT 1 FROM meta WHERE key = 'payback:' || f.id)
                     ORDER BY f.kind = 'killing' DESC, f.juice DESC, f.at LIMIT 1",
                    params![pid, now - clock::DAY],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .map_err(err)?;
                if let Some((fact, faction, fname, what, strength)) = owed {
                    let hidden = match self.disguise()? {
                        Some((_, score, _)) => !self.check_once(referee, "ev:payback:disguise", 8.0, score)?.degree.succeeded(),
                        None => false,
                    };
                    let per_hour = 0.01 * strength as f64 * if what == "killing" { 1.5 } else { 1.0 };
                    if !hidden && self.happens_once(referee, &format!("ev:payback:{fact}"), chance_over(per_hour, hours))? {
                        self.set_meta(&format!("payback:{fact}"), &now.to_string())?;
                        let crew = self.add_entity("group", &format!("{fname} enforcers"), Some(here), (1 + strength / 2).clamp(2, 6))?;
                        self.db
                            .execute(
                                "UPDATE entities SET count = ?2, aware = 1, hostile = 1, perception = 5, faction_id = ?3, detail = ?4 WHERE id = ?1",
                                params![crew, (2 + strength / 3).clamp(2, 5), faction, format!("Sent by {fname} to settle a score with {pname}.")],
                            )
                            .map_err(err)?;
                        self.learn("entity", crew, "noticed")?;
                        let why = if what == "killing" { "for the blood on their hands" } else { "for the beating they handed out" };
                        big = Some(if sleeping == "sleep" {
                            format!("{pname} wakes to {fname}'s people closing in, come to settle a score {why}.")
                        } else {
                            format!("{fname}'s people have found {pname}, and they've come to settle a score {why}.")
                        });
                    }
                }
            }
            let patient = self.options()?.1.patient();
            // Out among people, where a town's everyday life goes on around the player.
            let about =
                if in_fight || !sleeping.is_empty() || self.private_room(here)? { None } else { town.filter(|_| public).map(|t| t.location_id) };
            if patient {
                if big.is_none()
                    && let Some(t) = about
                {
                    big = self.around(referee, t, pid, pname, hours)?;
                }
                lines.extend(big);
                return Ok(with_event_lines(lines, None));
            }
            // Danger next door wanders in, more often over a long rest.
            if big.is_none() && !in_fight {
                let danger = self.danger_of(here)?;
                if danger >= 3 {
                    // In town, only beasts and people who already know the player come looking: a
                    // thug next door who has never laid eyes on them doesn't walk into their room.
                    let in_town = self.town_of(here)?.is_some();
                    let roamers: Vec<(i64, String, String)> = {
                        let mut stmt = self
                        .db
                        .prepare(
                            "SELECT e.id, e.name, l.name, e.kind, e.aware FROM routes r JOIN entities e ON e.location_id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END JOIN locations l ON l.id = e.location_id
                             WHERE r.distance_km<=?2 AND r.blocked=0 AND r.requires IS NULL AND r.concealment=0 AND (r.b = ?1 OR (r.a = ?1 AND r.one_way=0)) AND e.alive = 1 AND e.hostile = 1 AND e.kind <> 'player' AND e.kind <> 'fallen' ORDER BY e.id",
                        )
                        .map_err(err)?;
                        let rows = stmt
                            .query_map(params![here, hours * 5.0], |r| {
                                Ok((
                                    r.get::<_, i64>(0)?,
                                    r.get::<_, String>(1)?,
                                    r.get::<_, String>(2)?,
                                    r.get::<_, String>(3)?,
                                    r.get::<_, bool>(4)?,
                                ))
                            })
                            .map_err(err)?;
                        let all: Vec<(i64, String, String, String, bool)> = rows.collect::<std::result::Result<_, _>>().map_err(err)?;
                        all.into_iter().filter(|r| !in_town || r.3 == "creature" || r.4).map(|r| (r.0, r.1, r.2)).collect()
                    };
                    let per_hour = 0.02 * danger as f64 * if sleeping.is_empty() { 1.0 } else { 2.0 };
                    if let Some((id, name, from)) = roamers.first().cloned()
                        && self.happens_once(referee, "ev:wander", chance_over(per_hour, hours))?
                    {
                        self.move_entity(id, here)?;
                        self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![id]).map_err(err)?;
                        self.learn("entity", id, "noticed")?;
                        big = Some(if sleeping == "sleep" {
                            format!("{pname} wakes to {name} coming in from {from}.")
                        } else {
                            format!("{name} comes in from {from}.")
                        });
                    }
                }
            }
            // Pickpockets in crowded towns.
            if big.is_none()
                && public
                && !in_fight
                && let Some(t) = town
                && t.size >= 2
                && !sleeping.eq("sleep")
            {
                let unrest: i32 =
                    self.db.query_row("SELECT unrest FROM settlements WHERE location_id = ?1", params![t.location_id], |r| r.get(0)).map_err(err)?;
                let per_hour = 0.02 * (1.0 + unrest as f64 / 5.0) * (2.0 - t.wealth as f64 / 3.0).max(0.5);
                if self.happens_once(referee, "ev:pickpocket", chance_over(per_hour, hours))? {
                    let purse = self.purse(pid)?;
                    let have = self.balance(purse)?;
                    if have > 0 {
                        let eye = self.eye(pid)? + crate::npc::growth::rank_bonus(self.skill_rank(pid, "perception")?);
                        let c = self.check_once(referee, "ev:pickpocket:check", 9.0, eye)?;
                        if c.degree.succeeded() {
                            // Nobody notices. The purse is just lighter.
                            let take = ((have as f64) * (0.1 + 0.2 * referee.unit())).round().max(1.0) as i64;
                            self.transfer(purse, crate::world::economy::WORLD_ACCOUNT, take.min(have), "pickpocketed")?;
                            self.log_event("pickpocketed", Some(here), serde_json::json!({ "amount": take }))?;
                        } else {
                            let thief = self.add_entity("npc", "Pickpocket", Some(here), 2)?;
                            self.db
                            .execute("UPDATE entities SET aware = 1, stealth = 3, detail = 'A street thief, caught with a hand in a purse.' WHERE id = ?1", params![thief])
                            .map_err(err)?;
                            self.learn("entity", thief, "noticed")?;
                            big =
                                Some(format!("Someone's hand is in {pname}'s coin purse: a pickpocket, caught in the act and already pulling away."));
                        }
                    }
                }
            }
            // Angry towns boil over.
            if big.is_none()
                && public
                && let Some(t) = town
            {
                let (unrest, prosperity): (i32, f64) = self
                    .db
                    .query_row("SELECT unrest, prosperity FROM settlements WHERE location_id = ?1", params![t.location_id], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .map_err(err)?;
                if unrest >= 7 && self.happens_once(referee, "ev:unrest", chance_over(0.04, hours))? {
                    let crushing: bool = self
                        .db
                        .query_row(
                            "SELECT COUNT(*) > 0 FROM holdings WHERE location_id = ?1 AND kind = 'settlement' AND policy IN ('high', 'crushing')",
                            params![t.location_id],
                            |r| r.get(0),
                        )
                        .map_err(err)?;
                    let why = if crushing {
                        "the taxes"
                    } else if prosperity < 0.9 {
                        "the price of bread"
                    } else {
                        "the people who run the town"
                    };
                    big = Some(format!("An angry crowd is gathering nearby, shouting about {why}."));
                }
            }
            // Most of what goes on in a town has nothing to do with the player.
            if big.is_none()
                && let Some(t) = about
            {
                big = self.around(referee, t, pid, pname, hours)?;
            }
            lines.extend(big);
            Ok((!lines.is_empty()).then(|| format!("<event>\n{}\n</event>", lines.join("\n"))))
        }
    }
}

pub(crate) mod happenings {
    //! Everyday happenings: what a town does around the player that isn't about them, and isn't
    //! trouble half the time. Someone needs a hand, a celebration spills into the street, a trader
    //! has too much of something, a quarrel breaks out. Each is something to walk past or step into.
    //!
    //! Rust rolls when one comes and which kind, weighted by how the town really is: an angry town
    //! quarrels, a thriving one celebrates, a glut or a shortage is one the market really has, and
    //! somebody only knows the player from talk that is really going around. Never twice in half a
    //! day, never one of the last few kinds, only among people and only by day or evening.

    use rusqlite::{OptionalExtension, params};

    use crate::npc::referee::Referee;
    use crate::world::clock::{DayPart, HOUR};
    use crate::world::{Result, World, clock, err};

    /// The odds in an hour spent out among people.
    const PER_HOUR: f64 = 0.08;
    /// How long after one before another may come.
    const APART: i64 = 12 * HOUR;
    /// How many kinds back must not come again.
    const REMEMBERED: usize = 4;

    /// A market's goods in the words people use.
    fn goods(category: &str) -> &str {
        match category {
            "materials" => "raw materials",
            "luxury" => "fine goods",
            "animals" => "livestock",
            other => other,
        }
    }

    impl World {
        /// What goes on around the player in this town after `hours` out among its people, when it's
        /// time for something. A pace the player chose for quiet leaves out what could turn ugly.
        /// Call with the turn set.
        pub(in crate::narration) fn around(&self, referee: &mut Referee, town: i64, pid: i64, pname: &str, hours: f64) -> Result<Option<String>> {
            let now = self.now()?;
            let soon = self.meta("happening_at")?.and_then(|v| v.parse::<i64>().ok()).is_some_and(|at| now - at < APART);
            if soon
                || clock::part(now) == DayPart::Night
                || !self.happens_once(referee, "ev:around", crate::world::events::chance_over(PER_HOUR, hours.min(4.0)))?
            {
                return Ok(None);
            }
            let gentle = self.options()?.1.patient();
            self.happening(referee, town, pid, pname, gentle)
        }

        /// Picks what happens and remembers it.
        fn happening(&self, referee: &mut Referee, town: i64, pid: i64, pname: &str, gentle: bool) -> Result<Option<String>> {
            let (unrest, prosperity): (i32, f64) = self
                .db
                .query_row("SELECT unrest, prosperity FROM settlements WHERE location_id = ?1", params![town], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(err)?;
            let goods_at = |sql: &str| -> Result<Option<String>> {
                self.db
                .query_row(&format!("SELECT category FROM market WHERE location_id = ?1 AND category NOT IN ('service', 'lodging', 'magic', 'other') AND {sql} LIMIT 1"), params![town], |r| r.get(0))
                .optional()
                .map_err(err)
            };
            // Something the player did that people here are really talking about.
            let deed: Option<String> = self
            .db
            .query_row(
                "SELECT f.summary FROM hearsay h JOIN facts f ON f.id = h.fact_id WHERE h.location_id = ?1 AND f.actor_id = ?2 AND h.reach >= 0.3 ORDER BY h.reach * f.juice DESC, f.id DESC LIMIT 1",
                params![town, pid],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?
            .filter(|_| self.disguise().is_ok_and(|d| d.is_none()));
            let good = if prosperity > 1.1 { 2.0 } else { 1.0 };
            let bad = 0.6 + unrest as f64 / 4.0;
            let mut table: Vec<(f64, (&str, String))> = vec![
                (good, ("celebration", "People nearby are celebrating something, and strangers are welcome to join in.".into())),
                (1.0, ("help", "Someone nearby is in a small trouble of their own and is asking passersby for help.".into())),
                (1.0, ("work", "Someone nearby is short a pair of hands today and is asking around for help, for pay.".into())),
                (0.8, ("traveler", "Someone fresh off the road is telling anyone who'll listen about where they've been.".into())),
                (0.7, ("mistaken", format!("Someone mistakes {pname} for a person they know."))),
                (0.8, ("performer", "Someone is performing for passersby, and a small crowd has stopped to watch.".into())),
                (0.6, ("lost", "Someone nearby is searching for a thing they've lost, and it plainly matters to them.".into())),
            ];
            if let Some(g) = goods_at("supply > 1.25 ORDER BY supply DESC")? {
                table.push((1.5, ("glut", format!("A seller nearby has far more {} than buyers, and is letting it go cheap.", goods(&g)))));
            }
            if !gentle {
                table.push((bad, ("quarrel", "Two people nearby are quarreling loudly, and it could turn ugly.".into())));
                table.push((0.5, ("accident", "There's an accident nearby: somebody is hurt, and people are calling for help.".into())));
                if let Some(g) = goods_at("supply < 0.75 ORDER BY supply")? {
                    table.push((1.5, ("shortage", format!("People are pressing around a seller for the last of the {}.", goods(&g)))));
                }
                if let Some(d) = deed {
                    table.push((2.0, ("known", format!("Someone here recognizes {pname} from the talk going around: {}", d.trim()))));
                }
            }
            let recent: Vec<String> = self.meta("happenings")?.unwrap_or_default().split(',').filter(|k| !k.is_empty()).map(String::from).collect();
            table.retain(|(_, (kind, _))| !recent.iter().any(|r| r == kind));
            let Some((kind, line)) = referee.pick(&table).cloned() else { return Ok(None) };
            let mut kept = recent;
            kept.push(kind.to_string());
            let kept = &kept[kept.len().saturating_sub(REMEMBERED)..];
            self.set_meta("happenings", &kept.join(","))?;
            self.set_meta("happening_at", &self.now()?.to_string())?;
            Ok(Some(line))
        }
    }
}

pub(crate) mod legacy {
    //! New Life: after the player dies and the epilogue is written, a new character starts in the
    //! same world, after however much time the epilogue says passed. The old story's save stays as
    //! it was; the new story gets a copy of the world that has moved on.
    //!
    //! What carries over is the world, not the character: the fallen hero stays in the world as
    //! history, what they owned stays where it was, places they found are remembered as tales, the
    //! world's memories stay searchable, and the clock jumps forward so the living world catches up
    //! (projects finish, dungeons get new tenants) wherever the new character goes.

    use std::path::Path;

    use rusqlite::params;
    use serde_json::json;

    use crate::world::{Result, World, err};

    impl World {
        /// Copies this world to a new save file for the next life.
        pub fn fork(&self, to: &Path) -> Result<()> {
            if let Some(dir) = to.parent() {
                std::fs::create_dir_all(dir).map_err(err)?;
            }
            if to.exists() {
                std::fs::remove_file(to).map_err(err)?;
            }
            self.db.execute("VACUUM INTO ?1", params![to.to_string_lossy()]).map(|_| ()).map_err(err)
        }

        /// Readies a forked world for the same story carrying on inside another World or Scenario.
        /// Every place, person and memory made so far stays. With `replot` the hidden plot changes: a
        /// Scenario is left or entered. Everything the last one set in motion ends there (its
        /// milestones, ending, timeline and pressures), and days count from today, or a story already
        /// weeks old would arrive past all the new one's deadlines.
        pub fn enter_setting(&mut self, replot: bool) -> Result<()> {
            self.set_turn("", "")?;
            if !replot {
                return Ok(());
            }
            let tx = self.tx()?;
            const PLOT: [&str; 13] = [
                "scenario",
                "scenario_hash",
                "scenario_day0",
                "ending",
                "ending_untold",
                "endings_fresh",
                "endings_held",
                "pressures",
                "pressures_hash",
                "pressure_next",
                "pressure_stage",
                "stall_quiet",
                // Every milestone and timeline mark (world.rs).
                "scn:*",
            ];
            for key in PLOT {
                self.db.execute("DELETE FROM meta WHERE key GLOB ?1", params![key]).map_err(err)?;
                // Out of the journal too, and out of the versions put aside: undoing or cycling an
                // older turn would bring the old plot's marks back, or act on whatever has since
                // taken their rows. One of an entry's two halves always names the key (world.rs).
                let quoted = if key.ends_with('*') { format!("'{key}") } else { format!("'{key}',*") };
                let insert = format!("INSERT INTO \"meta\" (rowid,\"key\",\"value\") VALUES([0-9]*,{quoted}");
                let update = format!("UPDATE \"meta\" SET \"key\"={quoted}");
                for table in ["undo_log", "undo_stash"] {
                    self.db
                        .execute(
                            &format!("DELETE FROM {table} WHERE sql GLOB ?1 OR redo GLOB ?1 OR sql GLOB ?2 OR redo GLOB ?2"),
                            params![insert, update],
                        )
                        .map_err(err)?;
                }
            }
            self.set_meta("scenario_day0", &(crate::world::clock::day(self.now()?) - 1).to_string())?;
            tx.commit().map_err(err)
        }

        /// Turns a forked world into the start of a new life: the old hero becomes history, time
        /// moves on, and a new player exists. Returns the new player's entity id. Not undoable: it's
        /// the new story's starting point.
        pub fn begin_new_life(&mut self, minutes: i64, name: &str) -> Result<i64> {
            self.set_turn("", "")?;
            let tx = self.tx()?;
            let fallen: Vec<(i64, String)> = {
                let mut stmt = self.db.prepare("SELECT id, name FROM entities WHERE kind = 'player'").map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            self.db.execute("UPDATE entities SET kind = 'fallen' WHERE kind = 'player'", []).map_err(err)?;
            // What the last hero saw firsthand, the next one only knows from tales.
            self.db.execute("UPDATE knowledge SET state = 'noticed' WHERE state = 'known'", []).map_err(err)?;
            // The old story's turns are history now, not messages in this story.
            self.db.execute("UPDATE memories SET kind = 'legacy' || substr(kind, 5) WHERE kind = 'turn' OR kind LIKE 'turn.%'", []).map_err(err)?;
            // A copied world must not revive excluded testimony by prefixing its
            // text and throwing away the associated editorial decisions.
            self.db
                .execute(
                    "DELETE FROM npc_memories WHERE EXISTS (SELECT 1 FROM evidence_notes x
            WHERE x.owner=npc_memories.entity_id AND x.source=npc_memories.source_turn AND x.original=npc_memories.text)",
                    [],
                )
                .map_err(err)?;
            self.db.execute_batch("DELETE FROM memory_sources; DELETE FROM memory_edits; DELETE FROM story_settings; DELETE FROM personal_vectors; DELETE FROM evidence_notes; DELETE FROM episodes;").map_err(err)?;
            // The new hero is a stranger. People keep their memories of the fallen one, as that.
            let names = fallen.iter().map(|f| f.1.as_str()).collect::<Vec<_>>().join(" and ");
            self.db
                .execute(
                    "UPDATE npc_memories SET text = 'Of ' || ?1 || ', who died: ' || text WHERE text NOT LIKE 'Of %, who died: %'",
                    params![names],
                )
                .map_err(err)?;
            self.db
            .execute_batch("UPDATE npc_minds SET trust = 0, affection = 0, fear = 0, thoughts = '', intent = ''; DELETE FROM meta WHERE key LIKE 'shown_mind:%';")
            .map_err(err)?;
            // The fallen hero's promises, debts and goals died with them.
            self.end_all_threads()?;
            // Nobody has laid eyes on the new hero yet, and the grudges people in town held were
            // against the fallen one: a thug who killed the last hero doesn't go for a stranger on
            // sight (playtest 3 lost the second hero to the first one's killer, then to his crew
            // while she slept). Out in the wilds and in dungeons, what attacks anyone still does,
            // and beasts are beasts wherever they are.
            self.db.execute("UPDATE entities SET aware = 0 WHERE kind NOT IN ('player', 'fallen')", []).map_err(err)?;
            let townsfolk: Vec<i64> = {
                let mut stmt = self
                    .db
                    .prepare("SELECT id, location_id FROM entities WHERE hostile = 1 AND kind IN ('npc', 'group') AND location_id IS NOT NULL")
                    .map_err(err)?;
                let rows: Vec<(i64, i64)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
                let mut out = Vec::new();
                for (id, at) in rows {
                    if self.town_of(at)?.is_some() {
                        out.push(id);
                    }
                }
                out
            };
            for id in townsfolk {
                self.db.execute("UPDATE entities SET hostile = 0 WHERE id = ?1", params![id]).map_err(err)?;
                self.db.execute("UPDATE npc_minds SET attitude = 'wary' WHERE entity_id = ?1", params![id]).map_err(err)?;
            }
            self.db.execute("UPDATE npc_minds SET fight = ''", []).map_err(err)?;
            // Scores to settle were with the fallen hero.
            self.db.execute("DELETE FROM meta WHERE key LIKE 'fight_mark%'", []).map_err(err)?;
            // Their company scatters: companions and hirelings go their own way, anyone sent on an
            // errand comes back to find nobody to report to, staff stop being paid by a dead owner,
            // and what the hero owned has no owner until someone claims it.
            self.db
            .execute_batch(
                "UPDATE entities SET location_id = (SELECT return_to FROM errands r WHERE r.agent_id = entities.id AND r.status IN ('out', 'held') AND r.return_to IS NOT NULL ORDER BY r.id DESC LIMIT 1)
                   WHERE id IN (SELECT agent_id FROM errands WHERE status IN ('out', 'held') AND return_to IS NOT NULL);
                 UPDATE errands SET status = 'absconded', told = 1, overdue_told = 1 WHERE status IN ('out', 'held');
                 DELETE FROM party;
                 UPDATE jobs SET status = 'quit' WHERE status = 'active' AND (worker_id IN (SELECT id FROM entities WHERE kind = 'fallen')
                   OR employer_id IN (SELECT id FROM entities WHERE kind = 'fallen')
                   OR holding_id IN (SELECT id FROM holdings WHERE owner_id IN (SELECT id FROM entities WHERE kind = 'fallen') OR tenant_id IN (SELECT id FROM entities WHERE kind = 'fallen')));
                 UPDATE holdings SET tenant_id = NULL, rent = 0 WHERE tenant_id IN (SELECT id FROM entities WHERE kind = 'fallen');
                 UPDATE holdings SET owner_id = NULL WHERE owner_id IN (SELECT id FROM entities WHERE kind = 'fallen');
                 DELETE FROM meta WHERE key IN ('fed_at', 'drank_at', 'disguise', 'cured_ok', 'body_news') OR key LIKE 'held%';",
            )
            .map_err(err)?;
            // A fresh journal for the new story.
            self.db
            .execute_batch(
                "DELETE FROM undo_log; DELETE FROM undo_stash; DELETE FROM checkpoints; DELETE FROM rolls; DELETE FROM meta WHERE key = 'death_turn';",
            )
            .map_err(err)?;
            self.advance(minutes)?;
            // The card's days count again from the new life's first, and an ending the last life
            // reached was theirs.
            self.set_meta("scenario_day0", &(crate::world::clock::day(self.now()?) - 1).to_string())?;
            self.db.execute("DELETE FROM meta WHERE key IN ('ending', 'ending_untold')", []).map_err(err)?;
            self.set_meta("endings_fresh", "1")?;
            self.log_event(
                "new_life",
                None,
                json!({ "fallen": fallen.iter().map(|f| json!({ "id": f.0, "name": f.1 })).collect::<Vec<_>>(), "minutes": minutes }),
            )?;
            let id = self.add_entity("player", name, None, 1)?;
            tx.commit().map_err(err)?;
            Ok(id)
        }
    }
}

pub(crate) mod pressure {
    //! What a scenario sets in motion, pressing in when the story stalls.
    //!
    //! - **Digest.** Once per version of a Scenario card, in the background, the card and its
    //!   opening are read for what is moving on its own: dangers, schemes, deadlines and people
    //!   closing in that would reach the player character even if they did nothing. Each comes as a
    //!   sign (it draws closer) and an arrival (it reaches them). Stored in meta, outside any turn.
    //! - **Stalls.** Rust counts player turns in a row where nothing happened: no outcome, no arrival,
    //!   no event, no thread moved, nobody's feelings changed. After `STALL_TURNS` of them (a turn of
    //!   talk counts half), the next
    //!   pressure's sign comes as an `<event>`; after another stall, its arrival. Then the next one.
    //!   A pressure whose people are dead, or whose thread is already settled, is skipped.
    //! - Only Scenario stories, under the Scenario Goals switch: a World is a sandbox where quiet
    //!   moments may stay quiet, and a Character's story lives between two people.
    //!
    //! The counts are journaled under the turn, so deleting or editing a message takes them back.

    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};

    use crate::world::{Result, World, err};

    /// Quiet player turns in a row before something presses in.
    pub const STALL_TURNS: i64 = 6;
    /// The most pressures kept from one card.
    const MAX_PRESSURES: usize = 4;

    /// How a turn counts toward a stall. A conversation is worth having, so a turn of talk counts
    /// half, but the danger closing in doesn't stop to listen.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Lull {
        None,
        Talk,
        Quiet,
    }

    #[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
    pub struct Pressure {
        pub name: String,
        #[serde(default)]
        pub who: String,
        pub sign: String,
        pub arrives: String,
    }

    /// The digest's answer.
    #[derive(Debug, Default, Deserialize)]
    pub struct PressuresIn {
        #[serde(default)]
        pub pressures: Vec<Pressure>,
    }

    /// The digest's answer shape.
    pub fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "pressures": { "type": "array", "maxItems": MAX_PRESSURES, "items": { "type": "object",
                    "properties": {
                        "name": { "type": "string", "maxLength": 80 },
                        "who": { "type": "string", "maxLength": 80 },
                        "sign": { "type": "string", "maxLength": 300 },
                        "arrives": { "type": "string", "maxLength": 300 }
                    },
                    "required": ["name", "who", "sign", "arrives"] } }
            },
            "required": ["pressures"]
        })
    }

    impl World {
        fn meta_int(&self, key: &str) -> Result<i64> {
            Ok(self.meta(key)?.and_then(|v| v.parse().ok()).unwrap_or(0))
        }

        /// Whether the card and opening the pressures were read from have changed (or were never read).
        pub fn pressures_stale(&self, source: &str) -> Result<bool> {
            Ok(self.meta("pressures_hash")?.as_deref() != Some(format!("{:x}", crate::stable_hash(source)).as_str()))
        }

        /// Keeps a digest, cleaned, and starts it from its first pressure.
        pub fn set_pressures(&self, source: &str, list: Vec<Pressure>) -> Result<usize> {
            let clean = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
            let list: Vec<Pressure> = list
                .into_iter()
                .map(|p| Pressure { name: clean(&p.name), who: clean(&p.who), sign: clean(&p.sign), arrives: clean(&p.arrives) })
                .filter(|p| !p.name.is_empty() && !p.sign.is_empty() && !p.arrives.is_empty())
                .take(MAX_PRESSURES)
                .collect();
            let n = list.len();
            self.set_meta("pressures", &serde_json::to_string(&list).map_err(err)?)?;
            self.set_meta("pressures_hash", &format!("{:x}", crate::stable_hash(source)))?;
            self.set_meta("pressure_next", "0")?;
            self.set_meta("pressure_stage", "0")?;
            Ok(n)
        }

        pub fn pressures(&self) -> Result<Vec<Pressure>> {
            Ok(self.meta("pressures")?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default())
        }

        /// Everyone the world has by that name (whole, or holding it: "The Red Hand" for "Red Hand")
        /// is dead. A group with some left alive still presses, and "guards" never matches a "Guard".
        fn all_dead(&self, who: &str) -> Result<bool> {
            let want = crate::world::build::simplify(who);
            if want.is_empty() {
                return Ok(false);
            }
            let mut stmt = self.db.prepare("SELECT name, alive FROM entities WHERE kind <> 'player'").map_err(err)?;
            let rows: Vec<(String, bool)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
            let named: Vec<bool> = rows
                .into_iter()
                .filter(|(n, _)| {
                    let n = crate::world::build::simplify(n);
                    n == want || format!(" {n} ").contains(&format!(" {want} "))
                })
                .map(|(_, alive)| alive)
                .collect();
            Ok(!named.is_empty() && named.iter().all(|alive| !alive))
        }

        /// Nothing left to press: whoever is behind it is dead, or a thread about it is settled.
        fn pressure_spent(&self, p: &Pressure) -> Result<bool> {
            if self.all_dead(&p.who)? {
                return Ok(true);
            }
            let want = crate::world::build::simplify(&p.name);
            if want.split_whitespace().count() < 2 {
                return Ok(false);
            }
            let mut stmt = self.db.prepare("SELECT text FROM threads WHERE status IN ('done', 'failed', 'dropped')").map_err(err)?;
            let settled: Vec<String> = stmt.query_map([], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
            Ok(settled.iter().any(|t| crate::world::build::simplify(t).contains(&want)))
        }

        /// One resolved player turn: `quiet` when nothing happened in it. Returns the line for the
        /// turn's <event> when the story has stalled long enough and a pressure is left. Call with
        /// the turn set to the player's message.
        pub fn stall_step(&self, lull: Lull) -> Result<Option<String>> {
            if lull == Lull::None {
                if self.meta_int("stall_quiet")? != 0 {
                    self.set_meta("stall_quiet", "0")?;
                }
                return Ok(None);
            }
            // Counted in halves, so talk can count for one.
            let n = self.meta_int("stall_quiet")? + if lull == Lull::Talk { 1 } else { 2 };
            if n < STALL_TURNS * 2 {
                self.set_meta("stall_quiet", &n.to_string())?;
                return Ok(None);
            }
            self.set_meta("stall_quiet", "0")?;
            let list = self.pressures()?;
            let mut next = self.meta_int("pressure_next")?.max(0) as usize;
            let mut stage = self.meta_int("pressure_stage")?;
            while let Some(p) = list.get(next) {
                if self.pressure_spent(p)? {
                    next += 1;
                    stage = 0;
                    continue;
                }
                let line = if stage == 0 { p.sign.clone() } else { p.arrives.clone() };
                if stage == 0 {
                    stage = 1;
                } else {
                    next += 1;
                    stage = 0;
                }
                self.set_meta("pressure_next", &next.to_string())?;
                self.set_meta("pressure_stage", &stage.to_string())?;
                return Ok(Some(line));
            }
            self.set_meta("pressure_next", &next.to_string())?;
            Ok(None)
        }
    }
}

pub(crate) mod scenario {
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

    use rusqlite::{OptionalExtension, params};
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};

    use crate::world::clock::{self, DAY, HOUR};
    use crate::world::{Result, World, err};

    /// Section headings that hold the scenario's structure, hidden from the narrator.
    const HIDDEN: [&str; 4] = ["goal", "milestones", "endings", "timeline"];
    const ALL: [&str; 5] = ["goal", "milestones", "endings", "timeline", "situation"];

    fn heading(line: &str) -> Option<&'static str> {
        let l = line.trim().trim_start_matches('#').trim().trim_start_matches("**").to_lowercase();
        ALL.iter()
            .find(|h| {
                l.starts_with(*h) && l[h.len()..].trim_start().trim_start_matches("**").trim_start().starts_with(':')
                    || l.trim_end_matches(['*', ':']).trim() == **h
            })
            .copied()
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
        "stolen",
        "true",
        "real",
        "original",
        "old",
        "torn",
        "wet",
        "damp",
        "soaked",
        "sealed",
        "folded",
        "rolled",
        "wrapped",
        "oilskin",
        "waxed",
        "leather",
        "small",
        "crumpled",
        "battered",
        "missing",
        "secret",
        "hidden",
        "lost",
        "rusted",
        "rusty",
        "broken",
        "cracked",
        "worn",
        "dusty",
        "bloodstained",
        "stained",
        "the",
        "a",
        "an",
        "faded",
        "signed",
        "unsigned",
        "genuine",
        "precious",
        "heavy",
    ];

    /// Whether something carried is the thing a goal names: the same words, or the same kind of
    /// thing ("manifest") with nothing in its name that makes it a different one. Playtest 4's
    /// heir carried a "stolen manifest" and the goal's "Pale Queen's true manifest" never counted.
    pub fn is_the_thing(carried: &str, wanted: &str) -> bool {
        let n = crate::world::build::simplify(carried);
        let w = crate::world::build::simplify(wanted);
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
        let proper = |x: &str| {
            !titled
                && raw.iter().any(|r| {
                    stem(&crate::world::build::simplify(r.trim_end_matches("'s").trim_end_matches('\''))) == x
                        && r.chars().next().is_some_and(char::is_uppercase)
                })
        };
        const NOT_IT: [&str; 10] = ["fake", "forged", "forgery", "copy", "false", "blank", "empty", "counterfeit", "replica", "other"];
        have[..have.len() - 1]
            .iter()
            .all(|x| want.contains(x) || x.len() < 3 || DESCRIBING.contains(&x.as_str()) || (!NOT_IT.contains(&x.as_str()) && !titled && !proper(x)))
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

    pub const CONDITIONS: [&str; 11] =
        ["has_item", "lacks", "dead", "alive", "at", "trusts", "knows_place", "day", "before_day", "thread_done", "milestone"];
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

    impl World {
        /// Whether the card's scenario sections need compiling (new or changed since last time).
        pub fn scenario_stale(&self, sections: &str) -> Result<bool> {
            Ok(self.meta("scenario_hash")?.as_deref() != Some(format!("{:x}", crate::stable_hash(sections)).as_str()))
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
            self.set_meta("endings_fresh", "1")?;
            self.set_meta("scenario_hash", &format!("{:x}", crate::stable_hash(sections)))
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
            let want = crate::world::build::simplify(name);
            let mut stmt = self.db.prepare("SELECT id, name, alive FROM entities WHERE kind <> 'player'").map_err(err)?;
            let rows: Vec<(i64, String, bool)> =
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
            Ok(rows
                .into_iter()
                .find(|(_, n, _)| {
                    let n = crate::world::build::simplify(n);
                    !want.is_empty() && (n == want || n.contains(&want) || want.contains(&n))
                })
                .map(|(id, _, alive)| (id, alive)))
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
            let want = crate::world::build::simplify(&c.subject);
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
                        let n = crate::world::build::simplify(&self.location_name(l)?);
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
                    Some((id, true)) => self
                        .db
                        .query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get::<_, i64>(0))
                        .optional()
                        .map_err(err)?
                        .is_some_and(|t| t >= c.value),
                    _ => false,
                },
                "knows_place" => {
                    let mut stmt = self
                        .db
                        .prepare("SELECT l.name FROM locations l JOIN knowledge k ON k.subject = 'location' AND k.subject_id = l.id")
                        .map_err(err)?;
                    let names: Vec<String> = stmt.query_map([], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
                    names.iter().any(|n| {
                        let n = crate::world::build::simplify(n);
                        !want.is_empty() && (n == want || n.contains(&want))
                    })
                }
                "day" => self.scenario_day()? >= c.value,
                "thread_done" => {
                    let mut stmt = self.db.prepare("SELECT text FROM threads WHERE status = 'done'").map_err(err)?;
                    let texts: Vec<String> = stmt.query_map([], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
                    texts.iter().any(|t| crate::world::build::simplify(t).contains(&want))
                }
                "milestone" => self.marked("milestone", c.subject.trim())?,
                _ => false,
            })
        }

        /// Whether every one of these holds. With `deep`, a milestone nobody marked yet also counts when its
        /// own conditions already hold.
        fn all_hold(&self, s: &Scenario, when: &[Condition], deep: u8) -> Result<bool> {
            for c in when {
                let mut ok = self.holds(c)?;
                if !ok
                    && deep > 0
                    && c.kind == "milestone"
                    && let Some(m) = s.milestones.iter().find(|m| m.name.trim() == c.subject.trim())
                {
                    let first: Vec<Condition> =
                        m.requires.iter().map(|r| Condition { kind: "milestone".into(), subject: r.clone(), value: 0 }).collect();
                    ok = self.scenario_day()? >= m.not_before_day
                        && (first.is_empty() || self.all_hold(s, &first, deep - 1)?)
                        && self.all_hold(s, &m.when, deep - 1)?;
                }
                if !ok {
                    return Ok(false);
                }
            }
            Ok(!when.is_empty())
        }

        /// An ending has to come true. One that already holds before the player acts on a newly read
        /// scenario (someone who is alive, a thing they start with) would close the story on its first turn,
        /// so it only counts once it has stopped holding and holds again. Call before the turn resolves.
        pub fn settle_endings(&self) -> Result<()> {
            if self.meta("endings_fresh")?.is_none() || self.player()?.is_none() {
                return Ok(());
            }
            let Some(s) = self.scenario()? else { return Ok(()) };
            let mut held = Vec::new();
            for (i, e) in s.endings.iter().enumerate() {
                if self.all_hold(&s, &e.when, 4)? {
                    eprintln!("[ai] scenario: the ending {:?} is already true, so it waits until it isn't", e.name);
                    held.push(i);
                }
            }
            self.set_meta("endings_held", &json!(held).to_string())?;
            self.db.execute("DELETE FROM meta WHERE key = 'endings_fresh'", []).map(|_| ()).map_err(err)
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
                let mut held: Vec<usize> = self.meta("endings_held")?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
                for (i, e) in s.endings.iter().enumerate() {
                    let ok = self.all_hold(&s, &e.when, 0)?;
                    if held.contains(&i) {
                        if !ok {
                            held.retain(|h| *h != i);
                            self.set_meta("endings_held", &json!(held).to_string())?;
                        }
                        continue;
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
            let told = format!("{about}\n{}", crate::prompts::ENDING);
            Ok(Some(format!("<ending name=\"{}\" kind=\"{}\">\n{}\n</ending>", attr(&name), attr(&kind), told.trim())))
        }
    }
}

pub(crate) mod sim {
    //! The world keeps moving when the player isn't looking.
    //!
    //! Places are simulated lazily: each one remembers when it was last updated, and when the
    //! player comes back Rust catches it up on everything that would have happened in between.
    //! The NPC building a shop has finished it (and it's earning), the dungeon left alone for weeks
    //! has bandits camped in it, prices have drifted. Big worlds stay cheap because only places the
    //! player touches ever get simulated.

    use rusqlite::{OptionalExtension, params};
    use serde_json::{Value, json};

    use crate::npc::referee::Referee;
    use crate::world::clock::{DAY, WEEK};
    use crate::world::{Result, World, err};

    /// Kinds of place that sit empty and can be claimed by whoever wanders in.
    const CLAIMABLE: [&str; 5] = ["dungeon", "ruin", "cave", "camp", "lair"];

    impl World {
        /// Something that takes time: a shop being built, a ship being repaired, a ritual.
        /// `result` says what exists once it's done, e.g. {"holding": {"kind": "business", ...}}.
        pub fn add_project(
            &self,
            kind: &str,
            name: &str,
            location: i64,
            owner: Option<i64>,
            worker_days: f64,
            workers: i32,
            result: Value,
        ) -> Result<i64> {
            self.db
            .execute(
                "INSERT INTO projects (kind, name, location_id, owner_id, work_needed, workers, result, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![kind, name, location, owner, worker_days, workers, result.to_string(), self.now()?],
            )
            .map_err(err)?;
            Ok(self.db.last_insert_rowid())
        }

        /// Brings a place up to the present. Returns the ids of the world events it produced, which
        /// stay unseen until the narrator shows them.
        pub fn catch_up(&self, referee: &mut Referee, location: i64) -> Result<Vec<i64>> {
            let now = self.now()?;
            let (kind, danger, updated, occupant): (String, i32, i64, Option<i64>) = self
                .db
                .query_row("SELECT kind, danger, updated_at, occupant FROM locations WHERE id = ?1", params![location], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .map_err(err)?;
            let elapsed = now - updated;
            if elapsed <= 0 {
                return Ok(Vec::new());
            }
            let tx = self.tx()?;
            let mut events = Vec::new();
            events.extend(self.progress_projects(referee, location, now)?);
            events.extend(self.run_holdings_at(referee, location)?);
            if CLAIMABLE.contains(&kind.as_str()) && occupant.is_none() {
                events.extend(self.maybe_occupy(referee, location, danger, elapsed)?);
            }
            events.extend(self.scavenge(referee, location, danger, elapsed)?);
            self.regroup(referee, location, elapsed)?;
            self.drift_market(referee, location, elapsed)?;
            self.db.execute("UPDATE locations SET updated_at = ?2 WHERE id = ?1", params![location, now]).map_err(err)?;
            tx.commit().map_err(err)?;
            Ok(events)
        }

        /// Nothing lies where it fell for long. What was left on the dead gets carried off: by
        /// something hostile here or next door if there is anything (kill it and it's there to take
        /// back), otherwise by passers-by, and then it's simply gone. Fast in towns and dangerous
        /// country, slow in quiet places.
        fn scavenge(&self, referee: &mut Referee, location: i64, danger: i32, elapsed: i64) -> Result<Vec<i64>> {
            let loose: Vec<i64> =
                {
                    let mut stmt = self
                .db
                .prepare("SELECT id FROM items WHERE location_id = ?1 AND owner_id IS NULL AND dropped_at IS NOT NULL AND for_sale = 0 ORDER BY id")
                .map_err(err)?;
                    let rows = stmt.query_map(params![location], |r| r.get(0)).map_err(err)?;
                    rows.collect::<std::result::Result<_, _>>().map_err(err)?
                };
            if loose.is_empty() {
                return Ok(Vec::new());
            }
            let town = self.settlement_of(location)?.is_some();
            let per_day = if town { 0.6 } else { (0.1 + 0.08 * danger.max(0) as f64).min(0.6) };
            let p = 1.0 - (1.0 - per_day).powf(elapsed.max(0) as f64 / DAY as f64);
            let taker: Option<i64> = self
            .db
            .query_row(
                "SELECT e.id FROM entities e WHERE e.alive = 1 AND e.kind <> 'player' AND e.hostile = 1 AND e.id NOT IN (SELECT entity_id FROM party)
                 AND (e.location_id = ?1 OR e.location_id IN (SELECT CASE WHEN a = ?1 THEN b ELSE a END FROM routes WHERE a = ?1 OR b = ?1))
                 ORDER BY e.location_id = ?1 DESC, e.id LIMIT 1",
                params![location],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
            let mut taken = 0;
            for id in loose {
                if referee.unit() >= p {
                    continue;
                }
                match taker.filter(|_| !town) {
                    Some(t) => self.db.execute("UPDATE items SET owner_id = ?2, location_id = NULL, dropped_at = NULL WHERE id = ?1", params![id, t]),
                    None => self.db.execute("UPDATE items SET location_id = NULL, dropped_at = NULL WHERE id = ?1", params![id]),
                }
                .map_err(err)?;
                taken += 1;
            }
            Ok(if taken > 0 { vec![self.log_event("scavenged", Some(location), json!({ "count": taken }))?] } else { Vec::new() })
        }

        /// The survivors of a fight, and anything else already alert to the player, don't wait
        /// politely in the next room: they gather where the player is about to walk in and lie low
        /// (unseen again, harder to spot). Away from towns, and only once a little time has passed.
        fn regroup(&self, referee: &mut Referee, location: i64, elapsed: i64) -> Result<()> {
            if elapsed < 20 || self.settlement_of(location)?.is_some() {
                return Ok(());
            }
            let player_at = match self.player()? {
                Some(p) => self.entity_location(p)?.unwrap_or(-1),
                None => -1,
            };
            let alert: Vec<i64> = {
                let mut stmt = self
                    .db
                    .prepare(
                        "SELECT e.id FROM routes r JOIN entities e ON e.location_id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END
                     WHERE (r.a = ?1 OR r.b = ?1) AND e.location_id <> ?2 AND e.alive = 1 AND e.hostile = 1 AND e.aware = 1 AND e.kind <> 'player'
                     AND e.id NOT IN (SELECT entity_id FROM party) AND e.id NOT IN (SELECT agent_id FROM errands WHERE status IN ('out', 'held'))
                     ORDER BY e.id LIMIT 3",
                    )
                    .map_err(err)?;
                let rows = stmt.query_map(params![location, player_at], |r| r.get(0)).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for id in alert {
                if referee.unit() >= 0.5 {
                    continue;
                }
                self.move_entity(id, location)?;
                let key = format!("lying_in_wait:{id}");
                if self.meta(&key)?.is_none() {
                    self.db.execute("UPDATE entities SET stealth = stealth + 3 WHERE id = ?1", params![id]).map_err(err)?;
                    self.set_meta(&key, "1")?;
                }
                self.db.execute("DELETE FROM knowledge WHERE subject = 'entity' AND subject_id = ?1", params![id]).map_err(err)?;
            }
            Ok(())
        }

        fn progress_projects(&self, referee: &mut Referee, location: i64, now: i64) -> Result<Vec<i64>> {
            let projects: Vec<(i64, String, Option<i64>, f64, f64, i32, String, i64)> = {
                let mut stmt = self
                .db
                .prepare("SELECT id, name, owner_id, progress, work_needed, workers, result, updated_at FROM projects WHERE location_id = ?1 AND status = 'active'")
                .map_err(err)?;
                let rows = stmt
                    .query_map(params![location], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))
                    .map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let mut events = Vec::new();
            for (id, name, owner, progress, needed, workers, result, updated) in projects {
                let days = (now - updated).max(0) as f64 / DAY as f64;
                // Some weeks go well, some don't.
                let done_now = progress + workers.max(0) as f64 * days * referee.variance(0.3);
                if done_now >= needed {
                    self.db
                        .execute("UPDATE projects SET progress = work_needed, status = 'done', updated_at = ?2 WHERE id = ?1", params![id, now])
                        .map_err(err)?;
                    let r: Value = serde_json::from_str(&result).unwrap_or(json!({}));
                    self.apply_project_result(&r)?;
                    if let Some(h) = r.get("holding") {
                        self.add_holding(
                            h["kind"].as_str().unwrap_or("property"),
                            h["name"].as_str().unwrap_or(&name),
                            Some(location),
                            owner,
                            h["value"].as_i64().unwrap_or(0),
                            h["income"].as_i64().unwrap_or(0),
                            h["upkeep"].as_i64().unwrap_or(0),
                        )?;
                    }
                    events.push(self.log_event("project_done", Some(location), json!({ "project": id, "name": name, "owner": owner }))?);
                } else {
                    self.db.execute("UPDATE projects SET progress = ?2, updated_at = ?3 WHERE id = ?1", params![id, done_now, now]).map_err(err)?;
                }
            }
            Ok(events)
        }

        /// Empty places get claimed. Each week alone there's a chance something moves in,
        /// higher in dangerous country.
        fn maybe_occupy(&self, referee: &mut Referee, location: i64, danger: i32, elapsed: i64) -> Result<Vec<i64>> {
            let living_hostiles: i64 = self
                .db
                .query_row("SELECT COUNT(*) FROM entities WHERE location_id = ?1 AND alive = 1 AND hostile = 1", params![location], |r| r.get(0))
                .map_err(err)?;
            let player_here: i64 = self
                .db
                .query_row("SELECT COUNT(*) FROM entities WHERE location_id = ?1 AND kind = 'player'", params![location], |r| r.get(0))
                .map_err(err)?;
            if living_hostiles > 0 || player_here > 0 {
                return Ok(Vec::new());
            }
            // Whole weeks, then what's left of one: the clock starts over at every visit, so a place
            // looked in on every few days would otherwise stay empty forever.
            let weeks = (elapsed as f64 / WEEK as f64).min(52.0);
            let p = 0.03 + 0.015 * danger.clamp(0, 10) as f64;
            for week in 0..weeks.ceil() as i64 {
                if !referee.happens(p * (weeks - week as f64).min(1.0)) {
                    continue;
                }
                // Prefer hostile factions that already roam here, weighted by strength.
                let factions: Vec<(f64, (i64, String, i32))> = {
                    let mut stmt = self.db.prepare("SELECT id, name, strength FROM factions WHERE hostile = 1").map_err(err)?;
                    let rows = stmt.query_map([], |r| Ok((r.get::<_, i32>(2)? as f64, (r.get(0)?, r.get(1)?, r.get(2)?)))).map_err(err)?;
                    rows.collect::<std::result::Result<_, _>>().map_err(err)?
                };
                let (faction, name, strength) = match referee.pick(&factions) {
                    Some(f) => f.clone(),
                    None => {
                        let kind = match danger {
                            0..=3 => "beasts",
                            4..=6 => "bandits",
                            _ => "monsters",
                        };
                        let mut title = kind.to_string();
                        title[..1].make_ascii_uppercase();
                        self.db
                            .execute(
                                "INSERT INTO factions (name, kind, strength, hostile) VALUES (?1, ?2, ?3, 1)",
                                params![title, kind, danger.max(1)],
                            )
                            .map_err(err)?;
                        (self.db.last_insert_rowid(), title, danger.max(1))
                    }
                };
                let tier = (danger.max(strength.min(10)) + referee.range(-1, 1) as i32).clamp(1, 10);
                let count = referee.range(3, 3 + danger.max(1) as i64) as i32;
                let g = self.add_entity("group", &name, Some(location), tier)?;
                self.db
                    .execute(
                        "UPDATE entities SET hostile = 1, count = ?2, faction_id = ?3, stealth = 2, perception = 3 WHERE id = ?1",
                        params![g, count, faction],
                    )
                    .map_err(err)?;
                self.db.execute("UPDATE locations SET occupant = ?2 WHERE id = ?1", params![location, faction]).map_err(err)?;
                return Ok(vec![self.log_event(
                    "occupied",
                    Some(location),
                    json!({ "faction": faction, "name": name, "group": g, "count": count }),
                )?]);
            }
            Ok(Vec::new())
        }

        /// Supply and demand wander a little and drift back toward normal.
        fn drift_market(&self, referee: &mut Referee, location: i64, elapsed: i64) -> Result<()> {
            let weeks = (elapsed as f64 / WEEK as f64).min(12.0);
            // Part of a week moves prices part of the way.
            let swing = 0.15 * weeks.min(1.0).sqrt();
            let rows: Vec<(String, f64, f64)> = {
                let mut stmt = self.db.prepare("SELECT category, supply, demand FROM market WHERE location_id = ?1").map_err(err)?;
                let rows = stmt.query_map(params![location], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let pull = 1.0 - 0.85f64.powf(weeks);
            for (cat, s, d) in rows {
                let s2 = (s + (1.0 - s) * pull) * referee.variance(swing);
                let d2 = (d + (1.0 - d) * pull) * referee.variance(swing);
                self.set_market(location, &cat, s2.clamp(0.2, 4.0), d2.clamp(0.2, 4.0))?;
            }
            Ok(())
        }

        pub(crate) fn parent_of(&self, loc: i64) -> Result<Option<i64>> {
            use rusqlite::OptionalExtension;
            Ok(self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![loc], |r| r.get(0)).optional().map_err(err)?.flatten())
        }

        /// The town the player is in goes on around them: what's being built gets done, business is
        /// done and prices move, a day at a time. What lies in its streets is picked over, unless
        /// that's where they stand.
        fn catch_up_town(&self, referee: &mut Referee, town: i64) -> Result<Vec<i64>> {
            let now = self.now()?;
            let elapsed =
                now - self.db.query_row("SELECT updated_at FROM locations WHERE id = ?1", params![town], |r| r.get::<_, i64>(0)).map_err(err)?;
            if elapsed < DAY {
                return Ok(Vec::new());
            }
            let tx = self.tx()?;
            let mut events = self.progress_projects(referee, town, now)?;
            events.extend(self.run_holdings_at(referee, town)?);
            if self.player()?.map(|p| self.entity_location(p)).transpose()?.flatten() != Some(town) {
                events.extend(self.scavenge(referee, town, 0, elapsed)?);
            }
            self.drift_market(referee, town, elapsed)?;
            self.db.execute("UPDATE locations SET updated_at = ?2 WHERE id = ?1", params![town, now]).map_err(err)?;
            tx.commit().map_err(err)?;
            Ok(events)
        }

        /// The town the player is in, brought up to the present however they passed the time: a stay
        /// at the inn, days on the road there, a jump ahead. Cheap; call every turn with the turn set.
        pub fn town_goes_on(&self, referee: &mut Referee) -> Result<Vec<i64>> {
            let Some(here) = self.player()?.map(|p| self.entity_location(p)).transpose()?.flatten() else { return Ok(Vec::new()) };
            self.town_of(here)?.map_or(Ok(Vec::new()), |town| self.catch_up_town(referee, town))
        }

        /// The player walks out: everything up to now happened, or didn't, in front of them. Counted
        /// from before their stay, a week at their own camp let someone move in and strip it in the
        /// ten minutes they were gone. A town has days of its own (`town_goes_on`).
        pub(in crate::narration) fn leave(&self, from: i64, to: i64) -> Result<()> {
            if from == to {
                return Ok(());
            }
            let now = self.now()?;
            self.db
            .prepare_cached(
                "WITH RECURSIVE
                     out(id, depth) AS (SELECT ?1, 0 UNION ALL SELECT l.parent_id, depth + 1 FROM locations l JOIN out ON l.id = out.id WHERE l.parent_id IS NOT NULL AND depth < 11),
                     into_(id, depth) AS (SELECT ?2, 0 UNION ALL SELECT l.parent_id, depth + 1 FROM locations l JOIN into_ ON l.id = into_.id WHERE l.parent_id IS NOT NULL AND depth < 11)
                 UPDATE locations SET updated_at = ?3 WHERE id IN (SELECT id FROM out) AND id NOT IN (SELECT id FROM into_) AND kind <> 'settlement' AND updated_at < ?3",
            )
            .and_then(|mut q| q.execute(params![from, to, now]))
            .map(|_| ())
            .map_err(err)
        }

        /// Catches up a place the player is about to walk into, and what it's part of (the town
        /// around a shop, the dungeon around a room). Where the player is right now is never touched
        /// by offscreen simulation, but for the business of the town they're in.
        pub fn catch_up_around(&self, referee: &mut Referee, loc: i64) -> Result<Vec<i64>> {
            let mut inside = std::collections::HashSet::new();
            let mut standing = None;
            if let Some(p) = self.player()? {
                let mut at = self.entity_location(p)?;
                standing = at;
                while let Some(l) = at {
                    if !inside.insert(l) {
                        break;
                    }
                    at = self.parent_of(l)?;
                }
            }
            let mut events = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let mut at = Some(loc);
            while let Some(l) = at {
                if !seen.insert(l) {
                    break;
                }
                if !inside.contains(&l) {
                    events.extend(self.catch_up(referee, l)?);
                } else if standing != Some(l) && self.location_kind(l)? == "settlement" {
                    events.extend(self.catch_up_town(referee, l)?);
                }
                at = self.parent_of(l)?;
            }
            Ok(events)
        }

        /// `catch_up_around` for the end of a journey: the spot the way in reaches, when that's inside
        /// the place they're headed for. A place not built yet has nothing in it to move on.
        pub fn catch_up_destination(&self, referee: &mut Referee, dest: i64) -> Result<Vec<i64>> {
            let spot = self.entry_spot(dest)?.unwrap_or(dest);
            if !self.is_built(spot)? { Ok(Vec::new()) } else { self.catch_up_around(referee, spot) }
        }

        /// What changed at a place while the player was away that anyone arriving would notice, as a
        /// line for the scene. Marks those events seen; the rest (who moved into the old crypt) stay
        /// unseen until the player finds them. Call with the turn set.
        pub fn news_note(&self, loc: i64, player: &str) -> Result<Option<String>> {
            let mut told = Vec::new();
            let mut at = Some(loc);
            let mut seen = std::collections::HashSet::new();
            while let Some(l) = at {
                if !seen.insert(l) || seen.len() > 3 {
                    break;
                }
                for (id, kind, data) in self.unseen_events(l)? {
                    let name = data["name"].as_str().unwrap_or("").trim().to_string();
                    let line = match kind.as_str() {
                        "project_done" if !name.is_empty() => format!("{name} has been finished."),
                        "holding_struggling" if !name.is_empty() => format!("{name} is struggling to pay its way."),
                        "development" if !name.is_empty() => format!("Around here: {name}"),
                        "rebellion" if !name.is_empty() => format!("{name} has thrown off its ruler."),
                        "scavenged" => "What was left lying here has been picked over.".to_string(),
                        _ => continue,
                    };
                    self.mark_seen(id)?;
                    told.push(line);
                }
                at = self.parent_of(l)?;
            }
            Ok((!told.is_empty()).then(|| format!("Changed since {player} was last here: {}", told.join(" "))))
        }

        /// World events at a place the player hasn't been shown yet.
        pub fn unseen_events(&self, location: i64) -> Result<Vec<(i64, String, Value)>> {
            let mut stmt = self.db.prepare("SELECT id, kind, data FROM events WHERE location_id = ?1 AND seen = 0 ORDER BY at").map_err(err)?;
            let rows = stmt
                .query_map(params![location], |r| {
                    let data: String = r.get(2)?;
                    Ok((r.get(0)?, r.get(1)?, serde_json::from_str(&data).unwrap_or(json!({}))))
                })
                .map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        pub fn mark_seen(&self, event: i64) -> Result<()> {
            self.db.execute("UPDATE events SET seen = 1 WHERE id = ?1", params![event]).map(|_| ()).map_err(err)
        }
    }
}

// endregion

// region: Memory and continuity

pub(crate) mod memory {
    //! Long term memory and Codex search, one hybrid engine for both. Every finished turn is split
    //! into short passages, and every Codex entry is indexed, twice: once for keyword search (FTS5,
    //! BM25, porter stemming) and once for meaning search (sqlite-vec, cosine over EmbeddingGemma 2
    //! vectors). A search runs both and merges the two rankings with Reciprocal Rank Fusion, so exact
    //! names and loose paraphrases both land. Every candidate also carries its cosine similarity to
    //! the query, so the caller can drop the ones that only ranked because something had to.

    use std::cmp::Ordering;
    use std::collections::{HashMap, HashSet};
    use std::sync::Once;

    use rusqlite::{OptionalExtension, params};
    use serde::Serialize;

    use crate::world::{Result, World, err};

    pub(crate) use index::Source;

    pub const DIMS: usize = 768;
    /// The usual RRF constant. Higher flattens the difference between rank 1 and rank 10.
    const RRF_K: f64 = 60.0;
    /// How many candidates each search contributes before fusing.
    const POOL: usize = 40;
    /// A memory passage is at most about this long, so a recall brings back the moment, not the
    /// whole turn.
    pub const PASSAGE_CHARS: usize = 600;

    /// Loads sqlite-vec into every connection opened after this.
    pub fn register_vec() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| unsafe {
            #[allow(clippy::missing_transmute_annotations)]
            rusqlite::ffi::sqlite3_auto_extension(Some(std::mem::transmute(sqlite_vec::sqlite3_vec_init as *const ())));
        });
    }

    pub(crate) fn blob(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    fn unblob(b: &[u8]) -> Vec<f32> {
        b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
    }

    /// Cosine similarity, 1 for the same direction.
    pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
        let (mut d, mut na, mut nb) = (0f32, 0f32, 0f32);
        for (x, y) in a.iter().zip(b) {
            d += x * y;
            na += x * x;
            nb += y * y;
        }
        if na == 0.0 || nb == 0.0 { 0.0 } else { d / (na.sqrt() * nb.sqrt()) }
    }

    fn check_dims(v: &[f32]) -> Result<()> {
        if v.len() != DIMS {
            return Err(format!("embedding has {} dims, expected {DIMS}", v.len()));
        }
        Ok(())
    }

    /// Cuts text to at most `max` bytes on a character boundary.
    pub fn clip(text: &str, max: usize) -> &str {
        if text.len() <= max {
            return text;
        }
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    }

    /// Turns free text into a safe FTS5 query: every word becomes a quoted term, joined with OR.
    pub(in crate::narration) fn fts_query(text: &str) -> Option<String> {
        let mut seen = HashSet::new();
        let terms: Vec<String> = text
            .split(|c: char| !c.is_alphanumeric())
            .map(|w| w.to_lowercase())
            .filter(|w| w.chars().count() >= 3 && !STOP.contains(&w.as_str()))
            .filter(|w| seen.insert(w.clone()))
            .take(40)
            .map(|w| format!("\"{w}\""))
            .collect();
        (!terms.is_empty()).then(|| terms.join(" OR "))
    }

    /// Words too common to say anything about which memory or entry is meant.
    const STOP: [&str; 58] = [
        "the", "and", "you", "your", "for", "with", "that", "this", "are", "was", "were", "but", "not", "have", "has", "had", "into", "from", "they",
        "them", "she", "her", "his", "him", "its", "our", "out", "who", "what", "when", "where", "why", "how", "all", "any", "can", "could", "would",
        "should", "will", "just", "then", "than", "there", "here", "about", "some", "like", "said", "say", "says", "too", "very", "one", "now",
        "back", "over", "down",
    ];

    /// One candidate from a hybrid search.
    #[derive(Clone, Debug)]
    pub struct Found {
        pub id: i64,
        /// The fused rank score.
        pub rrf: f64,
        /// Cosine similarity to the query vector, when there was one.
        pub sim: Option<f32>,
        /// Matched words of the query.
        pub keyword: bool,
    }

    /// Splits a finished turn into memory passages of about PASSAGE_CHARS: the player's part first
    /// (labeled with their name), then the narration, cut on paragraph and then sentence ends. Short
    /// neighbors are packed together so no passage is a lonely line.
    pub fn passages(player: Option<(&str, &str)>, narration: &str) -> Vec<String> {
        let mut units: Vec<String> = Vec::new();
        if let Some((name, text)) = player.filter(|(_, text)| !text.trim().is_empty()) {
            units.extend(split_long(&format!("{name}: {}", text.trim())));
        }
        for para in narration.split('\n').map(str::trim).filter(|p| !p.is_empty()) {
            units.extend(split_long(para));
        }
        let mut out = Vec::new();
        let mut cur = String::new();
        for u in units {
            if !cur.is_empty() && cur.len() + 1 + u.len() > PASSAGE_CHARS {
                out.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(&u);
        }
        if !cur.is_empty() {
            out.push(cur);
        }
        out
    }

    /// A paragraph longer than a passage, cut at sentence ends.
    fn split_long(p: &str) -> Vec<String> {
        if p.is_empty() {
            return Vec::new();
        }
        if p.len() <= PASSAGE_CHARS {
            return vec![p.to_string()];
        }
        let mut out = Vec::new();
        let mut cur = String::new();
        for s in sentences(p) {
            // Dialogue and imported prose can contain a whole page without a full stop.
            let mut s = s;
            while s.len() > PASSAGE_CHARS {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                let prefix = clip(s, PASSAGE_CHARS);
                let end = prefix.rfind(char::is_whitespace).filter(|&i| i > 0).unwrap_or(prefix.len());
                out.push(s[..end].to_owned());
                s = s[end..].trim_start();
            }
            if !cur.is_empty() && cur.len() + 1 + s.len() > PASSAGE_CHARS {
                out.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(s);
        }
        if !cur.is_empty() {
            out.push(cur);
        }
        out
    }

    /// Sentences: each ends after . ! or ? (and any closing quotes or brackets) followed by a space.
    fn sentences(p: &str) -> Vec<&str> {
        let chars: Vec<(usize, char)> = p.char_indices().collect();
        let mut out = Vec::new();
        let mut start = 0;
        let mut i = 0;
        while i < chars.len() {
            if matches!(chars[i].1, '.' | '!' | '?') {
                let mut j = i + 1;
                while j < chars.len() && matches!(chars[j].1, '"' | '\'' | '\u{201D}' | '\u{2019}' | ')' | '.' | '!' | '?' | '*') {
                    j += 1;
                }
                if j < chars.len() && chars[j].1.is_whitespace() {
                    let end = chars[j].0;
                    let s = p[start..end].trim();
                    if !s.is_empty() {
                        out.push(s);
                    }
                    start = end;
                }
                i = j;
            } else {
                i += 1;
            }
        }
        let s = p[start..].trim();
        if !s.is_empty() {
            out.push(s);
        }
        out
    }

    /* Memory */

    #[derive(Clone, Debug, Serialize)]
    pub struct Hit {
        pub id: i64,
        pub turn: String,
        pub kind: String,
        pub text: String,
        /// The fused rank score, for ordering.
        pub score: f64,
        /// Cosine similarity to the query vector, when there was one.
        pub sim: Option<f32>,
        /// Matched words of the query.
        pub keyword: bool,
        /// World time it happened, in minutes.
        pub at: i64,
        /// Where it happened, when known.
        pub place: Option<String>,
    }

    impl Hit {
        pub fn when(&self) -> String {
            if self.at < 0 { "earlier, time unknown".into() } else { crate::world::clock::describe(self.at) }
        }
    }

    impl World {
        /// Runs a keyword search on `fts` and a meaning search on `vec` (two indexes sharing rowids)
        /// and fuses them. Keyword only candidates get their similarity measured too, so the caller
        /// can judge every candidate the same way. Best first.
        fn hybrid(&self, fts: &str, vec: &str, query: &str, embedding: Option<&[f32]>, excluded: &HashSet<i64>) -> Result<Vec<Found>> {
            // Overfetch by the exact number of ineligible passages, then rank eligible rows only.
            let pool = POOL + excluded.len();
            let mut found: HashMap<i64, Found> = HashMap::new();
            if let Some(q) = fts_query(query) {
                let mut stmt = self.db.prepare(&format!("SELECT rowid FROM {fts} WHERE {fts} MATCH ?1 ORDER BY rank LIMIT ?2")).map_err(err)?;
                let ids: Vec<i64> =
                    stmt.query_map(params![q, pool as i64], |r| r.get(0)).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
                for (rank, id) in ids.into_iter().filter(|id| !excluded.contains(id)).take(POOL).enumerate() {
                    let f = found.entry(id).or_insert(Found { id, rrf: 0.0, sim: None, keyword: false });
                    f.rrf += 1.0 / (RRF_K + rank as f64 + 1.0);
                    f.keyword = true;
                }
            }
            if let Some(v) = embedding {
                check_dims(v)?;
                // vec0 limits k to 4096. Large explicit skip lists use exact cosine instead.
                let sql = if pool > 4096 {
                    format!("SELECT rowid, vec_distance_cosine(embedding,?1) AS distance FROM {vec} ORDER BY distance LIMIT ?2")
                } else {
                    format!("SELECT rowid, distance FROM {vec} WHERE embedding MATCH ?1 AND k = ?2 ORDER BY distance")
                };
                let mut stmt = self.db.prepare(&sql).map_err(err)?;
                let rows: Vec<(i64, f64)> = stmt
                    .query_map(params![blob(v), pool as i64], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(err)?
                    .collect::<std::result::Result<_, _>>()
                    .map_err(err)?;
                for (rank, (id, distance)) in rows.into_iter().filter(|(id, _)| !excluded.contains(id)).take(POOL).enumerate() {
                    let f = found.entry(id).or_insert(Found { id, rrf: 0.0, sim: None, keyword: false });
                    f.rrf += 1.0 / (RRF_K + rank as f64 + 1.0);
                    f.sim = Some(1.0 - distance as f32);
                }
                let mut stmt = self.db.prepare(&format!("SELECT embedding FROM {vec} WHERE rowid = ?1")).map_err(err)?;
                for f in found.values_mut().filter(|f| f.sim.is_none()) {
                    if let Some(b) = stmt.query_row(params![f.id], |r| r.get::<_, Vec<u8>>(0)).optional().map_err(err)? {
                        f.sim = Some(cosine(v, &unblob(&b)));
                    }
                }
            }
            let mut out: Vec<Found> = found.into_values().collect();
            out.sort_by(|a, b| b.rrf.partial_cmp(&a.rrf).unwrap_or(Ordering::Equal).then(a.id.cmp(&b.id)));
            Ok(out)
        }

        /// Stores a memory. One per turn and kind: storing again replaces it.
        pub fn remember(&self, turn: &str, kind: &str, text: &str, importance: i32, location: Option<i64>, embedding: Option<&[f32]>) -> Result<i64> {
            if let Some(v) = embedding {
                check_dims(v)?;
            }
            let tx = self.tx()?;
            self.forget(turn, kind)?;
            let id = self.insert_memory(turn, kind, text, importance, location, embedding)?;
            tx.commit().map_err(err)?;
            Ok(id)
        }

        fn insert_memory(
            &self,
            turn: &str,
            kind: &str,
            text: &str,
            importance: i32,
            location: Option<i64>,
            embedding: Option<&[f32]>,
        ) -> Result<i64> {
            let id: i64 = self.db.query_row("UPDATE memory_sequence SET last_id=last_id+1 RETURNING last_id", [], |r| r.get(0)).map_err(err)?;
            self.db
                .execute(
                    "INSERT INTO memories (id, at, turn, kind, text, importance, location_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![id, self.now()?, turn, kind, text, importance, location],
                )
                .map_err(err)?;
            self.db.execute("INSERT INTO memories_fts (rowid, text) VALUES (?1, ?2)", params![id, text]).map_err(err)?;
            if let Some(v) = embedding {
                self.db.execute("INSERT INTO memories_vec (rowid, embedding) VALUES (?1, ?2)", params![id, blob(v)]).map_err(err)?;
            } else {
                self.db.execute("INSERT INTO memory_pending(id) VALUES (?1)", [id]).map_err(err)?;
            }
            Ok(id)
        }

        fn forget(&self, turn: &str, kind: &str) -> Result<()> {
            let old: Option<(i64, String)> = self
                .db
                .query_row("SELECT id, text FROM memories WHERE turn = ?1 AND kind = ?2", params![turn, kind], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(err)?;
            if let Some((id, text)) = old {
                self.db.execute("INSERT INTO memories_fts (memories_fts, rowid, text) VALUES ('delete', ?1, ?2)", params![id, text]).map_err(err)?;
                self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
                self.db.execute("DELETE FROM memories WHERE id = ?1", params![id]).map_err(err)?;
            }
            Ok(())
        }

        fn turn_kinds(&self, turn: &str) -> Result<Vec<String>> {
            let mut stmt = self.db.prepare("SELECT kind FROM memories WHERE turn = ?1").map_err(err)?;
            let rows = stmt.query_map(params![turn], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// The story's time when this reply was told, if it's known.
        pub fn told_at(&self, turn: &str) -> Result<Option<i64>> {
            self.db.query_row("SELECT at FROM memory_sources WHERE turn = ?1 AND at >= 0", [turn], |r| r.get(0)).optional().map_err(err)
        }

        /// Drops every memory of a turn (the message was deleted).
        pub fn forget_turn(&self, turn: &str) -> Result<()> {
            for k in self.turn_kinds(turn)? {
                self.forget(turn, &k)?;
            }
            Ok(())
        }

        /// Settings > Storage > Reset Memory: drops every passage kept from the story's turns (the
        /// next sync stores them again from the messages, Ai::sync_memory) and every Codex vector
        /// (made again from the card's entries), so all of it comes back made by the memory model
        /// there is now. Facts added through WUPI can't be rebuilt from anything: they stay, without
        /// their vectors, and are handed back to be given new ones (`set_memory_vector`).
        pub fn reset_memory(&self) -> Result<Vec<(i64, String)>> {
            let tx = self.tx()?;
            self.db.execute("DELETE FROM personal_vectors", []).map_err(err)?;
            self.db.execute("UPDATE memory_sources SET ready=0", []).map_err(err)?;
            let turns: Vec<(i64, String)> = {
                let mut stmt = self.db.prepare("SELECT id, text FROM memories WHERE kind = 'turn' OR kind LIKE 'turn.%'").map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (id, text) in &turns {
                self.db.execute("INSERT INTO memories_fts (memories_fts, rowid, text) VALUES ('delete', ?1, ?2)", params![id, text]).map_err(err)?;
                self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
                self.db.execute("DELETE FROM memories WHERE id = ?1", params![id]).map_err(err)?;
            }
            let facts: Vec<(i64, String)> = {
                let mut stmt = self.db.prepare("SELECT id, text FROM memories ORDER BY id").map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (id, _) in &facts {
                self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
            }
            self.db.execute("INSERT OR IGNORE INTO memory_pending SELECT id FROM memories", []).map_err(err)?;
            self.db.execute("DELETE FROM codex_vec", []).map_err(err)?;
            self.db.execute("UPDATE codex SET embedded = 0", []).map_err(err)?;
            tx.commit().map_err(err)?;
            Ok(facts)
        }

        /// A memory's new vector, after Reset Memory.
        pub fn set_memory_vector(&self, id: i64, text: &str, v: &[f32]) -> Result<()> {
            check_dims(v)?;
            let tx = self.tx()?;
            // The embedder can finish after an edit, a branch change, a reset or a deletion.
            if self
                .db
                .execute("DELETE FROM memory_pending WHERE id=?1 AND EXISTS (SELECT 1 FROM memories WHERE id=?1 AND text=?2)", params![id, text])
                .map_err(err)?
                == 0
            {
                return Ok(());
            }
            self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
            self.db.execute("INSERT INTO memories_vec (rowid, embedding) VALUES (?1, ?2)", params![id, blob(v)]).map_err(err)?;
            tx.commit().map_err(err)?;
            Ok(())
        }

        /// Turn ids that have memories of a kind, for cleaning up after deleted messages. A kind like
        /// "turn" also covers its passages ("turn.0", "turn.1"...).
        pub fn memory_turns(&self, kind: &str) -> Result<Vec<String>> {
            let mut stmt = self.db.prepare("SELECT DISTINCT turn FROM memories WHERE kind = ?1 OR kind LIKE ?1 || '.%'").map_err(err)?;
            let rows = stmt.query_map(params![kind], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// Hybrid search over memory. `skip` holds turns already in front of the narrator, so recall
        /// only brings back what has scrolled out of view. Ranked, not judged: every hit carries its
        /// similarity and whether it matched a keyword, and the caller decides what's relevant.
        pub fn recall(&self, query: &str, embedding: Option<&[f32]>, k: usize, skip: &HashSet<String>) -> Result<Vec<Hit>> {
            self.recall_unseen(query, embedding, k, skip, &HashSet::new())
        }

        pub(crate) fn recall_unseen(
            &self,
            query: &str,
            embedding: Option<&[f32]>,
            k: usize,
            skip: &HashSet<String>,
            seen: &HashSet<String>,
        ) -> Result<Vec<Hit>> {
            let mut excluded = HashSet::new();
            if !skip.is_empty() {
                let mut stmt = self.db.prepare_cached("SELECT id FROM memories WHERE turn IN (SELECT value FROM json_each(?1))").map_err(err)?;
                let rows = stmt.query_map([serde_json::to_string(skip).map_err(err)?], |r| r.get::<_, i64>(0)).map_err(err)?;
                for id in rows {
                    excluded.insert(id.map_err(err)?);
                }
            }
            if !seen.is_empty() {
                let mut stmt = self.db.prepare_cached("SELECT id FROM memories WHERE turn=?1 AND kind=?2").map_err(err)?;
                for key in seen {
                    if let Some((turn, kind)) = key.rsplit_once('/')
                        && let Some(id) = stmt.query_row(params![turn, kind], |r| r.get::<_, i64>(0)).optional().map_err(err)?
                    {
                        excluded.insert(id);
                    }
                }
            }
            let mut hits = Vec::new();
            for f in self.hybrid("memories_fts", "memories_vec", query, embedding, &excluded)? {
                let row: Option<(String, String, String, i32, i64, Option<String>)> = self
                    .db
                    .query_row(
                        "SELECT m.turn, m.kind, m.text, m.importance, m.at, COALESCE(s.place,l.name)
                     FROM memories m LEFT JOIN locations l ON l.id=m.location_id
                     LEFT JOIN memory_sources s ON s.turn=m.turn WHERE m.id=?1",
                        params![f.id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                    )
                    .optional()
                    .map_err(err)?;
                let Some((turn, kind, text, importance, at, place)) = row else { continue };
                if skip.contains(&turn) {
                    continue;
                }
                // Important memories (the archivist's facts, later) get a small nudge.
                hits.push(Hit { id: f.id, turn, kind, text, score: f.rrf + importance as f64 * 0.002, sim: f.sim, keyword: f.keyword, at, place });
            }
            hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal).then_with(|| a.id.cmp(&b.id)));
            hits.truncate(k);
            Ok(hits)
        }
    }

    /* Codex */

    #[derive(Clone, Debug)]
    pub struct CodexHit {
        /// The entry's id on the card.
        pub entry: String,
        pub sim: Option<f32>,
        pub keyword: bool,
    }

    /// A Codex entry waiting for its vector.
    #[derive(Clone, Debug)]
    pub struct CodexPending {
        pub row: i64,
        pub keywords: String,
        pub description: String,
    }

    impl World {
        /// Keeps the Codex index in step with the card's entries, given as (id, keywords joined,
        /// description): new and changed entries are (re)indexed, removed or emptied ones dropped.
        /// Cheap when nothing changed. Returns up to `limit` entries still waiting for a vector.
        pub fn sync_codex(&self, entries: &[(String, String, String)], limit: usize) -> Result<Vec<CodexPending>> {
            let tx = self.tx()?;
            let mut have: HashMap<String, (i64, String, String)> = {
                let mut stmt = self.db.prepare("SELECT entry, id, keywords, description FROM codex").map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let mut seen = HashSet::new();
            for (entry, keywords, description) in entries {
                let description = description.trim();
                if description.is_empty() || !seen.insert(entry.as_str()) {
                    continue;
                }
                match have.remove(entry) {
                    Some((_, k, d)) if k == *keywords && d == description => {}
                    Some((id, k, d)) => {
                        self.codex_unindex(id, &k, &d)?;
                        self.db
                            .execute(
                                "UPDATE codex SET keywords = ?2, description = ?3, embedded = 0 WHERE id = ?1",
                                params![id, keywords, description],
                            )
                            .map_err(err)?;
                        self.db
                            .execute("INSERT INTO codex_fts (rowid, keywords, description) VALUES (?1, ?2, ?3)", params![id, keywords, description])
                            .map_err(err)?;
                    }
                    None => {
                        self.db
                            .execute("INSERT INTO codex (entry, keywords, description) VALUES (?1, ?2, ?3)", params![entry, keywords, description])
                            .map_err(err)?;
                        let id = self.db.last_insert_rowid();
                        self.db
                            .execute("INSERT INTO codex_fts (rowid, keywords, description) VALUES (?1, ?2, ?3)", params![id, keywords, description])
                            .map_err(err)?;
                    }
                }
            }
            for (_, (id, k, d)) in have {
                self.codex_unindex(id, &k, &d)?;
                self.db.execute("DELETE FROM codex WHERE id = ?1", params![id]).map_err(err)?;
            }
            tx.commit().map_err(err)?;
            let mut stmt = self.db.prepare("SELECT id, keywords, description FROM codex WHERE embedded = 0 ORDER BY id LIMIT ?1").map_err(err)?;
            let rows = stmt
                .query_map(params![limit as i64], |r| Ok(CodexPending { row: r.get(0)?, keywords: r.get(1)?, description: r.get(2)? }))
                .map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        fn codex_unindex(&self, id: i64, keywords: &str, description: &str) -> Result<()> {
            self.db
                .execute(
                    "INSERT INTO codex_fts (codex_fts, rowid, keywords, description) VALUES ('delete', ?1, ?2, ?3)",
                    params![id, keywords, description],
                )
                .map_err(err)?;
            self.db.execute("DELETE FROM codex_vec WHERE rowid = ?1", params![id]).map_err(err)?;
            Ok(())
        }

        /// Stores an entry's vector, but only if the entry still reads the way it did when the vector
        /// was made (it may have been edited meanwhile). Returns whether it was stored.
        pub fn set_codex_vector(&self, p: &CodexPending, v: &[f32]) -> Result<bool> {
            check_dims(v)?;
            let tx = self.tx()?;
            let n = self
                .db
                .execute(
                    "UPDATE codex SET embedded = 1 WHERE id = ?1 AND keywords = ?2 AND description = ?3",
                    params![p.row, p.keywords, p.description],
                )
                .map_err(err)?;
            if n == 1 {
                self.db.execute("DELETE FROM codex_vec WHERE rowid = ?1", params![p.row]).map_err(err)?;
                self.db.execute("INSERT INTO codex_vec (rowid, embedding) VALUES (?1, ?2)", params![p.row, blob(v)]).map_err(err)?;
            }
            tx.commit().map_err(err)?;
            Ok(n == 1)
        }

        /// Hybrid search over the Codex. Ranked, not judged, like `recall`.
        pub fn search_codex(&self, query: &str, embedding: Option<&[f32]>, k: usize) -> Result<Vec<CodexHit>> {
            let mut out = Vec::new();
            for f in self.hybrid("codex_fts", "codex_vec", query, embedding, &HashSet::new())? {
                let entry: Option<String> =
                    self.db.query_row("SELECT entry FROM codex WHERE id = ?1", params![f.id], |r| r.get(0)).optional().map_err(err)?;
                if let Some(entry) = entry {
                    out.push(CodexHit { entry, sim: f.sim, keyword: f.keyword });
                }
                if out.len() >= k {
                    break;
                }
            }
            Ok(out)
        }
    }

    pub(crate) mod index {
        //! Synchronous text reconciliation, followed by interruptible embedding of missing rows.
        //! No asynchronous task is allowed to recreate a deleted turn.

        use super::{HashMap, HashSet, Result, World, err, params};

        pub(crate) struct Source<'a> {
            pub turn: &'a str,
            pub revision: String,
            pub latest: bool,
        }

        impl World {
            /// Retain text, corrections and passage identities when switching embedding spaces.
            pub(crate) fn use_encoder(&self, model: &str) -> Result<()> {
                let tx = self.tx()?;
                let changed: bool =
                    self.db.query_row("SELECT EXISTS(SELECT 1 FROM memory_encoder WHERE model<>?1)", [model], |r| r.get(0)).map_err(err)?;
                if changed {
                    self.db
                        .execute_batch(
                            "DELETE FROM personal_vectors; DELETE FROM memories_vec;
                INSERT OR IGNORE INTO memory_pending SELECT id FROM memories;
                DELETE FROM codex_vec; UPDATE codex SET embedded=0;",
                        )
                        .map_err(err)?;
                }
                self.db.execute("INSERT OR REPLACE INTO memory_encoder VALUES (1,?1)", [model]).map_err(err)?;
                tx.commit().map_err(err)
            }

            /// Compare only compact revisions on the common path. Split and write changed exchanges
            /// together so readers never see a mix of passages from different versions.
            pub(crate) fn sync_passages(&self, sources: &[Source<'_>], mut render: impl FnMut(usize) -> Vec<String>) -> Result<HashSet<String>> {
                let tx = self.tx()?;
                let mut held = {
                    let mut stmt = self.db.prepare("SELECT turn,revision,at,place,ready FROM memory_sources").map_err(err)?;
                    let rows = stmt
                        .query_map([], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                (r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, bool>(4)?),
                            ))
                        })
                        .map_err(err)?;
                    rows.collect::<rusqlite::Result<HashMap<_, _>>>().map_err(err)?
                };
                let mut obsolete = HashSet::new();
                for (index, source) in sources.iter().enumerate() {
                    let Source { turn, revision, latest } = source;
                    let old = held.remove(*turn);
                    if old.as_ref().is_some_and(|(v, _, _, ready)| *ready && v == revision) {
                        continue;
                    }
                    let parts = render(index);
                    let (at, place, location) = match &old {
                        // A different active narrator variant may restore a different world.
                        // Rebuilds and player-only edits retain the original scene.
                        Some((v, at, place, _)) if !latest || v.is_empty() || v.rsplit(':').next() == revision.rsplit(':').next() => {
                            (*at, place.clone(), None)
                        }
                        _ if *latest => {
                            let loc = self.player()?.map(|p| self.entity_location(p)).transpose()?.flatten();
                            let name = loc.map(|id| self.location_name(id)).transpose()?;
                            (self.now()?, name, loc)
                        }
                        _ => (-1, None, None),
                    };
                    // Pre-v16 rows have no source hash. Adopt matching passages and their vectors
                    // without re-embedding an entire existing campaign.
                    if old.as_ref().is_some_and(|(v, _, _, _)| v.is_empty()) {
                        self.db.execute("UPDATE memory_edits SET revision=?2 WHERE turn=?1 AND revision=''", params![turn, revision]).map_err(err)?;
                    }
                    if old.as_ref().is_some_and(|(v, _, _, ready)| v.is_empty() && *ready) {
                        let mut stmt = self
                    .db
                    .prepare("SELECT kind,text FROM memories WHERE turn=?1 AND (kind='turn' OR kind LIKE 'turn.%') ORDER BY CAST(substr(kind,6) AS INTEGER)")
                    .map_err(err)?;
                        let rows = stmt.query_map([turn], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
                        let existing = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
                        if existing.len() == parts.len() && existing.iter().enumerate().all(|(i, (k, t))| *k == format!("turn.{i}") && t == &parts[i])
                        {
                            self.db.execute("UPDATE memory_sources SET revision=?2 WHERE turn=?1", params![turn, revision]).map_err(err)?;
                            continue;
                        }
                    }
                    if old.is_some() {
                        self.drop_passages(turn)?;
                        obsolete.insert(turn.to_string());
                    }
                    self.db
                        .execute(
                            "INSERT INTO memory_sources(turn,revision,at,place) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(turn) DO UPDATE SET revision=excluded.revision,at=excluded.at,place=excluded.place,ready=1",
                            params![turn, revision, at, place],
                        )
                        .map_err(err)?;
                    let mut stmt = self.db.prepare_cached("SELECT kind,replacement FROM memory_edits WHERE turn=?1 AND revision=?2").map_err(err)?;
                    let edits = stmt
                        .query_map(params![turn, revision], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))
                        .map_err(err)?
                        .collect::<rusqlite::Result<HashMap<_, _>>>()
                        .map_err(err)?;
                    for (i, original) in parts.iter().enumerate() {
                        let kind = format!("turn.{i}");
                        let text = match edits.get(&kind) {
                            Some(None) => continue,
                            Some(Some(t)) => t,
                            None => original,
                        };
                        self.insert_memory(turn, &kind, text, 1, location, None)?;
                    }
                    self.db.execute("UPDATE memories SET at=?2 WHERE turn=?1 AND kind LIKE 'turn.%'", params![turn, at]).map_err(err)?;
                }
                for turn in held.into_keys() {
                    self.drop_passages(&turn)?;
                    self.db.execute("DELETE FROM memory_sources WHERE turn=?1", [&turn]).map_err(err)?;
                    obsolete.insert(turn);
                }
                tx.commit().map_err(err)?;
                Ok(obsolete)
            }

            fn drop_passages(&self, turn: &str) -> Result<()> {
                for k in self.turn_kinds(turn)? {
                    if k == "turn" || k.starts_with("turn.") {
                        self.forget(turn, &k)?;
                    }
                }
                Ok(())
            }

            /// An edit applies only to this version of the exchange, even if two variants
            /// have the same ordinal passage. Manual facts already live outside this index.
            pub(crate) fn override_passage(&self, id: i64, replacement: Option<&str>) -> Result<()> {
                self.db
                    .execute(
                        "INSERT OR REPLACE INTO memory_edits(turn,revision,kind,replacement)
             SELECT m.turn,s.revision,m.kind,?2 FROM memories m JOIN memory_sources s ON m.turn=s.turn
             WHERE m.id=?1 AND (m.kind='turn' OR m.kind LIKE 'turn.%')",
                        params![id, replacement],
                    )
                    .map_err(err)?;
                Ok(())
            }

            pub(crate) fn pending_passages(&self, limit: usize) -> Result<Vec<(i64, String)>> {
                let mut stmt = self
                    .db
                    .prepare("SELECT m.id,m.text FROM memory_pending p JOIN memories m ON m.id=p.id ORDER BY p.id DESC LIMIT ?1")
                    .map_err(err)?;
                let rows = stmt.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                rows.collect::<rusqlite::Result<_>>().map_err(err)
            }
        }
    }
}

pub(crate) mod threads {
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

    use rusqlite::{OptionalExtension, params};
    use serde::Deserialize;
    use serde_json::{Value, json};

    use crate::world::clock::{self, DAY};
    use crate::world::{Result, World, err};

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
        if t.chars().count() > max { t.chars().take(max).collect::<String>().trim_end().to_string() } else { t }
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
        if !kind.trim().eq_ignore_ascii_case("objective") {
            return false;
        }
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
            crate::npc::words::any(&text, &["feel", "fear", "secretly", "emotion"])) ||
        (["respond to ", "reply to ", "answer "].iter().any(|p| text.starts_with(p)) && crate::npc::words::any(&text, &["utterance", "trailing words", "text message", "texts"])) ||
        // What someone makes of their dinner is small talk. Poison in it isn't.
        (["determine ", "confirm ", "figure out ", "decide "].iter().any(|p| text.starts_with(p)) &&
            crate::npc::words::any(&text, &["drink", "drinks", "meal", "flavor", "flavour", "taste", "dish", "dessert", "snack"]) &&
            !crate::npc::words::any(&text, &["poison", "poisoned", "drugged", "spiked", "who", "whose", "cure", "antidote", "stolen", "missing", "source", "recipe", "cursed"]))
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
    pub(in crate::narration) fn shown(t: &Thread) -> bool {
        !invented_objective(&t.kind, &t.text)
    }

    /// "in about 5 hours", "in 2 days", "within the hour".
    pub(in crate::narration) fn due_words(due: i64, now: i64) -> String {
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
                            let penalized: i32 =
                                self.db.query_row("SELECT penalized FROM threads WHERE id = ?1", params![u.id], |r| r.get(0)).map_err(err)?;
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
                if invented_objective(&t.kind, &t.text) {
                    continue;
                }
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
            for t in self
                .open_threads()?
                .iter()
                .filter(|t| t.due_at.is_some_and(|d| d <= now) && !matches!(t.kind.as_str(), "mystery" | "threat" | "grudge"))
            {
                let (on_player, penalized): (bool, i32) = self
                    .db
                    .query_row("SELECT on_player, penalized FROM threads WHERE id = ?1", params![t.id], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(err)?;
                if !on_player {
                    continue;
                }
                let Some(owed) = self.person_named_in(&t.who, &[])? else { continue };
                let late_days = (now - t.due_at.unwrap_or(now)) / DAY;
                let trust: i32 = self
                    .db
                    .query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![owed], |r| r.get(0))
                    .optional()
                    .map_err(err)?
                    .unwrap_or(0);
                let patience = if trust >= 5 {
                    3
                } else if trust <= -3 {
                    1
                } else {
                    2
                };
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
            let moved = if shift > 0 { crate::npc::minds::allowed_shift(trust, shift) } else { shift };
            self.db.execute("UPDATE npc_minds SET trust = MAX(-10, MIN(10, trust + ?2)) WHERE entity_id = ?1", params![owed, moved]).map_err(err)?;
            let memory = if shift > 0 { format!("{player} kept their word: {what}") } else { format!("{player} didn't keep their word: {what}") };
            let already: bool = self
                .db
                .query_row("SELECT COUNT(*) > 0 FROM npc_memories WHERE entity_id = ?1 AND text = ?2", params![owed, memory], |r| r.get(0))
                .map_err(err)?;
            if !already {
                self.db
                    .execute("INSERT INTO npc_memories (entity_id, at, text) VALUES (?1, ?2, ?3)", params![owed, self.now()?, memory])
                    .map_err(err)?;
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
        pub(in crate::narration) fn threads_shown(&self) -> Result<(Vec<Value>, Vec<Value>)> {
            let now = self.now()?;
            let (open, mut settled): (Vec<Thread>, Vec<Thread>) = self.all_threads()?.into_iter().filter(shown).partition(|t| t.status == "open");
            settled.sort_by_key(|t| std::cmp::Reverse((t.closed_at, t.rev)));
            Ok((
                open.into_iter().map(|t| json!({ "text": t.text, "due": t.due_at.map(|d| due_words(d, now)), "note": t.note })).collect(),
                settled
                    .into_iter()
                    .take(SETTLED_SHOWN)
                    .map(|t| json!({ "text": t.text, "status": t.status, "at": t.closed_at.map(clock::describe), "note": t.note }))
                    .collect(),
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
}

pub(crate) mod continuity {
    //! Turn-local observations and small, reversible changes to the scene.
    use crate::npc::{speech, words};
    use crate::world::{Result, World, clock, err};
    use regex::Regex;
    use rusqlite::{OptionalExtension, params};
    use std::sync::LazyLock;

    /// Where in the player's own words they set off, as a byte offset: what they said before it was
    /// heard in the place they left, what came after it wasn't. Ask only about a turn the engine moved
    /// them in. Going up to the bar, leaving a coin and thinking about going aren't setting off, and
    /// neither is anything in quotation marks. None when the words don't show where it happens.
    pub(crate) fn crossing(text: &str, player: &str) -> Option<usize> {
        const ADVERBS: &str = r"(?:(?:both|finally|eventually|now|then|just|quickly|quietly|slowly|silently)\s+)*";
        static MOVE: LazyLock<Regex> = LazyLock::new(|| {
            let set_off = concat!(
                r"walk(?:s|ed|ing)?|go(?:es)?|went|leav(?:e|es|ing)|left|enter(?:s|ed|ing)?|arriv(?:e|es|ed|ing)|hurr(?:y|ies|ied|ying)|jump(?:s|ed|ing)?",
                r"|climb(?:s|ed|ing)?|head(?:s|ed|ing)?|driv(?:e|es|ing)|drove|rid(?:e|es|ing)|rode|step(?:s|ped|ping)?|cross(?:es|ed|ing)?|travel(?:s|l?ed|l?ing)?",
                r"|return(?:s|ed|ing)?|run(?:s|ning)?|ran|slip(?:s|ped|ping)?|sneak(?:s|ed|ing)?|stroll(?:s|ed|ing)?|wander(?:s|ed|ing)?|rush(?:es|ed|ing)?",
                r"|march(?:es|ed|ing)?|storm(?:s|ed|ing)?|exit(?:s|ed|ing)?|depart(?:s|ed|ing)?|follow(?:s|ed|ing)?|set(?:s|ting)? (?:off|out (?:for|to|toward|into|on))",
                r"|mak(?:e|es|ing) (?:my|our|his|her|their) way|made (?:(?:my|our|his|her|their) way|it (?:to|out|back|home|inside|into))|(?:get|gets|got|hop|hops|hopped) in(?:to)?"
            );
            Regex::new(&format!(
            r"(?i)(?:\b(?P<who>i|we|you|i['’]m|we['’]re|then|and)\s+{ADVERBS}|(?P<open>^|[.!?;:,\n*_(—–])\s*{ADVERBS}(?:(?P<name>(?-i:\p{{Lu}})[\p{{L}}'’-]*)\s+{ADVERBS})?)(?P<verb>{set_off})\b|\bthe (?:drive ends|door (?:shuts|closes|shut) behind us)\b"
        ))
        .unwrap()
        });
        // Moving about the room, or not going anywhere at all.
        static STAYS: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
            r"(?i)^\s*(?:(?:over|up|across|back)\s+)*(?:",
            r"(?:to|toward|towards|at|for|behind|around|by|beside|past) (?:the |a |an |my |our |his |her |their )?(?:\p{L}+ )?(?:doors?|doorway|exit|bar|counter|tables?|window|hearth|fire|fireplace|bed|desk|chair|stove|sink|shelf|shelves|him|her|them|you|sleep)\b",
            r"|(?:over|up) to\b|across the (?:room|floor)\b|closer\b|nearer\b|aside\b|forward\b|ahead and\b|quiet\b|silent\b|still\b|pale\b|red\b|cold\b|first\b|on (?:with|about|and)\b|between\b|in front\b",
            r"|(?:my|his|her|their|the) (?:way|arms|legs|fingers|gaze|eyes|advice|lead|instructions|smile|favou?r|nod|look|embrace|kiss|hug|greeting)\b|the (?:\p{L}+ )?\p{L}+ (?:on|behind)\b)"
        ))
        .unwrap()
        });
        // "I leave a coin", "I run my hand along it".
        static OBJECT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^\s*(?:a|an|some|my|his|her|their|your|it|him|them|you|enough|two|three|\d+)\b").unwrap());
        let ours = |word: &str| {
            ["i", "we", "you", "i'm", "i’m", "we're", "we’re"].contains(&word.to_lowercase().as_str())
                || player.split_whitespace().next().is_some_and(|first| word.eq_ignore_ascii_case(first))
        };
        let mut start = 0;
        for (spoken, part) in speech::pieces(text) {
            for m in MOVE.captures_iter(part).filter(|_| !spoken) {
                let at = m.name("who").or(m.name("name")).or(m.name("verb")).or(m.get(0)).map_or(0, |x| x.start());
                let lead = part[..at].rsplit(['.', '?', '!', ';', '\n']).next().unwrap_or("");
                if let Some(verb) = m.name("verb") {
                    let (word, rest) = (verb.as_str().to_lowercase(), &part[verb.end()..]);
                    let throws = ["leav", "left", "run", "ran", "go", "slip", "return", "driv", "head"].iter().any(|v| word.starts_with(v));
                    // "Oda heads out" and "Oda nods and heads out" are Oda leaving. A verb with nobody
                    // in front of it ("*heads out*") is the player's.
                    let someone_else = m
                        .name("name")
                        .is_some_and(|n| !ours(n.as_str()) && !["then", "and"].contains(&n.as_str().to_lowercase().as_str()))
                        || m.name("who").is_some_and(|w| ["then", "and"].contains(&w.as_str().to_lowercase().as_str()))
                            && word.ends_with('s')
                            && lead.trim_start_matches([' ', '*', '_', ',']).split_whitespace().next().is_some_and(|w| !w.ends_with('s') && !ours(w));
                    let clause = m.name("open").is_some_and(|o| o.as_str() == ",")
                        && m.name("name").is_none()
                        && !word.ends_with("ing")
                        && !part[at.saturating_sub(5)..at].ends_with("then ");
                    if someone_else || clause || STAYS.is_match(rest) || (throws && OBJECT.is_match(rest)) {
                        continue;
                    }
                }
                if !words::any(
                    lead,
                    &[
                        "if", "unless", "wish", "wonder", "imagine", "pretend", "suppose", "hope", "would", "could", "might", "before", "plan",
                        "remember",
                    ],
                ) {
                    return Some(start + at);
                }
            }
            start += part.len();
        }
        None
    }

    impl World {
        /// Whether someone could have walked there within a day.
        pub(crate) fn can_cross(&self, from: i64, to: i64) -> Result<bool> {
            self.can_reach(from, to, clock::DAY)
        }

        pub(in crate::narration) fn can_reach(&self, from: i64, to: i64, minutes: i64) -> Result<bool> {
            Ok(self.way_in(from, to, minutes)?.is_some())
        }

        /// Where someone who lives in the world comes from as they reach `to`, having walked there from
        /// `from` in this many minutes. None when there's no way or it's too far. They use ordinary ways
        /// whether or not the player has found them, never a blocked, locked or hidden one. A town's
        /// streets join every place in it but a room with a way in of its own, or one that's shut in.
        pub(in crate::narration) fn way_in(&self, from: i64, to: i64, minutes: i64) -> Result<Option<i64>> {
            const STREETS: f64 = 0.3;
            let limit = minutes.max(0) as f64 / 12.0;
            let mut ways = self
            .db
            .prepare_cached(
                "SELECT CASE WHEN a=?1 THEN b ELSE a END, distance_km FROM routes
                 WHERE blocked=0 AND requires IS NULL AND concealment=0 AND (a=?1 OR (b=?1 AND one_way=0))
                 UNION ALL
                 SELECT CASE WHEN spot.id=?1 THEN town.id ELSE spot.id END, ?2
                 FROM locations spot JOIN locations town ON town.id=spot.parent_id AND town.kind='settlement' AND spot.kind<>'settlement'
                 WHERE (spot.id=?1 OR spot.parent_id=?1)
                 AND (NOT EXISTS(SELECT 1 FROM routes r WHERE r.a=spot.id OR r.b=spot.id)
                   OR (spot.kind<>'room' AND EXISTS(SELECT 1 FROM routes r WHERE r.blocked=0 AND r.requires IS NULL AND r.concealment=0 AND (r.a=spot.id OR r.b=spot.id))))",
            )
            .map_err(err)?;
            // Few places are ever in reach, so the nearest unvisited one is found by looking.
            let mut open: Vec<(f64, i64, i64)> = vec![(0.0, from, from)];
            let mut seen = std::collections::HashSet::new();
            while let Some(next) = (0..open.len()).min_by(|a, b| open[*a].0.total_cmp(&open[*b].0)) {
                let (km, at, came_from) = open.swap_remove(next);
                if at == to {
                    return Ok(Some(came_from));
                }
                if !seen.insert(at) {
                    continue;
                }
                for way in ways.query_map(params![at, STREETS], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))).map_err(err)? {
                    let (place, more) = way.map_err(err)?;
                    if km + more <= limit && !seen.contains(&place) {
                        open.push((km + more, place, at));
                    }
                }
            }
            Ok(None)
        }

        pub(crate) fn episode(&self, actor: i64, kind: &str, subject: &str, detail: &str, visible: bool, until: Option<i64>) -> Result<()> {
            if self.turn.is_empty() || detail.trim().is_empty() {
                return Ok(());
            }
            self.db
            .prepare_cached(
                "INSERT INTO episodes(turn,variant,at,place,actor,kind,subject,detail,visible,until_at)
        SELECT turn,variant,?1,(SELECT location_id FROM entities WHERE id=?2),?2,?3,?4,?5,?6,?7 FROM undo_state
        WHERE turn=?8 AND (?5,?7) IS NOT (SELECT detail,until_at FROM episodes WHERE turn=?8 AND actor=?2 AND kind=?3 AND subject=?4 ORDER BY id DESC LIMIT 1)",
            )
            .map_err(err)?
            .execute(params![self.now()?, actor, kind, subject, detail, visible, until, self.turn])
            .map_err(err)?;
            Ok(())
        }
        pub(crate) fn state_detail(&self, actor: i64, kind: &str, subject: &str) -> Result<Option<String>> {
            self.db.prepare_cached("SELECT CASE WHEN until_at IS NULL OR until_at>?4 THEN detail END FROM episodes WHERE actor=?1 AND kind=?2 AND subject=?3 ORDER BY id DESC LIMIT 1")
        .map_err(err)?.query_row(params![actor,kind,subject,self.now()?],|r|r.get(0)).optional().map(|v|v.flatten()).map_err(err)
        }
    }

    impl World {
        // One idle batch. Never embed public dialogue once per bystander.
        pub(crate) fn pending_personal(&self, n: usize) -> Result<Vec<(i64, String)>> {
            let mut q = self
                .db
                .prepare_cached(
                    "SELECT m.id,m.text FROM personal_pending v CROSS JOIN npc_memories m ON m.id=v.memory_id
          WHERE NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text)
          ORDER BY v.memory_id DESC LIMIT ?1",
                )
                .map_err(err)?;
            q.query_map([n as i64], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)
        }

        pub(crate) fn index_personal(&self, id: i64, text: &str, vec: &[f32]) -> Result<()> {
            if vec.len() != crate::world::memory::DIMS || !vec.iter().all(|x| x.is_finite()) {
                return Err("Invalid personal memory vector".into());
            }
            self.db
                .execute(
                    "INSERT OR IGNORE INTO personal_vectors SELECT id,?3 FROM npc_memories WHERE id=?1 AND text=?2",
                    params![id, text, crate::world::memory::blob(vec)],
                )
                .map_err(err)?;
            Ok(())
        }

        pub(crate) fn semantic_evidence(&self, id: i64, turn: &str, query: &[f32], threshold: f32) -> Result<Vec<String>> {
            if query.len() != crate::world::memory::DIMS {
                return Ok(vec![]);
            }
            // Join on the listener before ranking. Distances never recruit another witness.
            let mut stmt = self
                .db
                .prepare_cached(
                    "SELECT m.at,m.text,vec_distance_cosine(v.embedding,?3) AS d
          FROM npc_memories m JOIN personal_vectors v ON v.memory_id=m.id
          WHERE m.entity_id=?1 AND m.source_turn IS NOT ?2
          AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text)
          ORDER BY d,m.id DESC LIMIT 2",
                )
                .map_err(err)?;
            let rows = stmt
                .query_map(params![id, turn, crate::world::memory::blob(query)], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<f32>>(2)?))
                })
                .map_err(err)?;
            let mut out = Vec::new();
            for row in rows {
                let (at, text, d) = row.map_err(err)?;
                if d.is_some_and(|d| 1. - d >= threshold) {
                    out.push((at, format!("{} — {}", clock::describe(at), crate::npc::perceptions::excerpt(&text))));
                }
            }
            out.sort_by_key(|e| e.0);
            Ok(out.into_iter().map(|e| e.1).collect())
        }
    }

    use crate::world::journal::{Counter, Options, Routine};

    /// What the player says they spend or get back of something they keep count of: "I spend 2 mana to
    /// light the candle". Only a plain statement in the player's own voice counts. A condition, a
    /// question, a plan, or two statements about the same thing change nothing.
    fn resource_change(text: &str, c: &Counter) -> Option<i64> {
        static ACTION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"^(?:|.*(?:,| and| then) )(?:i )?(?:then |now |quickly |carefully )?(spend|use|burn|lose|gain|regain|recover) ",
                r"([1-9][0-9]{0,6}|one|two|three|four|five|six|seven|eight|nine|ten) (?:more )?(?:points? of |units? of |charges? of )?(.+)$"
            ))
            .unwrap()
        });
        const NUMBERS: [&str; 10] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];
        const UNSURE: [&str; 20] = [
            "if", "unless", "when", "until", "would", "could", "might", "maybe", "want", "plan", "hope", "wish", "imagine", "pretend", "remember",
            "not", "never", "tomorrow", "later", "almost",
        ];
        let label = c.label.to_lowercase();
        let mut amount = None;
        for statement in text.split(['.', '!', '\n', ';']) {
            // A name is kept with a plain apostrophe; what the player writes has a curly one.
            let line = statement.trim().trim_matches('*').trim().to_lowercase().replace('’', "'");
            if !words::any(&line, &[&c.label]) {
                continue;
            }
            let m = ACTION.captures(&line)?;
            let rest = m[3].strip_prefix(label.as_str())?;
            let ends = rest.is_empty()
                || [",", " to ", " on ", " for ", " from ", " as ", " and ", " in ", " into ", " with ", " by ", " points"]
                    .iter()
                    .any(|t| format!("{rest} ").starts_with(t));
            if !line.starts_with("i ")
                || !ends
                || line.contains('?')
                || words::any(&line, &UNSURE)
                || words::any(rest, &[&c.label])
                || amount.is_some()
            {
                return None;
            }
            let n = m[2].parse::<i64>().ok().or_else(|| NUMBERS.iter().position(|w| *w == &m[2]).map(|i| i as i64 + 1))?;
            amount = Some(if matches!(&m[1], "gain" | "regain" | "recover") { n } else { -n });
        }
        amount
    }

    impl World {
        pub(in crate::narration) fn adjust(&self, pid: i64, c: &Counter, delta: i64, cause: &str) -> Result<()> {
            let value = self.value_of(pid, c)?;
            let next = value.saturating_add(delta);
            if value != next && (c.min..=c.max).contains(&next) {
                self.episode(pid, "resource", &c.id, &next.to_string(), false, None)?;
                // A graded meter moved by the story or the clock is worth a line at a new level.
                if !c.graded() || cause == "action" {
                    self.episode(pid, "change", &c.id, &format!("{} {value} → {next} ({cause})", c.label), true, None)?;
                } else if c.level(value) != c.level(next) {
                    self.episode(pid, "change", &c.id, &format!("{}: {} → {}", c.label, c.level(value), c.level(next)), true, None)?;
                }
            }
            Ok(())
        }

        /// Each person's newest scheduled activity that they haven't started, as (when it was due, the
        /// activity, where they are). Someone with the player's party, at work or away on an errand has
        /// other things to do.
        fn routines_due<'a>(&self, opts: &'a Options, now: i64) -> Result<Vec<(i64, &'a Routine, i64)>> {
            let mut newest = std::collections::BTreeMap::new();
            for r in &opts.routines {
                // Half a day late is a day missed.
                let at = now - (now - r.hour * 60).rem_euclid(clock::DAY);
                if now - at <= clock::DAY / 2 && newest.get(&r.actor).is_none_or(|(old, _)| *old < at) {
                    newest.insert(r.actor, (at, r));
                }
            }
            let mut due = Vec::new();
            for (id, (at, r)) in newest {
                let origin = self
                .db
                .prepare_cached(
                    "SELECT location_id FROM entities WHERE id=?1 AND name=?2 AND kind='npc' AND alive=1 AND health>5 AND hostile=0 AND location_id IS NOT NULL
                     AND EXISTS(SELECT 1 FROM locations WHERE id=?3 AND name=?4)
                     AND NOT EXISTS(SELECT 1 FROM party WHERE entity_id=?1)
                     AND NOT EXISTS(SELECT 1 FROM jobs WHERE worker_id=?1 AND status='active')
                     AND NOT EXISTS(SELECT 1 FROM errands WHERE agent_id=?1 AND status IN('out','held'))
                     AND NOT EXISTS(SELECT 1 FROM episodes WHERE actor=?1 AND kind='routine' AND subject='activity' AND at>=?5)",
                )
                .map_err(err)?
                .query_row(params![id, r.name, r.place, r.destination, at], |row| row.get(0))
                .optional()
                .map_err(err)?;
                if let Some(origin) = origin {
                    due.push((at, r, origin));
                }
            }
            Ok(due)
        }

        /// Someone starts what they do at this hour, if they can get there. They set out in time.
        fn start_routine(&self, at: i64, r: &Routine, origin: i64, now: i64) -> Result<bool> {
            if self.danger_lock(origin)? || self.danger_lock(r.place)? || !self.can_reach(origin, r.place, (now - at).max(3 * clock::HOUR))? {
                return Ok(false);
            }
            if origin != r.place {
                self.move_entity(r.actor, r.place)?;
            }
            self.episode(r.actor, "routine", "activity", &r.task, false, Some(at + clock::HOUR))?;
            Ok(true)
        }

        /// The day's routines as the player sees them: who comes in, and who should be going. Nobody
        /// here vanishes from the scene; the story has them leave.
        pub(in crate::narration) fn routine_lines(&self, here: i64) -> Result<Vec<String>> {
            let opts = self.options()?.1;
            let now = self.now()?;
            let mut lines = Vec::new();
            if opts.routines.is_empty() {
                return Ok(lines);
            }
            for (at, r, origin) in self.routines_due(&opts, now)? {
                if r.place == here && now - at < clock::HOUR {
                    if self.start_routine(at, r, origin, now)? && origin != here {
                        lines.push(format!("{} comes in for the usual at this hour: {}.", r.name, r.task));
                    }
                } else if origin == here && r.place != here && self.state_detail(r.actor, "routine", "due")?.is_none() && !self.danger_lock(here)? {
                    self.episode(r.actor, "routine", "due", &r.task, false, Some(at + clock::DAY))?;
                    lines.push(format!("{} is due at {} now: {}.", r.name, r.destination, r.task));
                }
            }
            Ok(lines)
        }

        // Apply only the last scheduled obligation per person across a time jump.
        // A long skip cannot invent a chain of trips through unexplored rooms.
        pub(in crate::narration) fn advance_calendar(&self, from: i64, to: i64) -> Result<()> {
            if self.turn.is_empty() || from.div_euclid(60) >= to.div_euclid(60) {
                return Ok(());
            }
            let opts = self.options()?.1;
            if opts.routines.is_empty() && opts.counters.is_empty() {
                return Ok(());
            }
            let Some(pid) = self.player()? else { return Ok(()) };
            for c in &opts.counters {
                let drift = c.drift(from, to);
                if drift != 0 {
                    let v = self.value_of(pid, c)?;
                    self.adjust(pid, c, v.saturating_add(drift).clamp(c.min, c.max) - v, "daily")?;
                }
            }
            let here = self.entity_location(pid)?;
            for (at, r, origin) in self.routines_due(&opts, to)? {
                // Where the player is, it happens in front of them (routine_lines).
                if Some(origin) != here && Some(r.place) != here {
                    self.start_routine(at, r, origin, to)?;
                }
            }
            Ok(())
        }

        pub(crate) fn observe_turn(&self, text: &str, opts: &Options) -> Result<()> {
            let Some(pid) = self.player()? else { return Ok(()) };
            let tx = self.tx()?;
            self.physical(text, true)?;
            let plain = speech::without(text);
            for c in opts.counters.iter().filter(|c| c.enabled) {
                if !speech::written_exchange(text)
                    && let Some(delta) = resource_change(&plain, c)
                    && !self
                        .db
                        .prepare_cached("SELECT 1 FROM episodes WHERE turn=?1 AND kind='change' AND subject=?2 AND detail LIKE '%(action)'")
                        .map_err(err)?
                        .exists(params![self.turn, c.id])
                        .map_err(err)?
                {
                    self.adjust(pid, c, delta, "action")?;
                }
            }
            if let Some(here) = self.entity_location(pid)? {
                let last = self
                    .db
                    .prepare_cached("SELECT place FROM episodes WHERE actor=?1 AND kind='scene' AND subject='arrival' ORDER BY id DESC LIMIT 1")
                    .map_err(err)?
                    .query_row([pid], |r| r.get::<_, i64>(0))
                    .optional()
                    .map_err(err)?;
                if last != Some(here) {
                    let place = self.location_name(here)?;
                    let prior = self
                        .db
                        .prepare_cached("SELECT at FROM episodes WHERE place=?1 AND visible=1 AND kind='scene' ORDER BY id DESC LIMIT 1")
                        .map_err(err)?
                        .query_row([here], |r| r.get::<_, i64>(0))
                        .optional()
                        .map_err(err)?;
                    if let Some(at) = prior {
                        let mut note = format!("Last visit here began {}.", clock::describe(at));
                        let mut deaths = self
                            .db
                            .prepare_cached(
                                "SELECT x.detail,x.at FROM episodes x JOIN entities e ON e.id=x.actor AND e.alive=0
                             WHERE x.place=?1 AND x.visible=1 AND x.kind='death' ORDER BY x.id DESC LIMIT 2",
                            )
                            .map_err(err)?;
                        for row in deaths.query_map([here], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(err)? {
                            let (what, at) = row.map_err(err)?;
                            note += &format!(" {what}, {}.", clock::describe(at));
                        }
                        self.episode(pid, "return", "previous", &note, false, None)?;
                    }
                    self.episode(pid, "scene", "arrival", &format!("At {place}"), true, None)?;
                }
            }
            tx.commit().map_err(err)
        }

        pub(crate) fn current_continuity(&self, turn: &str, shared: bool) -> Result<String> {
            let Some(pid) = self.player()? else { return Ok(String::new()) };
            let opts = self.options()?.1;
            let mut notes = vec![];
            if !shared {
                notes = self.meter_readings(pid)?;
                if let Some(prior) = self
                    .db
                    .prepare_cached("SELECT detail FROM episodes WHERE turn=?1 AND kind='return' LIMIT 1")
                    .map_err(err)?
                    .query_row([turn], |r| r.get::<_, String>(0))
                    .optional()
                    .map_err(err)?
                {
                    notes.push(prior);
                }
            }
            if let Some(here) = self.entity_location(pid)? {
                let mut q=self.db.prepare_cached("SELECT e.name,x.detail FROM episodes x INDEXED BY episode_active JOIN entities e ON e.id=x.actor
             WHERE e.location_id=?1 AND x.kind='physical' AND x.detail<>'clear' AND x.until_at>?2
             AND (x.place=?1 OR x.subject IN ('hearing','sleep','wet'))
             AND (e.id=?3 OR (e.alive=1 AND e.kind='npc' AND EXISTS(SELECT 1 FROM knowledge k WHERE k.subject='entity' AND k.subject_id=e.id AND k.state='known')))
             AND x.id=(SELECT max(id) FROM episodes WHERE actor=x.actor AND kind=x.kind AND subject=x.subject)
             ORDER BY x.id DESC LIMIT 6").map_err(err)?;
                for row in q
                    .query_map(params![here, self.now()?, pid], |r| Ok(format!("{} {}", r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(err)?
                {
                    notes.push(row.map_err(err)?);
                }
            }
            if !shared {
                let mut q = self
                    .db
                    .prepare_cached(
                        "SELECT x.detail, x.subject FROM episodes x INDEXED BY episode_active JOIN items i ON i.id=CAST(x.subject AS INTEGER)
                WHERE x.actor=?1 AND x.kind='prop' AND i.owner_id=?1 AND x.until_at>?2 AND x.detail<>'clear'
                AND x.id=(SELECT max(id) FROM episodes WHERE actor=?1 AND kind='prop' AND subject=x.subject)
                ORDER BY x.id DESC LIMIT 3",
                    )
                    .map_err(err)?;
                for row in q.query_map(params![pid, self.now()?], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)? {
                    let (text, key) = row.map_err(err)?;
                    if let Some(container) = self.state_detail(pid, "container", &key)?
                        && container != "0"
                        && !self
                            .db
                            .prepare_cached("SELECT 1 FROM items WHERE id=?1 AND owner_id=?2")
                            .map_err(err)?
                            .exists(params![container, pid])
                            .map_err(err)?
                    {
                        continue;
                    }
                    notes.push(text);
                }
            }
            let facts = notes.join(". ").replace(['<', '>', '\n', '\r'], " ");
            let mut cue = if opts.pace().is_empty() { String::new() } else { format!("<pace>{}</pace>", opts.pace()) };
            if !facts.is_empty() {
                cue += &format!("\n<continuity>{facts}</continuity>");
            }
            Ok(cue)
        }

        // Match whole actions. A quotation, hypothetical, negation, unrecognized
        // subject or ambiguous name cannot overwrite established state.
        pub(crate) fn physical(&self, text: &str, player: bool) -> Result<()> {
            if self.turn.is_empty() || speech::is_ooc(text) || speech::written_exchange(text) {
                return Ok(());
            }
            let Some(pid) = self.player()? else { return Ok(()) };
            let Some(here) = self.entity_location(pid)? else { return Ok(()) };
            let now = self.now()?;
            let mut people = vec![];
            if player {
                people.push((pid, "i".to_string()))
            } else {
                people.push((pid, "you".to_string()));
                let mut q = self
                    .db
                    .prepare_cached(
                        "SELECT e.id,lower(e.name) FROM entities e JOIN knowledge k ON k.subject='entity' AND k.subject_id=e.id AND k.state='known'
             WHERE e.location_id=?1 AND e.kind='npc' AND e.alive=1",
                    )
                    .map_err(err)?;
                for p in q.query_map([here], |r| Ok((r.get(0)?, r.get::<_, String>(1)?.to_lowercase()))).map_err(err)? {
                    people.push(p.map_err(err)?);
                }
            }
            for clause in speech::without(text).split(['.', '!', '\n', ';']).take(80) {
                let line = clause.trim().trim_matches('*').to_lowercase();
                let mut actors = people.iter().filter_map(|(id, name)| line.strip_prefix(name)?.strip_prefix(' ').map(|rest| (*id, rest)));
                let Some((id, verb)) = actors.next() else { continue };
                if actors.next().is_some() {
                    continue;
                }
                let (key, value, minutes) = match verb {
                    "sit down" | "sits down" | "is seated" | "sat down" => ("posture", "seated", 120),
                    "lie down" | "lies down" | "lay down" => ("posture", "lying down", 180),
                    "kneel" | "kneels" | "kneel down" => ("posture", "kneeling", 30),
                    "stand up" | "stands up" | "stood up" => ("posture", "clear", 0),
                    "fall asleep" | "falls asleep" | "fell asleep" | "is asleep" => ("sleep", "asleep", 480),
                    "put on headphones" | "puts on headphones" | "is wearing headphones" => ("hearing", "wearing headphones", 180),
                    "is out of earshot" => ("distance", "out of earshot", 30),
                    "is behind a closed door" => ("distance", "behind a closed door", 30),
                    "is across the room" => ("distance", "distant", 15),
                    "wake up" | "wakes up" | "woke up" => ("sleep", "clear", 0),
                    "returns to earshot" | "comes closer" => ("distance", "clear", 0),
                    "remove headphones" | "removes headphones" | "takes off headphones" => ("hearing", "clear", 0),
                    "get soaked" | "gets soaked" | "is drenched" => ("wet", "soaked", 90),
                    "dry off" | "dries off" => ("wet", "clear", 0),
                    _ => {
                        if player {
                            self.prop(pid, verb, now)?;
                        }
                        continue;
                    }
                };
                // Older v18 worlds used one slot for all hearing barriers.
                if value == "clear"
                    && matches!(key, "sleep" | "distance")
                    && let Some(old) = self.state_detail(id, "physical", "hearing")?
                    && matches!((key, old.as_str()), ("sleep", "asleep") | ("distance", "distant" | "out of earshot"))
                {
                    self.episode(id, "physical", "hearing", "clear", false, Some(now))?;
                }
                let prior = self.state_detail(id, "physical", key)?;
                if (value != "clear" || prior.is_some()) && prior.as_deref() != Some(value) {
                    self.episode(id, "physical", key, value, false, Some(now + minutes))?;
                }
            }
            Ok(())
        }

        fn prop(&self, pid: i64, verb: &str, now: i64) -> Result<()> {
            static PROP: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"^(hold|put|wear|take off|let go of) (?:my |the )?([\pL -]{1,48}?)(?: in (?:my |the )?([\pL -]{1,48}))?$").unwrap()
            });
            let Some(m) = PROP.captures(verb) else { return Ok(()) };
            let carried = |name: &str| -> Result<Option<i64>> {
                self.db
                    .prepare_cached("SELECT min(id) FROM items WHERE owner_id=?1 AND lower(name)=?2 HAVING count(*)=1 AND max(quantity)=1")
                    .map_err(err)?
                    .query_row(params![pid, name], |r| r.get(0))
                    .optional()
                    .map_err(err)
            };
            let name = &m[2];
            let Some(id) = carried(name)? else { return Ok(()) };
            let target = m.get(3).map(|m| m.as_str());
            let (detail, span) = match (&m[1], target) {
                ("hold", Some(hand @ ("left hand" | "right hand"))) => {
                    let previous = self.state_detail(pid, "hand", hand)?;
                    if let Some(prev) = previous
                        && prev != id.to_string()
                        && self.state_detail(pid, "prop", &prev)?.is_some_and(|v| v.ends_with(hand))
                    {
                        self.episode(pid, "prop", &prev, "clear", false, Some(now))?;
                    }
                    self.episode(pid, "hand", hand, &id.to_string(), false, Some(now + 30))?;
                    (format!("{name} in player's {hand}"), 30)
                }
                ("put", Some(container)) if container != name && carried(container)?.is_some() => (format!("{name} in player's {container}"), 1440),
                ("wear", None) => (format!("player wearing {name}"), 720),
                ("take off" | "let go of", None) => ("clear".to_string(), 0),
                _ => return Ok(()),
            };
            let container = if &m[1] == "put" { carried(target.unwrap_or_default())? } else { None };
            self.episode(pid, "container", &id.to_string(), &container.unwrap_or_default().to_string(), false, Some(now + span))?;
            self.episode(pid, "prop", &id.to_string(), &detail, false, Some(now + span))?;
            self.episode(pid, "item", &id.to_string(), &format!("I {verb}"), true, None)
        }

        pub(in crate::narration) fn note_sighting(&self, id: i64) -> Result<()> {
            if self.turn.is_empty() {
                return Ok(());
            }
            let Some(pid) = self.player()? else { return Ok(()) };
            let Some(here) = self.entity_location(pid)? else { return Ok(()) };
            let name = self
                .db
                .prepare_cached("SELECT name FROM entities WHERE id=?1 AND location_id=?2 AND kind='npc' AND alive=1")
                .map_err(err)?
                .query_row(params![id, here], |r| r.get::<_, String>(0))
                .optional()
                .map_err(err)?;
            if let Some(name) = name {
                let detail = format!("Saw {name} at {}", self.location_name(here)?);
                self.episode(id, "sighting", "seen", &detail, true, None)?;
            }
            Ok(())
        }

        pub(in crate::narration) fn bond_history(&self, id: i64, other: i64) -> Result<String> {
            let mut stmt = self
                .db
                .prepare_cached("SELECT at,detail FROM episodes WHERE actor=?1 AND kind='bond' AND subject=?2 ORDER BY id DESC LIMIT 2")
                .map_err(err)?;
            let mut entries = stmt
                .query_map(params![id, other.to_string()], |r| Ok(format!("{} — {}", clock::describe(r.get(0)?), r.get::<_, String>(1)?)))
                .map_err(err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(err)?;
            entries.reverse();
            Ok(entries.join("\n").replace(['<', '>'], " "))
        }
    }
}

// endregion

// region: Scene tracking and validation

pub(crate) mod delta {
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

    use rusqlite::{OptionalExtension, params};
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};

    use crate::world::clock::{self, DAY};
    use crate::world::items::To;
    use crate::world::{Result, World, err};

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
        Go {
            #[serde(default)]
            to: Option<i64>,
            #[serde(default)]
            place: Option<String>,
            quote: String,
        },
        /// Someone got an item. `item_id` when it was lying here already, otherwise a new item.
        Gain {
            who: Who,
            item: String,
            #[serde(default)]
            item_id: Option<i64>,
            #[serde(default = "one")]
            qty: i64,
            quote: String,
        },
        /// Someone lost, used up or dropped an item they have.
        Lose {
            who: Who,
            item_id: i64,
            #[serde(default = "one")]
            qty: i64,
            quote: String,
        },
        /// An item changed hands.
        Give { from: Who, to: Who, item_id: i64, quote: String },
        /// How an NPC feels about the player now, in a word or two.
        Attitude { who: Who, attitude: String, quote: String },
        /// Someone new shows up here, or a band of them (count above 1).
        Meet {
            name: String,
            #[serde(default)]
            hostile: bool,
            #[serde(default)]
            count: Option<i64>,
            quote: String,
        },
        /// The player now knows about something that already exists in the world.
        Learn { subject: String, id: i64, quote: String },
        /// Someone died.
        Death { who: Who, quote: String },
        /// Someone came back from death, through an item that can do that. In a passage the player
        /// decided, `cause_item` may be left out (0).
        Revive {
            who: Who,
            #[serde(default)]
            cause_item: i64,
            quote: String,
        },
        /// Someone's wounds are healed and they're whole again. Only in a passage the player decided;
        /// otherwise healing is rest's and treatment's.
        Heal { who: Who, quote: String },
        /// Coins changed hands between two people here (a reward paid, a bribe taken, a debt
        /// settled). Moves through the ledger, so nobody pays what they don't have.
        Money {
            #[serde(default)]
            from: Option<Who>,
            #[serde(default)]
            to: Option<Who>,
            #[serde(default)]
            amount: i64,
            #[serde(default)]
            coin: String,
            quote: String,
        },
        /// Something now affects someone: poison, sickness, drink, a curse (npc.rs). `hours` 0
        /// for the usual span.
        Effect {
            who: Who,
            name: String,
            kind: String,
            #[serde(default)]
            hours: i64,
            quote: String,
        },
        /// Something affecting someone ended.
        Cure { who: Who, name: String, quote: String },
        /// The player character ate or drank.
        Eat {
            #[serde(default = "yes")]
            food: bool,
            #[serde(default)]
            drink: bool,
            quote: String,
        },
        /// The passage reveals what something the player character carries really is (the
        /// oilskin-wrapped parchment is the Pale Queen's manifest): its name now.
        Identify { item_id: i64, item: String, quote: String },
        /// The player character slept, and the passage carries them through it. Rust sets how long
        /// (body::rest_minutes) and heals for it, as for a rest action.
        Sleep { quote: String },
        /// The passage gave one of the story's meters a reason to move (npc.rs).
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

    impl ShownIds {
        /// Suppress only discovery operations that without_noops would discard.
        /// Shown numbers are unique across kinds, persistent database IDs aren't.
        /// Nor is an item the passage never names offered as learned: `tidy` drops every one of those,
        /// and a small model wrote up to twelve of them a reply, each about the person in the scene.
        pub fn schema(&self, world: &World, view: &TrackerView, directed: bool, narration: &str) -> Result<Value> {
            let mut known = std::collections::HashSet::new();
            for (subject, ids) in [("location", &self.places), ("entity", &self.people), ("item", &self.items)] {
                for &(shown, real) in ids {
                    if world.noticed(subject, real)? {
                        known.insert(shown);
                    }
                }
            }
            let told = words_of(narration);
            for id in view.carrying.iter().map(|c| c.0).chain(view.items_here.iter().map(|i| i.0)) {
                if !names_item(&names_of(view, "item", id), &told) {
                    known.insert(id);
                }
            }
            Ok(schema_inner(view, directed, &known))
        }
    }

    const MAX_CHANGES: usize = 12;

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
            op(
                "clock",
                json!({ "hour": { "type": "integer", "minimum": 0, "maximum": 23 }, "minute": { "type": "integer", "minimum": 0, "maximum": 59 } }),
                &["hour", "minute"],
            ),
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
        let mut gain =
            json!({ "who": who, "item": { "type": "string", "minLength": 1, "maxLength": 60 }, "qty": { "type": "integer", "minimum": 1 } });
        if let Some(items) = &here_items {
            gain["item_id"] = items.clone();
        }
        ops.push(op("gain", gain, &["who", "item"]));
        // "carrying" is only what the player character carries, so only they can lose or hand over
        // one of those ids. Anyone else's things aren't in view, and an item lying here that someone
        // hands over is a gain.
        if let Some(items) = &carried {
            ops.push(op("lose", json!({ "who": player, "item_id": items, "qty": { "type": "integer", "minimum": 1 } }), &["who", "item_id"]));
            ops.push(op(
                "identify",
                json!({ "item_id": items, "item": { "type": "string", "minLength": 3, "maxLength": 60 } }),
                &["item_id", "item"],
            ));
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
        json!({ "who": who, "name": { "type": "string", "minLength": 2, "maxLength": 40 }, "kind": { "enum": crate::npc::effects::KINDS }, "hours": { "type": "integer", "minimum": 0, "maximum": 720 } }),
        &["who", "name", "kind"],
    ));
        ops.push(op("cure", json!({ "who": who, "name": { "type": "string", "minLength": 2, "maxLength": 40 } }), &["who", "name"]));
        ops.push(op("eat", json!({ "food": { "type": "boolean" }, "drink": { "type": "boolean" } }), &["food", "drink"]));
        ops.push(op("sleep", json!({}), &[]));
        if !view.meters.is_empty() {
            let names: Vec<&str> = view.meters.iter().map(|m| m.0.as_str()).collect();
            ops.push(op("meter", json!({ "name": { "enum": names }, "change": { "enum": crate::npc::meters::CHANGES } }), &["name", "change"]));
        }
        // Never from the player character: what they pay goes through their own actions, unless the
        // passage was their word.
        if let Some(p) = &people {
            let from = if directed { &who } else { p };
            ops.push(op(
                "money",
                json!({ "from": from, "to": who, "amount": { "type": "integer", "minimum": 1, "maximum": 100000 }, "coin": { "enum": view.coins } }),
                &["from", "to", "amount", "coin"],
            ));
        }
        json!({
            "type": "object",
            "properties": { "changes": { "type": "array", "maxItems": MAX_CHANGES, "items": { "anyOf": ops } } },
            "required": ["changes"]
        })
    }

    /// Parses the tracker's JSON. Anything malformed counts as a refusal.
    pub fn parse(text: &str) -> std::result::Result<Vec<Delta>, Vec<Rejection>> {
        let mut v: Value = serde_json::from_str(text.trim()).map_err(|e| vec![Rejection { index: 0, reason: format!("not valid JSON: {e}") }])?;
        // A malformed envelope must retry before the turn can be marked tracked.
        let Some(Value::Array(list)) = v.as_object_mut().and_then(|obj| obj.remove("changes")) else {
            return Err(vec![Rejection { index: 0, reason: "return a changes array, empty if nothing changed".into() }]);
        };
        if list.len() > MAX_CHANGES {
            return Err(vec![Rejection { index: MAX_CHANGES, reason: format!("return at most {MAX_CHANGES} changes") }]);
        }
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

    #[cfg(test)]
    mod prompt_tests {
        use super::*;

        #[test]
        fn only_an_explicit_empty_array_means_no_changes() {
            assert!(parse(r#"{"changes":[]}"#).unwrap().is_empty());
            for text in ["{}", "[]", r#"{"changes":null}"#, r#"{"changes":{}}"#, r#"{"changes":[{}]}"#] {
                assert!(parse(text).is_err(), "{text}");
            }
            let change = json!({"op":"time", "quote":"Five minutes pass", "minutes":5});
            let batch = |n| json!({"changes":vec![change.clone(); n]}).to_string();
            assert_eq!(parse(&batch(MAX_CHANGES)).unwrap().len(), MAX_CHANGES);
            assert_eq!(parse(&batch(MAX_CHANGES + 1)).unwrap_err()[0].index, MAX_CHANGES);
        }

        #[test]
        fn tracking_instructions_cover_the_available_operations() {
            let source = include_str!("../../src/lib/story/storyPrompts.ts");
            let instructions = source.split_once("<tracking>").unwrap().1.split_once("</tracking>").unwrap().0;
            let view = TrackerView {
                time: "noon".into(),
                here: Some((1, "Square".into())),
                exits: vec![(2, "Dock".into())],
                nearby: vec![],
                in_town: true,
                people: vec![(3, "Lee".into(), "neutral".into())],
                carrying: vec![(4, "Lantern".into(), 1)],
                items_here: vec![(5, "Rope".into())],
                coins: vec!["gold".into()],
                meters: vec![("Hope".into(), "low".into(), "success".into(), "loss".into())],
            };
            for directed in [false, true] {
                let schema = schema_inner(&view, directed, &Default::default());
                let changes = &schema["properties"]["changes"];
                assert!(instructions.contains(&format!("at most {}", changes["maxItems"])));
                for op in changes["items"]["anyOf"].as_array().unwrap() {
                    let name = op["properties"]["op"]["const"].as_str().unwrap();
                    let line = instructions.lines().find(|l| l.contains(&format!("{name} {{"))).expect(name);
                    for field in op["required"].as_array().unwrap().iter().skip(2) {
                        assert!(line.contains(field.as_str().unwrap()), "missing {field} for {name}");
                    }
                }
            }
        }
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
                    Delta::Gain { who, item, item_id, qty, quote } => {
                        Delta::Gain { who: self.who(who), item, item_id: item_id.map(|i| self.item(i)), qty, quote }
                    }
                    Delta::Lose { who, item_id, qty, quote } => Delta::Lose { who: self.who(who), item_id: self.item(item_id), qty, quote },
                    Delta::Give { from, to, item_id, quote } => {
                        Delta::Give { from: self.who(from), to: self.who(to), item_id: self.item(item_id), quote }
                    }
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
                    Delta::Revive { who, cause_item, quote } => {
                        Delta::Revive { who, cause_item: if cause_item == 0 { 0 } else { self.item(cause_item) }, quote }
                    }
                    Delta::Heal { who, quote } => Delta::Heal { who: self.who(who), quote },
                    Delta::Money { from, to, amount, coin, quote } => {
                        Delta::Money { from: from.map(|w| self.who(w)), to: to.map(|w| self.who(w)), amount, coin, quote }
                    }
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
        /// The player character is the "I" of the story (compose::player_tells). Otherwise they're
        /// "you", or go by name.
        pub first: bool,
        /// The player character's name, for third person narration.
        pub player: String,
        /// The card's character in the world, when the story is told by them in the first person.
        pub narrator: Option<i64>,
        /// Their name, which stands for their "I" in the narration the tracker reads (compose::as_told).
        pub narrator_name: Option<String>,
    }

    pub(crate) fn words_of(text: &str) -> Vec<String> {
        normalize(text).split(' ').filter(|w| !w.is_empty()).map(String::from).collect()
    }

    pub(crate) const FIRST: [&str; 9] = ["i", "i'm", "i've", "i'd", "i'll", "me", "my", "mine", "myself"];
    pub(crate) const SECOND: [&str; 9] = ["you", "your", "yours", "yourself", "yourselves", "you're", "you've", "you'd", "you'll"];

    impl Voice {
        fn names_player(&self, quote: &str) -> bool {
            let w = words_of(quote);
            let has = |list: &[&str]| w.iter().any(|x| list.contains(&x.as_str()));
            if self.first {
                return has(&FIRST);
            }
            let name = words_of(&self.player);
            has(&SECOND) || w.iter().any(|x| x.len() >= 3 && name.contains(x))
        }

        /// A recipient ("to you") is not necessarily the person who ate or drank.
        /// Require a player subject before a completed action in the quoted evidence.
        fn consumed(&self, quote: &str, drink: bool) -> bool {
            let words = words_of(quote);
            let name = words_of(&self.player);
            let you = words.iter().any(|w| SECOND.contains(&w.as_str()));
            let mut actor = false;
            let mut uncertain = false;
            for (i, word) in words.iter().enumerate() {
                let word = word.as_str();
                let subject = match (self.first, you) {
                    (true, _) => word == "i",
                    (_, true) => word == "you",
                    _ => name.iter().any(|n| n == word),
                };
                if subject {
                    actor = true;
                    uncertain = false;
                    continue;
                }
                if matches!(word, "she" | "he" | "they" | "i" | "you") {
                    actor = false;
                }
                if word.ends_with("n't")
                    || matches!(word, "not" | "never" | "without" | "might" | "could" | "would" | "will" | "refuse" | "plan" | "want" | "almost")
                {
                    uncertain = true;
                }
                if !actor || uncertain {
                    continue;
                }
                let prev = i.checked_sub(1).map(|j| words[j].as_str()).unwrap_or("");
                let action = if drink {
                    matches!(word, "drank" | "sipped" | "gulped" | "quaffed" | "chugged")
                        || (matches!(word, "drink" | "drinks" | "sip" | "sips" | "gulp" | "gulps" | "quaff" | "chug")
                            && (!matches!(prev, "a" | "the" | "your" | "my" | "his" | "her" | "to" | "another")
                                || words[..i].iter().any(|w| matches!(w.as_str(), "take" | "takes" | "took")) && word != "drink"))
                } else {
                    matches!(
                        word,
                        "eat"
                            | "eats"
                            | "ate"
                            | "devour"
                            | "devours"
                            | "devoured"
                            | "chew"
                            | "chews"
                            | "chewed"
                            | "bit"
                            | "munch"
                            | "munches"
                            | "munched"
                    ) || (word == "bite" && words[..i].iter().any(|w| matches!(w.as_str(), "take" | "takes" | "took")))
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
            !self.first
                && w.iter().any(|x| FIRST.contains(&x.as_str()) || (x.len() >= 3 && name.iter().any(|n| x == n || *x == format!("{n}'s"))))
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
                let possessive = if voice.first { "my" } else { "your" };
                let words = words_of(quote);
                if words.windows(2).enumerate().any(|(i, pair)| {
                    pair[0] == possessive
                        && matches!(pair[1].as_str(), "face" | "eyes" | "lips" | "grin" | "smile" | "expression" | "mood")
                        && (i == 0 || matches!(words[i - 1].as_str(), "splits" | "crosses" | "spreads" | "creases" | "lights" | "fills" | "across"))
                }) {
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
                Delta::Gain { who, .. }
                | Delta::Effect { who, .. }
                | Delta::Cure { who, .. }
                | Delta::Death { who, .. }
                | Delta::Heal { who, .. }
                | Delta::Revive { who, .. }
                | Delta::Lose { who, .. } => is_player(who),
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
            _ => view
                .carrying
                .iter()
                .find(|c| c.0 == id)
                .map(|c| c.1.clone())
                .or_else(|| view.items_here.iter().find(|i| i.0 == id).map(|i| i.1.clone())),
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
        const OTHERS: [&str; 24] = [
            "waiter",
            "waitress",
            "man",
            "woman",
            "boy",
            "girl",
            "guard",
            "clerk",
            "stranger",
            "bartender",
            "barkeep",
            "officer",
            "soldier",
            "driver",
            "server",
            "host",
            "hostess",
            "someone",
            "vendor",
            "merchant",
            "nurse",
            "child",
            "cashier",
            "bouncer",
        ];
        let named = |s: &str| -> Vec<i64> { view.people.iter().filter(|p| crate::npc::words::any(s, &[p.1.as_str()])).map(|p| p.0).collect() };
        let someone = |s: &str| crate::npc::words::any(s, &OTHERS);
        let (passage, about) = (crate::npc::speech::without(narration), sentence_of(narration, quote));
        if someone(&about) {
            return None;
        }
        if let [only] = named(&passage)[..]
            && !someone(&passage)
            && !crate::npc::words::any(&about, &["your face", "your lips", "your grin", "your smile", "your mouth"])
        {
            return Some(only);
        }
        if !crate::npc::words::any(&about, &PRONOUNS) {
            return None;
        }
        let before = &narration[..narration.find(about.trim())?];
        for sentence in crate::npc::speech::without(before).split_inclusive(['.', '!', '?', '\n']).rev() {
            match named(sentence)[..] {
                [one] if !someone(sentence) => return Some(one),
                [] if !someone(sentence) => {}
                _ => return None,
            }
        }
        None
    }

    /// Words in a thing's name that don't tell it from another.
    const LINKS: &[&str] =
        &["a", "an", "the", "of", "some", "small", "old", "with", "and", "pair", "on", "in", "to", "from", "your", "my", "his", "her", "their"];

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
        let people: Vec<String> = view.people.iter().map(|p| crate::world::build::simplify(&p.1)).collect();
        let mut learned: Vec<(String, i64)> = Vec::new();
        let mut kept = Vec::with_capacity(deltas.len());
        let mut notes = Vec::new();
        for d in deltas {
            let short = words_of(d.quote()).len() < 3;
            match d {
                // Nearby motion or a departure out of sight cannot establish a destination.
                Delta::Move { who: Who::Id(actor), to, ref quote }
                    if {
                        let sentence = sentence_of(narration, quote);
                        let named = |name: &str| crate::npc::words::any(&sentence, &[name]);
                        let other = view.people.iter().any(|p| p.0 != actor && named(&p.1));
                        let subject = view.people.iter().any(|p| p.0 == actor && named(&p.1));
                        (other && !subject)
                            || crate::npc::words::any(&sentence, &["toward", "towards", "nearer", "closer", "in front of", "stops short"])
                            || !view
                                .exits
                                .iter()
                                .chain(&view.nearby)
                                .any(|(id, name)| *id == to && crate::npc::words::any(&sentence, &[name.as_str()]))
                            || !crate::npc::words::affirms(
                                &sentence,
                                &[
                                    "walk",
                                    "go",
                                    "went",
                                    "leave",
                                    "left",
                                    "head",
                                    "step",
                                    "enter",
                                    "exit",
                                    "slip",
                                    "return",
                                    "move",
                                    "shuffle",
                                    "run",
                                    "ran",
                                    "follow",
                                    "disappear",
                                    "cross",
                                    "rush",
                                    "pass",
                                    "stride",
                                    "strode",
                                ],
                            )
                    } =>
                {
                    notes.push(format!("dropped {} (no supported transition)", d.label()))
                }
                Delta::Attitude { who: Who::Id(id), ref quote, ref attitude }
                    if {
                        let sentence = sentence_of(narration, quote);
                        let named = |name: &str| crate::npc::words::any(&sentence, &[name]);
                        let subject = view.people.iter().any(|p| p.0 == id && named(&p.1));
                        let other = view.people.iter().any(|p| p.0 != id && named(&p.1));
                        (!subject && other)
                            || (!subject
                                && view.people.len() > 1
                                && !crate::npc::words::any(quote, &[attitude])
                                && spoken_of(view, narration, quote) != Some(id))
                    } =>
                {
                    notes.push(format!("dropped {} (ambiguous actor)", d.label()))
                }
                Delta::Meet { ref name, ref quote, .. }
                    if {
                        let q = normalize(quote);
                        let arrival = crate::npc::words::affirms(
                            &q,
                            &[
                                "arrive",
                                "enter",
                                "appear",
                                "emerge",
                                "approach",
                                "step",
                                "walk",
                                "burst",
                                "come",
                                "came",
                                "shuffled in",
                                "join",
                                "introduce",
                                "meet",
                                "met",
                                "notice",
                                "discover",
                                "spot",
                                "reveal",
                            ],
                        );
                        let definite =
                            q.starts_with("the ") || crate::npc::words::any(&q, &["glance", "look toward", "nod toward", "point at", "point to"]);
                        let object = crate::npc::words::any(name, &["switchblade", "knife", "sword", "dagger", "pistol", "coin", "mug", "cup"]);
                        !arrival && (short || definite || object)
                    } =>
                {
                    notes.push(format!("dropped {} (no distinct arrival or discovery)", d.label()));
                }
                Delta::Learn { ref subject, id, .. } if short || learned.contains(&(subject.clone(), id)) => {
                    notes.push(format!("dropped {} (again, or no words of its own)", d.label()));
                }
                // A line about a drink was credited to an unrelated item with
                // the same name as an NPC. Require the item in the cited sentence
                // and leave an ambiguous person/item match unresolved.
                Delta::Learn { ref subject, id, ref quote }
                    if subject == "item" && {
                        let item = names_of(view, subject, id);
                        let sentence = words_of(&sentence_of(narration, quote));
                        people.contains(&crate::world::build::simplify(&item.join(" "))) || !names_item(&item, &sentence)
                    } =>
                {
                    notes.push(format!("dropped {} (no clear reference to the item)", d.label()));
                }
                // A quote about someone here needn't reveal anything about the place.
                Delta::Learn { ref subject, id, ref quote }
                    if subject == "location" && {
                        let q = words_of(quote);
                        let thing = names_of(view, subject, id);
                        let about_someone = view
                            .people
                            .iter()
                            .any(|p| words_of(&p.1).iter().any(|n| n.len() >= 3 && q.iter().any(|w| w == n || *w == format!("{n}'s"))));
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
                Delta::Time { ref quote, .. }
                    if {
                        let w = words_of(quote);
                        let has = |l: &[&str]| w.iter().any(|x| l.contains(&x.as_str()));
                        has(&["second", "seconds", "moment", "instant", "heartbeat", "heartbeats", "breath"])
                            && !has(&["minute", "minutes", "hour", "hours", "day", "days", "night", "week", "weeks"])
                    } =>
                {
                    notes.push(format!("dropped {} (seconds aren't minutes)", d.label()));
                }
                Delta::Identify { item_id, ref item, ref quote }
                    if {
                        // Renaming a carried object is durable. A real quote about a person or
                        // a different item is not evidence for the proposed identity.
                        let proposed = words_of(item);
                        let sentence = words_of(&sentence_of(narration, quote));
                        let old = names_of(view, "item", item_id);
                        let evidence = |word: &&String| !LINKS.contains(&word.as_str());
                        short
                            || people.contains(&crate::world::build::simplify(item))
                            || !names_item(&proposed, &sentence)
                            || proposed.iter().filter(evidence).any(|w| !sentence.contains(w) && !old.contains(w))
                            || (!names_item(&old, &sentence)
                                && !crate::npc::words::affirms(
                                    &sentence.join(" "),
                                    &["turns out", "actually", "really", "revealed", "identify", "identified", "it is", "it's"],
                                ))
                    } =>
                {
                    notes.push(format!("dropped {} (no clear identification in the quoted sentence)", d.label()));
                }
                Delta::Gain { who, item, item_id: None, qty, quote } => {
                    // A description elsewhere in the scene is not evidence of a pickup.
                    // The quote must name the object. Its sentence can supply the verb.
                    let evidence = words_of(&quote);
                    let named: Vec<&str> = item
                        .split_whitespace()
                        .filter(|w| {
                            let term = normalize(w);
                            !term.is_empty()
                                && evidence.iter().any(|t| t == &term || t.strip_suffix('s') == Some(&term) || term.strip_suffix('s') == Some(t))
                        })
                        .collect();
                    if named.iter().all(|w| LINKS.contains(&w.to_lowercase().as_str())) {
                        notes.push(format!("dropped gain {item} (the quote never names it)"));
                        continue;
                    }
                    let sentence = sentence_of(narration, &quote);
                    if !crate::npc::words::affirms(
                        &sentence,
                        &[
                            "pick",
                            "take",
                            "took",
                            "taken",
                            "grab",
                            "receive",
                            "accept",
                            "handed",
                            "hands",
                            "hand you",
                            "hand me",
                            "give",
                            "gave",
                            "given",
                            "pass",
                            "return with",
                            "pocket",
                            "collect",
                            "gather",
                            "scoop",
                            "stow",
                            "acquire",
                            "recover",
                            "retrieve",
                            "obtain",
                            "keep",
                            "kept",
                            "claim",
                            "catch",
                            "caught",
                            "snatch",
                            "seize",
                            "buy",
                            "bought",
                            "earn",
                            "win",
                            "won",
                            "steal",
                            "stole",
                            "loot",
                            "pull",
                            "tuck",
                            "slip",
                            "press",
                            "drop into",
                            "put",
                            "place",
                            "deposit",
                            "pack",
                            "lift",
                            "draw",
                            "drew",
                            "carry",
                            "carried",
                            "equip",
                            "get",
                            "got",
                        ],
                    ) && !(crate::npc::words::affirms(&sentence, &["slide", "slid"]) && {
                        // "The blanket slides around her" describes motion, not
                        // a pickup of the blanket or the chair in the same line.
                        let recipient = match &who {
                            Who::Name(who) => Some(if who == "player" { "you" } else { who.as_str() }),
                            Who::Id(id) => view.people.iter().find(|p| p.0 == *id).map(|p| p.1.as_str()),
                        };
                        recipient.is_some_and(|name| {
                            let s = crate::npc::words::normalize(&sentence);
                            let name = name.to_lowercase();
                            ["slide", "slides", "slid", "sliding"].iter().any(|v| s.contains(&format!(" {v} {name} ")))
                                || s.contains(&format!(" to {name} "))
                                || s.contains(&format!(" toward {name} "))
                                || (name == "you"
                                    && crate::npc::words::any(
                                        &s,
                                        &["slides me", "slid me", "to me", "into my hand", "into your hand", "into my bag", "into your bag"],
                                    ))
                        })
                    }) {
                        notes.push(format!("dropped gain {item} (no acquisition in the quoted sentence)"));
                        continue;
                    }
                    let name = named.join(" ");
                    let last = named.last().map(|w| normalize(w)).unwrap_or_default();
                    if matches!(last.as_str(), "of" | "with" | "and" | "from" | "the" | "a" | "an" | "to" | "in" | "on")
                        || people.contains(&crate::world::build::simplify(&name))
                        || (matches!(normalize(&name).as_str(), "piece" | "bite" | "mouthful" | "piece of food" | "sip")
                            && !crate::npc::words::affirms(&sentence, &["pack", "stow", "store", "keep", "pocket", "save"]))
                    {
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
        use crate::npc::words::{affirms, any};
        const LET_GO: [&str; 16] = [
            "drop",
            "set down",
            "sets down",
            "put down",
            "puts down",
            "lay down",
            "lays down",
            "set it down",
            "put it down",
            "leave behind",
            "left behind",
            "let go of",
            "clatter",
            "slips from",
            "falls from",
            "slides from",
        ];
        const PLACED: [&str; 9] = ["set", "put", "place", "lay", "laid", "leave", "left", "rest", "prop"];
        const SOMEWHERE: [&str; 7] = ["on the", "onto the", "against the", "beside the", "by the", "under the", "on a"];
        const GONE: [&str; 32] = [
            "fire",
            "flames",
            "hearth",
            "forge",
            "furnace",
            "river",
            "sea",
            "water",
            "into the well",
            "harbor",
            "canal",
            "lake",
            "chasm",
            "abyss",
            "pit",
            "gorge",
            "cliff",
            "drain",
            "sewer",
            "overboard",
            "shatter",
            "break",
            "broke",
            "broken",
            "crumble",
            "dissolve",
            "burn",
            "sink",
            "sank",
            "vanish",
            "swallow",
            "put on",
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
            let want = crate::world::build::simplify(name);
            let mut stmt = self.db.prepare("SELECT id, name FROM entities WHERE alive = 1 AND kind IN ('npc', 'creature', 'group')").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
            let mut hits = Vec::new();
            for row in rows {
                let (id, n) = row.map_err(err)?;
                if crate::world::build::simplify(&n) == want {
                    hits.push(id);
                }
            }
            Ok(if hits.len() == 1 { Some(hits[0]) } else { None })
        }

        /// An item lying in a place, matched loosely by name.
        fn item_here_named(&self, loc: i64, name: &str) -> Result<Option<i64>> {
            let want = crate::world::build::simplify(name);
            let mut stmt = self.db.prepare("SELECT id, name FROM items WHERE location_id = ?1 AND owner_id IS NULL").map_err(err)?;
            let rows = stmt.query_map(params![loc], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
            for row in rows {
                let (id, n) = row.map_err(err)?;
                if crate::world::build::simplify(&n) == want {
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
            self.db.query_row("SELECT quantity FROM items WHERE id = ?1 AND owner_id = ?2", params![item, who], |r| r.get(0)).optional().map_err(err)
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
            // And what they made (world.rs).
            if self.meta("made_turn")?.as_deref() == Some(turn.as_str()) {
                memos.extend(self.meta("made")?.unwrap_or_default().split('|').map(|m| format!("bought {m}")));
            }
            let words = |t: &str| -> Vec<String> {
                crate::world::build::simplify(t)
                    .split(' ')
                    .filter(|w| w.len() >= 4 && !["some", "with", "from", "good", "small", "large", "fine", "pair", "handful"].contains(w))
                    .map(|w| w.trim_end_matches('s').to_string())
                    .collect()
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
                .query_row("SELECT COUNT(*) FROM ledger WHERE turn = ?1 AND (from_account = ?2 OR to_account = ?2)", params![turn, purse], |r| {
                    r.get(0)
                })
                .map_err(err)?;
            Ok(n > 0)
        }

        /// A revival item must be magical and either carried or at the player's location.
        /// SQL equality keeps two missing owners or locations from counting as a match.
        fn revival_item(&self, item: i64, player: Option<i64>, location: Option<i64>) -> Result<bool> {
            self.db
                .query_row(
                    "SELECT EXISTS (
                    SELECT 1 FROM items i LEFT JOIN item_types t ON t.id = i.type_id
                    WHERE i.id = ?1 AND COALESCE(t.category, i.category) IN ('magic', 'resurrection')
                      AND (i.owner_id = ?2 OR i.location_id = ?3)
                )",
                    params![item, player, location],
                    |r| r.get(0),
                )
                .map_err(err)
        }

        /// Checks every delta against the current state. Empty means all of them are fine.
        /// `directed`: a passage the player's own word decided (npc.rs), with nothing rolled.
        /// The world follows it, so the limits that guard the referee's calls are lifted for it:
        /// getting away or someone new arriving while cornered, deaths in a fight, the player's own
        /// death, coming back to life, the player paying, being cured, wounded or blessed. What keeps
        /// the world consistent still holds: the quote is in the passage, time goes forward, things
        /// exist and are where they're said to be, nobody gives or pays what they don't have.
        fn validate_as(
            &self,
            deltas: &[Delta],
            narration: &str,
            directed: bool,
            player: Option<i64>,
            player_loc: Option<i64>,
        ) -> Result<Vec<Rejection>> {
            // Padded so a quote only matches whole words ("he left" isn't found in "she left").
            let text = format!(" {} ", normalize(narration));
            let now = self.now()?;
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
                        let Some(id) = self.resolve(who)? else {
                            no(i, "no such person".into());
                            continue;
                        };
                        if !self.alive(id)? {
                            no(i, "the dead don't walk".into());
                            continue;
                        }
                        let exists: Option<i64> =
                            self.db.query_row("SELECT id FROM locations WHERE id = ?1", params![to], |r| r.get(0)).optional().map_err(err)?;
                        if exists.is_none() {
                            no(i, format!("place {to} doesn't exist"));
                            continue;
                        }
                        if Some(id) == player {
                            no(i, "the player character's own walks are \"go\", not \"move\"".into());
                        }
                    }
                    Delta::Go { to, place, .. } => {
                        let Some(here) = player_loc else {
                            no(i, "the player isn't anywhere yet".into());
                            continue;
                        };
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
                        let Some(id) = self.resolve(who)? else {
                            no(i, "no such person".into());
                            continue;
                        };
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
                            None if locked && Some(id) == player && !self.just_stolen(item)? => {
                                no(i, "nothing new can appear while enemies have the player cornered".into())
                            }
                            None if Some(id) == player && self.bought_this_turn(item)? => {
                                no(i, "the engine already handed over what the player character bought or made this turn; leave it out".into())
                            }
                            None => {}
                        }
                    }
                    Delta::Lose { who, item_id, qty, .. } => {
                        let Some(id) = self.resolve(who)? else {
                            no(i, "no such person".into());
                            continue;
                        };
                        match self.owns(id, *item_id)? {
                            None => no(i, "they don't have that item".into()),
                            Some(_) if !directed && Some(id) == player && self.settled_stack(*item_id)? => no(i, SETTLED.into()),
                            Some(have) if have < *qty => no(i, format!("they only have {have}")),
                            _ => {}
                        }
                    }
                    Delta::Give { from, to, item_id, .. } => {
                        let (Some(a), Some(b)) = (self.resolve(from)?, self.resolve(to)?) else {
                            no(i, "no such person".into());
                            continue;
                        };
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
                        let Some(id) = self.resolve(who)? else {
                            no(i, "no such person".into());
                            continue;
                        };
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
                        let found: Option<i64> =
                            self.db.query_row(&format!("SELECT id FROM {table} WHERE id = ?1"), params![id], |r| r.get(0)).optional().map_err(err)?;
                        if found.is_none() {
                            no(i, format!("{subject} {id} doesn't exist"));
                        }
                    }
                    Delta::Death { who, .. } => {
                        let Some(id) = self.resolve(who)? else {
                            no(i, "no such person".into());
                            continue;
                        };
                        // Already dead (the referee settled it this turn) is simply already recorded.
                        // The player's word settles who dies with no referee to ask.
                        if directed {
                            continue;
                        }
                        if self.alive(id)? && Some(id) == player {
                            let health: i64 =
                                self.db.query_row("SELECT health FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                            let lethal = self.meta("lethal")?.is_some();
                            if health > 20 && !lethal {
                                no(i, "the referee didn't rule this lethal; the player can't die from narration alone".into());
                            }
                        } else if self.alive(id)? && self.meta("fought")?.as_deref() == Some("1") {
                            // The player fought this turn: who falls is the referee's call.
                            let health: i64 =
                                self.db.query_row("SELECT health FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                            if health > 20 {
                                no(i, "the player's fight is the referee's to settle, and it left them standing".into());
                            }
                        }
                    }
                    Delta::Revive { who, cause_item, .. } => {
                        let Some(id) = self.resolve(who)? else {
                            no(i, "no such person".into());
                            continue;
                        };
                        if self.alive(id)? {
                            no(i, "they aren't dead".into());
                            continue;
                        }
                        if !directed && !self.revival_item(*cause_item, player, player_loc)? {
                            no(i, "revival needs a magical item carried by the player or present in the scene".into());
                        }
                    }
                    Delta::Heal { who, .. } => {
                        let Some(id) = self.resolve(who)? else {
                            no(i, "no such person".into());
                            continue;
                        };
                        if !directed {
                            no(i, "wounds heal through rest and treatment, which the engine settles".into());
                        } else if !self.alive(id)? {
                            no(i, "the dead aren't healed; they come back with revive".into());
                        }
                    }
                    Delta::Money { from, to, amount, coin, .. } => {
                        let (Some(Some(a)), Some(Some(b))) =
                            (from.as_ref().map(|w| self.resolve(w)).transpose()?, to.as_ref().map(|w| self.resolve(w)).transpose()?)
                        else {
                            no(i, "money needs who paid and who was paid".into());
                            continue;
                        };
                        let value = self.coin_value(coin)?.map(|v| v.saturating_mul(*amount));
                        // The amount has to be in the words quoted ("hands her three coppers"), and it
                        // has to be the amount claimed: coins counted out without a sum, or a sum
                        // read in the wrong coin, are not a payment the world can record.
                        let coins: Vec<(String, i64)> = self.coins()?;
                        let stated = crate::world::holdings::parse_money(d.quote(), &coins);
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
                        let Some(id) = self.resolve(who)? else {
                            no(i, "no such person".into());
                            continue;
                        };
                        if !crate::npc::effects::KINDS.contains(&kind.as_str()) {
                            no(i, format!("unknown kind of effect: {kind}"));
                        } else if crate::npc::effects::transient_pose(kind, name) {
                            no(i, "a passing expression or pose is not a condition".into());
                        } else if name.trim().len() < 2 {
                            no(i, "an effect needs a name".into());
                        } else if *hours < 0 || *hours > 720 {
                            no(i, "hours must be 0 to 720".into());
                        } else if Some(id) == player && crate::npc::effects::GRANTED.contains(&kind.as_str()) && !directed {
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
                        let Some(id) = self.resolve(who)? else {
                            no(i, "no such person".into());
                            continue;
                        };
                        let want = crate::world::build::simplify(name);
                        let found: Vec<String> = {
                            let mut stmt = self.db.prepare("SELECT kind || ' ' || name FROM effects WHERE entity_id = ?1").map_err(err)?;
                            let rows = stmt.query_map(params![id], |r| r.get::<_, String>(0)).map_err(err)?;
                            rows.filter_map(|r| r.ok()).collect()
                        };
                        let hit = found
                            .iter()
                            .find(|f| crate::world::build::simplify(f).contains(&want) || want.split(' ').any(|w| w.len() >= 4 && f.contains(w)));
                        match hit {
                            None => no(i, format!("nothing called {name} affects them")),
                            Some(f)
                                if Some(id) == player && !directed && !f.starts_with("drunk") && self.meta("cured_ok")?.as_deref() != Some("1") =>
                            {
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
                        let Some(p) = player else {
                            no(i, "nobody carries it".into());
                            continue;
                        };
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
                    Delta::Meter { name, change, .. } => {
                        out.iter().any(|x| matches!(x, Delta::Meter { name: n, .. } if n == name)) || !self.meter_moves(name, change)?
                    }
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

        pub fn apply_tracked(
            &self,
            deltas: &[Delta],
            narration: &str,
            directed: bool,
            marker: Option<(&str, &str)>,
        ) -> Result<std::result::Result<usize, Vec<Rejection>>> {
            let player = self.player()?;
            let player_loc = match player {
                Some(p) => self.entity_location(p)?,
                None => None,
            };
            let bad = self.validate_as(deltas, narration, directed, player, player_loc)?;
            if !bad.is_empty() {
                return Ok(Err(bad));
            }
            let tx = self.tx()?;
            // Keep the pre-change audience with this reply. The performer runs
            // later, when the tracker may already have moved someone.
            if marker.is_some()
                && let (Some(pid), Some(loc)) = (player, player_loc)
            {
                let mut changes = deltas.iter().filter_map(|d| match d {
                    Delta::Go { quote, .. }
                    | Delta::Move { quote, .. }
                    | Delta::Meet { quote, .. }
                    | Delta::Death { quote, .. }
                    | Delta::Revive { quote, .. } => Some(quote.as_str()),
                    _ => None,
                });
                if let Some(first) = changes.next() {
                    let boundary = if changes.all(|q| q == first) { first } else { "" };
                    let snapshot = serde_json::to_string(&(boundary, self.audience(loc)?)).map_err(err)?;
                    self.episode(pid, "audience", "before", &snapshot, false, None)?;
                }
            }
            let rested = self.meta("rested")?.as_deref() == Some("1");
            for (index, d) in deltas.iter().enumerate() {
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
                        if let (Some(p), Some(here)) = (player, player_loc)
                            && let Ok(hop) = self.hop_target(here, *to, place.as_deref(), narration)?
                        {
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
                                self.db
                                    .execute("INSERT INTO items (name, owner_id, quantity) VALUES (?1, ?2, ?3)", params![item, id, qty])
                                    .map_err(err)?;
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
                            self.learn("item", lying, crate::world::fog::KNOWN)?;
                            continue;
                        }
                        self.db
                            .execute("UPDATE items SET quantity = quantity - ?3 WHERE id = ?1 AND owner_id = ?2", params![item_id, id, qty])
                            .map_err(err)?;
                        self.db.execute("DELETE FROM items WHERE id = ?1 AND quantity <= 0", params![item_id]).map_err(err)?;
                    }
                    Delta::Give { to, item_id, .. } => {
                        if let Some(b) = self.resolve(to)? {
                            let (n, _) = self.quoted(*item_id, d.quote())?;
                            self.hand_over(*item_id, n, To::Person(b))?;
                        }
                    }
                    Delta::Attitude { who, attitude, .. } => {
                        // People with a mind feel through the Performer (npc.rs), whose shifts Rust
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
                                self.db
                                    .execute("UPDATE entities SET hostile = ?2, aware = ?2, count = ?3 WHERE id = ?1", params![id, hostile, n])
                                    .map_err(err)?;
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
                                    self.db
                                        .execute("INSERT OR IGNORE INTO npc_minds (entity_id, attitude) VALUES (?1, ?2)", params![id, attitude])
                                        .map_err(err)?;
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
                            // An earlier change in this batch may have moved or spent the item.
                            // Returning a rejection drops the transaction and rolls back the batch.
                            let available = self.revival_item(*cause_item, player, player_loc)?;
                            if !directed && !available {
                                return Ok(Err(vec![Rejection { index, reason: "the revival item is no longer available".into() }]));
                            }
                            if available {
                                self.db.execute("DELETE FROM items WHERE id = ?1", params![cause_item]).map_err(err)?;
                            }
                            self.db.execute("UPDATE entities SET alive = 1, health = 10 WHERE id = ?1", params![id]).map_err(err)?;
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
                        if let (Some(a), Some(b), Some(v)) = (
                            from.as_ref().and_then(|w| self.resolve(w).ok().flatten()),
                            to.as_ref().and_then(|w| self.resolve(w).ok().flatten()),
                            self.coin_value(coin)?,
                        ) {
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
                            let minutes = if crate::npc::body::slept_for(&quote.to_lowercase()).is_some() {
                                crate::npc::body::rest_minutes(quote, true, self.now()?)
                            } else {
                                crate::npc::body::night_minutes(&format!("{quote} {narration}"), self.now()?)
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
                if !deltas.is_empty()
                    && let Some(turn) = key.strip_prefix("tracked:")
                {
                    let now = self.now()?;
                    let loc = player.map(|p| self.entity_location(p)).transpose()?.flatten();
                    let updated = self
                        .db
                        .execute(
                            "UPDATE memory_sources SET at=?2, place=(SELECT name FROM locations WHERE id=?3)
                     WHERE turn=?1 AND substr(revision, -length(?4)-1) = ':'||?4",
                            params![turn, now, loc, variant],
                        )
                        .map_err(err)?;
                    if updated > 0 {
                        self.db
                            .execute("UPDATE memories SET at=?2, location_id=?3 WHERE turn=?1 AND kind LIKE 'turn.%'", params![turn, now, loc])
                            .map_err(err)?;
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
        let t =
            ["pair of ", "couple of ", "group of ", "band of ", "handful of ", "bunch of ", "few ", "several ", "some ", "two ", "three ", "four "]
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
        "guard",
        "guards",
        "pilot",
        "sailor",
        "merchant",
        "stranger",
        "woman",
        "man",
        "boy",
        "girl",
        "child",
        "soldier",
        "thug",
        "clerk",
        "keeper",
        "innkeeper",
        "priest",
        "beggar",
        "thief",
        "captain",
        "old",
        "young",
        "the",
        "a",
        "an",
        "weary",
        "burly",
        "hooded",
        "local",
        "fisherman",
        "fishmonger",
        "carter",
        "laborer",
        "deckhand",
        "watchman",
        "sergeant",
        "weathered",
        "grizzled",
        "scarred",
        "nervous",
        "tall",
        "short",
        "stout",
        "elderly",
        "drunk",
        "drunken",
        "masked",
        "armed",
        "big",
        "little",
        "senior",
        "junior",
        // Roles a scene is full of (the portraits beside the message box show only people of name).
        "dockhand",
        "patron",
        "barkeep",
        "bartender",
        "barmaid",
        "cook",
        "porter",
        "messenger",
        "farmer",
        "hunter",
        "blacksmith",
        "smith",
        "servant",
        "maid",
        "healer",
        "peddler",
        "vendor",
        "shopkeeper",
        "tavernkeeper",
        "ferryman",
        "boatman",
        "mercenary",
        "sellsword",
        "bandit",
        "pirate",
        "smuggler",
        "traveler",
        "traveller",
        "pilgrim",
        "monk",
        "nun",
        "acolyte",
        "fisherwoman",
        "fishwife",
        "fishermen",
        "worker",
        "labourer",
        "noble",
        "regular",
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
        let named =
            |w: &&str| w.split('-').all(|p| p.chars().next().is_some_and(char::is_uppercase)) && !NOT_A_NAME.contains(&w.to_lowercase().as_str());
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
        "outside",
        "inside",
        "door",
        "doorway",
        "corner",
        "room",
        "street",
        "road",
        "path",
        "alley",
        "back",
        "front",
        "upstairs",
        "downstairs",
        "hallway",
        "stairs",
        "away",
        "home",
        "there",
        "town",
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
            view.carrying
                .iter()
                .map(|c| (c.0, &c.1))
                .chain(view.items_here.iter().map(|c| (c.0, &c.1)))
                .find(|c| c.0 == id)
                .map(|c| title(c.1))
                .unwrap_or_else(|| "Something".into())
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
                    Delta::Go { to, place: named, .. } => {
                        format!("Walked to {}", to.and_then(place).or_else(|| named.as_deref().map(title)).unwrap_or_else(|| "Somewhere Else".into()))
                    }
                    Delta::Gain { who: w, item: name, item_id, .. } => {
                        let thing = item_id.map(item).unwrap_or_else(|| title(name));
                        if you(w) { format!("Picked Up {thing}") } else { format!("{} Took {thing}", who(w)) }
                    }
                    Delta::Lose { who: w, item_id, .. } => {
                        if you(w) {
                            format!("Lost {}", item(*item_id))
                        } else {
                            format!("{} Lost {}", who(w), item(*item_id))
                        }
                    }
                    Delta::Give { from, to, item_id, .. } => {
                        if you(from) {
                            format!("Gave {} to {}", item(*item_id), who(to))
                        } else {
                            format!("{} Gave {} to {}", who(from), item(*item_id), who(to))
                        }
                    }
                    Delta::Attitude { who: w, attitude, .. } => format!("{} Now Seems {}", who(w), title(attitude)),
                    Delta::Meet { name, hostile: true, .. } => format!("{} Appeared, Hostile", title(name)),
                    Delta::Meet { name, .. } => format!("Met {}", title(name)),
                    Delta::Learn { subject, id, .. } => match subject.as_str() {
                        "entity" => format!(
                            "Learned About {}",
                            view.people.iter().find(|p| p.0 == *id).map(|p| title(&p.1)).unwrap_or_else(|| "Someone".into())
                        ),
                        "location" => format!("Learned About {}", place(*id).unwrap_or_else(|| "a Place".into())),
                        _ => format!("Learned About {}", item(*id)),
                    },
                    Delta::Death { who: w, .. } => format!("{} Died", who(w)),
                    Delta::Revive { who: w, .. } => format!("{} Came Back", who(w)),
                    Delta::Heal { who: w, .. } => {
                        if you(w) {
                            "Wounds Healed".to_string()
                        } else {
                            format!("{} Healed", who(w))
                        }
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
            let near = self.hours_within(here, crate::world::map::Method::Walk, HOP_HOURS)?;
            Ok(self
                .places_in_town(town)?
                .into_iter()
                .filter(|(id, _, kind)| *id != here && !NOT_A_HOP.contains(&kind.as_str()) && near.contains_key(id))
                .map(|(id, name, _)| (id, name))
                .collect())
        }

        /// Minutes on foot from here to a spot, when it's a walk (under about 40 minutes).
        fn hop_minutes(&self, here: i64, to: i64) -> Result<Option<i64>> {
            let plan = self.plan_travel(here, to, crate::world::map::Method::Walk)?;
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
                let kind: Option<String> =
                    self.db.query_row("SELECT kind FROM locations WHERE id = ?1", params![id], |r| r.get(0)).optional().map_err(err)?;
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
                let (own, kinds) = crate::world::build::place_words(&name);
                let said = format!(" {} ", normalize(narration));
                let named = if own.is_empty() {
                    kinds.iter().any(|k| said.contains(&format!(" {k}")))
                } else {
                    own.iter().any(|w| said.contains(&format!(" {w}")))
                };
                if !named {
                    return Ok(Err(format!("the passage doesn't name {name}; if it names another place, give that as \"place\"")));
                }
                return spot(id);
            }
            let name = place.map(|p| p.trim().trim_matches(|c: char| !c.is_alphanumeric()).to_string()).unwrap_or_default();
            let plain = crate::world::build::simplify(&name);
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
            const GOING: [&str; 16] = [
                "walk",
                "go",
                "head",
                "return",
                "make my way",
                "step",
                "cross",
                "climb",
                "hurry",
                "run",
                "stroll",
                "wander",
                "march",
                "slip",
                "duck",
                "enter",
            ];
            let Some(going) = GOING.iter().filter_map(|c| crate::npc::words::first_at(words, c)).min() else { return Ok(None) };
            let mut best: Option<(usize, String)> = None;
            for (_, name) in self.hop_spots(here)? {
                let n = crate::npc::words::normalize(&name);
                let n = n.trim();
                let n = n.strip_prefix("the ").unwrap_or(n);
                if n.len() < 4 || n.split(' ').all(|w| NOT_A_PLACE.contains(&w)) {
                    continue;
                }
                if let Some(at) = crate::npc::words::last_at(words, n).filter(|at| *at > going)
                    && best.as_ref().is_none_or(|b| at > b.0)
                {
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
                let n = crate::npc::words::normalize(&name);
                let n = n.trim();
                let n = n.strip_prefix("the ").unwrap_or(n);
                if n.len() < 4 || n.split(' ').all(|w| NOT_A_PLACE.contains(&w)) {
                    continue;
                }
                if let Some(at) = crate::npc::words::last_at(words, n)
                    && best.as_ref().is_none_or(|b| at > b.0)
                {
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
                    self.learn("route", route, crate::world::fog::KNOWN)?;
                    (id, 4)
                }
            };
            if take_time {
                self.advance(minutes)?;
            }
            self.move_entity(player, to)?;
            self.learn("location", to, crate::world::fog::KNOWN)?;
            Ok(to)
        }
    }
}

pub(crate) mod scene_change {
    //! Reconcile an already completed change of scene in the player's own
    //! narration. Plans, quoted directions and contested travel still go through
    //! the referee. A temporary travel companion does not join the party.
    use crate::npc::{
        resolve::{Kind, Scene},
        speech, words,
    };
    use crate::world::{Result, World, err, fog::KNOWN};
    use regex::Regex;
    use rusqlite::{OptionalExtension, params};
    use std::sync::LazyLock;

    pub(crate) fn finished_meal(text: &str) -> bool {
        static MEAL: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
        r"(?im)(?:^|[.!?]\s+)\s*(?:(?:then|finally|afterwards) )?(?:i|we) (?:both )?(?:finish(?:ed)? (?:eating|(?:the|our|my) (?:food|meal|breakfast|lunch|dinner))|ate (?:the|our|my) (?:food|meal|breakfast|lunch|dinner))\s*(?:$|[.!]|as\b|and\b)"
    ).unwrap()
        });
        MEAL.is_match(&speech::without(text))
    }

    /// The player's words that say something happened. A sentence that plans, denies, wonders or
    /// remembers says nothing about where anyone is, but the ones around it still do: "We made it to
    /// the car. We couldn't keep our hands to ourselves."
    fn done(text: &str) -> String {
        static LONG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bnot (?:(?:too|very|so|that|much) )*(?:long|far|late|later|soon)\b").unwrap());
        let deed = speech::without(text).to_lowercase().replace('’', "'");
        deed.split_inclusive(['.', '!', '?', ';', '\n'])
            .map(|s| {
                // "…, not saying a word" only says how.
                let s = LONG.replace_all(s, "shortly").into_owned();
                s.split(", not ").next().unwrap_or("").to_string()
            })
            .filter(|s| {
                !s.contains('?')
                    && !s.contains("n't")
                    && !words::any(
                        s,
                        &[
                            "if",
                            "pretend",
                            "imagine",
                            "wish",
                            "unless",
                            "would",
                            "could",
                            "should",
                            "dream",
                            "never",
                            "not",
                            "remember",
                            "recall",
                            "yesterday",
                            "tomorrow",
                            "might",
                            "hope",
                            "before we",
                            "before i",
                            "want",
                            "plan",
                            "try",
                            "tries",
                            "tried",
                            "about to",
                            "going to",
                            "gonna",
                            "almost",
                            "nearly",
                            "wonder",
                            "until",
                            "without",
                            "used to",
                        ],
                    )
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Whether the player just got into a car, and does nothing with it yet that takes them away: a
    /// drive somewhere is a journey, and the engine's to run.
    fn into_car(deed: &str) -> bool {
        static CAR: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
        r"\b(?:we|i) (?P<first>[^.!?;\n]{1,60}? (?:and|then) )?(?:(?:both|all|eventually|finally|then|quickly|slowly|just|soon) )*",
        r"(?:ma(?:d|k)e it (?:in)?to|made it back to|g[eo]t (?:back )?in(?:to)?|climb(?:ed)? (?:back )?in(?:to)?|hop(?:ped)? in(?:to)?|slid(?:e)? in(?:to)?|jump(?:ed)? in(?:to)?|settled? in(?:to)?|sit in|sat in|are in|am in|were in|was in|are inside|am inside) ",
        r"(?:my|our|the|her|his|their) (?:car|truck|van|suv|jeep|taxi|cab)\b(?P<after>[^.!?;\n]*)"
    )).unwrap()
        });
        CAR.captures_iter(deed).any(|c| {
            let first = c.name("first").map_or("", |m| m.as_str());
            let after = c.name("after").map_or("", |m| m.as_str());
            let rest = &deed[c.get(0).map_or(0, |m| m.end() - after.len())..];
            // "I watch her stop and get in the car" is about her.
            !words::any(first, &["she", "he", "they", "her", "him", "them", "you", "who"])
                && ![
                    "park",
                    "lot",
                    "door",
                    "wash",
                    "key",
                    "keys",
                    "dealer",
                    "dealership",
                    "show",
                    "rental",
                    "trunk",
                    "boot",
                    "window",
                    "factory",
                    "chase",
                    "crash",
                    "accident",
                    "business",
                    "industry",
                    "trade",
                ]
                .contains(&after.trim_start().split(|c: char| !c.is_alphanumeric()).next().unwrap_or(""))
                && !words::any(after, &["beside", "outside", "parked next to", "locked out", "locked"])
                && !words::any(deed, &["door is locked", "car is locked"])
                && !words::any(
                    rest,
                    &[
                        "drive to",
                        "drove to",
                        "driving to",
                        "drive home",
                        "drove home",
                        "drive back",
                        "drove back",
                        "drive off",
                        "drove off",
                        "drive away",
                        "drove away",
                        "drive us",
                        "drove us",
                        "head to",
                        "headed to",
                        "head for",
                        "headed for",
                    ],
                )
        })
    }

    pub(crate) fn interior(text: &str, recent: &str, here: &str) -> Option<&'static str> {
        if speech::is_ooc(text) {
            return None;
        }
        let deed = done(text);
        let driving = words::any(here, &["car", "vehicle"]);
        if !driving && into_car(&deed) {
            return Some("Car interior");
        }
        if driving
            && words::any(
                &deed,
                &[
                    "drive ends",
                    "drive ended",
                    "drive is over",
                    "we arrive",
                    "we arrived",
                    "we get home",
                    "we got home",
                    "we pull up",
                    "we pulled up",
                    "we pull into",
                    "we pulled into",
                ],
            )
            && (words::any(
                &deed,
                &["my house", "my home", "my place", "my apartment", "our house", "our home", "arrive home", "arrived home", "get home", "got home"],
            ) || (words::any(&deed, &["house", "home", "apartment", "cabin", "cottage"])
                && words::affirms(recent, &["drive home", "driving home", "drove home", "coming home", "take her home", "take him home"])))
        {
            return Some("Outside home");
        }
        if here == "Outside home"
            && !words::any(&deed, &["garage", "shed", "car", "vehicle", "barn"])
            && words::any(
                &deed,
                &[
                    "we enter the house",
                    "we enter my home",
                    "we enter the home",
                    "we go inside",
                    "we went inside",
                    "door shut behind us",
                    "door shuts behind us",
                    "door closes behind us",
                    "door closed behind us",
                    "we step inside",
                    "i go inside",
                    "i step inside",
                    "i carry her inside",
                    "i carry him inside",
                ],
            )
        {
            return Some("Home interior");
        }
        None
    }

    /// Whether the story has been in a restaurant while the world still has the player somewhere else
    /// (saves from before the engine followed a scene). `recent` is the last stretch of the story,
    /// and `place` everything the world says about where they are.
    pub(crate) fn eating_out(text: &str, recent: &str, place: &str) -> bool {
        const ROOM: [&str; 6] = ["restaurant", "diner", "bistro", "dining room", "dining area", "steakhouse"];
        const STAFF: [&str; 4] = ["waiter", "waitress", "menu", "booth"];
        if speech::is_ooc(text) || !words::any(recent, &ROOM) || !words::any(recent, &STAFF)
        // Somewhere people eat, or a place the story names as where they are: nothing to repair.
        || words::any(place, &ROOM) || words::any(place, &STAFF)
        || words::any(place, &["tavern", "inn", "pub", "bar", "cafe", "café", "canteen", "cafeteria", "cantina", "kitchen", "home", "house", "hotel", "food", "meal", "eatery", "grill", "table", "car", "vehicle"])
        {
            return false;
        }
        let name = place.lines().next().unwrap_or("").trim();
        if !name.is_empty() && words::any(recent, &[name]) {
            return false;
        }
        // Already on the way out.
        let deed = done(text);
        if words::any(
            &format!("{recent}\n{deed}"),
            &[
                "leave the restaurant",
                "left the restaurant",
                "leaving the restaurant",
                "leave the diner",
                "left the diner",
                "out of the restaurant",
                "outside the restaurant",
                "we leave",
                "we left",
                "sidewalk",
            ],
        ) {
            return false;
        }
        words::any(
            &deed,
            &[
                "we eat",
                "we ate",
                "we are eating",
                "i eat",
                "our meal",
                "her meal",
                "his meal",
                "my meal",
                "our food",
                "her food",
                "his food",
                "my food",
                "my plate",
                "finish the food",
                "finished the food",
                "food is brought",
                "food arrives",
                "food comes",
                "the waiter",
                "the waitress",
                "the checkbook",
                "the menu",
            ],
        )
    }

    // An explicit, completed indoor arrival can disambiguate a move that the
    // interpreter attached to a familiar exit instead. Do not infer a trip from
    // a destination mentioned in speech, an intended trip or a room's door.
    pub(crate) fn completed_room(text: &str) -> Option<String> {
        static ENTRY: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
        r"(?m)(?:^|[.!?;]\s*|\n)\s*(?:then )?(?:i|we) (?:finally |both )?",
        r"(?:(?:enter(?:ed)?|step(?:ped)? into|walk(?:ed)? into) (?:the |a )?(?<room>(?:[\pL-]+ ){0,3}(?:elevator|lift|lab|laboratory|room|chamber|office|hallway|corridor))",
        r"|reach(?:ed)? (?:the )?(?<lift>elevator|lift) (?:as |and )(?:[^.!?;\n]{0,64} )?step(?:ped)? in)",
        r"(?:[.!;,\n]| as | where | and (?:i|we) |$)"
    )).unwrap()
        });
        if speech::is_ooc(text) {
            return None;
        }
        let deed = done(text);
        let cap = ENTRY.captures_iter(&deed).last()?;
        let room = cap.name("room").or_else(|| cap.name("lift"))?.as_str();
        if room.split_whitespace().any(|w| matches!(w, "and" | "or" | "to" | "from" | "a" | "the" | "into" | "past" | "through" | "of")) {
            return None;
        }
        let tail = &deed[cap.get(0)?.end()..];
        if words::any(tail, &["leave", "left", "head to", "go to", "step out", "get out", "walk out", "exit", "turn back"]) {
            return None;
        }
        Some(capitalized(room.split_whitespace()))
    }

    /// A room as somebody says it: what sets it apart ("mineral"), and what kind of room it is.
    /// "Her", "the next" or "the dark" room is only a room.
    fn room_words(name: &str) -> (Vec<String>, String) {
        const VAGUE: &[&str] = &[
            "my",
            "our",
            "your",
            "her",
            "his",
            "their",
            "its",
            "this",
            "that",
            "next",
            "other",
            "another",
            "same",
            "last",
            "first",
            "second",
            "third",
            "nearest",
            "opposite",
            "adjoining",
            "adjacent",
            "whole",
            "entire",
            "small",
            "little",
            "tiny",
            "big",
            "large",
            "huge",
            "vast",
            "long",
            "narrow",
            "wide",
            "dark",
            "dim",
            "darkened",
            "bright",
            "lit",
            "empty",
            "quiet",
            "silent",
            "cold",
            "warm",
            "cool",
            "hot",
            "old",
            "new",
            "dusty",
            "clean",
            "sterile",
            "open",
            "strange",
            "familiar",
            "the",
            "a",
            "an",
        ];
        let mut words: Vec<String> = crate::world::build::simplify(name).split_whitespace().map(String::from).collect();
        let kind = words.pop().unwrap_or_default();
        words.retain(|w| !VAGUE.contains(&w.as_str()) && !w.ends_with("ly"));
        (words, kind)
    }

    /// Whether `place` can be the room the player means by `room`: "the hallway" is the Main
    /// Corridor when that's where the way leads, "the mineral lab" is Mineral Laboratory B.
    pub(crate) fn may_mean(room: &str, place: &str) -> bool {
        let (apart, kind) = room_words(room);
        let place = crate::world::build::simplify(place);
        let has = |list: &[&str]| place.split(' ').any(|w| list.contains(&w));
        let fits = match kind.as_str() {
            "room" => true,
            "chamber" => has(&["chamber", "chambers", "room"]),
            "hallway" | "corridor" => has(&["hallway", "corridor", "hall", "passage", "passageway", "walkway"]),
            "lab" | "laboratory" => has(&["lab", "labs", "laboratory", "laboratories"]),
            "elevator" | "lift" => has(&["elevator", "elevators", "lift", "lifts"]),
            k => has(&[k]),
        };
        fits && apart.iter().all(|w| place.split(' ').any(|p| p == w || p.strip_suffix('s') == Some(w)))
    }

    pub(crate) fn respect_arrival(intent: &mut crate::npc::resolve::Intent, scene: &Scene) {
        if scene.in_combat
            || scene.speech_only
            || intent.ooc
            || intent.goes != "leaves"
            || (!intent.actions.iter().any(|a| a.kind == "move") && intent.travel.is_none())
        {
            return;
        }
        let Some(name) = completed_room(&intent.words) else { return };
        if scene.here.as_ref().is_some_and(|(_, here)| may_mean(&name, here)) {
            return;
        }
        // The interpreter saw the ways out and the places known here. Where it read them to a place
        // the player's words fit, it's that place, by its own name.
        let known = |id: Option<i64>| {
            id.and_then(|t| scene.thing(t)).filter(|x| matches!(x.kind, Kind::Exit | Kind::Place)).is_some_and(|x| may_mean(&name, &x.name))
        };
        if intent.actions.iter().any(|a| a.kind == "move" && known(a.target))
            || intent.travel.as_ref().is_some_and(|t| known(t.to) || t.to.is_none() && may_mean(&name, &t.to_name))
        {
            return;
        }
        let mut fits = scene.things.iter().filter(|x| matches!(x.kind, Kind::Exit | Kind::Place) && may_mean(&name, &x.name));
        let (apart, kind) = room_words(&name);
        let to = match (fits.next(), fits.next()) {
            // Anything is "the room".
            _ if apart.is_empty() && kind == "room" => return,
            (Some(one), None) => Some(one.local),
            // Two could be meant, or it's a bare "the hallway" that nothing here is: the
            // interpreter's reading stands. A lift is the one room a building has without saying.
            (Some(_), Some(_)) => return,
            (None, _) if apart.is_empty() && !matches!(kind.as_str(), "elevator" | "lift") => return,
            (None, _) => None,
        };
        // Only what sets the room apart goes into the name of a new one: "the dark mineral room".
        let name = capitalized(apart.iter().map(String::as_str).chain([kind.as_str()]));
        // Keep real intermediate steps when explicitly named. A guessed exit
        // out of a lift is not a second, unrelated destination.
        let deed = speech::without(&intent.words);
        intent.actions.retain(|a| {
            a.kind != "move" || a.target.and_then(|t| scene.thing(t)).is_some_and(|x| x.kind == Kind::Exit && words::mentions(&deed, &x.name))
        });
        intent.travel = Some(crate::npc::resolve::Travel { to, to_name: name, method: "walk".into(), place: None });
    }

    fn capitalized<'a>(words: impl Iterator<Item = &'a str>) -> String {
        words
            .map(|w| {
                let mut c = w.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    impl Scene {
        pub(crate) fn accompanying(&self, text: &str, focus: Option<&str>) -> Vec<i64> {
            // Someone who stays is said to, or isn't the one going: "without her", "she doesn't come".
            // "Not too long later" and "we couldn't keep our hands off each other" say neither.
            static STAYS: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(
            r" (?:(?:not|never|refuses to|[a-z]+n't) (?:\w+ )?(?:come|comes|coming|follow|follows|following|join|joins|joining|leave|leaving|go|going|with)|without (?:her|him|them|\w+ing (?:her|him|them))|(?:leave|leaves|leaving|left) (?:her|him|them)|(?:she|he|they) (?:stays?|stayed|waits?|waited|remains?|remained)) "
        ).unwrap()
            });
            let deed = words::normalize(&speech::without(text));
            if words::any(&deed, &["alone", "stay behind", "stays behind", "wait here", "leave behind", "stayed behind", "left behind", "instead"])
                || STAYS.is_match(&deed)
                || self.things.iter().filter(|t| t.kind == Kind::Person).any(|t| {
                    [format!("without {}", t.name), format!("leave {}", t.name), format!("left {}", t.name), format!("{} stays", t.name)]
                        .iter()
                        .any(|s| words::any(&deed, &[s]))
                })
            {
                return Vec::new();
            }
            let people: Vec<_> = self.things.iter().filter(|t| t.kind == Kind::Person).collect();
            let mut ids = Vec::new();
            for t in &people {
                let name = words::normalize(&t.name);
                let n = name.trim();
                if people.iter().filter(|p| p.name.eq_ignore_ascii_case(&t.name)).count() != 1 {
                    continue;
                }
                let traveling_together = deed.contains(&format!(" with {n} "))
                    && !["talk", "speak", "argue", "dance", "chat", "eat", "stay", "disagree", "meet"]
                        .iter()
                        .any(|v| deed.contains(&format!(" {v} with {n} ")));
                if traveling_together
                    || [
                        format!(" {n} and i "),
                        format!(" i and {n} "),
                        format!(" {n} follows me "),
                        format!(" {n} comes with me "),
                        format!(" {n} joins me "),
                    ]
                    .iter()
                    .any(|s| deed.contains(s))
                {
                    ids.push(t.id);
                }
            }
            if ids.is_empty()
                && (deed.contains(" we ")
                    || deed.contains(" behind us ")
                    || (self.here.as_ref().is_some_and(|(_, h)| h == "Car interior")
                        && words::any(&deed, &["help her out", "help him out", "help them out", "helping", "carry her", "carry him"])))
            {
                let mut candidates = people.iter().filter(|t| focus.is_some_and(|f| t.name.eq_ignore_ascii_case(f)));
                if let Some(person) = candidates.next()
                    && candidates.next().is_none()
                    && !words::any(&deed, &["we discuss", "we talk", "we spoke", "we agree", "we plan"])
                    && !people.iter().any(|p| p.id != person.id && words::any(&deed, &[&p.name]))
                {
                    ids.push(person.id);
                }
            }
            ids
        }
    }

    impl World {
        pub(crate) fn follow_scene(&self, from: i64, to: i64, companions: &[i64]) -> Result<()> {
            for &id in companions {
                // An explicit party order to wait or take an errand takes precedence.
                self.db
                    .execute(
                        "UPDATE entities SET location_id=?1 WHERE id=?2 AND location_id=?3
                AND kind='npc' AND alive=1 AND health>5 AND NOT EXISTS
                (SELECT 1 FROM party WHERE entity_id=?2 AND status<>'with')",
                        params![to, id, from],
                    )
                    .map_err(err)?;
            }
            Ok(())
        }

        pub(crate) fn enter_interior(&self, player: i64, from: i64, name: &str, companions: &[i64]) -> Result<()> {
            let tx = self.tx()?;
            if self.entity_location(player)? != Some(from) {
                return Err("The scene changed during travel".into());
            }
            // Arrival moves a generated vehicle's parking spot. Do not turn
            // the old and new stops into two ends of a permanent door.
            let arrived = name == "Outside home";
            let parent = (!arrived).then_some(from);
            let known = self
                .db
                .query_row(
                    "SELECT id FROM locations WHERE parent_id IS ?1 AND origin='scene' AND name=?2 ORDER BY id LIMIT 1",
                    params![parent, name],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .map_err(err)?;
            let dest = match known {
                Some(id) => id,
                None => self.add_location(parent, if arrived { "landmark" } else { "room" }, name, 0, "scene")?,
            };
            let car = arrived
                && self
                    .db
                    .query_row("SELECT origin='scene' AND name='Car interior' FROM locations WHERE id=?1", [from], |row| row.get::<_, bool>(0))
                    .map_err(err)?;
            if car {
                self.db
                    .execute(
                        "UPDATE routes SET blocked=1 WHERE terrain='door' AND blocked=0 AND
                ((a=?1 AND b<>?2) OR (b=?1 AND a<>?2))",
                        params![from, dest],
                    )
                    .map_err(err)?;
                self.db.execute("UPDATE locations SET parent_id=?1 WHERE id=?2", params![dest, from]).map_err(err)?;
            }
            if !arrived || car {
                let path = self.add_route(from, dest, "door", 0.01, 0)?;
                self.learn("route", path, KNOWN)?;
            }
            self.move_entity(player, dest)?;
            self.bring_party(player)?;
            self.follow_scene(from, dest, companions)?;
            self.enter(&mut crate::npc::referee::Referee::new(), dest, self.eye(player)?, false)?;
            tx.commit().map_err(err)
        }
    }
}

// endregion

// region: World updates and synchronization

mod turns {
    use crate::narration::*;

    /// Memory passages a turn can bring back, and how much text they may add in all.
    const MAX_MEMORIES: usize = 3;
    const MEMORY_NOTE_CHARS: usize = 1800;
    /// Codex entries a turn can bring in by meaning, on top of every exact keyword hit.
    const MAX_CODEX_BY_MEANING: usize = 2;

    const ANCHORS: [&str; 8] = [
        "The weather was mild and nothing much happened.",
        "Someone walked down the street.",
        "It was an ordinary day.",
        "A person said something and then left.",
        "There was a room with a table and a chair.",
        "Time passed quietly.",
        "People went about their business.",
        "The character looked around.",
    ];
    static ANCHOR_VECS: StdMutex<Option<Vec<Vec<f32>>>> = StdMutex::new(None);
    /// Stories whose Codex is being embedded right now, so two prewarms don't do it twice.
    static CODEX_INDEXING: StdMutex<Option<std::collections::HashSet<String>>> = StdMutex::new(None);

    /// True when a search result is worth putting in front of the narrator.
    fn relevant(sim: Option<f32>, keyword: bool, base: Option<f32>) -> bool {
        match (sim, base) {
            (Some(s), Some(b)) => s - b >= MEANING_MARGIN || (keyword && s - b >= KEYWORD_MARGIN),
            _ => false,
        }
    }

    /// For a direct question, allow a single near-threshold paraphrase if it stands
    /// apart from the rest of the campaign. Avoid relaxing the global cutoff for
    /// ordinary actions or for several equally plausible guesses.
    fn distinct_answer(question: &str, hits: &[memory::Hit], base: Option<f32>) -> Option<i64> {
        let first = question.trim_start_matches(|c: char| !c.is_alphanumeric()).split_whitespace().next()?.to_lowercase();
        if !matches!(first.as_str(), "who" | "which" | "where" | "when" | "what") {
            return None;
        }
        let base = base?;
        let mut scores: Vec<_> = hits.iter().filter_map(|h| h.sim.map(|s| (s, h.id))).collect();
        if scores.len() < 10 {
            return None;
        }
        scores.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let (best, id) = scores[0];
        (best >= base - 0.020 && best - scores[1].0 >= 0.020).then_some(id)
    }

    /// The most sheets `sheets` holds before it starts over.
    const SHEETS_MAX: usize = 16;
    /// How long an introduction stays on screen before the work that doesn't depend on the player's
    /// answer begins (read_ahead). Flipping through a card's introductions starts nothing.
    const SETTLED: Duration = Duration::from_millis(5000);

    /// The place a story opens in, as the Cartographer has it so far.
    struct Opening {
        start: build::StartIn,
        /// The request it answers, and the answer its details carry on from.
        ask: String,
        answer: String,
        /// Its details are in it already.
        whole: bool,
    }

    /// An opening's details still to come (Ai::finish_opening), in the world's meta under BLANKS.
    #[derive(Serialize, serde::Deserialize)]
    struct Unfinished {
        /// The opening's request without its unchanging start, and its answer.
        ask: String,
        answer: String,
        blanks: build::Blanks,
    }

    const BLANKS: &str = "opening_blanks";

    /// How long the opening place keeps being written once the player does something, before the turn
    /// says whether it wants it. The turn gets there in milliseconds.
    const CLAIM_WAIT: Duration = Duration::from_millis(1500);

    /// Whether two versions of an opening have the same people under the same names, so an answer
    /// written for one still reads true for the other.
    fn same_people(a: &build::StartIn, b: &build::StartIn) -> bool {
        a.people.iter().map(|p| &p.name).eq(b.people.iter().map(|p| &p.name))
    }

    impl Ai {
        /* World and memory */

        /// The story's world database, opened on first use. A deleted story stays deleted: opening
        /// its database would bring the file right back.
        pub(in crate::narration) fn world(&self, chat: &str) -> Result<Arc<StdMutex<World>>, String> {
            if lock(&self.dead).contains(chat) {
                return Err("the story is in the bin, or is being brought back from a backup".into());
            }
            let mut map = lock(&self.worlds);
            if let Some(w) = map.get(chat) {
                return Ok(w.clone());
            }
            let id: String = chat.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            let world = World::open(&self.paths.world_db(&id))?;
            if let Ok(meta) = fs::metadata(&self.paths.embed_model) {
                let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
                let file = crate::setup::memory_name(&self.paths.embed_model);
                world.use_encoder(&format!("retrieval-v1:{file}:{}:{modified}", meta.len()))?;
            }
            let w = Arc::new(StdMutex::new(world));
            map.insert(chat.to_string(), w.clone());
            Ok(w)
        }

        /// Makes a new save with `make`. One that fails partway leaves nothing behind.
        pub(in crate::narration) fn new_save(&self, chat: &str, make: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
            let made = make();
            if made.is_err() {
                lock(&self.worlds).remove(chat);
                lock(&self.stories).remove(chat);
                let _ = fs::remove_dir_all(self.paths.story_dir(chat));
            }
            made
        }

        /// `replot`: whether its hidden plot changes on the way (World::enter_setting).
        pub(in crate::narration) fn copy_story(&self, from: &str, to: &str, replot: bool) -> Result<(), String> {
            // A story never opened (a chat log from another app) has no world yet. It gets one, in
            // the setting, when it's played.
            if self.paths.world_db(from).exists() {
                let old = self.world(from)?;
                lock(&old).fork(&self.paths.world_db(to))?;
                let new = self.world(to)?;
                lock(&new).enter_setting(replot)?;
            }
            lock(&self.stories).copy(from, to);
            Ok(())
        }

        pub(in crate::narration) fn fate(&self, chat: &str) -> Result<Fate, String> {
            let world = self.world(chat)?;
            let w = lock(&world);
            w.fate()
        }

        /// The fate with who of the story's cast is away (World::away_of) and who else who matters is
        /// here (World::people_here), for the play screen's portraits. Never fails: with no world to
        /// ask, nobody is away and nobody else is here.
        pub(in crate::narration) fn with_away(&self, s: &StoryIn, fate: Fate) -> Fate {
            self.away_among(&s.chat_id, cast_names(s).as_deref(), fate)
        }

        /// with_away for a story already handed on: its chat and cast_names.
        pub(in crate::narration) fn away_among(&self, chat: &str, names: Option<&[String]>, mut fate: Fate) -> Fate {
            let Some(names) = names else { return fate };
            let (away, here) = match self.world(chat) {
                Ok(w) => {
                    let w = lock(&w);
                    let away = w.away_of(names).unwrap_or_else(|e| {
                        eprintln!("[ai] couldn't tell who of the cast is away: {e}");
                        Vec::new()
                    });
                    // The cast are there already; anyone else who matters and is here joins them.
                    let here: Vec<String> = w
                        .people_here()
                        .unwrap_or_else(|e| {
                            eprintln!("[ai] couldn't tell who is here: {e}");
                            Vec::new()
                        })
                        .into_iter()
                        .filter(|n| !names.iter().any(|c| crate::npc::party::same_person(n, c)))
                        .collect();
                    (away, here)
                }
                Err(_) => (Vec::new(), Vec::new()),
            };
            fate.away = Some(away);
            fate.here = Some(here);
            fate
        }

        /// Brings the world in line with the messages on screen: undoes deleted turns, stashes the
        /// version being rerolled, swaps versions when the player cycles, forgets deleted memories.
        /// Only call while holding the narrator slot lock.
        pub(in crate::narration) fn sync_world(&self, s: &StoryIn) -> Result<Fate, String> {
            let world = self.world(&s.chat_id)?;
            let mut w = lock(&world);
            let live: Vec<Live> = s
                .history
                .iter()
                .map(|m| Live { id: m.id.clone(), variant: if m.role == "narrator" { story::variant(&m.text) } else { String::new() } })
                .collect();
            let report = w.sync_as(&live, s.reroll_of.as_deref(), s.reworded.as_deref())?;
            w.card_meters(&s.meters)?;
            // Only an explicit pause may skip history. A missing or failed first
            // reading must start at the beginning, even if many turns superseded it.
            if (!s.systems.world || !s.systems.archivist)
                && let Some(reply) = s.history.last().filter(|m| m.role == "narrator")
            {
                let mark = format!("{}:{}", reply.id, story::variant(&reply.text));
                if w.meta("threads_upto")?.as_deref() != Some(&mark) {
                    w.set_meta("threads_upto", &mark)?;
                }
            }
            // Reconcile passages against the live transcript in sync_memory. Undo can
            // include still-visible turns later in the journal than the removed one.
            if report.reworded {
                eprintln!("[ai] world sync: the newest reply was reworded, what happened stays");
            }
            if !report.undone.is_empty() || !report.stashed.is_empty() || !report.restored.is_empty() {
                eprintln!("[ai] world sync: undid {}, stashed {}, restored {}", report.undone.len(), report.stashed.len(), report.restored.len());
            }
            let fate = w.fate()?;
            drop(w);
            if let Some(last) = s.history.last().filter(|m| m.role == "player") {
                let mut st = lock(&self.stories);
                let state = st.get(&s.chat_id);
                let prefix = format!("{}:", last.id);
                let key = note_key(last);
                state.notes.retain(|k, _| !k.starts_with(&prefix) || k == &key);
                drop(st);
                self.sync_memory(s)?;
            }
            Ok(fate)
        }

        /// Reconcile both halves of every exchange before recall, even when the embedder
        /// is unavailable. Only changed turns need cleaning, splitting and SQLite writes.
        pub(in crate::narration) fn sync_memory(&self, s: &StoryIn) -> Result<(), String> {
            let name = compose::clean(&s.player.name);
            let mut sources = Vec::new();
            let mut pairs = Vec::new();
            for (i, reply) in s.history.iter().enumerate() {
                if reply.role != "narrator" || reply.afterword || output::planning(&reply.text) {
                    continue;
                }
                let player = i.checked_sub(1).map(|j| &s.history[j]).filter(|m| m.role == "player");
                if player.is_some_and(|m| m.afterword || speech::is_ooc(&m.text)) {
                    continue;
                }
                let player = player.filter(|m| !m.text.trim().is_empty());
                // Re-index only sensitive legacy passages. The original text still
                // determines edit identity, even when two whispers look alike in public.
                let private = speech::private_exchange(&reply.text) || player.is_some_and(|m| speech::private_exchange(&m.text));
                let skip = player
                    .is_some_and(|m| m.text.lines().any(|line| line.trim_start().get(..10).is_some_and(|p| p.eq_ignore_ascii_case("time skip "))));
                let format = if output::without_intro(&reply.text) != reply.text {
                    4
                } else if skip {
                    3
                } else if private {
                    2
                } else {
                    1
                };
                let revision = format!("{format}:{}:{}", player.map(|m| story::variant(&m.text)).unwrap_or_default(), story::variant(&reply.text));
                // The newest reply is stamped with the story's time as it stands, and so is one the
                // player answered before it was ever indexed: nothing has moved the clock since.
                let newest = i + 1 == s.history.len() || (i + 2 == s.history.len() && s.history[i + 1].role == "player");
                let latest = newest && s.reworded.as_deref() != Some(reply.id.as_str());
                sources.push(memory::Source { turn: &reply.id, revision, latest });
                pairs.push((player, i));
            }
            let world = self.world(&s.chat_id)?;
            let told = |word: &str| {
                s.history
                    .iter()
                    .map(|m| &m.text)
                    .chain(s.cards().map(|c| &c.description))
                    .chain([&s.player.description])
                    .any(|t| t.to_lowercase().contains(word))
            };
            lock(&world).mend_items(told)?.iter().for_each(|n| eprintln!("[world] {}: {n}", s.chat_id));
            let changed = lock(&world).sync_passages(&sources, |i| {
                let (player, j) = pairs[i];
                let clean = |k: usize| compose::clean(&privacy::shared_text(&s.history, k));
                let text = player.map(|_| clean(j - 1)).map(|s| {
                    s.lines().filter(|line| !line.trim_start().to_ascii_lowercase().starts_with("time skip ")).collect::<Vec<_>>().join("\n")
                });
                memory::passages(text.as_deref().map(|t| (name.as_str(), t)), &clean(j))
            })?;
            if !changed.is_empty() {
                let mut st = lock(&self.stories);
                st.get(&s.chat_id).invalidate_memories(&changed);
                st.save(&s.chat_id);
            }
            Ok(())
        }

        /// Only fill missing vectors. The row and text must still match when inference ends.
        pub(in crate::narration) async fn embed_pending(&self, chat: &str, seq: u64) -> Result<(), String> {
            if self.engine.embedder.is_offline() || !self.is_current(chat, seq) {
                return Ok(());
            }
            let world = self.world(chat)?;
            while self.is_current(chat, seq) {
                let pending = retry_busy(|| lock(&world).pending_passages(EMBED_BATCH)).await?;
                if pending.is_empty() {
                    break;
                }
                let texts: Vec<_> = pending.iter().map(|(_, t)| t.clone()).collect();
                let vectors = retry3("memory embedding", || self.embed(&texts, false)).await?;
                for ((id, text), v) in pending.iter().zip(vectors) {
                    retry_busy(|| lock(&world).set_memory_vector(*id, text, &v)).await?;
                }
            }
            if self.is_current(chat, seq) {
                let pending = lock(&world).pending_personal(EMBED_BATCH)?;
                if !pending.is_empty() {
                    let texts = pending.iter().map(|(_, text)| text.clone()).collect::<Vec<_>>();
                    let vectors = self.embed(&texts, false).await?;
                    if self.is_current(chat, seq) {
                        let w = lock(&world);
                        let tx = w.tx()?;
                        for ((id, text), vec) in pending.iter().zip(vectors) {
                            w.index_personal(*id, text, &vec)?;
                        }
                        tx.commit().map_err(crate::world::err)?;
                    }
                }
            }
            Ok(())
        }

        /// Keeps the story's Codex index in step with the card's entries and embeds what's new or
        /// edited (keywords as the title, the description as the text), a small batch at a time.
        /// Until an entry is embedded it can still fire by keyword.
        pub(in crate::narration) async fn index_codex(&self, s: &StoryIn) -> Result<(), String> {
            // Online Only has no embedder: Codex entries fire by their keywords alone.
            if self.engine.embedder.is_offline() {
                return Ok(());
            }
            if s.codex.is_empty() && !lock(&self.worlds).contains_key(&s.chat_id) {
                return Ok(());
            }
            {
                let mut busy = lock(&CODEX_INDEXING);
                if !busy.get_or_insert_with(Default::default).insert(s.chat_id.clone()) {
                    return Ok(());
                }
            }
            let result = async {
                let entries = codex_rows(s);
                let world = self.world(&s.chat_id)?;
                let mut stored = 0;
                loop {
                    let pending = retry_busy(|| lock(&world).sync_codex(&entries, EMBED_BATCH)).await?;
                    if pending.is_empty() {
                        break;
                    }
                    let docs: Vec<(String, String)> = pending.iter().map(|p| (p.keywords.clone(), p.description.clone())).collect();
                    let vecs = retry3("codex embedding", || self.embed_docs(&docs)).await?;
                    let n = retry_busy(|| {
                        let w = lock(&world);
                        let mut n = 0;
                        for (p, v) in pending.iter().zip(&vecs) {
                            if w.set_codex_vector(p, v)? {
                                n += 1;
                            }
                        }
                        Ok(n)
                    })
                    .await?;
                    stored += n;
                    if n == 0 {
                        break; // all of them changed meanwhile; the next pass picks them up
                    }
                }
                if stored > 0 {
                    eprintln!("[ai] codex indexed {stored} entr{}", if stored == 1 { "y" } else { "ies" });
                }
                Ok(())
            }
            .await;
            if let Some(busy) = lock(&CODEX_INDEXING).as_mut() {
                busy.remove(&s.chat_id);
            }
            result
        }

        /// The newest player turn's search vector, when it still needs a GM note. Runs alongside the
        /// interpreter (the embedder is on the CPU, the interpreter on the GPU), so it costs no wait.
        pub(in crate::narration) async fn turn_query(&self, s: &StoryIn) -> Query {
            let Some(last) = s.history.last().filter(|m| m.role == "player" && !m.afterword && !m.text.trim().is_empty()) else {
                return Query::default();
            };
            if lock(&self.stories).get(&s.chat_id).notes.get(&note_key(last)).is_some_and(|n| !n.refresh_memory) {
                return Query::default();
            }
            // Online Only: keywords only, every turn.
            if self.engine.embedder.is_offline() {
                return Query::default();
            }
            let personal = s.systems.world
                && s.systems.performer
                && speech::dialogue_question(&last.text)
                && !speech::confided(&last.text)
                && !speech::written_exchange(&last.text)
                && self.world(&s.chat_id).is_ok_and(|w| {
                    let w = lock(&w);
                    w.question_speaker(&last.text, &last.cue).ok().flatten().is_some()
                        && w.db.query_row("SELECT EXISTS(SELECT 1 FROM personal_vectors)", [], |r| r.get::<_, bool>(0)).unwrap_or(false)
                });
            if !personal && s.systems.world && s.systems.performer && (speech::dialogue_question(&last.text) || speech::confided(&last.text)) {
                // Nobody's global transcript can answer for them. Only a mixed
                // scene might still use a semantic lore search.
                if s.codex.is_empty()
                    || (last.nudge.is_empty()
                        && s.kept.is_empty()
                        && self.world(&s.chat_id).is_ok_and(|w| lock(&w).question_speaker(&last.text, &last.cue).ok().flatten().is_some()))
                {
                    return Query::default();
                }
            }
            let started = std::time::Instant::now();
            let text = if personal { last.text.clone() } else { query_text(s) };
            let vec = match self.embed(std::slice::from_ref(&text), true).await {
                Ok(mut v) => v.pop(),
                Err(e) => {
                    eprintln!("[ai] search embedding failed, keywords only this turn: {e}");
                    return Query::default();
                }
            };
            let base = match &vec {
                Some(v) => self.baseline(v).await,
                None => None,
            };
            eprintln!("[ai] search embedding {}ms", started.elapsed().as_millis());
            Query { vec, base }
        }

        /// How close the query sits to plain, empty story lines (see ANCHORS).
        pub(in crate::narration) async fn baseline(&self, q: &[f32]) -> Option<f32> {
            let cached = lock(&ANCHOR_VECS).clone();
            let anchors = match cached {
                Some(a) => a,
                None => {
                    let texts: Vec<String> = ANCHORS.iter().map(|t| t.to_string()).collect();
                    let a = self.embed(&texts, false).await.ok()?;
                    *lock(&ANCHOR_VECS) = Some(a.clone());
                    a
                }
            };
            anchors.iter().map(|a| memory::cosine(q, a)).reduce(f32::max)
        }

        /// Runs the newest turn's searches and keeps only what's relevant: Codex entries that match
        /// by meaning (exact keyword hits are added by the note whatever happens here) and memory
        /// passages from before the window. Without a search vector (the embedder is down), memory
        /// falls back to the player's words and the interpreter's terms. Never fails the turn.
        pub(in crate::narration) fn recall_for(&self, s: &StoryIn, start: usize, terms: &[String], q: &Query) -> story::Recalled {
            let mut found = story::Recalled::default();
            let Some(last) = s.history.len().checked_sub(1) else { return found };
            let (codex_seen, memories_seen) = {
                let mut st = lock(&self.stories);
                story::in_view(s, st.get(&s.chat_id), start, last)
            };
            let Ok(world) = self.world(&s.chat_id) else { return found };
            let w = lock(&world);
            let scan = story::scan_text(s, last);
            if !s.codex.is_empty() {
                // Keeps the keyword index current even before new entries are embedded.
                if let Err(e) = w.sync_codex(&codex_rows(s), 0) {
                    eprintln!("[ai] codex sync failed: {e}");
                }
                if q.vec.is_some() {
                    match w.search_codex(&scan, q.vec.as_deref(), 12) {
                        Ok(hits) => {
                            found.codex = hits
                                .into_iter()
                                .filter(|h| relevant(h.sim, h.keyword, q.base) && !codex_seen.contains(&h.entry))
                                .take(MAX_CODEX_BY_MEANING)
                                .map(|h| h.entry)
                                .collect()
                        }
                        Err(e) => eprintln!("[ai] codex search failed: {e}"),
                    }
                }
            }
            // In a directed exchange use only that listener's personal retrieval, even
            // if a global passage is a much closer semantic match. In company, only what
            // happened in the open can come back: whoever was there knows it too.
            let company = s.systems.world && s.systems.performer && w.shared_scene().unwrap_or(true);
            if s.systems.world && s.systems.performer {
                let text = &s.history[last].text;
                let focused = w.focus_listener(text, &s.history[last].cue).is_ok_and(|id| id.is_some());
                if speech::confided(text)
                    || (speech::dialogue_question(text) && focused)
                    || (!company && (focused || speech::dialogue_question(text)))
                {
                    return found;
                }
            }

            let visible: std::collections::HashSet<String> = s.history[start.min(last)..].iter().map(|m| m.id.clone()).collect();
            let words = format!("{}\n{}", terms.join(" "), s.history[last].text);
            let limit = if q.vec.is_some() { MAX_MEMORIES } else { 2 };
            match w.recall_unseen(&words, q.vec.as_deref(), 40, &visible, &memories_seen) {
                Ok(hits) => {
                    if hits.is_empty() {
                        return found;
                    }
                    let positions: std::collections::HashMap<_, _> = s.history.iter().enumerate().map(|(i, m)| (m.id.as_str(), i)).collect();
                    let shared = |turn: &str| positions.get(turn).is_some_and(|&i| privacy::open(&s.history, i));
                    let answer = distinct_answer(&s.history[last].text, &hits, q.base);
                    let mut picked = Vec::new();
                    let mut chars = 0;
                    for h in hits {
                        let key = format!("{}/{}", h.turn, h.kind);
                        let ok = if h.sim.is_some() && q.base.is_some() { relevant(h.sim, h.keyword, q.base) } else { h.keyword };
                        if (!ok && answer != Some(h.id)) || memories_seen.contains(&key) || chars + h.text.len() > MEMORY_NOTE_CHARS {
                            continue;
                        }
                        if picked.iter().any(|(_, previous): &(String, memory::Hit)| previous.text == h.text) || (company && !shared(&h.turn)) {
                            continue;
                        }
                        chars += h.text.len();
                        picked.push((key, h));
                        if picked.len() == limit {
                            break;
                        }
                    }
                    picked.sort_by_cached_key(|(_, h)| (h.at, positions.get(h.turn.as_str()).copied().unwrap_or(usize::MAX), h.id));
                    found.memories = picked
                        .into_iter()
                        .map(|(key, h)| story::Memory { key, when: h.when(), shared: shared(&h.turn), place: h.place, text: h.text })
                        .collect();
                }
                Err(e) => eprintln!("[ai] memory search failed: {e}"),
            }
            if !found.codex.is_empty() || !found.memories.is_empty() {
                eprintln!(
                    "[ai] recalled {} codex by meaning, {} memor{}",
                    found.codex.len(),
                    found.memories.len(),
                    if found.memories.len() == 1 { "y" } else { "ies" }
                );
            }
            found
        }

        /* Story setup */

        /// The version of the story's opening, while the story hasn't really begun: the introduction,
        /// if there is one, with nothing after it but, at most, the player's first turn. None once
        /// it's under way, or for a New Life (its world is the last life's).
        fn fresh_opening(s: &StoryIn) -> Option<String> {
            if s.legacy.is_some() {
                return None;
            }
            let first = s.history.first().filter(|m| !m.opening && !m.epilogue && !m.afterword && !m.text.trim().is_empty())?;
            let rest = &s.history[usize::from(first.role == "narrator")..];
            let unplayed = rest.is_empty() || (rest.len() == 1 && rest[0].role == "player");
            unplayed.then(|| Self::opening_mark(s))
        }

        /// What a world was set up from: the introduction, and the player's first turn answering it
        /// when there is one (the Cartographer reads both, compose::cartographer_start_prompt), so
        /// editing that first turn before its reply builds the world again from the new words. Just
        /// the introduction reads as it always did, so worlds set up before this keep their mark.
        /// A story that opens on the player's own turn has that turn's, and Quick Play's themes.
        fn opening_mark(s: &StoryIn) -> String {
            let Some(first) = s.history.first() else { return String::new() };
            if first.role != "narrator" {
                return story::variant(&format!("{}\u{1}{}", s.card.themes.join(","), first.text));
            }
            match s.history.get(1).filter(|m| m.role == "player" && !m.afterword && !m.text.trim().is_empty()) {
                Some(reply) => story::variant(&format!("{}\u{1}{}", first.text, reply.text)),
                None => story::variant(&first.text),
            }
        }

        /// A card can open several ways, and the player may flip between its introductions (or edit
        /// one, or their first turn) before the first reply. The world is only set up once the player
        /// answers (ai_prewarm), from the opening and answer on screen then; one set up from another
        /// (a first turn edited and sent again, or a world set up before the introduction was
        /// answered, as WUPI once did) is dropped here, and setup builds it again from what's really
        /// there. Without this the engine stood the player in the first introduction's tavern while
        /// the story began on the second one's forest road. Only call while holding the narrator
        /// slot lock. True when the world was started over.
        pub(in crate::narration) fn restart_if_reopened(&self, s: &StoryIn) -> Result<bool, String> {
            let Some(mark) = Self::fresh_opening(s) else { return Ok(false) };
            let world = self.world(&s.chat_id)?;
            {
                let mut w = lock(&world);
                match w.meta("opening")? {
                    // Empty: opened on the player's turn, before that left a mark.
                    Some(old) if !old.is_empty() && old != mark => {}
                    _ => return Ok(false),
                }
                w.set_turn("", "")?;
                w.start_over()?;
            }
            lock(&self.building).retain(|(c, _), _| c != &s.chat_id);
            lock(&self.used).remove(&s.chat_id);
            lock(&self.queued).retain(|(c, _), _| c != &s.chat_id);
            let mut st = lock(&self.stories);
            let state = st.get(&s.chat_id);
            state.notes.clear();
            state.choices.clear();
            state.threads_block.clear();
            state.threads_epoch = None;
            st.save(&s.chat_id);
            eprintln!("[ai] the story opens differently now: its world starts over from this opening");
            Ok(true)
        }

        pub(in crate::narration) fn crafter(prompt: &str) -> Value {
            profiles::data(SLOT_MISC, prompt, 600, 0.3, build::sheet_schema())
        }

        /// What the first turn needs and the player's answer can't change, done while they read the
        /// introduction and type: the card data read into the model's
        /// slots; the player's sheet; where the cards' people stand with them; and the place the
        /// story opens in, which the answer may still move (start_ahead).
        ///
        /// WUPI once built all of it before the answer and did it over for every introduction the
        /// player flipped to. This waits for one to stay on screen, writes nothing to the world but
        /// the reading of the bonds (kept with the words it was read from), keeps what it made by the
        /// exact request, and gives way to anything the player does.
        pub(in crate::narration) async fn read_ahead(self: Arc<Self>, s: Arc<StoryIn>, seq: u64) {
            tokio::time::sleep(SETTLED).await;
            let sys = &s.systems;
            self.settle_slot(&s.chat_id, seq, SLOT_BUILDER, "cartographer warmup", compose::cartographer_prefix(&s)).await;
            if self.is_current(&s.chat_id, seq) {
                self.clone().start_ahead(&s);
            }
            let description = compose::clean(&s.player.description);
            if !description.is_empty() || compose::player_described(&s) {
                let prompt = compose::crafter_prompt(&s, &compose::clean(&s.player.name), &description);
                if !lock(&self.sheets).contains_key(&prompt) {
                    let made = self
                        .gpu
                        .run(queue::PREFETCH, "crafter ahead", || async {
                            if !self.is_current(&s.chat_id, seq) {
                                return Err("the story moved on".to_string());
                            }
                            llama::complete(&self.http, &self.engine.narrator, Self::crafter(&prompt)).await
                        })
                        .await;
                    // Anything but a whole answer: the first turn asks for it as it always did.
                    if let Some(sh) = made.ok().and_then(|t| serde_json::from_str::<SheetIn>(t.trim()).ok()) {
                        let mut kept = lock(&self.sheets);
                        if kept.len() >= SHEETS_MAX {
                            kept.clear();
                        }
                        kept.insert(prompt, sh);
                    }
                }
            }
            if sys.performer
                && self.is_current(&s.chat_id, seq)
                && let Err(e) = self.read_bonds(&s, queue::PREFETCH, Some(seq)).await
            {
                eprintln!("[ai] couldn't read the bonds ahead: {e}");
            }
            // The first turn is read before anything else happens, with the player waiting.
            if sys.referee {
                self.settle_slot(&s.chat_id, seq, engine::SLOT_INTERPRETER, "interpreter warmup", compose::interpreter_prefix()).await;
            }
            self.settle_slot(&s.chat_id, seq, engine::SLOT_BUILDER_B, "cartographer warmup", compose::cartographer_prefix(&s)).await;
            if sys.tracker {
                self.settle_slot(&s.chat_id, seq, engine::SLOT_TRACKER, "tracker warmup", compose::tracker_prefix(&s)).await;
            }
            if sys.performer {
                self.settle_slot(&s.chat_id, seq, engine::SLOT_PERFORMER, "performer warmup", compose::performer_prefix(&s)).await;
            }
        }

        /// The names of the places a story already has, while its player stands nowhere yet: its
        /// opening place is still to be made.
        fn unopened(&self, chat: &str) -> Option<Vec<String>> {
            let world = self.world(chat).ok()?;
            let w = lock(&world);
            match w.player().ok()? {
                Some(p) if w.entity_location(p).ok()?.is_some() => None,
                _ => w.known_place_names(30).ok(),
            }
        }

        /// Builds the place the story opens in, in the background: from its introduction, when that
        /// says where it is, or from the first turn the player is typing (`s` ends on it, unsent),
        /// when that turn sets the scene itself. Nothing is written to the world: the first turn
        /// takes it (take_start), even half written, or drops it. It was the longest wait of a story
        /// by far, 10 to 20 seconds, while the GPU had sat idle through the introduction and all the
        /// typing after it.
        pub(in crate::narration) fn start_ahead(self: Arc<Self>, s: &StoryIn) {
            let typed = s.history.iter().any(|m| m.role == "player");
            let ready = if typed { s.legacy.is_none() && compose::draft_sets_start(s) } else { compose::opening_sets_scene(s) };
            if !ready {
                return;
            }
            let Some(known) = self.unopened(&s.chat_id) else { return };
            let prompt = if typed { compose::cartographer_start_prompt(s, &known) } else { compose::cartographer_opening_prompt(s, &known) };
            let (claim, mut asked) = tokio::sync::watch::channel(Claim::Open);
            let (tell, done) = tokio::sync::watch::channel(None);
            let ahead = Arc::new(StartAhead { prompt: prompt.clone(), claim, done, whole: Default::default() });
            {
                let mut starts = lock(if typed { &self.drafts } else { &self.starts });
                match starts.get(&s.chat_id) {
                    // The same words, built or on its way.
                    Some(a) if a.prompt == prompt && !matches!(*a.done.borrow(), Some(None)) => return,
                    Some(a) => drop(a.claim.send_replace(Claim::Dropped)),
                    None => {}
                }
                if starts.len() >= SHEETS_MAX {
                    starts.retain(|_, a| a.done.borrow().is_none());
                }
                starts.insert(s.chat_id.clone(), ahead.clone());
            }
            let player = compose::clean(&s.player.name);
            let chat = s.chat_id.clone();
            lock(&self.used).entry(chat.clone()).or_default().insert(SLOT_BUILDER);
            tokio::spawn(async move {
                let body = profiles::data(SLOT_BUILDER, &prompt, 1600, 0.6, build::start_schema());
                let call = async {
                    // The story may have begun while this waited for the GPU.
                    if self.unopened(&chat).is_none() {
                        return Err("the story has begun".to_string());
                    }
                    llama::complete_full(&self.http, &self.engine.narrator, body).await
                };
                let made = self.gpu.run_claimed(queue::PREFETCH, &mut asked, CLAIM_WAIT, call).await;
                let mut made = match made {
                    Some(Ok((text, _))) => serde_json::from_str::<build::StartIn>(text.trim()).ok().map(|st| (st, text)),
                    _ => None,
                };
                // Names that clash are replaced now too, unless the turn is already waiting: then it
                // does that itself, with what's here.
                let waiting = *asked.borrow() != Claim::Open;
                if let Some((st, text)) = &mut made
                    && !waiting
                {
                    let mut fixed = st.clone();
                    Self::fix_start(&prompt, &player, &[], &mut fixed);
                    if !same_people(st, &fixed) {
                        *text = fixed.outline();
                    }
                    *st = fixed;
                }
                if made.is_some() {
                    eprintln!(
                        "[ai] the opening place was built while {}",
                        if typed { "the first turn was typed" } else { "the introduction was read" }
                    );
                }
                let _ = tell.send(Some(made.clone()));
                // Still nothing sent: the details too, so nothing is left for after the first reply.
                let Some((mut st, answer)) = made else { return };
                let exits = st.exit_names();
                let details = self
                    .gpu
                    .run(queue::PREFETCH, "cartographer details ahead", || async {
                        if *asked.borrow() != Claim::Open {
                            return Err("the first turn was sent".to_string());
                        }
                        llama::complete(&self.http, &self.engine.narrator, Self::details(&prompt, &answer, &exits)).await
                    })
                    .await;
                if let Some(d) = details.ok().and_then(|t| serde_json::from_str(t.trim()).ok()) {
                    st.fill(&d);
                    *lock(&ahead.whole) = Some(st);
                }
            });
        }

        /// The opening's second request (build::details_schema).
        pub(in crate::narration) fn details(ask: &str, answer: &str, exits: &[String]) -> Value {
            profiles::data(
                SLOT_BUILDER,
                &compose::cartographer_next(ask, answer, "<details/>"),
                build::details_tokens(exits.len()),
                0.6,
                build::details_schema(exits),
            )
        }

        /// The opening place built ahead, for a first turn that leaves it as it is or is the very one
        /// it was built from, waiting for the rest when it's half written. None: it has to be built
        /// now.
        async fn take_start(&self, s: &StoryIn, known: &[String]) -> Option<Opening> {
            let find = |from: &StdMutex<HashMap<String, Arc<StartAhead>>>| lock(from).get(&s.chat_id).cloned();
            let drop_from = |from: &StdMutex<HashMap<String, Arc<StartAhead>>>| {
                if let Some(a) = lock(from).remove(&s.chat_id) {
                    a.claim.send_replace(Claim::Dropped);
                }
            };
            let sent = compose::cartographer_start_prompt(s, known);
            let (ahead, from) = match find(&self.drafts).filter(|a| a.prompt == sent) {
                Some(a) => {
                    drop_from(&self.starts);
                    (a, &self.drafts)
                }
                None => {
                    drop_from(&self.drafts);
                    let a = find(&self.starts)?;
                    let changed = a.prompt != compose::cartographer_opening_prompt(s, known);
                    if changed || !compose::answer_keeps_start(s) {
                        eprintln!(
                            "[ai] opening rebuild: {}",
                            if changed { "introduction or setting changed" } else { "first answer changes the scene" }
                        );
                        drop_from(&self.starts);
                        return None;
                    }
                    (a, &self.starts)
                }
            };
            ahead.claim.send_replace(Claim::Taken);
            let mut done = ahead.done.clone();
            let made = done.wait_for(Option::is_some).await.ok().and_then(|d| d.clone().flatten());
            let Some((start, answer)) = made else {
                lock(from).remove(&s.chat_id);
                return None;
            };
            eprintln!("[ai] reused the opening place");
            let whole = lock(&ahead.whole).clone();
            Some(Opening { whole: whole.is_some(), start: whole.unwrap_or(start), ask: ahead.prompt.clone(), answer })
        }

        /// Reads a job's unchanging start into its slot in the background, unless the story has
        /// moved on since `seq`.
        async fn settle_slot(&self, chat: &str, seq: u64, slot: u32, label: &str, prefix: String) {
            let body = profiles::warm(slot, &prefix);
            let r = self
                .gpu
                .run(queue::WARM, label, || async {
                    if !self.is_current(chat, seq) {
                        return Ok(());
                    }
                    llama::complete(&self.http, &self.engine.narrator, body.clone()).await.map(|_| ())
                })
                .await;
            if let Err(e) = r {
                eprintln!("[ai] {label} failed: {e}");
            }
        }

        /// Before a story's first turn: the player character gets a sheet (Crafter) and the place the
        /// story opens in is built from its opening (Cartographer), both at once on their own slots.
        /// Never journaled: it's the story's starting point. Falls back to a bare place if the
        /// Cartographer can't be reached, so the story always has somewhere to stand.
        pub(in crate::narration) async fn setup(&self, s: &StoryIn, prio: u8) -> Result<(), String> {
            let world = self.world(&s.chat_id)?;
            let player_name = compose::clean(&s.player.name);
            let (player, needs_place, needs_sheet, known) = {
                let mut w = lock(&world);
                w.set_turn("", "")?;
                let p = match w.player()? {
                    Some(p) => p,
                    None => w.add_entity("player", if player_name.is_empty() { "Traveler" } else { &player_name }, None, 2)?,
                };
                (p, w.entity_location(p)?.is_none(), !w.crafted(p)?, w.known_place_names(30)?)
            };
            if !needs_place && !needs_sheet {
                return Ok(());
            }
            let started = std::time::Instant::now();
            let description = compose::clean(&s.player.description);
            let sheet = async {
                if !needs_sheet {
                    return None;
                }
                // A blank Player Card still says something when the story does: a card that gives the
                // player a part to play, or an opening that puts things in their hands.
                if description.is_empty() && !compose::player_described(s) {
                    return Some(Ok(SheetIn { tier: 2, wealth: "modest".into(), ..Default::default() }));
                }
                let prompt = compose::crafter_prompt(s, &player_name, &description);
                let ready = lock(&self.sheets).get(&prompt).cloned();
                if let Some(sh) = ready {
                    eprintln!("[ai] the player's sheet was written while they read the introduction");
                    return Some(Ok(sh));
                }
                Some(self.ask::<SheetIn>(prio, "crafter", || Self::crafter(&prompt)).await)
            };
            let start = async {
                if !needs_place {
                    return None;
                }
                let mut o = match self.take_start(s, &known).await {
                    Some(o) => o,
                    None => {
                        let ask = compose::cartographer_start_prompt(s, &known);
                        lock(&self.used).entry(s.chat_id.clone()).or_default().insert(SLOT_BUILDER);
                        match self
                            .ask_text::<build::StartIn>(prio, "cartographer start", || {
                                profiles::data(SLOT_BUILDER, &ask, 1600, 0.6, build::start_schema())
                            })
                            .await
                        {
                            Ok((start, answer)) => Opening { start, ask, answer, whole: false },
                            Err(e) => return Some(Err(e)),
                        }
                    }
                };
                let existing = lock(&world).people_names().unwrap_or_default();
                let was = o.start.clone();
                Self::fix_start(&o.ask, &player_name, &existing, &mut o.start);
                if !same_people(&was, &o.start) {
                    o.answer = o.start.outline();
                }
                // Nobody is waiting for a reply: the details now. A New Life's area may be part of a
                // town they name.
                if !o.whole && prio != queue::TURN {
                    let exits = o.start.exit_names();
                    match self.ask::<build::DetailsIn>(prio, "cartographer details", || Self::details(&o.ask, &o.answer, &exits)).await {
                        Ok(d) => {
                            o.start.fill(&d);
                            o.whole = true;
                        }
                        Err(e) => eprintln!("[ai] the opening's details have to wait: {e}"),
                    }
                }
                Some(Ok(o))
            };
            let (sheet, start) = tokio::join!(sheet, start);
            let mut w = lock(&world);
            w.set_turn("", "")?;
            let mut referee = Referee::new();
            match sheet {
                Some(Ok(mut sh)) => {
                    compose::prepare_sheet(s, &description, &mut sh);
                    w.apply_sheet(&mut referee, player, &sh)?
                }
                Some(Err(e)) => eprintln!("[ai] crafter gave up: {e}"),
                None => {}
            }
            if needs_place {
                match start {
                    Some(Ok(o)) => {
                        let place = w.apply_start(&mut referee, player, &o.start)?;
                        // What the first reply does without comes once it's written (finish_opening).
                        let blanks = if o.whole { Default::default() } else { w.blanks(place)? };
                        let rest = o.ask.strip_prefix(&compose::cartographer_prefix(s)).filter(|_| blanks != Default::default());
                        let kept =
                            rest.map(|ask| Unfinished { ask: ask.into(), answer: o.answer, blanks }).and_then(|u| serde_json::to_string(&u).ok());
                        w.set_meta(BLANKS, &kept.unwrap_or_default())?;
                    }
                    other => {
                        if let Some(Err(e)) = other {
                            eprintln!("[ai] cartographer start gave up, using a bare place: {e}");
                        }
                        let place = if s.card.kind == "character" || s.card.quick { "The Current Scene".to_string() } else { compose::clean(&s.card.name) };
                        w.ensure_player(&player_name, &place)?;
                    }
                }
                // Which opening this world was built from, so picking another one before the first
                // turn can start it over (restart_if_reopened).
                w.set_meta("opening", &Self::opening_mark(s))?;
                // A new world starts at the hour its opening is set at.
                let hour = || {
                    crate::world::clock::opening_time(compose::opening_text(s))
                        .or_else(|| crate::world::clock::opening_time(&compose::scene_reply(s)?))
                };
                if w.meta("clock")?.is_none()
                    && let Some(at) = hour()
                {
                    w.set_now(at)?;
                }
            }
            eprintln!("[ai] story setup ({}ms): sheet {}, place {}", started.elapsed().as_millis(), needs_sheet, needs_place);
            Ok(())
        }

        /// The details of the opening place its first reply didn't wait for: what the area around it
        /// is like, and the places its ways on lead to. Asked for once that reply is written, or by a
        /// turn that heads for one of them. Journaled under `turn`, whose own changes must be the
        /// newest there are: taking that turn back leaves them to be asked for again. Does nothing
        /// when none are missing.
        pub(in crate::narration) async fn finish_opening(&self, s: &StoryIn, prio: u8, turn: &str) -> Result<(), String> {
            let world = self.world(&s.chat_id)?;
            let Some(kept) = lock(&world).meta(BLANKS)?.filter(|k| !k.is_empty()) else { return Ok(()) };
            let Ok(u) = serde_json::from_str::<Unfinished>(&kept) else { return Ok(()) };
            let started = std::time::Instant::now();
            let ask = compose::cartographer_prefix(s) + &u.ask;
            let exits: Vec<String> = u.blanks.exits.iter().map(|(_, n)| n.clone()).collect();
            lock(&self.used).entry(s.chat_id.clone()).or_default().insert(SLOT_BUILDER);
            let d: build::DetailsIn = self.ask(prio, "cartographer details", || Self::details(&ask, &u.answer, &exits)).await?;
            retry_busy(|| {
                let mut w = lock(&world);
                // The story started over meanwhile, or something else filled them in.
                if w.meta(BLANKS)?.as_deref() != Some(kept.as_str()) {
                    return Ok(());
                }
                w.set_turn(turn, "")?;
                let r = w.describe(&u.blanks, &d).and_then(|_| w.set_meta(BLANKS, ""));
                w.set_turn("", "")?;
                r
            })
            .await?;
            eprintln!("[ai] the opening's details are in ({}ms)", started.elapsed().as_millis());
            Ok(())
        }

        /* Places */

        /// Fills in a place before the player gets there. Rust rolls what it may hold and the
        /// Cartographer fills it in three short calls: the place and its ways on, its people, then
        /// what's in it, each carrying on from the answers before. Finished stages are kept
        /// (`building`), so a build interrupted for the player's turn, or overtaken by the player
        /// walking in, picks up where it was. If the place was built meanwhile (prefetch and arrival
        /// racing), the second build stops at its next stage.
        pub(in crate::narration) async fn build_place(&self, s: &StoryIn, loc: i64, prio: u8) -> Result<(), String> {
            let world = self.world(&s.chat_id)?;
            let key = (s.chat_id.clone(), loc);
            if prio == queue::TURN {
                lock(&self.queued).remove(&key);
            }
            let (brief, mut st) = {
                let w = lock(&world);
                if w.is_built(loc)? {
                    return Ok(());
                }
                let name = w.location_name(loc)?;
                let started = lock(&self.building).get(&key).filter(|b| b.name == name).cloned();
                let st = match started {
                    Some(b) => b,
                    None => {
                        let kind = w.location_kind(loc)?;
                        let wealth = w.settlement_of(loc)?.map_or(1, |s| s.wealth);
                        let budget = build::roll_budget(&mut Referee::new(), &kind, w.danger_of(loc)?, wealth);
                        // The player is at the door and waiting: a leaner place, written sooner.
                        let budget = if prio == queue::TURN { budget.hurried() } else { budget };
                        Building { name, budget, place: None, people: None }
                    }
                };
                (w.place_brief(loc)?, st)
            };
            let budget = st.budget.clone();
            let began = std::time::Instant::now();
            let resumed = st.place.is_some();
            // Two places can be built side by side (ai.rs), each in its own slot so neither
            // evicts the other's conversation. A place always uses the same one.
            let slot = if loc % 2 == 0 { SLOT_BUILDER } else { engine::SLOT_BUILDER_B };
            lock(&self.used).entry(s.chat_id.clone()).or_default().insert(slot);
            let data = |p: &str, n: u32, schema: Value| profiles::data(slot, p, n, 0.6, schema);
            // Still worth going on? Not once it's built, or the world was started over underneath.
            let name = st.name.clone();
            let gone = || {
                let w = lock(&world);
                w.is_built(loc).unwrap_or(true) || w.location_name(loc).ok().as_deref() != Some(name.as_str())
            };

            // Stage one: the place itself and its ways on.
            if st.place.is_none() {
                let lore = compose::lore_about(s, &[st.name.as_str()], 3);
                let p = compose::cartographer_build_prompt(s, &brief, &budget, &lore);
                let (x, a): (build::BuildIn, String) =
                    self.ask_text(prio, "cartographer place", || data(&p, budget.place_tokens(), build::build_place_schema(&budget))).await?;
                st.place = Some((p, a, x));
                lock(&self.building).insert(key.clone(), st.clone());
            }
            if gone() {
                lock(&self.building).remove(&key);
                return Ok(());
            }

            // Stage two: keep the cast and repair only individual names.
            if st.people.is_none() {
                let (p1, a1, _) = st.place.as_ref().expect("stage one is done");
                let existing = lock(&world).people_names()?;
                let taken = build::names_taken(&existing, 40);
                let tag = if taken.is_empty() {
                    "<people/>".to_string()
                } else {
                    format!("<people/>\n<names_taken>{}</names_taken>", taken.iter().map(|n| compose::clean(n)).collect::<Vec<_>>().join(", "))
                };
                let p = compose::cartographer_next(p1, a1, &tag);
                let (mut x, mut a): (build::BuildIn, String) =
                    self.ask_text(prio, "cartographer people", || data(&p, budget.people_tokens(), build::build_people_schema(&budget))).await?;
                Self::fix_people(&p, &mut a, &existing, &mut x.people);
                st.people = Some((p, a, x));
                lock(&self.building).insert(key.clone(), st.clone());
            }
            if gone() {
                lock(&self.building).remove(&key);
                return Ok(());
            }

            // Stage three: what's in it. A place that came this far is never thrown away over its
            // furnishings: if they can't be had, it stands bare.
            let (p2, a2, cast) = st.people.as_ref().expect("stage two is done");
            let mut things: build::BuildIn = if budget.items_max + budget.features_max == 0 {
                build::BuildIn::default()
            } else {
                let p = compose::cartographer_next(p2, a2, "<things/>");
                match self
                    .ask(prio, "cartographer things", || data(&p, budget.things_tokens(), build::build_things_schema(&budget, cast.people.len())))
                    .await
                {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("[ai] {} stands bare, its things couldn't be made: {e}", st.name);
                        build::BuildIn::default()
                    }
                }
            };
            let (asked, _, place) = st.place.as_ref().expect("stage one is done");
            build::temper(&mut things.items, budget.finest, asked);
            let b = build::BuildIn {
                place: place.place.clone(),
                exits: place.exits.clone(),
                people: cast.people.clone(),
                items: things.items,
                features: things.features,
            };
            let still_there = !gone();
            lock(&self.building).remove(&key);
            if !still_there {
                return Ok(());
            }
            let mut w = lock(&world);
            w.set_turn("", "")?;
            if w.apply_build(&mut Referee::new(), loc, &b, &budget)? {
                eprintln!(
                    "[ai] built {} ({}ms{}, {} people, {} things)",
                    st.name,
                    began.elapsed().as_millis(),
                    if resumed { ", picked up partway" } else { "" },
                    b.people.len(),
                    b.items.len() + b.features.len()
                );
            }
            Ok(())
        }

        /// A journey beyond the exits: the road is laid if it isn't known yet, the referee walks it
        /// hour by hour, and whoever stops it, or the place at the end, is made right then.
        /// Returns the outcome lines and whether they got there.
        /// `place` is the destination's real id when the interpreter picked a known place (or a road
        /// out) by id; otherwise it's found by `to_name`.
        /// `calm`: the trip is the player's word (npc.rs), so nothing finds them on the road.
        pub(in crate::narration) async fn journey(
            &self,
            s: &StoryIn,
            turn: &str,
            to_name: &str,
            method: &str,
            place: Option<i64>,
            calm: bool,
        ) -> Result<(Vec<String>, bool), String> {
            let world = self.world(&s.chat_id)?;
            let (player, loc, area, from, known, dest) = {
                let w = lock(&world);
                let p = w.player()?.ok_or("no player character")?;
                let loc = w.entity_location(p)?.ok_or("the player isn't anywhere")?;
                let area = w.area_of(loc)?;
                let walk = crate::world::map::Method::Walk;
                let named = match place {
                    Some(p) => Some(p),
                    None => w.find_location(to_name)?,
                };
                if named == Some(loc) || crate::npc::resolve::stationary(to_name) {
                    return Ok((Vec::new(), false));
                }
                let dest = named.filter(|d| [loc, area].iter().any(|f| w.plan_travel(*f, *d, walk).ok().flatten().is_some()));
                // Where they stand and the wider place around it, so a spot down the street reads as one.
                let wider = w.town_of(loc)?.unwrap_or(area);
                let here = if loc == wider { w.place_brief(loc)? } else { format!("{}\n{}", w.place_brief(loc)?, w.place_brief(wider)?) };
                (p, loc, area, here, w.known_place_names(30)?, dest)
            };
            let dest = match dest {
                Some(d) => Some(d),
                None => {
                    lock(&self.used).entry(s.chat_id.clone()).or_default().insert(SLOT_BUILDER);
                    let j: build::JourneyIn = self
                        .ask(queue::TURN, "cartographer journey", || {
                            profiles::data(
                                SLOT_BUILDER,
                                &compose::cartographer_journey_prompt(s, &from, to_name, method, &known),
                                700,
                                0.5,
                                build::journey_schema(),
                            )
                        })
                        .await?;
                    let mut w = lock(&world);
                    let town = w.town_of(loc)?;
                    let j = build::short_trip_in_town(j, town.is_some());
                    let j = build::in_town_spot(j, town.is_some() && !w.names_other_town(to_name, town)?, to_name);
                    if w.find_location(&j.name)? == Some(loc) {
                        return Ok((Vec::new(), false));
                    }
                    // Made by this turn, so taking the turn back (Replay From Here, Try Again)
                    // takes the place and its road back too; undo prunes what was built on it.
                    w.set_turn(turn, "")?;
                    let made = if j.nearby { w.apply_nearby(loc, &j) } else { w.apply_journey(area, &j, method) };
                    w.set_turn("", "")?;
                    made?
                }
            };
            if dest == Some(loc) {
                return Ok((Vec::new(), false));
            }
            let player_name = lock(&world).body_name(player)?;
            let Some(dest) = dest else {
                return Ok((vec![format!("{player_name} wants to go to {}, but there's no such place they know of.", to_name.trim())], false));
            };
            if calm {
                eprintln!("[ai] a calm journey to {} (the player's word): nothing is met on the road", to_name.trim());
            }
            let out = {
                let mut w = lock(&world);
                w.set_turn(turn, "")?;
                // The time that passed where they're headed while nobody was looking, as for a place
                // a step away. Before they set out: once there, they're in the way of it.
                if s.systems.offscreen
                    && let Err(e) = w.catch_up_destination(&mut if calm { Referee::untroubled() } else { Referee::new() }, dest)
                {
                    eprintln!("[ai] couldn't catch up {to_name}: {e}");
                }
                let r = w.journey(&mut if calm { Referee::untroubled() } else { Referee::new() }, player, dest, method);
                // The days on the road passed there too, before they walk in and look around.
                if s.systems.offscreen
                    && let Err(e) = w.town_goes_on(&mut if calm { Referee::untroubled() } else { Referee::new() })
                {
                    eprintln!("[ai] couldn't bring the town up to today: {e}");
                }
                w.set_turn("", "")?;
                r?
            };
            let mut lines = out.lines;
            if let (Some(enc), Some(at)) = (out.encounter.as_ref(), out.at) {
                let brief = lock(&world).place_brief(at)?;
                let prompt = compose::cartographer_encounter_prompt(s, enc, &brief);
                lock(&self.used).entry(s.chat_id.clone()).or_default().insert(SLOT_BUILDER);
                let met = match self
                    .ask::<build::EncounterIn>(queue::TURN, "cartographer encounter", || {
                        profiles::data(SLOT_BUILDER, &prompt, 400, 0.6, build::encounter_schema(enc))
                    })
                    .await
                {
                    Ok(mut x) => {
                        let existing = lock(&world).people_names()?;
                        Self::fix_encounter(&prompt, &existing, &mut x);
                        Ok(x)
                    }
                    Err(e) => Err(e),
                };
                match met {
                    Ok(x) => {
                        let mut w = lock(&world);
                        w.set_turn(turn, "")?;
                        let line = w.apply_encounter(&mut Referee::new(), at, enc, &x);
                        w.set_turn("", "")?;
                        lines.push(line?);
                    }
                    Err(e) => eprintln!("[ai] encounter gave up: {e}"),
                }
            } else if out.arrived {
                // Where they stand now: the destination, or the spot inside it the way in reaches.
                let at = out.at.unwrap_or(dest);
                if let Err(e) = self.build_place(s, at, queue::TURN).await {
                    eprintln!("[ai] couldn't build {to_name} on arrival: {e}");
                }
                let mut w = lock(&world);
                w.set_turn(turn, "")?;
                let eye = w.eye(player)?;
                let r = w.enter(&mut Referee::new(), at, eye, false);
                w.set_turn("", "")?;
                r?;
            }
            Ok((lines, out.arrived))
        }

        /// The player takes in a place they're standing in that was just built: obvious things are
        /// seen, hidden ones get a perception roll.
        /// Where the player character is, if anywhere.
        pub(in crate::narration) fn player_at(&self, chat: &str) -> Option<i64> {
            let world = self.world(chat).ok()?;
            let w = lock(&world);
            let p = w.player().ok()??;
            w.entity_location(p).ok()?
        }

        pub(in crate::narration) fn look_around(&self, chat: &str, loc: i64) -> Result<(), String> {
            let world = self.world(chat)?;
            let mut w = lock(&world);
            w.set_turn("", "")?;
            if let Some(p) = w.player()?
                && w.entity_location(p)? == Some(loc)
                && w.is_built(loc)?
            {
                let eye = w.eye(p)?;
                w.enter(&mut Referee::new(), loc, eye, false)?;
            }
            Ok(())
        }

        /// Builds the places the player could walk into next, two at a time, in the background,
        /// stepping aside whenever the player is taking a turn (and picking up where they were
        /// after). The place they're standing in comes first if the story moved them somewhere new.
        pub(in crate::narration) async fn prefetch(self: Arc<Self>, s: Arc<StoryIn>, seq: u64) {
            if !self.is_current(&s.chat_id, seq) {
                return;
            }
            let Ok(world) = self.world(&s.chat_id) else { return };
            let (here, mut todo) = {
                let w = lock(&world);
                let Some(here) = w.player().ok().flatten().and_then(|p| w.entity_location(p).ok().flatten()) else { return };
                (here, w.unbuilt_exits(here).unwrap_or_default())
            };
            if !lock(&world).is_built(here).unwrap_or(true) {
                todo.insert(0, here);
            }
            // Two at a time: the queue lets two background jobs write side by side, and each place
            // has its own Cartographer slot.
            use futures_util::stream::{self, StreamExt};
            let (ai, s, world) = (&self, &s, &world);
            stream::iter(todo)
                .for_each_concurrent(2, |loc| async move {
                    let key = (s.chat_id.clone(), loc);
                    let (stop, cancelled) = oneshot::channel();
                    {
                        // Same lock order as bump. An old job cannot claim a new revision's slot.
                        let current = lock(&ai.seq);
                        if current.get(&s.chat_id) != Some(&seq) {
                            return;
                        }
                        let mut queued = lock(&ai.queued);
                        let std::collections::hash_map::Entry::Vacant(entry) = queued.entry(key.clone()) else { return };
                        entry.insert(stop);
                    }
                    // The player moved on: the next prefetch has the right places.
                    let still_here = {
                        let w = lock(world);
                        w.player().ok().flatten().and_then(|p| w.entity_location(p).ok().flatten()) == Some(here)
                    };
                    if still_here {
                        // Cancel the entire pipeline (including name repairs) before
                        // the priority queue can restart a superseded model request.
                        let result = tokio::select! {
                            biased;
                            _ = cancelled => return,
                            result = ai.build_place(s, loc, queue::PREFETCH) => result,
                        };
                        match result {
                            Ok(()) if loc == here => {
                                let _ = ai.look_around(&s.chat_id, here);
                            }
                            Ok(()) => {}
                            Err(e) => eprintln!("[ai] prefetch failed: {e}"),
                        }
                    }
                    let current = lock(&ai.seq);
                    if current.get(&s.chat_id) == Some(&seq) {
                        lock(&ai.queued).remove(&key);
                    }
                })
                .await;
            // Restore the card data for the next place while the model is idle.
            if self.engine.narrator.is_offline() {
                return;
            }
            if !self.is_current(&s.chat_id, seq) {
                return;
            }
            let used = lock(&self.used).remove(&s.chat_id).unwrap_or_default();
            for slot in used {
                self.settle_slot(&s.chat_id, seq, slot, "cartographer warmup", compose::cartographer_prefix(s)).await;
            }
        }

        /* Tracking */

        /// Runs the tracker on the newest narrator message, once per version: it proposes deltas,
        /// Rust checks them against the world, refusals go back with the reasons, up to three tries.
        /// A valid batch is applied under the message and its version, so undo and rerolls cover it.
        pub(in crate::narration) async fn track(&self, s: &StoryIn) -> Result<Option<TrackedChanges>, String> {
            let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword && !m.opening) else { return Ok(None) };
            let variant = story::variant(&reply.text);
            if output::planning(&reply.text) {
                return Ok(None);
            }
            let marker = format!("tracked:{}", reply.id);
            // The turn it answers was the player's word (npc.rs): everything it shows happened.
            let directed = s
                .history
                .len()
                .checked_sub(2)
                .and_then(|i| s.history.get(i))
                .filter(|m| m.role == "player" && !m.afterword)
                .is_some_and(|m| lock(&self.stories).get(&s.chat_id).notes.get(&note_key(m)).is_some_and(|n| n.directed));
            if directed {
                eprintln!("[ai] tracker: this reply answers the player's word, so the referee's limits are lifted");
            }
            // What the tracker's quotes are checked against: the narration as it reads it, without
            // its dialogue and with the teller's "I" as their name (compose::as_told).
            let plain = compose::tracker_evidence(s, &reply.text);
            let world = self.world(&s.chat_id)?;
            let (seen, view, schema, ids, voice) = {
                let w = lock(&world);
                if w.meta(&marker)?.as_deref() == Some(variant.as_str()) {
                    return Ok(None);
                }
                let view = w.tracker_view()?;
                // Until the player is somewhere in the world there's nothing to track against.
                if view.here.is_none() {
                    return Ok(None);
                }
                // The tracker sees one number per thing (ShownIds); ids in its answer are limited to
                // the ones in this view, and turned back into the world's own before anything else.
                let (shown, ids) = view.shown();
                let mut state = json!(shown);
                // Preserve the displayed IDs and give the tracker short identity cues
                // so a description of an existing character can be resolved by sight.
                let mut descriptions = Vec::new();
                for ((id, _, _), (shown_id, _, _)) in view.people.iter().zip(&shown.people) {
                    let detail: String =
                        w.db.query_row("SELECT substr(detail,1,100) FROM entities WHERE id=?1", [id], |r| r.get(0)).map_err(|e| e.to_string())?;
                    if !detail.is_empty() {
                        descriptions.push(json!([shown_id, compose::clean(&detail)]));
                    }
                }
                if !descriptions.is_empty() {
                    state["descriptions"] = json!(descriptions);
                }
                let json = state.to_string();
                let schema = ids.schema(&w, &shown, directed, &plain)?;
                let voice = compose::voice_of(s, &view);
                (view, json, schema, ids, voice)
            };
            // The turn it answers jumped the story ahead (clock::skip_ahead): the engine already moved
            // the clock, and the passage may pick up wherever the player is by then.
            let skipped = match s.history.len().checked_sub(2).and_then(|i| s.history.get(i)).filter(|m| m.role == "player") {
                Some(m) => lock(&world).meta("skipped_turn")?.as_deref() == Some(m.id.as_str()),
                None => false,
            };
            // A theft the referee ruled a success on the turn this answers.
            let (loot, player_id) = {
                let w = lock(&world);
                let answers = s.history.len().checked_sub(2).and_then(|i| s.history.get(i)).filter(|m| m.role == "player" && !m.afterword);
                (answers.map(|m| w.loot(&m.id, &m.text)).transpose()?.flatten(), w.player()?)
            };
            // What an applied batch did, for the change notice, and where it sits in the journal, so
            // the notice's Undo can take back exactly that batch (World::untrack). The span is kept
            // outside the journal, like the notice itself.
            let applied =
                |w: &crate::world::World, from: i64, deltas: &[crate::world::delta::Delta], rested: bool| -> Result<TrackedChanges, String> {
                    let to = w.journal_end()?;
                    w.keep_tracked_span(&reply.id, &format!("{from},{to},{variant}"))?;
                    Ok(TrackedChanges { reply: reply.id.clone(), lines: w.notice_for(&seen, deltas, rested)? })
                };
            // Read to the end with nothing the world would take: that's an answer too. Unmarked, the
            // same reply was read again, three calls long, on every sync until the next one.
            let settle = |w: &mut crate::world::World| -> Result<(), String> {
                w.set_turn(&reply.id, &variant)?;
                let r = w.set_meta(&marker, &variant);
                w.set_turn("", "")?;
                r
            };
            let mut retry: Option<(String, String)> = None;
            let mut failed_calls = 0;
            // The last answer Rust could read, and which of its changes the world refused.
            let mut last: Option<(Vec<crate::world::delta::Delta>, Vec<usize>)> = None;
            let mut told = String::new();
            for attempt in 1..=3 {
                let prompt = compose::tracker_prompt(s, &view, &plain, retry.as_ref().map(|(a, b)| (a.as_str(), b.as_str())), directed, skipped);
                let body = profiles::data(engine::SLOT_TRACKER, &prompt, 700, 0.1, schema.clone());
                let text = match llama::complete(&self.http, &self.engine.narrator, body).await {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("[ai] tracker call failed (try {attempt}/3): {e}");
                        failed_calls += 1;
                        continue;
                    }
                };
                // What it's shown of this attempt if it has to try again.
                let mut shown = text.clone();
                let refused = match crate::world::delta::parse(&text) {
                    Err(r) => {
                        last = None;
                        r
                    }
                    Ok(deltas) => {
                        let proposed = deltas.len();
                        let deltas = ids.back(deltas);
                        let (deltas, moved) = crate::world::delta::own_changes(deltas, &voice, &plain);
                        let raw = deltas.clone();
                        let (deltas, tidied) = crate::world::delta::tidy(deltas, &seen, &plain);
                        let (deltas, stolen) = crate::npc::theft::secure(deltas, &raw, loot.as_ref(), player_id, &plain);
                        for n in moved.iter().chain(&tidied).chain(&stolen) {
                            eprintln!("[ai] tracker: {n}");
                        }
                        // Applied even when the player has already sent their next message: that turn
                        // waits for this prewarm to let go of the narrator slot, so nothing has moved
                        // underneath us, and the changes are journaled under this reply's id and
                        // version, so deleting or rerolling it later still takes them back. Dropping
                        // them here (as this once did) lost every change of a reply the player
                        // answered quickly, since only the newest reply is ever tracked.
                        let mut w = lock(&world);
                        let deltas = w.without_noops(deltas)?;
                        // The refusals count the changes that are left, so a retry is shown those,
                        // in the ids the tracker was shown.
                        if deltas.len() != proposed || !moved.is_empty() || !tidied.is_empty() || stolen.is_some() {
                            shown = json!({ "changes": ids.shown_again(&deltas) }).to_string();
                        }
                        let rested = w.meta("rested")?.as_deref() == Some("1");
                        let from = w.journal_end()?;
                        w.set_turn(&reply.id, &variant)?;
                        // Quotes are checked against the narration without its dialogue: a change
                        // quoting what someone said is refused.
                        let result = w.apply_tracked(&deltas, &plain, directed, Some((&marker, &variant)));
                        w.set_turn("", "")?;
                        match result? {
                            Ok(n) => {
                                eprintln!(
                                    "[ai] tracker applied {n} change(s){}",
                                    if deltas.is_empty() {
                                        String::new()
                                    } else {
                                        format!(": {}", deltas.iter().map(|d| d.label()).collect::<Vec<_>>().join("; "))
                                    }
                                );
                                return applied(&w, from, &deltas, rested).map(Some);
                            }
                            Err(r) => {
                                last = Some((deltas, r.iter().map(|x| x.index).collect()));
                                r
                            }
                        }
                    }
                };
                eprintln!("[ai] tracker refused (try {attempt}/3): {}", refused.iter().map(|r| r.reason.as_str()).collect::<Vec<_>>().join("; "));
                let reasons = refused.iter().map(|r| format!("change {}: {}", r.index + 1, r.reason)).collect::<Vec<_>>().join("\n");
                // Told why, and it proposed the very same thing again: a third call would be a third
                // copy, and the player's next turn is waiting on this.
                let same = reasons == told;
                told = reasons.clone();
                retry = Some((shown, reasons));
                if same {
                    break;
                }
            }
            // The model itself couldn't be reached: that's a real failure, and the error card offers
            // a retry.
            if failed_calls == 3 {
                return Err("the tracker couldn't be reached".into());
            }
            // It kept proposing something the world refuses. The changes it got right still happened
            // in the story (the hours that passed, the thing picked up), so those are kept and only
            // the refused ones are dropped, checked once more as a batch of their own.
            let unreadable = last.is_none();
            if let Some((deltas, bad)) = last {
                let keep: Vec<crate::world::delta::Delta> =
                    deltas.into_iter().enumerate().filter(|(i, _)| !bad.contains(i)).map(|(_, d)| d).collect();
                if !keep.is_empty() {
                    let mut w = lock(&world);
                    let rested = w.meta("rested")?.as_deref() == Some("1");
                    let from = w.journal_end()?;
                    w.set_turn(&reply.id, &variant)?;
                    let result = w.apply_tracked(&keep, &plain, directed, Some((&marker, &variant)));
                    w.set_turn("", "")?;
                    return match result? {
                        Ok(n) => {
                            eprintln!(
                                "[ai] tracker kept {n} change(s) and dropped {} the world refused: {}",
                                bad.len(),
                                keep.iter().map(|d| d.label()).collect::<Vec<_>>().join("; ")
                            );
                            applied(&w, from, &keep, rested).map(Some)
                        }
                        Err(_) => {
                            eprintln!("[ai] tracker gave up on this turn; the world stays as it was");
                            settle(&mut w)?;
                            Ok(None)
                        }
                    };
                }
            }
            // A failed parse is retryable. Never record an unapplied batch as successful.
            if unreadable {
                return Err("the tracker could not read the reply; retry to update the world".into());
            }
            eprintln!("[ai] tracker: no proposed change had sufficient evidence");
            settle(&mut lock(&world))?;
            Ok(None)
        }

        /// Keep the previous reply as the retry point until both enabled jobs have
        /// committed. A later turn never advances the world across a failed job on its own: only
        /// the player can choose to go on without it (StoryIn::skip_update), so a model that keeps
        /// failing can't end their story.
        pub(in crate::narration) async fn catch_up(&self, s: &StoryIn) -> Result<(), String> {
            if !s.systems.tracker && !s.systems.performer {
                return Ok(());
            }
            let Some(i) = s.history.iter().rposition(|m| m.role == "narrator") else { return Ok(()) };
            let reply = &s.history[i];
            if reply.epilogue
                || reply.afterword
                || reply.opening
                || output::planning(&reply.text)
                || compose::is_commentary(&s.history, i)
                || !s.history[..i].iter().rev().any(|m| m.role == "player" && !m.afterword)
            {
                return Ok(());
            }
            let variant = story::variant(&reply.text);
            let world = self.world(&s.chat_id)?;
            let missed =
                |job: &str| -> Result<bool, String> { Ok(lock(&world).meta(&format!("{job}:{}", reply.id))?.as_deref() != Some(variant.as_str())) };
            let track = s.systems.tracker && missed("tracked")?;
            let perform = s.systems.performer && missed("performed")?;
            if !track && !perform {
                return Ok(());
            }
            if s.skip_update.as_deref() == Some(reply.id.as_str()) {
                // Marked as read under this reply and version, like a reading that found nothing, so
                // no later sync tries it again and deleting or rerolling the reply takes it back.
                let mut w = lock(&world);
                w.set_turn(&reply.id, &variant)?;
                let marked = [("tracked", track), ("performed", perform)]
                    .into_iter()
                    .filter(|(_, missing)| *missing)
                    .try_for_each(|(job, _)| w.set_meta(&format!("{job}:{}", reply.id), &variant));
                w.set_turn("", "")?;
                marked?;
                eprintln!("[ai] the player went on without the world update for {}", reply.id);
                return Ok(());
            }
            let mut before = s.clone();
            before.history.truncate(i + 1);
            if track {
                tokio::time::timeout(PREP_LIMIT, self.track(&before))
                    .await
                    .map_err(|_| "world update pending: tracking timed out".to_owned())?
                    .map_err(|e| format!("world update pending: {e}"))?;
            }
            if perform {
                tokio::time::timeout(PREP_LIMIT, self.perform(&before))
                    .await
                    .map_err(|_| "world update pending: reactions timed out".to_owned())?
                    .map_err(|e| format!("world update pending: {e}"))?;
            }
            Ok(())
        }

        /// A card with scenario sections (Goal, Milestones, Endings, Timeline): the Scenarist turns
        /// them into conditions Rust checks, once per version of the card. Story setup, not
        /// journaled: the scenario belongs to the card, not to a turn.
        pub(in crate::narration) async fn compile_scenario(&self, s: &StoryIn) -> Result<(), String> {
            let Some(sections) = s.scenario_sections() else { return Ok(()) };
            let world = self.world(&s.chat_id)?;
            if !lock(&world).scenario_stale(&sections)? {
                return Ok(());
            }
            let prompt = compose::scenarist_prompt(s, &sections);
            let schema = crate::world::scenario::scenario_schema();
            let out: crate::world::scenario::Scenario =
                self.ask(queue::PREP, "scenarist", || profiles::data(SLOT_MISC, &prompt, 1500, 0.2, schema.clone())).await?;
            let mut w = lock(&world);
            w.set_turn("", "")?;
            eprintln!(
                "[ai] scenario: {} milestone(s), {} ending(s), {} timeline entr(ies)",
                out.milestones.len(),
                out.endings.len(),
                out.timeline.len()
            );
            w.set_scenario(&sections, out)
        }

        /// What a Scenario card sets in motion, read once per version of the card and its opening,
        /// in the background (world.rs). It's only needed once the story stalls.
        pub(in crate::narration) async fn find_pressures(self: Arc<Self>, s: Arc<StoryIn>) {
            // One read per story at a time: a sync while it's under way doesn't start another.
            static READING: StdMutex<Option<std::collections::HashSet<String>>> = StdMutex::new(None);
            if !lock(&READING).get_or_insert_with(Default::default).insert(s.chat_id.clone()) {
                return;
            }
            if let Err(e) = self.find_pressures_now(&s).await {
                eprintln!("[ai] pressures failed: {e}");
            }
            if let Some(r) = lock(&READING).as_mut() {
                r.remove(&s.chat_id);
            }
        }

        async fn find_pressures_now(&self, s: &StoryIn) -> Result<(), String> {
            let Some(opening) = s.history.first().filter(|m| m.role == "narrator" && !m.text.trim().is_empty()) else { return Ok(()) };
            let cards: String = s.cards().map(|c| format!("{}\n{}\n", c.name, crate::world::scenario::split(&c.description).0)).collect();
            let source = cards + &opening.text;
            let world = self.world(&s.chat_id)?;
            if !lock(&world).pressures_stale(&source)? {
                return Ok(());
            }
            let prompt = compose::pressures_prompt(s, &opening.text);
            let schema = crate::world::pressure::schema();
            let out: crate::world::pressure::PressuresIn =
                self.ask(queue::LIVES, "pressures", || profiles::data(SLOT_MISC, &prompt, 900, 0.4, schema.clone())).await?;
            // Kept unless the same card and opening were read meanwhile.
            let n = retry_busy(|| {
                let mut w = lock(&world);
                if !w.pressures_stale(&source)? {
                    return Ok(None);
                }
                w.set_turn("", "")?;
                w.set_pressures(&source, out.pressures.clone()).map(Some)
            })
            .await?;
            if let Some(n) = n {
                eprintln!("[ai] pressures: {n} in motion: {}", out.pressures.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(" | "));
            }
            Ok(())
        }

        /// While the player reads and types: people they've dealt with who've been out of sight for a
        /// day or more catch up on their own lives (the Performer's <offscreen>), a few at a time at
        /// idle priority. Thrown away if the story moves on meanwhile; the next quiet moment redoes it.
        pub(in crate::narration) async fn offscreen(self: Arc<Self>, s: Arc<StoryIn>, seq: u64) {
            if let Err(e) = self.offscreen_turn(&s, seq).await {
                eprintln!("[ai] offscreen failed: {e}");
            }
        }

        async fn offscreen_turn(&self, s: &StoryIn, seq: u64) -> Result<(), String> {
            let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword) else { return Ok(()) };
            let player_name = compose::clean(&s.player.name);
            let world = self.world(&s.chat_id)?;
            let (ids, here) = {
                let w = lock(&world);
                let here = w.player()?.map(|p| w.entity_location(p)).transpose()?.flatten();
                (w.offscreen_due(here, 4)?, here)
            };
            let variant = story::variant(&reply.text);
            for id in ids {
                if !self.is_current(&s.chat_id, seq) {
                    break;
                }
                let (job, places) = {
                    let w = lock(&world);
                    let cast = w.cast_block(&[id], &player_name, true)?;
                    let (pblock, places) = w.offscreen_places(&[id], here)?;
                    (format!("<offscreen/>\n<time>{}</time>\n{cast}\n{pblock}", crate::world::clock::describe(w.now()?)), places)
                };
                let prompt = compose::performer_prompt(s, &job);
                let schema = minds::offscreen_schema(&[id], &places);
                let out: CastOut<minds::Offscreen> = self
                    .ask(queue::LIVES, "performer offscreen", || profiles::data(engine::SLOT_PERFORMER, &prompt, 250, 0.6, schema.clone()))
                    .await?;
                retry_busy(|| {
                    let mut w = lock(&world);
                    if !self.is_current(&s.chat_id, seq) {
                        return Ok(0);
                    }
                    w.set_turn(&reply.id, &variant)?;
                    let r = (|| {
                        let tx = w.tx()?;
                        let n = w.apply_offscreen(&out.cast, &[id], &places, here)?;
                        tx.commit().map_err(|e| e.to_string())?;
                        Ok(n)
                    })();
                    w.set_turn("", "")?;
                    r
                })
                .await?;
            }
            Ok(())
        }

        /* Threads */

        /// While the player reads and types: the Archivist looks at the exchanges since it last
        /// looked and says which threads moved and which began (world.rs), three exchanges at
        /// a time until it has caught up. Applied under the newest narrator message and its version,
        /// like the tracker, so deleting or rerolling it undoes the changes. A reading the story moves
        /// on from is thrown away, and the next one starts from the same place.
        pub(in crate::narration) async fn keep_threads(self: Arc<Self>, s: Arc<StoryIn>, seq: u64) {
            // One reading per story at a time: syncs that follow each other closely (an edit, the
            // choices drawer, switching stories) each started one, and the Archivist read the same
            // exchange twice in a row (friend's logs, Dec 2026). The later sync's reading is the one
            // that matters. It isn't dropped, though: the one under way is thrown away once the
            // story has moved on, and with both gone what was said in between was never read when
            // someone played fast. The newest is kept and read next.
            let chat = s.chat_id.clone();
            {
                let mut reading = lock(&self.reading);
                if let Some(next) = reading.get_mut(&chat) {
                    *next = Some((s, seq));
                    return;
                }
                reading.insert(chat.clone(), None);
            }
            let mut job = (s, seq);
            loop {
                if let Err(e) = self.keep_threads_turn(&job.0, job.1).await {
                    eprintln!("[ai] archivist failed: {e}");
                }
                let mut reading = lock(&self.reading);
                match reading.get_mut(&chat).and_then(Option::take) {
                    Some(next) => job = next,
                    None => {
                        reading.remove(&chat);
                        return;
                    }
                }
            }
        }

        /// The next stretch of the story for the Archivist: from after the message it last looked at
        /// (`after`), three exchanges at most, ending on a reply. The last stretch always holds the
        /// whole newest exchange (a reroll is looked at again from its player turn).
        fn next_reading(h: &[compose::MessageIn], after: Option<usize>) -> std::ops::Range<usize> {
            const BATCH: usize = 6;
            if h.is_empty() {
                return 0..0;
            }
            let from = match after {
                Some(i) if i >= h.len() => h.iter().rposition(|m| m.role == "player").unwrap_or(h.len() - 1),
                Some(i) => i,
                // Include the introduction as context without splitting a third exchange.
                None if h[0].role == "narrator" && h.len() == BATCH + 1 => return 0..h.len(),
                None => 0,
            };
            if h.len() - from <= BATCH {
                return from..h.len();
            }
            let most = (from + BATCH).min(h.len());
            let end = (from + 1..=most).rev().find(|&e| h[e - 1].role == "narrator").unwrap_or(most);
            from..end
        }

        async fn keep_threads_turn(&self, s: &StoryIn, seq: u64) -> Result<(), String> {
            let h = &s.history;
            let Some(reply) = h.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword && !m.text.trim().is_empty()) else {
                return Ok(());
            };
            let variant = story::variant(&reply.text);
            let mark = |m: &compose::MessageIn| format!("{}:{}", m.id, story::variant(&m.text));
            let done = mark(reply);
            let world = self.world(&s.chat_id)?;
            // Resolve the saved cursor once per job. Advance by index after each
            // successful commit instead of rescanning a long transcript per batch.
            let mut after = {
                let upto = lock(&world).meta("threads_upto")?;
                if upto.as_deref() == Some(done.as_str()) {
                    return Ok(());
                }
                upto.as_deref().and_then(|u| u.rsplit_once(':')).and_then(|(id, version)| {
                    let i = h.iter().rposition(|m| m.id == id)?;
                    Some(if story::variant(&h[i].text) == version { i + 1 } else { i.saturating_sub(1) })
                })
            };
            // Every reading but the last moves on past at least one message.
            while self.is_current(&s.chat_id, seq) {
                let (ids, block, at, range) = {
                    let w = lock(&world);
                    let range = Self::next_reading(h, after);
                    let now = w.now()?;
                    // What was said a while ago is read as of then.
                    let at = if range.end == h.len() { now } else { w.told_at(&h[range.end - 1].id)?.unwrap_or(now) };
                    let (ids, block) = w.threads_for_keeper()?;
                    (ids, block, at, range)
                };
                let end = range.end;
                let upto = mark(&h[end - 1]);
                let story_text = compose::exchange(s, range, 2500);
                let started = std::time::Instant::now();
                let out: crate::world::threads::Keeping = if story_text.trim().is_empty() {
                    Default::default()
                } else {
                    let time = crate::world::clock::describe(at);
                    let prompt = compose::archivist_prompt(s, &format!("<time>{time}</time>\n{block}\n<story>\n{story_text}\n</story>"));
                    let schema = crate::world::threads::keeper_schema(&ids);
                    self.ask(queue::THREADS, "archivist", || profiles::data(engine::SLOT_ARCHIVIST, &prompt, 500, 0.2, schema.clone())).await?
                };
                let r = retry_busy(|| {
                    let mut w = lock(&world);
                    // Checked while holding the world, so a sync can't slip in between.
                    if !self.is_current(&s.chat_id, seq) {
                        return Ok(None);
                    }
                    w.set_turn(&reply.id, &variant)?;
                    let r = w.keep_reading(&out, &ids, at, &upto);
                    w.set_turn("", "")?;
                    r.map(Some)
                })
                .await?;
                let Some((changed, opened)) = r else { return Ok(()) };
                after = Some(end);
                // Only what the world took: new threads that repeat an open one aren't opened, and once
                // were listed here as if they had been.
                if !changed.is_empty() || !opened.is_empty() {
                    eprintln!(
                        "[ai] archivist ({}ms): {} moved, {} opened: {}",
                        started.elapsed().as_millis(),
                        changed.len(),
                        opened.len(),
                        changed
                            .iter()
                            .map(|&i| format!("#{} {}", out.update[i].id, out.update[i].status))
                            .chain(opened.iter().map(|&i| format!("+{} {}", out.open[i].kind, out.open[i].text)))
                            .collect::<Vec<_>>()
                            .join("; ")
                    );
                }
                if end == h.len() {
                    break;
                }
            }
            Ok(())
        }

        /// Every few days of story time, while the player reads and types: the Developer moves the
        /// wider world (world.rs). Applied under the newest narrator message and its
        /// version, so deleting it undoes the report. Thrown away if the story moves on meanwhile.
        pub(in crate::narration) async fn develop(self: Arc<Self>, s: Arc<StoryIn>, seq: u64) {
            if let Err(e) = self.develop_turn(&s, seq).await {
                eprintln!("[ai] developer failed: {e}");
            }
        }

        async fn develop_turn(&self, s: &StoryIn, seq: u64) -> Result<(), String> {
            let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword && !m.text.trim().is_empty()) else {
                return Ok(());
            };
            let variant = story::variant(&reply.text);
            let world = self.world(&s.chat_id)?;
            let player_name = compose::clean(&s.player.name);
            let (places, factions, job) = {
                let mut w = lock(&world);
                w.set_turn(&reply.id, &variant)?;
                let due = w.developer_due();
                w.set_turn("", "")?;
                if !due? {
                    return Ok(());
                }
                match w.developer_input(&mut Referee::new(), &player_name)? {
                    Some(x) => x,
                    None => return Ok(()),
                }
            };
            let prompt = compose::developer_prompt(s, &job);
            let schema = crate::world::developer::dev_schema(&places, &factions);
            let started = std::time::Instant::now();
            let out: crate::world::developer::Development =
                self.ask(queue::LIVES, "developer", || profiles::data(SLOT_MISC, &prompt, 900, 0.5, schema.clone())).await?;
            let r = retry_busy(|| {
                let mut w = lock(&world);
                if !self.is_current(&s.chat_id, seq) {
                    return Ok(None);
                }
                w.set_turn(&reply.id, &variant)?;
                let r = w.apply_development(&out, &places, &factions);
                w.set_turn("", "")?;
                r.map(Some)
            })
            .await?;
            let Some(r) = r else { return Ok(()) };
            eprintln!(
                "[ai] developer ({}ms): {} place(s) shifted: {}",
                started.elapsed().as_millis(),
                r,
                out.places.iter().map(|p| p.what.as_str()).collect::<Vec<_>>().join(" | ")
            );
            Ok(())
        }
    }
}

// endregion

// region: SQLite schema

const SCHEMA: &str = r###"-- WUPI world state, one file per story. Everything true in the story lives here.
-- Times are world minutes since the story began. Money is in base units (the smallest coin).

CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

/* Map: nested places (region > settlement > district > building > room, plus wilds, dungeons,
   waypoints) joined by routes. Doors and passages inside a building are routes too. */

CREATE TABLE IF NOT EXISTS factions (
    id        INTEGER PRIMARY KEY,
    name      TEXT NOT NULL,
    kind      TEXT NOT NULL,                   -- bandits, monsters, beasts, guild, kingdom, cult, ...
    strength  INTEGER NOT NULL DEFAULT 1,      -- 1..10
    hostile   INTEGER NOT NULL DEFAULT 0,
    region_id INTEGER
);

CREATE TABLE IF NOT EXISTS locations (
    id          INTEGER PRIMARY KEY,
    parent_id   INTEGER REFERENCES locations(id),
    kind        TEXT NOT NULL,                 -- region, settlement, district, building, room, wilds, dungeon, landmark, waypoint
    name        TEXT NOT NULL,
    summary     TEXT NOT NULL DEFAULT '',
    danger      INTEGER NOT NULL DEFAULT 0,    -- 0 safe .. 10 deadly
    origin      TEXT NOT NULL DEFAULT 'generated', -- authored | generated
    visited     INTEGER NOT NULL DEFAULT 0,
    occupant    INTEGER REFERENCES factions(id),   -- who holds it now (bandits moved into the old dungeon)
    updated_at  INTEGER NOT NULL DEFAULT 0,    -- last world minute this place was simulated
    built       INTEGER NOT NULL DEFAULT 1,    -- 0: only a name so far; the Cartographer fills it before the player arrives
    light       TEXT NOT NULL DEFAULT ''       -- bright, dim, dark
);
CREATE INDEX IF NOT EXISTS locations_parent ON locations(parent_id);

CREATE TABLE IF NOT EXISTS routes (
    id           INTEGER PRIMARY KEY,
    a            INTEGER NOT NULL REFERENCES locations(id),
    b            INTEGER NOT NULL REFERENCES locations(id),
    terrain      TEXT NOT NULL,                -- road, trail, forest, hills, mountain, swamp, desert, snow, river, sea, tunnel, door, passage, air
    distance_km  REAL NOT NULL,
    danger       INTEGER NOT NULL DEFAULT 0,
    concealment  INTEGER NOT NULL DEFAULT 0,   -- 0 obvious, higher = secret passage that must be found
    requires     TEXT,                         -- e.g. climbing, swimming, or an item type name
    one_way      INTEGER NOT NULL DEFAULT 0,   -- only a -> b
    blocked      INTEGER NOT NULL DEFAULT 0,
    waypoint_id  INTEGER REFERENCES locations(id) -- where you stand if something happens partway
);
CREATE INDEX IF NOT EXISTS routes_a ON routes(a);
CREATE INDEX IF NOT EXISTS routes_b ON routes(b);

/* People and creatures. Numbers here are never shown to the player, only their states. */

CREATE TABLE IF NOT EXISTS entities (
    id           INTEGER PRIMARY KEY,
    kind         TEXT NOT NULL,                -- player, npc, creature, group
    name         TEXT NOT NULL,
    location_id  INTEGER REFERENCES locations(id),
    tier         INTEGER NOT NULL DEFAULT 1,   -- power 1 (village kid) .. 10 (ancient dragon)
    health       INTEGER NOT NULL DEFAULT 100,
    stamina      INTEGER NOT NULL DEFAULT 100,
    alive        INTEGER NOT NULL DEFAULT 1,
    hostile      INTEGER NOT NULL DEFAULT 0,
    aware        INTEGER NOT NULL DEFAULT 0,   -- has noticed the player
    stealth      INTEGER NOT NULL DEFAULT 0,
    perception   INTEGER NOT NULL DEFAULT 0,
    wits         INTEGER NOT NULL DEFAULT 0,   -- how hard to fool or outthink
    important    INTEGER NOT NULL DEFAULT 0,   -- gets a mind and offscreen life
    faction_id   INTEGER REFERENCES factions(id),
    count        INTEGER NOT NULL DEFAULT 1,   -- groups: how many
    created_at   INTEGER NOT NULL DEFAULT 0,
    detail       TEXT NOT NULL DEFAULT '',     -- who or what they are, in a sentence
    tended       INTEGER NOT NULL DEFAULT 0,   -- wounds cleaned and bound since last hurt (npc::body)
    heal_carry   REAL NOT NULL DEFAULT 0,      -- healing and rest not yet a whole point
    rest_carry   REAL NOT NULL DEFAULT 0,
    hardship     REAL NOT NULL DEFAULT 0       -- real danger survived, toward the next tier (npc::growth)
);
CREATE INDEX IF NOT EXISTS entities_location ON entities(location_id);

CREATE TABLE IF NOT EXISTS npc_minds (
    entity_id    INTEGER PRIMARY KEY REFERENCES entities(id) ON DELETE CASCADE,
    personality  TEXT NOT NULL DEFAULT '',
    goals        TEXT NOT NULL DEFAULT '[]',   -- JSON list, short and long term
    activity     TEXT NOT NULL DEFAULT '',     -- what they are doing right now
    thoughts     TEXT NOT NULL DEFAULT '',
    attitude     TEXT NOT NULL DEFAULT 'neutral', -- toward the player, as a word
    honesty      INTEGER NOT NULL DEFAULT 50,  -- 0 liar .. 100 saint
    greed        INTEGER NOT NULL DEFAULT 50,  -- 0 generous .. 100 grasping
    home_id      INTEGER REFERENCES locations(id),
    updated_at   INTEGER NOT NULL DEFAULT 0,
    -- Hidden feelings toward the player, -10..10 (fear 0..10). Only ever shown as words.
    trust        INTEGER NOT NULL DEFAULT 0,
    affection    INTEGER NOT NULL DEFAULT 0,
    fear         INTEGER NOT NULL DEFAULT 0,
    intent       TEXT NOT NULL DEFAULT '',     -- what they mean to do next, hidden aims included
    deceiving    INTEGER NOT NULL DEFAULT 0,   -- means to lie to or mislead the player right now
    fight        TEXT NOT NULL DEFAULT '',     -- JSON: the Performer's plan for the current fight
    bond         TEXT NOT NULL DEFAULT ''      -- what the cards made them to the player (minds::BONDS), once given
);
/* What each person remembers about the player, one line per moment worth remembering. */
CREATE TABLE IF NOT EXISTS npc_memories (
    id           INTEGER PRIMARY KEY,
    entity_id    INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    at           INTEGER NOT NULL,
    source_turn  TEXT,
    text         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS npc_memories_entity ON npc_memories(entity_id);
CREATE INDEX IF NOT EXISTS npc_memory_turn ON npc_memories(source_turn, entity_id) WHERE source_turn IS NOT NULL;

/* Facts and beliefs (npc::knowledge): what happened, and who knows it. */
CREATE TABLE IF NOT EXISTS facts (
    id           INTEGER PRIMARY KEY,
    at           INTEGER NOT NULL,
    kind         TEXT NOT NULL,                -- theft, assault, killing, brawl, deceit, threat, claim, deed
    summary      TEXT NOT NULL,                -- one line, as it really happened (or as claimed)
    actor_id     INTEGER REFERENCES entities(id) ON DELETE SET NULL,
    victim_id    INTEGER REFERENCES entities(id) ON DELETE SET NULL,
    location_id  INTEGER REFERENCES locations(id) ON DELETE SET NULL,
    publicity    TEXT NOT NULL DEFAULT 'private', -- private, public
    juice        INTEGER NOT NULL DEFAULT 1,   -- 1 dull .. 5 the talk of the town
    crime        INTEGER NOT NULL DEFAULT 0
);
-- What the player did (payback, the Developer's deeds) is looked up every turn.
CREATE INDEX IF NOT EXISTS facts_actor ON facts(actor_id);
CREATE TABLE IF NOT EXISTS beliefs (
    entity_id    INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    fact_id      INTEGER NOT NULL REFERENCES facts(id) ON DELETE CASCADE,
    how          TEXT NOT NULL,                -- saw, told
    confidence   INTEGER NOT NULL DEFAULT 100, -- 0..100
    at           INTEGER NOT NULL,
    from_id      INTEGER,
    source_turn  TEXT,
    acted        TEXT NOT NULL DEFAULT '',     -- kept, told, reported, spread, blackmail
    PRIMARY KEY (entity_id, fact_id)
);
-- Who knows a given fact (payback looks for the victim's own people among them).
CREATE INDEX IF NOT EXISTS beliefs_fact ON beliefs(fact_id);
CREATE INDEX IF NOT EXISTS beliefs_turn ON beliefs(source_turn, entity_id) WHERE source_turn IS NOT NULL;
/* Maintain search from the journaled base tables, including undo and variant restores. */
CREATE VIRTUAL TABLE IF NOT EXISTS npc_memory_fts USING fts5(text, content='npc_memories', content_rowid='id', tokenize='porter unicode61');
CREATE TRIGGER IF NOT EXISTS personal_i AFTER INSERT ON npc_memories BEGIN
    INSERT INTO npc_memory_fts(rowid,text) VALUES(new.id,new.text);
END;
CREATE TRIGGER IF NOT EXISTS personal_d AFTER DELETE ON npc_memories BEGIN
    INSERT INTO npc_memory_fts(npc_memory_fts,rowid,text) VALUES('delete',old.id,old.text);
END;
CREATE TRIGGER IF NOT EXISTS personal_u AFTER UPDATE OF text ON npc_memories WHEN new.text IS NOT old.text BEGIN
    INSERT INTO npc_memory_fts(npc_memory_fts,rowid,text) VALUES('delete',old.id,old.text);
    INSERT INTO npc_memory_fts(rowid,text) VALUES(new.id,new.text);
END;
CREATE VIRTUAL TABLE IF NOT EXISTS fact_fts USING fts5(summary, content='facts', content_rowid='id', tokenize='porter unicode61');
CREATE TRIGGER IF NOT EXISTS fact_i AFTER INSERT ON facts BEGIN
    INSERT INTO fact_fts(rowid,summary) VALUES(new.id,new.summary);
END;
CREATE TRIGGER IF NOT EXISTS fact_d AFTER DELETE ON facts BEGIN
    INSERT INTO fact_fts(fact_fts,rowid,summary) VALUES('delete',old.id,old.summary);
END;
CREATE TRIGGER IF NOT EXISTS fact_u AFTER UPDATE OF summary ON facts WHEN new.summary IS NOT old.summary BEGIN
    INSERT INTO fact_fts(fact_fts,rowid,summary) VALUES('delete',old.id,old.summary);
    INSERT INTO fact_fts(rowid,summary) VALUES(new.id,new.summary);
END;
/* What a whole town has heard, as a share of it. */
CREATE TABLE IF NOT EXISTS hearsay (
    location_id  INTEGER NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
    fact_id      INTEGER NOT NULL REFERENCES facts(id) ON DELETE CASCADE,
    reach        REAL NOT NULL,
    at           INTEGER NOT NULL,
    PRIMARY KEY (location_id, fact_id)
);
/* Who the law of a settlement is looking for, and why. */
CREATE TABLE IF NOT EXISTS wanted (
    location_id  INTEGER NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
    entity_id    INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    fact_id      INTEGER NOT NULL REFERENCES facts(id) ON DELETE CASCADE,
    at           INTEGER NOT NULL,
    PRIMARY KEY (location_id, entity_id, fact_id)
);

CREATE TABLE IF NOT EXISTS relationships (
    a      INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    b      INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    state  TEXT NOT NULL,                      -- friend, rival, owes a favor, ...
    PRIMARY KEY (a, b)
);

/* Items */

CREATE TABLE IF NOT EXISTS item_types (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE,
    category    TEXT NOT NULL,                 -- lodging, food, drink, service, labor, clothing, tools, weapons, armor, materials, luxury, magic, animals, property
    base_value  INTEGER NOT NULL,              -- in base units, at an ordinary (modest) town
    tier        INTEGER NOT NULL DEFAULT 0,    -- gear power for weapons and armor
    weight      REAL NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS items (
    id           INTEGER PRIMARY KEY,
    type_id      INTEGER REFERENCES item_types(id),
    name         TEXT NOT NULL,
    owner_id     INTEGER REFERENCES entities(id),
    location_id  INTEGER REFERENCES locations(id),   -- when lying somewhere instead of carried
    quantity     INTEGER NOT NULL DEFAULT 1,
    quality      INTEGER NOT NULL DEFAULT 50,  -- 0 junk .. 100 masterwork
    equipped     INTEGER NOT NULL DEFAULT 0,
    concealment  INTEGER NOT NULL DEFAULT 0,
    category     TEXT NOT NULL DEFAULT '',     -- for items without a type: what kind of goods
    value        INTEGER NOT NULL DEFAULT 0,   -- for items without a type: base value, like item_types.base_value
    tier         INTEGER NOT NULL DEFAULT 0,   -- for items without a type: gear power
    for_sale     INTEGER NOT NULL DEFAULT 0,   -- part of a vendor's stock
    detail       TEXT NOT NULL DEFAULT '',
    dropped_at   INTEGER                       -- left on a body or the ground: when (scavengers come for it, world::sim)
);
CREATE INDEX IF NOT EXISTS items_owner ON items(owner_id);
CREATE INDEX IF NOT EXISTS items_location ON items(location_id);

/* What people can do. Skills have a hidden rank that grows with use and training (npc::growth);
   an ability's own rank is kept here too, as "ability:<id>". Abilities are special things a
   character can do, like magic. They cost nothing: how they turn out depends on the state the
   character is in, body and mood (npc::resolve). */
CREATE TABLE IF NOT EXISTS skills (
    entity_id     INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    skill         TEXT NOT NULL,
    level         INTEGER NOT NULL,            -- legacy: -1 weak, 0, 1 strong (rank replaces it)
    rank          INTEGER NOT NULL DEFAULT 1,  -- 0 untrained .. 5 master, shown only as a word
    practice      REAL NOT NULL DEFAULT 0,     -- toward the next rank
    practice_day  INTEGER NOT NULL DEFAULT 0,  -- story day of the last practice
    field_today   REAL NOT NULL DEFAULT 0,
    trained_today REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (entity_id, skill)
);

CREATE TABLE IF NOT EXISTS abilities (
    id         INTEGER PRIMARY KEY,
    entity_id  INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    detail     TEXT NOT NULL DEFAULT '',
    kind       TEXT NOT NULL DEFAULT 'other',   -- attack, defend, heal, move, sense, control, illusion, other
    fuel       TEXT NOT NULL DEFAULT '',        -- moods that strengthen it, comma separated
    power      TEXT NOT NULL DEFAULT 'moderate' -- minor, moderate, major, legendary
);
CREATE INDEX IF NOT EXISTS abilities_entity ON abilities(entity_id);

/* People who buy and sell. Their stock is the items they own marked for_sale. */
CREATE TABLE IF NOT EXISTS vendors (
    entity_id  INTEGER PRIMARY KEY REFERENCES entities(id) ON DELETE CASCADE,
    trades     TEXT NOT NULL DEFAULT '[]'      -- JSON list of categories they deal in
);

/* Fog of war: things in a place, and what the player knows. */

CREATE TABLE IF NOT EXISTS features (
    id           INTEGER PRIMARY KEY,
    location_id  INTEGER NOT NULL REFERENCES locations(id),
    kind         TEXT NOT NULL,                -- trap, secret_door, cache, clue, hazard, object, ...
    name         TEXT NOT NULL,
    detail       TEXT NOT NULL DEFAULT '',
    concealment  INTEGER NOT NULL DEFAULT 0,   -- 0 obvious
    danger       INTEGER NOT NULL DEFAULT 0,
    active       INTEGER NOT NULL DEFAULT 1    -- armed trap, unlooted cache
);
CREATE INDEX IF NOT EXISTS features_location ON features(location_id);

CREATE TABLE IF NOT EXISTS knowledge (
    subject     TEXT NOT NULL,                 -- location, route, feature, entity, item
    subject_id  INTEGER NOT NULL,
    state       TEXT NOT NULL,                 -- sensed (something is off), noticed, known
    since       INTEGER NOT NULL,
    PRIMARY KEY (subject, subject_id)
);

/* Economy */

CREATE TABLE IF NOT EXISTS settlements (
    location_id  INTEGER PRIMARY KEY REFERENCES locations(id),
    wealth       INTEGER NOT NULL DEFAULT 2,   -- 0 destitute .. 6 opulent
    size         INTEGER NOT NULL DEFAULT 2,   -- 0 hamlet .. 5 capital
    prosperity   REAL NOT NULL DEFAULT 1.0,    -- drifts with events
    unrest       INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS market (
    location_id  INTEGER NOT NULL REFERENCES locations(id),
    category     TEXT NOT NULL,
    supply       REAL NOT NULL DEFAULT 1.0,
    demand       REAL NOT NULL DEFAULT 1.0,
    PRIMARY KEY (location_id, category)
);

CREATE TABLE IF NOT EXISTS accounts (
    id          INTEGER PRIMARY KEY,           -- 0 is the world: money entering or leaving the economy
    owner_kind  TEXT NOT NULL,                 -- entity, holding, faction, world
    owner_id    INTEGER,
    name        TEXT NOT NULL
);
INSERT OR IGNORE INTO accounts (id, owner_kind, owner_id, name) VALUES (0, 'world', NULL, 'World');

CREATE TABLE IF NOT EXISTS ledger (
    id            INTEGER PRIMARY KEY,
    at            INTEGER NOT NULL,
    turn          TEXT NOT NULL DEFAULT '',
    from_account  INTEGER NOT NULL REFERENCES accounts(id),
    to_account    INTEGER NOT NULL REFERENCES accounts(id),
    amount        INTEGER NOT NULL CHECK (amount > 0),
    memo          TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS ledger_from ON ledger(from_account);
CREATE INDEX IF NOT EXISTS ledger_to ON ledger(to_account);

CREATE TABLE IF NOT EXISTS holdings (
    id           INTEGER PRIMARY KEY,
    kind         TEXT NOT NULL,                -- property, business, land, ship, settlement
    name         TEXT NOT NULL,
    location_id  INTEGER REFERENCES locations(id),
    owner_id     INTEGER REFERENCES entities(id),
    account_id   INTEGER REFERENCES accounts(id),
    value        INTEGER NOT NULL DEFAULT 0,
    income       INTEGER NOT NULL DEFAULT 0,   -- per day at normal prosperity
    upkeep       INTEGER NOT NULL DEFAULT 0,   -- per day
    condition    TEXT NOT NULL DEFAULT 'sound',
    -- Running it (world::holdings): size, how it prices or taxes, its name among customers, when
    -- it was last run, who rents it, and the last stretch's takings and costs.
    level        INTEGER NOT NULL DEFAULT 1,   -- 1..5
    policy       TEXT NOT NULL DEFAULT 'fair', -- businesses: cheap, fair, dear; settlements: low, fair, high, crushing
    reputation   REAL NOT NULL DEFAULT 5,      -- 0..10
    updated_at   INTEGER NOT NULL DEFAULT 0,
    tenant_id    INTEGER REFERENCES entities(id),
    rent         INTEGER NOT NULL DEFAULT 0,   -- per day, paid by the tenant to the owner
    recent       TEXT NOT NULL DEFAULT '{}'    -- JSON: takings, costs, days, trouble
);

/* People traveling with the player (npc::party): companions out of loyalty, hirelings for pay. */
CREATE TABLE IF NOT EXISTS party (
    entity_id    INTEGER PRIMARY KEY REFERENCES entities(id) ON DELETE CASCADE,
    role         TEXT NOT NULL DEFAULT 'companion', -- companion, hireling
    wage         INTEGER NOT NULL DEFAULT 0,   -- per day, hirelings
    paid_until   INTEGER NOT NULL DEFAULT 0,   -- world minute their wages cover
    status       TEXT NOT NULL DEFAULT 'with', -- with (follows the player), waiting (stays put), away (on an errand)
    joined_at    INTEGER NOT NULL,
    task         TEXT NOT NULL DEFAULT ''      -- what a hireling was taken on for
);

/* Tasks anyone is sent or hired to do (world::errands). Rust sets when they're due and rolls how
   it went when they are, by how suited the one sent is. */
CREATE TABLE IF NOT EXISTS errands (
    id             INTEGER PRIMARY KEY,
    agent_id       INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    kind           TEXT NOT NULL,              -- deliver, fetch, scout, spy, find, persuade, fight, guard, steal, other
    task           TEXT NOT NULL,
    target_loc     INTEGER REFERENCES locations(id),
    target_entity  INTEGER REFERENCES entities(id),
    item_id        INTEGER REFERENCES items(id),
    return_to      INTEGER REFERENCES locations(id),
    sent_at        INTEGER NOT NULL,
    due_at         INTEGER NOT NULL,
    fee            INTEGER NOT NULL DEFAULT 0,
    status         TEXT NOT NULL DEFAULT 'out', -- out, back, held (npc::captives), lost, absconded
    degree         TEXT NOT NULL DEFAULT '',
    report         TEXT NOT NULL DEFAULT '',
    told           INTEGER NOT NULL DEFAULT 0,
    overdue_told   INTEGER NOT NULL DEFAULT 0
);

/* Who works for whom (world::work): the player's jobs, and staff at holdings. */
CREATE TABLE IF NOT EXISTS jobs (
    id           INTEGER PRIMARY KEY,
    worker_id    INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    employer_id  INTEGER REFERENCES entities(id) ON DELETE SET NULL,
    holding_id   INTEGER REFERENCES holdings(id) ON DELETE CASCADE,
    role         TEXT NOT NULL,                -- worker, manager, guard, laborer, ...
    skill        TEXT NOT NULL DEFAULT '',
    wage         INTEGER NOT NULL DEFAULT 0,   -- per day
    since        INTEGER NOT NULL,
    status       TEXT NOT NULL DEFAULT 'active', -- active, quit, fired
    unpaid       INTEGER NOT NULL DEFAULT 0    -- days owed
);
CREATE INDEX IF NOT EXISTS jobs_holding ON jobs(holding_id);

/* Offscreen world */

CREATE TABLE IF NOT EXISTS projects (
    id           INTEGER PRIMARY KEY,
    kind         TEXT NOT NULL,                -- build, repair, research, craft, journey, scheme
    name         TEXT NOT NULL,
    location_id  INTEGER REFERENCES locations(id),
    owner_id     INTEGER REFERENCES entities(id),
    progress     REAL NOT NULL DEFAULT 0,      -- worker days done
    work_needed  REAL NOT NULL,                -- worker days total
    workers      INTEGER NOT NULL DEFAULT 1,
    status       TEXT NOT NULL DEFAULT 'active', -- active, done, stalled, abandoned
    result       TEXT NOT NULL DEFAULT '{}',   -- JSON: what exists once it's done
    updated_at   INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS events (
    id           INTEGER PRIMARY KEY,
    at           INTEGER NOT NULL,
    turn         TEXT NOT NULL DEFAULT '',
    kind         TEXT NOT NULL,
    location_id  INTEGER REFERENCES locations(id),
    data         TEXT NOT NULL DEFAULT '{}',
    seen         INTEGER NOT NULL DEFAULT 0    -- surfaced to the player yet
);
CREATE INDEX IF NOT EXISTS events_location ON events(location_id, seen);

/* Referee: every roll, so a reroll of the prose never rerolls the dice. */

CREATE TABLE IF NOT EXISTS rolls (
    id       INTEGER PRIMARY KEY,
    turn     TEXT NOT NULL,
    key      TEXT NOT NULL,
    at       INTEGER NOT NULL,
    chance   REAL NOT NULL,
    roll     REAL NOT NULL,
    degree   TEXT NOT NULL,
    UNIQUE (turn, key)
);

/* Undo: triggers on every story table write the SQL that reverses each change, tagged with the
   turn (message id) that made it. See world::undo. */

CREATE TABLE IF NOT EXISTS undo_state (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    turn     TEXT,                              -- NULL = not journaling
    variant  TEXT NOT NULL DEFAULT ''           -- which version of a rerolled message
);
INSERT OR IGNORE INTO undo_state (id, turn) VALUES (1, NULL);

CREATE TABLE IF NOT EXISTS undo_log (
    seq      INTEGER PRIMARY KEY,
    turn     TEXT NOT NULL,
    variant  TEXT NOT NULL DEFAULT '',
    sql      TEXT NOT NULL,                     -- reverses the change
    redo     TEXT NOT NULL DEFAULT ''           -- makes the change again
);
CREATE INDEX IF NOT EXISTS undo_log_turn ON undo_log(turn);

/* Changes of reroll versions that aren't on screen, kept so cycling back restores them
   instantly instead of redoing the work. */
CREATE TABLE IF NOT EXISTS undo_stash (
    id       INTEGER PRIMARY KEY,
    turn     TEXT NOT NULL,
    variant  TEXT NOT NULL,
    ord      INTEGER NOT NULL,
    sql      TEXT NOT NULL,
    redo     TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS undo_stash_turn ON undo_stash(turn, variant);

/* Major moments (entering a boss chamber, a fight starting). Try Again rewinds to just before
   the latest one. Journaled like everything else, so deleting the turn removes it. */
CREATE TABLE IF NOT EXISTS checkpoints (
    id      INTEGER PRIMARY KEY,
    turn    TEXT NOT NULL,
    reason  TEXT NOT NULL,
    at      INTEGER NOT NULL
);

/* Memory: keyword search (FTS5) + meaning search (sqlite-vec), merged with RRF. */

CREATE TABLE IF NOT EXISTS memories (
    id           INTEGER PRIMARY KEY,
    at           INTEGER NOT NULL,
    turn         TEXT NOT NULL DEFAULT '',
    kind         TEXT NOT NULL,                -- turn, scene, fact
    text         TEXT NOT NULL,
    importance   INTEGER NOT NULL DEFAULT 1,
    location_id  INTEGER REFERENCES locations(id),
    UNIQUE (turn, kind)
);
CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(text, content='memories', content_rowid='id', tokenize='porter unicode61');
CREATE VIRTUAL TABLE IF NOT EXISTS memories_vec USING vec0(embedding float[768] distance_metric=cosine);

/* Derived passages can be rebuilt. Their provenance and the player's corrections cannot.
   A negative time means no original timestamp was available in the imported transcript. */
CREATE TABLE IF NOT EXISTS memory_sources (
    turn TEXT PRIMARY KEY,
    revision TEXT NOT NULL,
    at INTEGER NOT NULL,
    place TEXT,
    ready INTEGER NOT NULL DEFAULT 1
);
INSERT OR IGNORE INTO memory_sources(turn, revision, at, place)
    SELECT m.turn, '', MIN(m.at), l.name FROM memories m LEFT JOIN locations l ON l.id=m.location_id
    WHERE m.kind='turn' OR m.kind LIKE 'turn.%' GROUP BY m.turn;
CREATE TABLE IF NOT EXISTS memory_edits (
    turn TEXT NOT NULL,
    revision TEXT NOT NULL,
    kind TEXT NOT NULL,
    replacement TEXT, /* NULL means forgotten */
    PRIMARY KEY(turn, revision, kind)
);
/* References handed to the assistant must never start pointing to another passage. */
CREATE TABLE IF NOT EXISTS memory_sequence (singleton INTEGER PRIMARY KEY CHECK(singleton=1), last_id INTEGER NOT NULL);
INSERT OR IGNORE INTO memory_sequence SELECT 1, COALESCE(MAX(id),0) FROM memories;
CREATE TABLE IF NOT EXISTS memory_pending (id INTEGER PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE);
INSERT OR IGNORE INTO memory_pending SELECT id FROM memories WHERE id NOT IN (SELECT rowid FROM memories_vec);
CREATE TABLE IF NOT EXISTS memory_encoder (singleton INTEGER PRIMARY KEY CHECK(singleton=1), model TEXT NOT NULL);

/* Codex search: the story's Codex entries, indexed the same way as memory. A copy of the card's
   Codex kept in step every turn; `embedded` marks rows whose vector is in codex_vec. */
CREATE TABLE IF NOT EXISTS codex (
    id           INTEGER PRIMARY KEY,
    entry        TEXT NOT NULL UNIQUE,         -- the entry's id on the card
    keywords     TEXT NOT NULL,                -- joined with ", "
    description  TEXT NOT NULL,
    embedded     INTEGER NOT NULL DEFAULT 0
);
CREATE VIRTUAL TABLE IF NOT EXISTS codex_fts USING fts5(keywords, description, content='codex', content_rowid='id', tokenize='porter unicode61');
CREATE VIRTUAL TABLE IF NOT EXISTS codex_vec USING vec0(embedding float[768] distance_metric=cosine);

-- What the story is carrying: objectives, promises, debts, grudges, mysteries, threats (world::threads).
CREATE TABLE IF NOT EXISTS threads (
    id          INTEGER PRIMARY KEY,
    kind        TEXT NOT NULL,
    text        TEXT NOT NULL,
    who         TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL DEFAULT 'open',
    note        TEXT NOT NULL DEFAULT '',
    due_at      INTEGER,
    overdue     INTEGER NOT NULL DEFAULT 0,
    opened_at   INTEGER NOT NULL,
    closed_at   INTEGER,
    rev         INTEGER NOT NULL DEFAULT 0,
    opened_rev  INTEGER NOT NULL DEFAULT 0,
    on_player   INTEGER NOT NULL DEFAULT 1,  -- it's the player character who has to do or pay it
    penalized   INTEGER NOT NULL DEFAULT 0   -- trust already lost over a missed deadline
);
CREATE INDEX IF NOT EXISTS threads_status ON threads(status);

/* What's affecting a body beyond its wounds (npc::effects): poison, sickness, drink, curses,
   blessings, wards, infection, lasting injuries. Times are absolute; NULL until lasts until cured. */
CREATE TABLE IF NOT EXISTS effects (
    id         INTEGER PRIMARY KEY,
    entity_id  INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    kind       TEXT NOT NULL,
    strength   REAL NOT NULL DEFAULT 0,     -- added to every check and fight
    harm       REAL NOT NULL DEFAULT 0,     -- health lost per hour
    since      INTEGER NOT NULL,
    until      INTEGER,
    carry      REAL NOT NULL DEFAULT 0,
    lasting    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS effects_entity ON effects(entity_id);

-- Story events are append-only inside a turn. Undo removes them and restores the previous view.
CREATE TABLE IF NOT EXISTS episodes (
 id INTEGER PRIMARY KEY, turn TEXT NOT NULL, variant TEXT NOT NULL,
 at INTEGER NOT NULL, place INTEGER, actor INTEGER NOT NULL, kind TEXT NOT NULL,
 subject TEXT NOT NULL, detail TEXT NOT NULL, visible INTEGER NOT NULL, until_at INTEGER
);
CREATE INDEX IF NOT EXISTS episode_actor ON episodes(actor,kind,subject,id);
CREATE INDEX IF NOT EXISTS episode_active ON episodes(kind,until_at,actor) WHERE until_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS episode_latest ON episodes(actor,kind,id);
CREATE INDEX IF NOT EXISTS episode_visible ON episodes(id) WHERE visible=1;
CREATE INDEX IF NOT EXISTS episode_place ON episodes(place,visible,id);
CREATE INDEX IF NOT EXISTS episode_turn ON episodes(turn,kind);
CREATE INDEX IF NOT EXISTS episode_kind ON episodes(kind,id);
CREATE TABLE IF NOT EXISTS personal_vectors (
 memory_id INTEGER PRIMARY KEY, embedding BLOB NOT NULL
);
-- The idle worker reads only backlog, including on a long established save.
CREATE TABLE IF NOT EXISTS personal_pending (memory_id INTEGER PRIMARY KEY);
INSERT OR IGNORE INTO personal_pending SELECT id FROM npc_memories WHERE
 (text LIKE 'Heard % say (%claim):%' OR text LIKE 'Witnessed:%')
 AND NOT EXISTS(SELECT 1 FROM personal_vectors WHERE memory_id=npc_memories.id);
CREATE TRIGGER IF NOT EXISTS queue_personal AFTER INSERT ON npc_memories
 WHEN NEW.text LIKE 'Heard % say (%claim):%' OR NEW.text LIKE 'Witnessed:%' BEGIN
 INSERT OR IGNORE INTO personal_pending VALUES(NEW.id);
END;
CREATE TRIGGER IF NOT EXISTS indexed_personal AFTER INSERT ON personal_vectors BEGIN
 DELETE FROM personal_pending WHERE memory_id=NEW.memory_id;
END;
CREATE TRIGGER IF NOT EXISTS reindex_personal AFTER DELETE ON personal_vectors BEGIN
 INSERT OR IGNORE INTO personal_pending SELECT id FROM npc_memories WHERE id=OLD.memory_id
 AND (text LIKE 'Heard % say (%claim):%' OR text LIKE 'Witnessed:%');
END;
-- Derived rows never survive a deletion, revision, or a reused row id.
CREATE TRIGGER IF NOT EXISTS drop_personal_vector AFTER DELETE ON npc_memories BEGIN
 DELETE FROM personal_vectors WHERE memory_id=OLD.id;
 DELETE FROM personal_pending WHERE memory_id=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS change_personal_vector AFTER UPDATE OF text,entity_id ON npc_memories BEGIN
 DELETE FROM personal_vectors WHERE memory_id=OLD.id;
 DELETE FROM personal_pending WHERE memory_id=OLD.id;
 INSERT OR IGNORE INTO personal_pending SELECT NEW.id WHERE NEW.text LIKE 'Heard % say (%claim):%' OR NEW.text LIKE 'Witnessed:%';
END;
CREATE TABLE IF NOT EXISTS story_settings (id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL, options TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS evidence_notes (
 id INTEGER PRIMARY KEY, owner INTEGER NOT NULL, source TEXT NOT NULL, original TEXT NOT NULL,
 correction TEXT NOT NULL, UNIQUE(owner,source,original)
);
"###;

// endregion
