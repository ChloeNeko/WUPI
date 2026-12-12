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
            self.db
                .execute(
                    "UPDATE entities SET health = ?2, stamina = ?3, heal_carry = ?4, rest_carry = ?5, tended = CASE WHEN ?2 >= 70 THEN 0 ELSE tended END WHERE id = ?1",
                    params![id, nh.max(health), ns.max(stamina), ch, cs],
                )
                .map_err(err)?;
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
    let w = words.to_lowercase();
    const NUMS: [(&str, i64); 13] = [
        ("a few", 3), ("an", 1), ("a", 1), ("one", 1), ("two", 2), ("three", 3), ("four", 4), ("five", 5), ("six", 6), ("eight", 8), ("ten", 10), ("twenty", 20), ("thirty", 30),
    ];
    let tokens: Vec<&str> = w.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect();
    for (i, t) in tokens.iter().enumerate() {
        let unit = if matches!(*t, "hour" | "hours" | "hr" | "hrs") { HOUR } else if matches!(*t, "minute" | "minutes" | "min" | "mins") { 1 } else { continue };
        let n = if i == 0 {
            1
        } else {
            let prev = tokens[i - 1];
            let pair = if i >= 2 { format!("{} {prev}", tokens[i - 2]) } else { String::new() };
            prev.parse::<i64>().ok().or_else(|| NUMS.iter().find(|(k, _)| *k == pair || *k == prev).map(|(_, n)| *n)).unwrap_or(1)
        };
        return (n * unit).clamp(5, 12 * HOUR);
    }
    HOUR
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
    const NUMS: [(&str, i64); 15] = [
        ("a few", 3), ("a couple", 2), ("an", 1), ("a", 1), ("one", 1), ("two", 2), ("three", 3), ("four", 4), ("five", 5), ("six", 6), ("seven", 7), ("eight", 8), ("ten", 10), ("twenty", 20), ("thirty", 30),
    ];
    let t: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect();
    for (i, u) in t.iter().enumerate() {
        let unit = if matches!(*u, "hour" | "hours" | "hr" | "hrs") { HOUR } else if matches!(*u, "minute" | "minutes" | "min" | "mins") { 1 } else { continue };
        // The number right before the unit: "two", "20", "a few", "a couple of".
        let (n, start) = match i.checked_sub(1).map(|j| t[j]) {
            Some(prev) if prev.parse::<i64>().is_ok() => (prev.parse::<i64>().unwrap(), i - 1),
            Some("of") if i >= 3 && t[i - 3] == "a" && t[i - 2] == "couple" => (2, i - 3),
            Some(prev) => {
                let pair = if i >= 2 { format!("{} {prev}", t[i - 2]) } else { String::new() };
                match NUMS.iter().find(|(k, _)| *k == pair) {
                    Some((_, n)) => (*n, i - 2),
                    None => match NUMS.iter().find(|(k, _)| *k == prev) {
                        Some((_, n)) => (*n, i - 1),
                        None => continue,
                    },
                }
            }
            None => continue,
        };
        // Said as how long the sleep is: "for ..." before it, or the sleep named right after it.
        let lasting = (start >= 1 && t[start - 1] == "for") || (start >= 3 && t[start - 3..start] == ["for", "the", "next"]);
        let sleepy = |k: usize| t.get(k).is_some_and(|w| matches!(*w, "nap" | "sleep" | "doze" | "kip" | "rest" | "shut"));
        let named = sleepy(i + 1) || (matches!(t.get(i + 1), Some(&"s") | Some(&"of")) && sleepy(i + 2));
        if lasting || named {
            return Some(n * unit);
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
    }
}
