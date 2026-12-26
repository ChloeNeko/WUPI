//! The world engine. Everything true in a story lives here, in one SQLite file per story:
//! the map, who is where, what they carry, what the player knows, money, time, rolls, memory.
//!
//! The rule: AI jobs only ever propose. Rust checks every proposal against this state, decides
//! outcomes with the referee, and hands the narrator nothing but the facts.

pub mod amounts;
pub mod assist;
pub mod body;
pub mod build;
pub mod captives;
pub mod clock;
pub(crate) mod continuity;
pub(crate) mod journal;
pub mod crafting;
pub mod delta;
pub mod developer;
pub mod disguise;
pub mod economy;
pub mod effects;
pub mod errands;
pub mod events;
pub mod fog;
pub mod growth;
pub mod happenings;
pub mod holdings;
pub(crate) mod items;
pub mod knowledge;
pub mod legacy;
pub mod map;
pub mod memory;
pub mod meters;
pub mod minds;
pub(crate) mod perceptions;
pub mod party;
pub mod pressure;
pub mod referee;
pub mod resolve;
pub mod scenario;
pub(crate) mod scene_change;
pub mod sim;
pub mod speech;
pub mod tactics;
pub mod theft;
pub mod threads;
pub mod undo;
pub mod words;
pub mod work;

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

const SCHEMA: &str = include_str!("schema.sql");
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
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(err)?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e| format!("its world is damaged: {e}"))?;
    if version > VERSION {
        return Err("it was saved by a newer WUPI".into());
    }
    let mut stmt = db.prepare("PRAGMA quick_check").map_err(|e| format!("its world is damaged: {e}"))?;
    let found = stmt.query_map([], |r| r.get::<_, String>(0)).and_then(|rows| rows.collect::<std::result::Result<Vec<_>, _>>()).map_err(|e| format!("its world is damaged: {e}"))?;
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

    /// A throwaway world for tests.
    #[cfg(test)]
    pub fn in_memory() -> Result<World> {
        memory::register_vec();
        Self::init(Connection::open_in_memory().map_err(err)?)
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
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON; PRAGMA busy_timeout=10000;")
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
                if let Err(e) = db.execute(s, []) && !["duplicate column", "no such table"].iter().any(|k| e.to_string().contains(k)) {
                    return Err(format!("this save couldn't be brought up to date: {e}"));
                }
            }
            db.execute_batch(SCHEMA).map_err(err)?;
            if version > 0 && version < 17 {
                db.execute_batch("INSERT INTO npc_memory_fts(npc_memory_fts) VALUES('rebuild');
                                  INSERT INTO fact_fts(fact_fts) VALUES('rebuild');").map_err(err)?;
            }
            undo::install(&db)?;
            db.execute_batch(&format!("PRAGMA user_version = {VERSION}")).map_err(err)?;
            migration.commit().map_err(err)?;
        }
        // Show temporary routines and moods consistently to the performer,
        // assistant, scouts and scene builder without replacing long-term activity.
        db.execute_batch("CREATE TEMP VIEW IF NOT EXISTS current_minds AS
          SELECT m.*,
          COALESCE((SELECT CASE WHEN x.until_at > COALESCE((SELECT CAST(value AS INTEGER) FROM meta WHERE key='clock'),480)
                    AND x.place=(SELECT location_id FROM entities WHERE id=m.entity_id) THEN x.detail END
                    FROM episodes x WHERE x.actor=m.entity_id AND x.kind='routine' AND x.subject='activity'
                    ORDER BY x.id DESC LIMIT 1), m.activity) AS doing,
          CASE WHEN (SELECT x.until_at <= COALESCE((SELECT CAST(value AS INTEGER) FROM meta WHERE key='clock'),480)
              AND x.detail=m.thoughts FROM episodes x WHERE x.actor=m.entity_id AND x.kind='emotion' AND x.subject='mood'
              ORDER BY x.id DESC LIMIT 1) THEN '' ELSE m.thoughts END AS feeling
          FROM npc_minds m;").map_err(err)?;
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
        self.db
            .query_row("SELECT id FROM entities WHERE kind = 'player' ORDER BY id LIMIT 1", [], |r| r.get(0))
            .optional()
            .map_err(err)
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
        self.db
            .query_row("SELECT location_id FROM entities WHERE id = ?1", params![id], |r| r.get(0))
            .map_err(err)
    }

    pub fn move_entity(&self, id: i64, location: i64) -> Result<()> {
        if self.player()? == Some(id) && let Some(from) = self.entity_location(id)? {
            self.leave(from, location)?;
        }
        self.put(id, location)
    }

    /// `move_entity` for someone already on their way: the road, and not the place they left when
    /// they set out, is where the time since went.
    pub(super) fn put(&self, id: i64, location: i64) -> Result<()> {
        self.db
            .execute("UPDATE entities SET location_id = ?2 WHERE id = ?1", params![id, location])
            .map(|_| ())
            .map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_and_reopens() {
        let dir = std::env::temp_dir().join(format!("wupi-world-test-{}", std::process::id()));
        let path = dir.join("w.db");
        {
            let w = World::open(&path).unwrap();
            w.set_meta("hello", "world").unwrap();
        }
        let w = World::open(&path).unwrap();
        assert_eq!(w.meta("hello").unwrap().as_deref(), Some("world"));
        drop(w);
        let _ = std::fs::remove_dir_all(dir);
    }
}
