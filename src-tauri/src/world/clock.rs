//! World time. Minutes since the story began; days start at midnight. Time is one of the few
//! numbers the player is allowed to see.

use serde::Serialize;

use super::{Result, World};

pub const HOUR: i64 = 60;
pub const DAY: i64 = 24 * HOUR;
pub const WEEK: i64 = 7 * DAY;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum DayPart {
    Night,
    Dawn,
    Morning,
    Midday,
    Afternoon,
    Evening,
}

/// The time of day an opening scene is set at, from the first word for one it uses ("the
/// evening tide", "at first light"), as minutes into the first day. None when it says none.
/// Playtest 4's card opened at the evening tide and the world started at half past nine in the
/// morning.
pub fn opening_time(text: &str) -> Option<i64> {
    const WORDS: [(&str, i64); 19] = [
        ("first light", 6 * HOUR),
        ("daybreak", 6 * HOUR),
        ("sunrise", 6 * HOUR),
        ("dawn", 6 * HOUR),
        ("morning", 8 * HOUR + 30),
        ("midday", 12 * HOUR),
        ("noon", 12 * HOUR),
        ("afternoon", 15 * HOUR),
        ("evening", 18 * HOUR + 30),
        ("dusk", 19 * HOUR),
        ("sunset", 19 * HOUR),
        ("sundown", 19 * HOUR),
        ("twilight", 19 * HOUR),
        ("nightfall", 19 * HOUR + 30),
        ("tonight", 20 * HOUR),
        ("midnight", 23 * HOUR + 30),
        ("small hours", 23 * HOUR + 30),
        ("night", 21 * HOUR + 30),
        ("moonlight", 22 * HOUR),
    ];
    let t = super::words::normalize(text);
    WORDS.iter().filter_map(|(w, at)| super::words::positions(&t, w).into_iter().min().map(|p| (p, *at))).min_by_key(|(p, _)| *p).map(|(_, at)| at)
}

pub fn day(minute: i64) -> i64 {
    minute.div_euclid(DAY) + 1
}

pub fn hour(minute: i64) -> i64 {
    minute.rem_euclid(DAY) / HOUR
}

pub fn part(minute: i64) -> DayPart {
    match hour(minute) {
        5..=6 => DayPart::Dawn,
        7..=11 => DayPart::Morning,
        12..=13 => DayPart::Midday,
        14..=17 => DayPart::Afternoon,
        18..=20 => DayPart::Evening,
        _ => DayPart::Night,
    }
}

pub fn is_dark(minute: i64) -> bool {
    matches!(part(minute), DayPart::Night)
}

/// "Day 3, 14:05"
pub fn describe(minute: i64) -> String {
    let m = minute.rem_euclid(DAY);
    format!("Day {}, {:02}:{:02}", day(minute), m / HOUR, m % HOUR)
}

impl World {
    /// The narrator's <time>, whenever the day or the part of the day changed since it was last
    /// told (and on the first turn). Call with the turn set: what was told is journaled with it.
    pub fn time_note(&self) -> Result<Option<String>> {
        let now = self.now()?;
        let part = format!("{:?}", part(now)).to_lowercase();
        let mark = format!("{}:{part}", day(now));
        if self.meta("time_told")?.as_deref() == Some(mark.as_str()) {
            return Ok(None);
        }
        self.set_meta("time_told", &mark)?;
        Ok(Some(format!("<time>{}, {part}</time>", describe(now))))
    }

    pub fn now(&self) -> Result<i64> {
        Ok(self.meta("clock")?.and_then(|v| v.parse().ok()).unwrap_or(8 * HOUR))
    }

    pub fn set_now(&self, minute: i64) -> Result<()> {
        self.set_meta("clock", &minute.to_string())
    }

    /// Moves time forward and returns the new time. Time never runs backwards. Every living body
    /// heals and gets its breath back for the time that passed (body.rs).
    pub fn advance(&self, minutes: i64) -> Result<i64> {
        let t = self.now()? + minutes.max(0);
        self.set_now(t)?;
        self.recover(minutes)?;
        Ok(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_opening_starts_at_its_own_hour() {
        assert_eq!(opening_time("The evening tide drags the boats in as the market closes."), Some(18 * HOUR + 30));
        assert_eq!(opening_time("At first light the gulls are already screaming; by morning the quay is full."), Some(6 * HOUR));
        assert_eq!(opening_time("The cellar smells of brine."), None);
    }

    #[test]
    fn parts_of_day() {
        assert_eq!(part(6 * HOUR), DayPart::Dawn);
        assert_eq!(part(DAY + 22 * HOUR), DayPart::Night);
        assert_eq!(describe(DAY + 14 * HOUR + 5), "Day 2, 14:05");
    }

    #[test]
    fn clock_only_moves_forward() {
        let w = World::in_memory().unwrap();
        let start = w.now().unwrap();
        assert_eq!(w.advance(90).unwrap(), start + 90);
        assert_eq!(w.advance(-500).unwrap(), start + 90);
    }
}
