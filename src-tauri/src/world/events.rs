//! Things that come to the player: the world acting on them instead of waiting to be acted on.
//! Rolled by Rust each turn, scaled by how much time passed, and kept with the turn so a reroll
//! of the prose keeps them. At most one big thing a turn; the narrator gets it as <event>.
//!
//! - **The law** comes for someone wanted here, out in the open.
//! - **Grudges walk in:** someone in town who hates the player comes looking for them.
//! - **People who mean to find the player** (their intent says so) do. So do friends, in the hours
//!   people are about. They come by ways they can walk, and wait at the door of a private room.
//! - **Payback:** a gang, guild or cult whose people the player killed or beat, once its own
//!   members know, sends a crew to settle it (a day or more later; stronger factions sooner).
//! - **Danger wanders:** in dangerous places, hostiles in the next room or passage come in,
//!   more often during a long rest or a night's sleep.
//! - **Pickpockets** work crowded towns, more in poor or restless ones. Caught, they're right
//!   there to chase; not caught, the purse is just lighter, and nobody says so.
//! - **Weather** changes outdoors, and the narrator is told when it does. Rain, fog and storms
//!   help anyone trying not to be seen.
//! - **Unrest** boils over in angry towns.
//! - **Everyday happenings,** good and bad, when nothing else came (happenings.rs).
//! - Plus reports from people back from errands, and anyone long overdue.

use rusqlite::{params, OptionalExtension};

use super::clock::{self, HOUR};
use super::referee::Referee;
use super::{err, words, Result, World};

/// Kinds of place open to the sky (weather) and open to the public (the law, crowds).
const OUTDOORS: [&str; 13] = ["wilds", "road", "waypoint", "region", "settlement", "district", "street", "square", "market", "dock", "yard", "landmark", "other"];
const PUBLIC: [&str; 9] = ["settlement", "district", "street", "square", "market", "dock", "yard", "hall", "building"];

/// Weather, and what tends to follow it.
const WEATHER: [(&str, &[(f64, &str)]); 6] = [
    ("clear", &[(0.5, "clear"), (0.3, "cloudy"), (0.1, "windy"), (0.1, "fog")]),
    ("cloudy", &[(0.3, "clear"), (0.3, "cloudy"), (0.3, "rain"), (0.1, "fog")]),
    ("rain", &[(0.4, "rain"), (0.15, "storm"), (0.4, "cloudy"), (0.05, "clear")]),
    ("storm", &[(0.6, "rain"), (0.4, "cloudy")]),
    ("fog", &[(0.5, "clear"), (0.5, "cloudy")]),
    ("windy", &[(0.5, "clear"), (0.5, "cloudy")]),
];

fn weather_line(w: &str) -> &'static str {
    match w {
        "clear" => "The sky clears.",
        "cloudy" => "Clouds roll in and cover the sky.",
        "rain" => "Rain sets in.",
        "storm" => "A storm breaks: hard rain, wind and thunder.",
        "fog" => "Fog creeps in and thickens.",
        _ => "The wind picks up.",
    }
}

/// Words in an intent that mean someone is coming for the player, kindly or not.
const SEEKING: [&str; 14] = ["find", "visit", "see", "meet", "talk to", "speak with", "warn", "repay", "return to", "bring", "deliver", "ask", "thank", "look for"];
const VIOLENT: [&str; 8] = ["kill", "attack", "hurt", "revenge", "avenge", "make them pay", "ambush", "murder"];

pub(super) fn chance_over(per_hour: f64, hours: f64) -> f64 {
    (1.0 - (1.0 - per_hour.clamp(0.0, 0.95)).powf(hours)).clamp(0.0, 0.85)
}

/// The turn's <event> note with the scenario's lines first (its timeline entries the player is
/// there for), whether Events made a note of its own or not.
pub fn with_event_lines(first: Vec<String>, note: Option<String>) -> Option<String> {
    if first.is_empty() {
        return note;
    }
    let lines = first.join("\n");
    Some(match note.as_deref().and_then(|n| n.strip_prefix("<event>\n")) {
        Some(rest) => format!("<event>\n{lines}\n{rest}"),
        None => format!("<event>\n{lines}\n</event>"),
    })
}

impl World {
    /// The weather now, and whether it's the kind that hides people.
    pub fn weather(&self) -> Result<String> {
        Ok(self.meta("weather")?.unwrap_or_else(|| "clear".into()))
    }

    pub fn weather_cover(&self) -> Result<bool> {
        Ok(matches!(self.weather()?.as_str(), "rain" | "storm" | "fog"))
    }

    /// Moves the weather on if it's due. Returns the line when it changed.
    fn step_weather(&self, referee: &mut Referee) -> Result<Option<String>> {
        let now = self.now()?;
        let until = self.meta("weather_until")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        if until > now {
            return Ok(None);
        }
        let current = self.weather()?;
        let table = WEATHER.iter().find(|w| w.0 == current).map(|w| w.1).unwrap_or(WEATHER[0].1);
        let next = referee.pick(&table.iter().map(|(p, w)| (*p, *w)).collect::<Vec<_>>()).copied().unwrap_or("clear");
        self.set_meta("weather", next)?;
        self.set_meta("weather_until", &(now + referee.range(3, 9) * HOUR).to_string())?;
        Ok((next != current && until > 0).then(|| weather_line(next).to_string()))
    }

    /// A bedroom, a cell, somebody's kitchen: not a taproom or a shop, where anyone may walk in.
    fn private_room(&self, loc: i64) -> Result<bool> {
        self.db
            .query_row(
                "SELECT l.kind, l.name, EXISTS(SELECT 1 FROM vendors v JOIN entities e ON e.id = v.entity_id WHERE e.location_id = l.id AND e.alive = 1) FROM locations l WHERE l.id = ?1",
                params![loc],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)),
            )
            .map(|(kind, name, sells)| kind == "room" && !sells && !words::any(&name, &["taproom", "common room", "dining room", "bar", "shop", "store", "lobby", "restaurant", "office", "hall", "parlor", "parlour"]))
            .map_err(err)
    }

    /// Whether anyone could walk in here: some way in stands open, or none was ever drawn.
    fn has_way_in(&self, loc: i64) -> Result<bool> {
        self.db
            .query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM routes WHERE a = ?1 OR b = ?1) OR EXISTS(SELECT 1 FROM routes WHERE blocked = 0 AND requires IS NULL AND concealment = 0 AND (b = ?1 OR (a = ?1 AND one_way = 0)))",
                params![loc],
                |r| r.get(0),
            )
            .map_err(err)
    }

    /// Everything that comes to the player this turn, as <event>. Call with the turn set, after
    /// the player's own actions are resolved.
    pub fn turn_events(&self, referee: &mut Referee, pid: i64, pname: &str) -> Result<Option<String>> {
        let now = self.now()?;
        let last = self.meta("events_at")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(now);
        self.set_meta("events_at", &now.to_string())?;
        let hours = ((now - last).max(0) as f64 / 60.0).min(24.0);
        let mut lines = self.errand_reports(pid, pname)?;
        let Some(here) = self.entity_location(pid)? else { return Ok(None) };
        // What the wider world did, as it reaches the town the player is in. The scenario's own
        // timeline, milestones and endings move on in the turn pipeline under the Scenario Goals
        // switch (Ai::resolve_turn), not here: tied to Events, they never moved with it off.
        lines.extend(self.local_news(here)?);
        let kind = self.location_kind(here)?;
        // The weather moves on everywhere; only someone outdoors is told.
        if let Some(w) = self.step_weather(referee)? && OUTDOORS.contains(&kind.as_str()) {
            lines.push(w);
        }
        let in_fight = self.danger_lock(here)?;
        let town = self.settlement_of(here)?;
        let public = PUBLIC.contains(&kind.as_str()) && town.is_some();
        let sleeping = self.meta("resting")?.unwrap_or_default();
        // Nobody sleeps in a disguise; and people who know the player get a look at them.
        if sleeping == "sleep" {
            self.drop_disguise()?;
        }
        lines.extend(self.disguise_looks(referee, pid, pname)?);
        if !in_fight {
            lines.extend(self.routine_lines(here)?);
        }
        // Reports above don't wait on the clock; chance does.
        if hours == 0.0 {
            return Ok(with_event_lines(lines, None));
        }
        let mut big = None;
        // The law, for someone wanted here, out in the open.
        if big.is_none() && public && !in_fight && let Some(t) = town {
            let crime: Option<String> = self
                .db
                .query_row("SELECT f.summary FROM wanted w JOIN facts f ON f.id = w.fact_id WHERE w.location_id = ?1 AND w.entity_id = ?2 ORDER BY f.juice DESC LIMIT 1", params![t.location_id, pid], |r| r.get(0))
                .optional()
                .map_err(err)?;
            // A good disguise keeps the watch from knowing who they're looking at.
            let hidden = match self.disguise()? {
                Some((_, score, _)) => !self.check_once(referee, "ev:law:disguise", 8.0, score)?.degree.succeeded(),
                None => false,
            };
            if let Some(crime) = crime.filter(|_| !hidden) && self.happens_once(referee, "ev:law", chance_over(0.08 + 0.02 * t.size as f64, hours))? {
                let town_name = self.location_name(t.location_id)?;
                let watch = self.add_entity("group", &format!("{town_name} Watch"), Some(here), (2 + t.size as i32 / 2).clamp(2, 5))?;
                self.db
                    .execute("UPDATE entities SET count = ?2, aware = 1, perception = 6, detail = 'Town guards, come to arrest a wanted criminal.' WHERE id = ?1", params![watch, 2 + t.size as i32])
                    .map_err(err)?;
                self.learn("entity", watch, "noticed")?;
                big = Some(format!("Guards of the {town_name} watch come into view, and they're looking for {pname}: {}", crime.trim_end_matches('.')));
            }
        }
        // Someone who hates the player, or means to find them, and is in town.
        if big.is_none() && !sleeping.eq("sleep") && let Some(t) = town {
            type Near = (i64, String, i32, i32, i32, String, i64, i64);
            let near: Vec<Near> = {
                let mut stmt = self
                    .db
                    .prepare(
                        "SELECT e.id, e.name, m.trust, m.affection, m.fear, m.intent, e.location_id, m.updated_at FROM entities e JOIN npc_minds m ON m.entity_id = e.id
                             WHERE e.alive = 1 AND e.kind = 'npc' AND e.location_id IS NOT NULL AND e.location_id <> ?1
                             AND e.id NOT IN (SELECT entity_id FROM party) AND e.id NOT IN (SELECT agent_id FROM errands WHERE status IN ('out', 'held'))
                             AND e.id NOT IN (SELECT worker_id FROM jobs WHERE status = 'active' AND holding_id IS NOT NULL)",
                    )
                    .map_err(err)?;
                let rows = stmt.query_map(params![here], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let first = pname.split_whitespace().next().unwrap_or(pname).to_lowercase();
            for (id, name, trust, affection, fear, intent, at, since) in near {
                let about_player = words::mentions(&intent, &first) || words::mentions(&intent, "the player");
                let hates = trust <= -6 && affection <= -5 && fear <= 4;
                // Coming to hurt the player takes both: an intent that says so (not "would never
                // hurt her") and real ill will. Words alone never make a friend an enemy.
                let violent = about_player && words::affirms(&intent, &VIOLENT) && (trust <= -3 || affection <= -3);
                let seeking = about_player && words::affirms(&intent, &SEEKING);
                let fond = trust >= 4 && affection >= 5 && !clock::is_dark(now);
                let p = if hates || violent { 0.05 } else if seeking { 0.15 } else if fond { 0.03 } else { continue };
                // Only now, for the few with a reason to come, where in the world they are.
                if self.settlement_of(at)?.map(|s| s.location_id) != Some(t.location_id) {
                    continue;
                }
                // They've been on their way since they made up their mind, by ways they can walk.
                let Some(from) = self.way_in(at, here, (now - since).max(now - last).min(clock::DAY))? else { continue };
                if self.state_detail(id, "routine", "activity")?.is_some() || self.state_detail(id, "visit", "waiting")?.is_some() || !self.happens_once(referee, &format!("ev:seek:{id}"), chance_over(p, hours))? {
                    continue;
                }
                // Nobody walks in on the player in a room: they come as far as the door, and the
                // player decides, or they do.
                if self.private_room(here)? {
                    if at != from {
                        self.move_entity(id, from)?;
                    }
                    self.episode(id, "visit", "waiting", "at the door", false, Some(now + HOUR))?;
                    self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![id]).map_err(err)?;
                    big = Some(if hates || violent {
                        format!("Someone is right outside the door: {name}, who has clearly come looking for {pname}.")
                    } else if seeking {
                        format!("There's a knock at the door: {name}, looking for {pname}.")
                    } else {
                        format!("There's a knock at the door: {name}, come to see how {pname} is.")
                    });
                    break;
                }
                self.move_entity(id, here)?;
                self.learn("entity", id, "known")?;
                if hates || violent {
                    self.db.execute("UPDATE entities SET aware = 1, hostile = ?2 WHERE id = ?1", params![id, violent]).map_err(err)?;
                    big = Some(format!("{name} turns up here, and has clearly come looking for {pname}."));
                } else {
                    self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![id]).map_err(err)?;
                    big = Some(if seeking { format!("{name} arrives, looking for {pname}.") } else { format!("{name} happens by, glad to see {pname}.") });
                }
                break;
            }
        }
        // Payback, from a faction whose people the player killed or beat, once its own know.
        if big.is_none() && !in_fight && (public || OUTDOORS.contains(&kind.as_str()) || self.has_way_in(here)?) {
            let owed: Option<(i64, i64, String, String, i32)> = self
                .db
                .query_row(
                    "SELECT f.id, fa.id, fa.name, f.kind, fa.strength FROM facts f JOIN entities v ON v.id = f.victim_id JOIN factions fa ON fa.id = v.faction_id
                     WHERE f.actor_id = ?1 AND f.kind IN ('killing', 'assault') AND f.at <= ?2 AND fa.strength >= 2
                     AND fa.kind NOT IN ('monsters', 'beasts', 'kingdom')
                     AND EXISTS (SELECT 1 FROM beliefs b JOIN entities k ON k.id = b.entity_id WHERE b.fact_id = f.id AND k.faction_id = fa.id AND k.alive = 1 AND k.id <> v.id)
                     AND NOT EXISTS (SELECT 1 FROM meta WHERE key = 'payback:' || f.id)
                     ORDER BY f.kind = 'killing' DESC, f.juice DESC, f.at LIMIT 1",
                    params![pid, now - clock::DAY],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .map_err(err)?;
            if let Some((fact, faction, fname, what, strength)) = owed {
                let hidden = match self.disguise()? {
                    Some((_, score, _)) => !self.check_once(referee, "ev:payback:disguise", 8.0, score)?.degree.succeeded(),
                    None => false,
                };
                let per_hour = 0.01 * strength as f64 * if what == "killing" { 1.5 } else { 1.0 };
                if !hidden && self.happens_once(referee, &format!("ev:payback:{fact}"), chance_over(per_hour, hours))? {
                    self.set_meta(&format!("payback:{fact}"), &now.to_string())?;
                    let crew = self.add_entity("group", &format!("{fname} enforcers"), Some(here), (1 + strength / 2).clamp(2, 6))?;
                    self.db
                        .execute(
                            "UPDATE entities SET count = ?2, aware = 1, hostile = 1, perception = 5, faction_id = ?3, detail = ?4 WHERE id = ?1",
                            params![crew, (2 + strength / 3).clamp(2, 5), faction, format!("Sent by {fname} to settle a score with {pname}.")],
                        )
                        .map_err(err)?;
                    self.learn("entity", crew, "noticed")?;
                    let why = if what == "killing" { "for the blood on their hands" } else { "for the beating they handed out" };
                    big = Some(if sleeping == "sleep" {
                        format!("{pname} wakes to {fname}'s people closing in, come to settle a score {why}.")
                    } else {
                        format!("{fname}'s people have found {pname}, and they've come to settle a score {why}.")
                    });
                }
            }
        }
        let patient = self.options()?.1.patient();
        // Out among people, where a town's everyday life goes on around the player.
        let about = if in_fight || !sleeping.is_empty() || self.private_room(here)? { None } else { town.filter(|_| public).map(|t| t.location_id) };
        if patient {
            if big.is_none() && let Some(t) = about {
                big = self.around(referee, t, pid, pname, hours)?;
            }
            lines.extend(big);
            return Ok(with_event_lines(lines, None));
        }
        // Danger next door wanders in, more often over a long rest.
        if big.is_none() && !in_fight {
            let danger = self.danger_of(here)?;
            if danger >= 3 {
                // In town, only beasts and people who already know the player come looking: a
                // thug next door who has never laid eyes on them doesn't walk into their room.
                let in_town = self.town_of(here)?.is_some();
                let roamers: Vec<(i64, String, String)> = {
                    let mut stmt = self
                        .db
                        .prepare(
                            "SELECT e.id, e.name, l.name, e.kind, e.aware FROM routes r JOIN entities e ON e.location_id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END JOIN locations l ON l.id = e.location_id
                             WHERE r.distance_km<=?2 AND r.blocked=0 AND r.requires IS NULL AND r.concealment=0 AND (r.b = ?1 OR (r.a = ?1 AND r.one_way=0)) AND e.alive = 1 AND e.hostile = 1 AND e.kind <> 'player' AND e.kind <> 'fallen' ORDER BY e.id",
                        )
                        .map_err(err)?;
                    let rows = stmt.query_map(params![here,hours*5.0], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, bool>(4)?))).map_err(err)?;
                    let all: Vec<(i64, String, String, String, bool)> = rows.collect::<std::result::Result<_, _>>().map_err(err)?;
                    all.into_iter().filter(|r| !in_town || r.3 == "creature" || r.4).map(|r| (r.0, r.1, r.2)).collect()
                };
                let per_hour = 0.02 * danger as f64 * if sleeping.is_empty() { 1.0 } else { 2.0 };
                if let Some((id, name, from)) = roamers.first().cloned() && self.happens_once(referee, "ev:wander", chance_over(per_hour, hours))? {
                    self.move_entity(id, here)?;
                    self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![id]).map_err(err)?;
                    self.learn("entity", id, "noticed")?;
                    big = Some(if sleeping == "sleep" {
                        format!("{pname} wakes to {name} coming in from {from}.")
                    } else {
                        format!("{name} comes in from {from}.")
                    });
                }
            }
        }
        // Pickpockets in crowded towns.
        if big.is_none() && public && !in_fight && let Some(t) = town && t.size >= 2 && !sleeping.eq("sleep") {
            let unrest: i32 = self.db.query_row("SELECT unrest FROM settlements WHERE location_id = ?1", params![t.location_id], |r| r.get(0)).map_err(err)?;
            let per_hour = 0.02 * (1.0 + unrest as f64 / 5.0) * (2.0 - t.wealth as f64 / 3.0).max(0.5);
            if self.happens_once(referee, "ev:pickpocket", chance_over(per_hour, hours))? {
                let purse = self.purse(pid)?;
                let have = self.balance(purse)?;
                if have > 0 {
                    let eye = self.eye(pid)? + super::growth::rank_bonus(self.skill_rank(pid, "perception")?);
                    let c = self.check_once(referee, "ev:pickpocket:check", 9.0, eye)?;
                    if c.degree.succeeded() {
                        // Nobody notices. The purse is just lighter.
                        let take = ((have as f64) * (0.1 + 0.2 * referee.unit())).round().max(1.0) as i64;
                        self.transfer(purse, super::economy::WORLD_ACCOUNT, take.min(have), "pickpocketed")?;
                        self.log_event("pickpocketed", Some(here), serde_json::json!({ "amount": take }))?;
                    } else {
                        let thief = self.add_entity("npc", "Pickpocket", Some(here), 2)?;
                        self.db
                            .execute("UPDATE entities SET aware = 1, stealth = 3, detail = 'A street thief, caught with a hand in a purse.' WHERE id = ?1", params![thief])
                            .map_err(err)?;
                        self.learn("entity", thief, "noticed")?;
                        big = Some(format!("Someone's hand is in {pname}'s coin purse: a pickpocket, caught in the act and already pulling away."));
                    }
                }
            }
        }
        // Angry towns boil over.
        if big.is_none() && public && let Some(t) = town {
            let (unrest, prosperity): (i32, f64) = self.db.query_row("SELECT unrest, prosperity FROM settlements WHERE location_id = ?1", params![t.location_id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            if unrest >= 7 && self.happens_once(referee, "ev:unrest", chance_over(0.04, hours))? {
                let crushing: bool = self.db.query_row("SELECT COUNT(*) > 0 FROM holdings WHERE location_id = ?1 AND kind = 'settlement' AND policy IN ('high', 'crushing')", params![t.location_id], |r| r.get(0)).map_err(err)?;
                let why = if crushing { "the taxes" } else if prosperity < 0.9 { "the price of bread" } else { "the people who run the town" };
                big = Some(format!("An angry crowd is gathering nearby, shouting about {why}."));
            }
        }
        // Most of what goes on in a town has nothing to do with the player.
        if big.is_none() && let Some(t) = about {
            big = self.around(referee, t, pid, pname, hours)?;
        }
        lines.extend(big);
        Ok((!lines.is_empty()).then(|| format!("<event>\n{}\n</event>", lines.join("\n"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::knowledge::FactIn;

    #[test]
    fn the_scenario_has_its_own_switch_and_its_lines_join_the_event_note() {
        assert_eq!(with_event_lines(vec![], None), None);
        assert_eq!(with_event_lines(vec![], Some("<event>\nRain.\n</event>".into())).as_deref(), Some("<event>\nRain.\n</event>"));
        assert_eq!(with_event_lines(vec!["The bells ring.".into()], None).as_deref(), Some("<event>\nThe bells ring.\n</event>"));
        assert_eq!(
            with_event_lines(vec!["The bells ring.".into()], Some("<event>\nRain.\n</event>".into())).as_deref(),
            Some("<event>\nThe bells ring.\nRain.\n</event>")
        );
        // Events alone never moves a scenario on: that's the Scenario Goals switch's (Ai::resolve_turn).
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        w.set_turn("m1", "").unwrap();
        w.set_meta("scenario", "{\"milestones\":[],\"endings\":[],\"timeline\":[{\"day\":1,\"hour\":0,\"what\":\"The bells ring.\",\"place\":\"\"}]}").unwrap();
        let note = w.turn_events(&mut Referee::seeded(1), p, "Wren").unwrap().unwrap_or_default();
        assert!(!note.contains("The bells ring."), "{note}");
        assert_eq!(w.advance_scenario().unwrap(), vec!["The bells ring.".to_string()]);
    }

    #[test]
    fn the_law_comes_for_the_wanted_and_weather_moves_on() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.db.execute("UPDATE locations SET kind = 'settlement' WHERE id = ?1", params![here]).unwrap();
        w.add_settlement(here, 2, 3).unwrap();
        w.set_turn("t0", "").unwrap();
        let f = w.witnessed(&FactIn { kind: "killing".into(), summary: "Wren killed a guard at Ashford.".into(), actor: Some(p), victim: None, location: Some(here), juice: 5, crime: true }, &[]).unwrap();
        let fact = f.unwrap_or_else(|| {
            w.db.execute("INSERT INTO facts (at, kind, summary, actor_id, location_id, juice, crime) VALUES (0, 'killing', 'Wren killed a guard at Ashford.', ?1, ?2, 5, 1)", params![p, here]).unwrap();
            w.db.last_insert_rowid()
        });
        w.db.execute("INSERT OR IGNORE INTO wanted (location_id, entity_id, fact_id, at) VALUES (?1, ?2, ?3, 0)", params![here, p, fact]).unwrap();
        let mut came = false;
        for i in 0..20 {
            w.set_turn(&format!("t{i}"), "").unwrap();
            w.advance(3 * HOUR).unwrap();
            if let Some(e) = w.turn_events(&mut Referee::seeded(i), p, "Wren").unwrap() && e.contains("watch come into view") {
                came = true;
                break;
            }
        }
        assert!(came);
        assert!(w.meta("weather").unwrap().is_some());
    }

    #[test]
    fn a_gang_pays_back_a_killing_once_its_own_know() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ruin").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.db.execute("UPDATE locations SET kind = 'wilds', danger = 0 WHERE id = ?1", params![here]).unwrap();
        w.db.execute("INSERT INTO factions (name, kind, strength) VALUES ('The Red Hand', 'bandits', 6)", []).unwrap();
        let gang = w.db.last_insert_rowid();
        let dead = w.add_entity("npc", "Cutter", Some(here), 2).unwrap();
        let boss = w.add_entity("npc", "Mother Rook", None, 4).unwrap();
        w.db.execute("UPDATE entities SET faction_id = ?2 WHERE id IN (?1, ?3)", params![dead, gang, boss]).unwrap();
        w.db.execute("UPDATE entities SET alive = 0 WHERE id = ?1", params![dead]).unwrap();
        w.db.execute("INSERT INTO facts (at, kind, summary, actor_id, victim_id, location_id, juice, crime) VALUES (0, 'killing', 'Wren killed Cutter.', ?1, ?2, ?3, 4, 1)", params![p, dead, here]).unwrap();
        let fact = w.db.last_insert_rowid();
        // Nobody in the gang knows yet: nothing comes.
        for i in 0..3 {
            w.set_turn(&format!("a{i}"), "").unwrap();
            w.advance(24 * HOUR).unwrap();
            assert!(!w.turn_events(&mut Referee::seeded(i), p, "Wren").unwrap().unwrap_or_default().contains("settle a score"));
        }
        w.db.execute("INSERT INTO beliefs (entity_id, fact_id, how, at) VALUES (?1, ?2, 'told', 0)", params![boss, fact]).unwrap();
        let mut came = false;
        for i in 0..10 {
            w.set_turn(&format!("b{i}"), "").unwrap();
            w.advance(24 * HOUR).unwrap();
            if w.turn_events(&mut Referee::seeded(100 + i), p, "Wren").unwrap().is_some_and(|e| e.contains("settle a score")) {
                came = true;
                break;
            }
        }
        assert!(came);
        let (hostile, fac): (bool, i64) = w.db.query_row("SELECT hostile, faction_id FROM entities WHERE name = 'The Red Hand enforcers' AND location_id = ?1", params![here], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert!(hostile && fac == gang);
        // Once settled (or attempted), the same killing doesn't send a second crew.
        w.db.execute("UPDATE entities SET alive = 0 WHERE name = 'The Red Hand enforcers'", []).unwrap();
        for i in 0..5 {
            w.set_turn(&format!("c{i}"), "").unwrap();
            w.advance(24 * HOUR).unwrap();
            assert!(!w.turn_events(&mut Referee::seeded(200 + i), p, "Wren").unwrap().unwrap_or_default().contains("settle a score"));
        }
    }

    #[test]
    fn someone_looking_for_the_player_walks_there_and_knocks_at_a_private_door() {
        // How the first of twenty tries reaches the player: (the event, where the visitor is).
        let come = |kind: &str, name: &str, blocked: bool| {
            let mut w = World::in_memory().unwrap();
            let p = w.ensure_player("Wren", "Salt Inn").unwrap();
            let inn = w.entity_location(p).unwrap().unwrap();
            let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
            w.add_settlement(town, 2, 3).unwrap();
            w.db.execute("UPDATE locations SET kind = 'building', parent_id = ?2 WHERE id = ?1", params![inn, town]).unwrap();
            let room = w.add_location(Some(town), kind, name, 0, "authored").unwrap();
            let mill = w.add_location(Some(town), "building", "Mill", 0, "authored").unwrap();
            let door = w.add_route(inn, room, "door", 0.01, 0).unwrap();
            w.add_route(inn, mill, "road", 0.6, 0).unwrap();
            w.db.execute("UPDATE routes SET blocked = ?2 WHERE id = ?1", params![door, blocked]).unwrap();
            w.move_entity(p, room).unwrap();
            let oda = w.add_entity("npc", "Oda", Some(mill), 2).unwrap();
            w.db.execute("INSERT INTO npc_minds (entity_id, intent, updated_at) VALUES (?1, 'Find Wren and warn them.', 1)", params![oda]).unwrap();
            for i in 0..20 {
                w.set_turn(&format!("t{i}"), "").unwrap();
                w.advance(60).unwrap();
                if let Some(e) = w.turn_events(&mut Referee::seeded(i), p, "Wren").unwrap().filter(|e| e.contains("Oda")) {
                    return Some((e, w.location_name(w.entity_location(oda).unwrap().unwrap()).unwrap()));
                }
            }
            None
        };
        let (event, at) = come("building", "Bakery", false).unwrap();
        assert!(event.contains("Oda arrives") && at == "Bakery", "{event} at {at}");
        let (event, at) = come("room", "Guest Room", false).unwrap();
        assert!(event.contains("knock") && at == "Salt Inn", "{event} at {at}");
        let (event, at) = come("room", "Taproom", false).unwrap();
        assert!(event.contains("Oda arrives") && at == "Taproom", "{event} at {at}");
        assert_eq!(come("room", "Cell", true), None, "nobody walks through a barred door");
    }

    #[test]
    fn a_friend_in_town_drops_by_in_daylight() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let town = w.entity_location(p).unwrap().unwrap();
        w.db.execute("UPDATE locations SET kind = 'settlement' WHERE id = ?1", params![town]).unwrap();
        w.add_settlement(town, 2, 1).unwrap();
        let mill = w.add_location(Some(town), "building", "Mill", 0, "authored").unwrap();
        let oda = w.add_entity("npc", "Oda", Some(mill), 2).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id, trust, affection) VALUES (?1, 6, 7)", params![oda]).unwrap();
        let mut came = false;
        for i in 0..200 {
            w.set_turn(&format!("t{i}"), "").unwrap();
            w.advance(60).unwrap();
            if w.turn_events(&mut Referee::seeded(i), p, "Wren").unwrap().is_some_and(|e| e.contains("Oda happens by")) {
                assert!(!clock::is_dark(w.now().unwrap()));
                came = true;
                break;
            }
        }
        assert!(came);
        assert!(!w.db.query_row("SELECT hostile FROM entities WHERE id = ?1", params![oda], |r| r.get::<_, bool>(0)).unwrap());
    }

    #[test]
    fn hostiles_next_door_wander_in_during_a_long_sleep() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ruin").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.db.execute("UPDATE locations SET kind = 'dungeon', danger = 6 WHERE id = ?1", params![here]).unwrap();
        let next = w.add_location(None, "room", "Crypt", 6, "authored").unwrap();
        w.add_route(here, next, "passage", 0.01, 0).unwrap();
        let ghoul = w.add_entity("creature", "Ghoul", Some(next), 3).unwrap();
        w.db.execute("UPDATE entities SET hostile = 1 WHERE id = ?1", params![ghoul]).unwrap();
        w.set_meta("resting", "sleep").unwrap();
        let mut came = false;
        for i in 0..10 {
            w.set_turn(&format!("s{i}"), "").unwrap();
            w.advance(8 * HOUR).unwrap();
            if w.turn_events(&mut Referee::seeded(i), p, "Wren").unwrap().is_some_and(|e| e.contains("wakes to Ghoul")) {
                came = true;
                break;
            }
            w.move_entity(ghoul, next).unwrap();
        }
        assert!(came);
        assert_eq!(w.entity_location(ghoul).unwrap(), Some(here));
    }
}
