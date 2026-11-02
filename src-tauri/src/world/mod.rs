//! The world engine. Everything true in a story lives here, in one SQLite file per story:
//! the map, who is where, what they carry, what the player knows, money, time, rolls, memory.
//!
//! The rule: AI jobs only ever propose. Rust checks every proposal against this state, decides
//! outcomes with the referee, and hands the narrator nothing but the facts.

// Most of this is the engine API the interpreter, tracker, archivist and the rest will call
// once their prompts exist. Until then parts of it are only exercised by the tests.
#![allow(dead_code)]

pub mod build;
pub mod clock;
pub mod delta;
pub mod economy;
pub mod fog;
pub mod legacy;
pub mod map;
pub mod memory;
pub mod referee;
pub mod resolve;
pub mod sim;
pub mod speech;
pub mod undo;

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

const SCHEMA: &str = include_str!("schema.sql");
/// Bump when the schema changes; the schema is written with IF NOT EXISTS so it reapplies safely,
/// and the undo triggers are rebuilt to match the new columns.
const VERSION: i64 = 4;

pub type Result<T> = std::result::Result<T, String>;

pub(crate) fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub struct World {
    pub db: Connection,
    /// The turn being resolved. Rolls are stored under it so rerolling the prose keeps the dice.
    pub turn: String,
}

impl World {
    pub fn open(path: &Path) -> Result<World> {
        memory::register_vec();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        Self::init(Connection::open(path).map_err(err)?)
    }

    /// A throwaway world for tests.
    pub fn in_memory() -> Result<World> {
        memory::register_vec();
        Self::init(Connection::open_in_memory().map_err(err)?)
    }

    fn init(db: Connection) -> Result<World> {
        // Recursive triggers make INSERT OR REPLACE journal the row it replaces.
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;")
            .map_err(err)?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(err)?;
        if version < VERSION {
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
            for s in alters {
                let _ = db.execute(s, []);
            }
            db.execute_batch(SCHEMA).map_err(err)?;
            undo::install(&db)?;
            db.execute_batch(&format!("PRAGMA user_version = {VERSION}")).map_err(err)?;
        }
        // Never leave journaling on from a crash mid turn.
        db.execute("UPDATE undo_state SET turn = NULL WHERE id = 1", []).map_err(err)?;
        Ok(World { db, turn: String::new() })
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.db
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| r.get(0))
            .optional()
            .map_err(err)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.db
            .execute("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value])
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
