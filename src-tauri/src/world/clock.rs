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
    pub fn now(&self) -> Result<i64> {
        Ok(self.meta("clock")?.and_then(|v| v.parse().ok()).unwrap_or(8 * HOUR))
    }

    pub fn set_now(&self, minute: i64) -> Result<()> {
        self.set_meta("clock", &minute.to_string())
    }

    /// Moves time forward and returns the new time. Time never runs backwards.
    pub fn advance(&self, minutes: i64) -> Result<i64> {
        let t = self.now()? + minutes.max(0);
        self.set_now(t)?;
        Ok(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
