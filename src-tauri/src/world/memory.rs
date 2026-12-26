//! Long term memory and Codex search, one hybrid engine for both. Every finished turn is split
//! into short passages, and every Codex entry is indexed, twice: once for keyword search (FTS5,
//! BM25, porter stemming) and once for meaning search (sqlite-vec, cosine over EmbeddingGemma 2
//! vectors). A search runs both and merges the two rankings with Reciprocal Rank Fusion, so exact
//! names and loose paraphrases both land. Every candidate also carries its cosine similarity to
//! the query, so the caller can drop the ones that only ranked because something had to.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Once;

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use super::{err, Result, World};

mod index;
pub(crate) use index::Source;

pub const DIMS: usize = 768;
/// The usual RRF constant. Higher flattens the difference between rank 1 and rank 10.
const RRF_K: f64 = 60.0;
/// How many candidates each search contributes before fusing.
const POOL: usize = 40;
/// A memory passage is at most about this long, so a recall brings back the moment, not the
/// whole turn.
pub const PASSAGE_CHARS: usize = 600;

/// Loads sqlite-vec into every connection opened after this.
pub fn register_vec() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        #[allow(clippy::missing_transmute_annotations)]
        rusqlite::ffi::sqlite3_auto_extension(Some(std::mem::transmute(sqlite_vec::sqlite3_vec_init as *const ())));
    });
}

pub(crate) fn blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn unblob(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Cosine similarity, 1 for the same direction.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut d, mut na, mut nb) = (0f32, 0f32, 0f32);
    for (x, y) in a.iter().zip(b) {
        d += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 { 0.0 } else { d / (na.sqrt() * nb.sqrt()) }
}

fn check_dims(v: &[f32]) -> Result<()> {
    if v.len() != DIMS {
        return Err(format!("embedding has {} dims, expected {DIMS}", v.len()));
    }
    Ok(())
}

/// Cuts text to at most `max` bytes on a character boundary.
pub fn clip(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Turns free text into a safe FTS5 query: every word becomes a quoted term, joined with OR.
pub(super) fn fts_query(text: &str) -> Option<String> {
    let mut seen = HashSet::new();
    let terms: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .map(|w| w.to_lowercase())
        .filter(|w| w.chars().count() >= 3 && !STOP.contains(&w.as_str()))
        .filter(|w| seen.insert(w.clone()))
        .take(40)
        .map(|w| format!("\"{w}\""))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

/// Words too common to say anything about which memory or entry is meant.
const STOP: [&str; 58] = [
    "the", "and", "you", "your", "for", "with", "that", "this", "are", "was", "were", "but", "not", "have", "has", "had", "into", "from", "they", "them",
    "she", "her", "his", "him", "its", "our", "out", "who", "what", "when", "where", "why", "how", "all", "any", "can", "could", "would", "should", "will",
    "just", "then", "than", "there", "here", "about", "some", "like", "said", "say", "says", "too", "very", "one", "now", "back", "over", "down",
];

/// One candidate from a hybrid search.
#[derive(Clone, Debug)]
pub struct Found {
    pub id: i64,
    /// The fused rank score.
    pub rrf: f64,
    /// Cosine similarity to the query vector, when there was one.
    pub sim: Option<f32>,
    /// Matched words of the query.
    pub keyword: bool,
}

/// Splits a finished turn into memory passages of about PASSAGE_CHARS: the player's part first
/// (labeled with their name), then the narration, cut on paragraph and then sentence ends. Short
/// neighbors are packed together so no passage is a lonely line.
pub fn passages(player: Option<(&str, &str)>, narration: &str) -> Vec<String> {
    let mut units: Vec<String> = Vec::new();
    if let Some((name, text)) = player.filter(|(_, text)| !text.trim().is_empty()) {
        units.extend(split_long(&format!("{name}: {}", text.trim())));
    }
    for para in narration.split('\n').map(str::trim).filter(|p| !p.is_empty()) {
        units.extend(split_long(para));
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for u in units {
        if !cur.is_empty() && cur.len() + 1 + u.len() > PASSAGE_CHARS {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(&u);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A paragraph longer than a passage, cut at sentence ends.
fn split_long(p: &str) -> Vec<String> {
    if p.is_empty() {
        return Vec::new();
    }
    if p.len() <= PASSAGE_CHARS {
        return vec![p.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for s in sentences(p) {
        // Dialogue and imported prose can contain a whole page without a full stop.
        let mut s = s;
        while s.len() > PASSAGE_CHARS {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            let prefix = clip(s, PASSAGE_CHARS);
            let end = prefix.rfind(char::is_whitespace).filter(|&i| i > 0).unwrap_or(prefix.len());
            out.push(s[..end].to_owned());
            s = s[end..].trim_start();
        }
        if !cur.is_empty() && cur.len() + 1 + s.len() > PASSAGE_CHARS {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(s);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Sentences: each ends after . ! or ? (and any closing quotes or brackets) followed by a space.
fn sentences(p: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = p.char_indices().collect();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        if matches!(chars[i].1, '.' | '!' | '?') {
            let mut j = i + 1;
            while j < chars.len() && matches!(chars[j].1, '"' | '\'' | '\u{201D}' | '\u{2019}' | ')' | '.' | '!' | '?' | '*') {
                j += 1;
            }
            if j < chars.len() && chars[j].1.is_whitespace() {
                let end = chars[j].0;
                let s = p[start..end].trim();
                if !s.is_empty() {
                    out.push(s);
                }
                start = end;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    let s = p[start..].trim();
    if !s.is_empty() {
        out.push(s);
    }
    out
}

/* Memory */

#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    pub id: i64,
    pub turn: String,
    pub kind: String,
    pub text: String,
    /// The fused rank score, for ordering.
    pub score: f64,
    /// Cosine similarity to the query vector, when there was one.
    pub sim: Option<f32>,
    /// Matched words of the query.
    pub keyword: bool,
    /// World time it happened, in minutes.
    pub at: i64,
    /// Where it happened, when known.
    pub place: Option<String>,
}

impl Hit {
    pub fn when(&self) -> String {
        if self.at < 0 { "earlier, time unknown".into() } else { super::clock::describe(self.at) }
    }
}

impl World {
    /// Runs a keyword search on `fts` and a meaning search on `vec` (two indexes sharing rowids)
    /// and fuses them. Keyword only candidates get their similarity measured too, so the caller
    /// can judge every candidate the same way. Best first.
    fn hybrid(&self, fts: &str, vec: &str, query: &str, embedding: Option<&[f32]>, excluded: &HashSet<i64>) -> Result<Vec<Found>> {
        // Overfetch by the exact number of ineligible passages, then rank eligible rows only.
        let pool = POOL + excluded.len();
        let mut found: HashMap<i64, Found> = HashMap::new();
        if let Some(q) = fts_query(query) {
            let mut stmt = self.db.prepare(&format!("SELECT rowid FROM {fts} WHERE {fts} MATCH ?1 ORDER BY rank LIMIT ?2")).map_err(err)?;
            let ids: Vec<i64> = stmt
                .query_map(params![q, pool as i64], |r| r.get(0))
                .map_err(err)?
                .collect::<std::result::Result<_, _>>()
                .map_err(err)?;
            for (rank, id) in ids.into_iter().filter(|id| !excluded.contains(id)).take(POOL).enumerate() {
                let f = found.entry(id).or_insert(Found { id, rrf: 0.0, sim: None, keyword: false });
                f.rrf += 1.0 / (RRF_K + rank as f64 + 1.0);
                f.keyword = true;
            }
        }
        if let Some(v) = embedding {
            check_dims(v)?;
            // vec0 limits k to 4096. Large explicit skip lists use exact cosine instead.
            let sql = if pool > 4096 {
                format!("SELECT rowid, vec_distance_cosine(embedding,?1) AS distance FROM {vec} ORDER BY distance LIMIT ?2")
            } else {
                format!("SELECT rowid, distance FROM {vec} WHERE embedding MATCH ?1 AND k = ?2 ORDER BY distance")
            };
            let mut stmt = self.db.prepare(&sql).map_err(err)?;
            let rows: Vec<(i64, f64)> = stmt
                .query_map(params![blob(v), pool as i64], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(err)?
                .collect::<std::result::Result<_, _>>()
                .map_err(err)?;
            for (rank, (id, distance)) in rows.into_iter().filter(|(id, _)| !excluded.contains(id)).take(POOL).enumerate() {
                let f = found.entry(id).or_insert(Found { id, rrf: 0.0, sim: None, keyword: false });
                f.rrf += 1.0 / (RRF_K + rank as f64 + 1.0);
                f.sim = Some(1.0 - distance as f32);
            }
            let mut stmt = self.db.prepare(&format!("SELECT embedding FROM {vec} WHERE rowid = ?1")).map_err(err)?;
            for f in found.values_mut().filter(|f| f.sim.is_none()) {
                if let Some(b) = stmt.query_row(params![f.id], |r| r.get::<_, Vec<u8>>(0)).optional().map_err(err)? {
                    f.sim = Some(cosine(v, &unblob(&b)));
                }
            }
        }
        let mut out: Vec<Found> = found.into_values().collect();
        out.sort_by(|a, b| b.rrf.partial_cmp(&a.rrf).unwrap_or(Ordering::Equal).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    /// Stores a memory. One per turn and kind: storing again replaces it.
    pub fn remember(&self, turn: &str, kind: &str, text: &str, importance: i32, location: Option<i64>, embedding: Option<&[f32]>) -> Result<i64> {
        if let Some(v) = embedding {
            check_dims(v)?;
        }
        let tx = self.tx()?;
        self.forget(turn, kind)?;
        let id = self.insert_memory(turn, kind, text, importance, location, embedding)?;
        tx.commit().map_err(err)?;
        Ok(id)
    }

    /// Stores a finished turn as passages (see `passages`), each with its own vector, replacing
    /// whatever an earlier version of the turn left behind (a reroll).
    #[cfg(test)]
    pub fn remember_turn(&self, turn: &str, parts: &[(String, Option<Vec<f32>>)], location: Option<i64>) -> Result<()> {
        for v in parts.iter().filter_map(|p| p.1.as_deref()) {
            check_dims(v)?;
        }
        let tx = self.tx()?;
        for k in self.turn_kinds(turn)? {
            if k == "turn" || k.starts_with("turn.") {
                self.forget(turn, &k)?;
            }
        }
        for (i, (text, v)) in parts.iter().enumerate() {
            self.insert_memory(turn, &format!("turn.{i}"), text, 1, location, v.as_deref())?;
        }
        tx.commit().map_err(err)?;
        Ok(())
    }

    fn insert_memory(&self, turn: &str, kind: &str, text: &str, importance: i32, location: Option<i64>, embedding: Option<&[f32]>) -> Result<i64> {
        let id: i64 = self.db.query_row("UPDATE memory_sequence SET last_id=last_id+1 RETURNING last_id", [], |r| r.get(0)).map_err(err)?;
        self.db
            .execute(
                "INSERT INTO memories (id, at, turn, kind, text, importance, location_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, self.now()?, turn, kind, text, importance, location],
            )
            .map_err(err)?;
        self.db.execute("INSERT INTO memories_fts (rowid, text) VALUES (?1, ?2)", params![id, text]).map_err(err)?;
        if let Some(v) = embedding {
            self.db.execute("INSERT INTO memories_vec (rowid, embedding) VALUES (?1, ?2)", params![id, blob(v)]).map_err(err)?;
        } else {
            self.db.execute("INSERT INTO memory_pending(id) VALUES (?1)", [id]).map_err(err)?;
        }
        Ok(id)
    }

    fn forget(&self, turn: &str, kind: &str) -> Result<()> {
        let old: Option<(i64, String)> = self
            .db
            .query_row("SELECT id, text FROM memories WHERE turn = ?1 AND kind = ?2", params![turn, kind], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(err)?;
        if let Some((id, text)) = old {
            self.db.execute("INSERT INTO memories_fts (memories_fts, rowid, text) VALUES ('delete', ?1, ?2)", params![id, text]).map_err(err)?;
            self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
            self.db.execute("DELETE FROM memories WHERE id = ?1", params![id]).map_err(err)?;
        }
        Ok(())
    }

    fn turn_kinds(&self, turn: &str) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT kind FROM memories WHERE turn = ?1").map_err(err)?;
        let rows = stmt.query_map(params![turn], |r| r.get(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// The story's time when this reply was told, if it's known.
    pub fn told_at(&self, turn: &str) -> Result<Option<i64>> {
        self.db.query_row("SELECT at FROM memory_sources WHERE turn = ?1 AND at >= 0", [turn], |r| r.get(0)).optional().map_err(err)
    }

    /// Drops every memory of a turn (the message was deleted).
    pub fn forget_turn(&self, turn: &str) -> Result<()> {
        for k in self.turn_kinds(turn)? {
            self.forget(turn, &k)?;
        }
        Ok(())
    }

    /// Settings > Storage > Reset Memory: drops every passage kept from the story's turns (the
    /// next sync stores them again from the messages, Ai::sync_memory) and every Codex vector
    /// (made again from the card's entries), so all of it comes back made by the memory model
    /// there is now. Facts added through WUPI can't be rebuilt from anything: they stay, without
    /// their vectors, and are handed back to be given new ones (`set_memory_vector`).
    pub fn reset_memory(&self) -> Result<Vec<(i64, String)>> {
        let tx = self.tx()?;
        self.db.execute("DELETE FROM personal_vectors", []).map_err(err)?;
        self.db.execute("UPDATE memory_sources SET ready=0", []).map_err(err)?;
        let turns: Vec<(i64, String)> = {
            let mut stmt = self.db.prepare("SELECT id, text FROM memories WHERE kind = 'turn' OR kind LIKE 'turn.%'").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (id, text) in &turns {
            self.db.execute("INSERT INTO memories_fts (memories_fts, rowid, text) VALUES ('delete', ?1, ?2)", params![id, text]).map_err(err)?;
            self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
            self.db.execute("DELETE FROM memories WHERE id = ?1", params![id]).map_err(err)?;
        }
        let facts: Vec<(i64, String)> = {
            let mut stmt = self.db.prepare("SELECT id, text FROM memories ORDER BY id").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for (id, _) in &facts {
            self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
        }
        self.db.execute("INSERT OR IGNORE INTO memory_pending SELECT id FROM memories", []).map_err(err)?;
        self.db.execute("DELETE FROM codex_vec", []).map_err(err)?;
        self.db.execute("UPDATE codex SET embedded = 0", []).map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(facts)
    }

    /// A memory's new vector, after Reset Memory.
    pub fn set_memory_vector(&self, id: i64, text: &str, v: &[f32]) -> Result<()> {
        check_dims(v)?;
        let tx = self.tx()?;
        // The embedder can finish after an edit, a branch change, a reset or a deletion.
        if self.db.execute("DELETE FROM memory_pending WHERE id=?1 AND EXISTS (SELECT 1 FROM memories WHERE id=?1 AND text=?2)", params![id, text]).map_err(err)? == 0 {
            return Ok(());
        }
        self.db.execute("DELETE FROM memories_vec WHERE rowid = ?1", params![id]).map_err(err)?;
        self.db.execute("INSERT INTO memories_vec (rowid, embedding) VALUES (?1, ?2)", params![id, blob(v)]).map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(())
    }

    /// Turn ids that have memories of a kind, for cleaning up after deleted messages. A kind like
    /// "turn" also covers its passages ("turn.0", "turn.1"...).
    pub fn memory_turns(&self, kind: &str) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT DISTINCT turn FROM memories WHERE kind = ?1 OR kind LIKE ?1 || '.%'").map_err(err)?;
        let rows = stmt.query_map(params![kind], |r| r.get(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Hybrid search over memory. `skip` holds turns already in front of the narrator, so recall
    /// only brings back what has scrolled out of view. Ranked, not judged: every hit carries its
    /// similarity and whether it matched a keyword, and the caller decides what's relevant.
    pub fn recall(&self, query: &str, embedding: Option<&[f32]>, k: usize, skip: &HashSet<String>) -> Result<Vec<Hit>> {
        self.recall_unseen(query, embedding, k, skip, &HashSet::new())
    }

    pub(crate) fn recall_unseen(&self, query: &str, embedding: Option<&[f32]>, k: usize, skip: &HashSet<String>, seen: &HashSet<String>) -> Result<Vec<Hit>> {
        let mut excluded = HashSet::new();
        if !skip.is_empty() {
            let mut stmt = self.db.prepare_cached("SELECT id FROM memories WHERE turn IN (SELECT value FROM json_each(?1))").map_err(err)?;
            let rows = stmt.query_map([serde_json::to_string(skip).map_err(err)?], |r| r.get::<_,i64>(0)).map_err(err)?;
            for id in rows {
                excluded.insert(id.map_err(err)?);
            }
        }
        if !seen.is_empty() {
            let mut stmt = self.db.prepare_cached("SELECT id FROM memories WHERE turn=?1 AND kind=?2").map_err(err)?;
            for key in seen {
                if let Some((turn,kind)) = key.rsplit_once('/')
                    && let Some(id) = stmt.query_row(params![turn,kind], |r| r.get::<_,i64>(0)).optional().map_err(err)? {
                    excluded.insert(id);
                }
            }
        }
        let mut hits = Vec::new();
        for f in self.hybrid("memories_fts", "memories_vec", query, embedding, &excluded)? {
            let row: Option<(String, String, String, i32, i64, Option<String>)> = self
                .db
                .query_row(
                    "SELECT m.turn, m.kind, m.text, m.importance, m.at, COALESCE(s.place,l.name)
                     FROM memories m LEFT JOIN locations l ON l.id=m.location_id
                     LEFT JOIN memory_sources s ON s.turn=m.turn WHERE m.id=?1",
                    params![f.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                )
                .optional()
                .map_err(err)?;
            let Some((turn, kind, text, importance, at, place)) = row else { continue };
            if skip.contains(&turn) {
                continue;
            }
            // Important memories (the archivist's facts, later) get a small nudge.
            hits.push(Hit { id: f.id, turn, kind, text, score: f.rrf + importance as f64 * 0.002, sim: f.sim, keyword: f.keyword, at, place });
        }
        hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal).then_with(|| a.id.cmp(&b.id)));
        hits.truncate(k);
        Ok(hits)
    }
}

/* Codex */

#[derive(Clone, Debug)]
pub struct CodexHit {
    /// The entry's id on the card.
    pub entry: String,
    pub sim: Option<f32>,
    pub keyword: bool,
}

/// A Codex entry waiting for its vector.
#[derive(Clone, Debug)]
pub struct CodexPending {
    pub row: i64,
    pub keywords: String,
    pub description: String,
}

impl World {
    /// Keeps the Codex index in step with the card's entries, given as (id, keywords joined,
    /// description): new and changed entries are (re)indexed, removed or emptied ones dropped.
    /// Cheap when nothing changed. Returns up to `limit` entries still waiting for a vector.
    pub fn sync_codex(&self, entries: &[(String, String, String)], limit: usize) -> Result<Vec<CodexPending>> {
        let tx = self.tx()?;
        let mut have: HashMap<String, (i64, String, String)> = {
            let mut stmt = self.db.prepare("SELECT entry, id, keywords, description FROM codex").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let mut seen = HashSet::new();
        for (entry, keywords, description) in entries {
            let description = description.trim();
            if description.is_empty() || !seen.insert(entry.as_str()) {
                continue;
            }
            match have.remove(entry) {
                Some((_, k, d)) if k == *keywords && d == description => {}
                Some((id, k, d)) => {
                    self.codex_unindex(id, &k, &d)?;
                    self.db
                        .execute("UPDATE codex SET keywords = ?2, description = ?3, embedded = 0 WHERE id = ?1", params![id, keywords, description])
                        .map_err(err)?;
                    self.db
                        .execute("INSERT INTO codex_fts (rowid, keywords, description) VALUES (?1, ?2, ?3)", params![id, keywords, description])
                        .map_err(err)?;
                }
                None => {
                    self.db
                        .execute("INSERT INTO codex (entry, keywords, description) VALUES (?1, ?2, ?3)", params![entry, keywords, description])
                        .map_err(err)?;
                    let id = self.db.last_insert_rowid();
                    self.db
                        .execute("INSERT INTO codex_fts (rowid, keywords, description) VALUES (?1, ?2, ?3)", params![id, keywords, description])
                        .map_err(err)?;
                }
            }
        }
        for (_, (id, k, d)) in have {
            self.codex_unindex(id, &k, &d)?;
            self.db.execute("DELETE FROM codex WHERE id = ?1", params![id]).map_err(err)?;
        }
        tx.commit().map_err(err)?;
        let mut stmt = self.db.prepare("SELECT id, keywords, description FROM codex WHERE embedded = 0 ORDER BY id LIMIT ?1").map_err(err)?;
        let rows = stmt
            .query_map(params![limit as i64], |r| Ok(CodexPending { row: r.get(0)?, keywords: r.get(1)?, description: r.get(2)? }))
            .map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    fn codex_unindex(&self, id: i64, keywords: &str, description: &str) -> Result<()> {
        self.db
            .execute("INSERT INTO codex_fts (codex_fts, rowid, keywords, description) VALUES ('delete', ?1, ?2, ?3)", params![id, keywords, description])
            .map_err(err)?;
        self.db.execute("DELETE FROM codex_vec WHERE rowid = ?1", params![id]).map_err(err)?;
        Ok(())
    }

    /// Stores an entry's vector, but only if the entry still reads the way it did when the vector
    /// was made (it may have been edited meanwhile). Returns whether it was stored.
    pub fn set_codex_vector(&self, p: &CodexPending, v: &[f32]) -> Result<bool> {
        check_dims(v)?;
        let tx = self.tx()?;
        let n = self
            .db
            .execute(
                "UPDATE codex SET embedded = 1 WHERE id = ?1 AND keywords = ?2 AND description = ?3",
                params![p.row, p.keywords, p.description],
            )
            .map_err(err)?;
        if n == 1 {
            self.db.execute("DELETE FROM codex_vec WHERE rowid = ?1", params![p.row]).map_err(err)?;
            self.db.execute("INSERT INTO codex_vec (rowid, embedding) VALUES (?1, ?2)", params![p.row, blob(v)]).map_err(err)?;
        }
        tx.commit().map_err(err)?;
        Ok(n == 1)
    }

    /// Hybrid search over the Codex. Ranked, not judged, like `recall`.
    pub fn search_codex(&self, query: &str, embedding: Option<&[f32]>, k: usize) -> Result<Vec<CodexHit>> {
        let mut out = Vec::new();
        for f in self.hybrid("codex_fts", "codex_vec", query, embedding, &HashSet::new())? {
            let entry: Option<String> = self.db.query_row("SELECT entry FROM codex WHERE id = ?1", params![f.id], |r| r.get(0)).optional().map_err(err)?;
            if let Some(entry) = entry {
                out.push(CodexHit { entry, sim: f.sim, keyword: f.keyword });
            }
            if out.len() >= k {
                break;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake embedding: one hot-ish vectors so "meaning" is controllable in tests.
    fn vec_for(seed: usize) -> Vec<f32> {
        let mut v = vec![0.01f32; DIMS];
        v[seed % DIMS] = 1.0;
        v[(seed * 7 + 3) % DIMS] = 0.5;
        v
    }

    #[test]
    fn keyword_and_meaning_both_find_things() {
        let w = World::in_memory().unwrap();
        w.remember("t1", "turn", "Mara slipped the merchant's silver ring into her sleeve.", 1, None, Some(&vec_for(1))).unwrap();
        w.remember("t2", "turn", "The river froze over during the long winter.", 1, None, Some(&vec_for(2))).unwrap();
        w.remember("t3", "turn", "A guard captain named Holt watched the gates.", 1, None, Some(&vec_for(3))).unwrap();

        let by_word = w.recall("who has the silver ring", None, 3, &HashSet::new()).unwrap();
        assert_eq!(by_word[0].turn, "t1");
        assert!(by_word[0].keyword);

        let by_meaning = w.recall("zzz", Some(&vec_for(3)), 3, &HashSet::new()).unwrap();
        assert_eq!(by_meaning[0].turn, "t3");
        assert!(by_meaning[0].sim.unwrap() > 0.99);

        // Both agreeing beats either alone.
        let fused = w.recall("winter river", Some(&vec_for(2)), 3, &HashSet::new()).unwrap();
        assert_eq!(fused[0].turn, "t2");
    }

    #[test]
    fn keyword_only_candidates_are_measured_too() {
        let w = World::in_memory().unwrap();
        w.remember("t1", "turn", "Holt took the bribe.", 1, None, Some(&vec_for(1))).unwrap();
        // The query vector points somewhere else entirely, but the word still finds it, and its
        // similarity is known, so the caller can judge it like any other candidate.
        let hits = w.recall("Holt", Some(&vec_for(9)), 3, &HashSet::new()).unwrap();
        assert_eq!(hits[0].turn, "t1");
        assert!(hits[0].keyword);
        assert!(hits[0].sim.unwrap() < 0.5);
    }

    #[test]
    fn stems_match_other_forms_of_a_word() {
        let w = World::in_memory().unwrap();
        w.remember("t1", "turn", "Captain Holt takes bribes in copper.", 1, None, None).unwrap();
        assert_eq!(w.recall("which guard can be bribed", None, 3, &HashSet::new()).unwrap()[0].turn, "t1");
    }

    #[test]
    fn rerolls_replace_and_deletes_forget() {
        let w = World::in_memory().unwrap();
        w.remember("t1", "turn", "First version about dragons.", 1, None, Some(&vec_for(1))).unwrap();
        w.remember("t1", "turn", "Second version about goblins.", 1, None, Some(&vec_for(1))).unwrap();
        assert!(w.recall("dragons", None, 5, &HashSet::new()).unwrap().is_empty());
        assert_eq!(w.recall("goblins", None, 5, &HashSet::new()).unwrap().len(), 1);
        w.forget_turn("t1").unwrap();
        assert!(w.recall("goblins", Some(&vec_for(1)), 5, &HashSet::new()).unwrap().is_empty());
    }

    #[test]
    fn reset_drops_turns_and_vectors_and_keeps_facts_to_embed_again() {
        let w = World::in_memory().unwrap();
        w.remember_turn("t1", &[("The ferryman took two coins.".to_string(), Some(vec_for(1)))], None).unwrap();
        let fact = w.remember("f1", "fact", "Wren hates boats.", 3, None, Some(&vec_for(2))).unwrap();
        let facts = w.reset_memory().unwrap();
        assert_eq!(facts, vec![(fact, "Wren hates boats.".to_string())]);
        assert!(w.memory_turns("turn").unwrap().is_empty(), "turns come back from the messages");
        assert!(w.recall("ferryman coins", None, 5, &HashSet::new()).unwrap().is_empty());
        // The fact stays findable by its words, and by meaning once it has its new vector.
        assert_eq!(w.recall("boats", None, 5, &HashSet::new()).unwrap().len(), 1);
        assert!(w.recall("zzz", Some(&vec_for(2)), 5, &HashSet::new()).unwrap().iter().all(|h| h.sim.is_none_or(|s| s < 0.9)));
        w.set_memory_vector(fact, "Wren hates boats.", &vec_for(2)).unwrap();
        assert!(w.recall("zzz", Some(&vec_for(2)), 5, &HashSet::new()).unwrap()[0].sim.unwrap() > 0.99);
    }

    #[test]
    fn turns_are_kept_as_passages_and_rerolls_replace_all_of_them() {
        let w = World::in_memory().unwrap();
        let long = "The dragon woke. ".repeat(60);
        let parts = passages(Some(("Rook", "I draw my sword.")), &format!("{long}\n\nThe cave shook with its roar."));
        assert!(parts.len() >= 2);
        assert!(parts[0].starts_with("Rook: I draw my sword."));
        assert!(parts.iter().all(|p| p.len() <= PASSAGE_CHARS + 20));
        let with_vecs: Vec<(String, Option<Vec<f32>>)> = parts.iter().enumerate().map(|(i, p)| (p.clone(), Some(vec_for(i + 1)))).collect();
        w.remember_turn("t1", &with_vecs, None).unwrap();
        assert_eq!(w.memory_turns("turn").unwrap(), vec!["t1".to_string()]);
        assert!(!w.recall("roar", None, 5, &HashSet::new()).unwrap().is_empty());

        // The reroll says something else: none of the old passages survive.
        w.remember_turn("t1", &[("Rook: I run.\nThe goblins chase him.".into(), Some(vec_for(4)))], None).unwrap();
        assert!(w.recall("dragon roar", None, 5, &HashSet::new()).unwrap().is_empty());
        assert_eq!(w.recall("goblins", None, 5, &HashSet::new()).unwrap().len(), 1);
        let n: i64 = w.db.query_row("SELECT COUNT(*) FROM memories_vec", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);

        w.forget_turn("t1").unwrap();
        assert!(w.memory_turns("turn").unwrap().is_empty());
    }

    #[test]
    fn passages_keep_every_word_and_cut_on_sentences() {
        let text = "\u{201C}Run!\u{201D} she shouted. The bridge gave way beneath them. ".repeat(20);
        let parts = passages(None, &text);
        assert!(parts.len() > 1);
        let joined = parts.join(" ");
        assert_eq!(joined.matches("bridge gave way").count(), 20);
        for p in &parts {
            assert!(p.ends_with(['.', '!', '?', '\u{201D}']), "cut mid sentence: {p}");
        }
        assert!(passages(Some(("Rook", "  ")), "").is_empty());
    }

    #[test]
    fn skips_what_the_narrator_can_already_see() {
        let w = World::in_memory().unwrap();
        w.remember("old", "turn", "The ring was hidden under the floorboard.", 1, None, None).unwrap();
        w.remember("recent", "turn", "You asked about the ring again.", 1, None, None).unwrap();
        let skip: HashSet<String> = ["recent".to_string()].into();
        let hits = w.recall("ring", None, 5, &skip).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].turn, "old");
    }

    #[test]
    fn upgrades_v15_and_resumes_missing_vectors_without_replacing_valid_ones() {
        let w = World::in_memory().unwrap();
        let vector = vec_for(4);
        w.set_now(701).unwrap();
        w.remember_turn("old", &[("The captain has a compass.".into(),Some(vector.clone()))],None).unwrap();
        let fact = w.wupi_add_memory("A handwritten fact.",None).unwrap();
        w.db.execute_batch("DROP TABLE memory_sources; DROP TABLE memory_edits; DROP TABLE memory_pending;
            DROP TABLE memory_sequence; DROP TABLE memory_encoder; PRAGMA user_version=15;").unwrap();
        let w = World::init(w.db).unwrap();
        let source = Source {turn:"old",revision:"v1".into(),latest:false};
        w.sync_passages(&[source], |_| vec!["The captain has a compass.".into()]).unwrap();
        assert_eq!(w.pending_passages(10).unwrap(),vec![(fact,"A handwritten fact.".to_string())]);
        w.use_encoder("model1").unwrap();
        let hit = &w.recall("",Some(&vector),1,&HashSet::new()).unwrap()[0];
        assert_eq!(hit.at,701);
        w.use_encoder("model2").unwrap();
        assert!(w.recall("",Some(&vector),1,&HashSet::new()).unwrap().is_empty());
        assert_eq!(w.pending_passages(10).unwrap().len(),2);
        assert_eq!(w.recall("compass",None,1,&HashSet::new()).unwrap()[0].id,hit.id);
        w.wupi_forget_memory(fact).unwrap();
        assert!(w.wupi_add_memory("A later fact.",None).unwrap()>fact);
    }

    #[test]
    fn only_switching_the_latest_reply_restamps_the_scene() {
        let w = World::in_memory().unwrap();
        let sync = |time, revision: &str, latest| {
            w.set_now(time).unwrap();
            let src = Source { turn: "reply", revision: revision.into(), latest };
            w.sync_passages(&[src], |_| vec!["The compass points north.".into()]).unwrap();
            w.recall("compass", None, 1, &HashSet::new()).unwrap()[0].at
        };
        assert_eq!(sync(700, "1:p:a", true), 700);
        assert_eq!(sync(800, "1:q:a", true), 700);
        assert_eq!(sync(900, "1:q:b", true), 900);
        assert_eq!(sync(950, "1:q:c", false), 900);
        w.reset_memory().unwrap();
        assert_eq!(sync(980, "1:q:c", true), 900);
    }

    #[test]
    fn excludes_visible_rows_before_ranking_both_indexes() {
        let w = World::in_memory().unwrap();
        let target = vec_for(1);
        let mut skip = HashSet::new();
        let mut seen = HashSet::new();
        for i in 0..85 {
            let turn = format!("recent{i}");
            w.remember(&turn, "turn.0", "sapphire", 1, None, Some(&target)).unwrap();
            if i < 45 { skip.insert(turn); } else { seen.insert(format!("{turn}/turn.0")); }
        }
        w.remember("original", "turn.0", "The sapphire was hidden in the mill at midnight.", 1, None, Some(&vec_for(2))).unwrap();
        for (q, v) in [("sapphire", None), ("", Some(target.as_slice())), ("sapphire", Some(target.as_slice()))] {
            let hits = w.recall_unseen(q, v, 3, &skip, &seen).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].turn, "original");
        }
    }

    #[test]
    fn unbroken_text_and_multibyte_names_fit_the_passage_limit() {
        let text = "猫".repeat(2201);
        let parts = passages(Some(("Wren", &text)), &text);
        assert!(parts.iter().all(|p| !p.is_empty() && p.len() <= PASSAGE_CHARS));
        assert_eq!(parts.concat().matches('猫').count(), 4402);
    }

    #[test]
    fn memories_know_when_and_where() {
        let w = World::in_memory().unwrap();
        w.db.execute("INSERT INTO locations (id, kind, name) VALUES (1, 'settlement', 'Harrowmere')", []).unwrap();
        w.set_now(2 * 24 * 60 + 18 * 60).unwrap();
        w.remember_turn("t1", &[("Rook: I buy the lantern.".into(), None)], Some(1)).unwrap();
        let h = &w.recall("lantern", None, 1, &HashSet::new()).unwrap()[0];
        assert_eq!(h.place.as_deref(), Some("Harrowmere"));
        assert_eq!(super::super::clock::describe(h.at), "Day 3, 18:00");
    }

    fn entry(id: &str, k: &str, d: &str) -> (String, String, String) {
        (id.into(), k.into(), d.into())
    }

    #[test]
    fn the_codex_index_follows_the_card() {
        let w = World::in_memory().unwrap();
        let mut card = vec![
            entry("a", "Sorrel, wandering mage", "A pyromancer who teaches in secret."),
            entry("b", "Inquisition", "The church order that hunts unlicensed mages."),
            entry("c", "Empty", "   "),
        ];
        let pending = w.sync_codex(&card, 10).unwrap();
        assert_eq!(pending.len(), 2, "empty entries aren't indexed");
        for (i, p) in pending.iter().enumerate() {
            assert!(w.set_codex_vector(p, &vec_for(i + 1)).unwrap());
        }
        assert!(w.sync_codex(&card, 10).unwrap().is_empty(), "nothing changed, nothing to embed");

        // Found by keyword (stemmed) and by meaning.
        assert_eq!(w.search_codex("rumors of inquisitions spreading", None, 3).unwrap()[0].entry, "b");
        assert_eq!(w.search_codex("zzz", Some(&vec_for(1)), 3).unwrap()[0].entry, "a");

        // Editing an entry reindexes it; a vector made from the old words is refused.
        let stale = w.sync_codex(&card, 10).unwrap();
        assert!(stale.is_empty());
        card[1].2 = "Grey robed hunters with silver chains.".into();
        let pending = w.sync_codex(&card, 10).unwrap();
        assert_eq!(pending.len(), 1);
        let old = CodexPending { row: pending[0].row, keywords: "Inquisition".into(), description: "The church order that hunts unlicensed mages.".into() };
        assert!(!w.set_codex_vector(&old, &vec_for(5)).unwrap());
        assert!(w.search_codex("unlicensed", None, 3).unwrap().is_empty());
        assert_eq!(w.search_codex("silver chains", None, 3).unwrap()[0].entry, "b");

        // Removing an entry from the card removes it from the index.
        card.remove(0);
        w.sync_codex(&card, 10).unwrap();
        assert!(w.search_codex("pyromancer", Some(&vec_for(1)), 3).unwrap().iter().all(|h| h.entry != "a"));
        let n: i64 = w.db.query_row("SELECT COUNT(*) FROM codex_vec", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "b's vector was dropped when it changed, a's when it was removed");
    }

    /// Real EmbeddingGemma 2 vectors from a running embedder. Run with:
    /// WUPI_EMBED_URL=http://127.0.0.1:8818 cargo test --lib real_embeddings -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn real_embeddings_find_paraphrases() {
        let url = std::env::var("WUPI_EMBED_URL").expect("set WUPI_EMBED_URL");
        let http = reqwest::Client::new();
        let embed = |texts: Vec<String>| {
            let http = http.clone();
            let url = url.clone();
            async move {
                let v: serde_json::Value = http.post(format!("{url}/v1/embeddings")).json(&serde_json::json!({ "input": texts })).send().await.unwrap().json().await.unwrap();
                v["data"].as_array().unwrap().iter().map(|d| d["embedding"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect::<Vec<f32>>()).collect::<Vec<_>>()
            }
        };
        let story = [
            "Mara slipped the merchant's silver ring into her sleeve while he argued with the guard.",
            "The river froze over during the long winter and the ferry stopped running.",
            "Captain Holt keeps the city gates shut after dark and takes bribes in copper.",
            "Rook paid the blacksmith to repair the cracked buckler before the tournament.",
            "Wolves have been seen near the old mill on the north road.",
            "The innkeeper's daughter is secretly learning fire magic from a wandering mage.",
        ];
        let docs: Vec<String> = story.iter().map(|t| format!("title: none | text: {t}")).collect();
        let vecs = embed(docs).await;
        let w = World::in_memory().unwrap();
        for (i, (t, v)) in story.iter().zip(&vecs).enumerate() {
            assert_eq!(v.len(), DIMS);
            w.remember(&format!("t{i}"), "turn", t, 1, None, Some(v)).unwrap();
        }
        let cases = [("who stole the jewelry", "t0"), ("which official can be paid off", "t2"), ("is anyone studying sorcery", "t5"), ("Holt", "t2")];
        for (q, want) in cases {
            let qv = embed(vec![format!("task: search result | query: {q}")]).await.pop().unwrap();
            let hits = w.recall(q, Some(&qv), 3, &HashSet::new()).unwrap();
            for h in &hits {
                println!("{q:34} {:.4} sim={:.3}  {}", h.score, h.sim.unwrap_or(0.0), h.text);
            }
            // The narrator gets several memories per turn, so the right one has to make the top two.
            assert!(hits.iter().take(2).any(|h| h.turn == want), "query {q}");
        }
    }
}
