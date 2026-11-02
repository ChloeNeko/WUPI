//! Per story bookkeeping that keeps the narrator prompt append-only:
//! - the epoch start: the message the current history window begins at. It only moves at an epoch
//!   boundary (history too long), so between boundaries every prompt extends the last one exactly.
//! - GM notes: the extra facts that ride along with each player turn (Codex lore for now, referee
//!   outcomes, state changes and memories later). Stored, so the same turn always renders the same.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::compose::{self, CodexEntryIn, MessageIn, StoryIn};

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Note {
    pub text: String,
    /// Codex entries this note brought into view.
    pub codex: Vec<String>,
}

/// A Director choice and the actions it carries, so sending it unedited skips the interpreter.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Choice {
    pub pinned: crate::world::resolve::PinnedIntent,
    pub seq: u64,
}

#[derive(Serialize, Deserialize, Default)]
pub struct StoryState {
    pub epoch_start: Option<String>,
    pub notes: HashMap<String, Note>,
    /// Recent Director choices by the hash of their text.
    #[serde(default)]
    pub choices: HashMap<String, Choice>,
    #[serde(default)]
    pub choice_seq: u64,
}

impl StoryState {
    /// Keeps a choice, and only the most recent few dozen.
    pub fn keep_choice(&mut self, text: &str, pinned: crate::world::resolve::PinnedIntent) {
        self.choice_seq += 1;
        self.choices.insert(choice_key(text), Choice { pinned, seq: self.choice_seq });
        if self.choices.len() > 60 {
            let cutoff = self.choice_seq.saturating_sub(60);
            self.choices.retain(|_, c| c.seq > cutoff);
        }
    }
}

/// Choices are matched by their words only: the play screen curls quotes and may trim spaces.
pub fn choice_key(text: &str) -> String {
    let words: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    format!("{:x}", hash(&words.split_whitespace().collect::<Vec<_>>().join(" ")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_choice_matches_after_the_screen_curls_its_quotes() {
        let made = "I nod and hand her the coins. \"That sounds fair enough.\"";
        let sent = "I nod and hand her the coins. \u{201C}That sounds fair enough.\u{201D} ";
        assert_eq!(super::choice_key(made), super::choice_key(sent));
        assert_ne!(super::choice_key(made), super::choice_key("I nod and hand her the coins."));
    }
}

/// FNV-1a. Stable across Rust versions, because these hashes are saved to disk.
pub fn hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Identifies one version of a narrator message, for keeping each reroll's world changes.
pub fn variant(text: &str) -> String {
    format!("{:x}", hash(text.trim()))
}

/// Writes a file so a crash mid-write can never leave it half written.
pub fn write_atomic(path: &std::path::Path, text: &str) {
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

/// Notes are keyed by message id and text, so editing a player message makes a fresh note.
pub fn note_key(m: &MessageIn) -> String {
    format!("{}:{:x}", m.id, hash(m.text.trim()))
}

pub struct Stories {
    dir: PathBuf,
    map: HashMap<String, StoryState>,
}

fn safe_id(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

impl Stories {
    pub fn new(dir: PathBuf) -> Self {
        Stories { dir, map: HashMap::new() }
    }

    pub fn get(&mut self, chat: &str) -> &mut StoryState {
        let dir = &self.dir;
        self.map.entry(chat.to_string()).or_insert_with(|| {
            fs::read_to_string(dir.join(format!("{}.json", safe_id(chat))))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default()
        })
    }

    /// Forgets a deleted story and removes its file.
    pub fn remove(&mut self, chat: &str) {
        self.map.remove(chat);
        let _ = fs::remove_file(self.dir.join(format!("{}.json", safe_id(chat))));
    }

    pub fn save(&mut self, chat: &str) {
        let path = self.dir.join(format!("{}.json", safe_id(chat)));
        if let Some(s) = self.map.get_mut(chat) {
            if s.notes.len() > 4000 {
                // Old notes for long gone turns are never rendered again.
                s.notes.clear();
            }
            if let Ok(t) = serde_json::to_string(s) {
                write_atomic(&path, &t);
            }
        }
    }
}

/// True when `kw` appears in `text` as a whole word (both already lowercase).
fn has_word(text: &str, kw: &str) -> bool {
    if kw.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(i) = text[from..].find(kw) {
        let a = from + i;
        let b = a + kw.len();
        let before = text[..a].chars().next_back().map_or(true, |c| !c.is_alphanumeric());
        let after = text[b..].chars().next().map_or(true, |c| !c.is_alphanumeric());
        if before && after {
            return true;
        }
        from = a + kw.len().max(1);
        while !text.is_char_boundary(from) {
            from += 1;
        }
    }
    false
}

/// Codex entries whose keywords show up in the given text. Exact keyword hits always fire.
pub fn codex_hits<'a>(entries: &'a [CodexEntryIn], text: &str) -> Vec<&'a CodexEntryIn> {
    let lower = text.to_lowercase();
    entries
        .iter()
        .filter(|e| !e.description.trim().is_empty())
        .filter(|e| e.keywords.iter().any(|k| has_word(&lower, k.trim().to_lowercase().as_str())))
        .collect()
}

/// Builds the GM note for the newest player turn: lore that just came up and isn't already
/// visible in the current window.
pub fn make_note(s: &StoryIn, state: &StoryState, start: usize, last: usize) -> Note {
    let active: HashSet<&String> = s.history[start..last]
        .iter()
        .filter(|m| m.role == "player")
        .filter_map(|m| state.notes.get(&note_key(m)))
        .flat_map(|n| n.codex.iter())
        .collect();
    let mut scan = s.history[last].text.clone();
    if let Some(prev) = s.history[..last].iter().rev().find(|m| m.role == "narrator") {
        scan.push('\n');
        scan.push_str(&prev.text);
    }
    let mut note = Note::default();
    for e in codex_hits(&s.codex, &scan) {
        if active.contains(&e.id) {
            continue;
        }
        let kws: Vec<String> = e.keywords.iter().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect();
        note.text += &format!("<lore about=\"{}\">\n{}\n</lore>\n", compose::attr(&kws.join(", ")), compose::clean(&e.description));
        note.codex.push(e.id.clone());
    }
    note.text = note.text.trim_end().to_string();
    note
}

/// One history message rendered as prompt text.
pub fn render(m: &MessageIn, state: &StoryState) -> String {
    if m.role == "player" && m.afterword {
        compose::afterword_turn(&m.text)
    } else if m.role == "player" {
        let note = state.notes.get(&note_key(m)).map(|n| n.text.as_str()).unwrap_or("");
        compose::player_turn(&m.text, note)
    } else if m.opening {
        compose::new_life_request() + &compose::model_turn(&m.text)
    } else if m.epilogue {
        compose::epilogue_request() + &compose::model_turn(&m.text)
    } else {
        compose::model_turn(&m.text)
    }
}
