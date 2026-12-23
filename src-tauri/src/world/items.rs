//! Things changing hands. A stack is one row with a count, so handing over part of it splits
//! the row: "I give her two potions" once handed over all five, and selling one of six knives
//! sold the six for the price of one.

use rusqlite::{params, OptionalExtension};

use super::amounts::Said;
use super::{err, Result, World};

/// Where something goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum To {
    Person(i64),
    /// A seller's stock.
    Stock(i64),
    /// Lying in a place.
    Ground(i64),
}

/// Stacks the engine itself took from this turn, as "turn|id,id": the narration tells of it, and
/// reading it must not take from them again (`settled_stack`).
const SETTLED: &str = "settled_stacks";

/// A name for more than one of something: "loaves of bread", "torches", "arrows".
fn plural(name: &str) -> String {
    let (head, rest) = name.find(" of ").map_or((name, ""), |i| name.split_at(i));
    let more = if head.ends_with('s') && !head.ends_with("ss") {
        head.to_string()
    } else if head.ends_with("knife") {
        format!("{}ves", &head[..head.len() - 2])
    } else if head.ends_with("loaf") {
        format!("{}ves", &head[..head.len() - 1])
    } else if ["ch", "sh", "x", "ss"].iter().any(|e| head.ends_with(e)) {
        format!("{head}es")
    } else if let Some(stem) = head.strip_suffix('y').filter(|s| !s.ends_with(['a', 'e', 'i', 'o', 'u'])) {
        format!("{stem}ies")
    } else {
        format!("{head}s")
    };
    more + rest
}

/// How the engine's lines name some of a stack: "the torch", "one torch", "3 torches".
pub(crate) fn some_of(name: &str, n: i64, have: i64) -> String {
    match n {
        1 if have <= 1 => format!("the {name}"),
        1 if plural(name) == name => format!("one of the {name}"),
        1 => format!("one {name}"),
        n if n >= have => format!("all {n} {}", plural(name)),
        n => format!("{n} {}", plural(name)),
    }
}

impl World {
    pub(crate) fn count_of(&self, item: i64) -> Result<i64> {
        Ok(self.db.query_row("SELECT quantity FROM items WHERE id = ?1", params![item], |r| r.get::<_, i64>(0)).optional().map_err(err)?.unwrap_or(1).max(1))
    }

    /// How many of a stack these words are about: everything, unless they say a number.
    pub(crate) fn asked_for(&self, item: i64, name: &str, words: &str) -> Result<(i64, i64)> {
        let have = self.count_of(item)?;
        let n = match super::amounts::how_many(words, name, have) {
            Said::Count(n) => n.clamp(1, have),
            Said::All | Said::Nothing => have,
        };
        Ok((n, have))
    }

    /// Moves `n` of an item to someone or somewhere, and returns the row they're in now. Whoever
    /// takes part of a stack has it with the rest of the same thing they carry. What's picked up
    /// isn't loose loot anymore (sim.rs `scavenge`), nor worn or for sale unless it's stock.
    pub(crate) fn hand_over(&self, item: i64, n: i64, to: To) -> Result<i64> {
        let have = self.count_of(item)?;
        let (owner, place, stock) = match to {
            To::Person(p) => (Some(p), None, false),
            To::Stock(p) => (Some(p), None, true),
            To::Ground(l) => (None, Some(l), false),
        };
        let part = n < have;
        let moved = if part {
            self.db.execute("UPDATE items SET quantity = quantity - ?2 WHERE id = ?1", params![item, n]).map_err(err)?;
            self.db
                .execute(
                    "INSERT INTO items (type_id, name, owner_id, location_id, quantity, quality, concealment, category, value, tier, for_sale, detail)
                     SELECT type_id, name, ?2, ?3, ?4, quality, concealment, category, value, tier, ?5, detail FROM items WHERE id = ?1",
                    params![item, owner, place, n, stock],
                )
                .map_err(err)?;
            self.db.last_insert_rowid()
        } else {
            self.db
                .execute("UPDATE items SET owner_id = ?2, location_id = ?3, equipped = 0, for_sale = ?4, dropped_at = NULL WHERE id = ?1", params![item, owner, place, stock])
                .map_err(err)?;
            item
        };
        let Some(owner) = owner else { return Ok(moved) };
        let same: Option<(i64, i64)> = self
            .db
            .query_row(
                "SELECT o.id, o.quantity FROM items o JOIN items i ON i.id = ?1 WHERE o.owner_id = ?2 AND o.id <> i.id AND o.equipped = 0 AND o.for_sale = i.for_sale AND o.name = i.name
                 AND o.type_id IS i.type_id AND o.quality = i.quality AND o.category = i.category AND o.value = i.value AND o.tier = i.tier AND o.detail = i.detail ORDER BY o.id LIMIT 1",
                params![moved, owner],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
        // Two single swords stay two swords, each to wear or sell on its own.
        let Some((into, _)) = same.filter(|(_, more)| part || n > 1 || *more > 1) else { return Ok(moved) };
        self.db.execute("UPDATE items SET quantity = quantity + ?2 WHERE id = ?1", params![into, n]).map_err(err)?;
        self.db.execute("DELETE FROM items WHERE id = ?1", params![moved]).map_err(err)?;
        Ok(into)
    }

    /// Notes that the engine took from this stack on this turn, when some of it is left.
    pub(crate) fn settle_stack(&self, item: i64) -> Result<()> {
        let kept = self.meta(SETTLED)?.and_then(|v| v.split_once('|').filter(|(t, _)| *t == self.turn).map(|(_, ids)| format!("{ids},"))).unwrap_or_default();
        self.set_meta(SETTLED, &format!("{}|{kept}{item}", self.turn))
    }

    /// Whether the engine already took from this stack on the turn being told now.
    pub(crate) fn settled_stack(&self, item: i64) -> Result<bool> {
        let Some(turn) = self.meta("resolved_turn")?.filter(|t| !t.is_empty()) else { return Ok(false) };
        let id = item.to_string();
        Ok(self.meta(SETTLED)?.is_some_and(|v| v.split_once('|').is_some_and(|(t, ids)| t == turn && ids.split(',').any(|i| i == id))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stacks_split_and_join_and_are_named_by_how_many() {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.db.execute("INSERT INTO items (id, name, location_id, quantity, category, dropped_at) VALUES (9, 'arrow', ?1, 12, 'weapons', 0)", params![here]).unwrap();
        let some = w.hand_over(9, 5, To::Person(p)).unwrap();
        assert_eq!((w.count_of(9).unwrap(), w.count_of(some).unwrap()), (7, 5));
        // The rest joins them.
        assert_eq!(w.hand_over(9, 7, To::Person(p)).unwrap(), some);
        assert_eq!(w.count_of(some).unwrap(), 12);
        let rows: i64 = w.db.query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1);
        // Two swords stay two swords.
        w.db.execute("INSERT INTO items (id, name, owner_id) VALUES (20, 'sword', ?1)", params![p]).unwrap();
        w.db.execute("INSERT INTO items (id, name, location_id) VALUES (21, 'sword', ?1)", params![here]).unwrap();
        assert_eq!(w.hand_over(21, 1, To::Person(p)).unwrap(), 21);

        for (name, n, have, said) in [
            ("torch", 1, 1, "the torch"),
            ("torch", 1, 4, "one torch"),
            ("torch", 3, 4, "3 torches"),
            ("arrows", 1, 4, "one of the arrows"),
            ("arrows", 4, 4, "all 4 arrows"),
            ("loaf of bread", 2, 5, "2 loaves of bread"),
            ("throwing knife", 2, 5, "2 throwing knives"),
        ] {
            assert_eq!(some_of(name, n, have), said);
        }
    }
}
