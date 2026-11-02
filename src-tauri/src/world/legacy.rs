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

use super::{err, Result, World};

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

    /// Turns a forked world into the start of a new life: the old hero becomes history, time
    /// moves on, and a new player exists. Returns the new player's entity id. Not undoable: it's
    /// the new story's starting point.
    pub fn begin_new_life(&mut self, minutes: i64, name: &str) -> Result<i64> {
        self.set_turn("", "")?;
        let tx = self.db.unchecked_transaction().map_err(err)?;
        let fallen: Vec<(i64, String)> = {
            let mut stmt = self.db.prepare("SELECT id, name FROM entities WHERE kind = 'player'").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        self.db.execute("UPDATE entities SET kind = 'fallen' WHERE kind = 'player'", []).map_err(err)?;
        // What the last hero saw firsthand, the next one only knows from tales.
        self.db.execute("UPDATE knowledge SET state = 'noticed' WHERE state = 'known'", []).map_err(err)?;
        // The old story's turns are history now, not messages in this story.
        self.db.execute("UPDATE memories SET kind = 'legacy' WHERE kind = 'turn'", []).map_err(err)?;
        // A fresh journal for the new story.
        self.db
            .execute_batch(
                "DELETE FROM undo_log; DELETE FROM undo_stash; DELETE FROM checkpoints; DELETE FROM rolls; DELETE FROM meta WHERE key = 'death_turn';",
            )
            .map_err(err)?;
        self.advance(minutes)?;
        self.log_event("new_life", None, json!({ "fallen": fallen.iter().map(|f| json!({ "id": f.0, "name": f.1 })).collect::<Vec<_>>(), "minutes": minutes }))?;
        let id = self.add_entity("player", name, None, 1)?;
        tx.commit().map_err(err)?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::super::clock::DAY;
    use super::*;

    #[test]
    fn a_new_life_in_the_same_world() {
        let dir = std::env::temp_dir().join(format!("wupi-legacy-{}", std::process::id()));
        let mut old = World::open(&dir.join("old.db")).unwrap();
        let town = old.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        let hero = old.add_entity("player", "Rook", Some(town), 1).unwrap();
        old.learn("location", town, "known").unwrap();
        old.set_turn("m1", "").unwrap();
        old.db.execute("UPDATE entities SET alive = 0 WHERE id = ?1", params![hero]).unwrap();
        old.record_death().unwrap();
        old.set_turn("", "").unwrap();
        old.remember("m1", "turn", "Rook fell to the dragon of Grimhold.", 1, None, None).unwrap();
        let t0 = old.now().unwrap();

        old.fork(&dir.join("new.db")).unwrap();
        let mut new = World::open(&dir.join("new.db")).unwrap();
        let p = new.begin_new_life(3 * 365 * DAY, "Wren").unwrap();

        // The new world moved on; the old save didn't.
        assert_eq!(new.now().unwrap(), t0 + 3 * 365 * DAY);
        assert_eq!(old.now().unwrap(), t0);
        assert!(old.fate().unwrap().dead);
        assert!(!new.fate().unwrap().dead);
        assert_eq!(new.player().unwrap(), Some(p));
        let kind: String = new.db.query_row("SELECT kind FROM entities WHERE id = ?1", params![hero], |r| r.get(0)).unwrap();
        assert_eq!(kind, "fallen");
        assert_eq!(new.knowledge("location", town).unwrap().as_deref(), Some("noticed"));
        assert!(new.logged_turns().unwrap().is_empty());
        // The world still remembers, but those memories survive the new story's cleanup.
        assert!(new.memory_turns("turn").unwrap().is_empty());
        assert_eq!(new.recall("dragon Grimhold", None, 3, &Default::default()).unwrap().len(), 1);
        drop(old);
        drop(new);
        let _ = std::fs::remove_dir_all(dir);
    }
}
