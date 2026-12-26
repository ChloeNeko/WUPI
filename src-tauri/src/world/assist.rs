//! What WUPI (the assistant cat) can read and change inside a story's world, when the user asks.
//!
//! These are author's edits, not story events, so they're made with the turn journal off
//! (`untracked`): rerolling or deleting a message never quietly takes one back. Every change
//! hands back what it replaced, so the assistant chat can offer Undo.
//!
//! Numbers stay in here. Feelings, honesty and greed go in and out as words on fixed scales, the
//! same way every other AI sees them.

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use super::clock;
use super::fog::{KNOWN, NOTICED};
use super::minds::{attitude_word, tidy};
use super::threads::{ThreadIn, KINDS as THREAD_KINDS, STATUSES as THREAD_STATUSES};
use super::{err, Result, World};

/// Word scales, each word standing for the middle of its band.
pub const TRUST: [(&str, i32); 7] =
    [("deeply distrusts", -8), ("distrusts", -5), ("wary", -2), ("neutral", 0), ("somewhat trusts", 2), ("trusts", 5), ("trusts completely", 8)];
pub const AFFECTION: [(&str, i32); 7] = [("hates", -8), ("dislikes", -5), ("cool", -2), ("neutral", 0), ("likes", 2), ("fond", 5), ("deeply attached", 8)];
pub const FEAR: [(&str, i32); 4] = [("unafraid", 0), ("uneasy", 2), ("afraid", 5), ("terrified", 8)];
pub const HONESTY: [(&str, i32); 5] = [("liar", 10), ("shifty", 30), ("average", 50), ("honest", 70), ("saintly", 90)];
pub const GREED: [(&str, i32); 5] = [("generous", 10), ("fair", 30), ("average", 50), ("greedy", 70), ("grasping", 90)];

pub fn words(scale: &[(&'static str, i32)]) -> Vec<&'static str> {
    scale.iter().map(|s| s.0).collect()
}

/// The word for a value: the nearest on the scale, a tie going away from zero (1 trust is
/// "somewhat trusts" and 1 fear "uneasy", as minds.rs says them).
pub fn word_for(scale: &[(&'static str, i32)], v: i32) -> &'static str {
    scale.iter().min_by_key(|(_, x)| ((x - v).abs(), -x.abs())).map(|s| s.0).unwrap_or("neutral")
}

fn value_of(scale: &[(&'static str, i32)], w: &str) -> Option<i32> {
    let w = w.trim().to_lowercase();
    scale.iter().find(|s| s.0 == w).map(|s| s.1)
}

fn goals_of(json_text: &str) -> Vec<(String, String)> {
    let v: Value = serde_json::from_str(json_text).unwrap_or(json!([]));
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|g| match g {
                    Value::String(s) => Some((s.clone(), "active".to_string())),
                    Value::Object(o) => Some((o.get("text")?.as_str()?.to_string(), o.get("status").and_then(Value::as_str).unwrap_or("active").to_string())),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One field of a patch, when it's there.
fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

impl World {
    /// Runs an edit with the turn journal off, then puts the journal back as it was.
    pub fn untracked<T>(&self, f: impl FnOnce(&World) -> Result<T>) -> Result<T> {
        let (turn, variant): (Option<String>, String) =
            self.db.query_row("SELECT turn, variant FROM undo_state WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        self.db.execute("UPDATE undo_state SET turn = NULL WHERE id = 1", []).map_err(err)?;
        let out = f(self);
        self.db.execute("UPDATE undo_state SET turn = ?1, variant = ?2 WHERE id = 1", params![turn, variant]).map_err(err)?;
        out
    }

    fn place_of(&self, loc: Option<i64>) -> Result<Option<String>> {
        match loc {
            Some(l) => Ok(self.db.query_row("SELECT name FROM locations WHERE id = ?1", params![l], |r| r.get(0)).optional().map_err(err)?),
            None => Ok(None),
        }
    }

    fn the_player(&self) -> Result<i64> {
        self.player()?.ok_or_else(|| "this story has no player character yet".to_string())
    }

    /// Where the story stands, as the player character knows it.
    pub fn wupi_status(&self) -> Result<Value> {
        let p = self.the_player()?;
        let (name, health, stamina, alive, loc): (String, i32, i32, bool, Option<i64>) = self
            .db
            .query_row("SELECT name, health, stamina, alive, location_id FROM entities WHERE id = ?1", params![p], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(err)?;
        let purse = self.purse(p)?;
        let mut carrying = Vec::new();
        {
            let mut stmt = self.db.prepare("SELECT id, name, quantity, equipped FROM items WHERE owner_id = ?1 ORDER BY id").map_err(err)?;
            let rows = stmt.query_map(params![p], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, bool>(3)?))).map_err(err)?;
            for row in rows {
                let (id, n, q, e) = row.map_err(err)?;
                carrying.push(json!({ "item": id, "name": n, "count": q, "in_use": e }));
            }
        }
        let mut here = Vec::new();
        if let Some(l) = loc {
            for e in self.view(l)?.entities.iter().filter(|e| e.state != super::fog::SENSED && e.condition != "dead") {
                let attitude: String = self
                    .db
                    .query_row("SELECT attitude FROM npc_minds WHERE entity_id = ?1", params![e.id], |r| r.get(0))
                    .optional()
                    .map_err(err)?
                    .unwrap_or_else(|| if e.hostile { "hostile".into() } else { "neutral".into() });
                here.push(json!({ "person": e.id, "name": e.name, "attitude": attitude, "condition": e.condition }));
            }
        }
        let party: Vec<Value> = self.party()?.into_iter().map(|m| json!({ "person": m.id, "name": m.name, "role": m.role, "status": m.status })).collect();
        let now = self.now()?;
        let threads: Vec<Value> = self
            .open_threads()?
            .into_iter()
            .map(|t| json!({ "thread": t.id, "kind": t.kind, "text": t.text, "who": t.who, "due": t.due_at.map(clock::describe), "overdue": t.due_at.is_some_and(|d| d <= now) }))
            .collect();
        Ok(json!({
            "player_character": name,
            "time": clock::describe(now),
            "place": self.place_of(loc)?,
            "condition": super::referee::condition(health, alive),
            "tiredness": super::body::fatigue(stamina).unwrap_or("rested"),
            "mood": self.mood()?,
            "money": self.money(self.balance(purse)?)?,
            "carrying": carrying,
            "here": here,
            "party": party,
            "open_threads": threads,
            "meters": self.meter_readings(p)?,
            "dead": self.meta("death_turn")?.is_some(),
        }))
    }

    /// People in the story. "known": met, seen or remembering the player; "here": who the player
    /// can see now; "all": everyone, the unmet too.
    pub fn wupi_people(&self, scope: &str, search: &str) -> Result<Value> {
        let p = self.the_player()?;
        let filter = match scope {
            "here" => {
                let Some(l) = self.entity_location(p)? else { return Ok(json!([])) };
                let ids: Vec<String> = self.view(l)?.entities.iter().filter(|e| e.state != super::fog::SENSED).map(|e| e.id.to_string()).collect();
                if ids.is_empty() {
                    return Ok(json!([]));
                }
                format!("e.id IN ({})", ids.join(","))
            }
            "all" => "1".to_string(),
            _ => format!(
                "(EXISTS (SELECT 1 FROM knowledge k WHERE k.subject = 'entity' AND k.subject_id = e.id AND k.state IN ('{NOTICED}', '{KNOWN}'))
                  OR EXISTS (SELECT 1 FROM npc_memories m WHERE m.entity_id = e.id AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND {}))",
                super::perceptions::personal("m.text")
            ),
        };
        let like = format!("%{}%", search.trim().to_lowercase());
        let sql = format!(
            "SELECT e.id, e.name, e.kind, e.alive, e.hostile, l.name, m.attitude, COALESCE(m.personality, '') <> ''
             FROM entities e LEFT JOIN npc_minds m ON m.entity_id = e.id LEFT JOIN locations l ON l.id = e.location_id
             WHERE e.kind != 'player' AND {filter} AND (?1 = '%%' OR lower(e.name) LIKE ?1 OR lower(e.detail) LIKE ?1)
             ORDER BY e.alive DESC, (m.personality IS NOT NULL AND m.personality <> '') DESC, e.id LIMIT 40"
        );
        let mut stmt = self.db.prepare(&sql).map_err(err)?;
        let rows = stmt
            .query_map(params![like], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, bool>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, bool>(7)?,
                ))
            })
            .map_err(err)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, name, kind, alive, hostile, place, attitude, minded) = row.map_err(err)?;
            out.push(json!({
                "person": id,
                "name": name,
                "kind": kind,
                "alive": alive,
                "where": place,
                "attitude": attitude.unwrap_or_else(|| if hostile { "hostile".into() } else { "neutral".into() }),
                "has_mind": minded,
            }));
        }
        Ok(Value::Array(out))
    }

    fn entity_exists(&self, id: i64) -> Result<bool> {
        Ok(self.db.query_row("SELECT 1 FROM entities WHERE id = ?1 AND kind != 'player'", params![id], |_| Ok(())).optional().map_err(err)?.is_some())
    }

    /// Everything about one person, hidden parts kept apart under "hidden".
    pub fn wupi_person(&self, id: i64) -> Result<Value> {
        if !self.entity_exists(id)? {
            return Err(format!("there's no person {id} in this story"));
        }
        let (name, kind, detail, alive, health, hostile, loc, count): (String, String, String, bool, i32, bool, Option<i64>, i64) = self
            .db
            .query_row("SELECT name, kind, detail, alive, health, hostile, location_id, count FROM entities WHERE id = ?1", params![id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
            })
            .map_err(err)?;
        let mut out = json!({
            "person": id,
            "name": name,
            "kind": kind,
            "description": detail,
            "alive": alive,
            "condition": super::referee::condition(health, alive),
            "hostile": hostile,
            "where": self.place_of(loc)?,
        });
        if count > 1 {
            out["count"] = json!(count);
        }
        type MindRow = (String, String, String, String, String, i32, i32, i32, i32, i32, bool);
        let mind: Option<MindRow> = self
            .db
            .query_row(
                "SELECT personality, goals, doing, feeling, intent, trust, affection, fear, honesty, greed, deceiving FROM current_minds WHERE entity_id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)),
            )
            .optional()
            .map_err(err)?;
        let memories: Vec<String> = {
            let mut stmt = self.db.prepare(&format!("SELECT text FROM npc_memories m WHERE entity_id = ?1 AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND {} ORDER BY id DESC LIMIT 8", super::perceptions::personal("text"))).map_err(err)?;
            let rows = stmt.query_map(params![id], |r| r.get::<_, String>(0)).map_err(err)?;
            let mut v: Vec<String> = rows.collect::<std::result::Result<_, _>>().map_err(err)?;
            v.reverse();
            v
        };
        let relationships: Vec<String> = {
            let mut stmt = self
                .db
                .prepare("SELECT e.name, r.state FROM relationships r JOIN entities e ON e.id = r.b WHERE r.a = ?1 ORDER BY e.name LIMIT 8")
                .map_err(err)?;
            let rows = stmt.query_map(params![id], |r| Ok(format!("{}: {}", r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        match mind.filter(|m| !m.0.is_empty()) {
            Some((personality, goals, activity, thoughts, intent, trust, affection, fear, honesty, greed, deceiving)) => {
                let goals: Vec<String> = goals_of(&goals).into_iter().map(|(t, s)| if s == "active" { t } else { format!("{t} ({s})") }).collect();
                out["personality"] = json!(personality);
                out["goals"] = json!(goals);
                out["doing"] = json!(activity);
                out["feels"] = json!(thoughts);
                out["toward_player"] = json!({
                    "trust": word_for(&TRUST, trust),
                    "affection": word_for(&AFFECTION, affection),
                    "fear": word_for(&FEAR, fear),
                });
                out["honesty"] = json!(word_for(&HONESTY, honesty));
                out["greed"] = json!(word_for(&GREED, greed));
                let knows = match self.player()? {
                    Some(pid) => self.knows_lines(id, pid, 6)?,
                    None => Vec::new(),
                };
                out["hidden"] = json!({ "intends": intent, "deceiving_the_player": deceiving, "knows_about_player": knows });
            }
            None => {
                out["has_mind"] = json!(false);
            }
        }
        out["remembers_about_player"] = json!(memories);
        out["relationships"] = json!(relationships);
        Ok(out)
    }

    /// Changes only the fields given. Returns the fields as they were, for Undo. A person without
    /// a mind gets one as soon as they're given a personality.
    pub fn wupi_change_person(&self, id: i64, args: &Value) -> Result<Value> {
        if !self.entity_exists(id)? {
            return Err(format!("there's no person {id} in this story"));
        }
        let before = self.wupi_person(id)?;
        let had_mind = before.get("personality").is_some();
        let given = |key: &str| args.get(key).is_some_and(|v| !v.is_null());

        // Everything is checked before anything is written, so a bad field changes nothing.
        let scales: [(&str, &[(&'static str, i32)]); 5] = [("trust", &TRUST), ("affection", &AFFECTION), ("fear", &FEAR), ("honesty", &HONESTY), ("greed", &GREED)];
        let mut feelings = Vec::new();
        for (key, scale) in scales {
            if let Some(word) = text(args, key) {
                let v = value_of(scale, &word).ok_or_else(|| format!("{key} must be one of: {}", words(scale).join(", ")))?;
                feelings.push((key, v));
            }
        }
        let mind_keys = ["personality", "goals", "doing", "feels", "intends", "remember", "trust", "affection", "fear", "honesty", "greed"];
        let touches_mind = mind_keys.iter().any(|k| given(k));
        if touches_mind && !had_mind && text(args, "personality").is_none_or(|p| p.trim().is_empty()) {
            return Err(format!("{} has no mind yet: give them a personality too", before["name"].as_str().unwrap_or("they")));
        }

        let toward = before.get("toward_player").cloned().unwrap_or(json!({}));
        let hidden = before.get("hidden").cloned().unwrap_or(json!({}));
        // What Undo puts back: the old value, or empty for a mind that didn't exist.
        let old = |key: &str| -> Value {
            let v = match key {
                "trust" | "affection" | "fear" => toward[key].clone(),
                "intends" => hidden["intends"].clone(),
                _ => before[key].clone(),
            };
            if v.is_null() { if key == "goals" { json!([]) } else { json!("") } } else { v }
        };
        let mut undo = serde_json::Map::new();
        let mut changed: Vec<&str> = Vec::new();
        self.untracked(|w| {
            let note = |key: &'static str, undo: &mut serde_json::Map<String, Value>, changed: &mut Vec<&str>| {
                undo.insert(key.into(), old(key));
                changed.push(key);
            };
            if let Some(v) = text(args, "name").map(|v| tidy(&v, 60)).filter(|v| !v.is_empty()) {
                w.db.execute("UPDATE entities SET name = ?2 WHERE id = ?1", params![id, v]).map_err(err)?;
                note("name", &mut undo, &mut changed);
            }
            if let Some(v) = text(args, "description") {
                w.db.execute("UPDATE entities SET detail = ?2 WHERE id = ?1", params![id, tidy(&v, 400)]).map_err(err)?;
                note("description", &mut undo, &mut changed);
            }
            if let Some(h) = args.get("hostile").and_then(Value::as_bool) {
                w.db.execute("UPDATE entities SET hostile = ?2 WHERE id = ?1", params![id, h]).map_err(err)?;
                undo.insert("hostile".into(), before["hostile"].clone());
                changed.push("hostile");
            }
            if touches_mind {
                w.db.execute("INSERT OR IGNORE INTO npc_minds (entity_id) VALUES (?1)", params![id]).map_err(err)?;
                w.db.execute("UPDATE entities SET important = 1 WHERE id = ?1", params![id]).map_err(err)?;
            }
            for (key, col, max) in [("personality", "personality", 400), ("doing", "activity", 160), ("feels", "thoughts", 200), ("intends", "intent", 200)] {
                if let Some(v) = text(args, key) {
                    w.db.execute(&format!("UPDATE npc_minds SET {col} = ?2 WHERE entity_id = ?1"), params![id, tidy(&v, max)]).map_err(err)?;
                    note(key, &mut undo, &mut changed);
                }
            }
            if let Some(list) = args.get("goals").and_then(Value::as_array) {
                let goals: Vec<Value> =
                    list.iter().filter_map(Value::as_str).map(|g| tidy(g, 120)).filter(|g| !g.is_empty()).take(4).map(|g| json!({ "text": g, "status": "active" })).collect();
                w.db.execute("UPDATE npc_minds SET goals = ?2 WHERE entity_id = ?1", params![id, Value::Array(goals).to_string()]).map_err(err)?;
                note("goals", &mut undo, &mut changed);
            }
            // Something they now remember about the player, kept with their other memories.
            if let Some(t) = text(args, "remember").map(|t| tidy(&t, 200)).filter(|t| t.chars().count() >= 3) {
                w.db.execute("INSERT INTO npc_memories (entity_id, at, text) VALUES (?1, ?2, ?3)", params![id, w.now()?, t]).map_err(err)?;
                undo.insert("_unremember".into(), json!(w.db.last_insert_rowid()));
                changed.push("remember");
            }
            // Undo of the above.
            if let Some(row) = args.get("_unremember").and_then(Value::as_i64) {
                w.db.execute("DELETE FROM npc_memories WHERE id = ?1 AND entity_id = ?2", params![row, id]).map_err(err)?;
                changed.push("remember");
            }
            for (key, v) in &feelings {
                w.db.execute(&format!("UPDATE npc_minds SET {key} = ?2 WHERE entity_id = ?1"), params![id, v]).map_err(err)?;
                if had_mind {
                    undo.insert((*key).into(), old(key));
                }
                changed.push(*key);
            }
            // The one word everyone else reads for how they take the player.
            let feel: Option<(i32, i32, i32, bool)> = w
                .db
                .query_row("SELECT m.trust, m.affection, m.fear, e.hostile FROM npc_minds m JOIN entities e ON e.id = m.entity_id WHERE m.entity_id = ?1", params![id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()
                .map_err(err)?;
            if let Some((t, a, f, h)) = feel {
                w.db.execute("UPDATE npc_minds SET attitude = ?2 WHERE entity_id = ?1", params![id, attitude_word(t, a, f, h)]).map_err(err)?;
            }
            Ok(())
        })?;
        if changed.is_empty() {
            return Err("nothing to change: give at least one field".into());
        }
        Ok(json!({ "changed": changed, "before": Value::Object(undo) }))
    }

    /* Memory */

    pub fn wupi_memory(&self, id: i64) -> Result<Option<(String, String)>> {
        self.db.query_row("SELECT text, kind FROM memories WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(err)
    }

    /// A fact added by hand. Kept under its own turn, so nothing that cleans up after deleted
    /// messages ever removes it.
    pub fn wupi_add_memory(&self, text: &str, vec: Option<&[f32]>) -> Result<i64> {
        let text = tidy(text, 1200);
        if text.chars().count() < 3 {
            return Err("the memory is empty".into());
        }
        let turn = format!("wupi-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        let here = match self.player()? {
            Some(p) => self.entity_location(p)?,
            None => None,
        };
        self.remember(&turn, "fact", &text, 3, here, vec)
    }

    /// Rewrites a memory in place. Returns the old text.
    pub fn wupi_edit_memory(&self, id: i64, text: &str, vec: Option<&[f32]>) -> Result<String> {
        let tx = self.tx()?;
        let (old, _) = self.wupi_memory(id)?.ok_or_else(|| format!("there's no memory {id}"))?;
        let text = tidy(text, 1200);
        if text.chars().count() < 3 {
            return Err("the memory is empty".into());
        }
        self.db.execute("INSERT INTO memories_fts (memories_fts, rowid, text) VALUES ('delete', ?1, ?2)", params![id, old]).map_err(err)?;
        self.override_passage(id, Some(&text))?;
        self.db.execute("UPDATE memories SET text = ?2 WHERE id = ?1", params![id, text]).map_err(err)?;
        self.db.execute("INSERT INTO memories_fts (rowid, text) VALUES (?1, ?2)", params![id, text]).map_err(err)?;
        self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
        if let Some(v) = vec {
            self.db.execute("INSERT INTO memories_vec (rowid, embedding) VALUES (?1, ?2)", params![id, super::memory::blob(v)]).map_err(err)?;
            self.db.execute("DELETE FROM memory_pending WHERE id=?1", [id]).map_err(err)?;
        } else {
            self.db.execute("INSERT OR IGNORE INTO memory_pending VALUES (?1)", [id]).map_err(err)?;
        }
        tx.commit().map_err(err)?;
        Ok(old)
    }

    /// Removes a memory. Returns its text.
    pub fn wupi_forget_memory(&self, id: i64) -> Result<String> {
        let tx = self.tx()?;
        let (old, _) = self.wupi_memory(id)?.ok_or_else(|| format!("there's no memory {id}"))?;
        self.override_passage(id, None)?;
        self.db.execute("INSERT INTO memories_fts (memories_fts, rowid, text) VALUES ('delete', ?1, ?2)", params![id, old]).map_err(err)?;
        self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
        self.db.execute("DELETE FROM memories WHERE id = ?1", params![id]).map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(old)
    }

    /* Threads */

    pub fn wupi_add_thread(&self, kind: &str, text: &str, who: &str, due_hours: i64) -> Result<i64> {
        if !THREAD_KINDS.contains(&kind) {
            return Err(format!("kind must be one of: {}", THREAD_KINDS.join(", ")));
        }
        let t = ThreadIn { kind: kind.into(), text: text.into(), who: who.into(), due_hours: due_hours.max(0), on_player: true };
        self.untracked(|w| w.open_thread(&t))?
            .ok_or_else(|| "it wasn't added: it's empty, already open, or there are already 12 open threads".to_string())
    }

    /// Sets a thread's status and note directly (no trust won or lost over it, as when the story
    /// settles one). Returns (status, note) as they were.
    pub fn wupi_set_thread(&self, id: i64, status: &str, note: &str) -> Result<(String, String)> {
        if !THREAD_STATUSES.contains(&status) {
            return Err(format!("status must be one of: {}", THREAD_STATUSES.join(", ")));
        }
        let old: (String, String) = self
            .db
            .query_row("SELECT status, note FROM threads WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(err)?
            .ok_or_else(|| format!("there's no thread {id}"))?;
        if status == "open" && old.0 != "open" && self.open_threads()?.len() >= super::threads::MAX_OPEN {
            return Err("there are already 12 open threads".into());
        }
        self.untracked(|w| {
            let rev = w.next_thread_rev()?;
            let closed = if status == "open" { None } else { Some(w.now()?) };
            w.db.execute(
                "UPDATE threads SET status = ?2, note = CASE WHEN ?3 = '' THEN note ELSE ?3 END, closed_at = ?4, rev = ?5 WHERE id = ?1",
                params![id, status, tidy(note, 160), closed, rev],
            )
            .map_err(err)?;
            Ok(())
        })?;
        Ok(old)
    }

    pub fn wupi_remove_thread(&self, id: i64) -> Result<()> {
        self.untracked(|w| {
            w.next_thread_rev()?;
            w.db.execute("DELETE FROM threads WHERE id = ?1", params![id]).map(|_| ()).map_err(err)
        })
    }

    /* Items and money */

    /// Something new the player character carries. Returns its id.
    pub fn wupi_give_item(&self, name: &str, count: i64, detail: &str) -> Result<i64> {
        let p = self.the_player()?;
        let name = tidy(name, 60);
        if name.is_empty() {
            return Err("the item needs a name".into());
        }
        if super::delta::is_money(&name) {
            return Err("that's money: use change_money".into());
        }
        self.untracked(|w| {
            w.db.execute(
                "INSERT INTO items (name, owner_id, quantity, detail) VALUES (?1, ?2, ?3, ?4)",
                params![name, p, count.clamp(1, 9999), tidy(detail, 300)],
            )
            .map_err(err)?;
            Ok(w.db.last_insert_rowid())
        })
    }

    /// Takes some or all of something the player character carries. Returns the item as it was,
    /// so Undo can put it back.
    pub fn wupi_take_item(&self, id: i64, count: Option<i64>) -> Result<Value> {
        let p = self.the_player()?;
        type Row = (Option<i64>, String, i64, i32, bool, String, i64, i32, String);
        let row: Row = self
            .db
            .query_row(
                "SELECT type_id, name, quantity, quality, equipped, category, value, tier, detail FROM items WHERE id = ?1 AND owner_id = ?2",
                params![id, p],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
            )
            .optional()
            .map_err(err)?
            .ok_or_else(|| format!("the player character isn't carrying item {id}"))?;
        let take = count.unwrap_or(row.2).clamp(1, row.2);
        self.untracked(|w| {
            if take < row.2 {
                w.db.execute("UPDATE items SET quantity = quantity - ?2 WHERE id = ?1", params![id, take]).map(|_| ()).map_err(err)
            } else {
                w.db.execute("DELETE FROM items WHERE id = ?1", params![id]).map(|_| ()).map_err(err)
            }
        })?;
        Ok(json!({
            "item": id, "name": row.1, "taken": take, "left": row.2 - take,
            "row": { "type_id": row.0, "name": row.1, "quantity": take, "quality": row.3, "equipped": row.4, "category": row.5, "value": row.6, "tier": row.7, "detail": row.8 },
            "whole": take == row.2,
        }))
    }

    /// Undo for taking an item: the same item back, or the count back onto what's left.
    pub fn wupi_restore_item(&self, id: i64, row: &Value, whole: bool) -> Result<i64> {
        let p = self.the_player()?;
        let qty = row["quantity"].as_i64().unwrap_or(1);
        self.untracked(|w| {
            if !whole && w.db.execute("UPDATE items SET quantity = quantity + ?2 WHERE id = ?1 AND owner_id = ?3", params![id, qty, p]).map_err(err)? > 0 {
                return Ok(id);
            }
            w.db.execute(
                "INSERT INTO items (type_id, name, owner_id, quantity, quality, equipped, category, value, tier, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    row["type_id"].as_i64(),
                    row["name"].as_str().unwrap_or("item"),
                    p,
                    qty,
                    row["quality"].as_i64().unwrap_or(50),
                    row["equipped"].as_bool().unwrap_or(false),
                    row["category"].as_str().unwrap_or(""),
                    row["value"].as_i64().unwrap_or(0),
                    row["tier"].as_i64().unwrap_or(0),
                    row["detail"].as_str().unwrap_or(""),
                ],
            )
            .map_err(err)?;
            Ok(w.db.last_insert_rowid())
        })
    }

    pub fn wupi_delete_item(&self, id: i64) -> Result<()> {
        self.untracked(|w| w.db.execute("DELETE FROM items WHERE id = ?1", params![id]).map(|_| ()).map_err(err))
    }

    pub fn coin_names(&self) -> Result<Vec<String>> {
        Ok(self.coins()?.into_iter().map(|c| c.0).collect())
    }

    /// Gives the player character coins from nowhere, or takes them away, through the ledger.
    /// Returns what their purse holds afterwards.
    pub fn wupi_money(&self, give: bool, amount: i64, coin: &str) -> Result<String> {
        let p = self.the_player()?;
        let want = coin.trim().to_lowercase();
        let value = self.coins()?
            .into_iter()
            .find(|(n, _)| n.to_lowercase().trim_end_matches('s') == want.trim_end_matches('s'))
            .map(|c| c.1)
            .ok_or_else(|| format!("this story's coins are {}", self.coin_names().unwrap_or_default().join(", ")))?;
        let base = amount.max(1).saturating_mul(value);
        let purse = self.purse(p)?;
        if !give && self.balance(purse)? < base {
            return Err(format!("they only have {}", self.money(self.balance(purse)?)?));
        }
        let (from, to) = if give { (super::economy::WORLD_ACCOUNT, purse) } else { (purse, super::economy::WORLD_ACCOUNT) };
        self.untracked(|w| {
            w.db.execute(
                "INSERT INTO ledger (at, turn, from_account, to_account, amount, memo) VALUES (?1, 'wupi', ?2, ?3, ?4, 'set by WUPI')",
                params![w.now()?, from, to, base],
            )
            .map(|_| ())
            .map_err(err)
        })?;
        self.money(self.balance(purse)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_round_trip_and_match_the_minds_bands() {
        for scale in [&TRUST[..], &AFFECTION[..], &FEAR[..], &HONESTY[..], &GREED[..]] {
            for (w, v) in scale {
                assert_eq!(word_for(scale, *v), *w);
                assert_eq!(value_of(scale, w), Some(*v));
            }
        }
        assert_eq!(word_for(&TRUST, 1), "somewhat trusts");
        assert_eq!(word_for(&TRUST, -1), "wary");
        assert_eq!(word_for(&TRUST, -7), "deeply distrusts");
        assert_eq!(word_for(&TRUST, 4), "trusts");
        assert_eq!(word_for(&FEAR, 1), "uneasy");
        assert_eq!(word_for(&FEAR, 4), "afraid");
    }

    fn world() -> (World, i64, i64) {
        let w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        let p = w.add_entity("player", "Wren", Some(town), 2).unwrap();
        let npc = w.add_entity("npc", "Oda", Some(town), 2).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![npc]).unwrap();
        w.seed_mind(npc, "Gruff innkeeper with a soft spot for strays", &["Keep the inn afloat".into()], "neutral").unwrap();
        (w, p, npc)
    }

    #[test]
    fn a_person_changes_and_changes_back_without_the_journal() {
        let (mut w, _, npc) = world();
        w.set_turn("msg-1", "").unwrap();
        let out = w.wupi_change_person(npc, &json!({ "personality": "Cheerful and nosy", "trust": "trusts", "greed": "greedy" })).unwrap();
        let n: i64 = w.db.query_row("SELECT COUNT(*) FROM undo_log", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "author's edits aren't tied to a turn");
        let turn: Option<String> = w.db.query_row("SELECT turn FROM undo_state WHERE id = 1", [], |r| r.get(0)).unwrap();
        assert_eq!(turn.as_deref(), Some("msg-1"), "the journal is back as it was");
        let p = w.wupi_person(npc).unwrap();
        assert_eq!(p["personality"], "Cheerful and nosy");
        assert_eq!(p["toward_player"]["trust"], "trusts");
        assert_eq!(p["greed"], "greedy");
        w.wupi_change_person(npc, &out["before"]).unwrap();
        let p = w.wupi_person(npc).unwrap();
        assert_eq!(p["personality"], "Gruff innkeeper with a soft spot for strays");
        assert_eq!(p["toward_player"]["trust"], "neutral");
        assert_eq!(p["greed"], "average");
    }

    #[test]
    fn a_person_can_be_made_to_remember_and_forget_again() {
        let (w, _, npc) = world();
        let out = w.wupi_change_person(npc, &json!({ "remember": "Wren emptied the till while Oda was in the cellar." })).unwrap();
        assert_eq!(w.wupi_person(npc).unwrap()["remembers_about_player"], json!(["Wren emptied the till while Oda was in the cellar."]));
        w.wupi_change_person(npc, &out["before"]).unwrap();
        assert_eq!(w.wupi_person(npc).unwrap()["remembers_about_player"], json!([]));
    }

    #[test]
    fn bad_words_and_missing_people_are_refused() {
        let (w, p, npc) = world();
        assert!(w.wupi_change_person(npc, &json!({ "trust": "loves" })).is_err());
        assert!(w.wupi_change_person(p, &json!({ "name": "Not me" })).is_err(), "the player character isn't a person here");
        assert!(w.wupi_change_person(9999, &json!({ "name": "Nobody" })).is_err());
    }

    #[test]
    fn items_and_money_go_both_ways() {
        let (w, _, _) = world();
        let id = w.wupi_give_item("rope", 2, "fifty feet, hemp").unwrap();
        let taken = w.wupi_take_item(id, Some(1)).unwrap();
        assert_eq!(taken["left"], 1);
        w.wupi_restore_item(id, &taken["row"], false).unwrap();
        let q: i64 = w.db.query_row("SELECT quantity FROM items WHERE id = ?1", params![id], |r| r.get(0)).unwrap();
        assert_eq!(q, 2);
        assert!(w.wupi_give_item("a pouch of silver", 1, "").is_err(), "money goes through the ledger");
        assert_eq!(w.wupi_money(true, 3, "silver").unwrap(), "3 silver");
        assert!(w.wupi_money(false, 1, "gold").is_err(), "can't take what isn't there");
        assert_eq!(w.wupi_money(false, 1, "silvers").unwrap(), "2 silver");
    }

    #[test]
    fn memories_added_by_hand_can_be_edited_and_forgotten() {
        let (w, _, _) = world();
        let id = w.wupi_add_memory("Wren swore never to return to Ashford.", None).unwrap();
        let hits = w.recall("swore Ashford", None, 5, &Default::default()).unwrap();
        assert!(hits.iter().any(|h| h.id == id));
        assert_eq!(w.wupi_edit_memory(id, "Wren promised Oda to come back by spring.", None).unwrap(), "Wren swore never to return to Ashford.");
        assert!(w.recall("swore", None, 5, &Default::default()).unwrap().iter().all(|h| h.id != id));
        assert!(w.recall("spring", None, 5, &Default::default()).unwrap().iter().any(|h| h.id == id));
        w.wupi_forget_memory(id).unwrap();
        assert!(w.wupi_memory(id).unwrap().is_none());
    }

    #[test]
    fn threads_open_settle_and_reopen() {
        let (w, _, _) = world();
        let id = w.wupi_add_thread("promise", "Bring Oda a barrel of salt", "Oda", 0).unwrap();
        assert!(w.wupi_add_thread("quest", "Nope", "", 0).is_err());
        let (old, _) = w.wupi_set_thread(id, "done", "Delivered").unwrap();
        assert_eq!(old, "open");
        assert!(w.open_threads().unwrap().is_empty());
        w.wupi_set_thread(id, "open", "").unwrap();
        assert_eq!(w.open_threads().unwrap().len(), 1);
        w.wupi_remove_thread(id).unwrap();
        assert!(w.all_threads().unwrap().is_empty());
    }
}
