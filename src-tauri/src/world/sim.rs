//! The world keeps moving when the player isn't looking.
//!
//! Places are simulated lazily: each one remembers when it was last updated, and when the
//! player comes back Rust catches it up on everything that would have happened in between.
//! The NPC building a shop has finished it (and it's earning), the dungeon left alone for weeks
//! has bandits camped in it, prices have drifted. Big worlds stay cheap because only places the
//! player touches ever get simulated.

use rusqlite::params;
use serde_json::{json, Value};

use super::clock::{DAY, WEEK};
use super::economy::WORLD_ACCOUNT;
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
        let tx = self.db.unchecked_transaction().map_err(err)?;
        let mut events = Vec::new();
        events.extend(self.progress_projects(referee, location, now)?);
        events.extend(self.run_holdings(referee, location, elapsed)?);
        if CLAIMABLE.contains(&kind.as_str()) && occupant.is_none() {
            events.extend(self.maybe_occupy(referee, location, danger, elapsed)?);
        }
        self.drift_market(referee, location, elapsed)?;
        self.db.execute("UPDATE locations SET updated_at = ?2 WHERE id = ?1", params![location, now]).map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(events)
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

    fn run_holdings(&self, referee: &mut Referee, location: i64, elapsed: i64) -> Result<Vec<i64>> {
        let days = elapsed / DAY;
        if days < 1 {
            return Ok(Vec::new());
        }
        let prosperity = self.settlement_of(location)?.map(|s| s.prosperity).unwrap_or(1.0);
        let holdings: Vec<(i64, String, i64, i64, i64)> = {
            let mut stmt = self.db.prepare("SELECT id, name, account_id, income, upkeep FROM holdings WHERE location_id = ?1").map_err(err)?;
            let rows = stmt.query_map(params![location], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let mut events = Vec::new();
        for (id, name, account, income, upkeep) in holdings {
            let net = ((income as f64 * prosperity * referee.variance(0.4) - upkeep as f64) * days as f64).round() as i64;
            if net > 0 {
                self.transfer(WORLD_ACCOUNT, account, net, "earnings")?;
                self.db.execute("UPDATE holdings SET condition = 'thriving' WHERE id = ?1 AND condition = 'struggling'", params![id]).map_err(err)?;
            } else if net < 0 {
                let owed = -net;
                let have = self.balance(account)?;
                if have > 0 {
                    self.transfer(account, WORLD_ACCOUNT, owed.min(have), "upkeep")?;
                }
                if have < owed {
                    self.db.execute("UPDATE holdings SET condition = 'struggling' WHERE id = ?1", params![id]).map_err(err)?;
                    events.push(self.log_event("holding_struggling", Some(location), json!({ "holding": id, "name": name, "short": owed - have.max(0) }))?);
                }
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
        let weeks = (elapsed / WEEK).min(52);
        let p = 0.03 + 0.015 * danger.clamp(0, 10) as f64;
        for _ in 0..weeks {
            if !referee.happens(p) {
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
        let weeks = (elapsed / WEEK).min(12) as f64;
        if weeks < 1.0 {
            return Ok(());
        }
        let rows: Vec<(String, f64, f64)> = {
            let mut stmt = self.db.prepare("SELECT category, supply, demand FROM market WHERE location_id = ?1").map_err(err)?;
            let rows = stmt.query_map(params![location], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let pull = 1.0 - 0.85f64.powf(weeks);
        for (cat, s, d) in rows {
            let s2 = (s + (1.0 - s) * pull) * referee.variance(0.15);
            let d2 = (d + (1.0 - d) * pull) * referee.variance(0.15);
            self.set_market(location, &cat, s2.clamp(0.2, 4.0), d2.clamp(0.2, 4.0))?;
        }
        Ok(())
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
    fn nothing_moves_in_while_you_are_there() {
        let w = World::in_memory().unwrap();
        let d = w.add_location(None, "dungeon", "Old Crypt", 10, "generated").unwrap();
        w.add_entity("player", "Rook", Some(d), 1).unwrap();
        let mut r = Referee::seeded(1);
        w.advance(52 * WEEK).unwrap();
        assert!(w.catch_up(&mut r, d).unwrap().is_empty());
    }
}
