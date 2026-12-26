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

use super::clock;
use super::referee::{Degree, Referee};
use super::{err, Result, World};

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
            .prepare_cached("SELECT state FROM knowledge WHERE subject = ?1 AND subject_id = ?2").map_err(err)?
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
            if let Some(s) = state && self.learn(subject, id, s)? {
                out.push(Revealed { subject: subject.into(), id, name, state: s.into() });
            } else if subject=="entity" && state==Some(KNOWN) {
                self.note_sighting(id)?;
            }
            Ok(())
        };

        for (id, name, c) in rows3(self, "SELECT id, name, concealment FROM features WHERE location_id = ?1 AND active = 1", location)? {
            look("feature", id, name, c)?;
        }
        for (id, name, c) in rows3(self, "SELECT id, name, stealth FROM entities WHERE location_id = ?1 AND alive = 1 AND kind != 'player'", location)? {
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
            let (a, b): (i64, i64) = self.db.query_row("SELECT a, b FROM routes WHERE id = ?1", params![r], |x| Ok((x.get(0)?, x.get(1)?))).map_err(err)?;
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
                        condition: super::referee::condition(health, alive).to_string(),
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
                .query_map(params![location], |r| Ok(Exit { route: r.get(0)?, to: r.get(1)?, to_name: r.get(2)?, terrain: r.get(3)?, state: r.get(4)? }))
                .map_err(err)?;
            rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)?
        };
        Ok(View { location, name, kind, features, entities, exits, items })
    }
}

fn rows3(w: &World, sql: &str, location: i64) -> Result<Vec<(i64, String, f64)>> {
    let mut stmt = w.db.prepare(sql).map_err(err)?;
    let rows = stmt
        .query_map(params![location], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? as f64)))
        .map_err(err)?;
    rows.collect::<std::result::Result<_, _>>().map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> (World, i64, i64) {
        let w = World::in_memory().unwrap();
        let hall = w.add_location(None, "room", "Guard Hall", 3, "generated").unwrap();
        let cell = w.add_location(None, "room", "Cell", 3, "generated").unwrap();
        w.add_route(hall, cell, "door", 0.01, 0).unwrap();
        w.add_secret_route(hall, cell, "passage", 0.01, 0, 14).unwrap();
        w.add_feature(hall, "object", "Weapon Rack", "", 0, 0).unwrap();
        w.add_feature(hall, "trap", "Pressure Plate", "", 12, 4).unwrap();
        (w, hall, cell)
    }

    #[test]
    fn obvious_things_are_seen_hidden_things_need_eyes() {
        let (w, hall, _) = room();
        let mut r = Referee::seeded(4);
        w.enter(&mut r, hall, 0.0, false).unwrap();
        let v = w.view(hall).unwrap();
        assert!(v.features.iter().any(|f| f.name == "Weapon Rack"));
        assert_eq!(v.exits.iter().filter(|e| e.state != SENSED).count(), 1, "only the plain door, the passage is hidden from untrained eyes");
    }

    #[test]
    fn searching_finds_more() {
        let mut found_passive = 0;
        let mut found_search = 0;
        for seed in 0..400 {
            let (w, hall, _) = room();
            let mut r = Referee::seeded(seed);
            let revealed = w.enter(&mut r, hall, 8.0, seed % 2 == 1).unwrap();
            let found = revealed.iter().any(|x| x.name == "Pressure Plate" && x.state != SENSED);
            if found {
                if seed % 2 == 1 { found_search += 1 } else { found_passive += 1 }
            }
        }
        assert!(found_search * 2 > found_passive * 3, "search {found_search} passive {found_passive}");
    }

    #[test]
    fn cornered_means_cornered() {
        let (w, hall, _) = room();
        let g = w.add_entity("group", "Goblins", Some(hall), 3).unwrap();
        w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![g]).unwrap();
        assert!(w.danger_lock(hall).unwrap());
    }

    #[test]
    fn hidden_enemies_can_ambush() {
        let mut ambushed = 0;
        for seed in 0..200 {
            let (w, hall, _) = room();
            let g = w.add_entity("group", "Goblins", Some(hall), 3).unwrap();
            w.db.execute("UPDATE entities SET hostile = 1, stealth = 12, perception = 8 WHERE id = ?1", params![g]).unwrap();
            let mut r = Referee::seeded(seed);
            w.enter(&mut r, hall, 4.0, false).unwrap();
            if !w.ambushers(&mut r, hall, 6.0).unwrap().is_empty() {
                ambushed += 1;
            }
        }
        assert!(ambushed > 80, "ambushed {ambushed} of 200");
    }
}
