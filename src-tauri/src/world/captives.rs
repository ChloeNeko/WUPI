//! Captives: someone caught on an errand for the player (errands.rs) isn't always beaten and sent
//! home. When there's someone there to hold them, they're kept, and word of it reaches the player.
//!
//! - **Getting them out** is the player's to work out: talk or scare whoever holds them into it,
//!   beat them, or slip in and free the captive unseen. Rust decides whether it works; a captive
//!   with nobody left standing over them is simply free.
//! - **Left there,** they may get away on their own in time. Nobody stays a captive forever because
//!   the player forgot them, and nobody forgets who came.

use rusqlite::{params, OptionalExtension};

use super::clock::{self, DAY};
use super::referee::Referee;
use super::resolve::Body;
use super::{err, words, Result, World};

/// What a player says or does to get someone out.
const RELEASE: [&str; 13] = ["release", "free", "let go", "let them go", "let him go", "let her go", "hand over", "give back", "ransom", "untie", "unlock", "rescue", "cut loose"];

/// Whether these words are about letting `name` go: said of them, or of nobody else in particular.
fn asks_release(said: &str, name: &str) -> bool {
    // "Let Bram go", "hand Bram over": the name splits the phrase.
    words::affirms(said, &RELEASE) || (super::minds::mentioned(said, name) && words::affirms(said, &["let", "set", "hand", "give", "turn", "cut"]) && words::any(said, &["go", "loose", "over", "back"]))
}

impl World {
    /// Who could hold a captive caught at `place`: whoever they were sent after when that's who
    /// caught them, else the strongest person there who means the player's side harm. Beasts
    /// keep nobody.
    pub(super) fn captor_for(&self, agent: i64, place: i64, target: Option<i64>) -> Result<Option<(i64, i64)>> {
        self.db
            .query_row(
                "SELECT id, location_id FROM entities WHERE alive = 1 AND health > 5 AND id <> ?1 AND kind IN ('npc', 'group') AND location_id IS NOT NULL
                 AND location_id IS NOT (SELECT location_id FROM entities WHERE kind = 'player' LIMIT 1)
                 AND id NOT IN (SELECT entity_id FROM party)
                 AND (id = ?3 OR (location_id = ?2 AND hostile = 1)) ORDER BY id IS NOT ?3, tier DESC, id LIMIT 1",
                params![agent, place, target],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)
    }

    /// Marks someone as held by `by`. The errand's own row says since when.
    pub(super) fn hold_captive(&self, agent: i64, (by, at): (i64, i64)) -> Result<String> {
        let name = self.body_name(by)?;
        self.set_meta(&format!("held:{agent}"), &by.to_string())?;
        self.db.execute("UPDATE entities SET location_id = ?2 WHERE id = ?1", params![agent, at]).map_err(err)?;
        self.db.execute("UPDATE npc_minds SET activity = ?2 WHERE entity_id = ?1", params![agent, format!("held captive by {name}")]).map_err(err)?;
        Ok(name)
    }

    /// Who holds them, when they're held.
    pub(super) fn captor_of(&self, agent: i64) -> Result<Option<i64>> {
        let held: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM errands WHERE agent_id = ?1 AND status = 'held')", params![agent], |r| r.get(0)).map_err(err)?;
        Ok(if held { Some(self.meta(&format!("held:{agent}"))?.and_then(|v| v.parse().ok()).unwrap_or(0)) } else { None })
    }

    /// Everyone held somewhere, as (errand, who).
    fn captives(&self) -> Result<Vec<(i64, i64)>> {
        let mut stmt = self.db.prepare_cached("SELECT id, agent_id FROM errands WHERE status = 'held' ORDER BY id").map_err(err)?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Whether the player has had word that this one is held.
    pub(super) fn captivity_known(&self, agent: i64) -> Result<bool> {
        self.db.query_row("SELECT EXISTS(SELECT 1 FROM errands WHERE agent_id = ?1 AND status = 'held' AND overdue_told = 1)", params![agent], |r| r.get(0)).map_err(err)
    }

    /// Whoever holds them is right there and on their feet.
    fn guarded(&self, by: i64, here: i64) -> Result<bool> {
        self.db.query_row("SELECT EXISTS(SELECT 1 FROM entities WHERE id = ?1 AND alive = 1 AND health > 5 AND location_id = ?2)", params![by, here], |r| r.get(0)).map_err(err)
    }

    /// A captive is out. They go with the player again if they traveled together.
    fn set_free(&self, errand: i64, agent: i64, told: bool) -> Result<()> {
        self.db.execute("UPDATE errands SET status = 'back', report = ?2, told = ?3, overdue_told = 1 WHERE id = ?1", params![errand, "was caught and held, and got away", told]).map_err(err)?;
        self.db.execute("UPDATE party SET status = 'with' WHERE entity_id = ?1", params![agent]).map_err(err)?;
        self.db.execute("UPDATE npc_minds SET activity = 'just out of captivity' WHERE entity_id = ?1", params![agent]).map_err(err)?;
        Ok(())
    }

    /// The player got them out: they're free, and they remember who came.
    fn rescued(&self, errand: i64, agent: i64, pname: &str) -> Result<String> {
        self.set_free(errand, agent, true)?;
        self.learn("entity", agent, "known")?;
        if self.is_minded(agent)? {
            let (trust, affection): (i32, i32) = self.db.query_row("SELECT trust, affection FROM npc_minds WHERE entity_id = ?1", params![agent], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            self.db
                .execute(
                    "UPDATE npc_minds SET trust = MIN(10, trust + ?2), affection = MIN(10, affection + ?3) WHERE entity_id = ?1",
                    params![agent, super::minds::allowed_shift(trust, 2), super::minds::allowed_shift(affection, 2)],
                )
                .map_err(err)?;
            self.db.execute("INSERT INTO npc_memories (entity_id, at, text) VALUES (?1, ?2, ?3)", params![agent, self.now()?, format!("{pname} came and got them out when they were held captive.")]).map_err(err)?;
        }
        Ok(format!("{} is free, and knows it was {pname} who came.", self.body_name(agent)?))
    }

    /// Captives here with nobody left to hold them are free.
    pub(super) fn free_unguarded(&self, here: i64, pname: &str) -> Result<Vec<String>> {
        let mut lines = Vec::new();
        for (errand, agent) in self.captives()? {
            let by = self.captor_of(agent)?.unwrap_or(0);
            if self.entity_location(agent)? == Some(here) && self.body(agent)?.health > 0 && !self.guarded(by, here)? {
                lines.push(self.rescued(errand, agent, pname)?);
            }
        }
        Ok(lines)
    }

    /// A captor here was just talked or scared into something. If that was letting a captive go,
    /// they do.
    pub(super) fn released_by(&self, captor: i64, said: &str, pname: &str) -> Result<Vec<String>> {
        let mut lines = Vec::new();
        for (errand, agent) in self.captives()? {
            if self.captor_of(agent)? == Some(captor) && self.entity_location(agent)? == self.entity_location(captor)? && asks_release(said, &self.body_name(agent)?) {
                lines.push(self.rescued(errand, agent, pname)?);
            }
        }
        Ok(lines)
    }

    /// Something the player does with a captive in front of them. Getting them loose under their
    /// captor's nose takes not being noticed, which is far harder once the captor knows the
    /// player is there; sending or ordering a captive off is the same attempt. None when
    /// they aren't one, or were only spoken to.
    pub(super) fn with_captive(&self, referee: &mut Referee, key: &str, me: &Body, stealth: f64, b: &Body, kind: &str, how: &str) -> Result<Option<String>> {
        let going = matches!(kind, "order" | "recruit" | "hire" | "send");
        if !going && !matches!(kind, "force" | "pick" | "take" | "use" | "other") {
            return Ok(None);
        }
        let Some(by) = self.captor_of(b.id)? else { return Ok(None) };
        if !going && !words::any(how, &RELEASE) {
            return Ok(None);
        }
        let Some((errand, _)) = self.captives()?.into_iter().find(|(_, a)| *a == b.id) else { return Ok(None) };
        if !self.guarded(by, self.entity_location(b.id)?.unwrap_or(-1))? {
            return Ok(Some(self.rescued(errand, b.id, &me.name)?));
        }
        let captor = self.body(by)?;
        let trying = format!("{} tries to get {} away", me.name, b.name);
        let watched = if captor.aware { 5.0 } else { 0.0 };
        if self.check_once(referee, key, stealth, captor.sharp() + watched)?.degree.succeeded() {
            return Ok(Some(format!("{trying}: {} doesn't notice. {}", captor.name, self.rescued(errand, b.id, &me.name)?)));
        }
        self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![by]).map_err(err)?;
        Ok(Some(format!("{trying}: {} notices and puts a stop to it.", captor.name)))
    }

    /// Time passes for everyone held: after a few days they may slip away on their own, and one
    /// who died there is lost. Call with the turn set.
    pub(super) fn captivity_goes_on(&self, referee: &mut Referee) -> Result<()> {
        let now = self.now()?;
        for (errand, agent) in self.captives()? {
            if self.body(agent)?.health <= 0 {
                self.db.execute("UPDATE errands SET status = 'lost', overdue_told = 1 WHERE id = ?1", params![errand]).map_err(err)?;
                self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![agent]).map_err(err)?;
                continue;
            }
            let (due, home): (i64, Option<i64>) = self.db.query_row("SELECT due_at, return_to FROM errands WHERE id = ?1", params![errand], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            // Each day held past the third is one more chance, counted once however time went by.
            let days = (now - due).div_euclid(DAY) - 3;
            let key = format!("held_days:{errand}");
            let tried = self.meta(&key)?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
            let player_at = self.player()?.map(|p| self.entity_location(p)).transpose()?.flatten();
            if days <= tried || self.entity_location(agent)? == player_at {
                continue;
            }
            self.set_meta(&key, &days.to_string())?;
            if self.happens_once(referee, &key, 1.0 - 0.85f64.powi((days - tried).min(60) as i32))? {
                self.set_free(errand, agent, false)?;
                let to = if self.member(agent)?.is_some() { player_at } else { home };
                if let Some(to) = to {
                    self.move_entity(agent, to)?;
                }
            }
        }
        Ok(())
    }

    /// The word that reaches the player about someone who was caught, once it has had a day to.
    pub(super) fn captive_news(&self, pname: &str) -> Result<Vec<String>> {
        let now = self.now()?;
        let mut lines = Vec::new();
        for (errand, agent) in self.captives()? {
            let (task, due, told): (String, i64, bool) = self.db.query_row("SELECT task, due_at, overdue_told FROM errands WHERE id = ?1", params![errand], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
            if told || due + clock::DAY / 2 > now {
                continue;
            }
            self.db.execute("UPDATE errands SET overdue_told = 1 WHERE id = ?1", params![errand]).map_err(err)?;
            let by = self.body_name(self.captor_of(agent)?.unwrap_or(0)).unwrap_or_else(|_| "someone".into());
            let at = match self.entity_location(agent)? {
                Some(l) => {
                    self.learn("location", l, "known")?;
                    self.location_name(l)?
                }
                None => continue,
            };
            lines.push(format!("Word reaches {pname}: {} was caught on the errand ({task}), and {by} is holding them captive at {at}.", self.body_name(agent)?));
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::super::resolve::{Action, Intent, Kind};
    use super::*;

    /// Wren at the inn, Bram held at the mill by a reeve.
    fn held() -> (World, i64, i64, i64, i64) {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Inn").unwrap();
        let inn = w.entity_location(p).unwrap().unwrap();
        let mill = w.add_location(None, "building", "Old Mill", 2, "").unwrap();
        w.db.execute("INSERT INTO routes (a, b, terrain, distance_km) VALUES (?1, ?2, 'road', 3)", params![inn, mill]).unwrap();
        let bram = w.add_entity("npc", "Bram", Some(mill), 2).unwrap();
        let reeve = w.add_entity("npc", "Hask", Some(mill), 2).unwrap();
        for id in [bram, reeve] {
            w.db.execute("INSERT INTO npc_minds (entity_id, personality, trust) VALUES (?1, 'steady', 3)", params![id]).unwrap();
            w.learn("entity", id, "known").unwrap();
        }
        w.db.execute("INSERT INTO party (entity_id, role, status, joined_at) VALUES (?1, 'companion', 'away', 0)", params![bram]).unwrap();
        w.db.execute("INSERT INTO errands (agent_id, kind, task, target_loc, target_entity, return_to, sent_at, due_at, status) VALUES (?1, 'spy', 'watch Hask', ?2, ?3, ?4, 0, ?5, 'held')", params![bram, mill, reeve, inn, w.now().unwrap()]).unwrap();
        w.set_turn("t0", "").unwrap();
        assert_eq!(w.captor_for(bram, mill, Some(reeve)).unwrap(), Some((reeve, mill)));
        w.hold_captive(bram, (reeve, mill)).unwrap();
        (w, p, mill, bram, reeve)
    }

    fn status(w: &World) -> String {
        w.db.query_row("SELECT status FROM errands", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn word_comes_once_and_undo_takes_it_back() {
        let (mut w, _, _, bram, _) = held();
        assert!(w.captive_news("Wren").unwrap().is_empty(), "too soon for word");
        assert!(!w.captivity_known(bram).unwrap());
        w.advance(DAY).unwrap();
        w.set_turn("t1", "").unwrap();
        let news = w.captive_news("Wren").unwrap();
        assert!(news.len() == 1 && news[0].contains("Hask is holding them captive at Old Mill"), "{news:?}");
        assert!(w.captive_news("Wren").unwrap().is_empty());
        assert!(w.standing_line(bram, "Wren").unwrap().unwrap().contains("held captive by Hask"));
        w.undo(&["t1".into()]).unwrap();
        assert!(!w.captivity_known(bram).unwrap());
    }

    #[test]
    fn a_captive_with_nobody_over_them_is_free() {
        let (w, p, mill, bram, reeve) = held();
        w.move_entity(p, mill).unwrap();
        assert!(w.free_unguarded(mill, "Wren").unwrap().is_empty(), "Hask stands guard");
        w.db.execute("UPDATE entities SET alive = 0, health = 0 WHERE id = ?1", params![reeve]).unwrap();
        let lines = w.free_unguarded(mill, "Wren").unwrap();
        assert!(lines.len() == 1 && lines[0].contains("Bram is free"), "{lines:?}");
        assert_eq!((status(&w).as_str(), w.member(bram).unwrap().unwrap().status.as_str()), ("back", "with"));
        assert_eq!(w.captor_of(bram).unwrap(), None);
        let trust: i32 = w.db.query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![bram], |r| r.get(0)).unwrap();
        assert!(trust > 3);
        assert!(w.errand_reports(p, "Wren").unwrap().is_empty(), "nothing left to report");
    }

    #[test]
    fn a_captor_lets_go_only_when_that_was_the_point() {
        let (w, p, mill, bram, reeve) = held();
        w.move_entity(p, mill).unwrap();
        assert!(w.released_by(reeve, "tell me the way to the harbor", "Wren").unwrap().is_empty());
        assert!(w.released_by(reeve, "tell me where Bram meant to go", "Wren").unwrap().is_empty());
        assert!(asks_release("let Bram go", "Bram") && !asks_release("let us talk", "Bram"));
        assert!(w.released_by(reeve, "don't let him go", "Wren").unwrap().is_empty());
        assert!(w.released_by(bram, "let him go", "Wren").unwrap().is_empty(), "only the captor can");
        assert_eq!(w.released_by(reeve, "let him go and we'll forget this", "Wren").unwrap().len(), 1);
        assert_eq!(status(&w), "back");
    }

    #[test]
    fn slipping_a_captive_out_is_rolled_for() {
        let (mut freed, mut stopped) = (0, 0);
        for seed in 0..24 {
            let (w, p, mill, bram, reeve) = held();
            w.move_entity(p, mill).unwrap();
            let scene = w.scene().unwrap();
            let b = scene.things.iter().find(|t| t.id == bram && t.kind == Kind::Person).unwrap().local;
            let intent = Intent { actions: vec![Action { kind: "other".into(), target: Some(b), how: "untie him while nobody looks".into(), ..Default::default() }], ..Default::default() };
            let lines = w.resolve_turn(&mut Referee::seeded(seed), &scene, &intent).unwrap().lines;
            if status(&w) == "back" {
                assert!(lines.iter().any(|l| l.contains("Bram is free")), "{lines:?}");
                freed += 1;
            } else {
                assert!(lines.iter().any(|l| l.contains("puts a stop to it")), "{lines:?}");
                assert!(w.body(reeve).unwrap().aware);
                stopped += 1;
            }
        }
        assert!(freed > 0 && stopped > 0, "{freed} freed, {stopped} stopped");
    }

    #[test]
    fn nobody_is_a_captive_forever() {
        let (mut w, p, _, bram, _) = held();
        w.captivity_goes_on(&mut Referee::seeded(1)).unwrap();
        assert_eq!(status(&w), "held", "not in the first days");
        for d in 0..90 {
            w.advance(DAY).unwrap();
            w.set_turn(&format!("d{d}"), "").unwrap();
            w.captivity_goes_on(&mut Referee::seeded(d)).unwrap();
        }
        assert_eq!(status(&w), "back");
        assert_eq!(w.entity_location(bram).unwrap(), w.entity_location(p).unwrap());
        let lines = w.errand_reports(p, "Wren").unwrap();
        assert!(lines.len() == 1 && lines[0].contains("was caught and held, and got away"), "{lines:?}");
    }

    #[test]
    fn an_errand_gone_badly_wrong_can_end_in_captivity() {
        let mut seen = std::collections::HashSet::new();
        for seed in 0..200 {
            let (w, _, _, bram, reeve) = held();
            w.db.execute("UPDATE errands SET status = 'out', due_at = 0, sent_at = 0", []).unwrap();
            w.db.execute("DELETE FROM meta WHERE key LIKE 'held%'", []).unwrap();
            w.db.execute("UPDATE entities SET perception = 10, wits = 10, tier = 4 WHERE id = ?1", params![reeve]).unwrap();
            w.db.execute("UPDATE entities SET tier = 1 WHERE id = ?1", params![bram]).unwrap();
            w.resolve_errands(&mut Referee::seeded(seed)).unwrap();
            let s = status(&w);
            if s == "held" {
                assert_eq!(w.captor_of(bram).unwrap(), Some(reeve));
                assert_eq!(w.member(bram).unwrap().unwrap().status, "away");
            }
            seen.insert(s);
        }
        assert!(seen.contains("held") && seen.contains("back"), "{seen:?}");
    }
}
