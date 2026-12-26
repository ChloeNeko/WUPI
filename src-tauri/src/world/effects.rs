//! What's affecting a body beyond its wounds: poison, sickness, drink, curses, blessings and
//! wards, infection, lasting injuries, hunger and thirst. Each has a strength (added to every
//! check and every fight, as words only to the AIs), may hurt over time, and ends at a set
//! moment (absolute, so "until dawn" means dawn) or lasts until cured.
//!
//! - **Poison** hurts fast and fades; **sickness** and **infection** hurt slowly until treated.
//!   Infection sets into wounds left untended for a day or more, likelier the worse they are.
//! - **Drink** stacks: every drink makes it worse for a few hours.
//! - **Curses** last until lifted; **blessings** and **wards** come only from the engine (an
//!   ability, an item), never from narration alone.
//! - **Lasting injuries** come from the worst blows: a cracked rib heals in weeks, a lost eye
//!   never does.
//! - **Hunger and thirst** (the player only; meta "survival" = "off" turns them off): hungry
//!   after most of a day without food, starving after a day and a half, then it starts to kill.
//!   Food they carry gets eaten when they're hungry. Water is everywhere people live; only deep
//!   places, deserts and the sea make thirst a danger.
//!
//! The clock ends things between turns, so what the player would notice of it (an effect of
//! theirs or a companion's wearing off, a companion's wound going bad, someone they know dying of
//! it) waits in the "body_news" meta until the narrator is told, once (`body_news`).

use rusqlite::{params, OptionalExtension};

use super::clock::{DAY, HOUR};
use super::referee::Referee;
use super::{err, Result, World};

pub const KINDS: [&str; 9] = ["poison", "sickness", "infection", "drunk", "curse", "blessing", "ward", "injury", "other"];
/// Kinds narration alone may never put on the player: good things come from the engine.
pub const GRANTED: [&str; 2] = ["blessing", "ward"];

/// Default strength, health lost per hour, and hours for each kind (0 = until cured).
fn defaults(kind: &str) -> (f64, f64, i64) {
    match kind {
        "poison" => (-1.5, 3.0, 6),
        "sickness" => (-1.5, 0.5, 72),
        "infection" => (-1.5, 0.4, 0),
        "drunk" => (-1.0, 0.0, 3),
        "curse" => (-2.0, 0.0, 0),
        "blessing" => (1.5, 0.0, 12),
        "ward" => (2.0, 0.0, 10),
        "injury" => (-1.0, 0.0, 0),
        _ => (-0.5, 0.0, 6),
    }
}

/// Lasting injuries from a terrible blow: name, strength, days to heal (0 = never).
const INJURIES: [(&str, f64, i64); 6] = [
    ("a deep scar", 0.0, 0),
    ("a cracked rib", -1.0, 21),
    ("a broken arm", -1.5, 42),
    ("a wrecked knee", -1.0, 60),
    ("a torn shoulder", -1.0, 35),
    ("a lost eye", -1.5, 0),
];

const ALCOHOL: [&str; 14] = ["ale", "beer", "wine", "mead", "cider", "whisky", "whiskey", "rum", "grog", "brandy", "gin", "vodka", "sake", "spirits"];

/// A number in 0..1 fixed by the words, so the same moment always decides the same way.
fn stable_unit(key: &str) -> f64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    // Mixed, so keys that differ only at the end still land far apart.
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^= h >> 33;
    (h >> 11) as f64 / (1u64 << 53) as f64
}

pub fn is_alcohol(name: &str) -> bool {
    let n = name.to_lowercase();
    n.split(|c: char| !c.is_alphanumeric()).any(|w| ALCOHOL.contains(&w))
}

/// A passing pose is not a lasting condition. Do not hide named magical
/// effects, injuries, or any condition carrying additional evidence.
pub(super) fn transient_pose(kind: &str, name: &str) -> bool {
    if kind != "other" { return false; }
    let mut pose = false;
    for word in name.split_whitespace() {
        match word.to_ascii_lowercase().as_str() {
            "silent" | "quiet" | "motionless" | "still" | "smiling" | "frowning" => pose = true,
            "very" | "and" | "perfectly" | "completely" => (),
            _ => return false,
        }
    }
    pose
}

fn effect_word(kind: &str, name: &str) -> String {
    match kind {
        "poison" => "poisoned".into(),
        "sickness" => "sick".into(),
        "infection" => "a wound going bad".into(),
        "curse" => "cursed".into(),
        "blessing" => "blessed".into(),
        "ward" => "warded".into(),
        _ => name.to_string(),
    }
}

/// How an effect that ran its course is told.
fn ended_line(kind: &str, name: &str, who: &str) -> String {
    match kind {
        "poison" => format!("The poison has left {who}'s body."),
        "sickness" => format!("{who} has got over the sickness."),
        "infection" => format!("{who}'s wound is clean again."),
        "drunk" => format!("{who} is sober again."),
        "curse" => format!("The curse on {who} has lifted."),
        "blessing" => format!("The blessing on {who} has faded."),
        "ward" => format!("The ward on {who} has faded."),
        "injury" => format!("{who} has healed from {name}."),
        _ => format!("What was affecting {who} has worn off: {name}."),
    }
}

impl World {
    /// Puts an effect on someone. `hours` 0 uses the kind's usual span; negative means until
    /// cured. Drink stacks; anything else of the same name is refreshed instead of doubled.
    pub fn add_effect(&self, id: i64, name: &str, kind: &str, hours: i64) -> Result<()> {
        let now = self.now()?;
        let kind = if KINDS.contains(&kind) { kind } else { "other" };
        let (strength, harm, usual) = defaults(kind);
        let span = if hours > 0 { hours } else if hours < 0 { 0 } else { usual };
        let until = (span > 0).then_some(now + span * HOUR);
        let name = name.trim().chars().take(40).collect::<String>();
        if kind == "drunk" {
            let existing: Option<(i64, f64)> = self.db.query_row("SELECT id, strength FROM effects WHERE entity_id = ?1 AND kind = 'drunk'", params![id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(err)?;
            if let Some((e, s)) = existing {
                let words = if s - 1.0 <= -3.0 { "very drunk" } else { "drunk" };
                self.db.execute("UPDATE effects SET strength = MAX(-4.0, strength - 1.0), until = ?2, name = ?3 WHERE id = ?1", params![e, until, words]).map_err(err)?;
                return Ok(());
            }
            self.db.execute("INSERT INTO effects (entity_id, name, kind, strength, harm, since, until) VALUES (?1, 'tipsy', 'drunk', ?2, 0, ?3, ?4)", params![id, strength, now, until]).map_err(err)?;
            return Ok(());
        }
        let same: Option<i64> = self.db.query_row("SELECT id FROM effects WHERE entity_id = ?1 AND kind = ?2 AND name = ?3", params![id, kind, name], |r| r.get(0)).optional().map_err(err)?;
        match same {
            Some(e) => {
                self.db.execute("UPDATE effects SET until = ?2 WHERE id = ?1", params![e, until]).map_err(err)?;
            }
            None => {
                self.db
                    .execute("INSERT INTO effects (entity_id, name, kind, strength, harm, since, until) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![id, name, kind, strength, harm, now, until])
                    .map_err(err)?;
            }
        }
        Ok(())
    }

    /// Ends effects matching a name (or every effect of the given kinds). Returns how many.
    pub fn cure(&self, id: i64, name: &str, kinds: &[&str]) -> Result<usize> {
        let mut n = 0;
        let want = super::build::simplify(name);
        let rows: Vec<(i64, String, String)> = {
            let mut stmt = self.db.prepare("SELECT id, name, kind FROM effects WHERE entity_id = ?1").map_err(err)?;
            let rows = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (e, n2, k) in rows {
            let hit = kinds.contains(&k.as_str()) || (!want.is_empty() && (super::build::simplify(&n2).contains(&want) || want.contains(&super::build::simplify(&n2)) || want == k));
            if hit {
                self.db.execute("DELETE FROM effects WHERE id = ?1", params![e]).map_err(err)?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Everything affecting someone, added up, for checks and fights.
    pub fn effect_bonus(&self, id: i64) -> Result<f64> {
        let mut total: f64 = self.db.query_row("SELECT COALESCE(SUM(strength), 0) FROM effects WHERE entity_id = ?1", params![id], |r| r.get(0)).map_err(err)?;
        if Some(id) == self.player()? {
            total += self.hunger_penalty()? + self.meter_burden(id)?;
        }
        Ok(total.clamp(-6.0, 3.0))
    }

    /// What's affecting someone, in words, for the narrator.
    pub fn effect_words(&self, id: i64) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT kind, name FROM effects WHERE entity_id = ?1 ORDER BY id").map_err(err)?;
        let rows = stmt.query_map(params![id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
        let mut words: Vec<String> = rows.filter_map(|r| r.ok()).filter(|(k,n)| !transient_pose(k, n)).map(|(k, n)| effect_word(&k, &n)).collect();
        if Some(id) == self.player()? {
            words.extend(self.hunger_words()?);
        }
        // Two poisons are still just "poisoned", wherever they sit in the list.
        let mut seen = std::collections::HashSet::new();
        words.retain(|w| seen.insert(w.clone()));
        Ok(words)
    }

    fn survival_on(&self) -> Result<bool> {
        Ok(self.meta("survival")?.as_deref() != Some("off"))
    }

    fn since(&self, key: &str) -> Result<f64> {
        let now = self.now()?;
        Ok(match self.meta(key)?.and_then(|v| v.parse::<i64>().ok()) {
            Some(t) => (now - t) as f64 / HOUR as f64,
            None => 0.0,
        })
    }

    fn hunger_penalty(&self) -> Result<f64> {
        if !self.survival_on()? {
            return Ok(0.0);
        }
        let (fed, drank) = (self.since("fed_at")?, self.since("drank_at")?);
        let h = if fed > 36.0 { -1.5 } else if fed > 16.0 { -0.5 } else { 0.0 };
        let t = if drank > 30.0 { -2.0 } else if drank > 12.0 { -0.5 } else { 0.0 };
        Ok(h + t)
    }

    fn hunger_words(&self) -> Result<Vec<String>> {
        if !self.survival_on()? {
            return Ok(vec![]);
        }
        let (fed, drank) = (self.since("fed_at")?, self.since("drank_at")?);
        let mut w = Vec::new();
        if fed > 72.0 {
            w.push("starving and weakening".to_string());
        } else if fed > 36.0 {
            w.push("starving".to_string());
        } else if fed > 16.0 {
            w.push("hungry".to_string());
        }
        if drank > 48.0 {
            w.push("dying of thirst".to_string());
        } else if drank > 30.0 {
            w.push("parched".to_string());
        } else if drank > 12.0 {
            w.push("thirsty".to_string());
        }
        Ok(w)
    }

    /// The player ate, drank, or both.
    pub fn eat(&self, food: bool, drink: bool) -> Result<()> {
        let now = self.now()?.to_string();
        if food {
            self.set_meta("fed_at", &now)?;
        }
        if drink {
            self.set_meta("drank_at", &now)?;
        }
        Ok(())
    }

    /// Something consumed by the player: food feeds, any drink waters, strong drink goes to
    /// their head.
    pub fn consume(&self, pid: i64, category: &str, name: &str) -> Result<()> {
        match category {
            "food" => self.eat(true, false)?,
            "drink" => {
                self.eat(false, true)?;
                if is_alcohol(name) {
                    self.add_effect(pid, "tipsy", "drunk", 0)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// A terrible blow may leave something lasting. Rolled once per hit, kept with the turn.
    pub fn maybe_injure(&self, referee: &mut Referee, key: &str, id: i64, amount: i32) -> Result<Option<String>> {
        if amount < 30 {
            return Ok(None);
        }
        let alive: bool = self.db.query_row("SELECT alive FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
        if !alive || !self.happens_once(referee, &format!("{key}:injury:{id}"), ((amount - 25) as f64 / 100.0).min(0.5))? {
            return Ok(None);
        }
        // Which injury is kept with the turn too, so resolving it again leaves the same one.
        let pick = self.check_once(referee, &format!("{key}:injury_kind:{id}"), 0.0, 0.0)?.roll;
        let (name, strength, days) = INJURIES[((pick * INJURIES.len() as f64) as usize).min(INJURIES.len() - 1)];
        let now = self.now()?;
        let until = (days > 0).then_some(now + days * DAY);
        self.db
            .execute("INSERT INTO effects (entity_id, name, kind, strength, harm, since, until, lasting) VALUES (?1, ?2, 'injury', ?3, 0, ?4, ?5, 1)", params![id, name, strength, now, until])
            .map_err(err)?;
        let who: String = self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
        Ok(Some(format!("The blow leaves {who} with {name}.")))
    }

    /// Whether what happens to this body is the player's to notice: their own, or that of a
    /// companion at their side.
    fn close_by(&self, id: i64, player: Option<i64>) -> Result<bool> {
        if player.is_none() || Some(id) == player {
            return Ok(player.is_some());
        }
        self.db.query_row("SELECT EXISTS(SELECT 1 FROM party WHERE entity_id = ?1 AND status = 'with')", params![id], |r| r.get(0)).map_err(err)
    }

    /// Keeps a line for the narrator's next turn; only the newest few.
    fn add_body_news(&self, line: String) -> Result<()> {
        let kept = self.meta("body_news")?.unwrap_or_default();
        let mut lines: Vec<&str> = kept.lines().filter(|l| *l != line).collect();
        lines.push(&line);
        let from = lines.len().saturating_sub(6);
        self.set_meta("body_news", &lines[from..].join("\n"))
    }

    /// What the clock did to the player and those with them since the narrator was last told.
    /// Told once: call with the turn set, so undoing the turn tells it again.
    pub fn body_news(&self) -> Result<Vec<String>> {
        let Some(kept) = self.meta("body_news")? else { return Ok(vec![]) };
        self.db.execute("DELETE FROM meta WHERE key = 'body_news'", []).map_err(err)?;
        Ok(kept.lines().map(String::from).collect())
    }

    /// Ends every effect whose time is up. One that still has another of its kind behind it (a
    /// second poison) isn't over yet, and the dead have nothing left to get over.
    fn end_effects(&self, now: i64, player: Option<i64>) -> Result<()> {
        let ended: Vec<(i64, String, String, String, bool)> = {
            let mut stmt = self
                .db
                .prepare_cached("SELECT f.entity_id, e.name, f.kind, f.name, e.alive FROM effects f JOIN entities e ON e.id = f.entity_id WHERE f.until <= ?1 ORDER BY f.until, f.id")
                .map_err(err)?;
            let rows = stmt.query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        self.db.execute("DELETE FROM effects WHERE until <= ?1", params![now]).map_err(err)?;
        for (id, who, kind, name, alive) in ended {
            if !alive || transient_pose(&kind, &name) || !self.close_by(id, player)? {
                continue;
            }
            let word = effect_word(&kind, &name);
            let more = self.effect_words(id)?.contains(&word);
            if !more {
                self.add_body_news(ended_line(&kind, &name, &who))?;
            }
        }
        Ok(())
    }

    /// Time passing for every effect (called by `recover`): harm over time, endings, infection
    /// setting into untended wounds, hunger and thirst. A death from it is recorded.
    pub fn tick_effects(&self, minutes: i64) -> Result<()> {
        if minutes <= 0 {
            return Ok(());
        }
        let now = self.now()?;
        let then = now - minutes;
        let player = self.player()?;
        // Harm over time, up to when each effect ends.
        let rows: Vec<(i64, i64, f64, Option<i64>, f64, String)> = {
            let mut stmt = self.db.prepare("SELECT id, entity_id, harm, until, carry, kind FROM effects WHERE harm > 0").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (e, who, harm, until, carry, kind) in rows {
            let end = until.map(|u| u.min(now)).unwrap_or(now);
            let hours = (end - then).max(0) as f64 / HOUR as f64;
            let total = harm * hours + carry;
            let whole = total.floor() as i32;
            // An effect that already ran out before this stretch has nothing left to do.
            if whole == 0 && hours <= 0.0 {
                continue;
            }
            self.db.execute("UPDATE effects SET carry = ?2 WHERE id = ?1", params![e, total - whole as f64]).map_err(err)?;
            if whole > 0 {
                self.hurt_over_time(who, whole, player, &kind)?;
            }
        }
        self.end_effects(now, player)?;
        // Untended wounds go bad: every full day a wound has been left untended rolls once,
        // however that day passed (one long step, a night's sleep, a journey's hour long legs or
        // a scene's minutes). The time left untended so far is kept per body.
        {
            let mut ids: Vec<i64> = player.into_iter().collect();
            ids.extend(self.party()?.iter().map(|m| m.id));
            for id in ids {
                let key = format!("untended:{id}");
                let (health, tended, alive): (i32, bool, bool) = self.db.query_row("SELECT health, tended, alive FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
                let infected: bool = self.db.query_row("SELECT COUNT(*) > 0 FROM effects WHERE entity_id = ?1 AND kind = 'infection'", params![id], |r| r.get(0)).map_err(err)?;
                let kept = self.meta(&key)?;
                if !alive || tended || infected || health >= 70 {
                    // Tended, healed or already bad: the count starts over.
                    if kept.is_some() {
                        self.db.execute("DELETE FROM meta WHERE key = ?1", params![key]).map_err(err)?;
                    }
                    continue;
                }
                let mut left = kept.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0) + minutes;
                let p = (0.15 + 0.2 * (70 - health) as f64 / 70.0).min(0.5);
                let mut went_bad = false;
                let mut day = 0;
                while left >= DAY && !went_bad {
                    // Stable per wound and day, so the same stretch of time decides the same way.
                    if stable_unit(&format!("infect:{id}:{}:{day}", now / DAY)) < p {
                        self.add_effect(id, "a wound going bad", "infection", -1)?;
                        went_bad = true;
                        // The player's own shows in their condition.
                        if Some(id) != player && self.close_by(id, player)? {
                            let name: String = self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                            self.add_body_news(format!("{name}'s untended wound is going bad."))?;
                        }
                    }
                    left -= DAY;
                    day += 1;
                    if day >= 30 {
                        left = left.min(DAY - 1);
                    }
                }
                if went_bad {
                    self.db.execute("DELETE FROM meta WHERE key = ?1", params![key]).map_err(err)?;
                } else {
                    self.set_meta(&key, &left.to_string())?;
                }
            }
        }
        // Hunger and thirst, for the player.
        if let Some(p) = player.filter(|_| self.survival_on().unwrap_or(true)) {
            if self.meta("fed_at")?.is_none() {
                self.set_meta("fed_at", &then.to_string())?;
            }
            if self.meta("drank_at")?.is_none() {
                self.set_meta("drank_at", &then.to_string())?;
            }
            // Water is everywhere people live; only some places make it scarce.
            let dry = match self.entity_location(p)? {
                Some(l) => matches!(self.location_kind(l)?.as_str(), "dungeon" | "cave" | "ship" | "room") && self.settlement_of(l)?.is_none(),
                None => false,
            };
            if !dry {
                self.set_meta("drank_at", &now.to_string())?;
            }
            // Hungry with food in the pack: they eat it.
            if self.since("fed_at")? > 16.0 {
                let food: Option<(i64, i64, String)> = self
                    .db
                    .query_row("SELECT i.id, i.quantity, i.name FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND COALESCE(t.category, i.category) = 'food' ORDER BY i.id LIMIT 1", params![p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .optional()
                    .map_err(err)?;
                if let Some((item, qty, _)) = food {
                    if qty > 1 {
                        self.db.execute("UPDATE items SET quantity = quantity - 1 WHERE id = ?1", params![item]).map_err(err)?;
                    } else {
                        self.db.execute("DELETE FROM items WHERE id = ?1", params![item]).map_err(err)?;
                    }
                    self.eat(true, false)?;
                }
            }
            let (fed, drank) = (self.since("fed_at")?, self.since("drank_at")?);
            let hours = minutes as f64 / HOUR as f64;
            let starving = if fed > 72.0 { 0.5 * hours.min(fed - 72.0) } else { 0.0 };
            let dying = if drank > 48.0 { 2.0 * hours.min(drank - 48.0) } else { 0.0 };
            let kept = self.meta("hunger_carry")?;
            if starving + dying > 0.0 {
                // The part of a point left over is kept, or short turns would never add up to one.
                let harm = starving + dying + kept.and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                self.set_meta("hunger_carry", &format!("{:.4}", harm.fract()))?;
                if harm >= 1.0 {
                    self.hurt_over_time(p, harm.floor() as i32, player, "")?;
                }
            } else if kept.is_some() {
                self.db.execute("DELETE FROM meta WHERE key = 'hunger_carry'", []).map_err(err)?;
            }
        }
        Ok(())
    }

    fn hurt_over_time(&self, who: i64, amount: i32, player: Option<i64>, kind: &str) -> Result<()> {
        let (health, alive, name): (i32, bool, String) = self.db.query_row("SELECT health, alive, name FROM entities WHERE id = ?1", params![who], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
        // Poison has nothing left to do to the dead.
        if !alive {
            return Ok(());
        }
        let left = (health - amount).max(0);
        self.db.execute("UPDATE entities SET health = ?2, alive = ?3 WHERE id = ?1", params![who, left, left > 0]).map_err(err)?;
        if left == 0 && Some(who) == player {
            self.record_death()?;
        } else if left == 0 {
            // A companion, or someone the player knows dying where they are, is a death they see.
            let seen = match player {
                Some(p) => self.close_by(who, player)? || (self.knowledge("entity", who)?.is_some_and(|k| k != super::fog::SENSED) && self.entity_location(who)?.is_some_and(|l| self.entity_location(p).ok().flatten() == Some(l))),
                None => false,
            };
            if seen {
                let of = match kind {
                    "poison" => "the poison",
                    "sickness" => "the sickness",
                    "infection" => "a wound gone bad",
                    _ => "what was done to them",
                };
                self.add_body_news(format!("{name} dies of {of}."))?;
            }
            self.drop_belongings(who)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::clock::HOUR;

    #[test]
    fn poses_are_not_conditions_and_legacy_rows_are_preserved() {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        w.add_effect(p, "still and very silent", "other", 0).unwrap();
        w.add_effect(p, "silent", "curse", 0).unwrap();
        let status = w.effect_words(p).unwrap();
        assert!(!status.iter().any(|s| s.contains("still")));
        assert!(status.contains(&"cursed".to_string()));
        assert_eq!(w.db.query_row("SELECT COUNT(*) FROM effects WHERE entity_id=?1", [p], |r| r.get::<_,i64>(0)).unwrap(), 2);
    }

    #[test]
    fn poison_hurts_then_fades_and_drink_stacks() {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        w.add_effect(p, "nightshade", "poison", 0).unwrap();
        assert!(w.effect_bonus(p).unwrap() < 0.0);
        assert!(w.effect_words(p).unwrap().contains(&"poisoned".to_string()));
        w.advance(3 * HOUR).unwrap();
        let h: i32 = w.db.query_row("SELECT health FROM entities WHERE id = ?1", params![p], |r| r.get(0)).unwrap();
        assert!(h < 100, "{h}");
        w.advance(10 * HOUR).unwrap();
        assert!(!w.effect_words(p).unwrap().contains(&"poisoned".to_string()), "it wore off");
        w.consume(p, "drink", "a mug of ale").unwrap();
        w.consume(p, "drink", "a mug of ale").unwrap();
        w.consume(p, "drink", "a mug of ale").unwrap();
        let s: f64 = w.db.query_row("SELECT strength FROM effects WHERE entity_id = ?1 AND kind = 'drunk'", params![p], |r| r.get(0)).unwrap();
        assert_eq!(s, -3.0);
    }

    #[test]
    fn going_hungry_shows_and_food_carried_gets_eaten() {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        w.advance(HOUR).unwrap();
        w.advance(20 * HOUR).unwrap();
        assert!(w.effect_words(p).unwrap().contains(&"hungry".to_string()));
        w.db.execute("INSERT INTO items (name, owner_id, category, quantity) VALUES ('trail rations', ?1, 'food', 2)", params![p]).unwrap();
        w.advance(HOUR).unwrap();
        assert!(!w.effect_words(p).unwrap().contains(&"hungry".to_string()));
        let left: i64 = w.db.query_row("SELECT quantity FROM items WHERE name = 'trail rations'", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 1);
    }

    #[test]
    fn a_wound_left_a_day_catches_infection_in_small_steps() {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        w.set_meta("survival", "off").unwrap();
        let hurt = || w.db.execute("UPDATE entities SET health = 15, tended = 0 WHERE id = ?1", params![p]).unwrap();
        let bad = || w.effect_words(p).unwrap().iter().any(|x| x.contains("going bad"));
        hurt();
        // Under a day, however it's cut up, rolls nothing yet and is remembered.
        for _ in 0..23 {
            w.advance(HOUR).unwrap();
            hurt();
        }
        assert!(!bad());
        assert_eq!(w.meta(&format!("untended:{p}")).unwrap().as_deref(), Some("1380"));
        // Tending starts the count over.
        w.db.execute("UPDATE entities SET tended = 1 WHERE id = ?1", params![p]).unwrap();
        w.advance(10).unwrap();
        assert_eq!(w.meta(&format!("untended:{p}")).unwrap(), None);
        // Left untended for days in hour steps (a journey's legs), it goes bad.
        hurt();
        let mut hours = 0;
        while !bad() && hours < 10 * 24 {
            w.advance(HOUR).unwrap();
            hurt();
            hours += 1;
        }
        assert!(bad(), "never went bad in {hours} hours");
        assert!(hours >= 24, "not before a full day: {hours}");
        assert_eq!(w.meta(&format!("untended:{p}")).unwrap(), None);
    }

    #[test]
    fn what_the_clock_does_to_bodies_is_told_once_and_undone_with_the_turn() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        let far = w.add_location(None, "district", "Far Row", 0, "test").unwrap();
        let bram = w.add_entity("npc", "Bram", Some(here), 1).unwrap();
        let cole = w.add_entity("npc", "Cole", Some(far), 1).unwrap();
        let dagny = w.add_entity("npc", "Dagny", Some(here), 1).unwrap();
        w.learn("entity", dagny, "known").unwrap();
        for (id, status) in [(bram, "with"), (cole, "away")] {
            w.db.execute("INSERT INTO party (entity_id, role, wage, paid_until, status, joined_at, task) VALUES (?1, 'companion', 0, 0, ?2, 0, '')", params![id, status]).unwrap();
        }
        // Two poisons: the first running out isn't the end of it. Someone away isn't seen.
        w.add_effect(p, "nightshade", "poison", 1).unwrap();
        w.add_effect(p, "adder venom", "poison", 3).unwrap();
        w.add_effect(bram, "tipsy", "drunk", 0).unwrap();
        w.add_effect(cole, "tipsy", "drunk", 0).unwrap();
        w.add_effect(p, "silent", "other", 1).unwrap();
        w.advance(2 * HOUR).unwrap();
        assert!(w.body_news().unwrap().is_empty(), "still poisoned, still drunk");
        w.set_turn("t1", "").unwrap();
        w.advance(2 * HOUR).unwrap();
        w.set_turn("t2", "").unwrap();
        let told = w.body_news().unwrap();
        w.set_turn("", "").unwrap();
        assert_eq!(told, ["The poison has left Wren's body.", "Bram is sober again."]);
        assert!(w.body_news().unwrap().is_empty(), "told once");
        w.undo(&["t2".to_string()]).unwrap();
        assert_eq!(w.body_news().unwrap(), told, "undoing the turn that told it tells it again");
        // Dying of it: a companion, and someone the player knows in the same place; not one away.
        for id in [bram, cole, dagny] {
            w.db.execute("UPDATE entities SET health = 3 WHERE id = ?1", params![id]).unwrap();
            w.add_effect(id, "nightshade", "poison", 6).unwrap();
        }
        w.advance(4 * HOUR).unwrap();
        let mut news = w.body_news().unwrap();
        news.sort();
        assert_eq!(news, ["Bram dies of the poison.", "Dagny dies of the poison."]);
        // The dead neither die again nor get over it.
        w.advance(DAY).unwrap();
        assert!(w.body_news().unwrap().is_empty());
    }

    #[test]
    fn untended_bad_wounds_go_bad_and_lasting_injuries_stay() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        w.db.execute("UPDATE entities SET health = 15 WHERE id = ?1", params![p]).unwrap();
        w.set_meta("survival", "off").unwrap();
        let mut infected = false;
        for _ in 0..10 {
            w.advance(DAY).unwrap();
            infected |= w.effect_words(p).unwrap().iter().any(|x| x.contains("going bad"));
            w.db.execute("UPDATE entities SET health = 15 WHERE id = ?1", params![p]).unwrap();
        }
        assert!(infected);
        w.set_turn("t", "").unwrap();
        let mut got = None;
        for i in 0..40 {
            if let Some(l) = w.maybe_injure(&mut Referee::seeded(i), &format!("k{i}"), p, 70).unwrap() {
                got = Some(l);
                break;
            }
        }
        assert!(got.is_some());
    }

    #[test]
    fn going_without_water_hurts_the_same_however_the_hours_are_cut() {
        let after = |step: i64| {
            let w = World::in_memory().unwrap();
            let p = w.ensure_player("Wren", "Ashford").unwrap();
            let cave = w.add_location(None, "cave", "Dry Hollow", 3, "test").unwrap();
            w.move_entity(p, cave).unwrap();
            w.db.execute("UPDATE entities SET health = 60, tended = 1 WHERE id = ?1", params![p]).unwrap();
            w.set_meta("drank_at", &(w.now().unwrap() - 49 * HOUR).to_string()).unwrap();
            w.set_meta("fed_at", &w.now().unwrap().to_string()).unwrap();
            for _ in 0..(12 * HOUR / step) {
                w.advance(step).unwrap();
            }
            w.db.query_row("SELECT health FROM entities WHERE id = ?1", params![p], |r| r.get::<_, i32>(0)).unwrap()
        };
        let whole = after(12 * HOUR);
        let cut = after(10);
        assert!(whole < 60 && (whole - cut).abs() <= 2, "{whole} in one go, {cut} in ten minute turns");
    }
}
