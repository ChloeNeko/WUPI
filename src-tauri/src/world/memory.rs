//! Long term memory: every finished turn (and later the archivist's scene summaries and facts)
//! is stored twice, once for keyword search (FTS5, BM25) and once for meaning search
//! (sqlite-vec, cosine over EmbeddingGemma 2 vectors). A recall runs both and merges the two
//! rankings with Reciprocal Rank Fusion, so exact names and loose paraphrases both land.

use std::collections::{HashMap, HashSet};
use std::sync::Once;

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use super::{err, Result, World};

pub const DIMS: usize = 768;
/// The usual RRF constant. Higher flattens the difference between rank 1 and rank 10.
const RRF_K: f64 = 60.0;
/// How many candidates each search contributes before fusing.
const POOL: usize = 40;

/// Loads sqlite-vec into every connection opened after this.
pub fn register_vec() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        #[allow(clippy::missing_transmute_annotations)]
        rusqlite::ffi::sqlite3_auto_extension(Some(std::mem::transmute(sqlite_vec::sqlite3_vec_init as *const ())));
    });
}

fn blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Turns free text into a safe FTS5 query: every word becomes a quoted term, joined with OR.
fn fts_query(text: &str) -> Option<String> {
    let mut seen = HashSet::new();
    let terms: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .map(|w| w.trim_matches('\'').to_lowercase())
        .filter(|w| w.chars().count() >= 3 && !STOP.contains(&w.as_str()))
        .filter(|w| seen.insert(w.clone()))
        .take(32)
        .map(|w| format!("\"{}\"", w.replace('"', "")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

const STOP: [&str; 24] = [
    "the", "and", "you", "your", "for", "with", "that", "this", "are", "was", "were", "but", "not", "have", "has", "had", "into", "from", "they", "them",
    "she", "her", "his", "him",
];

#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    pub id: i64,
    pub turn: String,
    pub kind: String,
    pub text: String,
    pub score: f64,
}

impl World {
    /// Stores a memory. One per turn and kind: storing again (a reroll) replaces it.
    pub fn remember(&self, turn: &str, kind: &str, text: &str, importance: i32, location: Option<i64>, embedding: Option<&[f32]>) -> Result<i64> {
        if let Some(v) = embedding {
            if v.len() != DIMS {
                return Err(format!("embedding has {} dims, expected {DIMS}", v.len()));
            }
        }
        let tx = self.db.unchecked_transaction().map_err(err)?;
        self.forget(turn, kind)?;
        self.db
            .execute(
                "INSERT INTO memories (at, turn, kind, text, importance, location_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![self.now()?, turn, kind, text, importance, location],
            )
            .map_err(err)?;
        let id = self.db.last_insert_rowid();
        self.db.execute("INSERT INTO memories_fts (rowid, text) VALUES (?1, ?2)", params![id, text]).map_err(err)?;
        if let Some(v) = embedding {
            self.db.execute("INSERT INTO memories_vec (rowid, embedding) VALUES (?1, ?2)", params![id, blob(v)]).map_err(err)?;
        }
        tx.commit().map_err(err)?;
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

    /// Drops every memory of a turn (the message was deleted).
    pub fn forget_turn(&self, turn: &str) -> Result<()> {
        let kinds: Vec<String> = {
            let mut stmt = self.db.prepare("SELECT kind FROM memories WHERE turn = ?1").map_err(err)?;
            let rows = stmt.query_map(params![turn], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for k in kinds {
            self.forget(turn, &k)?;
        }
        Ok(())
    }

    /// Turn ids that have memories, for cleaning up after deleted messages.
    pub fn memory_turns(&self, kind: &str) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT turn FROM memories WHERE kind = ?1").map_err(err)?;
        let rows = stmt.query_map(params![kind], |r| r.get(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Hybrid search. `skip` holds turns already in front of the narrator, so recall only brings
    /// back what has scrolled out of view.
    pub fn recall(&self, query: &str, embedding: Option<&[f32]>, k: usize, skip: &HashSet<String>) -> Result<Vec<Hit>> {
        let mut score: HashMap<i64, f64> = HashMap::new();
        if let Some(q) = fts_query(query) {
            let mut stmt = self
                .db
                .prepare("SELECT rowid FROM memories_fts WHERE memories_fts MATCH ?1 ORDER BY rank LIMIT ?2")
                .map_err(err)?;
            let ids: Vec<i64> = stmt
                .query_map(params![q, POOL as i64], |r| r.get(0))
                .map_err(err)?
                .collect::<std::result::Result<_, _>>()
                .map_err(err)?;
            for (rank, id) in ids.into_iter().enumerate() {
                *score.entry(id).or_default() += 1.0 / (RRF_K + rank as f64 + 1.0);
            }
        }
        if let Some(v) = embedding {
            let mut stmt = self
                .db
                .prepare("SELECT rowid FROM memories_vec WHERE embedding MATCH ?1 AND k = ?2 ORDER BY distance")
                .map_err(err)?;
            let ids: Vec<i64> = stmt
                .query_map(params![blob(v), POOL as i64], |r| r.get(0))
                .map_err(err)?
                .collect::<std::result::Result<_, _>>()
                .map_err(err)?;
            for (rank, id) in ids.into_iter().enumerate() {
                *score.entry(id).or_default() += 1.0 / (RRF_K + rank as f64 + 1.0);
            }
        }
        let mut hits = Vec::new();
        for (id, s) in score {
            let (turn, kind, text, importance): (String, String, String, i32) = self
                .db
                .query_row("SELECT turn, kind, text, importance FROM memories WHERE id = ?1", params![id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .map_err(err)?;
            if skip.contains(&turn) {
                continue;
            }
            // Important memories (the archivist's facts) get a small nudge.
            hits.push(Hit { id, turn, kind, text, score: s + importance as f64 * 0.002 });
        }
        hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        hits.truncate(k);
        Ok(hits)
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

        let by_meaning = w.recall("zzz", Some(&vec_for(3)), 3, &HashSet::new()).unwrap();
        assert_eq!(by_meaning[0].turn, "t3");

        // Both agreeing beats either alone.
        let fused = w.recall("winter river", Some(&vec_for(2)), 3, &HashSet::new()).unwrap();
        assert_eq!(fused[0].turn, "t2");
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

    /// Real EmbeddingGemma vectors from a running embedder. Run with:
    /// WUPI_EMBED_URL=http://127.0.0.1:8818 cargo test --lib real_embeddings -- --ignored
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
                println!("{q:34} {:.4}  {}", h.score, h.text);
            }
            // The narrator gets several memories per turn, so the right one has to make the top two.
            assert!(hits.iter().take(2).any(|h| h.turn == want), "query {q}");
        }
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
}
