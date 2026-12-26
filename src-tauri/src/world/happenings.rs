//! Everyday happenings: what a town does around the player that isn't about them, and isn't
//! trouble half the time. Someone needs a hand, a celebration spills into the street, a trader
//! has too much of something, a quarrel breaks out. Each is something to walk past or step into.
//!
//! Rust rolls when one comes and which kind, weighted by how the town really is: an angry town
//! quarrels, a thriving one celebrates, a glut or a shortage is one the market really has, and
//! somebody only knows the player from talk that is really going around. Never twice in half a
//! day, never one of the last few kinds, only among people and only by day or evening.

use rusqlite::{params, OptionalExtension};

use super::clock::{DayPart, HOUR};
use super::referee::Referee;
use super::{clock, err, Result, World};

/// The odds in an hour spent out among people.
const PER_HOUR: f64 = 0.08;
/// How long after one before another may come.
const APART: i64 = 12 * HOUR;
/// How many kinds back must not come again.
const REMEMBERED: usize = 4;

/// A market's goods in the words people use.
fn goods(category: &str) -> &str {
    match category {
        "materials" => "raw materials",
        "luxury" => "fine goods",
        "animals" => "livestock",
        other => other,
    }
}

impl World {
    /// What goes on around the player in this town after `hours` out among its people, when it's
    /// time for something. A pace the player chose for quiet leaves out what could turn ugly.
    /// Call with the turn set.
    pub(super) fn around(&self, referee: &mut Referee, town: i64, pid: i64, pname: &str, hours: f64) -> Result<Option<String>> {
        let now = self.now()?;
        let soon = self.meta("happening_at")?.and_then(|v| v.parse::<i64>().ok()).is_some_and(|at| now - at < APART);
        if soon || clock::part(now) == DayPart::Night || !self.happens_once(referee, "ev:around", super::events::chance_over(PER_HOUR, hours.min(4.0)))? {
            return Ok(None);
        }
        let gentle = self.options()?.1.patient();
        self.happening(referee, town, pid, pname, gentle)
    }

    /// Picks what happens and remembers it.
    fn happening(&self, referee: &mut Referee, town: i64, pid: i64, pname: &str, gentle: bool) -> Result<Option<String>> {
        let (unrest, prosperity): (i32, f64) = self.db.query_row("SELECT unrest, prosperity FROM settlements WHERE location_id = ?1", params![town], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        let goods_at = |sql: &str| -> Result<Option<String>> {
            self.db
                .query_row(&format!("SELECT category FROM market WHERE location_id = ?1 AND category NOT IN ('service', 'lodging', 'magic', 'other') AND {sql} LIMIT 1"), params![town], |r| r.get(0))
                .optional()
                .map_err(err)
        };
        // Something the player did that people here are really talking about.
        let deed: Option<String> = self
            .db
            .query_row(
                "SELECT f.summary FROM hearsay h JOIN facts f ON f.id = h.fact_id WHERE h.location_id = ?1 AND f.actor_id = ?2 AND h.reach >= 0.3 ORDER BY h.reach * f.juice DESC, f.id DESC LIMIT 1",
                params![town, pid],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?
            .filter(|_| self.disguise().is_ok_and(|d| d.is_none()));
        let good = if prosperity > 1.1 { 2.0 } else { 1.0 };
        let bad = 0.6 + unrest as f64 / 4.0;
        let mut table: Vec<(f64, (&str, String))> = vec![
            (good, ("celebration", "People nearby are celebrating something, and strangers are welcome to join in.".into())),
            (1.0, ("help", "Someone nearby is in a small trouble of their own and is asking passersby for help.".into())),
            (1.0, ("work", "Someone nearby is short a pair of hands today and is asking around for help, for pay.".into())),
            (0.8, ("traveler", "Someone fresh off the road is telling anyone who'll listen about where they've been.".into())),
            (0.7, ("mistaken", format!("Someone mistakes {pname} for a person they know."))),
            (0.8, ("performer", "Someone is performing for passersby, and a small crowd has stopped to watch.".into())),
            (0.6, ("lost", "Someone nearby is searching for a thing they've lost, and it plainly matters to them.".into())),
        ];
        if let Some(g) = goods_at("supply > 1.25 ORDER BY supply DESC")? {
            table.push((1.5, ("glut", format!("A seller nearby has far more {} than buyers, and is letting it go cheap.", goods(&g)))));
        }
        if !gentle {
            table.push((bad, ("quarrel", "Two people nearby are quarreling loudly, and it could turn ugly.".into())));
            table.push((0.5, ("accident", "There's an accident nearby: somebody is hurt, and people are calling for help.".into())));
            if let Some(g) = goods_at("supply < 0.75 ORDER BY supply")? {
                table.push((1.5, ("shortage", format!("People are pressing around a seller for the last of the {}.", goods(&g)))));
            }
            if let Some(d) = deed {
                table.push((2.0, ("known", format!("Someone here recognizes {pname} from the talk going around: {}", d.trim()))));
            }
        }
        let recent: Vec<String> = self.meta("happenings")?.unwrap_or_default().split(',').filter(|k| !k.is_empty()).map(String::from).collect();
        table.retain(|(_, (kind, _))| !recent.iter().any(|r| r == kind));
        let Some((kind, line)) = referee.pick(&table).cloned() else { return Ok(None) };
        let mut kept = recent;
        kept.push(kind.to_string());
        let kept = &kept[kept.len().saturating_sub(REMEMBERED)..];
        self.set_meta("happenings", &kept.join(","))?;
        self.set_meta("happening_at", &self.now()?.to_string())?;
        Ok(Some(line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn town() -> (World, i64, i64) {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.db.execute("UPDATE locations SET kind = 'settlement' WHERE id = ?1", params![here]).unwrap();
        w.add_settlement(here, 2, 3).unwrap();
        w.set_turn("t", "").unwrap();
        (w, p, here)
    }

    #[test]
    fn kinds_take_turns_and_only_true_things_are_said() {
        let (w, p, here) = town();
        let mut r = Referee::seeded(4);
        let mut last: Vec<String> = Vec::new();
        for _ in 0..60 {
            let line = w.happening(&mut r, here, p, "Wren", false).unwrap().unwrap();
            assert!(!last.iter().rev().take(REMEMBERED).any(|l| *l == line), "{line} again: {last:?}");
            assert!(!line.contains("letting it go cheap") && !line.contains("last of the") && !line.contains("recognizes"), "nothing here says so: {line}");
            last.push(line);
        }
        w.set_market(here, "medicine", 0.4, 1.0).unwrap();
        w.set_market(here, "materials", 2.0, 1.0).unwrap();
        w.db.execute("INSERT INTO facts (at, kind, summary, actor_id, location_id, juice) VALUES (0, 'deed', 'Wren pulled a child from the river.', ?1, ?2, 4)", params![p, here]).unwrap();
        w.seed_hearsay(here, w.db.last_insert_rowid(), 0.8).unwrap();
        let all: Vec<String> = (0..80).map(|_| w.happening(&mut r, here, p, "Wren", false).unwrap().unwrap()).collect();
        for said in ["more raw materials than", "last of the medicine", "talk going around: Wren pulled a child from the river."] {
            assert!(all.iter().any(|l| l.contains(said)), "{said}");
        }
        for _ in 0..80 {
            let line = w.happening(&mut r, here, p, "Wren", true).unwrap().unwrap();
            assert!(!line.contains("quarrel") && !line.contains("accident") && !line.contains("last of the") && !line.contains("recognizes"), "{line}");
        }
    }

    #[test]
    fn they_come_now_and_then_among_people_and_never_at_night() {
        let (mut w, p, here) = town();
        let mut r = Referee::seeded(9);
        let mut seen = 0;
        let mut last = -APART;
        for i in 0..400 {
            w.set_turn(&format!("n{i}"), "").unwrap();
            w.advance(HOUR).unwrap();
            let before = w.meta("happening_at").unwrap();
            w.turn_events(&mut r, p, "Wren").unwrap();
            let after = w.meta("happening_at").unwrap();
            if after != before {
                let now = w.now().unwrap();
                assert!(now - last >= APART && !matches!(clock::part(now), DayPart::Night));
                last = now;
                seen += 1;
            }
        }
        assert!((5..=20).contains(&seen), "{seen} in about seventeen days");
        // Alone in the wilds, nobody is there for one.
        w.db.execute("UPDATE locations SET kind = 'wilds' WHERE id = ?1", params![here]).unwrap();
        w.db.execute("DELETE FROM settlements", []).unwrap();
        w.set_meta("happening_at", "-100000").unwrap();
        for i in 0..60 {
            w.set_turn(&format!("w{i}"), "").unwrap();
            w.advance(HOUR).unwrap();
            w.turn_events(&mut r, p, "Wren").unwrap();
        }
        assert_eq!(w.meta("happening_at").unwrap().as_deref(), Some("-100000"));
    }
}
