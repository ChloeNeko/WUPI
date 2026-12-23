//! What a theft came away with. The referee rules whether the hand was quick enough; the thing
//! itself is often one nobody had listed before ("the keys on her belt"), and it used to depend
//! on the tracker's wording whether it ever reached the pack: a critical success once left the
//! player with nothing (playtest, Dec 2026). A theft ruled a success now always leaves with
//! something: the victim's own listed item at once, or else what the narration shows being taken.
use super::delta::{Delta, Who};
use super::{Result, World, err, speech, words};
use rusqlite::params;
use serde::{Deserialize, Serialize};

const META: &str = "stolen";

/// A theft that succeeded on this turn, waiting for the narration to show what it was.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Loot {
    turn: String,
    /// Who has it: the player, or a companion sent to do it.
    by: i64,
    how: String,
    #[serde(default)]
    pub item: String,
}

fn bare(s: &str) -> Vec<String> {
    s.to_lowercase().replace('\u{2019}', "'").split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-').filter(|w| !w.is_empty()).map(String::from).collect()
}

/// The words that say what a thing is: "keys" in "small brass keys", both in "ring of keys".
fn heads(name: &str) -> Vec<String> {
    let all = bare(name);
    all.split(|w| w == "of").filter_map(|part| part.last()).map(|w| w.strip_suffix('s').filter(|s| s.len() > 2).unwrap_or(w).to_string()).collect()
}

fn same(a: &str, b: &str) -> bool {
    let b = heads(b);
    heads(a).iter().any(|w| b.contains(w))
}

/// The thing someone means to steal, from their own words: "lift the keys off her belt while she
/// pours" is after the keys. Nothing when they name nothing, or nothing a pack could hold.
fn wanted(text: &str) -> Option<String> {
    const TAKE: [&str; 21] = [
        "steal", "lift", "swipe", "snatch", "pinch", "nick", "pocket", "filch", "palm", "grab", "slip", "ease", "pluck", "cut", "unhook", "nab", "pilfer", "pickpocket", "take", "pull", "get",
    ];
    const SKIP: [&str; 14] = ["the", "a", "an", "some", "his", "her", "their", "its", "my", "that", "those", "these", "one", "both"];
    const STOP: [&str; 32] = [
        "off", "from", "out", "while", "without", "before", "after", "and", "when", "as", "with", "for", "into", "onto", "in", "on", "at", "under", "right", "quietly", "then", "to", "by", "away", "hanging", "beside",
        "behind", "that", "who", "he", "she", "they",
    ];
    const NOTHING: [&str; 44] = [
        "something", "anything", "whatever", "everything", "it", "them", "him", "her", "me", "stuff", "thing", "things", "belongings", "valuables", "kiss", "glance", "look", "peek", "moment", "breath", "attention", "heart", "show",
        "secret", "secrets", "advantage", "chance", "care", "time", "idea", "hand", "hands", "horse", "horses", "ship", "boat", "cart", "wagon", "carriage", "house", "pocket", "pockets", "close", "closer",
    ];
    let plain = speech::without(text);
    for clause in plain.split(['.', ',', ';', '!', '?', '\n', '(', ')']) {
        let w = bare(clause);
        for i in 0..w.len() {
            if !TAKE.contains(&w[i].as_str()) {
                continue;
            }
            let thing: Vec<&str> = w[i + 1..]
                .iter()
                .map(String::as_str)
                .skip_while(|x| SKIP.contains(x) || x.ends_with("'s") || x.ends_with("s'"))
                .take_while(|x| !STOP.contains(x) && !x.ends_with("'s"))
                .take(5)
                .collect();
            let Some(last) = thing.last() else { continue };
            let name = thing.join(" ");
            if !NOTHING.contains(last) && *last != "of" && !super::delta::is_money(&name) {
                return Some(name);
            }
        }
    }
    None
}

impl World {
    /// A theft just ruled a success. Something the victim is listed with changes hands now, and
    /// the line says so; anything else is kept for `secure` once it's been told.
    pub(super) fn settle_theft(&self, by: i64, victim: Option<i64>, how: &str, named: Option<&str>) -> Result<Option<String>> {
        let named = named.map(str::trim).filter(|n| !n.is_empty() && victim.is_none());
        let item = named.map(String::from).or_else(|| wanted(how)).unwrap_or_default();
        if let (Some(victim), false) = (victim, item.is_empty()) {
            let mut q = self.db.prepare_cached("SELECT id, name FROM items WHERE owner_id = ?1 AND category <> 'coins'").map_err(err)?;
            let held: Vec<(i64, String)> = q.query_map([victim], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)?;
            let mut hits = held.iter().filter(|(_, n)| same(n, &item));
            if let (Some((id, name)), None) = (hits.next(), hits.next()) {
                self.db.execute("UPDATE items SET owner_id = ?2, location_id = NULL, equipped = 0, for_sale = 0, dropped_at = NULL WHERE id = ?1", params![id, by]).map_err(err)?;
                return Ok(Some(format!("{} now has the {name}.", self.body_name(by)?)));
            }
        }
        let loot = Loot { turn: self.turn.clone(), by, how: how.to_string(), item };
        self.set_meta(META, &serde_json::to_string(&loot).map_err(|e| e.to_string())?)?;
        Ok(None)
    }

    /// What was stolen on the player's message `turn`, going by what they wrote when the ruling
    /// itself didn't name it.
    pub fn loot(&self, turn: &str, wrote: &str) -> Result<Option<Loot>> {
        let Some(mut loot) = self.meta(META)?.and_then(|j| serde_json::from_str::<Loot>(&j).ok()).filter(|l| !turn.is_empty() && l.turn == turn) else { return Ok(None) };
        if loot.item.is_empty() {
            loot.item = wanted(wrote).unwrap_or_default();
        }
        Ok((!loot.item.is_empty()).then_some(loot))
    }

    /// A new turn: whatever was stolen on an earlier one has been told by now. Kept any longer, it
    /// let something like it turn up in the middle of a later fight.
    pub(super) fn forget_theft(&self) -> Result<()> {
        let old = self.meta(META)?.is_some_and(|j| serde_json::from_str::<Loot>(&j).map_or(true, |l| l.turn != self.turn));
        if old {
            self.db.execute("DELETE FROM meta WHERE key = ?1", params![META]).map_err(err)?;
        }
        Ok(())
    }

    /// Whether this is what the thief just got away with, so it may turn up even mid-fight.
    pub(super) fn just_stolen(&self, item: &str) -> Result<bool> {
        Ok(self.meta(META)?.and_then(|j| serde_json::from_str::<Loot>(&j).ok()).is_some_and(|l| same(&l.item, item)))
    }
}

/// Makes sure what was stolen is among the changes of the reply that tells of it. `proposed` is
/// what the tracker said before anything was cleared out: its name for the thing is the better
/// one ("ring of keys"). The narration has the last word: when it says there was nothing to
/// take, or never mentions it, nothing is made up.
pub fn secure(mut kept: Vec<Delta>, proposed: &[Delta], loot: Option<&Loot>, player: Option<i64>, narration: &str) -> (Vec<Delta>, Option<String>) {
    let Some(loot) = loot else { return (kept, None) };
    let is_it = |d: &&Delta| match d {
        Delta::Gain { item, item_id: None, .. } => same(item, &loot.item) && !super::delta::is_money(item),
        _ => false,
    };
    // Picked up as a listed item, or already told right.
    if kept.iter().any(|d| is_it(&d) || matches!(d, Delta::Gain { item, .. } if same(item, &loot.item))) {
        return (kept, None);
    }
    let heads = heads(&loot.item);
    let cues: Vec<&str> = heads.iter().map(String::as_str).collect();
    let Some(quote) = narration.split_inclusive(['.', '!', '?', '\n']).map(str::trim).find(|s| words::affirms(s, &cues)) else { return (kept, None) };
    let named = proposed.iter().find(is_it).and_then(|d| match d {
        Delta::Gain { item, qty, .. } if words::any(narration, &[item.as_str()]) => Some((item.clone(), (*qty).max(1))),
        _ => None,
    });
    let (item, qty) = named.unwrap_or_else(|| (loot.item.clone(), 1));
    let who = if Some(loot.by) == player { Who::Name("player".into()) } else { Who::Id(loot.by) };
    let note = format!("the theft succeeded, so the {item} is kept");
    kept.push(Delta::Gain { who, item, item_id: None, qty, quote: quote.to_string() });
    (kept, Some(note))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thing_is_read_from_the_thiefs_own_words() {
        for (text, thing) in [
            ("lift keys off her belt while she pours", "keys"),
            ("I try to lift the keys off the barkeep's belt while he pours.", "keys"),
            ("I steal Oda's silver ring", "silver ring"),
            ("I slip a hand in and take the ring of keys from his coat", "ring of keys"),
            ("snatch the letter and run", "letter"),
        ] {
            assert_eq!(wanted(text).as_deref(), Some(thing), "{text}");
        }
        for text in ["I steal a glance at Oda", "I pick Oda's pocket", "I steal whatever she has", "steal some silver coins", "\"I'll steal your crown,\" I say", "steal the horse", "quietly"] {
            assert_eq!(wanted(text), None, "{text}");
        }
    }

    fn loot() -> Loot {
        Loot { turn: "p".into(), by: 1, how: String::new(), item: "keys".into() }
    }

    fn gain(item: &str, quote: &str) -> Delta {
        Delta::Gain { who: Who::Name("player".into()), item: item.into(), item_id: None, qty: 1, quote: quote.into() }
    }

    #[test]
    fn a_successful_theft_is_kept_however_it_is_worded() {
        let told = "Your fingers find the ring of keys hanging from Odda's belt. She doesn't feel a thing. You ease them free.";
        let (kept, note) = secure(vec![], &[gain("ring of keys", "Your fingers find the ring of keys")], Some(&loot()), Some(1), told);
        assert!(matches!(&kept[..], [Delta::Gain { item, quote, .. }] if item == "ring of keys" && told.contains(quote.as_str())), "{kept:?}");
        assert!(note.is_some());
        // The tracker missed it altogether.
        let (kept, _) = secure(vec![], &[], Some(&loot()), Some(1), told);
        assert!(matches!(&kept[..], [Delta::Gain { item, who: Who::Name(_), .. }] if item == "keys"), "{kept:?}");
        // Already there: never twice.
        assert_eq!(secure(vec![gain("ring of keys", "")], &[], Some(&loot()), Some(1), told).0.len(), 1);
        // A companion's hand, a companion's pack.
        assert!(matches!(&secure(vec![], &[], Some(&loot()), Some(9), told).0[..], [Delta::Gain { who: Who::Id(1), .. }]));
    }

    #[test]
    fn nothing_is_made_up() {
        assert!(secure(vec![], &[], None, Some(1), "You take the keys.").0.is_empty(), "no theft");
        assert!(secure(vec![], &[], Some(&loot()), Some(1), "Your fingers find no keys on her belt.").0.is_empty(), "the story says otherwise");
        assert!(secure(vec![], &[], Some(&loot()), Some(1), "Odda pours the cider.").0.is_empty(), "never mentioned");
    }
}
