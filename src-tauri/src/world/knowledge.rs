//! Facts and beliefs: what happened, and who knows it.
//!
//! The world holds what's true; each knower holds what they believe, with how they came to know
//! it and how sure they are. Nobody is omniscient: the Performer and the narrator's <people> get
//! only a person's own beliefs.
//!
//! - **Witnesses.** When the referee resolves something notable (an attack, a killing, being
//!   caught stealing, a lie seen through, a threat), Rust records it as a fact and gives a belief
//!   to each named person who perceived it. A crowd seeds the town's hearsay instead: nobody
//!   tracks every drinker. No witness, no fact: what happens in the secret dungeon stays there.
//! - **Claims.** What someone is told becomes their belief, at the confidence the Performer
//!   judges (a lie the referee let through is believed; one it caught isn't).
//! - **Secrets are choices.** A person with a mind decides what to do with what they know about
//!   the player: keep it, tell someone, report it to the law, spread it, or use it as leverage.
//!   People without a mind gossip by rule.
//! - **Hearsay** is what a whole town has heard, as a share of it. It grows faster the juicier
//!   it is, dull talk dies out, and once a town is talking it travels along the roads at the
//!   setting's speed of news to towns further away. Each resident has either heard or not
//!   (stable per person), so the innkeeper who's heard stays heard.
//! - **The law.** A crime reported to it, witnessed by someone of it, or talked about by most
//!   of a town makes the culprit wanted there.

use std::collections::{BinaryHeap, HashMap, HashSet};

use rusqlite::{params, OptionalExtension};

use super::clock::DAY;
use super::{err, Result, World};

/// How far news travels in a day when the setting says nothing (word of mouth, riders).
pub const NEWS_KM_PER_DAY: f64 = 40.0;
/// Words that mark someone as the law.
const LAW: [&str; 12] = ["guard", "watch", "constable", "soldier", "sheriff", "patrol", "officer", "police", "marshal", "warden", "sentry", "knight"];

/// Something notable that just happened, for `witnessed`.
#[derive(Clone, Debug)]
pub struct FactIn {
    pub kind: String,
    pub summary: String,
    pub actor: Option<i64>,
    pub victim: Option<i64>,
    pub location: Option<i64>,
    /// 1 dull .. 5 the talk of the town.
    pub juice: i32,
    pub crime: bool,
}

#[derive(Clone, Debug)]
pub struct Belief {
    pub fact: i64,
    pub summary: String,
    pub how: String,
    pub confidence: i32,
    pub crime: bool,
    pub juice: i32,
    pub acted: String,
}

/// FNV-1a, stable across Rust versions (saved to the world).
fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in s.bytes() {
        h ^= byte as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Whether one particular person has heard one particular piece of talk: a stable draw, so
/// someone who has heard stays heard.
fn stable_draw(a: i64, b: i64) -> f64 {
    (fnv(&format!("{a}:{b}")) % 10_000) as f64 / 10_000.0
}

fn belief_words(b: &Belief) -> String {
    let lead = match (b.how.as_str(), b.confidence) {
        ("saw", _) => "saw it happen",
        ("rumor", _) => "has heard talk",
        (_, c) if c >= 80 => "was told, and believes it",
        (_, c) if c >= 50 => "was told, and half believes it",
        _ => "was told, and doubts it",
    };
    format!("{lead}: {}", b.summary.trim_end_matches('.'))
}

impl World {
    fn is_law(&self, id: i64) -> Result<bool> {
        let (name, detail): (String, String) = self.db.query_row("SELECT name, detail FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        let text = format!("{name} {detail}").to_lowercase();
        Ok(LAW.iter().any(|w| text.split(|c: char| !c.is_alphanumeric()).any(|t| t == *w || t == format!("{w}s") || t == format!("{w}man") || t == format!("{w}men"))))
    }

    fn settlement_id(&self, loc: Option<i64>) -> Result<Option<i64>> {
        match loc {
            Some(l) => Ok(self.settlement_of(l)?.map(|s| s.location_id)),
            None => Ok(None),
        }
    }

    fn add_fact(&self, f: &FactIn, publicity: &str) -> Result<i64> {
        self.db
            .execute(
                "INSERT INTO facts (at, kind, summary, actor_id, victim_id, location_id, publicity, juice, crime) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![self.now()?, f.kind, f.summary.trim(), f.actor, f.victim, f.location, publicity, f.juice.clamp(1, 5), f.crime],
            )
            .map_err(err)?;
        Ok(self.db.last_insert_rowid())
    }

    fn believe(&self, knower: i64, fact: i64, how: &str, confidence: i32, from: Option<i64>) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO beliefs (entity_id, fact_id, how, confidence, at, from_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(entity_id, fact_id) DO UPDATE SET confidence = MAX(confidence, excluded.confidence)",
                params![knower, fact, how, confidence.clamp(0, 100), self.now()?, from],
            )
            .map_err(err)?;
        Ok(())
    }

    /// Adds to how much of a town has heard something.
    pub fn seed_hearsay(&self, settlement: i64, fact: i64, amount: f64) -> Result<()> {
        if amount <= 0.0 {
            return Ok(());
        }
        self.db
            .execute(
                "INSERT INTO hearsay (location_id, fact_id, reach, at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(location_id, fact_id) DO UPDATE SET reach = MIN(1.0, reach + excluded.reach)",
                params![settlement, fact, amount.min(1.0), self.now()?],
            )
            .map_err(err)?;
        Ok(())
    }

    fn make_wanted(&self, settlement: i64, who: i64, fact: i64) -> Result<()> {
        self.db
            .execute("INSERT OR IGNORE INTO wanted (location_id, entity_id, fact_id, at) VALUES (?1, ?2, ?3, ?4)", params![settlement, who, fact, self.now()?])
            .map_err(err)?;
        Ok(())
    }

    /// Records something notable and who perceived it (ids of whoever was there and could see:
    /// named people believe it firsthand; a group adds to the town's hearsay by its size). A
    /// named member of the law seeing a crime makes the culprit wanted, unless they have a mind
    /// of their own, in which case it's their choice (see `act_on_secret`). Returns the fact, or
    /// None when nobody saw. Call with the turn set.
    pub fn witnessed(&self, f: &FactIn, witnesses: &[i64]) -> Result<Option<i64>> {
        // In disguise, it was a stranger who did it, except to those who saw through it.
        let (masked, knew) = self.mask_fact(&mut super::referee::Referee::new(), f, witnesses)?;
        if masked.actor != f.actor {
            if let Some(pid) = f.actor {
                for &w in &knew {
                    self.learn_claim(w, &format!("{} (it was them, in disguise)", f.summary.trim_end_matches('.')), 95, Some(pid), f.crime, f.juice)?;
                }
            }
            return self.witnessed_as_is(&masked, witnesses);
        }
        self.witnessed_as_is(f, witnesses)
    }

    fn witnessed_as_is(&self, f: &FactIn, witnesses: &[i64]) -> Result<Option<i64>> {
        let mut named = Vec::new();
        let mut crowd = 0;
        for &w in witnesses {
            let (kind, count, alive): (String, i32, bool) =
                self.db.query_row("SELECT kind, count, alive FROM entities WHERE id = ?1", params![w], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
            if !alive || Some(w) == f.actor {
                continue;
            }
            if kind == "group" {
                crowd += count.max(1);
            } else {
                named.push(w);
            }
        }
        if named.is_empty() && crowd == 0 {
            return Ok(None);
        }
        let publicity = if crowd >= 5 || named.len() >= 4 { "public" } else { "private" };
        let id = self.add_fact(f, publicity)?;
        let town = self.settlement_id(f.location)?;
        for &w in &named {
            self.believe(w, id, "saw", 100, None)?;
            // People without a mind talk, by rule. People with one decide.
            if !self.is_minded(w)? {
                if let Some(t) = town {
                    self.seed_hearsay(t, id, 0.02 * f.juice as f64)?;
                }
                if f.crime && self.is_law(w)? && let (Some(t), Some(culprit)) = (town, f.actor) {
                    self.make_wanted(t, culprit, id)?;
                }
            }
        }
        if let Some(t) = town {
            self.seed_hearsay(t, id, (crowd as f64 * 0.012 * f.juice as f64).min(0.4))?;
        }
        Ok(Some(id))
    }

    /// Something someone was told and now believes, at a confidence from 0 to 100.
    pub fn learn_claim(&self, knower: i64, what: &str, confidence: i32, about: Option<i64>, crime: bool, juice: i32) -> Result<i64> {
        let loc: Option<i64> = self.db.query_row("SELECT location_id FROM entities WHERE id = ?1", params![knower], |r| r.get(0)).map_err(err)?;
        let f = FactIn { kind: "claim".into(), summary: what.trim().to_string(), actor: about, victim: None, location: loc, juice, crime };
        let id = self.add_fact(&f, "private")?;
        self.believe(knower, id, "told", confidence, None)?;
        Ok(id)
    }

    /// What someone believes that involves `subject` (as the one who did it, or to whom it was
    /// done), most important first: firsthand and told beliefs, plus town talk they've heard.
    pub fn beliefs_about(&self, knower: i64, subject: i64, n: usize) -> Result<Vec<Belief>> {
        let mut out: Vec<Belief> = {
            let mut stmt = self
                .db
                .prepare(
                    "SELECT f.id, f.summary, b.how, b.confidence, f.crime, f.juice, b.acted FROM beliefs b JOIN facts f ON f.id = b.fact_id
                     WHERE b.entity_id = ?1 AND (f.actor_id = ?2 OR f.victim_id = ?2) ORDER BY f.crime DESC, f.juice DESC, b.at DESC",
                )
                .map_err(err)?;
            let rows = stmt
                .query_map(params![knower, subject], |r| {
                    Ok(Belief { fact: r.get(0)?, summary: r.get(1)?, how: r.get(2)?, confidence: r.get(3)?, crime: r.get(4)?, juice: r.get(5)?, acted: r.get(6)? })
                })
                .map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let loc: Option<i64> = self.db.query_row("SELECT location_id FROM entities WHERE id = ?1", params![knower], |r| r.get(0)).optional().map_err(err)?.flatten();
        if let Some(town) = self.settlement_id(loc)? {
            let have: HashSet<i64> = out.iter().map(|b| b.fact).collect();
            let mut stmt = self
                .db
                .prepare("SELECT f.id, f.summary, f.crime, f.juice, h.reach FROM hearsay h JOIN facts f ON f.id = h.fact_id WHERE h.location_id = ?1 AND (f.actor_id = ?2 OR f.victim_id = ?2)")
                .map_err(err)?;
            let rows: Vec<(i64, String, bool, i32, f64)> =
                stmt.query_map(params![town, subject], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
            for (fact, summary, crime, juice, reach) in rows {
                if !have.contains(&fact) && stable_draw(knower, fact) < reach {
                    out.push(Belief { fact, summary, how: "rumor".into(), confidence: 50, crime, juice, acted: String::new() });
                }
            }
        }
        out.truncate(n);
        Ok(out)
    }

    /// A person's beliefs about the player, as lines for prompts.
    pub fn knows_lines(&self, knower: i64, player: i64, n: usize) -> Result<Vec<String>> {
        Ok(self.beliefs_about(knower, player, n)?.iter().map(belief_words).collect())
    }

    /// What a person with a mind does with the most pressing thing they know about the player
    /// that they haven't acted on yet: keep, tell (a friend), report (to the law), spread (to
    /// anyone who'll listen) or blackmail (hold it over them; they say what they want). Returns
    /// what happened, for logs. Call with the turn set.
    pub fn act_on_secret(&self, knower: i64, player: i64, action: &str) -> Result<Option<String>> {
        if !matches!(action, "keep" | "tell" | "report" | "spread" | "blackmail") {
            return Ok(None);
        }
        let Some(b) = self.beliefs_about(knower, player, 8)?.into_iter().find(|b| b.acted.is_empty() && b.how != "rumor") else { return Ok(None) };
        let loc: Option<i64> = self.db.query_row("SELECT location_id FROM entities WHERE id = ?1", params![knower], |r| r.get(0)).map_err(err)?;
        let town = self.settlement_id(loc)?;
        let acted = match action {
            "keep" => "kept",
            "tell" => "told",
            "report" => "reported",
            "spread" => "spread",
            _ => "blackmail",
        };
        self.db.execute("UPDATE beliefs SET acted = ?3 WHERE entity_id = ?1 AND fact_id = ?2", params![knower, b.fact, acted]).map_err(err)?;
        if let Some(t) = town {
            match action {
                "tell" => self.seed_hearsay(t, b.fact, 0.04)?,
                "spread" => self.seed_hearsay(t, b.fact, 0.08 + 0.04 * b.juice as f64)?,
                "report" => {
                    self.seed_hearsay(t, b.fact, 0.03)?;
                    if b.crime && b.confidence >= 50 {
                        self.make_wanted(t, player, b.fact)?;
                    }
                }
                _ => {}
            }
        }
        Ok(Some(format!("{acted}: {}", b.summary)))
    }

    /// Lets news move: town talk grows (faster the juicier), dull talk dies out, a crime most of
    /// a town is talking about reaches the law, and once a town is talking the news travels the
    /// roads to towns further off at the setting's speed of news. Cheap; call every turn with the
    /// turn set.
    pub fn spread_news(&self) -> Result<()> {
        let now = self.now()?;
        let rows: Vec<(i64, i64, f64, i64, i32, bool, Option<i64>, i64)> = {
            let mut stmt = self
                .db
                .prepare("SELECT h.location_id, h.fact_id, h.reach, h.at, f.juice, f.crime, f.actor_id, f.at FROM hearsay h JOIN facts f ON f.id = h.fact_id")
                .map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let speed: f64 = self.meta("news_km_per_day")?.and_then(|v| v.parse().ok()).unwrap_or(NEWS_KM_PER_DAY);
        // Talk that travels: (town, fact, how far it has had time to go).
        let mut travels: Vec<(i64, i64, f64)> = Vec::new();
        for (town, fact, reach, at, juice, crime, actor, happened) in rows {
            let days = (now - at) as f64 / DAY as f64;
            if days < 0.04 {
                continue;
            }
            let r = if juice <= 1 {
                reach * 0.8f64.powf(days)
            } else {
                let k = 0.12 * juice as f64;
                (reach + k * reach * (1.0 - reach) * days.min(10.0)).min(0.98)
            };
            if r < 0.02 {
                self.db.execute("DELETE FROM hearsay WHERE location_id = ?1 AND fact_id = ?2", params![town, fact]).map_err(err)?;
                continue;
            }
            // Talk the whole town already has can't grow: rewriting it every turn changes nothing
            // and only fills the undo journal.
            if (r - reach).abs() > 1e-9 {
                self.db.execute("UPDATE hearsay SET reach = ?3, at = ?4 WHERE location_id = ?1 AND fact_id = ?2", params![town, fact, r, now]).map_err(err)?;
            }
            if crime && juice >= 3 && r >= 0.6 && let Some(who) = actor {
                self.make_wanted(town, who, fact)?;
            }
            if r >= 0.3 && juice >= 2 {
                travels.push((town, fact, (now - happened) as f64 / DAY as f64 * speed));
            }
        }
        // The roads out of each talking town are walked once, as far as its furthest news has
        // gone, instead of once per piece of news.
        let mut far: HashMap<i64, f64> = HashMap::new();
        for (town, _, km) in &travels {
            let best = far.entry(*town).or_insert(0.0);
            *best = best.max(*km);
        }
        let mut around: HashMap<i64, Vec<(i64, f64)>> = HashMap::new();
        for (town, km) in far {
            around.insert(town, self.towns_within(town, km)?);
        }
        for (town, fact, km) in travels {
            for &(other, d) in around.get(&town).into_iter().flatten() {
                if d > km {
                    continue;
                }
                let has: bool = self.db.query_row("SELECT COUNT(*) > 0 FROM hearsay WHERE location_id = ?1 AND fact_id = ?2", params![other, fact], |x| x.get(0)).map_err(err)?;
                if !has {
                    self.seed_hearsay(other, fact, 0.04)?;
                }
            }
        }
        Ok(())
    }

    /// Other settlements within `km` by known and unknown roads alike (news doesn't need a map),
    /// with their distance. Bounded, so a big world stays cheap.
    fn towns_within(&self, town: i64, km: f64) -> Result<Vec<(i64, f64)>> {
        if km <= 0.0 {
            return Ok(Vec::new());
        }
        #[derive(PartialEq)]
        struct Node(f64, i64);
        impl Eq for Node {}
        impl PartialOrd for Node {
            fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(o))
            }
        }
        impl Ord for Node {
            fn cmp(&self, o: &Self) -> std::cmp::Ordering {
                o.0.partial_cmp(&self.0).unwrap_or(std::cmp::Ordering::Equal)
            }
        }
        // Everything inside the town starts at distance 0.
        let mut start = vec![town];
        let mut stmt = self.db.prepare("SELECT id FROM locations WHERE parent_id = ?1").map_err(err)?;
        let mut i = 0;
        while i < start.len() && start.len() < 200 {
            let kids: Vec<i64> = stmt.query_map(params![start[i]], |r| r.get(0)).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
            start.extend(kids);
            i += 1;
        }
        let mut dist: HashMap<i64, f64> = HashMap::new();
        let mut heap = BinaryHeap::new();
        for s in &start {
            dist.insert(*s, 0.0);
            heap.push(Node(0.0, *s));
        }
        let mut routes = self.db.prepare("SELECT a, b, distance_km FROM routes WHERE a = ?1 OR b = ?1").map_err(err)?;
        let mut found: HashMap<i64, f64> = HashMap::new();
        let mut visited = 0;
        while let Some(Node(d, at)) = heap.pop() {
            visited += 1;
            if visited > 400 || d > km {
                break;
            }
            if dist.get(&at).is_some_and(|best| *best < d) {
                continue;
            }
            if let Some(s) = self.settlement_of(at)?.map(|s| s.location_id) && s != town {
                found.entry(s).or_insert(d);
            }
            let next: Vec<(i64, i64, f64)> = routes.query_map(params![at], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
            for (a, b, len) in next {
                let to = if a == at { b } else { a };
                let nd = d + len.max(0.1);
                if nd <= km && dist.get(&to).is_none_or(|best| nd < *best) {
                    dist.insert(to, nd);
                    heap.push(Node(nd, to));
                }
            }
        }
        Ok(found.into_iter().collect())
    }

    /// The narrator's <rumor> for where the player is: whether the law here wants them, and what
    /// this town says about them, by how many have heard. Only when it changed since the narrator
    /// was last told. Call with the turn set.
    pub fn rumor_note(&self, loc: i64, player: i64, player_name: &str) -> Result<Option<String>> {
        let Some(town) = self.settlement_id(Some(loc))? else { return Ok(None) };
        let mut lines = Vec::new();
        {
            let mut stmt = self
                .db
                .prepare("SELECT f.summary FROM wanted w JOIN facts f ON f.id = w.fact_id WHERE w.location_id = ?1 AND w.entity_id = ?2 ORDER BY f.juice DESC LIMIT 2")
                .map_err(err)?;
            let crimes: Vec<String> = stmt.query_map(params![town, player], |r| r.get(0)).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
            if !crimes.is_empty() {
                lines.push(format!("The law here is looking for {player_name}, for this: {}", crimes.iter().map(|c| c.trim_end_matches('.')).collect::<Vec<_>>().join("; ")));
            }
        }
        let mut stmt = self
            .db
            .prepare(
                "SELECT f.summary, h.reach, f.kind = 'rumor' FROM hearsay h JOIN facts f ON f.id = h.fact_id
                 WHERE h.location_id = ?1 AND (f.actor_id = ?2 OR f.victim_id = ?2 OR f.kind = 'rumor') AND h.reach >= 0.15 ORDER BY f.kind = 'rumor', f.juice DESC, h.reach DESC LIMIT 4",
            )
            .map_err(err)?;
        let talk: Vec<(String, f64, bool)> = stmt.query_map(params![town, player], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
        for (summary, reach, rumor) in talk {
            if rumor {
                lines.push(format!("People here are saying: {}", summary.trim_end_matches('.')));
                continue;
            }
            let who = if reach >= 0.7 {
                "Most people here have heard"
            } else if reach >= 0.4 {
                "Many people here have heard"
            } else {
                "A few people here have heard"
            };
            lines.push(format!("{who} that {}", summary.trim_end_matches('.')));
        }
        if lines.is_empty() {
            return Ok(None);
        }
        let text = format!("<rumor>\n{}\n</rumor>", lines.join("\n"));
        let key = format!("shown_rumor:{town}");
        let stamp = format!("{:x}", fnv(&text));
        if self.meta(&key)?.as_deref() == Some(stamp.as_str()) {
            return Ok(None);
        }
        self.set_meta(&key, &stamp)?;
        Ok(Some(text))
    }

    /// Whether `attacker` already started a fight with `victim` (so killing them later is still
    /// on the one who started it, even though they were fighting back by then).
    pub fn started_fight(&self, attacker: i64, victim: i64) -> Result<bool> {
        self.db
            .query_row("SELECT COUNT(*) > 0 FROM facts WHERE kind IN ('assault', 'brawl') AND actor_id = ?1 AND victim_id = ?2", params![attacker, victim], |r| r.get(0))
            .map_err(err)
    }

    pub fn place_name(&self, loc: Option<i64>) -> Result<String> {
        Ok(match loc {
            Some(l) => self.db.query_row("SELECT name FROM locations WHERE id = ?1", params![l], |r| r.get(0)).optional().map_err(err)?.unwrap_or_default(),
            None => String::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::clock::WEEK;

    /// Harrowmere with the Lantern inside it, Saltmarsh 60 km down the road, and Farwick 600 km off.
    fn world() -> (World, i64, i64, i64, i64, i64) {
        let w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Harrowmere", 2, "authored").unwrap();
        w.add_settlement(town, 2, 2).unwrap();
        let inn = w.add_location(Some(town), "building", "The Lantern", 0, "authored").unwrap();
        let salt = w.add_location(None, "settlement", "Saltmarsh", 2, "authored").unwrap();
        w.add_settlement(salt, 2, 2).unwrap();
        let far = w.add_location(None, "settlement", "Farwick", 2, "authored").unwrap();
        w.add_settlement(far, 2, 2).unwrap();
        w.add_route(town, salt, "road", 60.0, 1).unwrap();
        w.add_route(salt, far, "road", 600.0, 1).unwrap();
        let p = w.add_entity("player", "Wren", Some(inn), 2).unwrap();
        (w, town, inn, salt, far, p)
    }

    fn npc(w: &World, name: &str, loc: i64, detail: &str, minded: bool) -> i64 {
        let id = w.add_entity("npc", name, Some(loc), 2).unwrap();
        w.db.execute("UPDATE entities SET detail = ?2 WHERE id = ?1", params![id, detail]).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![id]).unwrap();
        if minded {
            w.seed_mind(id, "Shrewd and patient.", &[], "").unwrap();
        }
        id
    }

    fn theft(p: i64, victim: i64, inn: i64) -> FactIn {
        FactIn { kind: "theft".into(), summary: "Wren was caught stealing from Oda at The Lantern.".into(), actor: Some(p), victim: Some(victim), location: Some(inn), juice: 3, crime: true }
    }

    #[test]
    fn no_witness_no_fact_and_only_witnesses_know() {
        let (w, _, inn, salt, _, p) = world();
        let oda = npc(&w, "Oda", inn, "the barkeep", true);
        let elsewhere = npc(&w, "Mira", salt, "a fishwife", true);
        assert!(w.witnessed(&theft(p, oda, inn), &[]).unwrap().is_none(), "the secret dungeon stays secret");
        w.witnessed(&theft(p, oda, inn), &[oda]).unwrap().unwrap();
        assert_eq!(w.knows_lines(oda, p, 5).unwrap(), vec!["saw it happen: Wren was caught stealing from Oda at The Lantern".to_string()]);
        assert!(w.knows_lines(elsewhere, p, 5).unwrap().is_empty(), "nobody is omniscient");
    }

    #[test]
    fn a_guard_who_sees_a_crime_makes_you_wanted_unless_he_has_his_own_plans() {
        let (w, town, inn, _, _, p) = world();
        let oda = npc(&w, "Oda", inn, "the barkeep", true);
        let pell = npc(&w, "Pell", inn, "a watchman", false);
        w.witnessed(&theft(p, oda, inn), &[oda, pell]).unwrap();
        assert!(w.rumor_note(inn, p, "Wren").unwrap().unwrap().contains("The law here is looking for Wren"));

        let (w, _, inn, _, _, p) = world();
        let oda = npc(&w, "Oda", inn, "the barkeep", true);
        let holt = npc(&w, "Captain Holt", inn, "captain of the watch, takes bribes", true);
        w.witnessed(&theft(p, oda, inn), &[oda, holt]).unwrap();
        let n: i64 = w.db.query_row("SELECT COUNT(*) FROM wanted", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "Holt has a mind: reporting is his choice");
        assert_eq!(w.act_on_secret(holt, p, "blackmail").unwrap().unwrap(), "blackmail: Wren was caught stealing from Oda at The Lantern.");
        assert!(w.act_on_secret(holt, p, "report").unwrap().is_none(), "already acted on");
        let _ = town;
    }

    #[test]
    fn reporting_makes_you_wanted_and_spreading_starts_the_talk() {
        let (w, town, inn, _, _, p) = world();
        let oda = npc(&w, "Oda", inn, "the barkeep", true);
        w.witnessed(&theft(p, oda, inn), &[oda]).unwrap();
        w.act_on_secret(oda, p, "report").unwrap();
        let n: i64 = w.db.query_row("SELECT COUNT(*) FROM wanted WHERE location_id = ?1 AND entity_id = ?2", params![town, p], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn juicy_news_grows_travels_the_roads_and_dull_talk_dies() {
        let (w, town, inn, salt, far, p) = world();
        let oda = npc(&w, "Oda", inn, "the barkeep", true);
        let mut big = theft(p, oda, inn);
        big.kind = "killing".into();
        big.summary = "Wren killed a man at The Lantern.".into();
        big.juice = 5;
        let f = w.witnessed(&big, &[oda]).unwrap().unwrap();
        w.act_on_secret(oda, p, "spread").unwrap();
        let reach = |l: i64| -> f64 { w.db.query_row("SELECT COALESCE((SELECT reach FROM hearsay WHERE location_id = ?1 AND fact_id = ?2), 0)", params![l, f], |r| r.get(0)).unwrap() };
        let start = reach(town);
        for _ in 0..7 {
            w.advance(DAY).unwrap();
            w.spread_news().unwrap();
        }
        assert!(reach(town) > 0.6 && reach(town) > start, "the whole town is talking: {}", reach(town));
        assert!(reach(salt) > 0.0, "and the next town over has heard");
        assert_eq!(reach(far), 0.0, "Farwick is 15 days off at a rider's pace");
        let wanted: i64 = w.db.query_row("SELECT COUNT(*) FROM wanted WHERE location_id = ?1", params![town], |r| r.get(0)).unwrap();
        assert_eq!(wanted, 1, "a killing most of the town knows about reaches the law");
        let rumor = w.rumor_note(inn, p, "Wren").unwrap().unwrap();
        assert!(rumor.contains("Most people here have heard that Wren killed a man"), "{rumor}");
        assert!(w.rumor_note(inn, p, "Wren").unwrap().is_none(), "told once until it changes");

        // Gossip about nothing much fades.
        let dull = FactIn { kind: "deed".into(), summary: "Wren tipped the barkeep well.".into(), actor: Some(p), victim: None, location: Some(inn), juice: 1, crime: false };
        let d = w.witnessed(&dull, &[oda]).unwrap().unwrap();
        w.seed_hearsay(town, d, 0.2).unwrap();
        w.advance(3 * WEEK).unwrap();
        w.spread_news().unwrap();
        let left: i64 = w.db.query_row("SELECT COUNT(*) FROM hearsay WHERE fact_id = ?1", params![d], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn residents_who_have_heard_stay_heard() {
        let (w, town, inn, _, _, p) = world();
        let oda = npc(&w, "Oda", inn, "the barkeep", true);
        let f = w.witnessed(&theft(p, oda, inn), &[oda]).unwrap().unwrap();
        w.seed_hearsay(town, f, 0.5).unwrap();
        let folk: Vec<i64> = (0..40).map(|i| npc(&w, &format!("Local {i}"), inn, "a local", true)).collect();
        let heard: Vec<bool> = folk.iter().map(|&n| !w.beliefs_about(n, p, 3).unwrap().is_empty()).collect();
        let count = heard.iter().filter(|h| **h).count();
        assert!(count > 8 && count < 32, "about half: {count}");
        let again: Vec<bool> = folk.iter().map(|&n| !w.beliefs_about(n, p, 3).unwrap().is_empty()).collect();
        assert_eq!(heard, again);
    }

    #[test]
    fn claims_are_believed_at_their_confidence() {
        let (w, _, inn, _, _, p) = world();
        let oda = npc(&w, "Oda", inn, "the barkeep", true);
        w.learn_claim(oda, "Wren says she's a courier for the harbormaster.", 35, Some(p), false, 1).unwrap();
        assert_eq!(w.knows_lines(oda, p, 3).unwrap()[0], "was told, and doubts it: Wren says she's a courier for the harbormaster");
    }
}
