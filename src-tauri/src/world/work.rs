//! Work and wages (shared by the party, errands, staff and the player's own jobs).
//!
//! - **Wages** follow the local cost of living (a day's labor costs what a day of service does
//!   there), scaled by skill rank, and by strength for anyone hired to fight.
//! - **The player works** a job for hours: for someone here (their employer, who pays from their
//!   own purse and only what they have), at their own business (it counts as being there), or
//!   for day wages in a town. How it goes is a check of the skill the work needs: good work pays
//!   a bonus and builds trust, bad work pays less, a disaster pays nothing and can get them
//!   fired or hurt. It moves the clock, tires them and teaches the skill like any field practice.
//! - Nobody in a town hires someone its law is looking for.

use rusqlite::{params, OptionalExtension};

use super::clock;
use super::growth;
use super::referee::{Degree, Referee};
use super::resolve::Body;
use super::{err, Result, World};

/// What a day's work at each skill rank is worth, against an ordinary day's labor.
const RANK_PAY: [f64; 6] = [0.7, 1.0, 1.4, 2.0, 3.0, 4.5];
/// An ordinary day's labor in base units, in a modest town (the price of a day of service).
const DAY_LABOR: i64 = 30;

/// Roles by the words people use for them, with the skill each one needs.
const ROLES: [(&[&str], &str, &str); 16] = [
    (&["guard", "watchman", "bouncer", "bodyguard", "sentry"], "guard", "melee"),
    (&["soldier", "mercenary", "sellsword", "fight"], "sellsword", "melee"),
    (&["cook", "kitchen", "bake", "baker"], "cook", "crafting"),
    (&["smith", "forge", "blacksmith", "carpent*", "build", "repair", "craft", "mason"], "craftsman", "crafting"),
    (&["clerk", "scribe", "bookkeep*", "accounts", "ledger", "copy", "tutor", "teach"], "clerk", "lore"),
    (&["heal", "physician", "nurse", "medic", "apothecar*", "herbal*"], "healer", "medicine"),
    (&["haul", "carry", "dock", "labor", "labour", "load", "dig", "farm", "field", "harvest", "the mine", "mines", "miner", "mining", "chop"], "laborer", "athletics"),
    (&["sing", "bard", "perform", "play music", "dance", "entertain", "juggl*"], "performer", "persuasion"),
    (&["serve", "barmaid", "barkeep", "bartend*", "waiter", "wait tables", "pour", "server"], "server", "persuasion"),
    (&["sell", "shop", "stall", "trade", "merchant", "hawk"], "seller", "persuasion"),
    (&["hunt", "trap", "forage", "track"], "hunter", "survival"),
    (&["sail", "deckhand", "crew", "fish"], "deckhand", "sailing"),
    (&["courier", "messenger", "ride", "stable", "groom"], "courier", "riding"),
    (&["clean", "scrub", "sweep", "wash", "chores", "errand"], "laborer", "athletics"),
    (&["manage", "run the", "oversee", "steward"], "manager", "persuasion"),
    (&["magic", "enchant", "ward", "spell"], "mage", "magic"),
];

/// The role and skill some words describe, if any.
pub fn role_of(words: &str) -> Option<(&'static str, &'static str)> {
    ROLES.iter().find(|(keys, _, _)| super::words::any(words, keys)).map(|(_, role, skill)| (*role, *skill))
}

fn number_word(w: &str) -> Option<i64> {
    Some(match w {
        "a" | "an" | "one" => 1,
        "two" | "couple" => 2,
        "three" | "few" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        "fourteen" => 14,
        "twenty" => 20,
        "thirty" => 30,
        _ => w.parse().ok()?,
    })
}

/// A stretch of time in words ("three hours", "2 days", "a week", "all day", "until dawn"), in
/// minutes. None when the words name no span.
pub fn span_minutes(words: &str, now: i64) -> Option<i64> {
    let w = words.to_lowercase();
    // Until a time of day ("the rest of the day", "until dark"), read before the units: "the
    // rest of the day" said in the evening is an hour or two, not a whole day (playtest 3 worked
    // a night through on it).
    let today = now.rem_euclid(clock::DAY);
    let until = |hour: i64| {
        let left = (hour * clock::HOUR - today).rem_euclid(clock::DAY);
        Some(if left == 0 { clock::HOUR } else { left.max(clock::HOUR) })
    };
    let said = |phrases: &[&str]| phrases.iter().any(|p| w.contains(p));
    let to_noon = said(&["rest of the morning"]) || (said(&["noon", "midday"]) && said(&["until", "till", "to the", "through to", "up to"]));
    if to_noon {
        // Said after noon and before evening, that noon is gone: an hour, not a shift through
        // the night to the next one.
        return if (12 * clock::HOUR..18 * clock::HOUR).contains(&today) { Some(clock::HOUR) } else { until(12) };
    }
    if said(&["rest of the day", "rest of the afternoon", "until evening", "till evening", "until dark", "till dark", "until sundown", "till sundown", "until sunset", "till sunset", "until dusk", "till dusk"]) {
        // Already evening: the day is all but done.
        return if today >= 19 * clock::HOUR || today < 5 * clock::HOUR { Some(clock::HOUR) } else { until(19) };
    }
    // "The rest of the night" in broad day: there's none left.
    if said(&["rest of the night"]) && (7 * clock::HOUR..17 * clock::HOUR).contains(&today) {
        return Some(clock::HOUR);
    }
    if said(&["rest of the night", "until morning", "till morning"]) {
        return until(7);
    }
    let tokens: Vec<&str> = w.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect();
    for (i, t) in tokens.iter().enumerate() {
        let unit = match t.trim_end_matches('s') {
            "minute" | "min" => 1,
            "hour" | "hr" => clock::HOUR,
            "day" => clock::DAY,
            "night" => 10 * clock::HOUR,
            "week" => clock::WEEK,
            "month" => 30 * clock::DAY,
            "shift" => 8 * clock::HOUR,
            _ => continue,
        };
        let n = if i > 0 { tokens[i - 1].parse::<i64>().ok().or_else(|| number_word(tokens[i - 1])) } else { None };
        // "half a day", "half an hour"
        if i >= 2 && tokens[i - 2] == "half" {
            return Some(unit / 2);
        }
        return Some(n.unwrap_or(1) * unit);
    }
    if w.contains("all day") || w.contains("whole day") {
        return Some(10 * clock::HOUR);
    }
    let today = now.rem_euclid(clock::DAY);
    if w.contains("tonight") || w.contains("by nightfall") || w.contains("by evening") {
        return Some((20 * clock::HOUR - today).max(clock::HOUR));
    }
    // Until the morning. A bare "tomorrow" says when, not how long ("I'll work tomorrow" is a
    // working day tomorrow, morning_start), so it names no span.
    if said(&["until tomorrow", "till tomorrow", "by tomorrow", "by morning", "by dawn", "until dawn", "till dawn", "overnight"]) {
        return until(7);
    }
    None
}

/// Minutes to wait before work the words put in the morning ("the morning tide", "at first
/// light", "tomorrow") when it's evening or night now, or before work put "tomorrow" said in the
/// day; 0 otherwise, or when the work is meant to run through the night.
pub fn morning_start(words: &str, now: i64) -> i64 {
    let w = words.to_lowercase();
    let tod = now.rem_euclid(clock::DAY);
    let evening = tod >= 17 * clock::HOUR || tod < 4 * clock::HOUR;
    let morning = ["morning", "dawn", "first light", "tomorrow", "daybreak", "sunrise", "at six", "early tide"].iter().any(|p| w.contains(p));
    let through = ["until morning", "till morning", "until dawn", "till dawn", "until tomorrow", "till tomorrow", "through the night", "overnight", "all night", "tonight", "night shift"].iter().any(|p| w.contains(p));
    if through {
        0
    } else if evening && morning {
        (6 * clock::HOUR - tod).rem_euclid(clock::DAY)
    } else if w.contains("tomorrow") {
        // Said in the day: first light the day after.
        clock::DAY + 6 * clock::HOUR - tod
    } else {
        0
    }
}

impl World {
    /// The night before work that starts in the morning: slept through, the clock to first light.
    fn wait_for_morning(&self, pname: &str, wait: i64) -> Result<Vec<String>> {
        if wait <= 0 {
            return Ok(Vec::new());
        }
        // Asked in the day for work tomorrow: the rest of the day passes awake, and only the night
        // is slept.
        let tod = self.now()?.rem_euclid(clock::DAY);
        let awake = if (6 * clock::HOUR..21 * clock::HOUR).contains(&tod) { (21 * clock::HOUR - tod).min(wait) } else { 0 };
        if awake > 0 {
            self.advance(awake)?;
        }
        self.set_resting("sleep")?;
        let t = self.advance(wait - awake)?;
        self.set_resting("")?;
        Ok(vec![if awake > 0 {
            format!("{pname} sees out the day, turns in and is up for work at {}.", clock::describe(t))
        } else {
            format!("{pname} turns in and is up for work at {}.", clock::describe(t))
        }])
    }

    /// Someone's rank at a skill, counting their trade: a smith is at least skilled at smithing
    /// even if nobody wrote it down.
    pub fn effective_rank(&self, id: i64, skill: &str) -> Result<i32> {
        if skill.is_empty() {
            return Ok(1);
        }
        let known: Option<i32> = self.db.query_row("SELECT rank FROM skills WHERE entity_id = ?1 AND skill = ?2", params![id, skill], |r| r.get(0)).optional().map_err(err)?;
        let (detail, tier): (String, i32) = self.db.query_row("SELECT detail, tier FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        let trade = growth::skill_named(&detail).is_some_and(|s| s == skill) || role_of(&detail).is_some_and(|(_, s)| s == skill);
        let base = known.unwrap_or_else(|| self.skill_rank(id, skill).unwrap_or(1));
        Ok(if trade { base.max(((tier + 1) / 2).clamp(2, 4)) } else { base })
    }

    /// What a day of someone's work is worth here.
    pub fn wage_of(&self, loc: i64, id: i64, skill: &str, fighting: bool) -> Result<i64> {
        let day = self.fair_price(loc, "service", DAY_LABOR, 50)? as f64;
        let rank = self.effective_rank(id, skill)?.clamp(0, 5) as usize;
        let tier: i32 = self.db.query_row("SELECT tier FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
        let strength = if fighting { 1.0 + 0.35 * (tier - 2).max(0) as f64 } else { 1.0 };
        Ok((day * RANK_PAY[rank] * strength).round().max(1.0) as i64)
    }

    /// Whether the law of the settlement around `loc` is looking for someone.
    pub fn wanted_here(&self, loc: i64, who: i64) -> Result<bool> {
        let Some(s) = self.settlement_of(loc)? else { return Ok(false) };
        self.db
            .query_row("SELECT COUNT(*) > 0 FROM wanted WHERE location_id = ?1 AND entity_id = ?2", params![s.location_id, who], |r| r.get(0))
            .map_err(err)
    }

    /// The player works for a while. `employer` is who they work for, if anyone here.
    #[allow(clippy::too_many_arguments)]
    pub fn work(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, here: i64, employer: Option<&Body>, words: &str, ability: f64, foes: bool) -> Result<Vec<String>> {
        if foes {
            return Ok(vec![format!("{pname} can't work with enemies at hand.")]);
        }
        // Work for the morning asked for in the evening starts at first light: playtest 4's "work
        // the morning tide until the noon bell", sent at 19:19, worked fourteen hours overnight.
        let wait = morning_start(words, self.now()?);
        let now = self.now()? + wait;
        // A day's work is a working day, not twenty four hours of it.
        let minutes = match span_minutes(words, now).unwrap_or(8 * clock::HOUR) {
            m if m >= clock::DAY && m % clock::DAY == 0 => 10 * clock::HOUR,
            m => m,
        }
        .clamp(clock::HOUR, 14 * clock::HOUR);
        let hours = minutes as f64 / 60.0;
        // Their own business here: working it is being there.
        if employer.is_none() {
            if let Some(h) = self.holding_here(here, pid)? {
                let (_, skill) = self.business_kind_of(h)?;
                self.add_owner_hours(h, hours)?;
                let mut lines = self.wait_for_morning(pname, wait)?;
                self.exert(pid, (hours * 4.0).round() as i32)?;
                let t = self.advance(minutes)?;
                self.set_meta("rested", "1")?;
                lines.push(format!("{pname} works at {} for {} hours, until {}.", self.holding_name(h)?, hours.round(), clock::describe(t)));
                if !skill.is_empty() {
                    if let Some(r) = self.practice(pid, skill, growth::lesson(0.6) * hours / 4.0, false, 5)? {
                        lines.push(format!("{pname} has grown {r} at {skill}."));
                    }
                }
                return Ok(lines);
            }
        }
        let detail = match employer {
            Some(b) => self.db.query_row("SELECT detail FROM entities WHERE id = ?1", params![b.id], |r| r.get::<_, String>(0)).map_err(err)?,
            None => String::new(),
        };
        let (role, skill) = role_of(words).or_else(|| role_of(&detail)).unwrap_or(("laborer", "athletics"));
        if self.wanted_here(here, pid)? {
            let friendly = match employer {
                Some(b) => self.db.query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![b.id], |r| r.get::<_, i32>(0)).optional().map_err(err)?.unwrap_or(0) >= 4,
                None => false,
            };
            if !friendly {
                return Ok(vec![format!("{pname} looks for work as a {role}, but nobody here will take on someone the law is looking for.")]);
            }
        }
        if employer.is_none() && self.settlement_of(here)?.is_none() {
            return Ok(vec![format!("{pname} looks for work, but there's nobody out here to work for.")]);
        }
        if let Some(b) = employer {
            if b.hostile {
                return Ok(vec![format!("{pname} offers to work for {}, who has other ideas.", b.name)]);
            }
        }
        // Already working for them, or asking to start.
        let existing: Option<i64> = match employer {
            Some(b) => self
                .db
                .query_row("SELECT id FROM jobs WHERE worker_id = ?1 AND employer_id = ?2 AND status = 'active'", params![pid, b.id], |r| r.get(0))
                .optional()
                .map_err(err)?,
            None => None,
        };
        let rank = self.effective_rank(pid, skill)?;
        if let (Some(b), None) = (employer, existing) {
            let trust = self.db.query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![b.id], |r| r.get::<_, i32>(0)).optional().map_err(err)?.unwrap_or(0);
            let difficulty = b.shrewd() - 2.0 - 0.3 * trust as f64 - growth::rank_bonus(rank);
            let c = self.check_once(referee, &format!("{key}:hired"), ability, difficulty)?;
            if !c.degree.succeeded() {
                return Ok(vec![format!("{pname} asks {} for work as a {role}; {} has nothing for them.", b.name, b.name)]);
            }
            self.db
                .execute(
                    "INSERT INTO jobs (worker_id, employer_id, role, skill, wage, since) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![pid, b.id, role, skill, self.wage_of(here, pid, skill, role == "guard" || role == "sellsword")?, now],
                )
                .map_err(err)?;
        }
        let c = self.check_once(referee, key, ability + growth::rank_bonus(rank), 5.0)?;
        let wage = self.wage_of(here, pid, skill, role == "guard" || role == "sellsword")? as f64 * hours / 8.0;
        let (factor, how) = match c.degree {
            Degree::CriticalSuccess => (1.3, "excellent work, and it's noticed"),
            Degree::Success => (1.0, "solid work"),
            Degree::Partial => (0.8, "passable work, nothing more"),
            Degree::Failure => (0.4, "poor work, and the pay is docked"),
            Degree::CriticalFailure => (0.0, "it goes badly wrong"),
        };
        let before = self.wait_for_morning(pname, wait)?;
        self.exert(pid, (hours * 5.0).round() as i32)?;
        let t = self.advance(minutes)?;
        self.set_meta("rested", "1")?;
        let mut pay = (wage * factor).round() as i64;
        let purse = self.purse(pid)?;
        let mut short = false;
        if pay > 0 {
            match employer {
                Some(b) => {
                    let till = self.purse(b.id)?;
                    let have = self.balance(till)?;
                    if have < pay {
                        short = true;
                        pay = have;
                    }
                    if pay > 0 {
                        self.transfer(till, purse, pay, &format!("wages as a {role}"))?;
                    }
                }
                None => self.transfer(super::economy::WORLD_ACCOUNT, purse, pay, &format!("day wages as a {role}"))?,
            }
        }
        let boss = employer.map(|b| format!(" for {}", b.name)).unwrap_or_default();
        let mut line = format!("{pname} works {} hours as a {role}{boss}, until {}: {how}.", hours.round(), clock::describe(t));
        if pay > 0 {
            line += &format!(" Paid {}", self.money(pay)?);
            if short {
                line += ", all the money there is to pay them";
            }
            line += &format!("; {pname} now has {}.", self.money(self.balance(purse)?)?);
        } else {
            line += " No pay.";
        }
        if let Some(b) = employer {
            match c.degree {
                Degree::CriticalSuccess => {
                    self.db.execute("UPDATE npc_minds SET trust = MIN(10, trust + 1) WHERE entity_id = ?1", params![b.id]).map_err(err)?;
                }
                Degree::CriticalFailure => {
                    self.db.execute("UPDATE jobs SET status = 'fired' WHERE worker_id = ?1 AND employer_id = ?2 AND status = 'active'", params![pid, b.id]).map_err(err)?;
                    self.db.execute("UPDATE npc_minds SET trust = MAX(-10, trust - 1) WHERE entity_id = ?1", params![b.id]).map_err(err)?;
                    line += &format!(" {} lets them go.", b.name);
                }
                _ => {}
            }
        }
        if c.degree == Degree::CriticalFailure && matches!(role, "laborer" | "guard" | "sellsword" | "deckhand" | "craftsman") {
            let me = self.body(pid)?;
            self.harm(&me, 10, true)?;
            line += &format!(" {pname} gets hurt doing it, now {}.", super::resolve::after_hit(self.body(pid)?.health));
        }
        let mut lines = before;
        lines.push(line);
        if let Some(r) = self.practice(pid, skill, growth::lesson(super::referee::chance(ability + growth::rank_bonus(rank), 5.0)) * hours / 4.0, false, 5)? {
            lines.push(format!("{pname} has grown {r} at {skill}."));
        }
        Ok(lines)
    }

    /// One line for someone who works at one of the player's holdings.
    pub fn staff_line(&self, id: i64, player: &str) -> Result<Option<String>> {
        let row: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT j.role, h.name FROM jobs j JOIN holdings h ON h.id = j.holding_id WHERE j.worker_id = ?1 AND j.status = 'active' AND (h.owner_id = (SELECT id FROM entities WHERE kind = 'player' LIMIT 1) OR h.tenant_id = (SELECT id FROM entities WHERE kind = 'player' LIMIT 1)) LIMIT 1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
        Ok(row.map(|(role, name)| format!("Works at {player}'s {name} as {}.", if role == "manager" { "its manager" } else { &role })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::resolve::{Action, Intent};

    #[test]
    fn morning_work_asked_for_in_the_evening_starts_at_first_light() {
        let evening = 19 * clock::HOUR + 19;
        let words = "work the morning tide on the quay until the noon bell";
        let wait = morning_start(words, evening);
        assert_eq!(evening + wait, clock::DAY + 6 * clock::HOUR);
        assert_eq!(span_minutes(words, evening + wait), Some(6 * clock::HOUR), "first light to noon");
        assert_eq!(morning_start(words, 8 * clock::HOUR), 0, "already morning");
        assert_eq!(morning_start("work the docks overnight until dawn", evening), 0, "night work is night work");
        assert_eq!(span_minutes("until the noon bell", 8 * clock::HOUR), Some(4 * clock::HOUR));
    }

    #[test]
    fn spans_in_words() {
        assert_eq!(span_minutes("for three hours", 0), Some(180));
        assert_eq!(span_minutes("2 days", 0), Some(2 * clock::DAY));
        assert_eq!(span_minutes("half a day", 0), Some(12 * clock::HOUR));
        assert_eq!(span_minutes("a week", 0), Some(clock::WEEK));
        assert_eq!(span_minutes("hard", 0), None);
        assert_eq!(span_minutes("until dawn", 20 * clock::HOUR), Some(11 * clock::HOUR));
        assert_eq!(span_minutes("for the rest of the day", 9 * clock::HOUR), Some(10 * clock::HOUR));
        assert_eq!(span_minutes("the rest of the day", 21 * clock::HOUR), Some(clock::HOUR), "said at night, the day is done");
        assert_eq!(span_minutes("until dark", 15 * clock::HOUR), Some(4 * clock::HOUR));
    }

    #[test]
    fn work_spans_are_read_against_when_the_work_starts() {
        let h = clock::HOUR;
        // (words, said at, wait before starting, minutes worked)
        for (words, at, wait, span) in [
            // At 19:00, tomorrow's morning tide: sleep to 06:00, then a working day, not one hour.
            ("work the morning tide tomorrow", 19 * h, 11 * h, None),
            // At 10:00, tomorrow: first light the day after, then a working day, not 14 hours now.
            ("I'll work tomorrow", 10 * h, 20 * h, None),
            ("work tomorrow for 6 hours", 10 * h, 20 * h, Some(6 * h)),
            // Noon already gone: an hour, not a shift through the night.
            ("work until noon", 13 * h, 0, Some(h)),
            ("work until noon", 23 * h, 0, Some(13 * h)),
            ("work until noon", 8 * h, 0, Some(4 * h)),
            // The rest of a night that's over: an hour. Said at night: until morning.
            ("work the rest of the night", 9 * h, 0, Some(h)),
            ("work the rest of the night", 22 * h, 0, Some(9 * h)),
            // Until morning, said in the afternoon, runs until morning.
            ("work until morning", 15 * h, 0, Some(16 * h)),
            ("guard the gate until tomorrow", 20 * h, 0, Some(11 * h)),
        ] {
            assert_eq!(morning_start(words, at), wait, "{words} at {at}");
            assert_eq!(span_minutes(words, at + wait), span, "{words} at {at}");
        }
    }

    #[test]
    fn work_for_tomorrow_asked_in_the_day_sleeps_only_the_night() {
        let w = World::in_memory().unwrap();
        w.set_now(10 * clock::HOUR).unwrap();
        let lines = w.wait_for_morning("Wren", morning_start("work tomorrow", w.now().unwrap())).unwrap();
        assert_eq!(w.now().unwrap(), clock::DAY + 6 * clock::HOUR);
        assert!(lines[0].starts_with("Wren sees out the day, turns in"), "{lines:?}");
    }

    #[test]
    fn working_pays_from_the_employers_purse_and_moves_the_clock() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.add_settlement(here, 2, 2).unwrap();
        let oda = w.add_entity("npc", "Oda", Some(here), 2).unwrap();
        w.db.execute("UPDATE entities SET detail = 'Runs the tavern and pours the ale.' WHERE id = ?1", params![oda]).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![oda]).unwrap();
        w.seed_mind(oda, "Dry.", &[], "friendly").unwrap();
        w.learn("entity", oda, "known").unwrap();
        let till = w.purse(oda).unwrap();
        w.transfer(0, till, 5_000, "takings").unwrap();
        w.set_turn("t1", "").unwrap();
        let scene = w.scene().unwrap();
        let o = scene.things.iter().find(|t| t.name == "Oda").unwrap().local;
        let before = w.now().unwrap();
        let mut found_pay = false;
        for seed in 0..12 {
            w.set_turn(&format!("t{seed}"), "").unwrap();
            let intent = Intent { actions: vec![Action { kind: "work".into(), target: Some(o), how: "serve drinks for four hours".into(), ..Default::default() }], ..Default::default() };
            let lines = w.resolve_turn(&mut Referee::seeded(seed), &w.scene().unwrap(), &intent).unwrap().lines;
            if lines.iter().any(|l| l.contains("as a server for Oda") && l.contains("Paid")) {
                found_pay = true;
                break;
            }
        }
        assert!(found_pay);
        assert!(w.now().unwrap() >= before + 4 * 60);
        assert!(w.balance(till).unwrap() < 5_000);
    }
}
