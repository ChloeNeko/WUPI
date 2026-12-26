//! Player-facing queries and story-specific settings.
use super::{Result, World, clock, err};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Deserialize, Serialize, Clone, Default, Debug)]
pub struct Options {
    pub pace: String,
    pub counters: Vec<Counter>,
    pub routines: Vec<Routine>,
}
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Counter {
    pub id: String,
    pub label: String,
    pub initial: i64,
    pub min: i64,
    pub max: i64,
    pub daily: i64,
    pub enabled: bool,
    /// What raises it and what lowers it in the story, in the player's words (meters.rs).
    #[serde(default)]
    pub rises: String,
    #[serde(default)]
    pub falls: String,
    /// Words for how it stands, lowest first.
    #[serde(default)]
    pub levels: Vec<String>,
    /// The end that weighs on what the player character does: "low", "high" or neither.
    #[serde(default)]
    pub weighs: String,
}
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Routine {
    pub actor: i64,
    pub name: String,
    pub place: i64,
    pub destination: String,
    pub hour: i64,
    pub task: String,
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Change {
    Save { revision: i64, options: Options },
    Dispute { owner: i64, source: String, original: String, exclude: bool },
}

impl Options {
    /// A pace the player chose for quiet: no chance dangers, and nothing presses in on a stall.
    pub fn patient(&self) -> bool {
        matches!(self.pace.as_str(), "slow" | "slice")
    }
    pub fn direction(&self) -> &'static str {
        match self.pace.as_str() {
            "slow" => "Slow burn. Stay with small gestures and pauses. Let trust and tension change gradually.",
            "slice" => "Slice of life. Give ordinary routines room. Quiet company and a natural stopping point are enough.",
            "agency" => "High agency. Stop at the next real choice. Never decide, speak or skip ahead for the player.",
            "cinematic" => "Cinematic. Frame one vivid, observable beat. Keep spatial continuity and the chosen point of view.",
            "fast" => "Fast paced. Condense routine transitions. Preserve meaningful choices, travel time and consequences.",
            "simulation" => "Simulation. Ground changes in the clock, practical constraints and prior causes. Leave hidden activity offstage.",
            _ => "",
        }
    }
}
pub(super) fn label(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= 36
        && s.trim() == s
        && s.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '\''))
        && s.chars().next().is_some_and(char::is_alphabetic)
}

const PEOPLE: &str =
    "SELECT e.id,e.name FROM entities e JOIN knowledge k ON k.subject='entity' AND k.subject_id=e.id WHERE k.state='known' AND e.kind='npc'";
const PLACES: &str = "SELECT l.id,l.name FROM locations l WHERE l.visited=1 OR l.id IN(SELECT subject_id FROM knowledge WHERE subject='location' AND state='known') OR l.id IN (SELECT location_id FROM entities WHERE kind='player')";
const EVIDENCE:&str=" FROM npc_memories m JOIN entities e ON e.id=m.entity_id
 JOIN knowledge k ON k.subject='entity' AND k.subject_id=e.id AND k.state='known'
 WHERE m.source_turn IS NOT NULL AND m.source_turn<>'' AND instr(m.text,'Heard '||(SELECT name FROM entities WHERE kind='player' LIMIT 1)||' say (')=1";

impl World {
    pub(crate) fn options(&self) -> Result<(i64, Options)> {
        let row = self
            .db
            .prepare_cached("SELECT revision,options FROM story_settings WHERE id=1")
            .map_err(err)?
            .query_row([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .optional()
            .map_err(err)?;
        match row {
            Some((revision, data)) => Ok((revision, serde_json::from_str(&data).map_err(|e| e.to_string())?)),
            None => Ok((0, Options::default())),
        }
    }
    fn choices(&self, sql: &str) -> Result<Vec<(i64, String)>> {
        self.db.prepare(sql).map_err(err)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)
    }
    pub(crate) fn change_journal(&self, change: Change) -> Result<()> {
        let tx = self.tx()?;
        match change {
            Change::Save { revision, options } => {
                let (current, prev) = self.options()?;
                if revision != current {
                    return Err("Settings changed. Reopen the Chronicle.".into());
                }
                if (!options.pace.is_empty() && options.direction().is_empty()) || options.counters.len() > super::meters::MOST || options.routines.len() > 24 {
                    return Err("Unknown pace or too many entries.".into());
                }
                let mut ids = HashSet::new();
                let mut labels = HashSet::new();
                for c in &options.counters {
                    if !c.sound() || !ids.insert(&c.id) || !labels.insert(c.label.to_lowercase()) {
                        return Err("Each meter needs a name of its own in plain letters, a start inside its range, and two or more levels or none.".into());
                    }
                    if let Some(old) = prev.counters.iter().find(|x| x.id == c.id) {
                        if old.label != c.label || old.initial != c.initial || old.min != c.min || old.max != c.max {
                            return Err("Add a new meter to change a name or a range.".into());
                        }
                    } else if self
                        .db
                        .query_row("SELECT EXISTS(SELECT 1 FROM episodes WHERE kind='resource' AND subject=?1)", [&c.id], |r| r.get::<_, bool>(0))
                        .map_err(err)?
                    {
                        return Err("That meter was used before. Add it again.".into());
                    }
                }
                let people = self.choices(PEOPLE)?;
                let places = self.choices(PLACES)?;
                let mut slots = HashSet::new();
                for r in &options.routines {
                    if !label(&r.task)
                        || !(0..24).contains(&r.hour)
                        || !slots.insert((r.actor, r.hour))
                        || !people.contains(&(r.actor, r.name.clone()))
                        || !places.contains(&(r.place, r.destination.clone()))
                    {
                        return Err("Choose a known person and place, one activity per hour and a short name.".into());
                    }
                }
                self.save_options(current + 1, &options)?;
            }
            Change::Dispute { owner, source, original, exclude } => {
                let key = params![owner, source, original];
                if !self
                    .db
                    .prepare(&format!("SELECT 1 {EVIDENCE} AND m.entity_id=?1 AND m.source_turn=?2 AND m.text=?3"))
                    .map_err(err)?
                    .exists(key)
                    .map_err(err)?
                {
                    return Err("That record is no longer on this branch.".into());
                }
                self.db
                    .execute(
                        if exclude {
                            "INSERT OR IGNORE INTO evidence_notes(owner,source,original,correction) VALUES(?1,?2,?3,'excluded')"
                        } else {
                            "DELETE FROM evidence_notes WHERE owner=?1 AND source=?2 AND original=?3"
                        },
                        key,
                    )
                    .map_err(err)?;
            }
        }
        tx.commit().map_err(err)
    }
    pub(super) fn save_options(&self, revision: i64, options: &Options) -> Result<()> {
        self.db
            .execute("INSERT OR REPLACE INTO story_settings VALUES(1,?1,?2)", params![revision, serde_json::to_string(options).map_err(|e| e.to_string())?])
            .map(|_| ())
            .map_err(err)
    }
    pub(super) fn value_of(&self, pid: i64, c: &Counter) -> Result<i64> {
        Ok(self.state_detail(pid, "resource", &c.id)?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(c.initial))
    }
    /// Who travels with the player and where they are, as far as the player knows.
    fn company(&self) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for m in self.party()? {
            let place = || -> Result<String> { Ok(self.entity_location(m.id)?.map(|l| self.location_name(l)).transpose()?.unwrap_or_default()) };
            let doing = match m.status.as_str() {
                "waiting" => format!("Waiting at {}", place()?),
                "away" if self.captivity_known(m.id)? => format!("Held captive at {}", place()?),
                "away" => match self.errand_due(m.id)? {
                    Some(due) if due < self.now()? => format!("Away on an errand, should have been back {}", clock::describe(due)),
                    Some(due) => format!("Away on an errand, due back around {}", clock::describe(due)),
                    None => "Away on an errand".into(),
                },
                _ => "With you".into(),
            };
            out.push(json!({ "id": m.id, "name": m.name, "hired": m.role == "hireling", "doing": doing }));
        }
        Ok(out)
    }
    /// Someone the player knows as a card's name and description: who they are and how they act.
    /// How they feel about this player, what they're after and what happened here stay behind.
    pub(crate) fn identity(&self, who: i64) -> Result<(String, String)> {
        let Some((_, name)) = self.choices(PEOPLE)?.into_iter().find(|(id, _)| *id == who) else { return Err("You don't know them yet.".into()) };
        let (detail, personality): (String, String) = self
            .db
            .query_row("SELECT e.detail, COALESCE(m.personality, '') FROM entities e LEFT JOIN npc_minds m ON m.entity_id = e.id WHERE e.id = ?1", [who], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(err)?;
        // What a companion can do is no secret to who they travel with.
        let abilities = self
            .db
            .prepare("SELECT name, detail FROM abilities WHERE entity_id = ?1 AND entity_id IN (SELECT entity_id FROM party) ORDER BY id")
            .map_err(err)?
            .query_map([who], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(err)?
            .map(|r| r.map(|(n, d)| if d.trim().is_empty() { n } else { format!("{n}: {d}") }))
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?
            .join("\n");
        let personality = personality.trim_start_matches("As first seen:");
        let description = [("identity", detail.as_str()), ("personality", personality), ("background", abilities.as_str())]
            .iter()
            .filter(|(_, text)| !text.trim().is_empty())
            .map(|(tag, text)| format!("<{tag}>\n{}\n</{tag}>", text.trim().replace(['<', '>'], " ")))
            .collect::<Vec<_>>()
            .join("\n\n");
        Ok((name, description))
    }
    /// The people the player knows by a name of their own, each with the ways the story can write
    /// them: the whole name, then any word of it that means nobody and nowhere else they know.
    pub(crate) fn called(&self) -> Result<Vec<(i64, Vec<String>)>> {
        // What people are called by, not named: "Doctor" alone could be any doctor.
        const CALLED: [&str; 22] = [
            "brother", "sister", "uncle", "aunt", "miss", "mister", "missus", "madam", "madame", "doctor", "professor", "king", "queen", "prince", "princess", "duke",
            "duchess", "baron", "baroness", "count", "countess", "sergeant",
        ];
        let people: Vec<(i64, String)> = self.choices(PEOPLE)?.into_iter().filter(|(_, n)| super::delta::personal_name(n)).collect();
        let player: String = self.db.query_row("SELECT name FROM entities WHERE kind='player' LIMIT 1", [], |r| r.get(0)).optional().map_err(err)?.unwrap_or_default();
        let places = self.choices(PLACES)?;
        let words = |name: &str| -> HashSet<String> { name.to_lowercase().split_whitespace().map(str::to_string).collect() };
        let mut shared: HashMap<String, usize> = HashMap::new();
        for name in people.iter().chain(&places).map(|(_, n)| n).chain([&player]) {
            for w in words(name) {
                *shared.entry(w).or_default() += 1;
            }
        }
        Ok(people
            .into_iter()
            .filter(|(_, name)| !name.eq_ignore_ascii_case(&player))
            .map(|(id, name)| {
                let parts: Vec<String> = name
                    .split_whitespace()
                    .filter(|p| {
                        let low = p.to_lowercase();
                        **p != name && super::minds::names_someone(&low) && !CALLED.contains(&low.as_str()) && super::delta::personal_name(p) && shared.get(&low) == Some(&1)
                    })
                    .map(str::to_string)
                    .collect();
                (id, std::iter::once(name).chain(parts).collect())
            })
            .collect())
    }
    /// What the player character knows of one person: where they are as far as they know, when
    /// they met, what they've seen happen with them and what's still open between them. Never who
    /// they really are, what they feel or what they're up to out of sight.
    pub(crate) fn acquaintance(&self, who: i64) -> Result<Value> {
        let Some((_, name)) = self.choices(PEOPLE)?.into_iter().find(|(id, _)| *id == who) else { return Err("You don't know them yet.".into()) };
        let died: bool = self
            .db
            .query_row("SELECT EXISTS(SELECT 1 FROM episodes x JOIN entities e ON e.id=x.actor AND e.alive=0 WHERE x.actor=?1 AND x.kind='death' AND x.visible=1)", [who], |r| r.get(0))
            .map_err(err)?;
        let now = if died {
            Some("Dead".to_string())
        } else if let Some(m) = self.company()?.iter().find(|m| m["id"] == who) {
            m["doing"].as_str().map(str::to_string)
        } else {
            let here = self.player()?.map(|p| self.entity_location(p)).transpose()?.flatten();
            let present = here.map(|l| self.view(l)).transpose()?.is_some_and(|v| v.entities.iter().any(|e| e.id == who && e.state != super::fog::SENSED));
            present.then(|| "Here with you".to_string())
        };
        let sighting = |which: &str| -> Result<Option<Value>> {
            self.db
                .prepare_cached(&format!(
                    "SELECT x.turn,x.at,l.name FROM episodes x LEFT JOIN locations l ON l.id=x.place
                     WHERE x.id=(SELECT {which}(id) FROM episodes WHERE actor=?1 AND kind='sighting' AND visible=1)"
                ))
                .map_err(err)?
                .query_row([who], |r| Ok(json!({ "turn": r.get::<_, String>(0)?, "at": clock::describe(r.get(1)?), "place": r.get::<_, Option<String>>(2)? })))
                .optional()
                .map_err(err)
        };
        let at = self.now()?;
        let threads: Vec<Value> = self
            .open_threads()?
            .into_iter()
            .filter(|t| super::threads::shown(t) && (super::party::same_person(&t.who, &name) || super::minds::mentioned(&t.text, &name)))
            .map(|t| json!({ "text": t.text, "due": t.due_at.map(|d| super::threads::due_words(d, at)) }))
            .collect();
        Ok(json!({ "now": now, "met": sighting("min")?, "seen": sighting("max")?, "happened": self.history(who, false)?, "threads": threads }))
    }
    /// What the player has seen happen with one person, newest first, `sightings` of them included
    /// or not.
    fn history(&self, who: i64, sightings: bool) -> Result<Vec<Value>> {
        let Some((_, name)) = self.choices(PEOPLE)?.into_iter().find(|(id, _)| *id == who) else { return Ok(Vec::new()) };
        let rows = self
            .db
            .prepare("SELECT turn,at,kind,detail,actor FROM episodes WHERE visible=1 AND (?3 OR kind<>'sighting') AND (actor=?1 OR instr(lower(detail),lower(?2))>0) ORDER BY id DESC LIMIT 200")
            .map_err(err)?
            .query_map(params![who, name, sightings], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?)))
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        Ok(rows
            .into_iter()
            .filter(|(_, _, _, text, actor)| *actor == who || super::minds::mentioned(text, &name))
            .take(40)
            .map(|(turn, at, kind, text, _)| json!({ "turn": turn, "at": clock::describe(at), "kind": kind, "text": text }))
            .collect())
    }
    /// What the player has seen happen at one place, newest first.
    fn seen_at(&self, place: i64) -> Result<Vec<Value>> {
        self.db
            .prepare("SELECT turn,at,kind,detail FROM episodes WHERE visible=1 AND place=?1 ORDER BY id DESC LIMIT 20")
            .map_err(err)?
            .query_map([place], |r| Ok(json!({ "turn": r.get::<_, String>(0)?, "at": clock::describe(r.get(1)?), "kind": r.get::<_, String>(2)?, "text": r.get::<_, String>(3)? })))
            .map_err(err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(err)
    }
    /// The Chronicle: `who` and `place` open one person's and one place's own history. With no
    /// place picked, it's the one the player is at.
    pub(crate) fn journal(&self, search: &str, page: u32, who: Option<i64>, place: Option<i64>) -> Result<Value> {
        let (revision, options) = self.options()?;
        let player = self.player()?.unwrap_or_default();
        let mut values = Vec::new();
        for c in &options.counters {
            let v = self.value_of(player, c)?;
            values.push(json!({ "at": v, "level": if c.graded() { c.level(v) } else { "" } }));
        }
        let people = self.choices(&format!("SELECT * FROM ({PEOPLE}) ORDER BY name"))?;
        let places = self.choices(&format!("SELECT * FROM ({PLACES}) ORDER BY name"))?;
        let sightings = self
            .db
            .prepare(&format!(
                "SELECT x.actor,x.detail,x.at,x.turn FROM ({PEOPLE}) p JOIN episodes x
          ON x.id=(SELECT max(id) FROM episodes WHERE actor=p.id AND kind='sighting' AND subject='seen')
          WHERE x.visible=1 ORDER BY x.id DESC"
            ))
            .map_err(err)?
            .query_map([], |r| {
                Ok(json!({"owner":r.get::<_,i64>(0)?,"text":r.get::<_,String>(1)?,"at":clock::describe(r.get(2)?),"source":r.get::<_,String>(3)?}))
            })
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        let items = self
            .db
            .prepare("SELECT id,name,quantity,equipped FROM items WHERE owner_id=?1 ORDER BY equipped DESC,name")
            .map_err(err)?
            .query_map([player], |r| Ok(json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?,"count":r.get::<_,i64>(2)?,"worn":r.get::<_,bool>(3)?})))
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        let here = self.entity_location(player)?;
        let account: Option<i64> = self
            .db
            .query_row("SELECT id FROM accounts WHERE owner_kind='entity' AND owner_id=?1 ORDER BY id LIMIT 1", [player], |r| r.get(0))
            .optional()
            .map_err(err)?;
        let purse = self.money(account.map_or(Ok(0), |a| self.balance(a))?)?;
        let now = json!({ "at": clock::describe(self.now()?), "weather": self.weather()?, "place": here.map(|l| self.location_name(l)).transpose()? });
        let history = who.map_or_else(|| Ok(Vec::new()), |id| self.history(id, true))?;
        let routes=self.db.prepare(&format!("WITH seen AS ({PLACES}) SELECT CASE WHEN a IN(SELECT id FROM seen) THEN a END,CASE WHEN b IN(SELECT id FROM seen) THEN b END,r.one_way,r.terrain,r.distance_km FROM routes r
            JOIN knowledge k ON k.subject='route' AND k.subject_id=r.id AND k.state IN('noticed','known')
            WHERE a IN(SELECT id FROM seen) OR b IN(SELECT id FROM seen)")).map_err(err)?
            .query_map([],|r|Ok((r.get::<_,Option<i64>>(0)?,r.get::<_,Option<i64>>(1)?,r.get::<_,bool>(2)?,r.get::<_,String>(3)?,r.get::<_,f64>(4)?))).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
        let search = search.trim().chars().take(100).collect::<String>();
        let args = params![search, i64::from(page) * 40];
        let heard = params![search, i64::from(page) * 40, who];
        let timeline=self.db.prepare("SELECT turn,at,kind,detail FROM episodes WHERE visible=1 AND (?1='' OR instr(lower(detail),lower(?1))>0) ORDER BY id DESC LIMIT 41 OFFSET ?2").map_err(err)?
            .query_map(args,|r|Ok(json!({"turn":r.get::<_,String>(0)?,"at":clock::describe(r.get(1)?),"kind":r.get::<_,String>(2)?,"text":r.get::<_,String>(3)?}))).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
        let evidence=self.db.prepare(&format!("SELECT m.entity_id,e.name,m.source_turn,m.text,m.at,
          EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text)
          {EVIDENCE} AND (?3 IS NULL OR m.entity_id=?3) AND (?1='' OR instr(lower(m.text),lower(?1))>0 OR instr(lower(e.name),lower(?1))>0) ORDER BY m.id DESC LIMIT 41 OFFSET ?2")).map_err(err)?
            .query_map(heard,|r|Ok(json!({"owner":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?,"source":r.get::<_,String>(2)?,"original":r.get::<_,String>(3)?,"at":clock::describe(r.get(4)?),"excluded":r.get::<_,bool>(5)?}))).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
        let (threads, settled) = self.threads_shown()?;
        let spot = place.or(here).filter(|id| places.iter().any(|(p, _)| p == id));
        let there = spot.map_or_else(|| Ok(Vec::new()), |id| self.seen_at(id))?;
        Ok(
            json!({ "revision":revision,"options":options,"values":values,"people":people,"sightings":sightings,"places":places,"routes":routes,"here":here,"items":items,"now":now,"purse":purse,"property":self.holdings_of(player)?,"company":self.company()?,"history":history,"threads":threads,"settled":settled,"spot":spot,"there":there,"timeline":timeline,"evidence":evidence }),
        )
    }
}
