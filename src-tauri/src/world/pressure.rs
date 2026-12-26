//! What a scenario sets in motion, pressing in when the story stalls.
//!
//! - **Digest.** Once per version of a Scenario card, in the background, the card and its
//!   opening are read for what is moving on its own: dangers, schemes, deadlines and people
//!   closing in that would reach the player character even if they did nothing. Each comes as a
//!   sign (it draws closer) and an arrival (it reaches them). Stored in meta, outside any turn.
//! - **Stalls.** Rust counts player turns in a row where nothing happened: no outcome, no arrival,
//!   no event, no thread moved, nobody's feelings changed. After `STALL_TURNS` of them (a turn of
//!   talk counts half), the next
//!   pressure's sign comes as an `<event>`; after another stall, its arrival. Then the next one.
//!   A pressure whose people are dead, or whose thread is already settled, is skipped.
//! - Only Scenario stories, under the Scenario Goals switch: a World is a sandbox where quiet
//!   moments may stay quiet, and a Character's story lives between two people.
//!
//! The counts are journaled under the turn, so deleting or editing a message takes them back.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{err, Result, World};

/// Quiet player turns in a row before something presses in.
pub const STALL_TURNS: i64 = 6;
/// The most pressures kept from one card.
const MAX_PRESSURES: usize = 4;

/// How a turn counts toward a stall. A conversation is worth having, so a turn of talk counts
/// half, but the danger closing in doesn't stop to listen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lull {
    None,
    Talk,
    Quiet,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Pressure {
    pub name: String,
    #[serde(default)]
    pub who: String,
    pub sign: String,
    pub arrives: String,
}

/// The digest's answer.
#[derive(Debug, Default, Deserialize)]
pub struct PressuresIn {
    #[serde(default)]
    pub pressures: Vec<Pressure>,
}

/// The digest's answer shape.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "pressures": { "type": "array", "maxItems": MAX_PRESSURES, "items": { "type": "object",
                "properties": {
                    "name": { "type": "string", "maxLength": 80 },
                    "who": { "type": "string", "maxLength": 80 },
                    "sign": { "type": "string", "maxLength": 300 },
                    "arrives": { "type": "string", "maxLength": 300 }
                },
                "required": ["name", "who", "sign", "arrives"] } }
        },
        "required": ["pressures"]
    })
}

fn hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:x}")
}

impl World {
    fn meta_int(&self, key: &str) -> Result<i64> {
        Ok(self.meta(key)?.and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    /// Whether the card and opening the pressures were read from have changed (or were never read).
    pub fn pressures_stale(&self, source: &str) -> Result<bool> {
        Ok(self.meta("pressures_hash")?.as_deref() != Some(hash(source).as_str()))
    }

    /// Keeps a digest, cleaned, and starts it from its first pressure.
    pub fn set_pressures(&self, source: &str, list: Vec<Pressure>) -> Result<usize> {
        let clean = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
        let list: Vec<Pressure> = list
            .into_iter()
            .map(|p| Pressure { name: clean(&p.name), who: clean(&p.who), sign: clean(&p.sign), arrives: clean(&p.arrives) })
            .filter(|p| !p.name.is_empty() && !p.sign.is_empty() && !p.arrives.is_empty())
            .take(MAX_PRESSURES)
            .collect();
        let n = list.len();
        self.set_meta("pressures", &serde_json::to_string(&list).map_err(err)?)?;
        self.set_meta("pressures_hash", &hash(source))?;
        self.set_meta("pressure_next", "0")?;
        self.set_meta("pressure_stage", "0")?;
        Ok(n)
    }

    pub fn pressures(&self) -> Result<Vec<Pressure>> {
        Ok(self.meta("pressures")?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default())
    }

    /// Everyone the world has by that name (whole, or holding it: "The Red Hand" for "Red Hand")
    /// is dead. A group with some left alive still presses, and "guards" never matches a "Guard".
    fn all_dead(&self, who: &str) -> Result<bool> {
        let want = super::build::simplify(who);
        if want.is_empty() {
            return Ok(false);
        }
        let mut stmt = self.db.prepare("SELECT name, alive FROM entities WHERE kind <> 'player'").map_err(err)?;
        let rows: Vec<(String, bool)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
        let named: Vec<bool> = rows
            .into_iter()
            .filter(|(n, _)| {
                let n = super::build::simplify(n);
                n == want || format!(" {n} ").contains(&format!(" {want} "))
            })
            .map(|(_, alive)| alive)
            .collect();
        Ok(!named.is_empty() && named.iter().all(|alive| !alive))
    }

    /// Nothing left to press: whoever is behind it is dead, or a thread about it is settled.
    fn pressure_spent(&self, p: &Pressure) -> Result<bool> {
        if self.all_dead(&p.who)? {
            return Ok(true);
        }
        let want = super::build::simplify(&p.name);
        if want.split_whitespace().count() < 2 {
            return Ok(false);
        }
        let mut stmt = self.db.prepare("SELECT text FROM threads WHERE status IN ('done', 'failed', 'dropped')").map_err(err)?;
        let settled: Vec<String> = stmt.query_map([], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
        Ok(settled.iter().any(|t| super::build::simplify(t).contains(&want)))
    }

    /// One resolved player turn: `quiet` when nothing happened in it. Returns the line for the
    /// turn's <event> when the story has stalled long enough and a pressure is left. Call with
    /// the turn set to the player's message.
    pub fn stall_step(&self, lull: Lull) -> Result<Option<String>> {
        if lull == Lull::None {
            if self.meta_int("stall_quiet")? != 0 {
                self.set_meta("stall_quiet", "0")?;
            }
            return Ok(None);
        }
        // Counted in halves, so talk can count for one.
        let n = self.meta_int("stall_quiet")? + if lull == Lull::Talk { 1 } else { 2 };
        if n < STALL_TURNS * 2 {
            self.set_meta("stall_quiet", &n.to_string())?;
            return Ok(None);
        }
        self.set_meta("stall_quiet", "0")?;
        let list = self.pressures()?;
        let mut next = self.meta_int("pressure_next")?.max(0) as usize;
        let mut stage = self.meta_int("pressure_stage")?;
        while let Some(p) = list.get(next) {
            if self.pressure_spent(p)? {
                next += 1;
                stage = 0;
                continue;
            }
            let line = if stage == 0 { p.sign.clone() } else { p.arrives.clone() };
            if stage == 0 {
                stage = 1;
            } else {
                next += 1;
                stage = 0;
            }
            self.set_meta("pressure_next", &next.to_string())?;
            self.set_meta("pressure_stage", &stage.to_string())?;
            return Ok(Some(line));
        }
        self.set_meta("pressure_next", &next.to_string())?;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn pressure(name: &str, who: &str) -> Pressure {
        Pressure { name: name.into(), who: who.into(), sign: format!("{name} draws closer."), arrives: format!("{name} arrives.") }
    }

    #[test]
    fn a_stalled_story_gets_each_sign_then_its_arrival() {
        let w = World::in_memory().unwrap();
        assert_eq!(w.set_pressures("card", vec![pressure("The flood", ""), pressure("Bad", "  "), Pressure::default()]).unwrap(), 2, "empty ones are dropped");
        assert!(!w.pressures_stale("card").unwrap() && w.pressures_stale("card v2").unwrap());
        let mut said = Vec::new();
        for turn in 0..(STALL_TURNS * 5) {
            // Something happens on one turn in the middle, and the count starts over.
            let quiet = turn != 3;
            if let Some(l) = w.stall_step(if quiet { Lull::Quiet } else { Lull::None }).unwrap() {
                said.push((turn, l));
            }
        }
        let lines: Vec<&str> = said.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(lines, ["The flood draws closer.", "The flood arrives.", "Bad draws closer.", "Bad arrives."]);
        assert_eq!(said[0].0, 3 + STALL_TURNS, "the busy turn reset the count");
        assert_eq!(said[1].0, 3 + STALL_TURNS * 2);
    }

    #[test]
    fn talk_puts_a_stall_off_but_never_stops_it() {
        let w = World::in_memory().unwrap();
        w.set_pressures("card", vec![pressure("The flood", "")]).unwrap();
        let first = (1..=STALL_TURNS * 3).find(|_| w.stall_step(Lull::Talk).unwrap().is_some());
        assert_eq!(first, Some(STALL_TURNS * 2));
    }

    #[test]
    fn deleting_a_turn_takes_its_count_back() {
        let mut w = World::in_memory().unwrap();
        w.set_pressures("card", vec![pressure("The flood", "")]).unwrap();
        for i in 0..STALL_TURNS {
            w.set_turn(&format!("t{i}"), "").unwrap();
            let line = w.stall_step(Lull::Quiet).unwrap();
            assert_eq!(line.is_some(), i == STALL_TURNS - 1);
        }
        w.set_turn("", "").unwrap();
        w.undo(&[format!("t{}", STALL_TURNS - 1)]).unwrap();
        w.set_turn("again", "").unwrap();
        assert_eq!(w.stall_step(Lull::Quiet).unwrap().as_deref(), Some("The flood draws closer."), "the same sign again, not the arrival");
    }

    #[test]
    fn a_pressure_with_its_people_dead_is_skipped() {
        let w = World::in_memory().unwrap();
        w.set_pressures("card", vec![pressure("The Red Hand comes", "Red Hand"), pressure("The ice", "")]).unwrap();
        let hand = w.add_entity("group", "The Red Hand", None, 3).unwrap();
        w.db.execute("UPDATE entities SET alive = 0 WHERE id = ?1", params![hand]).unwrap();
        let mut first = None;
        for _ in 0..STALL_TURNS {
            first = first.or(w.stall_step(Lull::Quiet).unwrap());
        }
        assert_eq!(first.as_deref(), Some("The ice draws closer."));
        // One dead guard doesn't end what "the guards" are doing.
        let w = World::in_memory().unwrap();
        w.set_pressures("card", vec![pressure("The guards search", "guards")]).unwrap();
        let guard = w.add_entity("person", "Guard", None, 2).unwrap();
        w.db.execute("UPDATE entities SET alive = 0 WHERE id = ?1", params![guard]).unwrap();
        assert!(!w.all_dead("guards").unwrap());
    }
}
