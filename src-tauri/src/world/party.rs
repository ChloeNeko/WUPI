//! The player's party: companions who come along out of loyalty, hirelings who come for pay.
//!
//! - **Joining.** Asking someone to come along is a persuasion check against their wits, eased
//!   by how much they trust and like the player and made harder by having a life to leave.
//!   Hiring is money talking: a daily wage at local prices, by their skill and strength, the
//!   first day paid up front.
//! - **Following.** Members with the player go wherever the player goes, through doors and on
//!   journeys. Told to wait, they stay put until told to follow again.
//! - **Fighting.** When it comes to blows, members fight alongside the player, and foes may turn
//!   on them instead. They can be hurt, knocked out or killed like anyone.
//! - **Leaving.** A companion who has come to distrust, dislike or fear the player walks away.
//!   A hireling whose wages can't be paid leaves the player's service.
//! - At most PARTY_MAX travel with the player.

use rusqlite::{params, OptionalExtension};

use super::clock::DAY;
use super::referee::{Degree, Referee};
use super::resolve::{after_hit, Body, Harm};
use super::{err, Result, World};

pub const PARTY_MAX: usize = 5;

#[derive(Clone, Debug)]
pub struct Member {
    pub id: i64,
    pub name: String,
    pub role: String,
    pub status: String,
    pub wage: i64,
    pub task: String,
}

/// Words that say a hire is for fighting.
const FIGHTING: [&str; 10] = ["guard", "bodyguard", "sword", "sellsword", "mercenary", "merc", "fight", "protect", "escort", "soldier"];

pub fn for_fighting(words: &str) -> bool {
    super::words::any(words, &FIGHTING)
}

/// Words that name a crowd, not a person: a setup or tracker sometimes files "Fishermen" as one
/// person, and a crowd never gets a portrait of its own beside the message box.
const CROWDS: &[&str] = &[
    "men", "women", "fishermen", "guardsmen", "watchmen", "longshoremen", "townsfolk", "folk", "people", "crowd", "crew", "guards", "soldiers",
    "sailors", "patrons", "villagers", "bandits", "thugs", "merchants", "workers", "dockworkers", "dockhands", "deckhands", "laborers", "labourers",
    "porters", "hands", "children", "priests", "monks", "knights", "mercenaries", "pirates", "smugglers", "drinkers", "gamblers", "players",
    "travelers", "travellers", "pilgrims", "farmers", "regulars", "locals", "onlookers", "guests", "customers", "revelers", "revellers", "drunks",
    "beggars", "urchins", "nobles", "fishers", "fishwives", "traders", "peddlers", "hunters", "miners", "servants", "maids", "musicians",
];

/// Whether a name is a crowd's ("Fishermen", "the dock guards"), by its last word.
pub fn is_crowd(name: &str) -> bool {
    let s = super::build::simplify(name);
    s.split(' ').next_back().is_some_and(|w| CROWDS.contains(&w))
}

/// Whether a name in the world is the one on a card: the same name, or one of them is the
/// other's first name ("Mira" and "Mira Solis"). Simplified first, so case and marks don't matter.
pub fn same_person(world_name: &str, card_name: &str) -> bool {
    let a = super::build::simplify(world_name);
    let b = super::build::simplify(card_name);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let first = |s: &str| s.split(' ').next().unwrap_or("").to_string();
    a == b || (b.len() >= 3 && first(&a) == b) || (a.len() >= 3 && first(&b) == a)
}

impl World {
    /// Of these card names, the people the world knows to be somewhere other than the player
    /// character, or dead: the portraits beside the message box dim them, so nobody three towns
    /// away is asked to answer. Someone the world hasn't met yet, or hasn't placed, isn't away.
    pub fn away_of(&self, names: &[String]) -> Result<Vec<String>> {
        let Some(p) = self.player()? else { return Ok(Vec::new()) };
        let here = self.entity_location(p)?;
        let mut stmt = self.db.prepare("SELECT name, location_id, alive FROM entities WHERE kind <> 'player'").map_err(err)?;
        let people: Vec<(String, Option<i64>, bool)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
        let mut away = Vec::new();
        for name in names {
            let found: Vec<&(String, Option<i64>, bool)> = people.iter().filter(|(n, _, _)| same_person(n, name)).collect();
            // Anyone of that name alive and here (or unplaced) can answer; two people sharing a
            // first name never dim the one who's here.
            let can = found.is_empty() || found.iter().any(|(_, at, alive)| *alive && (at.is_none() || *at == here));
            if !can {
                away.push(name.clone());
            }
        }
        Ok(away)
    }

    /// The people who matter that the player character can see right now: single people with a
    /// name of their own and a mind (npc_minds), alive and in the same place, and not hidden from
    /// them (present_names keeps the fog). For the portraits beside the message box, beside the card's
    /// characters, so an important newcomer can be asked to answer too.
    pub fn people_here(&self) -> Result<Vec<String>> {
        let Some(p) = self.player()? else { return Ok(Vec::new()) };
        let Some(here) = self.entity_location(p)? else { return Ok(Vec::new()) };
        let seen = self.present_names(here)?;
        let mut stmt = self
            .db
            .prepare("SELECT e.name FROM entities e JOIN npc_minds m ON m.entity_id = e.id WHERE e.kind = 'npc' AND e.alive = 1 AND e.location_id = ?1 ORDER BY e.id")
            .map_err(err)?;
        let minds: Vec<String> = stmt.query_map(params![here], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
        let mut out: Vec<String> = Vec::new();
        for n in minds {
            // A person of name ("Etta Grell", "Captain Hale"), never a role ("Dockhand") or a crowd.
            if seen.contains(&n) && !out.contains(&n) && !is_crowd(&n) && super::delta::personal_name(&n) {
                out.push(n);
            }
        }
        Ok(out)
    }

    pub fn party(&self) -> Result<Vec<Member>> {
        let mut stmt = self
            .db
            .prepare("SELECT p.entity_id, e.name, p.role, p.status, p.wage, p.task FROM party p JOIN entities e ON e.id = p.entity_id WHERE e.alive = 1 ORDER BY p.joined_at, p.entity_id")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| Ok(Member { id: r.get(0)?, name: r.get(1)?, role: r.get(2)?, status: r.get(3)?, wage: r.get(4)?, task: r.get(5)? }))
            .map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    pub fn member(&self, id: i64) -> Result<Option<Member>> {
        Ok(self.party()?.into_iter().find(|m| m.id == id))
    }

    /// Members traveling with the player right now (not waiting, not away).
    pub fn party_with(&self) -> Result<Vec<Member>> {
        Ok(self.party()?.into_iter().filter(|m| m.status == "with").collect())
    }

    fn feelings(&self, id: i64) -> Result<Option<(i32, i32, i32)>> {
        self.db
            .query_row("SELECT trust, affection, fear FROM npc_minds WHERE entity_id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .map_err(err)
    }

    fn join(&self, id: i64, role: &str, wage: i64, task: &str, player: &str) -> Result<()> {
        let now = self.now()?;
        self.db
            .execute(
                "INSERT OR REPLACE INTO party (entity_id, role, wage, paid_until, status, joined_at, task) VALUES (?1, ?2, ?3, ?4, 'with', ?5, ?6)",
                params![id, role, wage, if wage > 0 { now + DAY } else { 0 }, now, task],
            )
            .map_err(err)?;
        self.db.execute("UPDATE npc_minds SET activity = ?2 WHERE entity_id = ?1", params![id, format!("traveling with {player}")]).map_err(err)?;
        self.db.execute("UPDATE entities SET hostile = 0, aware = 1 WHERE id = ?1", params![id]).map_err(err)?;
        Ok(())
    }

    /// Asks someone to come along, for no pay.
    pub fn recruit(&self, referee: &mut Referee, key: &str, pname: &str, who: &Body, ability: f64, attitude_shift: f64) -> Result<String> {
        if self.member(who.id)?.is_some() {
            return Ok(format!("{} is already with {pname}.", who.name));
        }
        if self.party()?.len() >= PARTY_MAX {
            return Ok(format!("{pname} asks {} to come along, but already has as many people as anyone could lead.", who.name));
        }
        if who.hostile {
            return Ok(format!("{pname} asks {} to come along; they won't hear of it.", who.name));
        }
        if who.kind != "npc" {
            return Ok(format!("{pname} asks {} to come along, but that's not something they'll do for the asking.", who.name));
        }
        let feelings = self.feelings(who.id)?;
        // Nobody drops their own life for a stranger; trust and warmth make it easier.
        let (t, a, f) = feelings.unwrap_or((0, 0, 0));
        let difficulty = who.shrewd() + attitude_shift + if feelings.is_some() { 2.0 } else { 4.0 } - 0.4 * (t + a) as f64 + 0.3 * f as f64;
        let c = self.check_once(referee, key, ability, difficulty)?;
        let line = match c.degree {
            Degree::CriticalSuccess => format!("{pname} asks {} to come along: they agree gladly.", who.name),
            Degree::Success => format!("{pname} asks {} to come along: they agree.", who.name),
            Degree::Partial => format!("{pname} asks {} to come along: they agree, with misgivings.", who.name),
            Degree::Failure => format!("{pname} asks {} to come along: they decline.", who.name),
            Degree::CriticalFailure => format!("{pname} asks {} to come along: they refuse, and think less of {pname} for asking.", who.name),
        };
        if c.degree.succeeded() {
            self.join(who.id, "companion", 0, "", pname)?;
        } else if c.degree == Degree::CriticalFailure && feelings.is_some() {
            self.db.execute("UPDATE npc_minds SET trust = MAX(-10, trust - 1) WHERE entity_id = ?1", params![who.id]).map_err(err)?;
        }
        Ok(line)
    }

    /// Takes someone on for pay to travel with the player (a guard, a guide, a porter).
    pub fn hire_member(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, who: &Body, here: i64, task: &str) -> Result<String> {
        if let Some(m) = self.member(who.id)? && m.role == "hireling" {
            return Ok(format!("{} already works for {pname}.", who.name));
        }
        if self.member(who.id)?.is_none() && self.party()?.len() >= PARTY_MAX {
            return Ok(format!("{pname} wants to hire {}, but already has as many people as anyone could lead.", who.name));
        }
        if who.hostile || who.kind == "creature" {
            return Ok(format!("{pname} tries to hire {}; that's not going to happen.", who.name));
        }
        let fighting = for_fighting(task);
        let wage = self.haggled(who.id, self.wage_of(here, who.id, if fighting { "melee" } else { "" }, fighting)?, true)?;
        let purse = self.purse(pid)?;
        let have = self.balance(purse)?;
        if have < wage {
            return Ok(format!("{} would want {} a day, and {pname} only has {}.", who.name, self.money(wage)?, self.money(have)?));
        }
        if let Some((t, _, _)) = self.feelings(who.id)? {
            if t <= -4 {
                return Ok(format!("{pname} offers {} work at {} a day; they won't work for {pname} at any price.", who.name, self.money(wage)?));
            }
            // Money talks, louder to the greedy, softer to those with a life to leave.
            let difficulty = who.shrewd() - 3.0 - (self.greed(who.id)? - 50.0) / 25.0 - 0.3 * t as f64;
            let c = self.check_once(referee, key, 6.0, difficulty)?;
            if !c.degree.succeeded() {
                return Ok(format!("{pname} offers {} work at {} a day; they turn it down.", who.name, self.money(wage)?));
            }
        }
        let till = self.purse(who.id)?;
        self.transfer(purse, till, wage, "a day's wages")?;
        self.join(who.id, "hireling", wage, task.trim(), pname)?;
        let what = if task.trim().is_empty() { String::new() } else { format!(" ({})", task.trim()) };
        Ok(format!("{pname} hires {}{what} for {} a day, paying the first day now.", who.name, self.money(wage)?))
    }

    /// Lets a member go. They stay where they are.
    pub fn dismiss_member(&self, pname: &str, id: i64) -> Result<Option<String>> {
        let Some(m) = self.member(id)? else { return Ok(None) };
        self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![id]).map_err(err)?;
        self.db.execute("UPDATE npc_minds SET activity = '' WHERE entity_id = ?1", params![id]).map_err(err)?;
        Ok(Some(if m.role == "hireling" { format!("{pname} lets {} go from their service.", m.name) } else { format!("{pname} and {} part ways.", m.name) }))
    }

    /// Tells a member to wait here or to follow again.
    pub fn order_member(&self, pname: &str, id: i64, words: &str) -> Result<Option<String>> {
        let Some(m) = self.member(id)? else { return Ok(None) };
        if m.status == "away" {
            return Ok(Some(format!("{} is away and can't hear {pname}.", m.name)));
        }
        const STAY: [&str; 6] = ["wait", "stay", "remain", "hold", "keep watch", "guard this"];
        const FOLLOW: [&str; 6] = ["follow", "come", "with me", "let's go", "lets go", "keep up"];
        // "Stay close to me" and "stay with me" ask them along, not to stay behind.
        const CLOSE: [&str; 16] = [
            "stay close", "stay with me", "stay with us", "stay near me", "stay beside me", "stay behind me", "stay by my side", "stay at my side", "stay by me", "stay together", "stick together", "stick close",
            "stick with me", "keep close", "hold my hand", "hold on to me",
        ];
        let mut said = words.split([',', '.', ';', '!', '?']).map(super::words::normalize).collect::<Vec<_>>().join(",");
        for c in CLOSE {
            said = said.replace(&format!(" {c} "), " follow ");
        }
        // Told not to do one is told to do the other, clause by clause: "don't wait, come on".
        let clauses: Vec<&str> = said.split(',').collect();
        let told = |cues: &[&str]| clauses.iter().any(|c| super::words::affirms(c, cues));
        let refused = |cues: &[&str]| clauses.iter().any(|c| super::words::any(c, cues) && !super::words::affirms(c, cues));
        let stay = told(&STAY) || (refused(&FOLLOW) && !told(&FOLLOW));
        let follow = told(&FOLLOW) || refused(&STAY);
        if stay {
            self.db.execute("UPDATE party SET status = 'waiting' WHERE entity_id = ?1", params![id]).map_err(err)?;
            return Ok(Some(format!("{} stays here, as {pname} asked.", m.name)));
        }
        if follow {
            self.db.execute("UPDATE party SET status = 'with' WHERE entity_id = ?1", params![id]).map_err(err)?;
            return Ok(Some(format!("{} comes along with {pname}.", m.name)));
        }
        Ok(None)
    }

    /// Members traveling with the player go where the player is. Call after anything that
    /// moves the player.
    pub fn bring_party(&self, pid: i64) -> Result<()> {
        let Some(here) = self.entity_location(pid)? else { return Ok(()) };
        for m in self.party_with()? {
            // Someone knocked senseless or dying doesn't walk anywhere.
            let health: i32 = self.db.query_row("SELECT health FROM entities WHERE id = ?1", params![m.id], |r| r.get(0)).map_err(err)?;
            if health > 5 {
                self.move_entity(m.id, here)?;
            }
        }
        Ok(())
    }

    /// Wages fall due and loyalty is tested. Lines for anything the player would notice.
    pub fn party_upkeep(&self, pid: i64, pname: &str) -> Result<Vec<String>> {
        let now = self.now()?;
        let mut lines = Vec::new();
        self.db.execute("DELETE FROM party WHERE entity_id IN (SELECT id FROM entities WHERE alive = 0)", []).map_err(err)?;
        let purse = self.purse(pid)?;
        for m in self.party()? {
            if m.role == "hireling" && m.wage > 0 && m.status != "away" {
                let mut paid: i64 = self.db.query_row("SELECT paid_until FROM party WHERE entity_id = ?1", params![m.id], |r| r.get(0)).map_err(err)?;
                let mut left = false;
                let mut days = 0;
                while paid <= now && days < 60 {
                    days += 1;
                    if self.balance(purse)? >= m.wage {
                        let till = self.purse(m.id)?;
                        self.transfer(purse, till, m.wage, "a day's wages")?;
                        paid += DAY;
                    } else {
                        left = true;
                        break;
                    }
                }
                if left {
                    self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![m.id]).map_err(err)?;
                    self.db.execute("UPDATE npc_minds SET activity = '', trust = MAX(-10, trust - 2) WHERE entity_id = ?1", params![m.id]).map_err(err)?;
                    lines.push(format!("{pname} can't pay {} what they're owed, and {} leaves {pname}'s service.", m.name, m.name));
                    continue;
                }
                self.db.execute("UPDATE party SET paid_until = ?2 WHERE entity_id = ?1", params![m.id, paid]).map_err(err)?;
                if days > 0 {
                    lines.push(format!("{pname} pays {} {} in wages.", m.name, self.money(m.wage * days)?));
                }
            }
            if let Some((t, a, f)) = self.feelings(m.id)? {
                let (limit_t, limit_a) = if m.role == "hireling" { (-6, -8) } else { (-4, -6) };
                if t <= limit_t || a <= limit_a || f >= 8 {
                    self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![m.id]).map_err(err)?;
                    self.db.execute("UPDATE npc_minds SET activity = '' WHERE entity_id = ?1", params![m.id]).map_err(err)?;
                    let why = if f >= 8 { "too afraid of them to stay" } else if t <= limit_t { "no longer trusting them" } else { "having had enough of them" };
                    lines.push(format!("{} leaves {pname}, {why}.", m.name));
                }
            }
        }
        Ok(lines)
    }

    /// When it comes to blows: every member here who can fight attacks a foe (the one the
    /// player went for, if they're still standing). Lines for the outcome.
    pub fn party_fights(&self, referee: &mut Referee, pid: i64, pname: &str, focus: Option<i64>, here: i64) -> Result<Vec<String>> {
        let mut lines = Vec::new();
        let present = self.others_here(here, pid)?;
        let others: Vec<i64> = present.iter().map(|b| b.id).collect();
        let foes: Vec<Body> = present.into_iter().filter(|b| b.hostile && b.aware).collect();
        if foes.is_empty() {
            return Ok(lines);
        }
        for m in self.party_with()? {
            let me = self.body(m.id)?;
            if me.health <= 5 || self.entity_location(m.id)? != Some(here) {
                continue;
            }
            let alive: Vec<Body> = foes.iter().filter_map(|f| self.body(f.id).ok()).filter(|f| f.health > 0 && f.hostile).collect();
            let Some(target) = focus.and_then(|t| alive.iter().find(|f| f.id == t)).or_else(|| alive.first()).cloned() else { break };
            let e = referee.exchange(&self.fighter(&me, 0)?, &self.fighter(&target, 0)?);
            self.exert(m.id, 6)?;
            let them = self.harm(&target, e.harm_to_defender, true)?;
            let us = self.harm(&me, e.harm_to_attacker, true)?;
            let mut line = format!("{} fights alongside {pname}, going for {}", m.name, target.name);
            line += match e.check.degree {
                Degree::CriticalSuccess | Degree::Success => ": a clean hit.",
                Degree::Partial => ": both land blows.",
                _ => ": the blow is turned aside.",
            };
            match them {
                Harm::Dead => line += &format!(" {} is dead.", target.name),
                Harm::Hurt => line += &format!(" {} is now {}.", target.name, after_hit(self.body(target.id)?.health)),
                _ => {}
            }
            match us {
                Harm::Dead => line += &format!(" {} is killed.", m.name),
                Harm::Hurt => line += &format!(" {} is hurt, now {}.", m.name, after_hit(self.body(m.id)?.health)),
                _ => {}
            }
            lines.push(line);
            if them == Harm::Dead {
                // The kill is on whoever made it, seen by everyone here.
                let place = self.place_name(Some(here))?;
                let started = !target.hostile;
                let f = super::knowledge::FactIn {
                    kind: if started { "killing".into() } else { "deed".into() },
                    summary: format!("{} killed {} at {place}, fighting beside {pname}.", m.name, target.name),
                    actor: Some(m.id),
                    victim: Some(target.id),
                    location: Some(here),
                    juice: 2,
                    crime: started,
                };
                self.witnessed(&f, &others)?;
            }
        }
        Ok(lines)
    }

    /// Who a foe swings at: the player, or one of the members fighting beside them. Kept per
    /// turn, so a reroll of the prose keeps it.
    pub fn foe_target(&self, referee: &mut Referee, foe: i64, pid: i64, here: i64) -> Result<i64> {
        let mut standing = Vec::new();
        for m in self.party_with()? {
            if self.entity_location(m.id)? == Some(here) && self.body(m.id)?.health > 5 {
                standing.push(m.id);
            }
        }
        if standing.is_empty() || self.happens_once(referee, &format!("foe:{foe}:player"), 1.0 / (standing.len() as f64 + 1.0))? {
            return Ok(pid);
        }
        Ok(standing[(foe.rem_euclid(standing.len() as i64)) as usize])
    }

    /// One line on someone's standing with the player, for the narrator and the Performer.
    pub fn standing_line(&self, id: i64, player: &str) -> Result<Option<String>> {
        if let Some(m) = self.member(id)? {
            let what = match (m.role.as_str(), m.status.as_str()) {
                ("hireling", _) if !m.task.is_empty() => format!("Works for {player} for pay, as {}", m.task),
                ("hireling", _) => format!("Works for {player} for pay"),
                _ => format!("Travels with {player} as a companion"),
            };
            let status = match m.status.as_str() {
                "waiting" => format!(", waiting where {player} left them"),
                "away" => match self.captor_of(id)? {
                    Some(by) => format!(", held captive by {}", self.body_name(by).unwrap_or_else(|_| "someone".into())),
                    None => ", away on an errand".to_string(),
                },
                _ => String::new(),
            };
            return Ok(Some(format!("{what}{status}.")));
        }
        if let Some(line) = self.staff_line(id, player)? {
            return Ok(Some(line));
        }
        self.errand_line(id, player)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::resolve::{Action, Intent};

    fn camp() -> (World, i64, i64, i64) {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.add_settlement(here, 2, 2).unwrap();
        let bram = w.add_entity("npc", "Bram", Some(here), 3).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![bram]).unwrap();
        w.seed_mind(bram, "Loyal and blunt.", &["Find work".into()], "friendly").unwrap();
        w.db.execute("UPDATE npc_minds SET trust = 6, affection = 5 WHERE entity_id = ?1", params![bram]).unwrap();
        w.learn("entity", bram, "known").unwrap();
        let purse = w.purse(p).unwrap();
        w.transfer(0, purse, 100_000, "test money").unwrap();
        w.set_turn("t0", "").unwrap();
        (w, p, here, bram)
    }

    #[test]
    fn the_cast_away_from_the_player_is_known_and_strangers_are_not() {
        let (w, _p, here, bram) = camp();
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Bram is here; Mira the world hasn't met.
        assert!(w.away_of(&names(&["Bram Holt", "Mira"])).unwrap().is_empty());
        let far = w.add_location(None, "town", "Millbrook", 1, "test").unwrap();
        w.move_entity(bram, far).unwrap();
        assert_eq!(w.away_of(&names(&["Bram Holt", "Mira"])).unwrap(), names(&["Bram Holt"]));
        // Another Bram here still answers to the name.
        w.add_entity("npc", "Bram", Some(here), 1).unwrap();
        assert!(w.away_of(&names(&["Bram"])).unwrap().is_empty());
        // Dead isn't answering.
        w.db.execute("UPDATE entities SET alive = 0 WHERE name = 'Bram'", []).unwrap();
        assert_eq!(w.away_of(&names(&["Bram"])).unwrap(), names(&["Bram"]));
        assert!(!same_person("Bra", "Bram") && same_person("bram", "BRAM") && same_person("Mira", "Mira Solis"));
    }

    #[test]
    fn only_people_who_matter_and_can_be_seen_are_here() {
        let (w, _p, here, bram) = camp();
        assert_eq!(w.people_here().unwrap(), vec!["Bram".to_string()], "Bram has a mind and is known");
        // A face in the crowd with no mind isn't one of them, nor one with a mind but no name.
        w.add_entity("npc", "Gull", Some(here), 1).unwrap();
        let hand = w.add_entity("npc", "Dockhand", Some(here), 1).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![hand]).unwrap();
        w.learn("entity", hand, "known").unwrap();
        // Nor is a crowd.
        let g = w.add_entity("group", "Fishermen", Some(here), 1).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![g]).unwrap();
        assert_eq!(w.people_here().unwrap(), vec!["Bram".to_string()]);
        // Nor a crowd filed as one person.
        let f = w.add_entity("npc", "Fishermen", Some(here), 1).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![f]).unwrap();
        w.learn("entity", f, "known").unwrap();
        assert_eq!(w.people_here().unwrap(), vec!["Bram".to_string()]);
        assert!(is_crowd("the dock guards") && is_crowd("Fishermen") && is_crowd("Dockworkers") && !is_crowd("Carmen") && !is_crowd("Salt-stained Captain"));
        // Gone elsewhere, he isn't here.
        let far = w.add_location(None, "town", "Millbrook", 1, "test").unwrap();
        w.move_entity(bram, far).unwrap();
        assert!(w.people_here().unwrap().is_empty());
    }

    fn act(w: &World, kind: &str, target: &str, how: &str) -> Vec<String> {
        let scene = w.scene().unwrap();
        let t = scene.things.iter().find(|t| t.name == target).map(|t| t.local);
        let intent = Intent { actions: vec![Action { kind: kind.into(), target: t, how: how.into(), ..Default::default() }], ..Default::default() };
        w.resolve_turn(&mut Referee::seeded(7), &scene, &intent).unwrap().lines
    }

    #[test]
    fn a_friend_joins_follows_and_can_be_told_to_wait() {
        let (w, p, here, bram) = camp();
        let lines = act(&w, "recruit", "Bram", "");
        assert!(lines[0].contains("agree"), "{lines:?}");
        assert!(w.member(bram).unwrap().is_some());
        let inn = w.add_location(Some(here), "building", "The Inn", 0, "authored").unwrap();
        w.add_route(here, inn, "door", 0.01, 0).unwrap();
        w.learn("location", inn, "known").unwrap();
        w.learn("route", 1, "known").unwrap();
        w.move_entity(p, inn).unwrap();
        w.bring_party(p).unwrap();
        assert_eq!(w.entity_location(bram).unwrap(), Some(inn));
        w.order_member("Wren", bram, "wait here").unwrap();
        w.move_entity(p, here).unwrap();
        w.bring_party(p).unwrap();
        assert_eq!(w.entity_location(bram).unwrap(), Some(inn), "waiting means staying");
        assert!(w.standing_line(bram, "Wren").unwrap().unwrap().contains("waiting"));
    }

    #[test]
    fn hirelings_cost_a_daily_wage_and_leave_when_it_stops() {
        let (w, p, _here, bram) = camp();
        let lines = act(&w, "hire", "Bram", "as a bodyguard");
        assert!(lines.iter().any(|l| l.contains("a day")), "{lines:?}");
        let m = w.member(bram).unwrap().unwrap();
        assert_eq!(m.role, "hireling");
        assert!(m.wage > 0);
        // Three days on: three more days' wages come out of the purse.
        let purse = w.purse(p).unwrap();
        let before = w.balance(purse).unwrap();
        w.advance(3 * DAY).unwrap();
        w.party_upkeep(p, "Wren").unwrap();
        assert!(w.balance(purse).unwrap() < before);
        // Broke: they leave.
        let all = w.balance(purse).unwrap();
        w.transfer(purse, 0, all, "spent").unwrap();
        w.advance(2 * DAY).unwrap();
        let lines = w.party_upkeep(p, "Wren").unwrap();
        assert!(lines.iter().any(|l| l.contains("leaves")), "{lines:?}");
        assert!(w.member(bram).unwrap().is_none());
    }

    #[test]
    fn companions_fight_beside_the_player_and_leave_when_trust_is_gone() {
        let (w, p, here, bram) = camp();
        w.join(bram, "companion", 0, "", "Wren").unwrap();
        let wolf = w.add_entity("creature", "Grey Wolf", Some(here), 1).unwrap();
        w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![wolf]).unwrap();
        w.learn("entity", wolf, "known").unwrap();
        let lines = act(&w, "attack", "Grey Wolf", "");
        assert!(lines.iter().any(|l| l.starts_with("Bram fights alongside Wren")), "{lines:?}");
        w.db.execute("UPDATE npc_minds SET trust = -5 WHERE entity_id = ?1", params![bram]).unwrap();
        let lines = w.party_upkeep(p, "Wren").unwrap();
        assert!(lines.iter().any(|l| l.contains("no longer trusting")), "{lines:?}");
    }

    #[test]
    fn staying_close_is_coming_along() {
        let (w, _, here, bram) = camp();
        w.db.execute("INSERT INTO party (entity_id, role, joined_at) VALUES (?1, 'friend', 0)", params![bram]).unwrap();
        for (words, waits) in [
            ("stay close to me", false),
            ("wait here", true),
            ("stay with me", false),
            ("stay here and keep watch", true),
            ("don't wait, come on", false),
            ("don't follow me", true),
            ("follow me", false),
        ] {
            w.order_member("Wren", bram, words).unwrap();
            assert_eq!(w.member(bram).unwrap().unwrap().status == "waiting", waits, "{words}");
        }
        assert_eq!(w.entity_location(bram).unwrap(), Some(here));
    }
}
