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
        const PLOT: [&str; 11] = [
            "scenario", "scenario_hash", "scenario_day0", "ending", "ending_untold", "pressures", "pressures_hash", "pressure_next", "pressure_stage", "stall_quiet",
            // Every milestone and timeline mark (scenario.rs).
            "scn:*",
        ];
        for key in PLOT {
            self.db.execute("DELETE FROM meta WHERE key GLOB ?1", params![key]).map_err(err)?;
            // Out of the journal too, and out of the versions put aside: undoing or cycling an
            // older turn would bring the old plot's marks back, or act on whatever has since
            // taken their rows. One of an entry's two halves always names the key (undo.rs).
            let quoted = if key.ends_with('*') { format!("'{key}") } else { format!("'{key}',*") };
            let insert = format!("INSERT INTO \"meta\" (rowid,\"key\",\"value\") VALUES([0-9]*,{quoted}");
            let update = format!("UPDATE \"meta\" SET \"key\"={quoted}");
            for table in ["undo_log", "undo_stash"] {
                self.db
                    .execute(&format!("DELETE FROM {table} WHERE sql GLOB ?1 OR redo GLOB ?1 OR sql GLOB ?2 OR redo GLOB ?2"), params![insert, update])
                    .map_err(err)?;
            }
        }
        self.set_meta("scenario_day0", &(super::clock::day(self.now()?) - 1).to_string())?;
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
        self.db
            .execute("UPDATE memories SET kind = 'legacy' || substr(kind, 5) WHERE kind = 'turn' OR kind LIKE 'turn.%'", [])
            .map_err(err)?;
        // A copied world must not revive excluded testimony by prefixing its
        // text and throwing away the associated editorial decisions.
        self.db.execute("DELETE FROM npc_memories WHERE EXISTS (SELECT 1 FROM evidence_notes x
            WHERE x.owner=npc_memories.entity_id AND x.source=npc_memories.source_turn AND x.original=npc_memories.text)", []).map_err(err)?;
        self.db.execute_batch("DELETE FROM memory_sources; DELETE FROM memory_edits; DELETE FROM story_settings; DELETE FROM personal_vectors; DELETE FROM evidence_notes; DELETE FROM episodes;").map_err(err)?;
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
    use super::super::pressure::Lull;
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
    fn a_story_brought_out_of_a_scenario_leaves_its_plot_behind() {
        let flood = serde_json::from_value::<super::super::scenario::Scenario>(json!({
            "goal": "", "milestones": [{ "name": "Warned", "when": [{ "kind": "day", "value": 1 }] }],
            "endings": [{ "name": "The valley drowns", "kind": "bad", "when": [{ "kind": "day", "value": 3 }] }],
            "timeline": [{ "day": 2, "hour": 0, "what": "The dam cracks.", "place": "" }, { "day": 20, "hour": 0, "what": "The dam breaks.", "place": "" }]
        }))
        .unwrap();
        let river: super::super::pressure::Pressure = serde_json::from_value(json!({ "name": "The river", "sign": "Water rises.", "arrives": "It floods." })).unwrap();
        let plot = |w: &World| -> i64 {
            w.db.query_row("SELECT COUNT(*) FROM meta WHERE key LIKE 'scn:%' OR key LIKE 'pressure%' OR key IN ('scenario', 'scenario_hash', 'ending', 'ending_untold')", [], |r| r.get(0)).unwrap()
        };
        // Brought along before its ending, and after it.
        for days in [1, 9] {
            let mut w = World::in_memory().unwrap();
            let home = w.add_location(None, "settlement", "Fernhollow", 0, "authored").unwrap();
            w.add_entity("player", "Rook", Some(home), 1).unwrap();
            w.set_scenario("flood", flood.clone()).unwrap();
            w.set_pressures("flood", vec![river.clone()]).unwrap();
            w.set_turn("m1", "").unwrap();
            w.advance(days * DAY).unwrap();
            w.set_meta("kept", "before").unwrap();
            w.advance_scenario().unwrap();
            w.stall_step(Lull::Quiet).unwrap();
            // Told once: this one leaves the world in a turn, which the journal would put back.
            w.set_turn("m2", "").unwrap();
            w.ending_note(None).unwrap();
            w.set_meta("kept", "after").unwrap();
            assert_eq!(w.meta("ending").unwrap().is_some(), days == 9);
            assert!(plot(&w) > 4);

            w.enter_setting(true).unwrap();
            assert_eq!(plot(&w), 0);
            w.advance(30 * DAY).unwrap();
            assert!(w.advance_scenario().unwrap().is_empty());
            assert_eq!(w.meta("ending").unwrap(), None);
            // The next Scenario starts from its own Day 1 with nothing reached.
            let today = super::super::clock::day(w.now().unwrap());
            w.enter_setting(true).unwrap();
            assert_eq!(w.meta("scenario_day0").unwrap(), Some((today - 1).to_string()));
            w.set_scenario("siege", flood.clone()).unwrap();
            assert!(w.advance_scenario().unwrap().is_empty() && w.meta("ending").unwrap().is_none());
            // Older turns can still be taken back, and only what they did goes with them.
            let marks = plot(&w);
            w.undo(&["m2".into()]).unwrap();
            assert_eq!(w.meta("kept").unwrap().as_deref(), Some("before"));
            w.undo(&["m1".into()]).unwrap();
            assert_eq!(w.meta("kept").unwrap(), None);
            assert_eq!(plot(&w), marks, "the old plot doesn't come back, and the new one stays");
        }
        // From one World to another, a plot of the character's own card carries on.
        let mut w = World::in_memory().unwrap();
        w.set_scenario("own", flood).unwrap();
        w.enter_setting(false).unwrap();
        assert!(w.scenario().unwrap().is_some() && !w.scenario_stale("own").unwrap());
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
