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
    let mut t = super::words::normalize(text);
    // "The eveing bell": a letter left out of one of the long ones.
    for (word, _) in WORDS.iter().filter(|(w, _)| w.len() >= 7 && !w.contains(' ')) {
        for i in 1..word.len() {
            t = t.replace(&format!(" {}{} ", &word[..i], &word[i + 1..]), &format!(" {word} "));
        }
    }
    WORDS.iter().filter_map(|(w, at)| super::words::positions(&t, w).into_iter().min().map(|p| (p, *at))).min_by_key(|(p, _)| *p).map(|(_, at)| at)
}

/// How far a player's turn jumps the story ahead, when it says so itself: "Time skip 8 hours
/// later", "Two days later, ...", "The next morning ...", "Later that night ...". Rust reads it
/// (no AI guesses it), from the words outside quotes, and only from the opening of the turn or
/// after an explicit "time skip", so a line like "I'll be back in two hours" never moves the
/// clock. Twice the friend's player wrote "Time skip 8 hours later" and the story's clock didn't
/// move at all (friend's logs, Dec 2026). Minutes from `now`, at most a year.
pub fn skip_ahead(text: &str, now: i64) -> Option<i64> {
    if super::speech::is_ooc(text) {
        return None;
    }
    let t = super::words::normalize(&super::speech::without(text));
    let words: Vec<&str> = t.split_whitespace().collect();
    let marked = ["time skip", "timeskip", "time jump", "skip ahead", "fast forward", "fastforward", "skip forward"].iter().any(|m| t.contains(&format!(" {m} ")));
    // Where a skip can be read from: anywhere after an explicit mark, else the first few words.
    let from = if marked { words.len() } else { words.len().min(8) };
    let head = &words[..from];
    let unit = |w: &str| -> Option<i64> {
        match w.trim_end_matches('s') {
            "minute" | "min" => Some(1),
            "hour" | "hr" => Some(HOUR),
            "day" => Some(DAY),
            "week" => Some(WEEK),
            "fortnight" => Some(2 * WEEK),
            "month" => Some(30 * DAY),
            "year" => Some(365 * DAY),
            _ => None,
        }
    };
    // "8 hours later", "two days later", "a couple of weeks later", "half an hour later";
    // after an explicit mark, the amount alone ("time skip, 3 hours"). Hours or days with no
    // number are a few of them.
    let said = super::amounts::tokens(&super::speech::without(text));
    let near = if marked { said.len() } else { said.len().min(8) };
    for i in 0..near {
        let Some(l) = super::amounts::length(&said, i, &unit) else { continue };
        let later = said.get(l.end).is_some_and(|w| matches!(w.as_str(), "later" | "pass" | "passed" | "go" | "goes" | "went" | "after" | "afterward" | "afterwards"));
        if !later && !marked {
            continue;
        }
        let n = if !l.counted && later && said[i].ends_with('s') { 3.0 } else { 1.0 };
        return Some(((l.minutes * n).round() as i64).clamp(1, 365 * DAY));
    }
    // Parts of the day and the next one: to the next time it is that.
    let next = |at: i64| -> i64 {
        let today = now - now.rem_euclid(DAY);
        let mut t = today + at;
        while t <= now {
            t += DAY;
        }
        t - now
    };
    let has = |p: &str| -> bool {
        let pw: Vec<&str> = p.split(' ').collect();
        head.windows(pw.len()).any(|w| w == pw.as_slice())
    };
    let transition = marked || matches!(head, ["next" | "following", ..] | ["the", "next" | "following", ..] | ["the", "morning", "after", ..]);
    if transition && (has("next morning") || has("following morning") || has("next day") || has("following day") || has("the morning after")) {
        return Some(next(8 * HOUR));
    }
    for (p, at) in [("that evening", 18 * HOUR + 30), ("that night", 21 * HOUR + 30), ("later that day", now.rem_euclid(DAY) + 3 * HOUR), ("that afternoon", 15 * HOUR)] {
        if has(p) && (marked || head.first().is_some_and(|w| matches!(*w, "later" | "that"))) {
            return Some(next(at.min(DAY - 1)));
        }
    }
    None
}

/// A stretch of time in words: "45 minutes", "8 hours", "2 days".
pub fn span(minutes: i64) -> String {
    let (n, unit) = if minutes >= 2 * DAY && minutes % DAY == 0 || minutes >= 3 * DAY {
        ((minutes + DAY / 2) / DAY, "day")
    } else if minutes >= HOUR {
        ((minutes + HOUR / 2) / HOUR, "hour")
    } else {
        (minutes, "minute")
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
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
        let tx = self.tx()?;
        let t = self.now()? + minutes.max(0);
        self.set_now(t)?;
        self.recover(minutes)?;
        self.advance_calendar(t - minutes.max(0), t)?;
        tx.commit().map_err(super::err)?;
        Ok(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_committed_transitions_skip_time() {
        for text in ["OOC: What happens the next day?", "I plan for the next morning.", "I will leave the next day.", "I say \"Two days later.\""] {
            assert_eq!(skip_ahead(text, 480), None, "{text}");
        }
        for text in ["The next morning I leave.", "Next day, the door opens."] {
            assert_eq!(skip_ahead(text, 480), Some(DAY));
        }
        assert_eq!(skip_ahead("Two days later, I leave.", 480), Some(2 * DAY));
        // The whole number and every part of the length.
        for (text, minutes) in [
            ("Thirty minutes later, I leave.", 30),
            ("Forty-five minutes later, I leave.", 45),
            ("An hour and a half later, I leave.", 90),
            ("Two hours and ten minutes later, I leave.", 130),
            ("Time skip 2.5 hours.", 150),
            ("Half an hour later, I leave.", 30),
            ("Hours later, I wake.", 3 * HOUR),
            ("Several weeks later, I return.", 4 * WEEK),
        ] {
            assert_eq!(skip_ahead(text, 480), Some(minutes), "{text}");
        }
    }

    #[test]
    fn an_opening_starts_at_its_own_hour() {
        assert_eq!(opening_time("The evening tide drags the boats in as the market closes."), Some(18 * HOUR + 30));
        assert_eq!(opening_time("At first light the gulls are already screaming; by morning the quay is full."), Some(6 * HOUR));
        assert_eq!(opening_time("The cellar smells of brine."), None);
        assert_eq!(opening_time("They sit together over the eveing paper."), Some(18 * HOUR + 30));
        assert_eq!(opening_time("In the mourning hall nobody speaks, even now."), None);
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
