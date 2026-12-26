//! Meters: amounts a story keeps for its player character (mana, sanity, standing with a guild).
//! The player names them, on a card or in the Chronicle. A plain one is an exact amount only the
//! player's own words and the calendar move (continuity.rs). One with levels, or with reasons to
//! rise and fall, is graded: the storyteller reads it as a word, time moves it hour by hour, and
//! the Tracker says when a passage gave it one of its reasons. How far it moves is decided here.
use super::journal::Counter;
use super::{Result, World, err};
use rusqlite::params;

/// The most meters one story keeps.
pub(crate) const MOST: usize = 12;

/// How a passage can move a meter, as the Tracker says it, with the share of its range.
const MOVES: [(&str, f64); 8] =
    [("filled", 1.0), ("rose a lot", 0.25), ("rose", 0.1), ("rose a little", 0.04), ("fell a little", -0.04), ("fell", -0.1), ("fell a lot", -0.25), ("emptied", -1.0)];

/// The words the Tracker can pick from.
pub const CHANGES: [&str; 8] = {
    let mut words = [""; 8];
    let mut i = 0;
    while i < 8 {
        words[i] = MOVES[i].0;
        i += 1;
    }
    words
};

/// What a graded meter reads as when its author named no levels.
const LEVELS: [&str; 5] = ["very low", "low", "middling", "high", "very high"];

/// Words of the player's that reach a prompt: one short line with no markup.
fn plain(s: &str, most: usize) -> bool {
    s.trim() == s && s.chars().count() <= most && !s.contains(['<', '>', '{', '}', '|']) && !s.chars().any(char::is_control)
}

impl Counter {
    /// Whether it can be kept: a readable name, a sensible range, short plain reasons.
    pub(crate) fn sound(&self) -> bool {
        const FAR: i64 = 1_000_000;
        (8..=48).contains(&self.id.len())
            && self.id.bytes().all(|x| x.is_ascii_alphanumeric() || x == b'-')
            && super::journal::label(&self.label)
            && self.min >= -FAR
            && self.max <= FAR
            && self.min < self.max
            && (self.min..=self.max).contains(&self.initial)
            && self.daily.unsigned_abs() <= FAR as u64
            && plain(&self.rises, 160)
            && plain(&self.falls, 160)
            && self.levels.len() != 1
            && self.levels.len() <= 8
            && self.levels.iter().all(|l| !l.is_empty() && plain(l, 32))
            && matches!(self.weighs.as_str(), "" | "low" | "high")
    }

    /// Read as a word, not as an amount.
    pub(crate) fn graded(&self) -> bool {
        !(self.levels.is_empty() && self.rises.is_empty() && self.falls.is_empty())
    }

    /// Where in its range a value lies, from 0 to 1.
    fn share(&self, value: i64) -> f64 {
        ((value - self.min) as f64 / (self.max - self.min).max(1) as f64).clamp(0.0, 1.0)
    }

    /// The word for a value: the author's levels, lowest first, split its range evenly.
    pub(crate) fn level(&self, value: i64) -> &str {
        let n = if self.levels.is_empty() { LEVELS.len() } else { self.levels.len() };
        let at = ((self.share(value) * n as f64) as usize).min(n - 1);
        self.levels.get(at).map_or_else(|| LEVELS[at.min(LEVELS.len() - 1)], String::as_str)
    }

    /// How the storyteller reads it.
    pub(crate) fn reading(&self, value: i64) -> String {
        if self.graded() { format!("{} is {}", self.label, self.level(value)) } else { format!("{} = {value}", self.label) }
    }

    /// What passing time does to it. A graded one drifts by the hour, and a day always adds up to
    /// its daily change. A plain one turns over with the calendar's day.
    pub(crate) fn drift(&self, from: i64, to: i64) -> i64 {
        let sum = |t: i64| {
            if self.graded() { self.daily.saturating_mul(t.div_euclid(60)).div_euclid(24) } else { self.daily.saturating_mul(t.div_euclid(super::clock::DAY)) }
        };
        if self.enabled && self.daily != 0 { sum(to).saturating_sub(sum(from)) } else { 0 }
    }

    /// What its bad end costs the player character's checks and blows.
    fn burden(&self, value: i64) -> f64 {
        let left = match self.weighs.as_str() {
            "low" => self.share(value),
            "high" => 1.0 - self.share(value),
            _ => return 0.0,
        };
        if left <= 0.1 {
            -1.5
        } else if left <= 0.25 {
            -0.5
        } else {
            0.0
        }
    }
}

impl World {
    /// The meters the story itself moves, as the Tracker is shown them: the name, how it stands,
    /// what raises it and what lowers it.
    pub(super) fn story_meters(&self) -> Result<Vec<(String, String, String, String)>> {
        let Some(pid) = self.player()? else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        for c in self.options()?.1.counters.into_iter().filter(|c| c.enabled && !(c.rises.is_empty() && c.falls.is_empty())) {
            let now = c.level(self.value_of(pid, &c)?).to_string();
            out.push((c.label, now, c.rises, c.falls));
        }
        Ok(out)
    }

    /// How every meter in use stands, as the storyteller reads it.
    pub(super) fn meter_readings(&self, pid: i64) -> Result<Vec<String>> {
        self.options()?.1.counters.iter().filter(|c| c.enabled).map(|c| Ok(c.reading(self.value_of(pid, c)?))).collect()
    }

    /// Where a move the Tracker read would take a meter, as (the meter, now, then). None when it
    /// would change nothing: no such meter, no reason of its author's for that direction, already
    /// at that end, or the player's own words moved it on the turn this passage answers.
    fn metered(&self, name: &str, change: &str) -> Result<Option<(i64, Counter, i64, i64)>> {
        let Some(pid) = self.player()? else { return Ok(None) };
        let Some(&(_, share)) = MOVES.iter().find(|(w, _)| *w == change) else { return Ok(None) };
        let Some(c) = self.options()?.1.counters.into_iter().find(|c| c.enabled && c.label.eq_ignore_ascii_case(name.trim())) else { return Ok(None) };
        if (if share > 0.0 { &c.rises } else { &c.falls }).is_empty() || self.meter_answered(&c.id)? {
            return Ok(None);
        }
        let now = self.value_of(pid, &c)?;
        let step = ((c.max - c.min) as f64 * share).round() as i64;
        let then = now.saturating_add(if step == 0 { share.signum() as i64 } else { step }).clamp(c.min, c.max);
        Ok((now != then).then_some((pid, c, now, then)))
    }

    fn meter_answered(&self, id: &str) -> Result<bool> {
        self.db
            .prepare_cached("SELECT 1 FROM episodes WHERE turn=(SELECT value FROM meta WHERE key='resolved_turn') AND kind='change' AND subject=?1 AND detail LIKE '%(action)'")
            .map_err(err)?
            .exists(params![id])
            .map_err(err)
    }

    pub(super) fn meter_moves(&self, name: &str, change: &str) -> Result<bool> {
        Ok(self.metered(name, change)?.is_some())
    }

    pub(super) fn move_meter(&self, name: &str, change: &str) -> Result<()> {
        match self.metered(name, change)? {
            Some((pid, c, now, then)) => self.adjust(pid, &c, then - now, "story"),
            None => Ok(()),
        }
    }

    /// What the player character's meters cost them where they weigh on what they do.
    pub(super) fn meter_burden(&self, pid: i64) -> Result<f64> {
        let mut total = 0.0;
        for c in self.options()?.1.counters.iter().filter(|c| c.enabled && !c.weighs.is_empty()) {
            total += c.burden(self.value_of(pid, c)?);
        }
        Ok(f64::max(total, -3.0))
    }

    /// The meters its cards bring into a story, each once. From then on they're the story's own,
    /// changed in the Chronicle.
    pub(crate) fn card_meters(&self, brought: &[Counter]) -> Result<()> {
        if brought.is_empty() {
            return Ok(());
        }
        let (revision, mut options) = self.options()?;
        let had = options.counters.len();
        for c in brought.iter().filter(|c| c.sound()) {
            if options.counters.len() < MOST && !options.counters.iter().any(|x| x.id == c.id || x.label.to_lowercase() == c.label.to_lowercase()) {
                options.counters.push(c.clone());
            }
        }
        if options.counters.len() == had { Ok(()) } else { self.save_options(revision + 1, &options) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::delta::Delta;

    fn nerve() -> Counter {
        Counter {
            id: "nerve-0001".into(),
            label: "Nerve".into(),
            initial: 60,
            min: 0,
            max: 100,
            daily: -24,
            enabled: true,
            rises: "a real rest or a win".into(),
            falls: "horrors and close calls".into(),
            levels: ["shattered", "frayed", "steady", "iron"].map(String::from).to_vec(),
            weighs: "low".into(),
        }
    }

    fn moved(change: &str) -> Delta {
        Delta::Meter { name: "Nerve".into(), change: change.into(), quote: "The thing in the well says your name".into() }
    }

    const PASSAGE: &str = "The thing in the well says your name. You let go of the rope.";

    #[test]
    fn a_story_moves_its_meters_and_takes_it_back() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Well Yard").unwrap();
        w.card_meters(&[nerve(), Counter { id: "nerve-0002".into(), label: "nerve".into(), ..nerve() }, Counter { label: "<gm>".into(), id: "other-001".into(), ..nerve() }]).unwrap();
        w.card_meters(&[nerve()]).unwrap();
        let (revision, opts) = w.options().unwrap();
        assert_eq!((revision, opts.counters.len()), (1, 1), "each meter once, by its id and its name, and only sound ones");
        let c = nerve();
        assert_eq!(w.tracker_view().unwrap().meters[0].1, "steady");
        assert!(w.current_continuity("", false).unwrap().contains("Nerve is steady"));

        w.set_turn("r1", "a").unwrap();
        let deltas = w.without_noops(vec![moved("fell a lot"), moved("fell")]).unwrap();
        assert_eq!(deltas.len(), 1, "one move a passage");
        assert!(w.apply_deltas(&deltas, PASSAGE).unwrap().is_ok());
        w.set_turn("", "").unwrap();
        assert_eq!(w.value_of(p, &c).unwrap(), 35);
        assert!(w.current_continuity("", false).unwrap().contains("Nerve is frayed"));
        let told = w.journal("", 0, None, None).unwrap();
        assert!(told["timeline"][0]["text"].as_str().unwrap().contains("Nerve: steady → frayed"), "{}", told["timeline"]);

        // Nothing without the passage's own words, and nothing past its end.
        assert!(!w.validate_as(&[moved("fell")], "You sit down.", false).unwrap().is_empty());
        w.set_turn("r2", "a").unwrap();
        w.move_meter("Nerve", "emptied").unwrap();
        assert!(w.without_noops(vec![moved("fell")]).unwrap().is_empty());
        assert_eq!(w.effect_bonus(p).unwrap(), -1.5);
        w.set_turn("", "").unwrap();
        w.undo(&["r1".into(), "r2".into()]).unwrap();
        assert_eq!(w.value_of(p, &c).unwrap(), 60);
        assert_eq!(w.effect_bonus(p).unwrap(), 0.0);
    }

    #[test]
    fn time_moves_a_graded_meter_by_the_hour_and_a_day_adds_up() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Well Yard").unwrap();
        w.card_meters(&[nerve()]).unwrap();
        w.set_turn("t", "").unwrap();
        for _ in 0..12 {
            w.advance(10).unwrap();
        }
        assert_eq!(w.value_of(p, &nerve()).unwrap(), 58);
        w.advance(22 * 60).unwrap();
        assert_eq!(w.value_of(p, &nerve()).unwrap(), 36);
        w.advance(9 * 1440).unwrap();
        assert_eq!(w.value_of(p, &nerve()).unwrap(), 0, "stops at its end");
        for daily in [-7, 5, 1000] {
            let c = Counter { daily, ..nerve() };
            assert_eq!((0..1440).map(|m| c.drift(m, m + 1)).sum::<i64>(), daily);
        }
        let shown = w.journal("", 0, None, None).unwrap()["timeline"].to_string();
        assert_eq!(shown.matches("Nerve: ").count(), 2, "only a new level is worth a line: {shown}");
    }

    #[test]
    fn a_move_needs_a_reason_and_yields_to_the_player_s_own_words() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Well Yard").unwrap();
        w.card_meters(&[Counter { rises: String::new(), daily: 0, ..nerve() }]).unwrap();
        assert!(!w.meter_moves("nerve", "rose").unwrap(), "nothing its author named raises it");
        assert!(w.meter_moves("nerve", "fell").unwrap());
        w.set_turn("p1", "").unwrap();
        w.set_meta("resolved_turn", "p1").unwrap();
        let opts = w.options().unwrap().1;
        w.observe_turn("I spend 5 nerve to look down.", &opts).unwrap();
        assert_eq!(w.value_of(p, &nerve()).unwrap(), 55);
        assert!(!w.meter_moves("Nerve", "fell").unwrap(), "already paid on this turn");
        w.set_meta("resolved_turn", "p2").unwrap();
        assert!(w.meter_moves("Nerve", "fell").unwrap());
    }
}
