//! Synchronous text reconciliation, followed by interruptible embedding of missing rows.
//! No asynchronous task is allowed to recreate a deleted turn.

use super::{HashMap, HashSet, Result, World, err, params};

pub(crate) struct Source<'a> {
    pub turn: &'a str,
    pub revision: String,
    pub latest: bool,
}

impl World {
    /// Retain text, corrections and passage identities when switching embedding spaces.
    pub(crate) fn use_encoder(&self, model: &str) -> Result<()> {
        let tx = self.tx()?;
        let changed: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM memory_encoder WHERE model<>?1)", [model], |r| r.get(0)).map_err(err)?;
        if changed {
            self.db
                .execute_batch(
                    "DELETE FROM personal_vectors; DELETE FROM memories_vec;
                INSERT OR IGNORE INTO memory_pending SELECT id FROM memories;
                DELETE FROM codex_vec; UPDATE codex SET embedded=0;",
                )
                .map_err(err)?;
        }
        self.db.execute("INSERT OR REPLACE INTO memory_encoder VALUES (1,?1)", [model]).map_err(err)?;
        tx.commit().map_err(err)
    }

    /// Compare only compact revisions on the common path. Split and write changed exchanges
    /// together so readers never see a mix of passages from different versions.
    pub(crate) fn sync_passages(&self, sources: &[Source<'_>], mut render: impl FnMut(usize) -> Vec<String>) -> Result<HashSet<String>> {
        let tx = self.tx()?;
        let mut held = {
            let mut stmt = self.db.prepare("SELECT turn,revision,at,place,ready FROM memory_sources").map_err(err)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, bool>(4)?))))
                .map_err(err)?;
            rows.collect::<rusqlite::Result<HashMap<_, _>>>().map_err(err)?
        };
        let mut obsolete = HashSet::new();
        for (index, source) in sources.iter().enumerate() {
            let Source { turn, revision, latest } = source;
            let old = held.remove(*turn);
            if old.as_ref().is_some_and(|(v, _, _, ready)| *ready && v == revision) {
                continue;
            }
            let parts = render(index);
            let (at, place, location) = match &old {
                // A different active narrator variant may restore a different world.
                // Rebuilds and player-only edits retain the original scene.
                Some((v, at, place, _)) if !latest || v.is_empty() || v.rsplit(':').next() == revision.rsplit(':').next() => (*at, place.clone(), None),
                _ if *latest => {
                    let loc = self.player()?.map(|p| self.entity_location(p)).transpose()?.flatten();
                    let name = loc.map(|id| self.location_name(id)).transpose()?;
                    (self.now()?, name, loc)
                }
                _ => (-1, None, None),
            };
            // Pre-v16 rows have no source hash. Adopt matching passages and their vectors
            // without re-embedding an entire existing campaign.
            if old.as_ref().is_some_and(|(v, _, _, _)| v.is_empty()) {
                self.db.execute("UPDATE memory_edits SET revision=?2 WHERE turn=?1 AND revision=''", params![turn, revision]).map_err(err)?;
            }
            if old.as_ref().is_some_and(|(v, _, _, ready)| v.is_empty() && *ready) {
                let mut stmt = self
                    .db
                    .prepare("SELECT kind,text FROM memories WHERE turn=?1 AND (kind='turn' OR kind LIKE 'turn.%') ORDER BY CAST(substr(kind,6) AS INTEGER)")
                    .map_err(err)?;
                let rows = stmt.query_map([turn], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
                let existing = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
                if existing.len() == parts.len() && existing.iter().enumerate().all(|(i, (k, t))| *k == format!("turn.{i}") && t == &parts[i]) {
                    self.db.execute("UPDATE memory_sources SET revision=?2 WHERE turn=?1", params![turn, revision]).map_err(err)?;
                    continue;
                }
            }
            if old.is_some() {
                self.drop_passages(turn)?;
                obsolete.insert(turn.to_string());
            }
            self.db
                .execute(
                    "INSERT INTO memory_sources(turn,revision,at,place) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(turn) DO UPDATE SET revision=excluded.revision,at=excluded.at,place=excluded.place,ready=1",
                    params![turn, revision, at, place],
                )
                .map_err(err)?;
            let mut stmt = self.db.prepare_cached("SELECT kind,replacement FROM memory_edits WHERE turn=?1 AND revision=?2").map_err(err)?;
            let edits = stmt
                .query_map(params![turn, revision], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))
                .map_err(err)?
                .collect::<rusqlite::Result<HashMap<_, _>>>()
                .map_err(err)?;
            for (i, original) in parts.iter().enumerate() {
                let kind = format!("turn.{i}");
                let text = match edits.get(&kind) {
                    Some(None) => continue,
                    Some(Some(t)) => t,
                    None => original,
                };
                self.insert_memory(turn, &kind, text, 1, location, None)?;
            }
            self.db.execute("UPDATE memories SET at=?2 WHERE turn=?1 AND kind LIKE 'turn.%'", params![turn, at]).map_err(err)?;
        }
        for turn in held.into_keys() {
            self.drop_passages(&turn)?;
            self.db.execute("DELETE FROM memory_sources WHERE turn=?1", [&turn]).map_err(err)?;
            obsolete.insert(turn);
        }
        tx.commit().map_err(err)?;
        Ok(obsolete)
    }

    fn drop_passages(&self, turn: &str) -> Result<()> {
        for k in self.turn_kinds(turn)? {
            if k == "turn" || k.starts_with("turn.") {
                self.forget(turn, &k)?;
            }
        }
        Ok(())
    }

    /// An edit applies only to this version of the exchange, even if two variants
    /// have the same ordinal passage. Manual facts already live outside this index.
    pub(crate) fn override_passage(&self, id: i64, replacement: Option<&str>) -> Result<()> {
        self.db
            .execute(
                "INSERT OR REPLACE INTO memory_edits(turn,revision,kind,replacement)
             SELECT m.turn,s.revision,m.kind,?2 FROM memories m JOIN memory_sources s ON m.turn=s.turn
             WHERE m.id=?1 AND (m.kind='turn' OR m.kind LIKE 'turn.%')",
                params![id, replacement],
            )
            .map_err(err)?;
        Ok(())
    }

    pub(crate) fn pending_passages(&self, limit: usize) -> Result<Vec<(i64, String)>> {
        let mut stmt = self.db.prepare("SELECT m.id,m.text FROM memory_pending p JOIN memories m ON m.id=p.id ORDER BY p.id DESC LIMIT ?1").map_err(err)?;
        let rows = stmt.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(err)
    }
}
