//! The Developer: the wider world moving at the scale of towns and factions, every few days of
//! story time. The AI judges how places and groups shifted and what people are saying; Rust
//! turns that into capped numbers (prosperity, unrest, danger, scarcity, faction strength) and
//! into hearsay that spreads like any other. What happened is logged at each place, unseen, and
//! surfaces when the player is there to hear of it.
//!
//! Places rotate: the ones longest without a report go first, so a big world stays cheap.

use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

use super::clock::DAY;
use super::referee::Referee;
use super::{err, Result, World};

pub const GOODS: [&str; 10] = ["food", "drink", "tools", "weapons", "armor", "materials", "luxury", "medicine", "labor", "lodging"];
const PLACES_PER_REPORT: usize = 5;
const DEFAULT_EVERY_DAYS: i64 = 3;

#[derive(Deserialize, Default, Debug, Clone)]
pub struct PlaceShift {
    pub id: i64,
    #[serde(default)]
    pub prosperity: i32,
    #[serde(default)]
    pub unrest: i32,
    #[serde(default)]
    pub danger: i32,
    #[serde(default)]
    pub short: Vec<String>,
    #[serde(default)]
    pub plenty: Vec<String>,
    #[serde(default)]
    pub what: String,
}

#[derive(Deserialize, Default, Debug, Clone)]
pub struct FactionShift {
    pub id: i64,
    #[serde(default)]
    pub strength: i32,
    #[serde(rename = "move", default)]
    pub moved: String,
}

#[derive(Deserialize, Default, Debug, Clone)]
pub struct RumorIn {
    pub place: i64,
    pub text: String,
    /// Asked for so the Developer weighs how true its rumor is; never written down where anyone
    /// in the world could read it (the whole answer is in the session log).
    #[serde(default)]
    #[allow(dead_code)]
    pub truth: String,
}

#[derive(Deserialize, Default, Debug, Clone)]
pub struct Development {
    #[serde(default)]
    pub places: Vec<PlaceShift>,
    #[serde(default)]
    pub factions: Vec<FactionShift>,
    #[serde(default)]
    pub rumors: Vec<RumorIn>,
}

fn ids(v: &[i64]) -> Value {
    if v.is_empty() { json!({ "type": "integer", "enum": [0] }) } else { json!({ "type": "integer", "enum": v }) }
}

/// The Developer's answer, with ids limited to what it was shown.
pub fn dev_schema(places: &[i64], factions: &[i64]) -> Value {
    let shift = json!({ "type": "integer", "minimum": -2, "maximum": 2 });
    let goods = json!({ "type": "array", "maxItems": 3, "items": { "enum": GOODS } });
    let mut props = json!({
        "places": { "type": "array", "maxItems": places.len().max(1), "items": {
            "type": "object",
            "properties": { "id": ids(places), "prosperity": shift, "unrest": shift, "danger": shift, "short": goods, "plenty": goods, "what": { "type": "string", "maxLength": 300 } },
            "required": ["id", "prosperity", "unrest", "danger", "short", "plenty", "what"]
        } },
        "rumors": { "type": "array", "maxItems": 4, "items": {
            "type": "object",
            "properties": { "place": ids(places), "text": { "type": "string", "maxLength": 200 }, "truth": { "enum": ["true", "half", "false"] } },
            "required": ["place", "text", "truth"]
        } }
    });
    let mut required = vec!["places", "rumors"];
    if !factions.is_empty() {
        props["factions"] = json!({ "type": "array", "maxItems": factions.len(), "items": {
            "type": "object",
            "properties": { "id": ids(factions), "strength": { "type": "integer", "minimum": -1, "maximum": 1 }, "move": { "type": "string", "maxLength": 200 } },
            "required": ["id", "strength", "move"]
        } });
        required.insert(1, "factions");
    }
    json!({ "type": "object", "properties": props, "required": required })
}

fn word(v: f64, bands: &[(f64, &'static str)]) -> &'static str {
    bands.iter().find(|(limit, _)| v <= *limit).map(|b| b.1).unwrap_or(bands.last().map(|b| b.1).unwrap_or(""))
}

fn tidy(t: &str, max: usize) -> String {
    let t: String = t.split_whitespace().collect::<Vec<_>>().join(" ").replace(['\u{2014}', '\u{2013}'], ", ").replace(['<', '>'], "");
    if t.chars().count() > max { t.chars().take(max).collect() } else { t }
}

/// Which way a stretch of time went for a place. The dice say, not the Developer: left to itself
/// it makes every report a little worse than the last. A troubled place is likelier to ease and a
/// thriving one to slip, and only something already under way can turn or settle.
fn course(referee: &mut Referee, prosperity: f64, unrest: i32, under_way: bool, days: i64) -> &'static str {
    let troubled = unrest >= 6 || prosperity < 0.85;
    let old = if under_way { 1.0 } else { 0.0 };
    referee
        .pick(&[
            (if days >= 10 { 0.2 } else { 0.4 }, "holds"),
            (if troubled { 0.25 } else { 0.15 }, "better"),
            (if troubled { 0.1 } else if prosperity > 1.3 { 0.25 } else { 0.15 }, "worse"),
            (0.1 * old, "turns"),
            (if troubled { 0.2 } else { 0.12 } * old, "settles"),
            (0.1, "new"),
        ])
        .copied()
        .unwrap_or("holds")
}

/// What a development is about, so the news of a region isn't the same story of trade and
/// taxes every few days.
const ABOUT: [&str; 12] = ["trade", "weather and harvest", "who holds power", "faith and custom", "crime", "sickness and health", "building and repair", "newcomers", "craft and learning", "wild things nearby", "neighbors and borders", "an old matter resurfacing"];
/// How many of the last subjects can't come again.
const FRESH: usize = 5;

impl World {
    /// What sort of thing moved a place this time and how strongly, as attributes of its
    /// <place>. Nothing for a place where everyday life goes on, and no subject for most of what
    /// carries on from before: that already has one.
    fn moved_by(&self, referee: &mut Referee, course: &str) -> Result<String> {
        if course == "holds" {
            return Ok(String::new());
        }
        let force = referee.pick(&[(0.55, "slight"), (0.35, "clear"), (0.1, "great")]).copied().unwrap_or("slight");
        let mut out = format!(" force=\"{force}\"");
        if course == "new" || (matches!(course, "better" | "worse") && referee.happens(0.5)) {
            let told: Vec<String> = self.meta("dev_about")?.unwrap_or_default().split('|').filter(|a| !a.is_empty()).map(String::from).collect();
            let open: Vec<(f64, &str)> = ABOUT.iter().filter(|a| !told.iter().any(|t| t == *a)).map(|a| (1.0, *a)).collect();
            if let Some(about) = referee.pick(&open).copied() {
                out += &format!(" about=\"{about}\"");
                let mut told = told;
                told.push(about.into());
                self.set_meta("dev_about", &told[told.len().saturating_sub(FRESH)..].join("|"))?;
            }
        }
        Ok(out)
    }

    /// Whether a report is due. The first look only sets the clock going.
    pub fn developer_due(&self) -> Result<bool> {
        let now = self.now()?;
        let every = self.meta("dev_every_days")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(DEFAULT_EVERY_DAYS).max(1) * DAY;
        match self.meta("dev_at")?.and_then(|v| v.parse::<i64>().ok()) {
            None => {
                self.set_meta("dev_at", &now.to_string())?;
                Ok(false)
            }
            Some(at) => Ok(now - at >= every),
        }
    }

    /// What the Developer sees: <period>, <places>, <factions>, <previous>, <deeds>. With the
    /// place and faction ids it may answer about. None when there's nowhere to report on.
    pub fn developer_input(&self, referee: &mut Referee, player: &str) -> Result<Option<(Vec<i64>, Vec<i64>, String)>> {
        let now = self.now()?;
        let from = self.meta("dev_at")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(now - DEFAULT_EVERY_DAYS * DAY);
        let pid = self.player()?;
        let current = match pid {
            Some(p) => match self.entity_location(p)? {
                Some(l) => self.settlement_of(l)?.map(|s| s.location_id),
                None => None,
            },
            None => None,
        };
        let mut towns: Vec<(i64, i64)> = {
            let mut stmt = self
                .db
                .prepare("SELECT s.location_id FROM settlements s WHERE s.location_id IN (SELECT subject_id FROM knowledge WHERE subject = 'location') OR s.location_id = ?1")
                .map_err(err)?;
            let rows: Vec<i64> = stmt.query_map(params![current.unwrap_or(-1)], |r| r.get(0)).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
            rows.into_iter().map(|id| (id, self.meta(&format!("dev_seen:{id}")).ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(0))).collect()
        };
        if towns.is_empty() {
            return Ok(None);
        }
        // The player's own town always; then the longest without a report.
        towns.sort_by_key(|(id, seen)| (Some(*id) != current, *seen));
        towns.truncate(PLACES_PER_REPORT);
        let mut places = String::from("<places>\n");
        let mut place_ids = Vec::new();
        for (id, _) in &towns {
            let (name, danger): (String, i32) = self.db.query_row("SELECT name, danger FROM locations WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            let (wealth, size, prosperity, unrest): (i64, i64, f64, i32) = self
                .db
                .query_row("SELECT wealth, size, prosperity, unrest FROM settlements WHERE location_id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .map_err(err)?;
            let held: Option<String> = self
                .db
                .query_row("SELECT e.name FROM holdings h JOIN entities e ON e.id = h.owner_id WHERE h.location_id = ?1 AND h.kind = 'settlement'", params![id], |r| r.get(0))
                .optional()
                .map_err(err)?;
            let occupant: Option<String> = self
                .db
                .query_row("SELECT f.name FROM locations l JOIN factions f ON f.id = l.occupant WHERE l.id = ?1", params![id], |r| r.get(0))
                .optional()
                .map_err(err)?;
            let recent: Vec<String> = {
                let mut stmt = self.db.prepare("SELECT kind, data FROM events WHERE location_id = ?1 AND at >= ?2 ORDER BY at DESC LIMIT 4").map_err(err)?;
                let rows = stmt.query_map(params![id, from - DEFAULT_EVERY_DAYS * DAY], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
                rows.filter_map(|r| r.ok())
                    .filter_map(|(k, d)| {
                        let v: Value = serde_json::from_str(&d).unwrap_or(json!({}));
                        let n = v["name"].as_str().unwrap_or("").to_string();
                        Some(match k.as_str() {
                            "development" => n,
                            "project_done" => format!("{n} was finished"),
                            "occupied" => format!("{n} moved in nearby"),
                            "rebellion" => "the townsfolk rose up against their ruler".into(),
                            _ => return None,
                        })
                    })
                    .filter(|s| !s.is_empty())
                    .collect()
            };
            let short: Vec<String> = {
                let mut stmt = self.db.prepare("SELECT category FROM market WHERE location_id = ?1 AND supply < 0.8").map_err(err)?;
                stmt.query_map(params![id], |r| r.get::<_, String>(0)).map_err(err)?.filter_map(|r| r.ok()).collect()
            };
            let went = course(referee, prosperity, unrest, !recent.is_empty() || !short.is_empty(), (now - from) / DAY);
            places += &format!(
                "<place id=\"{id}\" name=\"{}\" kind=\"{}\" wealth=\"{}\" prosperity=\"{}\" unrest=\"{}\" danger=\"{}\" held_by=\"{}\" course=\"{went}\"{}>",
                name.replace('"', "'"),
                super::build::SIZES[(size as usize).min(5)],
                super::economy::WEALTH[(wealth as usize).min(6)],
                word(prosperity, &[(0.85, "falling"), (1.1, "steady"), (9.0, "rising")]),
                word(unrest as f64, &[(2.0, "calm"), (4.0, "simmering"), (6.0, "restless"), (8.0, "angry"), (10.0, "on the edge of revolt")]),
                word(danger as f64, &[(2.0, "low"), (4.0, "moderate"), (6.0, "high"), (10.0, "deadly")]),
                held.or(occupant).unwrap_or_else(|| "its own people".into()).replace('"', "'"),
                self.moved_by(referee, went)?,
            );
            let mut bits = Vec::new();
            if !recent.is_empty() {
                bits.push(format!("Recent: {}.", recent.join("; ")));
            }
            if !short.is_empty() {
                bits.push(format!("Short of: {}.", short.join(", ")));
            }
            places += &bits.join(" ");
            places += "</place>\n";
            place_ids.push(*id);
        }
        places += "</places>";
        let factions: Vec<(i64, String, String, i32, bool)> = {
            let mut stmt = self.db.prepare("SELECT id, name, kind, strength, hostile FROM factions ORDER BY strength DESC LIMIT 8").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let mut fblock = String::from("<factions>\n");
        for (id, name, kind, strength, hostile) in &factions {
            fblock += &format!(
                "<faction id=\"{id}\" name=\"{}\" kind=\"{kind}\" strength=\"{}\"{}></faction>\n",
                name.replace('"', "'"),
                word(*strength as f64, &[(2.0, "weak"), (5.0, "moderate"), (8.0, "strong"), (10.0, "dominant")]),
                if *hostile { " hostile=\"true\"" } else { "" }
            );
        }
        fblock += "</factions>";
        let previous = self.meta("dev_last")?.unwrap_or_else(|| "First report.".into());
        let deeds: Vec<String> = match pid {
            Some(p) => {
                let mut stmt = self.db.prepare("SELECT summary FROM facts WHERE actor_id = ?1 AND at >= ?2 AND juice >= 2 ORDER BY juice DESC LIMIT 5").map_err(err)?;
                let mut d: Vec<String> = stmt.query_map(params![p, from - DAY], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
                let owns = self.holdings_of(p)?;
                if !owns.is_empty() {
                    d.push(format!("{player} owns {}.", owns.join(", ")));
                }
                d
            }
            None => Vec::new(),
        };
        let text = format!(
            "<period from=\"{}\" to=\"{}\"/>\n{places}\n{fblock}\n<previous>{previous}</previous>\n<deeds>{}</deeds>",
            super::clock::describe(from),
            super::clock::describe(now),
            if deeds.is_empty() { "Nothing people talk about.".to_string() } else { deeds.join(" ") }
        );
        Ok(Some((place_ids, factions.iter().map(|f| f.0).collect(), text)))
    }

    /// Applies a report, capped. Call with the turn set. Returns how many places changed.
    pub fn apply_development(&self, d: &Development, places: &[i64], factions: &[i64]) -> Result<usize> {
        let now = self.now()?;
        let mut changed = 0;
        let mut whats = Vec::new();
        let mut done = std::collections::HashSet::new();
        for p in d.places.iter().filter(|p| places.contains(&p.id)) {
            if !done.insert(p.id) {
                continue;
            }
            let (pr, un, da) = (p.prosperity.clamp(-2, 2), p.unrest.clamp(-2, 2), p.danger.clamp(-2, 2));
            self.db
                .execute(
                    "UPDATE settlements SET prosperity = MAX(0.5, MIN(1.8, prosperity * (1.0 + 0.05 * ?2))), unrest = MAX(0, MIN(10, unrest + ?3)) WHERE location_id = ?1",
                    params![p.id, pr, un],
                )
                .map_err(err)?;
            self.db.execute("UPDATE locations SET danger = MAX(0, MIN(10, danger + ?2)) WHERE id = ?1", params![p.id, da]).map_err(err)?;
            for (list, f) in [(&p.short, 0.65), (&p.plenty, 1.4)] {
                for g in list.iter().filter(|g| GOODS.contains(&g.as_str())).take(3) {
                    let cat = if g == "labor" { "service" } else { g.as_str() };
                    let (s, dm): (f64, f64) = self
                        .db
                        .query_row("SELECT supply, demand FROM market WHERE location_id = ?1 AND category = ?2", params![p.id, cat], |r| Ok((r.get(0)?, r.get(1)?)))
                        .optional()
                        .map_err(err)?
                        .unwrap_or((1.0, 1.0));
                    self.set_market(p.id, cat, (s * f).clamp(0.2, 4.0), dm)?;
                }
            }
            let what = tidy(&p.what, 300);
            if !what.is_empty() {
                self.log_event("development", Some(p.id), json!({ "name": what }))?;
                whats.push(format!("{}: {what}", self.location_name(p.id)?));
            }
            self.set_meta(&format!("dev_seen:{}", p.id), &now.to_string())?;
            if pr != 0 || un != 0 || da != 0 || !p.short.is_empty() || !p.plenty.is_empty() {
                changed += 1;
            }
        }
        for f in d.factions.iter().filter(|f| factions.contains(&f.id)) {
            self.db.execute("UPDATE factions SET strength = MAX(1, MIN(10, strength + ?2)) WHERE id = ?1", params![f.id, f.strength.clamp(-1, 1)]).map_err(err)?;
            let m = tidy(&f.moved, 200);
            if !m.is_empty() {
                let name: String = self.db.query_row("SELECT name FROM factions WHERE id = ?1", params![f.id], |r| r.get(0)).map_err(err)?;
                self.log_event("faction_move", None, json!({ "name": format!("{name}: {m}") }))?;
                whats.push(format!("{name}: {m}"));
            }
        }
        for r in d.rumors.iter().filter(|r| places.contains(&r.place)).take(4) {
            let text = tidy(&r.text, 200);
            if text.is_empty() {
                continue;
            }
            // What people say, true or not; the truth isn't written down where anyone can read it.
            self.db
                .execute("INSERT INTO facts (at, kind, summary, location_id, publicity, juice, crime) VALUES (?1, 'rumor', ?2, ?3, 'public', 2, 0)", params![now, text, r.place])
                .map_err(err)?;
            let fact = self.db.last_insert_rowid();
            self.seed_hearsay(r.place, fact, 0.35)?;
        }
        let mut last = whats.join(" ");
        if last.chars().count() > 1200 {
            last = last.chars().take(1200).collect();
        }
        if !last.is_empty() {
            self.set_meta("dev_last", &last)?;
        }
        self.set_meta("dev_at", &now.to_string())?;
        Ok(changed)
    }

    /// Developments at the player's own town they haven't heard of yet, as lines. Marks them seen.
    pub fn local_news(&self, loc: i64) -> Result<Vec<String>> {
        let Some(town) = self.settlement_of(loc)? else { return Ok(Vec::new()) };
        let mut lines = Vec::new();
        for (id, kind, data) in self.unseen_events(town.location_id)? {
            if kind == "development" {
                if let Some(what) = data["name"].as_str().filter(|w| !w.is_empty()) {
                    lines.push(format!("Word around town: {what}"));
                }
                self.mark_seen(id)?;
            }
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_troubled_town_eases_more_often_than_it_worsens() {
        let mut r = Referee::seeded(7);
        let mut count = |prosperity: f64, unrest: i32, under_way: bool| {
            let mut n = std::collections::HashMap::new();
            for _ in 0..2000 {
                *n.entry(course(&mut r, prosperity, unrest, under_way, 3)).or_insert(0) += 1;
            }
            n
        };
        let n = count(0.7, 8, true);
        assert!(n["better"] + n["settles"] > 2 * n["worse"], "{n:?}");
        let n = count(1.0, 1, false);
        assert!(!n.contains_key("turns") && !n.contains_key("settles"), "nothing is under way to turn or settle: {n:?}");
        assert!(n["holds"] > n["better"] && n["holds"] > n["worse"], "{n:?}");
    }

    #[test]
    fn news_changes_its_subject() {
        let w = World::in_memory().unwrap();
        let mut r = Referee::seeded(3);
        assert_eq!(w.moved_by(&mut r, "holds").unwrap(), "");
        assert!(!w.moved_by(&mut r, "settles").unwrap().contains("about"), "that story already has a subject");
        let said: Vec<String> = (0..60).map(|_| w.moved_by(&mut r, "new").unwrap().split("about=\"").nth(1).unwrap().to_string()).collect();
        for (i, s) in said.iter().enumerate() {
            assert!(!said[i.saturating_sub(FRESH)..i].contains(s), "{s} again: {said:?}");
        }
    }

    #[test]
    fn a_report_moves_towns_within_limits_and_starts_talk() {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let town = w.entity_location(p).unwrap().unwrap();
        w.add_settlement(town, 2, 2).unwrap();
        w.learn("location", town, "known").unwrap();
        w.db.execute("INSERT INTO factions (name, kind, strength, hostile) VALUES ('Gray Tide', 'smugglers', 4, 1)", []).unwrap();
        assert!(!w.developer_due().unwrap(), "the first look only starts the clock");
        w.advance(4 * DAY).unwrap();
        assert!(w.developer_due().unwrap());
        let (places, factions, text) = w.developer_input(&mut Referee::seeded(1), "Wren").unwrap().unwrap();
        assert_eq!(places, vec![town]);
        assert!(text.contains("<place id=") && text.contains("course=\"") && text.contains("Gray Tide"), "{text}");
        let schema = dev_schema(&places, &factions);
        assert!(schema["properties"]["factions"].is_object());
        let d = Development {
            places: vec![PlaceShift { id: town, prosperity: -9, unrest: 2, danger: 1, short: vec!["food".into()], plenty: vec![], what: "A blight on the fields has bread prices climbing.".into() }],
            factions: vec![FactionShift { id: factions[0], strength: 5, moved: "Moving more boats at night.".into() }],
            rumors: vec![RumorIn { place: town, text: "The miller is hoarding grain.".into(), truth: "half".into() }],
        };
        assert_eq!(w.apply_development(&d, &places, &factions).unwrap(), 1);
        let (pr, un): (f64, i32) = w.db.query_row("SELECT prosperity, unrest FROM settlements WHERE location_id = ?1", params![town], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert!((pr - 0.9).abs() < 0.001, "capped at -2: {pr}");
        assert_eq!(un, 2);
        let strength: i32 = w.db.query_row("SELECT strength FROM factions", [], |r| r.get(0)).unwrap();
        assert_eq!(strength, 5, "capped at +1");
        let reach: f64 = w.db.query_row("SELECT reach FROM hearsay", [], |r| r.get(0)).unwrap();
        assert!(reach > 0.3);
        assert!(!w.developer_due().unwrap());
        let news = w.local_news(town).unwrap();
        assert!(news[0].contains("blight"), "{news:?}");
        assert!(w.local_news(town).unwrap().is_empty());
    }
}
