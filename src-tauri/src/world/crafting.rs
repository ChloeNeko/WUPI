//! Making things: real materials, real tools, real time.
//!
//! - What's being made comes from the player's words (a spear, a healing salve, a stew), and so
//!   does how good they're aiming for. Each kind of thing needs its own stuff: metal, wood and
//!   cloth for gear (materials), herbs for medicine, food to cook. Enough of it, by worth, is
//!   used up from what they carry; without it, nothing gets made.
//! - Without tools (carried, or a forge, workshop or kitchen here) it's much harder.
//! - It takes hours, more for finer work. The skill check decides how good it comes out; a bad
//!   failure wastes the materials. Repairs mend something carried, for less material.
//! - Magic things need someone who actually knows magic.

use rusqlite::params;

use super::clock;
use super::growth;
use super::referee::{Degree, Referee};
use super::{err, Result, World};

/// What kind of thing some words describe, for crafting.
const MAKES: [(&[&str], &str); 9] = [
    (&["sword", "spear", "knife", "dagger", "axe", "bow", "arrow", "mace", "club", "blade", "hammer of war", "crossbow", "bolts", "javelin"], "weapons"),
    (&["armor", "armour", "shield", "helm", "helmet", "mail", "gambeson", "brigandine", "gauntlet", "bracer"], "armor"),
    (&["potion", "salve", "poultice", "remedy", "antidote", "bandage", "tonic", "medicine", "draught", "elixir"], "medicine"),
    (&["stew", "bread", "meal", "roast", "soup", "pie", "cook", "rations", "jerky", "porridge"], "food"),
    (&["brew", "ale", "beer", "tea", "wine", "mead"], "drink"),
    (&["cloak", "coat", "boots", "dress", "shirt", "clothes", "gloves", "hat", "robe", "trousers"], "clothing"),
    (&["enchant", "rune", "charm", "talisman", "scroll", "amulet", "wand", "focus"], "magic"),
    (&["ring", "necklace", "jewel", "carving", "painting", "figurine", "bracelet"], "luxury"),
    (&["rope", "lockpick", "tool", "net", "trap", "lantern", "bucket", "chest", "box", "ladder", "cart", "raft", "torch"], "tools"),
];

pub fn makes(words: &str) -> &'static str {
    MAKES.iter().find(|(keys, _)| super::words::any(words, keys)).map(|(_, c)| *c).unwrap_or("tools")
}

/// The stuff each kind of thing is made from.
fn inputs(category: &str) -> &'static [&'static str] {
    match category {
        "medicine" => &["medicine", "materials"],
        "food" => &["food"],
        "drink" => &["food", "drink"],
        "magic" => &["magic", "materials", "luxury"],
        _ => &["materials"],
    }
}

fn hours_for(category: &str) -> f64 {
    match category {
        "weapons" => 8.0,
        "armor" => 12.0,
        "clothing" => 6.0,
        "medicine" => 2.0,
        "food" => 1.0,
        "drink" => 2.0,
        "magic" => 10.0,
        "luxury" => 8.0,
        _ => 4.0,
    }
}

/// The name of what's made, from the player's words, without the verb.
fn product_name(words: &str) -> String {
    let w = words.trim();
    let lower = w.to_lowercase();
    let verbs = ["make ", "craft ", "forge ", "brew ", "cook ", "build ", "sew ", "carve ", "mix ", "prepare ", "fashion ", "whittle ", "repair ", "mend ", "fix "];
    let start = verbs.iter().filter_map(|v| lower.find(v).map(|i| i + v.len())).min().unwrap_or(0);
    // The offset is found in the lowercased text; a letter whose lowercase is longer or shorter
    // (a Turkish dotted I) would put it somewhere else in the original, so it's cut from that.
    let from = if lower.len() == w.len() { w } else { lower.as_str() };
    let name: String = from.get(start..).unwrap_or("").split([',', '.', ';']).next().unwrap_or("").trim().chars().take(40).collect();
    if name.is_empty() { "something".into() } else { name }
}

const QUALITY: [(&str, i32, f64, f64); 4] = [("crude", 25, -2.0, 0.6), ("ordinary", 50, 0.0, 1.0), ("fine", 75, 3.0, 1.5), ("masterwork", 95, 6.0, 2.5)];

impl World {
    /// The player makes or repairs something.
    pub fn craft(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, here: i64, words: &str, with: Option<(i64, String)>, ability: f64, foes: bool) -> Result<Vec<String>> {
        if foes {
            return Ok(vec![format!("{pname} can't settle down to make anything with enemies at hand.")]);
        }
        use super::words::any;
        let repairing = any(words, &["repair", "mend", "fix", "patch", "sharpen"]) && with.is_some();
        let category = match &with {
            Some((id, _)) if repairing => self.item_price_basis(*id)?.0,
            _ => makes(words).to_string(),
        };
        let aim = if any(words, &["masterwork", "masterpiece"]) {
            3
        } else if any(words, &["fine", "quality", "best", "excellent", "sturdy", "well made"]) {
            2
        } else if any(words, &["crude", "rough", "quick", "makeshift", "simple"]) {
            0
        } else {
            1
        };
        let skill = match category.as_str() {
            "medicine" => "medicine",
            "magic" => "magic",
            _ => "crafting",
        };
        if category == "magic" && self.skill_rank(pid, "magic")? < 2 {
            return Ok(vec![format!("{pname} tries to make something with magic in it, but doesn't know how magic works well enough to bind it into anything.")]);
        }
        // Materials, by worth, from what they carry.
        let base = super::build::base_value(&category, "ordinary") as f64 * QUALITY[aim].3;
        let needed = (base * if repairing { 0.2 } else { 0.4 }).round().max(1.0) as i64;
        let mut stock: Vec<(i64, String, i64, i64)> = Vec::new();
        for c in inputs(&category) {
            let mut stmt = self
                .db
                .prepare("SELECT i.id, i.name, i.quantity, MAX(1, COALESCE(t.base_value, i.value)) FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND COALESCE(t.category, i.category) = ?2 AND i.equipped = 0 ORDER BY i.id")
                .map_err(err)?;
            let rows = stmt.query_map(params![pid, c], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?;
            for row in rows {
                let row = row.map_err(err)?;
                if Some(row.0) != with.as_ref().map(|w| w.0) {
                    stock.push(row);
                }
            }
        }
        let have: i64 = stock.iter().map(|s| s.2 * s.3).sum();
        let what = match &with {
            Some((_, n)) if repairing => format!("the {n}"),
            _ => product_name(words),
        };
        if have < needed {
            let kinds = inputs(&category).join(" or ");
            return Ok(vec![format!("{pname} sets out to {} {what}, but doesn't have enough to make it from ({kinds}).", if repairing { "repair" } else { "make" })]);
        }
        // Tools: carried, or a proper place to work.
        let has_tools: bool = self
            .db
            .query_row("SELECT COUNT(*) > 0 FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND COALESCE(t.category, i.category) = 'tools'", params![pid], |r| r.get(0))
            .map_err(err)?;
        let place: String = self.db.query_row("SELECT lower(name || ' ' || summary) FROM locations WHERE id = ?1", params![here], |r| r.get(0)).map_err(err)?;
        let workshop = ["forge", "smithy", "workshop", "kitchen", "laboratory", "alchem", "workbench", "apothecar", "tannery", "bakery"].iter().any(|w| place.contains(w));
        let tools = has_tools || workshop;
        let difficulty = 5.0 + QUALITY[aim].2 + if tools { 0.0 } else { 3.0 } + if repairing { -1.0 } else { 0.0 };
        let rank = self.effective_rank(pid, skill)?;
        let score = ability + growth::rank_bonus(rank);
        let c = self.check_once(referee, key, score, difficulty)?;
        let minutes = (hours_for(&category) * if repairing { 0.4 } else { 1.0 } * QUALITY[aim].3.max(1.0) * 60.0).round() as i64;
        // Materials go in whatever comes out; a bad failure wastes them.
        let use_up = if c.degree == Degree::Failure { needed / 2 } else { needed };
        let mut left = use_up;
        for (id, _, qty, value) in &stock {
            if left <= 0 {
                break;
            }
            let take = ((left as f64 / *value as f64).ceil() as i64).min(*qty);
            if take >= *qty {
                self.db.execute("DELETE FROM items WHERE id = ?1", params![id]).map_err(err)?;
            } else {
                self.db.execute("UPDATE items SET quantity = quantity - ?2 WHERE id = ?1", params![id, take]).map_err(err)?;
            }
            left -= take * value;
        }
        self.exert(pid, (minutes as f64 / 60.0 * 4.0).round() as i32)?;
        let t = self.advance(minutes)?;
        self.set_meta("rested", "1")?;
        let span = if minutes >= 60 { format!("{} hours", (minutes as f64 / 60.0).round()) } else { format!("{minutes} minutes") };
        let tier = |q: usize| [1, 2, 3, 4][q.min(3)];
        let outcome = match c.degree {
            Degree::CriticalSuccess => Some((aim + 1).min(3)),
            Degree::Success => Some(aim),
            Degree::Partial => Some(aim.saturating_sub(1)),
            Degree::Failure if aim > 0 && !repairing => Some(0),
            _ => None,
        };
        let mut line = format!("{pname} works at {} {what} for {span}, until {}{}: ", if repairing { "repairing" } else { "making" }, clock::describe(t), if tools { "" } else { ", without proper tools" });
        match outcome {
            Some(q) if repairing => {
                let (id, _) = with.clone().unwrap_or((0, String::new()));
                self.db.execute("UPDATE items SET quality = MAX(quality, ?2) WHERE id = ?1", params![id, QUALITY[q].1]).map_err(err)?;
                line += &format!("it's mended, now {}.", QUALITY[q].0);
            }
            Some(q) => {
                let gear = matches!(category.as_str(), "weapons" | "armor");
                self.db
                    .execute(
                        "INSERT INTO items (name, owner_id, category, value, quality, tier) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![what, pid, category, super::build::base_value(&category, "ordinary"), QUALITY[q].1, if gear { tier(q) } else { 0 }],
                    )
                    .map_err(err)?;
                line += &format!("it comes out {}.", QUALITY[q].0);
                // The tracker mustn't hand over a second one when the narration shows it made.
                let made = match self.meta("made")? {
                    Some(m) if self.meta("made_turn")?.as_deref() == Some(self.turn.as_str()) => format!("{m}|{what}"),
                    _ => what.clone(),
                };
                self.set_meta("made_turn", &self.turn)?;
                self.set_meta("made", &made)?;
            }
            None if c.degree == Degree::CriticalFailure => line += "it goes badly wrong, and the materials are ruined.",
            None => line += "it doesn't come together, and some of the materials are wasted.",
        }
        let mut lines = vec![line];
        if let Some(r) = self.practice(pid, skill, growth::lesson(super::referee::chance(score, difficulty)) * (minutes as f64 / 240.0).max(0.5), false, 5)? {
            lines.push(format!("{pname} has grown {r} at {skill}."));
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn making_needs_materials_and_uses_them_up() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.set_turn("t", "").unwrap();
        let none = w.craft(&mut Referee::seeded(1), "k0", p, "Wren", here, "make a spear", None, 6.0, false).unwrap();
        assert!(none[0].contains("doesn't have enough"), "{none:?}");
        w.db.execute("INSERT INTO items (name, owner_id, category, value, quantity) VALUES ('iron and ash wood', ?1, 'materials', 400, 2)", params![p]).unwrap();
        w.db.execute("INSERT INTO items (name, owner_id, category, value) VALUES ('smith''s hammer', ?1, 'tools', 120)", params![p]).unwrap();
        let before = w.now().unwrap();
        let lines = w.craft(&mut Referee::seeded(2), "k1", p, "Wren", here, "forge a spear", None, 9.0, false).unwrap();
        assert!(lines[0].contains("making a spear"), "{lines:?}");
        assert!(w.now().unwrap() >= before + 8 * 60);
        let left: i64 = w.db.query_row("SELECT COALESCE(SUM(quantity), 0) FROM items WHERE category = 'materials'", [], |r| r.get(0)).unwrap();
        assert!(left < 2, "materials used");
        assert_eq!(makes("brew a healing tonic"), "medicine");
        assert_eq!(product_name("I carefully forge a long spear."), "a long spear");
    }
}
