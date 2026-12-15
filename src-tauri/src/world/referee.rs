//! The referee: a true randomizer that doesn't care about the player.
//!
//! The AI never decides whether something works. The interpreter says what the player is
//! trying, Rust works out the odds from the world state, and the referee rolls. Long odds stay
//! long: leather armor against a dragon is a fraction of a percent, and only real advantages
//! (surprise, terrain, things that actually exist in the room) move the numbers.
//!
//! Every roll is stored under the turn, so rerolling the narrator's prose never rerolls dice.

use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha20Rng;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{err, Result, World};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Degree {
    CriticalFailure,
    Failure,
    /// Works, at a cost.
    Partial,
    Success,
    CriticalSuccess,
}

impl Degree {
    pub fn succeeded(self) -> bool {
        matches!(self, Degree::Partial | Degree::Success | Degree::CriticalSuccess)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Degree::CriticalFailure => "critical_failure",
            Degree::Failure => "failure",
            Degree::Partial => "partial",
            Degree::Success => "success",
            Degree::CriticalSuccess => "critical_success",
        }
    }

    pub fn parse(s: &str) -> Degree {
        match s {
            "critical_failure" => Degree::CriticalFailure,
            "partial" => Degree::Partial,
            "success" => Degree::Success,
            "critical_success" => Degree::CriticalSuccess,
            _ => Degree::Failure,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Check {
    pub chance: f64,
    pub roll: f64,
    pub degree: Degree,
}

/// How rare a random event is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
    Epic,
    Legendary,
}

impl Rarity {
    pub const ALL: [Rarity; 5] = [Rarity::Common, Rarity::Uncommon, Rarity::Rare, Rarity::Epic, Rarity::Legendary];

    /// Relative odds. Legendary is about 1 in 700 events.
    pub fn weight(self) -> f64 {
        match self {
            Rarity::Common => 1.0,
            Rarity::Uncommon => 0.35,
            Rarity::Rare => 0.08,
            Rarity::Epic => 0.015,
            Rarity::Legendary => 0.002,
        }
    }

    /// How much tougher than the area a threat of this rarity can be.
    pub fn threat_bonus(self) -> i32 {
        match self {
            Rarity::Common => 0,
            Rarity::Uncommon => 1,
            Rarity::Rare => 2,
            Rarity::Epic => 3,
            Rarity::Legendary => 5,
        }
    }
}

/// Odds that `ability` beats `difficulty`. Even match is 50%, every 3 points is roughly 2.7x
/// the odds either way. Never fully certain, never fully impossible.
pub fn chance(ability: f64, difficulty: f64) -> f64 {
    logistic((ability - difficulty) / 3.0).clamp(0.0005, 0.9995)
}

fn logistic(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

/// How much of the failure space counts as "works, at a cost". Shrinks with the odds, so a
/// hopeless attempt doesn't sneak through as a partial success.
pub fn partial_band(chance: f64) -> f64 {
    (1.0 - chance) * 0.25 * (2.0 * chance).min(1.0)
}

/// Turns a roll against a chance into a degree of success.
pub fn degree(chance: f64, roll: f64) -> Degree {
    if roll < chance * 0.1 {
        Degree::CriticalSuccess
    } else if roll < chance {
        Degree::Success
    } else if roll < chance + partial_band(chance) {
        Degree::Partial
    } else if roll >= 1.0 - (1.0 - chance) * 0.08 {
        Degree::CriticalFailure
    } else {
        Degree::Failure
    }
}

/* Combat */

/// Everything that decides how dangerous a side of a fight is.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Fighter {
    /// 1 (village kid) .. 10 (ancient dragon)
    pub tier: i32,
    /// Weapon and armor tiers combined.
    pub gear: i32,
    /// 0 healthy .. 100 near death.
    pub wounds: i32,
    /// Group size. Numbers matter, with diminishing returns.
    pub count: i32,
    /// Real advantages only: surprise, high ground, a trap they walked into. Rust adds these
    /// after checking they exist in the world.
    pub advantage: i32,
}

/// The most one blow takes between fighters within half again of each other's power: a heavy
/// hit, never a fresh fighter's whole life.
pub const EVEN_BLOW: i32 = 40;

impl Fighter {
    pub fn power(&self) -> f64 {
        let count = self.count.max(1) as f64;
        (self.tier as f64 * 10.0 + self.gear as f64 * 3.0 + self.advantage as f64 + 10.0 * count.log2()
            - self.wounds as f64 * 0.2)
            .max(1.0)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Exchange {
    pub check: Check,
    /// Health lost by each side this exchange (hidden numbers).
    pub harm_to_attacker: i32,
    pub harm_to_defender: i32,
}

pub struct Referee {
    rng: ChaCha20Rng,
    /// Nothing happens by chance: for a trip the player's word decided (ai/nudge.rs).
    untroubled: bool,
}

impl Default for Referee {
    fn default() -> Self {
        Self::new()
    }
}

impl Referee {
    /// Seeded from the OS, so nobody (including the AI) can predict it.
    pub fn new() -> Self {
        Referee { rng: ChaCha20Rng::from_entropy(), untroubled: false }
    }

    /// Repeatable rolls for tests.
    pub fn seeded(seed: u64) -> Self {
        Referee { rng: ChaCha20Rng::seed_from_u64(seed), untroubled: false }
    }

    /// A referee for whom nothing `happens`: the road stays quiet. Rolls of skill aren't its to
    /// make, so only use it where nothing is rolled but chance (a calm journey).
    pub fn untroubled() -> Self {
        Referee { rng: ChaCha20Rng::from_entropy(), untroubled: true }
    }

    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f64 {
        self.rng.r#gen::<f64>()
    }

    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        self.rng.gen_range(lo..=hi)
    }

    /// True with probability `p`.
    pub fn happens(&mut self, p: f64) -> bool {
        !self.untroubled && self.unit() < p.clamp(0.0, 1.0)
    }

    /// A multiplier near 1.0, e.g. spread 0.2 gives 0.8..1.2 (most often near 1.0).
    pub fn variance(&mut self, spread: f64) -> f64 {
        1.0 + (self.unit() - self.unit()) * spread
    }

    pub fn check(&mut self, ability: f64, difficulty: f64) -> Check {
        let p = chance(ability, difficulty);
        let roll = self.unit();
        Check { chance: p, roll, degree: degree(p, roll) }
    }

    /// Picks one entry by weight.
    pub fn pick<'a, T>(&mut self, items: &'a [(f64, T)]) -> Option<&'a T> {
        let total: f64 = items.iter().map(|(w, _)| w.max(0.0)).sum();
        if total <= 0.0 {
            return None;
        }
        let mut r = self.unit() * total;
        for (w, t) in items {
            r -= w.max(0.0);
            if r < 0.0 {
                return Some(t);
            }
        }
        items.last().map(|(_, t)| t)
    }

    pub fn rarity(&mut self) -> Rarity {
        let table = Rarity::ALL.map(|r| (r.weight(), r));
        *self.pick(&table).unwrap_or(&Rarity::Common)
    }

    /// One exchange of a fight. Huge power gaps are close to hopeless, and a single hit from
    /// something far stronger can kill outright.
    pub fn exchange(&mut self, attacker: &Fighter, defender: &Fighter) -> Exchange {
        let (pa, pd) = (attacker.power(), defender.power());
        let p = logistic((pa - pd) / 6.0).clamp(0.0001, 0.9999);
        let roll = self.unit();
        let check = Check { chance: p, roll, degree: degree(p, roll) };
        let hit = |from: f64, to: f64, mult: f64, v: f64| -> i32 { (25.0 * (from / to).clamp(0.05, 8.0) * mult * v).round() as i32 };
        let v = self.variance(0.3);
        let (to_def, to_att) = match check.degree {
            Degree::CriticalSuccess => (hit(pa, pd, 2.0, v), 0),
            Degree::Success => (hit(pa, pd, 1.0, v), 0),
            Degree::Partial => (hit(pa, pd, 0.5, v), hit(pd, pa, 0.5, v)),
            Degree::Failure => (0, hit(pd, pa, 1.0, v)),
            Degree::CriticalFailure => (0, hit(pd, pa, 2.0, v)),
        };
        // Between near equals no single blow takes more than a hard hit's worth: a dockside
        // brawler's best swing once killed a healthy hero of the same strength outright
        // (playtest 3). Someone far stronger still can: a dragon's hit kills most of the time.
        let cap = |from: f64, to: f64, h: i32| if from <= to * 1.5 { h.min(EVEN_BLOW) } else { h };
        let (to_def, to_att) = (cap(pa, pd, to_def), cap(pd, pa, to_att));
        Exchange { check, harm_to_attacker: to_att, harm_to_defender: to_def }
    }
}

/// The word the narrator gets instead of a health number.
pub fn condition(health: i32, alive: bool) -> &'static str {
    if !alive || health <= 0 {
        return "dead";
    }
    match health {
        90.. => "unhurt",
        70..=89 => "bruised",
        45..=69 => "wounded",
        20..=44 => "badly wounded",
        5..=19 => "barely standing",
        _ => "dying",
    }
}

impl World {
    /// A check that happens once per turn per key. Resolving the same turn again (a reroll of the
    /// prose) gets the stored result back instead of new dice.
    pub fn check_once(&self, referee: &mut Referee, key: &str, ability: f64, difficulty: f64) -> Result<Check> {
        if let Some(c) = self.stored_roll(key)? {
            return Ok(c);
        }
        let c = referee.check(ability, difficulty);
        self.store_roll(key, &c)?;
        Ok(c)
    }

    /// A yes or no event with a fixed chance, once per turn per key.
    pub fn happens_once(&self, referee: &mut Referee, key: &str, p: f64) -> Result<bool> {
        if let Some(c) = self.stored_roll(key)? {
            return Ok(c.degree.succeeded());
        }
        let roll = referee.unit();
        let c = Check { chance: p, roll, degree: if roll < p { Degree::Success } else { Degree::Failure } };
        self.store_roll(key, &c)?;
        Ok(c.degree.succeeded())
    }

    pub fn stored_roll(&self, key: &str) -> Result<Option<Check>> {
        self.db
            .query_row("SELECT chance, roll, degree FROM rolls WHERE turn = ?1 AND key = ?2", params![self.turn, key], |r| {
                Ok(Check { chance: r.get(0)?, roll: r.get(1)?, degree: Degree::parse(&r.get::<_, String>(2)?) })
            })
            .optional()
            .map_err(err)
    }

    fn store_roll(&self, key: &str, c: &Check) -> Result<()> {
        self.db
            .execute(
                "INSERT OR REPLACE INTO rolls (turn, key, at, chance, roll, degree) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![self.turn, key, self.now()?, c.chance, c.roll, c.degree.as_str()],
            )
            .map(|_| ())
            .map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_untroubled_road_stays_quiet() {
        let mut r = Referee::untroubled();
        assert!((0..100).all(|_| !r.happens(1.0)), "nothing happens by chance");
        assert!(Referee::seeded(1).happens(1.0));
    }

    #[test]
    fn odds_curve() {
        assert!((chance(10.0, 10.0) - 0.5).abs() < 1e-9);
        assert!(chance(16.0, 10.0) > 0.85);
        assert!(chance(0.0, 30.0) <= 0.001);
    }

    #[test]
    fn checks_land_near_their_odds() {
        let mut r = Referee::seeded(7);
        let n = 20_000;
        let wins = (0..n).filter(|_| r.check(12.0, 10.0).degree.succeeded()).count() as f64 / n as f64;
        // base success plus the partial band
        let p = chance(12.0, 10.0);
        let expected = p + partial_band(p);
        assert!((wins - expected).abs() < 0.02, "wins {wins} expected {expected}");
    }

    #[test]
    fn leather_armor_vs_dragon_is_hopeless() {
        let mut r = Referee::seeded(1);
        let courier = Fighter { tier: 1, gear: 1, count: 1, ..Default::default() };
        let dragon = Fighter { tier: 9, gear: 3, count: 1, ..Default::default() };
        let mut wins = 0;
        let mut one_hit_kills = 0;
        for _ in 0..10_000 {
            let e = r.exchange(&courier, &dragon);
            if e.check.degree.succeeded() {
                wins += 1;
            }
            if e.harm_to_attacker >= 100 {
                one_hit_kills += 1;
            }
        }
        assert!(wins < 30, "courier landed {wins} of 10000");
        assert!(one_hit_kills > 5000, "dragon should kill in one hit most of the time");
    }

    #[test]
    fn surprise_and_numbers_matter() {
        let bandit = Fighter { tier: 3, gear: 2, count: 1, ..Default::default() };
        let gang = Fighter { count: 6, ..bandit };
        let ambusher = Fighter { advantage: 15, ..bandit };
        assert!(gang.power() > bandit.power() + 20.0);
        assert!(ambusher.power() > bandit.power());
    }

    #[test]
    fn rarity_is_rare() {
        let mut r = Referee::seeded(3);
        let n = 100_000;
        let legendary = (0..n).filter(|_| r.rarity() == Rarity::Legendary).count();
        assert!(legendary > 50 && legendary < 300, "legendary {legendary}");
    }

    #[test]
    fn rerolled_turn_keeps_its_dice() {
        let mut w = World::in_memory().unwrap();
        w.turn = "t1".into();
        let mut r = Referee::new();
        let a = w.check_once(&mut r, "lockpick", 8.0, 10.0).unwrap();
        for _ in 0..20 {
            let b = w.check_once(&mut r, "lockpick", 8.0, 10.0).unwrap();
            assert_eq!(a.roll, b.roll);
        }
        w.turn = "t2".into();
        let c = w.check_once(&mut r, "lockpick", 8.0, 10.0).unwrap();
        assert_ne!(a.roll, c.roll);
    }

    #[test]
    fn no_one_blow_kills_between_equals() {
        let mut r = Referee::seeded(7);
        let a = Fighter { tier: 2, gear: 2, ..Default::default() };
        let dragon = Fighter { tier: 10, gear: 4, ..Default::default() };
        let mut worst = 0;
        let mut dragon_worst = 0;
        for _ in 0..2000 {
            worst = worst.max(r.exchange(&a, &a).harm_to_defender);
            dragon_worst = dragon_worst.max(r.exchange(&dragon, &a).harm_to_defender);
        }
        assert!(worst <= EVEN_BLOW, "{worst}");
        assert!(dragon_worst >= 100, "something far stronger still kills outright");
    }
}
