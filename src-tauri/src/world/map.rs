//! The map and travel. Places are nodes, routes are edges with terrain, distance and danger.
//!
//! Travel is never a skip: going from city 1 to city 2 means walking every leg in between,
//! hour by hour, with the referee rolling for what happens on each one (more on dangerous
//! routes, more at night, less when camped or flying). The journey stops where something
//! happens, and the player is standing there. Only real shortcuts change that: a known
//! secret passage, a ship, flight, or a teleport the player actually has.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::clock::{self, HOUR};
use super::referee::{Rarity, Referee};
use super::{err, Result, World};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Walk,
    Ride,
    Cart,
    Ship,
    Fly,
    Teleport,
}

/// Travel speed in km/h, or None if this method can't cross this terrain.
pub fn speed(method: Method, terrain: &str) -> Option<f64> {
    use Method::*;
    if matches!(terrain, "door" | "passage") {
        return match method {
            Walk | Ride => Some(3.0),
            _ => None,
        };
    }
    let kmh = match (method, terrain) {
        (Walk, "road") => 5.0,
        (Walk, "trail") => 4.0,
        (Walk, "forest") => 2.5,
        (Walk, "hills") => 3.0,
        (Walk, "mountain") => 1.5,
        (Walk, "swamp") => 1.5,
        (Walk, "desert") => 3.0,
        (Walk, "snow") => 2.0,
        (Walk, "tunnel") => 3.0,
        (Ride, "road") => 10.0,
        (Ride, "trail") => 8.0,
        (Ride, "forest") => 4.0,
        (Ride, "hills") => 6.0,
        (Ride, "mountain") => 2.0,
        (Ride, "desert") => 6.0,
        (Ride, "snow") => 3.0,
        (Cart, "road") => 6.0,
        (Cart, "trail") => 4.0,
        (Ship, "river") => 8.0,
        (Ship, "sea") => 9.0,
        (Fly, t) if !matches!(t, "tunnel") => 40.0,
        _ => return None,
    };
    Some(kmh)
}

/// How long a day of travel lasts before camping.
pub fn daily_hours(method: Method) -> f64 {
    match method {
        Method::Walk | Method::Cart => 8.0,
        Method::Ride => 9.0,
        Method::Fly => 10.0,
        Method::Ship | Method::Teleport => 24.0,
    }
}

/// How exposed a traveler is. Flying past is safer than walking through.
fn exposure(method: Method) -> f64 {
    match method {
        Method::Walk | Method::Cart => 1.0,
        Method::Ride => 0.8,
        Method::Ship => 0.6,
        Method::Fly => 0.3,
        Method::Teleport => 0.0,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Leg {
    pub route: i64,
    pub from: i64,
    pub to: i64,
    pub terrain: String,
    pub hours: f64,
    pub danger: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct TravelPlan {
    pub method: Method,
    pub legs: Vec<Leg>,
    pub hours: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Nature {
    Hostile,
    Neutral,
    Friendly,
    Hazard,
    Discovery,
}

/// What the referee rolled. Rust decides the kind and how dangerous; the AI fills in who or what.
#[derive(Clone, Debug, Serialize)]
pub struct Encounter {
    pub rarity: Rarity,
    pub nature: Nature,
    pub threat_tier: i32,
    pub danger: i32,
    pub terrain: String,
    pub at_night: bool,
    pub camping: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct TravelOutcome {
    pub arrived: bool,
    /// Where the traveler is now.
    pub location: i64,
    pub minutes: i64,
    pub legs_done: usize,
    pub nights: u32,
    /// What interrupted the journey, if anything.
    pub encounter: Option<Encounter>,
}

#[derive(Clone, Debug)]
struct Edge {
    route: i64,
    to: i64,
    terrain: String,
    km: f64,
    danger: i32,
}

#[derive(PartialEq)]
struct Node(f64, i64);
impl Eq for Node {}
impl PartialOrd for Node {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Node {
    fn cmp(&self, o: &Self) -> Ordering {
        o.0.partial_cmp(&self.0).unwrap_or(Ordering::Equal)
    }
}

/// Rolls what kind of thing happens. Dangerous places lean hostile, safe roads lean friendly.
pub fn roll_encounter(referee: &mut Referee, danger: i32, terrain: &str, at_night: bool, camping: bool) -> Encounter {
    let rarity = referee.rarity();
    let d = danger.clamp(0, 10) as f64;
    let table = [
        (0.10 + d * 0.07, Nature::Hostile),
        (0.35, Nature::Neutral),
        ((0.30 - d * 0.025).max(0.02), Nature::Friendly),
        (0.15, Nature::Hazard),
        (0.12 + rarity.threat_bonus() as f64 * 0.04, Nature::Discovery),
    ];
    let nature = *referee.pick(&table).unwrap_or(&Nature::Neutral);
    // The same scale places use for their hostiles (build::roll_budget): danger 5 country breeds
    // tier 3 trouble, and only rare finds run to legends. Danger counted one for one once made
    // four human smugglers in a swamp tier 7.
    let threat_tier = (danger.max(0) / 2 + 1 + rarity.threat_bonus() + referee.range(-1, 1) as i32).clamp(1, 10);
    Encounter { rarity, nature, threat_tier, danger, terrain: terrain.to_string(), at_night, camping }
}

impl World {
    pub fn add_location(&self, parent: Option<i64>, kind: &str, name: &str, danger: i32, origin: &str) -> Result<i64> {
        self.db
            .execute(
                "INSERT INTO locations (parent_id, kind, name, danger, origin, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![parent, kind, name, danger, origin, self.now()?],
            )
            .map_err(err)?;
        Ok(self.db.last_insert_rowid())
    }

    /// The way between two places. Two places are joined once: a second way between the same
    /// two (a journey's leg laid over a street the Cartographer already made) is the same way.
    pub fn add_route(&self, a: i64, b: i64, terrain: &str, km: f64, danger: i32) -> Result<i64> {
        // A way from a place to itself goes nowhere; callers check before asking for one.
        if a == b {
            return Err("a way from a place to itself".into());
        }
        let existing: Option<i64> = self
            .db
            .query_row(
                "SELECT id FROM routes WHERE ((a = ?1 AND b = ?2) OR (a = ?2 AND b = ?1)) AND concealment = 0 AND one_way = 0 ORDER BY id LIMIT 1",
                params![a, b],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        match existing {
            Some(id) => Ok(id),
            None => self.insert_route(a, b, terrain, km, danger),
        }
    }

    fn insert_route(&self, a: i64, b: i64, terrain: &str, km: f64, danger: i32) -> Result<i64> {
        self.db
            .execute(
                "INSERT INTO routes (a, b, terrain, distance_km, danger) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![a, b, terrain, km, danger],
            )
            .map_err(err)?;
        Ok(self.db.last_insert_rowid())
    }

    /// A route that has to be found before it can be used.
    #[cfg(test)]
    pub fn add_secret_route(&self, a: i64, b: i64, terrain: &str, km: f64, danger: i32, concealment: i32) -> Result<i64> {
        let id = self.insert_route(a, b, terrain, km, danger)?;
        self.db.execute("UPDATE routes SET concealment = ?2 WHERE id = ?1", params![id, concealment]).map_err(err)?;
        Ok(id)
    }

    pub fn route_km(&self, route: i64) -> Result<f64> {
        self.db.query_row("SELECT distance_km FROM routes WHERE id = ?1", params![route], |r| r.get(0)).map_err(err)
    }

    /// The shortest known route straight between two places, in km.
    pub fn km_between(&self, a: i64, b: i64) -> Result<Option<f64>> {
        self.db
            .query_row(
                "SELECT MIN(distance_km) FROM routes WHERE (a = ?1 AND b = ?2) OR (a = ?2 AND b = ?1)",
                params![a, b],
                |r| r.get::<_, Option<f64>>(0),
            )
            .map_err(err)
    }

    /// The settlement a place is in (itself, when it's one), up to twelve places up: one query
    /// for the whole chain.
    pub fn town_of(&self, id: i64) -> Result<Option<i64>> {
        self.db
            .query_row(
                "WITH RECURSIVE up(id, depth) AS (
                     SELECT ?1, 0
                     UNION ALL
                     SELECT l.parent_id, up.depth + 1 FROM locations l JOIN up ON l.id = up.id WHERE l.parent_id IS NOT NULL AND up.depth < 11
                 )
                 SELECT l.id FROM up JOIN locations l ON l.id = up.id WHERE l.kind = 'settlement' ORDER BY up.depth LIMIT 1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)
    }

    /// The one settlement these words name, if exactly one.
    pub fn town_named_in(&self, words: &str) -> Result<Option<i64>> {
        let mut stmt = self.db.prepare("SELECT id, name FROM locations WHERE kind = 'settlement'").map_err(err)?;
        let towns: Vec<(i64, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
        let said = format!(" {} ", super::build::simplify(words));
        let hits: Vec<i64> = towns
            .iter()
            .filter(|(_, n)| {
                let n = super::build::simplify(n);
                n.len() >= 3 && said.contains(&format!(" {n} "))
            })
            .map(|(id, _)| *id)
            .collect();
        Ok(if hits.len() == 1 { Some(hits[0]) } else { None })
    }

    /// Whether these words name a settlement other than `town` ("the inn at Fenford").
    pub fn names_other_town(&self, words: &str, town: Option<i64>) -> Result<bool> {
        let mut stmt = self.db.prepare("SELECT id, name FROM locations WHERE kind = 'settlement'").map_err(err)?;
        let towns: Vec<(i64, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
        let said = format!(" {} ", super::build::simplify(words));
        Ok(towns.iter().filter(|(id, _)| Some(*id) != town).any(|(_, n)| {
            let n = super::build::simplify(n);
            n.len() >= 3 && said.contains(&format!(" {n} "))
        }))
    }

    /// Two spots in one town, or side by side in the same place.
    pub fn same_town(&self, a: i64, b: i64) -> Result<bool> {
        if let (Some(x), Some(y)) = (self.town_of(a)?, self.town_of(b)?) {
            return Ok(x == y);
        }
        let parent = |id: i64| self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![id], |r| r.get::<_, Option<i64>>(0)).map_err(err);
        let (pa, pb) = (parent(a)?, parent(b)?);
        Ok(pa.is_some() && pa == pb || pa == Some(b) || pb == Some(a))
    }

    /// Whether the place is still in the world (a story started over takes every place away).
    pub fn has_location(&self, id: i64) -> Result<bool> {
        self.db.query_row("SELECT EXISTS(SELECT 1 FROM locations WHERE id = ?1)", params![id], |r| r.get(0)).map_err(err)
    }

    pub fn location_name(&self, id: i64) -> Result<String> {
        self.db.query_row("SELECT name FROM locations WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
    }

    pub fn location_kind(&self, id: i64) -> Result<String> {
        self.db.query_row("SELECT kind FROM locations WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
    }

    /// Every route the traveler knows about, as a graph. Unknown and blocked routes don't exist
    /// as far as planning goes.
    fn graph(&self, method: Method) -> Result<HashMap<i64, Vec<Edge>>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT r.id, r.a, r.b, r.terrain, r.distance_km, r.danger, r.one_way FROM routes r
                 JOIN knowledge k ON k.subject = 'route' AND k.subject_id = r.id AND k.state IN ('noticed', 'known')
                 WHERE r.blocked = 0",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, f64>(4)?,
                    r.get::<_, i32>(5)?,
                    r.get::<_, bool>(6)?,
                ))
            })
            .map_err(err)?;
        let mut g: HashMap<i64, Vec<Edge>> = HashMap::new();
        for row in rows {
            let (route, a, b, terrain, km, danger, one_way) = row.map_err(err)?;
            if speed(method, &terrain).is_none() {
                continue;
            }
            g.entry(a).or_default().push(Edge { route, to: b, terrain: terrain.clone(), km, danger });
            if !one_way {
                g.entry(b).or_default().push(Edge { route, to: a, terrain, km, danger });
            }
        }
        Ok(g)
    }

    /// The fastest known way from one place to another, or None if the traveler knows no way.
    pub fn plan_travel(&self, from: i64, to: i64, method: Method) -> Result<Option<TravelPlan>> {
        if method == Method::Teleport {
            // Only to places the traveler has actually been.
            let visited: bool = self
                .db
                .query_row("SELECT visited FROM locations WHERE id = ?1", params![to], |r| r.get(0))
                .optional()
                .map_err(err)?
                .unwrap_or(false);
            return Ok(visited.then(|| TravelPlan { method, legs: Vec::new(), hours: 0.0 }));
        }
        let g = self.graph(method)?;
        let mut best: HashMap<i64, f64> = HashMap::new();
        let mut prev: HashMap<i64, (i64, Edge)> = HashMap::new();
        let mut heap = BinaryHeap::new();
        best.insert(from, 0.0);
        heap.push(Node(0.0, from));
        while let Some(Node(cost, at)) = heap.pop() {
            if at == to {
                break;
            }
            if cost > *best.get(&at).unwrap_or(&f64::INFINITY) {
                continue;
            }
            for e in g.get(&at).into_iter().flatten() {
                let hours = e.km / speed(method, &e.terrain).unwrap_or(1.0);
                let next = cost + hours;
                if next < *best.get(&e.to).unwrap_or(&f64::INFINITY) {
                    best.insert(e.to, next);
                    prev.insert(e.to, (at, e.clone()));
                    heap.push(Node(next, e.to));
                }
            }
        }
        if !best.contains_key(&to) {
            return Ok(None);
        }
        let mut legs = Vec::new();
        let mut cur = to;
        while cur != from {
            let (p, e) = prev.get(&cur).cloned().ok_or("broken path")?;
            let hours = e.km / speed(method, &e.terrain).unwrap_or(1.0);
            legs.push(Leg { route: e.route, from: p, to: cur, terrain: e.terrain, hours, danger: e.danger });
            cur = p;
        }
        legs.reverse();
        let hours = legs.iter().map(|l| l.hours).sum();
        Ok(Some(TravelPlan { method, legs, hours }))
    }

    /// Hours by known roads from one place to every place this method reaches within `limit`
    /// hours: one search for many destinations, where `plan_travel` finds one.
    pub fn hours_within(&self, from: i64, method: Method, limit: f64) -> Result<HashMap<i64, f64>> {
        let g = self.graph(method)?;
        let mut best: HashMap<i64, f64> = HashMap::new();
        let mut heap = BinaryHeap::new();
        best.insert(from, 0.0);
        heap.push(Node(0.0, from));
        while let Some(Node(cost, at)) = heap.pop() {
            if cost > *best.get(&at).unwrap_or(&f64::INFINITY) {
                continue;
            }
            for e in g.get(&at).into_iter().flatten() {
                let next = cost + e.km / speed(method, &e.terrain).unwrap_or(1.0);
                if next <= limit && next < *best.get(&e.to).unwrap_or(&f64::INFINITY) {
                    best.insert(e.to, next);
                    heap.push(Node(next, e.to));
                }
            }
        }
        Ok(best)
    }

    /// Every place in a settlement, at any depth, that isn't inside another settlement in it
    /// (the places whose `town_of` is this one), as (id, name, kind) by id. One query.
    pub fn places_in_town(&self, town: i64) -> Result<Vec<(i64, String, String)>> {
        let mut stmt = self
            .db
            .prepare(
                "WITH RECURSIVE down(id, depth) AS (
                     SELECT id, 1 FROM locations WHERE parent_id = ?1 AND kind <> 'settlement'
                     UNION
                     SELECT l.id, down.depth + 1 FROM locations l JOIN down ON l.parent_id = down.id WHERE l.kind <> 'settlement' AND down.depth < 11
                 )
                 SELECT l.id, l.name, l.kind FROM locations l WHERE l.id IN (SELECT id FROM down) ORDER BY l.id",
            )
            .map_err(err)?;
        let rows = stmt.query_map(params![town], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// The spot partway along a route, created the first time someone gets stopped there.
    pub fn waypoint(&self, route: i64) -> Result<i64> {
        let (a, b, terrain, km, danger, wp): (i64, i64, String, f64, i32, Option<i64>) = self
            .db
            .query_row("SELECT a, b, terrain, distance_km, danger, waypoint_id FROM routes WHERE id = ?1", params![route], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })
            .map_err(err)?;
        if let Some(id) = wp {
            return Ok(id);
        }
        let parent: Option<i64> = self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![a], |r| r.get(0)).map_err(err)?;
        let name = format!("The {terrain} between {} and {}", self.location_name(a)?, self.location_name(b)?);
        let id = self.add_location(parent, "waypoint", &name, danger, "generated")?;
        self.db.execute("UPDATE routes SET waypoint_id = ?2 WHERE id = ?1", params![route, id]).map_err(err)?;
        // From here you can go on or turn back.
        for end in [a, b] {
            let r = self.add_route(id, end, &terrain, km / 2.0, danger)?;
            self.learn("route", r, "known")?;
        }
        self.learn("location", id, "known")?;
        Ok(id)
    }

    /// Walks the plan hour by hour. Time passes, nights are spent camping, and the referee rolls
    /// for every hour on the road. The first encounter stops the journey right there.
    pub fn travel(&self, referee: &mut Referee, traveler: i64, plan: &TravelPlan) -> Result<TravelOutcome> {
        let start = self.now()?;
        let origin = self.entity_location(traveler)?.unwrap_or(0);
        if plan.method == Method::Teleport || plan.legs.is_empty() {
            let dest = plan.legs.last().map(|l| l.to);
            let dest = match (plan.method, dest) {
                (Method::Teleport, _) => return Err("a teleport plan has no legs to walk".into()),
                (_, Some(d)) => d,
                (_, None) => origin,
            };
            return Ok(TravelOutcome { arrived: true, location: dest, minutes: 0, legs_done: 0, nights: 0, encounter: None });
        }
        let per_day = daily_hours(plan.method);
        let mut today = 0.0;
        let mut nights = 0;
        for (i, leg) in plan.legs.iter().enumerate() {
            let mut left = leg.hours;
            while left > 1e-6 {
                if today >= per_day {
                    // Make camp for the night, out where the traveler is. A night's sleep, unless
                    // something finds the camp first.
                    nights += 1;
                    today = 0.0;
                    self.set_resting("sleep")?;
                    for _ in 0..10 {
                        let t = self.advance(HOUR)?;
                        let p = leg.danger as f64 * 0.015 * 0.5 * if clock::is_dark(t) { 1.6 } else { 1.0 };
                        if referee.happens(p) {
                            self.set_resting("")?;
                            let enc = roll_encounter(referee, leg.danger, &leg.terrain, clock::is_dark(t), true);
                            return self.stop(traveler, leg, i, start, nights, enc);
                        }
                    }
                    self.set_resting("")?;
                }
                let step = left.min(1.0).min(per_day - today);
                // A day on the road wears the traveler down, on foot most of all.
                let tiring = match plan.method {
                    Method::Walk => "walk",
                    Method::Ride => "ride",
                    _ => "other",
                };
                self.exert(traveler, (super::body::travel_exertion(tiring) as f64 * step).round() as i32)?;
                let t = self.advance((step * HOUR as f64).round() as i64)?;
                left -= step;
                today += step;
                let dark = clock::is_dark(t);
                let p = leg.danger as f64 * 0.015 * exposure(plan.method) * step * if dark { 1.6 } else { 1.0 };
                if referee.happens(p) {
                    let enc = roll_encounter(referee, leg.danger, &leg.terrain, dark, false);
                    return self.stop(traveler, leg, i, start, nights, enc);
                }
            }
            self.move_entity(traveler, leg.to)?;
        }
        let end = plan.legs.last().map(|l| l.to).unwrap_or(origin);
        Ok(TravelOutcome { arrived: true, location: end, minutes: self.now()? - start, legs_done: plan.legs.len(), nights, encounter: None })
    }

    fn stop(&self, traveler: i64, leg: &Leg, index: usize, start: i64, nights: u32, enc: Encounter) -> Result<TravelOutcome> {
        // Inside a building you're just in the room you left; outdoors you're stuck out there.
        let here = if matches!(leg.terrain.as_str(), "door" | "passage") { leg.from } else { self.waypoint(leg.route)? };
        self.move_entity(traveler, here)?;
        Ok(TravelOutcome { arrived: false, location: here, minutes: self.now()? - start, legs_done: index, nights, encounter: Some(enc) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// City 1 -road- Deep Woods -road- City 2, plus a long safe river.
    fn world() -> (World, i64, i64, i64, i64) {
        let w = World::in_memory().unwrap();
        let region = w.add_location(None, "region", "Vale", 0, "authored").unwrap();
        let c1 = w.add_location(Some(region), "settlement", "Ashford", 0, "authored").unwrap();
        let woods = w.add_location(Some(region), "wilds", "Deep Woods", 6, "authored").unwrap();
        let c2 = w.add_location(Some(region), "settlement", "Brightwater", 0, "authored").unwrap();
        for r in [w.add_route(c1, woods, "forest", 20.0, 6).unwrap(), w.add_route(woods, c2, "forest", 20.0, 6).unwrap()] {
            w.learn("route", r, "known").unwrap();
        }
        let p = w.add_entity("player", "Rook", Some(c1), 1).unwrap();
        (w, c1, woods, c2, p)
    }

    #[test]
    fn no_skipping_the_woods() {
        let (w, c1, woods, c2, _) = world();
        let plan = w.plan_travel(c1, c2, Method::Walk).unwrap().unwrap();
        assert_eq!(plan.legs.len(), 2);
        assert_eq!(plan.legs[0].to, woods);
        assert!((plan.hours - 16.0).abs() < 1e-6, "40km of forest on foot is 16 hours");
    }

    #[test]
    fn unknown_routes_dont_exist() {
        let (w, c1, _, c2, _) = world();
        let secret = w.add_secret_route(c1, c2, "tunnel", 2.0, 0, 8).unwrap();
        assert_eq!(w.plan_travel(c1, c2, Method::Walk).unwrap().unwrap().legs.len(), 2);
        w.learn("route", secret, "known").unwrap();
        let plan = w.plan_travel(c1, c2, Method::Walk).unwrap().unwrap();
        assert_eq!(plan.legs.len(), 1, "found the shortcut");
    }

    #[test]
    fn carts_cant_go_through_forest_and_ships_need_water() {
        let (w, c1, _, c2, _) = world();
        assert!(w.plan_travel(c1, c2, Method::Cart).unwrap().is_none());
        assert!(w.plan_travel(c1, c2, Method::Ship).unwrap().is_none());
        assert!(w.plan_travel(c1, c2, Method::Fly).unwrap().is_some());
    }

    #[test]
    fn teleport_only_to_visited_places() {
        let (w, c1, _, c2, _) = world();
        assert!(w.plan_travel(c1, c2, Method::Teleport).unwrap().is_none());
        w.db.execute("UPDATE locations SET visited = 1 WHERE id = ?1", params![c2]).unwrap();
        assert!(w.plan_travel(c1, c2, Method::Teleport).unwrap().is_some());
    }

    #[test]
    fn the_woods_are_dangerous() {
        let mut stopped = 0;
        let mut camped = 0;
        for seed in 0..300 {
            let (w, c1, _, c2, p) = world();
            let mut r = Referee::seeded(seed);
            let plan = w.plan_travel(c1, c2, Method::Walk).unwrap().unwrap();
            let out = w.travel(&mut r, p, &plan).unwrap();
            if let Some(e) = &out.encounter {
                stopped += 1;
                assert!(!out.arrived);
                assert_eq!(w.location_kind(out.location).unwrap(), "waypoint");
                assert_eq!(w.entity_location(p).unwrap(), Some(out.location));
                assert!(e.threat_tier >= 1);
            } else {
                assert_eq!(w.entity_location(p).unwrap(), Some(c2));
                assert!(out.minutes >= 16 * 60);
            }
            if out.nights > 0 {
                camped += 1;
            }
        }
        // 16 hours at danger 6 is about a 75% chance of something happening on the way.
        assert!(stopped > 150 && stopped < 290, "stopped {stopped} of 300");
        assert!(camped > 0, "two days of walking means a night in the woods");
    }

    #[test]
    fn safe_roads_are_mostly_safe() {
        let w = World::in_memory().unwrap();
        let a = w.add_location(None, "settlement", "A", 0, "authored").unwrap();
        let b = w.add_location(None, "settlement", "B", 0, "authored").unwrap();
        let r = w.add_route(a, b, "road", 10.0, 0).unwrap();
        w.learn("route", r, "known").unwrap();
        let p = w.add_entity("player", "Rook", Some(a), 1).unwrap();
        let mut rf = Referee::seeded(9);
        let plan = w.plan_travel(a, b, Method::Walk).unwrap().unwrap();
        let out = w.travel(&mut rf, p, &plan).unwrap();
        assert!(out.arrived && out.encounter.is_none());
    }
}
