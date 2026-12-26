//! Disguises: a belief about who someone is, not a single roll. Putting one on sets how good
//! it is (the attempt's check). While it holds:
//! - what the player does is remembered as done by a stranger dressed that way, so crimes in
//!   disguise don't lead the law back to them, except for witnesses who see through it;
//! - the watch doesn't come for a wanted man it can't recognize;
//! - people who know the player get a look at them, once per disguise, and may see through it.
//!
//! Taking it off, being knocked out or going to sleep ends it.

use rusqlite::params;
use serde_json::json;

use super::knowledge::FactIn;
use super::referee::Referee;
use super::{err, Result, World};

impl World {
    /// The current disguise: what the player passes as, and how good it is.
    pub fn disguise(&self) -> Result<Option<(String, f64, i64)>> {
        let Some(j) = self.meta("disguise")? else { return Ok(None) };
        let v: serde_json::Value = serde_json::from_str(&j).unwrap_or(json!({}));
        Ok(v["as"].as_str().filter(|s| !s.is_empty()).map(|a| (a.to_string(), v["score"].as_f64().unwrap_or(5.0), v["since"].as_i64().unwrap_or(0))))
    }

    pub fn put_on_disguise(&self, as_what: &str, score: f64) -> Result<()> {
        let what = as_what.trim().trim_start_matches("as ").trim();
        let what = if what.is_empty() { "someone else" } else { what };
        self.set_meta("disguise", &json!({ "as": what, "score": score, "since": self.now()? }).to_string())
    }

    pub fn drop_disguise(&self) -> Result<bool> {
        let had = self.disguise()?.is_some();
        if had {
            self.db.execute("DELETE FROM meta WHERE key = 'disguise'", []).map_err(err)?;
        }
        Ok(had)
    }

    /// How well someone knows the player: met them, remembers them, has feelings about them.
    pub(super) fn familiarity(&self, watcher: i64) -> Result<f64> {
        // Having been in the same room while people talked isn't knowing someone.
        let memories: i64 = self
            .db
            .query_row(&format!("SELECT COUNT(*) FROM (SELECT 1 FROM npc_memories m WHERE entity_id = ?1 AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND {} LIMIT 3)", super::perceptions::personal("text")), params![watcher], |r| r.get(0))
            .map_err(err)?;
        let feelings: i64 = self.db.query_row("SELECT COALESCE(ABS(trust) + ABS(affection), 0) FROM npc_minds WHERE entity_id = ?1", params![watcher], |r| r.get(0)).unwrap_or(0);
        let party: bool = self.db.query_row("SELECT COUNT(*) > 0 FROM party WHERE entity_id = ?1", params![watcher], |r| r.get(0)).map_err(err)?;
        Ok(if party { 6.0 } else if memories >= 3 || feelings >= 6 { 4.0 } else if memories > 0 || feelings > 0 { 2.0 } else { 0.0 })
    }

    /// Whether `watcher` sees through the disguise: their eye and how well they know the
    /// player, against how good it is. Rolled once per watcher and disguise.
    pub fn sees_through(&self, referee: &mut Referee, watcher: i64, extra: f64) -> Result<bool> {
        let Some((_, score, since)) = self.disguise()? else { return Ok(true) };
        let eye = self.eye(watcher)? + self.familiarity(watcher)? + extra;
        Ok(self.check_once(referee, &format!("disguise:{since}:{watcher}"), eye, score)?.degree.succeeded())
    }

    /// A fact about to be witnessed, as the witnesses will remember it: done by a stranger in
    /// disguise, unless they see through it. Returns the masked fact and who saw through.
    pub fn mask_fact(&self, referee: &mut Referee, f: &FactIn, witnesses: &[i64]) -> Result<(FactIn, Vec<i64>)> {
        let Some(pid) = self.player()? else { return Ok((f.clone(), vec![])) };
        let Some((as_what, _, _)) = self.disguise()? else { return Ok((f.clone(), vec![])) };
        if f.actor != Some(pid) {
            return Ok((f.clone(), vec![]));
        }
        let name: String = self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![pid], |r| r.get(0)).map_err(err)?;
        let mut masked = f.clone();
        masked.actor = None;
        masked.summary = f.summary.replace(&name, &format!("someone disguised as {as_what}"));
        let mut knew = Vec::new();
        for &w in witnesses {
            if self.is_minded(w)? && self.sees_through(referee, w, 0.0)? {
                knew.push(w);
            }
        }
        Ok((masked, knew))
    }

    /// People here who know the player, getting a look at them in disguise. Lines for the
    /// narrator about anyone who saw through it. Call with the turn set.
    pub fn disguise_looks(&self, referee: &mut Referee, pid: i64, pname: &str) -> Result<Vec<String>> {
        let Some((as_what, _, since)) = self.disguise()? else { return Ok(vec![]) };
        let Some(here) = self.entity_location(pid)? else { return Ok(vec![]) };
        let mut lines = Vec::new();
        for (id, name) in self.minded_at(here)? {
            if self.familiarity(id)? <= 0.0 {
                continue;
            }
            // Each looks once per disguise; it's kept, so they don't keep rolling.
            let key = format!("disguise_looked:{id}:{since}");
            if self.meta(&key)?.is_some() {
                continue;
            }
            self.set_meta(&key, "1")?;
            if self.sees_through(referee, id, 0.0)? {
                self.learn_claim(id, &format!("{pname} is going about disguised as {as_what}."), 95, Some(pid), false, 2)?;
                lines.push(format!("{name} looks twice at {pname} and knows them, disguise or not."));
            }
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crime_in_disguise_is_a_strangers_unless_someone_sees_through() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        let stranger = w.add_entity("npc", "Passerby", Some(here), 1).unwrap();
        w.set_turn("t", "").unwrap();
        w.put_on_disguise("a city guard", 30.0).unwrap();
        let f = FactIn { kind: "theft".into(), summary: "Wren was caught stealing at Ashford.".into(), actor: Some(p), victim: None, location: Some(here), juice: 2, crime: true };
        let (masked, knew) = w.mask_fact(&mut Referee::seeded(1), &f, &[stranger]).unwrap();
        assert_eq!(masked.actor, None);
        assert!(masked.summary.contains("someone disguised as a city guard"), "{}", masked.summary);
        assert!(knew.is_empty());
        assert!(w.drop_disguise().unwrap());
        let (plain, _) = w.mask_fact(&mut Referee::seeded(1), &f, &[stranger]).unwrap();
        assert_eq!(plain.actor, Some(p));
    }
}
