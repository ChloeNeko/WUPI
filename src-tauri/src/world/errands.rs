//! Errands: anyone can be sent or hired to do something somewhere else (a companion to scout
//! the old mill, a street kid to carry a letter, a spy to watch the harbormaster).
//!
//! - **When it's due** is Rust's: the road there and back at walking pace (the map's real
//!   routes), plus however long the task takes (a span the player gave, or the task's usual
//!   time), give or take a quarter.
//! - **How it went** is rolled when it comes due, never before: the one sent, by their strength,
//!   body and the skill the task needs (their trade counts), against how hard it is there (the
//!   place's danger, the sharpness of whoever they're spying on, an unknown destination).
//!   Hired hands who don't trust the player and aren't honest may just take the money and run.
//! - **What comes of it is real:** scouting reveals what's really at a place, spying reports
//!   what someone is really up to, a delivered item changes hands and a message becomes what
//!   the recipient was told, a theft moves the goods, a fight is fought blow by blow. A
//!   disaster can get them hurt, caught or killed, and a caught spy or thief can give away who
//!   sent them. Someone caught may be kept there, for the player to get out (captives.rs).
//! - **The report** reaches the player when the one sent is back in front of them (companions
//!   find the player wherever they are). Someone long overdue is noticed once.

use rusqlite::{params, OptionalExtension};

use super::clock::{self, DAY, HOUR};
use super::growth;
use super::knowledge::FactIn;
use super::referee::{Degree, Referee};
use super::resolve::{the, Harm};
use super::{err, Result, World};

/// Kinds of task, the words that ask for them, the skill each needs and its usual time.
/// Guarding comes before spying, so "watch over the gate" is guarding it. Theft and violence
/// need words that can't mean anything else ("lift the crate" or "deal with the merchant" is
/// no crime).
const TASKS: [(&str, &[&str], &str, i64); 9] = [
    ("guard", &["guard", "protect", "watch over", "stand watch", "keep watch", "defend"], "perception", 24 * HOUR),
    ("spy", &["spy", "watch", "shadow", "eavesdrop", "keep an eye", "follow", "find out what", "dig up"], "stealth", 24 * HOUR),
    ("scout", &["scout", "explore", "look around", "check out", "survey", "recon", "case the"], "perception", 3 * HOUR),
    ("deliver", &["deliver", "carry", "take this", "bring this", "message", "letter", "note to", "tell"], "survival", HOUR),
    ("fetch", &["fetch", "buy me", "get me", "bring me", "pick up", "purchase", "go buy", "collect"], "persuasion", 2 * HOUR),
    ("find", &["find", "search for", "track down", "locate", "look for", "hunt down"], "survival", 12 * HOUR),
    ("persuade", &["convince", "persuade", "negotiate", "talk to", "ask", "invite", "warn", "recruit"], "persuasion", 4 * HOUR),
    ("steal", &["steal", "rob", "swipe", "pickpocket", "burgle", "make off with"], "sleight of hand", 6 * HOUR),
    ("fight", &["kill", "attack", "raid", "clear out", "rough up", "beat up", "assassinate", "slay", "murder"], "melee", 2 * HOUR),
];

/// The kind of task some words describe, if they describe one.
pub fn errand_kind(words: &str) -> Option<&'static str> {
    TASKS.iter().find(|(_, keys, _, _)| super::words::any(words, keys)).map(|t| t.0)
}

fn task_info(kind: &str) -> (&'static str, i64) {
    TASKS.iter().find(|t| t.0 == kind).map(|t| (t.2, t.3)).unwrap_or(("perception", 6 * HOUR))
}

#[derive(Clone, Debug)]
struct Errand {
    agent: i64,
    kind: String,
    task: String,
    target_loc: Option<i64>,
    target_entity: Option<i64>,
    item: Option<i64>,
    return_to: Option<i64>,
    fee: i64,
}

impl World {
    /// A known place whose name the words mention, the longest name first.
    pub fn place_named_in(&self, words: &str) -> Result<Option<i64>> {
        let w = super::build::simplify(words);
        let mut stmt = self.db.prepare("SELECT l.id, l.name FROM locations l JOIN knowledge k ON k.subject = 'location' AND k.subject_id = l.id").map_err(err)?;
        let mut rows: Vec<(i64, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
        rows.sort_by_key(|(_, n)| std::cmp::Reverse(n.len()));
        Ok(rows.into_iter().find(|(_, n)| {
            let n = super::build::simplify(n);
            n.len() >= 4 && format!(" {w} ").contains(&format!(" {n} "))
        }).map(|(id, _)| id))
    }

    /// A known person whose name the words mention (minds::mentioned: never by a title or a
    /// small word; playtest 4 sent an errand after "Scavenger and former monk" for its "and").
    pub fn person_named_in(&self, words: &str, except: &[i64]) -> Result<Option<i64>> {
        let mut stmt = self
            .db
            .prepare("SELECT e.id, e.name FROM entities e JOIN knowledge k ON k.subject = 'entity' AND k.subject_id = e.id WHERE e.kind IN ('npc', 'group') AND e.alive = 1")
            .map_err(err)?;
        let rows: Vec<(i64, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
        Ok(rows
            .into_iter()
            .filter(|(id, _)| !except.contains(id))
            .find(|(_, n)| super::minds::mentioned(words, n))
            .map(|(id, _)| id))
    }

    /// Hours on foot from one place to another by known roads, if there's a way.
    fn walk_hours(&self, from: i64, to: i64) -> Result<Option<f64>> {
        let (a, b) = (self.area_of(from)?, self.area_of(to)?);
        if a == b {
            return Ok(Some(0.5));
        }
        Ok(self.plan_travel(a, b, super::map::Method::Walk)?.map(|p| p.hours))
    }

    /// What it costs to have someone do a task: their wage for the days it takes, more for risk,
    /// plus the price of anything they're to buy.
    pub fn errand_fee(&self, here: i64, agent: i64, kind: &str, minutes: i64, danger: i32, words: &str) -> Result<i64> {
        let (skill, _) = task_info(kind);
        let days = ((minutes as f64) / DAY as f64).ceil().max(1.0);
        let wage = self.wage_of(here, agent, skill, kind == "fight" || kind == "guard")? as f64;
        let risk = 1.0 + danger.max(0) as f64 / 5.0 + if matches!(kind, "fight" | "steal" | "spy") { 0.5 } else { 0.0 };
        let goods = if kind == "fetch" {
            let cat = super::build::guess_category(words).unwrap_or("other");
            self.fair_price(here, cat, super::build::base_value(cat, "ordinary"), 50)? as f64
        } else {
            0.0
        };
        Ok((wage * days * risk + goods).round().max(1.0) as i64)
    }

    /// Sends someone off. `fee` is what they were paid for it (0 for a favor or a companion).
    pub fn send_errand(&self, referee: &mut Referee, agent: i64, kind: &str, words: &str, here: i64, target_loc: Option<i64>, target_entity: Option<i64>, item: Option<i64>, fee: i64) -> Result<String> {
        let now = self.now()?;
        let (_, usual) = task_info(kind);
        let task_minutes = super::work::span_minutes(words, now).unwrap_or(usual).clamp(HOUR / 2, 60 * DAY);
        let place = target_loc.or(match target_entity {
            Some(e) => self.entity_location(e)?,
            None => None,
        });
        let travel = match place {
            Some(p) => self.walk_hours(here, p)?.map(|h| (h * 60.0) as i64),
            None => None,
        };
        // Somewhere they have to find first takes longer.
        let road = travel.unwrap_or(if place.is_some() || target_entity.is_some() { 12 * HOUR } else { 0 });
        let there_and_back = if kind == "guard" { road } else { road * 2 };
        let minutes = ((there_and_back + task_minutes) as f64 * (0.85 + 0.3 * referee.unit())).round() as i64;
        let due = now + minutes.max(30);
        if let Some(i) = item {
            self.db.execute("UPDATE items SET owner_id = ?2, equipped = 0, location_id = NULL, dropped_at = NULL WHERE id = ?1", params![i, agent]).map_err(err)?;
        }
        self.db
            .execute(
                "INSERT INTO errands (agent_id, kind, task, target_loc, target_entity, item_id, return_to, sent_at, due_at, fee) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![agent, kind, words.trim(), place, target_entity, item, here, now, due, fee],
            )
            .map_err(err)?;
        self.db.execute("UPDATE party SET status = 'away' WHERE entity_id = ?1", params![agent]).map_err(err)?;
        // Out of the scene while they're gone: where they went, or nowhere anyone can see.
        self.db.execute("UPDATE entities SET location_id = ?2 WHERE id = ?1", params![agent, place]).map_err(err)?;
        let name = self.body_name(agent)?;
        self.db.execute("UPDATE npc_minds SET activity = ?2 WHERE entity_id = ?1", params![agent, format!("away: {}", words.trim())]).map_err(err)?;
        Ok(format!("{name} sets off ({}), expected back around {}.", words.trim(), clock::describe(due)))
    }

    fn errand(&self, id: i64) -> Result<Errand> {
        self.db
            .query_row(
                "SELECT agent_id, kind, task, target_loc, target_entity, item_id, return_to, fee FROM errands WHERE id = ?1",
                params![id],
                |r| {
                    Ok(Errand {
                        agent: r.get(0)?,
                        kind: r.get(1)?,
                        task: r.get(2)?,
                        target_loc: r.get(3)?,
                        target_entity: r.get(4)?,
                        item: r.get(5)?,
                        return_to: r.get(6)?,
                        fee: r.get(7)?,
                    })
                },
            )
            .map_err(err)
    }

    /// Rolls every errand that has come due. Call with the turn set.
    pub fn resolve_errands(&self, referee: &mut Referee) -> Result<()> {
        let now = self.now()?;
        let due: Vec<i64> = {
            let mut stmt = self.db.prepare("SELECT id FROM errands WHERE status = 'out' AND due_at <= ?1 ORDER BY due_at").map_err(err)?;
            let rows = stmt.query_map(params![now], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for id in due {
            self.resolve_errand(referee, id)?;
        }
        self.captivity_goes_on(referee)
    }

    fn resolve_errand(&self, referee: &mut Referee, id: i64) -> Result<()> {
        let e = self.errand(id)?;
        let pid = self.player()?.unwrap_or(0);
        let pname = self.body_name(pid).unwrap_or_default();
        let agent = self.body(e.agent)?;
        if agent.health <= 0 {
            // Died out there: lost, and out of the party like anyone killed on the job below.
            self.db.execute("UPDATE errands SET status = 'lost', report = 'never came back' WHERE id = ?1", params![id]).map_err(err)?;
            self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![e.agent]).map_err(err)?;
            return Ok(());
        }
        let (skill, _) = task_info(&e.kind);
        let key = format!("errand:{id}");
        // Paid strangers who don't trust the player and aren't honest may just run.
        let member = self.member(e.agent)?.is_some();
        let (honesty, trust): (i64, i64) = self
            .db
            .query_row("SELECT honesty, trust FROM npc_minds WHERE entity_id = ?1", params![e.agent], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(err)?
            .unwrap_or((50, 0));
        if !member && e.fee > 0 && trust < 3 && honesty < 40 && self.happens_once(referee, &format!("{key}:run"), (40 - honesty) as f64 / 80.0)? {
            self.db.execute("UPDATE errands SET status = 'absconded', degree = 'critical_failure' WHERE id = ?1", params![id]).map_err(err)?;
            return Ok(());
        }
        let place = e.target_loc;
        let danger = match place {
            Some(p) => self.danger_of(p)?,
            None => 2,
        };
        let target = match e.target_entity {
            Some(t) => self.body(t).ok().filter(|b| b.health > 0),
            None => None,
        };
        let ability = (agent.tier * 3) as f64 - ((100 - agent.health.clamp(0, 100)) / 25) as f64 + growth::rank_bonus(self.effective_rank(e.agent, skill)?) - super::body::fatigue_penalty(agent.stamina);
        let mut difficulty = 5.0 + 0.7 * danger as f64 + if place.is_none() && e.target_entity.is_none() && matches!(e.kind.as_str(), "find" | "scout") { 2.0 } else { 0.0 };
        if let Some(t) = &target {
            difficulty += match e.kind.as_str() {
                "spy" | "steal" => t.sharp() - 4.0,
                "persuade" => t.shrewd() - 4.0,
                _ => 0.0,
            };
        }
        let mut report;
        let mut held = false;
        let mut degree = Degree::Success;
        if e.kind == "fight" {
            // A fight is fought, blow by blow.
            match &target {
                None => report = "found nobody to fight".into(),
                Some(t) => {
                    let mut won = false;
                    for _ in 0..8 {
                        let a = self.body(e.agent)?;
                        let b = self.body(t.id)?;
                        if a.health <= 5 || b.health <= 0 {
                            break;
                        }
                        let x = referee.exchange(&self.fighter(&a, 0)?, &self.fighter(&b, 0)?);
                        let them = self.harm(&b, x.harm_to_defender, true)?;
                        let us = self.harm(&a, x.harm_to_attacker, true)?;
                        if them == Harm::Dead {
                            won = true;
                            break;
                        }
                        if us == Harm::Dead {
                            break;
                        }
                    }
                    let a = self.body(e.agent)?;
                    degree = if won && a.health >= 60 { Degree::Success } else if won { Degree::Partial } else if a.health > 0 { Degree::Failure } else { Degree::CriticalFailure };
                    report = match degree {
                        Degree::Success => format!("dealt with {}: they're dead", t.name),
                        Degree::Partial => format!("killed {}, but came out of it badly hurt", t.name),
                        Degree::Failure => format!("went after {} and was beaten off", t.name),
                        _ => format!("went after {} and was killed", t.name),
                    };
                    if won {
                        let f = FactIn {
                            kind: "killing".into(),
                            summary: format!("{} killed {}.", agent.name, t.name),
                            actor: Some(e.agent),
                            victim: Some(t.id),
                            location: t_location(self, t.id),
                            juice: 4,
                            crime: true,
                        };
                        self.witnessed(&f, &[])?;
                    }
                }
            }
        } else {
            degree = self.check_once(referee, &key, ability, difficulty)?.degree;
            let ok = degree.succeeded();
            let crit = degree == Degree::CriticalSuccess;
            report = match e.kind.as_str() {
                "scout" => match place {
                    Some(p) if ok => {
                        let reach = if crit { 8 } else if degree == Degree::Partial { 2 } else { 5 };
                        let found = self.scout_place(p, reach)?;
                        let pn = self.location_name(p)?;
                        if found.is_empty() { format!("scouted {pn} and saw nothing worth telling") } else { format!("scouted {pn}: {}", found.join(", ")) }
                    }
                    Some(p) => format!("couldn't get a proper look at {}", self.location_name(p)?),
                    None => "never found the place".into(),
                },
                "spy" => match &target {
                    Some(t) if ok => {
                        let (activity, intent, goals): (String, String, String) = self
                            .db
                            .query_row("SELECT doing, intent, goals FROM current_minds WHERE entity_id = ?1", params![t.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                            .optional()
                            .map_err(err)?
                            .unwrap_or_default();
                        let mut said = vec![format!("watched {}", t.name)];
                        if !activity.is_empty() {
                            said.push(format!("they've been {activity}"));
                        }
                        if degree != Degree::Partial && !intent.is_empty() {
                            said.push(format!("they mean to {}", intent.trim_end_matches('.').trim_start_matches("to ")));
                        }
                        if crit {
                            let goals: Vec<String> = serde_json::from_str::<Vec<serde_json::Value>>(&goals).unwrap_or_default().iter().filter_map(|g| g["text"].as_str().or(g.as_str()).map(String::from)).collect();
                            if !goals.is_empty() {
                                said.push(format!("what they're after: {}", goals.join("; ")));
                            }
                        }
                        if let Some(l) = self.entity_location(t.id)? {
                            self.learn("location", l, "known")?;
                            said.push(format!("they're at {}", self.location_name(l)?));
                        }
                        said.join("; ")
                    }
                    Some(t) => format!("couldn't get close enough to {} to learn anything", t.name),
                    None => "never found who they were meant to watch".into(),
                },
                "deliver" => match (&target, ok) {
                    (Some(t), true) => {
                        if let Some(i) = e.item {
                            self.db.execute("UPDATE items SET owner_id = ?2 WHERE id = ?1 AND owner_id = ?3", params![i, t.id, e.agent]).map_err(err)?;
                        }
                        let message = e.task.trim().to_string();
                        self.learn_claim(t.id, &format!("{pname} sent word by {}: {message}", agent.name), 90, Some(pid), false, 1)?;
                        format!("delivered it to {}", t.name)
                    }
                    (Some(t), false) => format!("couldn't get it to {}", t.name),
                    (None, _) => "found nobody to deliver it to".into(),
                },
                "fetch" if ok => {
                    let cat = super::build::guess_category(&e.task).unwrap_or("other");
                    let name = fetched_thing(&e.task);
                    self.db
                        .execute(
                            "INSERT INTO items (name, owner_id, category, value, quality) VALUES (?1, ?2, ?3, ?4, ?5)",
                            params![name, e.agent, cat, super::build::base_value(cat, "ordinary"), if crit { 75 } else { 50 }],
                        )
                        .map_err(err)?;
                    self.db.execute("UPDATE errands SET item_id = ?2 WHERE id = ?1", params![id, self.db.last_insert_rowid()]).map_err(err)?;
                    format!("got what was wanted ({name})")
                }
                "fetch" => "came back empty handed".into(),
                "find" => match (&target, place) {
                    (Some(t), _) if ok => match self.entity_location(t.id)? {
                        Some(l) => {
                            self.learn("location", l, "known")?;
                            self.learn("entity", t.id, "known")?;
                            format!("found {}: they're at {}", t.name, self.location_name(l)?)
                        }
                        None => format!("learned {} is somewhere out of reach", t.name),
                    },
                    (None, Some(p)) if ok => {
                        self.learn("location", p, "known")?;
                        format!("found the way to {}", self.location_name(p)?)
                    }
                    (Some(t), _) => format!("couldn't find {}", t.name),
                    _ => "couldn't find it".into(),
                },
                "persuade" => match &target {
                    Some(t) if ok => {
                        self.db.execute("UPDATE npc_minds SET trust = MIN(10, trust + 1) WHERE entity_id = ?1", params![t.id]).map_err(err)?;
                        self.learn_claim(t.id, &format!("{} came on {pname}'s behalf: {}", agent.name, e.task.trim()), 80, Some(pid), false, 1)?;
                        format!("talked with {}, who {}", t.name, if crit { "was won over" } else { "heard them out and seemed open to it" })
                    }
                    Some(t) => format!("talked with {}, who wasn't having it", t.name),
                    None => "never found who they were meant to talk to".into(),
                },
                "steal" => match (&target, ok) {
                    (Some(t), true) => {
                        let item: Option<(i64, String)> = self
                            .db
                            .query_row("SELECT id, name FROM items WHERE owner_id = ?1 ORDER BY value DESC LIMIT 1", params![t.id], |r| Ok((r.get(0)?, r.get(1)?)))
                            .optional()
                            .map_err(err)?;
                        match item {
                            Some((i, n)) => {
                                self.db.execute("UPDATE items SET owner_id = ?2, for_sale = 0, equipped = 0 WHERE id = ?1", params![i, e.agent]).map_err(err)?;
                                self.db.execute("UPDATE errands SET item_id = ?2 WHERE id = ?1", params![id, i]).map_err(err)?;
                                format!("lifted {} from {}", the(&n), t.name)
                            }
                            None => format!("got to {}, but there was nothing worth taking", t.name),
                        }
                    }
                    (Some(t), false) => {
                        let f = FactIn {
                            kind: "theft".into(),
                            summary: format!("{} was caught trying to rob {}.", agent.name, t.name),
                            actor: Some(e.agent),
                            victim: Some(t.id),
                            location: t_location(self, t.id),
                            juice: 2,
                            crime: true,
                        };
                        self.witnessed(&f, &[t.id])?;
                        format!("was caught trying to rob {}", t.name)
                    }
                    (None, _) => "never found who to rob".into(),
                },
                "guard" => if ok { "kept watch the whole time; nothing got past".into() } else { "kept watch, but can't swear nothing got past".into() },
                _ => if ok { format!("did it ({})", e.task.trim()) } else { format!("didn't manage it ({})", e.task.trim()) },
            };
            let caught = degree == Degree::CriticalFailure;
            if caught {
                // A disaster: hurt or worse, and a caught spy or thief can name who sent them.
                let a = self.body(e.agent)?;
                let lethal = danger >= 5 || matches!(e.kind.as_str(), "spy" | "steal");
                let hurt = self.harm(&a, if lethal { 70 } else { 40 }, true)?;
                if matches!(e.kind.as_str(), "spy" | "steal") && let Some(t) = &target {
                    self.learn_claim(t.id, &format!("{} was caught {} them, sent by {pname}.", agent.name, if e.kind == "spy" { "spying on" } else { "robbing" }), 80, Some(pid), true, 3)?;
                    self.db.execute("UPDATE npc_minds SET trust = MAX(-10, trust - 3) WHERE entity_id = ?1", params![t.id]).map_err(err)?;
                }
                report += &match hurt {
                    Harm::Dead => ", and it got them killed".to_string(),
                    _ => ", and they got badly hurt".to_string(),
                };
                // Whoever caught them may not let them go.
                let sent_after = target.as_ref().filter(|_| matches!(e.kind.as_str(), "spy" | "steal")).map(|t| t.id);
                if hurt != Harm::Dead
                    && let Some(by) = place.map(|p| self.captor_for(e.agent, p, sent_after)).transpose()?.flatten()
                    && self.happens_once(referee, &format!("{key}:held"), 0.6)?
                {
                    report = format!("was caught, and is held captive by {}", self.hold_captive(e.agent, by)?);
                    held = true;
                }
            }
        }
        if e.kind != "fight" && degree == Degree::Partial {
            report += ", though it took more out of them than expected";
            self.exert(e.agent, 30)?;
        }
        let status = if self.body(e.agent)?.health <= 0 { "lost" } else if held { "held" } else { "back" };
        self.db.execute("UPDATE errands SET status = ?2, degree = ?3, report = ?4 WHERE id = ?1", params![id, status, degree.as_str(), report]).map_err(err)?;
        if status == "back" {
            // Back where they set out from; companions come to find the player.
            let home = if self.member(e.agent)?.is_some() { self.entity_location(pid)? } else { e.return_to };
            if let Some(h) = home {
                self.move_entity(e.agent, h)?;
            }
            self.db.execute("UPDATE party SET status = 'with' WHERE entity_id = ?1", params![e.agent]).map_err(err)?;
            self.db.execute("UPDATE npc_minds SET activity = 'back from an errand' WHERE entity_id = ?1", params![e.agent]).map_err(err)?;
        } else if status == "lost" {
            self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![e.agent]).map_err(err)?;
        }
        Ok(())
    }

    /// What someone sent to look at a place would really see there.
    fn scout_place(&self, loc: i64, reach: i32) -> Result<Vec<String>> {
        let mut found = Vec::new();
        self.learn("location", loc, "known")?;
        let ents: Vec<(i64, String, i32, i32, bool)> = {
            let mut stmt = self.db.prepare("SELECT id, name, stealth, count, hostile FROM entities WHERE location_id = ?1 AND alive = 1 AND kind <> 'player'").map_err(err)?;
            let rows = stmt.query_map(params![loc], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (id, name, stealth, count, hostile) in ents {
            if stealth <= reach {
                self.learn("entity", id, "noticed")?;
                let n = if count > 1 { format!("{name} ({count} of them)") } else { name };
                found.push(if hostile { format!("{n}, hostile") } else { n });
            }
        }
        let feats: Vec<(i64, String, i32)> = {
            let mut stmt = self.db.prepare("SELECT id, name, concealment FROM features WHERE location_id = ?1 AND active = 1").map_err(err)?;
            let rows = stmt.query_map(params![loc], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (id, name, c) in feats {
            if c <= reach {
                self.learn("feature", id, "noticed")?;
                found.push(name);
            }
        }
        Ok(found)
    }

    /// Reports from people back in front of the player, and anyone long overdue. Marks them
    /// told. Call with the turn set.
    pub fn errand_reports(&self, pid: i64, pname: &str) -> Result<Vec<String>> {
        let now = self.now()?;
        let here = self.entity_location(pid)?;
        let mut lines = match here {
            Some(h) => self.free_unguarded(h, pname)?,
            None => Vec::new(),
        };
        let back: Vec<(i64, i64, String, String, String)> = {
            let mut stmt = self.db.prepare("SELECT r.id, r.agent_id, e.name, r.task, r.report FROM errands r JOIN entities e ON e.id = r.agent_id WHERE r.status = 'back' AND r.told = 0").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (id, agent, name, task, report) in back {
            if self.entity_location(agent)? != here {
                continue;
            }
            self.db.execute("UPDATE errands SET told = 1 WHERE id = ?1", params![id]).map_err(err)?;
            // Whatever they brought back is handed over.
            self.db.execute("UPDATE items SET owner_id = ?2 WHERE owner_id = ?1 AND id = (SELECT item_id FROM errands WHERE id = ?3)", params![agent, pid, id]).map_err(err)?;
            self.learn("entity", agent, "known")?;
            lines.push(format!("{name} is back from the errand ({task}) and tells {pname} how it went: {report}."));
        }
        // Gone well past when they were due: noticed once.
        let late: Vec<(i64, String, String)> = {
            let mut stmt = self
                .db
                .prepare("SELECT r.id, e.name, r.task FROM errands r JOIN entities e ON e.id = r.agent_id WHERE r.status IN ('out', 'lost', 'absconded') AND r.overdue_told = 0 AND r.due_at + ?1 <= ?2")
                .map_err(err)?;
            let rows = stmt.query_map(params![DAY, now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (id, name, task) in late {
            self.db.execute("UPDATE errands SET overdue_told = 1 WHERE id = ?1", params![id]).map_err(err)?;
            lines.push(format!("{name} should have been back from the errand ({task}) by now, and there's been no word."));
        }
        lines.extend(self.captive_news(pname)?);
        Ok(lines)
    }

    /// When someone sent off was expected back, whatever has become of them since.
    pub(super) fn errand_due(&self, id: i64) -> Result<Option<i64>> {
        self.db.query_row("SELECT due_at FROM errands WHERE agent_id = ?1 AND status <> 'back' ORDER BY id DESC LIMIT 1", params![id], |r| r.get(0)).optional().map_err(err)
    }

    /// One line for someone out on an errand for the player.
    pub fn errand_line(&self, id: i64, player: &str) -> Result<Option<String>> {
        if let Some(by) = self.captor_of(id)? {
            return Ok(Some(format!("Caught on an errand for {player}, and held captive by {}.", self.body_name(by).unwrap_or_else(|_| "someone".into()))));
        }
        let row: Option<(String, i64)> = self
            .db
            .query_row("SELECT task, due_at FROM errands WHERE agent_id = ?1 AND status = 'out' ORDER BY id DESC LIMIT 1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(err)?;
        Ok(row.map(|(task, due)| format!("Away on an errand for {player} ({task}), due back around {}.", clock::describe(due))))
    }

    /// "hire" and "send": staff for the player's business here, a hireling to travel with, or
    /// someone off on a task, paid by the job, done as a favor, or on the player's say so.
    pub fn hire_or_send(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, b: &super::resolve::Body, here: i64, kind: &str, words: &str, item: Option<i64>, ability: f64) -> Result<Vec<String>> {
        // "Run an errand" names no kind of task, but it is one.
        let task = errand_kind(words).or_else(|| super::words::any(words, &["errand", "errands"]).then_some("other"));
        // Hired where the player owns or rents something: staff for it, unless the words name an
        // errand ("hire Pell to deliver my letter" is a delivery, even standing in their own
        // stall). An errand is still staffing when the words plainly take them on at the place,
        // or set them to guard it by name or kind ("guard my stall").
        let holding = if kind == "hire" { self.holding_here(here, pid)? } else { None };
        // Hired to come along (a bodyguard, a guide) is joining, not an errand or a post.
        let joining = super::words::any(words, &["bodyguard", "come with", "come along", "travel with", "join", "escort me", "guide", "porter", "sellsword", "mercenary", "protect me", "guard me", "with me"]);
        let staffing = match (holding, task) {
            (None, _) => false,
            (Some(_), None) => !joining,
            (Some(h), Some(task)) => {
                let named = {
                    let (business, _) = self.business_kind_of(h)?;
                    let name = super::build::simplify(&self.holding_name(h)?);
                    super::words::any(words, &[business]) || (!name.is_empty() && super::build::simplify(words).contains(&name))
                };
                super::words::any(words, &["work at", "work in", "work for my", "staff", "manage", "behind the bar", "behind the counter", "tend bar", "tend the bar", "serve customers", "wait tables"])
                    || (task == "guard" && named)
            }
        };
        if let (true, Some(h)) = (staffing, holding) {
            return Ok(vec![self.hire_staff(referee, key, pid, pname, b, h, words)?]);
        }
        let task = if kind == "hire" && joining { None } else { task };
        let Some(task) = task.or(if kind == "send" { Some("other") } else { None }) else {
            return Ok(vec![self.hire_member(referee, key, pid, pname, b, here, words)?]);
        };
        if self.captor_of(b.id)?.is_some() {
            return Ok(vec![format!("{} is held captive and can't go anywhere.", b.name)]);
        }
        if b.hostile || b.kind == "creature" {
            return Ok(vec![format!("{pname} tries to send {} on an errand; that's not going to happen.", b.name)]);
        }
        let target_loc = self.place_named_in(words)?;
        let target_entity = self.person_named_in(words, &[b.id, pid])?;
        let member = self.member(b.id)?;
        if member.as_ref().is_some_and(|m| m.status == "away") {
            return Ok(vec![format!("{} is away and can't be sent anywhere.", b.name)]);
        }
        let staff = self.staff_line(b.id, pname)?.is_some();
        let (trust, affection): (i32, i32) = self
            .db
            .query_row("SELECT trust, affection FROM npc_minds WHERE entity_id = ?1", params![b.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(err)?
            .unwrap_or((0, 0));
        let mut fee = 0;
        if kind == "hire" && member.as_ref().is_none_or(|m| m.role != "hireling") {
            // Paid by the job: their days, the risk, and anything to buy.
            let danger = target_loc.map(|t| self.danger_of(t)).transpose()?.unwrap_or(2);
            let (_, usual) = task_info(task);
            let est = super::work::span_minutes(words, self.now()?).unwrap_or(usual) + 12 * HOUR;
            fee = self.haggled(b.id, self.errand_fee(here, b.id, task, est, danger, words)?, true)?;
            let purse = self.purse(pid)?;
            let have = self.balance(purse)?;
            if have < fee {
                return Ok(vec![format!("{} would want {} for that, and {pname} only has {}.", b.name, self.money(fee)?, self.money(have)?)]);
            }
            let difficulty = b.shrewd() - 3.0 - (self.greed(b.id)? - 50.0) / 25.0 - 0.3 * trust as f64 + if task == "fight" { 3.0 } else { 0.0 };
            if trust <= -4 || !self.check_once(referee, key, 6.0, difficulty)?.degree.succeeded() {
                return Ok(vec![format!("{pname} offers {} {} to {words}; they turn it down.", b.name, self.money(fee)?)]);
            }
            self.transfer(purse, self.purse(b.id)?, fee, "paid for an errand")?;
        } else if member.is_none() && !staff {
            // A favor: only for someone who cares enough, or is talked into it.
            let difficulty = b.shrewd() + 2.0 - 0.4 * (trust + affection) as f64 + if task == "fight" { 4.0 } else { 0.0 };
            if !self.check_once(referee, key, ability, difficulty)?.degree.succeeded() {
                return Ok(vec![format!("{pname} asks {} to {words}; they won't do it for nothing.", b.name)]);
            }
        } else if trust <= -3 {
            return Ok(vec![format!("{pname} tells {} to {words}; they refuse.", b.name)]);
        }
        let paid = if fee > 0 { format!(" {pname} pays {} for it.", self.money(fee)?) } else { String::new() };
        Ok(vec![format!("{}{paid}", self.send_errand(referee, b.id, task, words, here, target_loc, target_entity, item, fee)?)])
    }
}

/// What an errand was sent to fetch, from its words: "fetch my oilskins from the loft and bring
/// them back" is "oilskins". Playtest 4's companion came back with an item named after the
/// whole sentence.
pub fn fetched_thing(task: &str) -> String {
    const LEAD: [&str; 26] = [
        "go", "and", "fetch", "get", "bring", "buy", "pick", "up", "grab", "collect", "retrieve", "find", "me", "us", "back", "some", "a", "an", "the", "my", "our",
        "his", "her", "their", "fresh", "new",
    ];
    const STOP: [&str; 16] = ["from", "at", "and", "for", "to", "in", "on", "off", "by", "with", "before", "after", "then", "out", "back", "that"];
    let lead = |w: &&str| LEAD.contains(&w.to_lowercase().as_str());
    // The first clause that names something ("go buy me some rope, fifty feet": the rope).
    let clause = task.split([',', '.', ';']).find(|c| c.split_whitespace().any(|w| !lead(&w))).unwrap_or("");
    let words: Vec<&str> = clause.split_whitespace().collect();
    let start = words.iter().position(|w| !lead(w)).unwrap_or(words.len());
    let thing: Vec<&str> = words[start..].iter().take_while(|w| !STOP.contains(&w.to_lowercase().as_str())).take(5).copied().collect();
    if thing.is_empty() { "what they were sent for".into() } else { thing.join(" ") }
}

fn t_location(w: &World, id: i64) -> Option<i64> {
    w.entity_location(id).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::resolve::{Action, Intent};

    fn setup() -> (World, i64, i64, i64, i64) {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.add_settlement(here, 2, 2).unwrap();
        let mill = w.add_location(None, "wilds", "Old Mill", 3, "authored").unwrap();
        w.add_route(here, mill, "road", 8.0, 2).unwrap();
        w.learn("location", mill, "known").unwrap();
        w.learn("route", 1, "known").unwrap();
        let bandits = w.add_entity("group", "Mill Bandits", Some(mill), 3).unwrap();
        w.db.execute("UPDATE entities SET hostile = 1, count = 4, stealth = 3 WHERE id = ?1", params![bandits]).unwrap();
        let bram = w.add_entity("npc", "Bram", Some(here), 4).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![bram]).unwrap();
        w.seed_mind(bram, "Steady.", &[], "friendly").unwrap();
        w.db.execute("UPDATE npc_minds SET trust = 6, affection = 4 WHERE entity_id = ?1", params![bram]).unwrap();
        w.db.execute("UPDATE entities SET detail = 'A former army scout.' WHERE id = ?1", params![bram]).unwrap();
        w.learn("entity", bram, "known").unwrap();
        w.db.execute("INSERT INTO party (entity_id, role, status, joined_at) VALUES (?1, 'companion', 'with', 0)", params![bram]).unwrap();
        w.set_turn("t0", "").unwrap();
        (w, p, here, mill, bram)
    }

    #[test]
    fn an_errand_fetches_a_thing_and_finds_people_by_name() {
        assert_eq!(fetched_thing("fetch my oilskins from the loft and bring them back to the strand"), "oilskins");
        assert_eq!(fetched_thing("go buy me some rope, fifty feet"), "rope");
        assert_eq!(fetched_thing("bring back a jar of good lamp oil"), "jar of good lamp oil");
        let (w, ..) = setup();
        let monk = w.add_entity("npc", "Scavenger and former monk", None, 2).unwrap();
        w.learn("entity", monk, "known").unwrap();
        assert_eq!(w.person_named_in("fetch my oilskins from the loft and bring them back", &[]).unwrap(), None);
    }

    #[test]
    fn hiring_someone_to_deliver_my_letter_is_an_errand_even_when_i_own_a_stall() {
        let (w, p, here, ..) = setup();
        w.add_holding("stall", "Wren's Fish Stall", Some(here), Some(p), 4_000, 0, 0).unwrap();
        w.transfer(crate::world::economy::WORLD_ACCOUNT, w.purse(p).unwrap(), 100_000, "savings").unwrap();
        let jobs = |w: &World| -> i64 { w.db.query_row("SELECT COUNT(*) FROM jobs", [], |r| r.get(0)).unwrap() };
        let errands = |w: &World| -> i64 { w.db.query_row("SELECT COUNT(*) FROM errands", [], |r| r.get(0)).unwrap() };
        for (i, words) in ["deliver my letter to the Old Mill", "fetch my oilskins from the loft", "run an errand to the Old Mill"].into_iter().enumerate() {
            let lad = w.add_entity("npc", &format!("Lad {i}"), Some(here), 2).unwrap();
            w.db.execute("INSERT INTO npc_minds (entity_id, trust) VALUES (?1, 5)", params![lad]).unwrap();
            let b = w.body(lad).unwrap();
            let lines = w.hire_or_send(&mut Referee::seeded(1), &format!("a{i}"), p, "Wren", &b, here, "hire", words, None, 6.0).unwrap();
            assert_eq!(jobs(&w), 0, "{words}: {lines:?}");
            assert!(!lines.iter().any(|l| l.contains("Fish Stall")), "{words}: {lines:?}");
        }
        assert!(errands(&w) >= 1, "sent on their errands");
        // Guarding the stall itself, or working at it, is a post there.
        for (i, words) in ["guard my stall overnight", "work at the stall and deliver the fish to buyers"].into_iter().enumerate() {
            let hand = w.add_entity("npc", &format!("Hand {i}"), Some(here), 2).unwrap();
            w.db.execute("INSERT INTO npc_minds (entity_id, trust) VALUES (?1, 5)", params![hand]).unwrap();
            let b = w.body(hand).unwrap();
            let before = errands(&w);
            let lines = w.hire_or_send(&mut Referee::seeded(1), &format!("s{i}"), p, "Wren", &b, here, "hire", words, None, 6.0).unwrap();
            assert!(lines[0].contains("Wren's Fish Stall"), "{words}: {lines:?}");
            assert_eq!(errands(&w), before, "{words}");
        }
        // Someone hired to come along isn't put to work at the stall.
        let guide = w.add_entity("npc", "Guide", Some(here), 2).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id, trust) VALUES (?1, 5)", params![guide]).unwrap();
        let b = w.body(guide).unwrap();
        let lines = w.hire_or_send(&mut Referee::seeded(1), "g", p, "Wren", &b, here, "hire", "come with me as my guide", None, 6.0).unwrap();
        assert!(!lines.iter().any(|l| l.contains("Fish Stall")), "{lines:?}");
    }

    #[test]
    fn tasks_are_read_from_words() {
        assert_eq!(errand_kind("scout the old mill"), Some("scout"));
        assert_eq!(errand_kind("keep an eye on the harbormaster"), Some("spy"));
        assert_eq!(errand_kind("take this letter to Oda"), Some("deliver"));
        assert_eq!(errand_kind("go buy me some rope"), Some("fetch"));
        assert_eq!(errand_kind("stand around"), None);
    }

    #[test]
    fn a_companion_scouts_a_real_place_and_reports_what_is_really_there() {
        let (mut w, p, here, mill, bram) = setup();
        let scene = w.scene().unwrap();
        let b = scene.things.iter().find(|t| t.name == "Bram").unwrap().local;
        let intent = Intent { actions: vec![Action { kind: "send".into(), target: Some(b), how: "scout the Old Mill".into(), ..Default::default() }], ..Default::default() };
        let lines = w.resolve_turn(&mut Referee::seeded(1), &scene, &intent).unwrap().lines;
        assert!(lines.iter().any(|l| l.contains("Bram sets off")), "{lines:?}");
        assert_eq!(w.member(bram).unwrap().unwrap().status, "away");
        assert_eq!(w.entity_location(bram).unwrap(), Some(mill));
        // Not back yet: nothing to report.
        assert!(w.errand_reports(p, "Wren").unwrap().is_empty());
        w.advance(2 * DAY).unwrap();
        w.set_turn("t1", "").unwrap();
        w.resolve_errands(&mut Referee::seeded(2)).unwrap();
        let reports = w.errand_reports(p, "Wren").unwrap();
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert!(reports[0].contains("Bram is back"), "{reports:?}");
        let (degree, report): (String, String) = w.db.query_row("SELECT degree, report FROM errands", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        if Degree::parse(&degree).succeeded() {
            assert!(report.contains("Mill Bandits"), "{report}");
        }
        assert_eq!(w.entity_location(bram).unwrap(), w.entity_location(p).unwrap());
        let _ = here;
    }

    #[test]
    fn the_roll_waits_until_it_comes_due() {
        let (w, _p, here, mill, bram) = setup();
        w.send_errand(&mut Referee::seeded(3), bram, "scout", "scout the Old Mill", here, Some(mill), None, None, 0).unwrap();
        w.resolve_errands(&mut Referee::seeded(3)).unwrap();
        let status: String = w.db.query_row("SELECT status FROM errands", [], |r| r.get(0)).unwrap();
        assert_eq!(status, "out");
        let due: i64 = w.db.query_row("SELECT due_at FROM errands", [], |r| r.get(0)).unwrap();
        // 8 km of road there and back at walking pace, plus a few hours' looking.
        assert!(due - w.now().unwrap() >= 4 * HOUR, "{}", due - w.now().unwrap());
    }
}
