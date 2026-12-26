//! The world keeps moving when the player isn't looking.
//!
//! Places are simulated lazily: each one remembers when it was last updated, and when the
//! player comes back Rust catches it up on everything that would have happened in between.
//! The NPC building a shop has finished it (and it's earning), the dungeon left alone for weeks
//! has bandits camped in it, prices have drifted. Big worlds stay cheap because only places the
//! player touches ever get simulated.

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use super::clock::{DAY, WEEK};
use super::referee::Referee;
use super::{err, Result, World};

/// Kinds of place that sit empty and can be claimed by whoever wanders in.
const CLAIMABLE: [&str; 5] = ["dungeon", "ruin", "cave", "camp", "lair"];

impl World {
    /// Something that takes time: a shop being built, a ship being repaired, a ritual.
    /// `result` says what exists once it's done, e.g. {"holding": {"kind": "business", ...}}.
    pub fn add_project(&self, kind: &str, name: &str, location: i64, owner: Option<i64>, worker_days: f64, workers: i32, result: Value) -> Result<i64> {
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
        let loose: Vec<i64> = {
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
                self.db.execute("UPDATE projects SET progress = work_needed, status = 'done', updated_at = ?2 WHERE id = ?1", params![id, now]).map_err(err)?;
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
                        .execute("INSERT INTO factions (name, kind, strength, hostile) VALUES (?1, ?2, ?3, 1)", params![title, kind, danger.max(1)])
                        .map_err(err)?;
                    (self.db.last_insert_rowid(), title, danger.max(1))
                }
            };
            let tier = (danger.max(strength.min(10)) + referee.range(-1, 1) as i32).clamp(1, 10);
            let count = referee.range(3, 3 + danger.max(1) as i64) as i32;
            let g = self.add_entity("group", &name, Some(location), tier)?;
            self.db
                .execute("UPDATE entities SET hostile = 1, count = ?2, faction_id = ?3, stealth = 2, perception = 3 WHERE id = ?1", params![g, count, faction])
                .map_err(err)?;
            self.db.execute("UPDATE locations SET occupant = ?2 WHERE id = ?1", params![location, faction]).map_err(err)?;
            return Ok(vec![self.log_event("occupied", Some(location), json!({ "faction": faction, "name": name, "group": g, "count": count }))?]);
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
        let elapsed = now - self.db.query_row("SELECT updated_at FROM locations WHERE id = ?1", params![town], |r| r.get::<_, i64>(0)).map_err(err)?;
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
    pub(super) fn leave(&self, from: i64, to: i64) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::clock::HOUR;

    #[test]
    fn the_shop_gets_built_while_you_are_away() {
        let w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        w.add_settlement(town, 2, 2).unwrap();
        let mara = w.add_entity("npc", "Mara", Some(town), 2).unwrap();
        w.add_project(
            "build",
            "Mara's Bakery",
            town,
            Some(mara),
            30.0,
            5,
            json!({ "holding": { "kind": "business", "name": "Mara's Bakery", "value": 40000, "income": 400, "upkeep": 150 } }),
        )
        .unwrap();
        let mut r = Referee::seeded(5);
        w.advance(2 * DAY).unwrap();
        assert!(w.catch_up(&mut r, town).unwrap().is_empty(), "two days is not enough");
        w.advance(2 * WEEK).unwrap();
        let ev = w.catch_up(&mut r, town).unwrap();
        assert_eq!(ev.len(), 1);
        let unseen = w.unseen_events(town).unwrap();
        assert_eq!(unseen[0].1, "project_done");
        let (account, owner): (i64, i64) = w.db.query_row("SELECT account_id, owner_id FROM holdings WHERE name = 'Mara''s Bakery'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(owner, mara);
        w.advance(WEEK).unwrap();
        w.catch_up(&mut r, town).unwrap();
        assert!(w.balance(account).unwrap() > 0, "a week of trade");
    }

    #[test]
    fn the_dead_get_picked_clean_and_survivors_lie_in_wait() {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Camp").unwrap();
        let camp = w.entity_location(p).unwrap().unwrap();
        let hall = w.add_location(None, "dungeon", "Bone Hall", 6, "authored").unwrap();
        let den = w.add_location(None, "room", "Gnawing Den", 6, "authored").unwrap();
        w.add_route(camp, hall, "passage", 0.01, 0).unwrap();
        w.add_route(hall, den, "passage", 0.01, 0).unwrap();
        let guard = w.add_entity("npc", "Bandit", Some(hall), 2).unwrap();
        w.db.execute("INSERT INTO items (name, owner_id, value) VALUES ('Notched Axe', ?1, 300)", params![guard]).unwrap();
        w.transfer(crate::world::economy::WORLD_ACCOUNT, w.purse(guard).unwrap(), 500, "test").unwrap();
        w.db.execute("UPDATE entities SET alive = 0 WHERE id = ?1", params![guard]).unwrap();
        w.drop_belongings(guard).unwrap();
        let lying: i64 = w.db.query_row("SELECT COUNT(*) FROM items WHERE location_id = ?1 AND owner_id IS NULL", params![hall], |r| r.get(0)).unwrap();
        assert_eq!(lying, 2, "the axe and Bandit's coins");
        let rat = w.add_entity("creature", "Ghoul", Some(den), 3).unwrap();
        w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![rat]).unwrap();
        w.learn("entity", rat, "known").unwrap();
        let mut r = Referee::seeded(4);
        w.advance(10 * DAY).unwrap();
        let mut moved = false;
        for _ in 0..8 {
            w.catch_up(&mut r, hall).unwrap();
            if w.entity_location(rat).unwrap() == Some(hall) {
                moved = true;
                break;
            }
            w.advance(HOUR).unwrap();
        }
        let lying: i64 = w.db.query_row("SELECT COUNT(*) FROM items WHERE location_id = ?1", params![hall], |r| r.get(0)).unwrap();
        assert_eq!(lying, 0, "ten days in dangerous country: all of it carried off");
        let held: i64 = w.db.query_row("SELECT COUNT(*) FROM items WHERE owner_id = ?1", params![rat], |r| r.get(0)).unwrap();
        assert_eq!(held, 2, "by the ghoul next door, which can be made to give it back");
        assert!(w.unseen_events(hall).unwrap().iter().any(|e| e.1 == "scavenged"));
        assert!(moved, "an alert ghoul gathers in the hall the player is heading for");
        assert_eq!(w.knowledge("entity", rat).unwrap(), None, "and isn't where the player last saw it");
        let stealth: i32 = w.db.query_row("SELECT stealth FROM entities WHERE id = ?1", params![rat], |r| r.get(0)).unwrap();
        assert_eq!(stealth, 3);
    }

    #[test]
    fn abandoned_dungeons_get_new_tenants() {
        let mut occupied = 0;
        for seed in 0..100 {
            let w = World::in_memory().unwrap();
            let d = w.add_location(None, "dungeon", "Old Crypt", 5, "generated").unwrap();
            let mut r = Referee::seeded(seed);
            w.advance(8 * WEEK).unwrap();
            if !w.catch_up(&mut r, d).unwrap().is_empty() {
                occupied += 1;
                let n: i64 = w.db.query_row("SELECT COUNT(*) FROM entities WHERE location_id = ?1 AND hostile = 1", params![d], |r| r.get(0)).unwrap();
                assert_eq!(n, 1);
            }
        }
        // ~10% a week at danger 5 over 8 weeks is a bit over half.
        assert!(occupied > 35 && occupied < 80, "occupied {occupied}");
    }

    #[test]
    fn walking_in_catches_a_place_up_but_never_where_you_stand() {
        let w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        w.add_settlement(town, 2, 2).unwrap();
        let crypt = w.add_location(Some(town), "dungeon", "Old Crypt", 10, "generated").unwrap();
        let inn = w.add_location(Some(town), "building", "The Inn", 0, "generated").unwrap();
        w.add_entity("player", "Rook", Some(inn), 1).unwrap();
        let mara = w.add_entity("npc", "Mara", Some(town), 2).unwrap();
        w.add_project("build", "Mara's Bakery", town, Some(mara), 10.0, 5, json!({ "holding": { "kind": "business", "name": "Mara's Bakery", "value": 1, "income": 1, "upkeep": 0 } }))
            .unwrap();
        w.advance(30 * WEEK).unwrap();
        let mut r = Referee::seeded(3);
        // The player is in the inn, inside town: the town's own business goes on around them, the
        // inn isn't touched.
        w.catch_up_around(&mut r, crypt).unwrap();
        let (town_at, crypt_at, now): (i64, i64, i64) =
            w.db.query_row("SELECT (SELECT updated_at FROM locations WHERE id = ?1), (SELECT updated_at FROM locations WHERE id = ?2), ?3", params![town, crypt, w.now().unwrap()], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?))).unwrap();
        assert_eq!(crypt_at, now);
        assert_eq!(town_at, now);
        let inn_at: i64 = w.db.query_row("SELECT updated_at FROM locations WHERE id = ?1", params![inn], |r| r.get(0)).unwrap();
        assert!(inn_at < now, "the room they're in stays as it is");
        // Leaving town for the road and coming back: now the town catches up, and the news says so.
        let road = w.add_location(None, "wilds", "North Road", 2, "generated").unwrap();
        w.db.execute("UPDATE entities SET location_id = ?1 WHERE kind = 'player'", params![road]).unwrap();
        w.catch_up_around(&mut r, inn).unwrap();
        let news = w.news_note(inn, "Rook").unwrap().unwrap();
        assert!(news.contains("Mara's Bakery has been finished."), "{news}");
        assert!(w.news_note(inn, "Rook").unwrap().is_none(), "told once");
    }

    #[test]
    fn nothing_moves_in_while_you_are_there() {
        let w = World::in_memory().unwrap();
        let d = w.add_location(None, "dungeon", "Old Crypt", 10, "generated").unwrap();
        w.add_entity("player", "Rook", Some(d), 1).unwrap();
        let mut r = Referee::seeded(1);
        w.advance(52 * WEEK).unwrap();
        assert!(w.catch_up(&mut r, d).unwrap().is_empty());
    }

    #[test]
    fn short_visits_add_up_to_the_same_weeks() {
        // A year of looking in every other day used to leave prices where they were, and an
        // empty ruin empty, because each look started the week over.
        let w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        w.add_settlement(town, 2, 2).unwrap();
        w.set_market(town, "food", 3.5, 1.0).unwrap();
        let mut r = Referee::seeded(3);
        for _ in 0..45 {
            w.advance(2 * DAY).unwrap();
            w.catch_up(&mut r, town).unwrap();
        }
        let supply: f64 = w.db.query_row("SELECT supply FROM market WHERE location_id = ?1 AND category = 'food'", params![town], |r| r.get(0)).unwrap();
        assert!(supply < 2.0, "{supply}");
        let mut taken = 0;
        for seed in 0..40 {
            let w = World::in_memory().unwrap();
            let ruin = w.add_location(None, "ruin", "Old Keep", 8, "authored").unwrap();
            let mut r = Referee::seeded(seed);
            for _ in 0..60 {
                w.advance(2 * DAY).unwrap();
                if w.catch_up(&mut r, ruin).unwrap().iter().any(|_| true) {
                    taken += 1;
                    break;
                }
            }
        }
        assert!(taken > 20, "{taken} of 40");
    }

    #[test]
    fn the_town_keeps_the_same_time_wherever_the_player_spends_it() {
        // Three weeks at the inn, on the road, or in the square itself: the bridge gets built.
        for stay in ["inn", "road", "square"] {
            let w = World::in_memory().unwrap();
            let p = w.ensure_player("Wren", "The Drowned Lantern").unwrap();
            let inn = w.entity_location(p).unwrap().unwrap();
            let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
            w.add_settlement(town, 2, 2).unwrap();
            w.db.execute("UPDATE locations SET parent_id = ?2 WHERE id = ?1", params![inn, town]).unwrap();
            let road = w.add_location(None, "wilds", "North Road", 0, "authored").unwrap();
            w.add_project("build", "The Bridge", town, None, 10.0, 5, json!({})).unwrap();
            w.move_entity(p, if stay == "road" { road } else if stay == "square" { town } else { inn }).unwrap();
            w.advance(DAY / 2).unwrap();
            let mut r = Referee::seeded(1);
            assert!(w.town_goes_on(&mut r).unwrap().is_empty(), "half a day changes nothing");
            w.advance(3 * WEEK).unwrap();
            w.move_entity(p, if stay == "road" { inn } else { w.entity_location(p).unwrap().unwrap() }).unwrap();
            assert_eq!(w.town_goes_on(&mut r).unwrap().len(), 1, "{stay}");
            assert!(w.town_goes_on(&mut r).unwrap().is_empty(), "once");
        }
    }

    #[test]
    fn nothing_happened_behind_the_players_back_while_they_were_there() {
        let (mut changed, mut later) = (0, 0);
        for seed in 0..30 {
            let w = World::in_memory().unwrap();
            let cave = w.add_location(None, "cave", "Dry Hollow", 8, "authored").unwrap();
            let hill = w.add_location(None, "wilds", "The Hill", 0, "authored").unwrap();
            let p = w.add_entity("player", "Rook", Some(cave), 1).unwrap();
            w.db.execute("INSERT INTO items (name, location_id, dropped_at) VALUES ('coat', ?1, 0)", params![cave]).unwrap();
            // Three weeks camped there, then ten minutes outside.
            w.advance(3 * WEEK).unwrap();
            w.move_entity(p, hill).unwrap();
            w.advance(10).unwrap();
            let mut r = Referee::seeded(seed);
            changed += w.catch_up_around(&mut r, cave).unwrap().len();
            // Three weeks gone is another matter.
            w.advance(3 * WEEK).unwrap();
            later += w.catch_up_around(&mut r, cave).unwrap().len();
        }
        assert!(changed <= 1, "{changed} changes in ten minutes");
        assert!(later >= 30, "{later}");
    }

    #[test]
    fn a_long_road_counts_as_time_away_from_where_it_began() {
        let w = World::in_memory().unwrap();
        let camp = w.add_location(None, "camp", "Old Camp", 0, "authored").unwrap();
        let far = w.add_location(None, "wilds", "The Far Shore", 0, "authored").unwrap();
        let route = w.add_route(camp, far, "road", 200.0, 0).unwrap();
        w.learn("route", route, "known").unwrap();
        let p = w.add_entity("player", "Rook", Some(camp), 1).unwrap();
        w.advance(5 * DAY).unwrap();
        let left = w.now().unwrap();
        w.journey(&mut Referee::seeded(1), p, far, "walk").unwrap();
        assert!(w.now().unwrap() > left + DAY);
        let seen: i64 = w.db.query_row("SELECT updated_at FROM locations WHERE id = ?1", params![camp], |r| r.get(0)).unwrap();
        assert_eq!(seen, left);
    }

    #[test]
    fn a_town_the_player_lives_in_still_gets_things_built() {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "The Drowned Lantern").unwrap();
        let inn = w.entity_location(p).unwrap().unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        w.add_settlement(town, 2, 2).unwrap();
        let shop = w.add_location(Some(town), "building", "Mill", 0, "authored").unwrap();
        w.db.execute("UPDATE locations SET parent_id = ?2 WHERE id = ?1", params![inn, town]).unwrap();
        w.add_project("build", "The Bridge", town, None, 10.0, 5, json!({})).unwrap();
        w.advance(3 * WEEK).unwrap();
        w.catch_up_around(&mut Referee::seeded(1), shop).unwrap();
        assert_eq!(w.unseen_events(town).unwrap().iter().filter(|e| e.1 == "project_done").count(), 1);
    }
}
