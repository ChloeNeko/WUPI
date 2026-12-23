//! Bodies: wounds heal and strength comes back with time and rest; exertion wears people down.
//!
//! Health and stamina are hidden numbers (0 to 100); the narrator gets words. Rust heals every
//! living body whenever time passes (`World::advance`), at rates set by how bad the wound is:
//! bruises fade in a day, a real wound takes days, a bad one heals only slowly unless it's been
//! tended, and someone barely standing doesn't recover at all on their own. Getting hurt again
//! undoes the tending. The player recovers faster resting and fastest asleep. Stamina drains
//! with fighting, running, climbing and travel and comes back with rest; worn out, everyone does
//! worse at everything.

use rusqlite::params;

use super::clock::{DAY, HOUR};
use super::{err, Result, World};

/// Beyond this, time heals everything that's still alive (a New Life years later).
const FULL_RECOVERY: i64 = 60 * DAY;

/// Health regained per hour, by how hurt someone is and whether the wound was tended.
fn heal_rate(health: i32, tended: bool) -> f64 {
    match health {
        70.. => 1.0,
        45..=69 => 0.5,
        20..=44 if tended => 0.35,
        20..=44 => 0.08,
        _ if tended => 0.2,
        _ => 0.0,
    }
}

/// How the player is resting: "sleep", "rest" or "" (up and about).
fn rest_rates(resting: &str) -> (f64, f64) {
    match resting {
        "sleep" => (2.0, 25.0),
        "rest" => (1.5, 15.0),
        _ => (1.0, 4.0),
    }
}

/// The word for how worn out someone is, when it shows.
pub fn fatigue(stamina: i32) -> Option<&'static str> {
    match stamina {
        70.. => None,
        40..=69 => Some("a little tired"),
        15..=39 => Some("tired"),
        1..=14 => Some("exhausted"),
        _ => Some("spent"),
    }
}

/// How much worse someone does at everything when worn out (subtracted from their ability).
pub fn fatigue_penalty(stamina: i32) -> f64 {
    match stamina {
        40.. => 0.0,
        15..=39 => 1.5,
        _ => 3.0,
    }
}

/// Stamina spent per hour of travel by each way of getting about. Being up and about gives back
/// 4 an hour, so a full day on foot (8 hours) leaves a traveler a little tired, a forced march
/// tired, riding about even, and a cart or a ship rested.
pub fn travel_exertion(method: &str) -> i32 {
    match method {
        "walk" => 9,
        "ride" => 4,
        _ => 2,
    }
}

impl World {
    /// Time passing for every living body. Called by `advance`.
    pub fn recover(&self, minutes: i64) -> Result<()> {
        if minutes <= 0 {
            return Ok(());
        }
        // Poison, sickness, hunger and the rest run on the same clock.
        self.tick_effects(minutes)?;
        let resting = self.meta("resting")?.unwrap_or_default();
        let rows: Vec<(i64, String, i32, i32, bool, f64, f64)> = {
            let mut stmt = self
                .db
                .prepare("SELECT id, kind, health, stamina, tended, heal_carry, rest_carry FROM entities WHERE alive = 1 AND (health < 100 OR stamina < 100)")
                .map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        // Prepared once: writing its journal triggers out again for every body took most of the time.
        let mut write = self
            .db
            .prepare_cached("UPDATE entities SET health = ?2, stamina = ?3, heal_carry = ?4, rest_carry = ?5, tended = CASE WHEN ?2 >= 70 THEN 0 ELSE tended END WHERE id = ?1")
            .map_err(err)?;
        for (id, kind, health, stamina, tended, carry_h, carry_s) in rows {
            if minutes >= FULL_RECOVERY {
                self.db.execute("UPDATE entities SET health = 100, stamina = 100, tended = 0, heal_carry = 0, rest_carry = 0 WHERE id = ?1", params![id]).map_err(err)?;
                continue;
            }
            let (heal_mult, stamina_rate) = if kind == "player" { rest_rates(&resting) } else { (1.2, 6.0) };
            let (mut h, mut s) = (health as f64 + carry_h, stamina as f64 + carry_s);
            let mut left = minutes as f64 / HOUR as f64;
            // In steps, so someone healing out of a bad wound speeds up as they go.
            while left > 1e-9 && h < 100.0 {
                let step = left.min(6.0);
                h = (h + heal_rate(h.floor() as i32, tended) * heal_mult * step).min(100.0);
                left -= step;
            }
            s = (s + stamina_rate * minutes as f64 / HOUR as f64).min(100.0);
            let (nh, ns) = (h.floor() as i32, s.floor() as i32);
            let (ch, cs) = (if nh >= 100 { 0.0 } else { h - nh as f64 }, if ns >= 100 { 0.0 } else { s - ns as f64 });
            // Nothing moved (someone too hurt to heal on their own, already rested): no write,
            // so the undo journal doesn't fill with rows that change nothing.
            let same = nh.max(health) == health && ns.max(stamina) == stamina && (ch - carry_h).abs() < 1e-9 && (cs - carry_s).abs() < 1e-9 && !(tended && nh >= 70);
            if same {
                continue;
            }
            write.execute(params![id, nh.max(health), ns.max(stamina), ch, cs]).map_err(err)?;
        }
        Ok(())
    }

    /// Spends someone's stamina.
    pub fn exert(&self, id: i64, amount: i32) -> Result<()> {
        if amount > 0 {
            self.db.execute("UPDATE entities SET stamina = MAX(0, stamina - ?2) WHERE id = ?1", params![id, amount]).map_err(err)?;
        }
        Ok(())
    }

    /// Wounds cleaned and bound: they heal at the proper rate now.
    pub fn tend(&self, id: i64, bonus: i32) -> Result<()> {
        self.db.execute("UPDATE entities SET tended = 1, health = MIN(100, health + ?2) WHERE id = ?1", params![id, bonus.max(0)]).map_err(err)?;
        Ok(())
    }

    /// How the player is resting from now on: "sleep", "rest" or "" (up and about).
    pub fn set_resting(&self, how: &str) -> Result<()> {
        if self.meta("resting")?.unwrap_or_default() != how {
            self.set_meta("resting", how)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn stamina(&self, id: i64) -> Result<i32> {
        self.db.query_row("SELECT stamina FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
    }
}

/// How long a rest lasts from the player's words: a number or a word ("two hours", "a few
/// minutes"), or the default for the kind of rest.
pub fn rest_minutes(words: &str, sleep: bool, now: i64) -> i64 {
    if sleep {
        // A sleep given a length is that long ("a nap for an hour", "I sleep for two hours"),
        // unless the words also name the night or the morning, which is a night's sleep.
        let lower = words.to_lowercase();
        let till_morning = super::words::any(&lower, &["morning", "dawn", "sunrise", "first light", "daybreak", "night"]);
        if let Some(m) = slept_for(&lower).filter(|_| !till_morning) {
            return m.clamp(5, 12 * HOUR);
        }
        return night_minutes(words, now);
    }
    let t = super::amounts::tokens(words);
    if let Some(l) = (0..t.len()).find_map(|i| super::amounts::length(&t, i, &hours_or_minutes)) {
        return (l.minutes.round() as i64).clamp(5, 12 * HOUR);
    }
    until(&t, now).unwrap_or(HOUR)
}

fn hours_or_minutes(w: &str) -> Option<i64> {
    match w {
        "hour" | "hours" | "hr" | "hrs" => Some(HOUR),
        "minute" | "minutes" | "min" | "mins" => Some(1),
        _ => None,
    }
}

/// Minutes until the part of the day the words wait for: "until nightfall", "till dawn". Only
/// what's said to be waited for counts, so "until the guard who came at dawn leaves" is no time.
fn until(t: &[String], now: i64) -> Option<i64> {
    let at = |i: usize| t.get(i).map_or("", String::as_str);
    let hour = |i: usize| -> Option<i64> {
        Some(match at(i) {
            "dawn" | "daybreak" | "sunrise" | "sunup" => 6,
            "first" if at(i + 1) == "light" => 6,
            "morning" | "daylight" | "tomorrow" => 7,
            "noon" | "midday" => 12,
            "afternoon" => 14,
            "evening" | "dusk" | "sunset" | "sundown" => 19,
            "dark" | "nightfall" | "night" | "darkness" => 20,
            "midnight" => 24,
            _ => return None,
        })
    };
    // "Until it gets dark", "until the next morning", "for nightfall".
    let i = (0..t.len()).find_map(|i| {
        let far = match at(i) {
            "until" | "till" | "til" => 3,
            "for" if !matches!(at(i + 1), "a" | "the") || !matches!(at(i + 2), "night" | "morning" | "evening" | "afternoon") => 1,
            _ => return None,
        };
        (i + 1..=i + far).take_while(|j| matches!(at(*j), "the" | "it" | "is" | "s" | "gets" | "next") || hour(*j).is_some()).find(|j| hour(*j).is_some())
    })?;
    // "The morning bell" is a bell. A time of day ends there, or the sentence goes on from it.
    let after = at(i + if at(i) == "first" { 2 } else { 1 });
    if !matches!(after, "" | "and" | "to" | "then" | "before" | "with" | "by" | "in" | "at" | "here" | "for" | "so" | "comes" | "falls" | "breaks" | "when" | "on" | "under" | "inside" | "outside" | "beside" | "near") {
        return None;
    }
    let left = (hour(i)? * HOUR - now.rem_euclid(DAY)).rem_euclid(DAY);
    Some(if left == 0 { DAY } else { left })
}

/// How long a wait lasts, when the words say: a length of time, up to a week, or until a part of
/// the day. A wait that names neither lets the story carry on, and passes no time of its own.
pub fn wait_minutes(words: &str, now: i64) -> Option<i64> {
    let t = super::amounts::tokens(words);
    let unit = |w: &str| {
        hours_or_minutes(w).or(match w {
            "day" | "days" => Some(DAY),
            "night" | "nights" => Some(DAY),
            "week" | "weeks" => Some(7 * DAY),
            _ => None,
        })
    };
    let said = (0..t.len()).find_map(|i| super::amounts::length(&t, i, &unit).filter(|l| l.counted || hours_or_minutes(&t[i]).is_some()));
    said.map(|l| (l.minutes.round() as i64).clamp(5, 7 * DAY)).or_else(|| until(&t, now))
}

/// A night's sleep from now, whatever length was said: until the morning the words ask for.
pub fn night_minutes(words: &str, now: i64) -> i64 {
    // Until morning: the next 07:00 that's at least four hours away, or a night's worth of
    // sleep for someone turning in at dawn. Asked for until morning, it's morning, however
    // early they turned in, even from midday after a night's work (playtest 3 slept a flat
    // 8 hours there and woke at 20:00 while the story had them waking at dawn); only someone
    // turning in just after dawn gets a night's worth instead of a whole day.
    let today = now - now.rem_euclid(DAY);
    let mut wake = today + 7 * HOUR;
    while wake - now < 4 * HOUR {
        wake += DAY;
    }
    let morning = super::words::any(words, &["morning", "dawn", "sunrise", "first light", "daybreak"]);
    if wake - now > 12 * HOUR && !(morning && wake - now <= 20 * HOUR) { 8 * HOUR } else { wake - now }
}

/// A length of sleep said in so many words: "for two hours", "for an hour", "a three hour nap",
/// "20 minutes of sleep". Only a number said with it counts, so a story's "at this late hour"
/// or "an hour before dawn" is no length.
pub fn slept_for(lower: &str) -> Option<i64> {
    let t = super::amounts::tokens(lower);
    for i in 0..t.len() {
        let Some(l) = super::amounts::length(&t, i, &hours_or_minutes).filter(|l| l.counted) else { continue };
        // Said as how long the sleep is: "for ..." before it, or the sleep named right after it.
        let mut start = l.start;
        while start >= 1 && matches!(t[start - 1].as_str(), "about" | "around" | "roughly" | "nearly" | "almost" | "just" | "only" | "maybe") {
            start -= 1;
        }
        let lasting = (start >= 1 && t[start - 1] == "for") || (start >= 3 && t[start - 3..start] == ["for", "the", "next"]) || t[l.start] == "another";
        let sleepy = |k: usize| t.get(k).is_some_and(|w| matches!(w.as_str(), "nap" | "sleep" | "doze" | "kip" | "rest" | "shut"));
        let named = sleepy(l.end) || (matches!(t.get(l.end).map(String::as_str), Some("s" | "of")) && sleepy(l.end + 1));
        if lasting || named {
            return Some(l.minutes.round() as i64);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(w: &World, kind: &str, health: i32) -> i64 {
        let id = w.add_entity(kind, "Wren", None, 2).unwrap();
        w.db.execute("UPDATE entities SET health = ?2 WHERE id = ?1", params![id, health]).unwrap();
        id
    }

    fn health(w: &World, id: i64) -> i32 {
        w.db.query_row("SELECT health FROM entities WHERE id = ?1", params![id], |r| r.get(0)).unwrap()
    }

    #[test]
    fn sleeping_until_morning_wakes_in_the_morning() {
        let dusk = 18 * HOUR + 28;
        assert_eq!(dusk + rest_minutes("sleep until morning", true, dusk), DAY + 7 * HOUR, "turned in early, still up at seven");
        assert_eq!(rest_minutes("sleep", true, dusk), 8 * HOUR, "an early night with no time given is a night's sleep");
        let late = 23 * HOUR;
        assert_eq!(late + rest_minutes("sleep", true, late), DAY + 7 * HOUR);
        let noon = 12 * HOUR + 9;
        assert_eq!(noon + rest_minutes("I take my loft bed and sleep until morning", true, noon), DAY + 7 * HOUR, "asked for morning from midday: morning");
        assert_eq!(rest_minutes("sleep", true, noon), 8 * HOUR, "no morning asked: a night's worth");
    }

    #[test]
    fn bruises_fade_fast_and_bad_wounds_need_tending() {
        let w = World::in_memory().unwrap();
        let bruised = body(&w, "npc", 80);
        let bad = body(&w, "npc", 30);
        let bad_tended = body(&w, "npc", 30);
        let dying = body(&w, "npc", 10);
        w.tend(bad_tended, 0).unwrap();
        w.advance(DAY).unwrap();
        assert_eq!(health(&w, bruised), 100, "a day clears bruises");
        assert!(health(&w, bad) <= 33, "an untended bad wound barely changes: {}", health(&w, bad));
        assert!(health(&w, bad_tended) >= 38, "tended, it mends: {}", health(&w, bad_tended));
        assert_eq!(health(&w, dying), 10, "nobody gets up from that on their own");
    }

    #[test]
    fn small_steps_add_up_and_getting_hurt_again_undoes_the_tending() {
        let w = World::in_memory().unwrap();
        let p = body(&w, "player", 60);
        for _ in 0..26 {
            w.advance(10).unwrap();
        }
        assert_eq!(health(&w, p), 62, "four hours in ten minute steps still heal");
        w.tend(p, 5).unwrap();
        assert_eq!(health(&w, p), 67);
    }

    #[test]
    fn sleep_heals_faster_than_walking_about() {
        let w = World::in_memory().unwrap();
        let p = body(&w, "player", 50);
        w.exert(p, 70).unwrap();
        w.set_resting("sleep").unwrap();
        w.advance(8 * HOUR).unwrap();
        let slept = health(&w, p);
        assert_eq!(w.stamina(p).unwrap(), 100);

        let w2 = World::in_memory().unwrap();
        let q = body(&w2, "player", 50);
        w2.advance(8 * HOUR).unwrap();
        assert!(slept > health(&w2, q), "{slept} vs {}", health(&w2, q));
        assert_eq!(fatigue(30), Some("tired"));
        assert_eq!(fatigue(90), None);
    }

    #[test]
    fn rests_last_as_long_as_the_player_says() {
        assert_eq!(rest_minutes("for two hours", false, 0), 2 * HOUR);
        assert_eq!(rest_minutes("a few minutes", false, 0), 5, "five minutes at least");
        assert_eq!(rest_minutes("30 minutes by the fire", false, 0), 30);
        assert_eq!(rest_minutes("a while", false, 0), HOUR);
        assert_eq!(rest_minutes("forty-five minutes", false, 0), 45);
        assert_eq!(rest_minutes("half an hour", false, 0), 30);
        assert_eq!(rest_minutes("an hour and a half", false, 0), 90);
        assert_eq!(rest_minutes("until evening", false, 15 * HOUR), 4 * HOUR);
        // Going to sleep at 22:00 wakes at 07:00; at 05:00 it's the next morning.
        assert_eq!(rest_minutes("", true, 22 * HOUR), 9 * HOUR);
        assert_eq!(rest_minutes("", true, 5 * HOUR), 8 * HOUR);
    }

    #[test]
    fn a_stated_sleep_length_is_kept() {
        let (three, ten) = (15 * HOUR, 22 * HOUR);
        assert_eq!(rest_minutes("I take a nap for an hour", true, three), HOUR);
        assert_eq!(rest_minutes("I sleep for two hours", true, ten), 2 * HOUR);
        assert_eq!(rest_minutes("a three hour nap under the cart", true, three), 3 * HOUR);
        assert_eq!(rest_minutes("doze for a couple of hours", true, three), 2 * HOUR);
        assert_eq!(rest_minutes("catch 20 minutes of sleep", true, three), 20);
        assert_eq!(rest_minutes("sleep for the next 4 hours", true, three), 4 * HOUR);
        assert_eq!(rest_minutes("sleep for 30 hours", true, three), 12 * HOUR, "no longer than a long rest");
        // Naming the night or the morning is a night's sleep, whatever else is said.
        assert_eq!(ten + rest_minutes("sleep for a few hours until morning", true, ten), DAY + 7 * HOUR);
        assert_eq!(ten + rest_minutes("bed down for the night, a few hours at least", true, ten), DAY + 7 * HOUR);
        // Hours that aren't a length of sleep.
        assert_eq!(ten + rest_minutes("at this late hour I finally sleep", true, ten), DAY + 7 * HOUR);
        assert_eq!(slept_for("an hour before the bells, you sleep"), None);
        assert_eq!(slept_for("after an hour of talk you sleep"), None);
        assert_eq!(slept_for("i sleep for an hour and a half"), Some(90));
        assert_eq!(slept_for("a nap for about forty-five minutes"), Some(45));
    }

    #[test]
    fn a_wait_lasts_as_long_as_it_is_said_to() {
        let noon = 3 * DAY + 12 * HOUR;
        for (words, minutes) in [
            ("until nightfall", Some(8 * HOUR)),
            ("until it gets dark", Some(8 * HOUR)),
            ("till the next morning", Some(19 * HOUR)),
            ("for dawn", Some(18 * HOUR)),
            ("until midnight", Some(12 * HOUR)),
            ("for two days", Some(2 * DAY)),
            ("an hour and a half", Some(90)),
            ("a few minutes", Some(5)),
            // No time named: the story carries on.
            ("", None),
            ("for her answer", None),
            ("for the night watch to pass", None),
            ("until the morning bell", None),
            ("for the day to end", None),
            ("by the door", None),
        ] {
            assert_eq!(wait_minutes(words, noon), minutes, "{words}");
        }
    }
}
