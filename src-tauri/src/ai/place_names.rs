//! A name collision must not reroll a room or its inhabitants. Continue
//! the cached Cartographer conversation for just the affected names, then
//! give the furnishings stage the corrected cast in its original order.
use super::{Ai, compose, llama, profiles};
use crate::world::{
    build::{self, CastIn, EncounterIn, StartIn},
    delta,
};
use regex::{NoExpand, Regex};
use serde_json::json;

#[cfg(test)]
mod tests;

struct Repair {
    index: usize,
    original: String,
    unique: bool,
}

fn mentions(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(i, _)| !text[..i].ends_with(char::is_alphanumeric) && !text[i + name.len()..].starts_with(char::is_alphanumeric))
}

fn repairs(people: &[CastIn], existing: &[String], source: &str) -> Vec<Repair> {
    let clashes = build::clashes(people, existing);
    let mut out = Vec::new();
    for (i, p) in people.iter().enumerate() {
        let name = p.name.trim();
        if name.is_empty() {
            continue;
        }
        // The author's names take precedence over the model's style filter.
        if !clashes.contains(&i) && (build::overused([name]).is_empty() || mentions(source, name)) {
            continue;
        }
        let unique = !existing.iter().any(|n| n.eq_ignore_ascii_case(name)) && !people.iter().enumerate().any(|(j, other)| i != j && mentions(&other.name, name));
        out.push(Repair { index: i, original: name.to_string(), unique });
    }
    out
}

/// The repairs an opening needs. The player's own entry is about to be dropped
/// (`exclude_player`), so it's never renamed. Indices are the model's own, the
/// player still counted, because the model is asked by position.
fn start_repairs(people: &[CastIn], existing: &[String], source: &str, player: &str) -> Vec<Repair> {
    let key = build::simplify(player);
    let mut jobs = repairs(people, existing, source);
    jobs.retain(|j| key.is_empty() || build::simplify(&j.original) != key);
    jobs
}

struct Rename {
    pattern: Regex,
    name: String,
}

impl Rename {
    fn update(&self, text: &mut String) {
        if self.pattern.is_match(text) {
            *text = self.pattern.replace_all(text, NoExpand(&self.name)).into_owned();
        }
    }

    fn character(&self, p: &mut CastIn) {
        self.update(&mut p.what);
        self.update(&mut p.doing);
        self.update(&mut p.personality);
        for goal in &mut p.goals {
            self.update(goal);
        }
        for ability in &mut p.abilities {
            self.update(&mut ability.name);
        }
    }

    fn opening(&self, start: &mut StartIn) {
        self.update(&mut start.place.summary);
        self.update(&mut start.area.summary);
        for exit in &mut start.exits {
            self.update(&mut exit.summary);
        }
        for item in &mut start.items {
            self.update(&mut item.name);
            self.update(&mut item.what);
        }
        for feature in &mut start.features {
            self.update(&mut feature.name);
            self.update(&mut feature.what);
        }
    }
}

fn apply(people: &mut [CastIn], existing: &[String], jobs: &[Repair], names: &[String]) -> Vec<Rename> {
    let mut changes = Vec::new();
    for (pos, job) in jobs.iter().enumerate() {
        let name = names.get(pos).map(|n| n.trim()).unwrap_or_default();
        let valid = name.chars().count() <= 60
            && name.chars().all(|c| c.is_alphabetic() || matches!(c, ' ' | '-' | '\'' | '’'))
            && delta::personal_name(name)
            && build::overused([name]).is_empty()
            && !jobs.iter().any(|j| j.original.eq_ignore_ascii_case(name))
            && !existing.iter().any(|n| n.eq_ignore_ascii_case(name))
            && !people.iter().any(|p| p.name.eq_ignore_ascii_case(name));
        let mut accepted = false;
        if valid {
            // Check against everyone, including later members of this group.
            let mut taken = existing.to_vec();
            taken.extend(people.iter().enumerate().filter(|(i, _)| *i != job.index).map(|(_, p)| p.name.clone()));
            let candidate = CastIn { name: name.to_owned(), personality: "named".into(), ..Default::default() };
            accepted = build::clashes(&[candidate], &taken).is_empty();
        }
        let p = &mut people[job.index];
        p.name = if accepted { name.to_owned() } else { build::plain_name(&p.what) };
        let change = Rename { pattern: Regex::new(&format!(r"\b{}\b", regex::escape(&job.original))).unwrap(), name: p.name.clone() };
        if job.unique {
            for person in people.iter_mut() {
                change.character(person);
            }
            changes.push(change);
        } else {
            // Another person owns this spelling. Don't rewrite their history.
            change.character(p);
        }
    }
    changes
}

const ENCOUNTER_TASK: &str = "Only rename the person in the previous answer. Return exactly 1 fresh personal name in \"names\". Match their culture and role. No titles or descriptions.";

/// Someone met on the road as a cast of one, or None when it isn't one person.
fn encounter_cast(met: &EncounterIn) -> Option<Vec<CastIn>> {
    let person = met.kind == "person" && met.count <= 1;
    person.then(|| vec![CastIn { name: met.name.clone(), what: met.what.clone(), doing: met.doing.clone(), ..Default::default() }])
}

/// `repairs` for someone met on the road, who is a description as often as a name: "Road Agent"
/// doesn't clash with the "Road Warden" back in town, only a lone first name or the very same
/// name does.
fn road_repairs(cast: &[CastIn], existing: &[String], source: &str) -> Vec<Repair> {
    let mut jobs = repairs(cast, existing, source);
    jobs.retain(|j| {
        let taken = existing.iter().any(|n| n.trim().eq_ignore_ascii_case(&j.original));
        taken || !j.original.contains(char::is_whitespace) || !build::overused([j.original.as_str()]).is_empty()
    });
    jobs
}

fn rename_encounter(met: &mut EncounterIn, cast: &[CastIn], changes: &[Rename]) {
    let Some(p) = cast.first() else { return };
    met.name = p.name.clone();
    met.what = p.what.clone();
    met.doing = p.doing.clone();
    for change in changes {
        change.update(&mut met.approach);
    }
}

impl Ai {
    async fn replacement_names(&self, priority: u8, slot: u32, prompt: &str, answer: &str, jobs: &[Repair]) -> Vec<String> {
        let count = jobs.len();
        if count == 0 {
            return Vec::new();
        }
        let positions = jobs.iter().map(|j| (j.index + 1).to_string()).collect::<Vec<_>>().join(", ");
        let task = format!(
            "Only rename these people by position in the previous people array, counting from 1: {positions}. Return exactly {count} fresh personal names in that order in \"names\". Match each person's culture and role. Use distinct first names absent from the cast and names_taken. No titles or descriptions."
        );
        self.ask_names(priority, slot, prompt, answer, count, &task).await
    }

    async fn ask_names(&self, priority: u8, slot: u32, prompt: &str, answer: &str, count: usize, task: &str) -> Vec<String> {
        let follow_up = compose::cartographer_next(prompt, answer, task);
        let schema = json!({"type":"object","required":["names"],"properties":{"names":{"type":"array","minItems":count,"maxItems":count,
            "items":{"type":"string","minLength":1,"maxLength":60}}}});
        let body = profiles::data(slot, &follow_up, 16 + 16 * count as u32, 0.7, schema);
        #[derive(serde::Deserialize)]
        struct Names {
            names: Vec<String>,
        }
        let started = std::time::Instant::now();
        // One bounded attempt. A refusal or a malformed list falls back to
        // role descriptions, just as a second collision did previously.
        let result = self.gpu.run(priority, "cartographer names", || llama::complete(&self.http, &self.engine.narrator, body.clone())).await;
        let names = result.ok().and_then(|text| serde_json::from_str::<Names>(&text).ok()).filter(|n| n.names.len() == count).map(|n| n.names).unwrap_or_default();
        eprintln!("[ai] cartographer suggested {}/{count} replacement names in {}ms", names.len(), started.elapsed().as_millis());
        names
    }

    pub(super) async fn fix_start(&self, priority: u8, prompt: &str, answer: &str, player: &str, existing: &[String], start: &mut StartIn) {
        // Keep original indices until the model has named the requested rows.
        let jobs = start_repairs(&start.people, existing, prompt, player);
        let names = self.replacement_names(priority, super::SLOT_BUILDER, prompt, answer, &jobs).await;
        for change in apply(&mut start.people, existing, &jobs, &names) {
            change.opening(start);
        }
        start.exclude_player(player);
    }

    /// Someone met on the road, under a name the story already uses or every story does: a new
    /// name for them, and nothing else about them. Hazards and finds aren't named after people.
    pub(super) async fn fix_encounter(&self, prompt: &str, answer: &str, existing: &[String], met: &mut EncounterIn) {
        let Some(mut cast) = encounter_cast(met) else {
            // A band or a beast under one of those names is called what it is.
            if !build::overused([met.name.as_str()]).is_empty() && !mentions(prompt, met.name.trim()) {
                met.name = build::plain_name(&met.what);
            }
            return;
        };
        let jobs = road_repairs(&cast, existing, prompt);
        if jobs.is_empty() {
            return;
        }
        let names = self.ask_names(super::queue::TURN, super::SLOT_BUILDER, prompt, answer, 1, ENCOUNTER_TASK).await;
        let changes = apply(&mut cast, existing, &jobs, &names);
        rename_encounter(met, &cast, &changes);
    }

    pub(super) async fn fix_people(&self, priority: u8, slot: u32, prompt: &str, answer: &mut String, existing: &[String], people: &mut [CastIn]) {
        let jobs = repairs(people, existing, prompt.split("<names_taken>").next().unwrap_or(prompt));
        if jobs.is_empty() {
            return;
        }
        let names = self.replacement_names(priority, slot, prompt, answer, &jobs).await;
        apply(people, existing, &jobs, &names);
        *answer = json!({"people":people}).to_string();
    }
}
