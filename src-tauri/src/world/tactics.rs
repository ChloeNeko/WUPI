//! How people with a mind fight: the Performer's <fight> plan, played by Rust round by round.
//! And how anyone with an ability (a hedge witch, a fire-breathing drake) uses it in a fight.
//!
//! - **A plan** says how they fight (all out, steady, defensively, hit and run), who they go for
//!   (the player or one of the player's companions), when they'd break (a little hurt, badly
//!   hurt, near death, never) and which of their abilities they lean on. It holds for the fight;
//!   when the fight is over it's forgotten.
//! - **All out** hits harder and leaves openings; **defensively** is hard to hurt and hurts
//!   little; **hit and run** strikes and pulls back, harder to pin down.
//! - **Abilities:** attack abilities strike at range with no blow back, healing mends them when
//!   they're hurt, defense makes them harder to hit. Without a plan they still use them when it
//!   makes sense. Rolled once per round, so a reroll of the prose keeps it.

use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

use super::referee::Referee;
use super::{err, Result, World};

pub const STANCES: [&str; 4] = ["all_out", "steady", "defensive", "hit_and_run"];
pub const BREAK_AT: [&str; 4] = ["a little hurt", "badly hurt", "near death", "never"];

#[derive(Deserialize, Default, Debug, Clone)]
pub struct Plan {
    pub id: i64,
    #[serde(default)]
    pub stance: String,
    #[serde(default)]
    pub target: Option<i64>,
    #[serde(default)]
    pub break_at: String,
    #[serde(default)]
    pub ability: Option<i64>,
    #[serde(default)]
    pub why: String,
}

/// The Performer's <fight> answer, with ids limited to the fighters, their targets and abilities.
pub fn fight_schema(ids: &[i64], targets: &[i64], abilities: &[i64]) -> Value {
    let ability = if abilities.is_empty() { json!({ "type": "null" }) } else { json!({ "anyOf": [{ "type": "null" }, { "type": "integer", "enum": abilities }] }) };
    let item = json!({
        "type": "object",
        // "why" first: the model writes fields in this order, so the plan follows from the
        // reason instead of the reason being made up for the plan.
        "properties": {
            "id": { "type": "integer", "enum": ids },
            "why": { "type": "string", "maxLength": 160 },
            "stance": { "enum": STANCES },
            "target": { "anyOf": [{ "type": "null" }, { "type": "integer", "enum": targets }] },
            "break_at": { "enum": BREAK_AT },
            "ability": ability
        },
        "required": ["id", "why", "stance", "target", "break_at", "ability"]
    });
    json!({ "type": "object", "properties": { "cast": { "type": "array", "maxItems": ids.len(), "items": item } }, "required": ["cast"] })
}

impl World {
    /// Someone's plan for the fight they're in, if they have one.
    pub fn plan_of(&self, id: i64) -> Result<Option<Plan>> {
        let j: Option<String> = self.db.query_row("SELECT fight FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get(0)).optional().map_err(err)?;
        Ok(j.filter(|j| !j.is_empty()).and_then(|j| serde_json::from_str(&j).ok()))
    }

    /// Their stance as advantages: (their attack, the player's against them).
    pub fn stance_edges(&self, id: i64) -> Result<(i32, i32)> {
        Ok(match self.plan_of(id)?.map(|p| p.stance).as_deref() {
            Some("all_out") => (6, 3),
            Some("defensive") => (-4, -6),
            Some("hit_and_run") => (0, -3),
            _ => (0, 0),
        })
    }

    /// How hurt they get before they think of running or begging (health).
    pub fn breaking_point(&self, id: i64) -> Result<i32> {
        Ok(match self.plan_of(id)?.map(|p| p.break_at).as_deref() {
            Some("a little hurt") => 70,
            Some("near death") => 20,
            Some("never") => 0,
            _ => 44,
        })
    }

    /// Who they're going for, if their plan names someone still standing here.
    pub fn planned_target(&self, id: i64, here: i64) -> Result<Option<i64>> {
        let Some(t) = self.plan_of(id)?.and_then(|p| p.target) else { return Ok(None) };
        let ok: bool = self.db.query_row("SELECT COUNT(*) > 0 FROM entities WHERE id = ?1 AND location_id = ?2 AND alive = 1 AND health > 5", params![t, here], |r| r.get(0)).map_err(err)?;
        Ok(ok.then_some(t))
    }

    /// An ability a foe uses this round, if any: their plan's, or one that fits the moment.
    pub fn foe_ability(&self, referee: &mut Referee, key: &str, foe: i64, health: i32) -> Result<Option<(String, String, i32)>> {
        let abilities: Vec<(i64, String, String, String)> = {
            let mut stmt = self.db.prepare("SELECT id, name, kind, power FROM abilities WHERE entity_id = ?1 ORDER BY id").map_err(err)?;
            let rows = stmt.query_map(params![foe], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        if abilities.is_empty() {
            return Ok(None);
        }
        let strength = |p: &str| match p {
            "minor" => 1,
            "moderate" => 2,
            "major" => 4,
            _ => 6,
        };
        let planned = self.plan_of(foe)?.and_then(|p| p.ability);
        // Hurt: heal if they can.
        if health < 45 {
            if let Some(h) = abilities.iter().find(|a| a.2 == "heal") {
                if self.happens_once(referee, &format!("{key}:heal"), 0.7)? {
                    return Ok(Some((h.1.clone(), h.2.clone(), strength(&h.3))));
                }
            }
        }
        if let Some(a) = planned.and_then(|p| abilities.iter().find(|a| a.0 == p)) {
            if self.happens_once(referee, &format!("{key}:plan"), 0.7)? {
                return Ok(Some((a.1.clone(), a.2.clone(), strength(&a.3))));
            }
        }
        if let Some(a) = abilities.iter().find(|a| a.2 == "attack") {
            if self.happens_once(referee, &format!("{key}:use"), 0.4)? {
                return Ok(Some((a.1.clone(), a.2.clone(), strength(&a.3))));
            }
        }
        Ok(None)
    }

    /// Who needs a plan: people with a mind fighting the player here who don't have one yet.
    pub fn need_plans(&self, here: i64) -> Result<Vec<i64>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT e.id FROM entities e JOIN npc_minds m ON m.entity_id = e.id
                 WHERE e.location_id = ?1 AND e.alive = 1 AND e.hostile = 1 AND e.aware = 1 AND m.personality <> '' AND m.fight = '' ORDER BY e.id LIMIT 6",
            )
            .map_err(err)?;
        let rows = stmt.query_map(params![here], |r| r.get(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// The fight as the Performer sees it: who's on the other side, and the fighters' abilities.
    /// With the targets and ability ids it may use.
    pub fn fight_block(&self, ids: &[i64], player: &str) -> Result<(String, Vec<i64>, Vec<i64>)> {
        let Some(pid) = self.player()? else { return Ok((String::new(), vec![], vec![])) };
        let here = self.entity_location(pid)?.unwrap_or(0);
        let mut targets = vec![pid];
        let mut side = vec![format!("id {pid}: {player}, {}", self.condition_of(pid)?)];
        for m in self.party_with()? {
            if self.entity_location(m.id)? == Some(here) {
                targets.push(m.id);
                side.push(format!("id {}: {}, fighting beside {player}, {}", m.id, m.name, self.condition_of(m.id)?));
            }
        }
        let mut abilities = Vec::new();
        let mut lines = Vec::new();
        for &id in ids {
            let mut stmt = self.db.prepare("SELECT id, name, kind, power FROM abilities WHERE entity_id = ?1").map_err(err)?;
            let rows: Vec<(i64, String, String, String)> = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
            let name = self.body_name(id)?;
            let can = if rows.is_empty() { "none".to_string() } else { rows.iter().map(|r| format!("id {}: {} ({}, {})", r.0, r.1, r.2, r.3)).collect::<Vec<_>>().join("; ") };
            abilities.extend(rows.iter().map(|r| r.0));
            lines.push(format!("id {id}: {name}, {}. Abilities: {can}", self.condition_of(id)?));
        }
        let block = format!("<opponents>\n{}\n</opponents>\n<fighters>\n{}\n</fighters>", side.join("\n"), lines.join("\n"));
        Ok((block, targets, abilities))
    }

    /// Stores the Performer's plans. Ids, targets and abilities must be ones it was shown, and
    /// an ability must be the fighter's own. Call with the turn set.
    pub fn apply_fight_plans(&self, plans: &[Plan], ids: &[i64], targets: &[i64]) -> Result<usize> {
        let mut n = 0;
        for p in plans.iter().filter(|p| ids.contains(&p.id)) {
            let mut p = p.clone();
            if !STANCES.contains(&p.stance.as_str()) {
                p.stance = "steady".into();
            }
            if !BREAK_AT.contains(&p.break_at.as_str()) {
                p.break_at = "badly hurt".into();
            }
            if p.target.is_some_and(|t| !targets.contains(&t)) {
                p.target = None;
            }
            if let Some(a) = p.ability {
                let own: bool = self.db.query_row("SELECT COUNT(*) > 0 FROM abilities WHERE id = ?1 AND entity_id = ?2", params![a, p.id], |r| r.get(0)).map_err(err)?;
                if !own {
                    p.ability = None;
                }
            }
            let j = json!({ "id": p.id, "stance": p.stance, "target": p.target, "break_at": p.break_at, "ability": p.ability, "why": p.why.chars().take(120).collect::<String>() });
            self.db.execute("UPDATE npc_minds SET fight = ?2 WHERE entity_id = ?1", params![p.id, j.to_string()]).map_err(err)?;
            n += 1;
        }
        Ok(n)
    }

    /// The fight here is over: everyone's plan is forgotten.
    pub fn clear_fight_plans(&self, here: i64) -> Result<()> {
        self.db
            .execute("UPDATE npc_minds SET fight = '' WHERE fight <> '' AND entity_id IN (SELECT id FROM entities WHERE location_id = ?1 OR alive = 0 OR hostile = 0)", params![here])
            .map_err(err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_are_checked_and_shape_the_fight() {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ruin").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        let cap = w.add_entity("npc", "Captain Hale", Some(here), 4).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![cap]).unwrap();
        w.seed_mind(cap, "Ruthless.", &[], "hostile").unwrap();
        w.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![cap]).unwrap();
        w.db.execute("INSERT INTO abilities (entity_id, name, kind, power) VALUES (?1, 'Storm Call', 'attack', 'major')", params![cap]).unwrap();
        let other = w.add_entity("npc", "Other", Some(here), 1).unwrap();
        w.db.execute("INSERT INTO abilities (entity_id, name, kind, power) VALUES (?1, 'Not Hers', 'heal', 'minor')", params![other]).unwrap();
        assert_eq!(w.need_plans(here).unwrap(), vec![cap]);
        let (block, targets, abilities) = w.fight_block(&[cap], "Wren").unwrap();
        assert!(block.contains("Storm Call"), "{block}");
        assert_eq!(targets, vec![p]);
        let plan = Plan { id: cap, stance: "all_out".into(), target: Some(999), break_at: "never".into(), ability: Some(abilities[0] + 1), why: "End it fast.".into() };
        assert_eq!(w.apply_fight_plans(&[plan], &[cap], &targets).unwrap(), 1);
        let stored = w.plan_of(cap).unwrap().unwrap();
        assert_eq!(stored.target, None, "not a target it was shown");
        assert_eq!(stored.ability, None, "not her ability");
        assert_eq!(w.stance_edges(cap).unwrap(), (6, 3));
        assert_eq!(w.breaking_point(cap).unwrap(), 0);
        assert!(w.need_plans(here).unwrap().is_empty());
        w.db.execute("UPDATE entities SET hostile = 0 WHERE id = ?1", params![cap]).unwrap();
        w.clear_fight_plans(here).unwrap();
        assert!(w.plan_of(cap).unwrap().is_none());
    }
}
