//! Growth: people get better at what they actually do. No levels, no experience points on
//! screen: every skill has a hidden rank, shown only as a word (untrained, novice, practiced,
//! skilled, expert, master), and hidden practice toward the next.
//!
//! - **Field practice.** A skill grows from being used when it matters: a check with real odds
//!   teaches the most, a sure thing teaches nothing, a hopeless one little. Danger (enemies at
//!   hand) teaches more. A day only holds so much learning per skill, so grinding doesn't work.
//! - **Training.** Time spent practicing, alone or with a teacher. A teacher better than you
//!   speeds it up a lot, but you can't train past your teacher, and alone you can't train past
//!   skilled: expert and master only come from the field.
//! - **Tier** (raw capability, 1 to 10) grows slowly from hardship: surviving real fights against
//!   foes as strong or stronger, and coming back from the brink. Mortals top out at 8.
//! - **Mood**: how the player character feels, only ever as the player wrote it (the interpreter
//!   reads it from their actions, never invents it). It fades back to steady after a few hours of
//!   story time unless the player shows it again. Magic draws on it (resolve.rs).

use rusqlite::{params, OptionalExtension};

use super::clock::DAY;
use super::{err, Result, World};

pub const RANKS: [&str; 6] = ["untrained", "novice", "practiced", "skilled", "expert", "master"];
/// What each rank adds to a check (ability is tier x 3, so master is worth two tiers).
const BONUS: [f64; 6] = [-1.5, 0.0, 1.5, 3.0, 4.5, 6.0];
/// Skills nobody has without learning them. Everything else, everyone does a little.
const SPECIALIZED: [&str; 7] = ["lockpicking", "medicine", "sailing", "riding", "magic", "sleight of hand", "archery"];
/// Practice from using a skill in the field, per skill per story day.
const FIELD_PER_DAY: f64 = 3.0;
/// Practice from training, per skill per story day.
const TRAINING_PER_DAY: f64 = 6.0;
/// Highest rank training alone can reach.
pub const SELF_TAUGHT_MAX: i32 = 3;
const MORTAL_TIER_MAX: i32 = 8;

/// The moods the interpreter may report, plus "steady" when nothing in particular shows.
pub const MOODS: [&str; 12] = ["steady", "calm", "focused", "determined", "joyful", "hopeful", "afraid", "shaken", "furious", "grieving", "desperate", "protective"];
/// Words that show each mood: the feeling named, or the body showing it. A mood the interpreter
/// reports only counts when the player's own words carry one of these (mood_shown), because a
/// mood that isn't really there can make magic surge or turn wild. Matched at the start of a
/// word, so "furious" also covers "furiously"; a cue with a space in it is matched as written
/// (a trailing space ends the word there). A missed mood only means steady; a false one
/// changes what happens, so these lean toward missing.
const MOOD_WORDS: [(&str, &[&str]); 11] = [
    ("calm", &["calm", "serene", "composed", "unhurried", "relax", "at ease", "deep breath", "steady my", "collect myself"]),
    ("focused", &["focus", "concentrat", "intently", "single-minded", "all my attention", "zero in on", "narrow my eyes"]),
    ("determined", &["determin", "resolve", "resolute", "won't give up", "will not give up", "refuse to give up", "no matter what", "grit my teeth", "set my jaw", "steel myself", "stubborn"]),
    ("joyful", &["joy", "happy", "happi", "delight", "laugh", " grin ", " grins", "grinning", "beaming", "giddy", "elated", "thrilled", "glee", "overjoy", "cheerful"]),
    ("hopeful", &[" hope ", " hopes ", "hopeful", "hoping", "optimis", "maybe this time", "eager"]),
    ("afraid", &["afraid", " fear ", " fears ", "fearful", "scared", "terrif", "frighten", "panic", "dread", "trembl", "nervous", "anxious", "terror", "heart pounding", "heart racing"]),
    ("shaken", &["shaken", "rattled", "stunned", "reeling", "unsteady", "dazed", " numb ", "numbly", "shaky", "trembl", "can't stop shaking"]),
    ("furious", &["furious", "fury", " rage ", "raging", "enrag", "angry", "anger", "angri", "livid", "seeth", "incens", "wrath", " hate ", "hatred", "snarl", "fuming", "outraged"]),
    ("grieving", &["griev", "grief", "mourn", " sob ", " sobs", "sobbing", "weep", "in tears", "tearful", "crying", "heartbroken", "sorrow", "bereft"]),
    ("desperate", &["desperat", "frantic", "plead", "begging", " beg ", "last chance", "nothing left", "please , please"]),
    ("protective", &["protect", "keep her safe", "keep him safe", "keep them safe", "keep you safe", "shield her", "shield him", "shield them", "get behind me", "stay back"]),
];

/// Whether the player's own words show this mood. "none" and unknown moods never do.
pub fn mood_shown(text: &str, mood: &str) -> bool {
    let Some((_, cues)) = MOOD_WORDS.iter().find(|(m, _)| *m == mood) else { return false };
    // Words separated by single spaces, apostrophes kept and commas standing on their own.
    let t = text.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'").replace(',', " , ");
    let t: String = t.chars().map(|c| if c.is_alphanumeric() || c == '\'' || c == ',' { c } else { ' ' }).collect();
    let t = format!(" {} ", t.split_whitespace().collect::<Vec<_>>().join(" "));
    cues.iter().any(|cue| if cue.contains(' ') { t.contains(cue) } else { t.contains(&format!(" {cue}")) })
}

/// Moods strong enough to make magic wild.
pub const INTENSE: [&str; 5] = ["afraid", "furious", "grieving", "desperate", "shaken"];
/// How long a mood lasts without the player showing it again.
const MOOD_MINUTES: i64 = 180;

/// A mood as the feeling itself, for outcome lines ("fury feeding it").
pub fn mood_noun(mood: &str) -> &'static str {
    match mood {
        "calm" => "calm",
        "focused" => "focus",
        "determined" => "determination",
        "joyful" => "joy",
        "hopeful" => "hope",
        "afraid" => "fear",
        "shaken" => "unease",
        "furious" => "fury",
        "grieving" => "grief",
        "desperate" => "desperation",
        "protective" => "the need to protect",
        _ => "steadiness",
    }
}

pub fn rank_bonus(rank: i32) -> f64 {
    BONUS[rank.clamp(0, 5) as usize]
}

pub fn rank_word(rank: i32) -> &'static str {
    RANKS[rank.clamp(0, 5) as usize]
}

/// Practice needed to go from `rank` to the next one: each rank takes twice the last.
pub fn needed(rank: i32) -> f64 {
    12.0 * 2f64.powi(rank.clamp(0, 5))
}

/// How much a check teaches, from its odds of success: real odds teach, sure things don't.
pub fn lesson(chance: f64) -> f64 {
    match chance {
        c if c >= 0.92 => 0.0,
        c if c >= 0.75 => 0.4,
        c if c >= 0.25 => 1.0,
        c if c >= 0.08 => 0.7,
        _ => 0.2,
    }
}

/// The skill a training session is about, from the player's words.
pub fn skill_named(words: &str) -> Option<&'static str> {
    const WORDS: [(&str, &str); 40] = [
        ("sword", "melee"), ("blade", "melee"), ("spear", "melee"), ("axe", "melee"), ("fencing", "melee"), ("melee", "melee"), ("fist", "melee"), ("martial", "melee"),
        ("bow", "archery"), ("archery", "archery"), ("arrow", "archery"), ("aim", "archery"),
        ("climb", "athletics"), ("run", "athletics"), ("strength", "athletics"), ("athletic*", "athletics"),
        ("acrobat*", "acrobatics"), ("tumbl*", "acrobatics"), ("balance", "acrobatics"),
        ("stealth", "stealth"), ("sneak", "stealth"),
        ("lockpick*", "lockpicking"), ("pickpocket", "sleight of hand"), ("sleight", "sleight of hand"),
        ("medicine", "medicine"), ("heal", "medicine"), ("herb*", "medicine"),
        ("track", "survival"), ("hunt", "survival"), ("survival", "survival"),
        ("ride", "riding"), ("riding", "riding"), ("horse", "riding"), ("sail", "sailing"), ("swim", "swimming"),
        ("magic", "magic"), ("spell", "magic"), ("mana", "magic"),
        ("persua*", "persuasion"), ("craft", "crafting"),
    ];
    WORDS.iter().find(|(k, _)| super::words::mentions(words, k)).map(|(_, s)| *s)
}

/// How a skill is kept: a skill, or an ability by its id ("ability:12").
pub fn ability_skill(ability: i64) -> String {
    format!("ability:{ability}")
}

impl World {
    /// Someone's rank in a skill. Without a record: novice in what everyone does a little,
    /// untrained in what has to be learned, novice in their own abilities.
    pub fn skill_rank(&self, id: i64, skill: &str) -> Result<i32> {
        let r: Option<i32> = self.db.query_row("SELECT rank FROM skills WHERE entity_id = ?1 AND skill = ?2", params![id, skill], |r| r.get(0)).optional().map_err(err)?;
        Ok(r.unwrap_or(if SPECIALIZED.contains(&skill) { 0 } else { 1 }))
    }

    /// Sets a rank outright (character sheets).
    pub fn set_skill_rank(&self, id: i64, skill: &str, rank: i32) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO skills (entity_id, skill, level, rank) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(entity_id, skill) DO UPDATE SET rank = excluded.rank, level = excluded.level",
                // The legacy level column follows the rank, so a look at the save isn't misleading.
                params![id, skill, if rank >= 3 { 1 } else if rank <= 0 { -1 } else { 0 }, rank.clamp(0, 5)],
            )
            .map_err(err)?;
        Ok(())
    }

    /// Adds practice to a skill, within the day's limit for this way of learning, and raises the
    /// rank when enough has built up. `ceiling` caps the rank this practice can reach (a
    /// teacher's own rank, or skilled for training alone). Returns the new rank's word when it
    /// grew. Journaled with the turn like everything in skills.
    pub fn practice(&self, id: i64, skill: &str, gain: f64, training: bool, ceiling: i32) -> Result<Option<&'static str>> {
        if gain <= 0.0 {
            return Ok(None);
        }
        let day = self.now()? / DAY;
        let rank = self.skill_rank(id, skill)?;
        let row: Option<(f64, i64, f64, f64)> = self
            .db
            .query_row("SELECT practice, practice_day, field_today, trained_today FROM skills WHERE entity_id = ?1 AND skill = ?2", params![id, skill], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()
            .map_err(err)?;
        let existed = row.is_some();
        let (practice, last_day, field, trained) = row.unwrap_or((0.0, day, 0.0, 0.0));
        let (field, trained) = if last_day == day { (field, trained) } else { (0.0, 0.0) };
        let room = if training { TRAINING_PER_DAY - trained } else { FIELD_PER_DAY - field };
        let got = gain.min(room.max(0.0));
        if got <= 0.0 || rank >= ceiling.min(5) {
            // Already marked today: writing it again would change nothing.
            if existed && last_day == day {
                return Ok(None);
            }
            // Still mark the day, so the cap is per day.
            self.db
                .execute(
                    "INSERT INTO skills (entity_id, skill, level, rank, practice_day) VALUES (?1, ?2, 0, ?3, ?4) ON CONFLICT(entity_id, skill) DO UPDATE SET practice_day = ?4,
                     field_today = CASE WHEN practice_day = ?4 THEN field_today ELSE 0 END, trained_today = CASE WHEN practice_day = ?4 THEN trained_today ELSE 0 END",
                    params![id, skill, rank, day],
                )
                .map_err(err)?;
            return Ok(None);
        }
        let mut p = practice + got;
        let mut r = rank;
        let mut grew = false;
        while r < ceiling.min(5) && p >= needed(r) {
            p -= needed(r);
            r += 1;
            grew = true;
        }
        let (f2, t2) = if training { (field, trained + got) } else { (field + got, trained) };
        self.db
            .execute(
                "INSERT INTO skills (entity_id, skill, level, rank, practice, practice_day, field_today, trained_today) VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(entity_id, skill) DO UPDATE SET rank = ?3, practice = ?4, practice_day = ?5, field_today = ?6, trained_today = ?7",
                params![id, skill, r, p, day, f2, t2],
            )
            .map_err(err)?;
        Ok(grew.then(|| rank_word(r)))
    }

    /// Hardship: a real fight survived against someone as strong or stronger, or coming back
    /// from the brink. Enough of it, and someone's raw capability grows a tier. Returns the new
    /// tier when it grew.
    pub fn harden(&self, id: i64, amount: f64) -> Result<Option<i32>> {
        if amount <= 0.0 {
            return Ok(None);
        }
        let (tier, hardship): (i32, f64) = self.db.query_row("SELECT tier, hardship FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        if tier >= MORTAL_TIER_MAX {
            return Ok(None);
        }
        let mut h = hardship + amount;
        let need = 25.0 * tier as f64;
        let grew = h >= need;
        if grew {
            h -= need;
        }
        let t = if grew { tier + 1 } else { tier };
        self.db.execute("UPDATE entities SET tier = ?2, hardship = ?3 WHERE id = ?1", params![id, t, h]).map_err(err)?;
        if grew {
            // Sharper eyes and wits come with it (they're tier x 3 at heart).
            self.db
                .execute("UPDATE entities SET perception = perception + 3, wits = wits + 3, stealth = CASE WHEN stealth > 0 THEN stealth + 3 ELSE 0 END WHERE id = ?1", params![id])
                .map_err(err)?;
        }
        Ok(grew.then_some(t))
    }

    /// The player character's mood as the player last showed it, or steady once it has faded.
    pub fn mood(&self) -> Result<String> {
        let mood = self.meta("mood")?.unwrap_or_default();
        let at: i64 = self.meta("mood_at")?.and_then(|v| v.parse().ok()).unwrap_or(0);
        Ok(if mood.is_empty() || self.now()? - at > MOOD_MINUTES { "steady".into() } else { mood })
    }

    /// Records the mood the player showed this turn ("none" changes nothing).
    pub fn set_mood(&self, mood: &str) -> Result<()> {
        if mood == "none" || !MOODS.contains(&mood) {
            return Ok(());
        }
        self.set_meta("mood", mood)?;
        self.set_meta("mood_at", &self.now()?.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::clock::HOUR;

    #[test]
    fn real_odds_teach_and_sure_things_dont() {
        assert_eq!(lesson(0.97), 0.0);
        assert_eq!(lesson(0.5), 1.0);
        assert!(lesson(0.03) < lesson(0.15));
    }

    #[test]
    fn skills_grow_with_use_but_not_in_a_day() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        assert_eq!(w.skill_rank(p, "melee").unwrap(), 1, "everyone can swing a stick");
        assert_eq!(w.skill_rank(p, "lockpicking").unwrap(), 0, "picking locks has to be learned");
        // A hundred hard fights in one afternoon teach no more than a day can hold.
        for _ in 0..100 {
            w.practice(p, "melee", 1.0, false, 5).unwrap();
        }
        assert_eq!(w.skill_rank(p, "melee").unwrap(), 1);
        // Day after day of real use does.
        let mut grew = None;
        for _ in 0..8 {
            w.advance(DAY).unwrap();
            for _ in 0..3 {
                grew = grew.or(w.practice(p, "melee", 1.0, false, 5).unwrap());
            }
        }
        assert_eq!(grew, Some("practiced"));
        assert_eq!(rank_bonus(w.skill_rank(p, "melee").unwrap()), 1.5);
    }

    #[test]
    fn you_cant_train_past_your_teacher_or_alone_past_skilled() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        w.set_skill_rank(p, "archery", 2).unwrap();
        for _ in 0..60 {
            w.advance(DAY).unwrap();
            w.practice(p, "archery", 6.0, true, 3).unwrap();
        }
        assert_eq!(w.skill_rank(p, "archery").unwrap(), 3, "alone: skilled at most");
        for _ in 0..60 {
            w.advance(DAY).unwrap();
            w.practice(p, "archery", 6.0, true, 3).unwrap();
        }
        assert_eq!(w.skill_rank(p, "archery").unwrap(), 3);
        // The field takes you further.
        for _ in 0..40 {
            w.advance(DAY).unwrap();
            w.practice(p, "archery", 3.0, false, 5).unwrap();
        }
        assert_eq!(w.skill_rank(p, "archery").unwrap(), 4);
    }

    #[test]
    fn hardship_raises_tier_slowly_and_mortals_have_a_ceiling() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        assert_eq!(w.harden(p, 30.0).unwrap(), None);
        assert_eq!(w.harden(p, 25.0).unwrap(), Some(3));
        w.db.execute("UPDATE entities SET tier = 8 WHERE id = ?1", params![p]).unwrap();
        assert_eq!(w.harden(p, 1000.0).unwrap(), None);
    }

    #[test]
    fn a_mood_counts_only_when_the_players_words_show_it() {
        assert!(!mood_shown("I spin around on my stool and punch Pell square in the jaw.", "furious"), "an action alone shows no feeling");
        assert!(mood_shown("Seething, I punch Pell square in the jaw.", "furious"));
        assert!(mood_shown("\"I HATE you!\" I scream, and swing.", "furious"));
        assert!(mood_shown("My hands are trembling as I light the candle.", "afraid"));
        assert!(mood_shown("Please, please, let me through. It's my last chance.", "desperate"));
        assert!(!mood_shown("I grind the herbs and check the wooden beams.", "joyful"), "grind and beams are not grins and beaming");
        assert!(!mood_shown("I count the number of guards, hopeless as it looks.", "hopeful"));
        assert!(!mood_shown("I sit with my back to the wall, the door behind me.", "protective"));
        assert!(!mood_shown("anything", "none"));
    }

    #[test]
    fn moods_are_the_players_and_fade() {
        let w = World::in_memory().unwrap();
        assert_eq!(w.mood().unwrap(), "steady");
        w.set_mood("furious").unwrap();
        assert_eq!(w.mood().unwrap(), "furious");
        w.set_mood("none").unwrap();
        assert_eq!(w.mood().unwrap(), "furious", "not showing a mood doesn't change it");
        w.advance(4 * HOUR).unwrap();
        assert_eq!(w.mood().unwrap(), "steady");
        assert_eq!(skill_named("I practice my sword forms"), Some("melee"));
        assert_eq!(skill_named("hours at the archery butts"), Some("archery"));
    }
}
