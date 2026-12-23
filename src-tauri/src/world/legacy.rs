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

    /// Readies a forked world for the same story carrying on inside a World or Scenario. Nothing
    /// in it changes: every place, person and memory made so far stays. A Scenario's days count
    /// from today, or a story already weeks old would arrive past all its deadlines.
    pub fn enter_setting(&mut self, scenario: bool) -> Result<()> {
        self.set_turn("", "")?;
        if scenario {
            self.set_meta("scenario_day0", &(super::clock::day(self.now()?) - 1).to_string())?;
        }
        Ok(())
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
        self.db
            .execute("UPDATE memories SET kind = 'legacy' || substr(kind, 5) WHERE kind = 'turn' OR kind LIKE 'turn.%'", [])
            .map_err(err)?;
        self.db.execute_batch("DELETE FROM memory_sources; DELETE FROM memory_edits;").map_err(err)?;
        // The new hero is a stranger. People keep their memories of the fallen one, as that.
        let names = fallen.iter().map(|f| f.1.as_str()).collect::<Vec<_>>().join(" and ");
        self.db
            .execute("UPDATE npc_memories SET text = 'Of ' || ?1 || ', who died: ' || text WHERE text NOT LIKE 'Of %, who died: %'", params![names])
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
            let mut stmt = self.db.prepare("SELECT id, location_id FROM entities WHERE hostile = 1 AND kind IN ('npc', 'group') AND location_id IS NOT NULL").map_err(err)?;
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
                "UPDATE entities SET location_id = (SELECT return_to FROM errands r WHERE r.agent_id = entities.id AND r.status = 'out' AND r.return_to IS NOT NULL ORDER BY r.id DESC LIMIT 1)
                   WHERE id IN (SELECT agent_id FROM errands WHERE status = 'out' AND return_to IS NOT NULL);
                 UPDATE errands SET status = 'absconded', told = 1, overdue_told = 1 WHERE status = 'out';
                 DELETE FROM party;
                 UPDATE jobs SET status = 'quit' WHERE status = 'active' AND (worker_id IN (SELECT id FROM entities WHERE kind = 'fallen')
                   OR employer_id IN (SELECT id FROM entities WHERE kind = 'fallen')
                   OR holding_id IN (SELECT id FROM holdings WHERE owner_id IN (SELECT id FROM entities WHERE kind = 'fallen') OR tenant_id IN (SELECT id FROM entities WHERE kind = 'fallen')));
                 UPDATE holdings SET tenant_id = NULL, rent = 0 WHERE tenant_id IN (SELECT id FROM entities WHERE kind = 'fallen');
                 UPDATE holdings SET owner_id = NULL WHERE owner_id IN (SELECT id FROM entities WHERE kind = 'fallen');
                 DELETE FROM meta WHERE key IN ('fed_at', 'drank_at', 'disguise', 'cured_ok');",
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
        self.set_meta("scenario_day0", &(super::clock::day(self.now()?) - 1).to_string())?;
        self.db.execute("DELETE FROM meta WHERE key IN ('ending', 'ending_untold')", []).map_err(err)?;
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
        let inn = old.add_holding("inn", "The Last Ember", Some(town), Some(hero), 50000, 0, 0).unwrap();
        let cook = old.add_entity("npc", "Bram", Some(town), 1).unwrap();
        let friend = old.add_entity("npc", "Sela", Some(town), 2).unwrap();
        old.db.execute("INSERT INTO jobs (worker_id, holding_id, role, since) VALUES (?1, ?2, 'worker', 0)", params![cook, inn]).unwrap();
        old.db.execute("INSERT INTO party (entity_id, joined_at) VALUES (?1, 0)", params![friend]).unwrap();
        old.set_meta("disguise", "{}").unwrap();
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
        // The fallen hero's company and property don't pass to a stranger.
        let owner: Option<i64> = new.db.query_row("SELECT owner_id FROM holdings WHERE id = ?1", params![inn], |r| r.get(0)).unwrap();
        assert_eq!(owner, None);
        let job: String = new.db.query_row("SELECT status FROM jobs WHERE worker_id = ?1", params![cook], |r| r.get(0)).unwrap();
        assert_eq!(job, "quit");
        assert!(new.party().unwrap().is_empty());
        assert!(new.disguise().unwrap().is_none());
        assert!(new.logged_turns().unwrap().is_empty());
        // The world still remembers, but those memories survive the new story's cleanup.
        assert!(new.memory_turns("turn").unwrap().is_empty());
        assert_eq!(new.recall("dragon Grimhold", None, 3, &Default::default()).unwrap().len(), 1);
        drop(old);
        drop(new);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_story_brought_into_a_setting_keeps_everything_it_had() {
        let dir = std::env::temp_dir().join(format!("wupi-setting-{}", std::process::id()));
        let mut old = World::open(&dir.join("old.db")).unwrap();
        let home = old.add_location(None, "settlement", "Fernhollow", 0, "authored").unwrap();
        let hero = old.add_entity("player", "Rook", Some(home), 1).unwrap();
        let mira = old.add_entity("npc", "Mira", Some(home), 1).unwrap();
        old.set_turn("m1", "").unwrap();
        old.advance(9 * DAY).unwrap();
        old.db.execute("INSERT INTO items (name, owner_id) VALUES ('silver locket', ?1)", params![mira]).unwrap();
        old.set_turn("", "").unwrap();
        old.remember("m1", "turn", "Mira showed Rook the locket.", 1, None, None).unwrap();
        let day = super::super::clock::day(old.now().unwrap());

        for (file, scenario) in [("world.db", false), ("scenario.db", true)] {
            old.fork(&dir.join(file)).unwrap();
            let mut new = World::open(&dir.join(file)).unwrap();
            new.enter_setting(scenario).unwrap();
            assert_eq!(new.now().unwrap(), old.now().unwrap());
            assert_eq!(new.player().unwrap(), Some(hero));
            assert_eq!(new.entity_location(hero).unwrap(), Some(home));
            assert_eq!(new.location_name(home).unwrap(), "Fernhollow");
            assert_eq!(new.recall("locket", None, 3, &Default::default()).unwrap().len(), 1);
            // Its turns are still this story's turns: deleting one takes it back here too.
            assert_eq!(new.logged_turns().unwrap(), ["m1"]);
            let day0: i64 = new.meta("scenario_day0").unwrap().map_or(0, |d| d.parse().unwrap());
            assert_eq!(day0, if scenario { day - 1 } else { 0 });
            new.undo(&["m1".into()]).unwrap();
            let left: i64 = new.db.query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0)).unwrap();
            assert_eq!(left, 0);
        }
        // The first save is untouched by any of it.
        let kept: i64 = old.db.query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, 1);
        assert_eq!(old.meta("scenario_day0").unwrap(), None);
        drop(old);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_new_hero_is_a_stranger_to_the_last_ones_enemies() {
        let mut w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Tarnwick", 2, "authored").unwrap();
        let quay = w.add_location(Some(town), "dock", "Stone Quay", 2, "authored").unwrap();
        let woods = w.add_location(None, "wilds", "Deep Woods", 6, "authored").unwrap();
        let _old = w.add_entity("player", "Sefa", Some(quay), 2).unwrap();
        let thug = w.add_entity("npc", "Gaffman", Some(quay), 2).unwrap();
        let wolf = w.add_entity("creature", "Grey Wolf", Some(woods), 2).unwrap();
        w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id IN (?1, ?2)", params![thug, wolf]).unwrap();
        w.begin_new_life(14 * DAY, "Tansy").unwrap();
        let flags = |id: i64| w.db.query_row("SELECT hostile, aware FROM entities WHERE id = ?1", params![id], |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?))).unwrap();
        assert_eq!(flags(thug), (false, false), "a thug in town doesn't go for a stranger on sight");
        assert_eq!(flags(wolf), (true, false), "a wolf is still a wolf, it just hasn't seen her yet");
    }
}
