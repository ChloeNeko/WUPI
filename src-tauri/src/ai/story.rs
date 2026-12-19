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
    /// Memory passages this note brought back, as "turn/kind".
    #[serde(default)]
    pub memories: Vec<String>,
    /// The turn was the player's word (a nudge that overrules, nudge.rs): nothing was rolled, and
    /// the tracker records its reply with the referee's limits lifted.
    #[serde(default)]
    pub directed: bool,
}

/// What the hybrid searches found for a turn, already judged relevant (see ai::recall_for).
#[derive(Default)]
pub struct Recalled {
    /// Codex entries that match the moment by meaning, best first.
    pub codex: Vec<String>,
    /// Memory passages from earlier in the story, in story order.
    pub memories: Vec<Memory>,
}

pub struct Memory {
    pub key: String,
    pub when: String,
    pub place: Option<String>,
    pub text: String,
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
    /// The <threads> block in the narrator's system turn, and the epoch it was taken for. It's
    /// only retaken when the epoch moves, so between cuts the prompt stays append-only.
    #[serde(default)]
    pub threads_block: String,
    #[serde(default)]
    pub threads_epoch: Option<String>,
    /// When a narrator message last finished (unix seconds), for the "Previously" recap.
    #[serde(default)]
    pub last_played: u64,
    /// The last recap and the story position it was written for.
    #[serde(default)]
    pub recap_key: String,
    #[serde(default)]
    pub recap_text: String,
    /// The narrator's recent replies, rerolled away or not, for learning which phrases the
    /// player keeps rejecting (phrases.rs).
    #[serde(default)]
    pub generated: Vec<super::phrases::Generated>,
    /// What the Prompter made of the player's nudges, by their words (nudge::key), newest last.
    #[serde(default)]
    pub nudges: Vec<(String, super::nudge::Reading)>,
}

impl StoryState {
    /// A nudge already read.
    pub fn reading(&self, key: &str) -> Option<super::nudge::Reading> {
        self.nudges.iter().find(|(k, _)| k == key).map(|(_, r)| r.clone())
    }

    /// Keeps a nudge's reading, and only the most recent few dozen.
    pub fn keep_reading(&mut self, key: &str, r: super::nudge::Reading) {
        self.nudges.retain(|(k, _)| k != key);
        self.nudges.push((key.to_string(), r));
        let over = self.nudges.len().saturating_sub(super::nudge::CACHED);
        self.nudges.drain(..over);
    }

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
pub fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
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
            fs::read_to_string(dir.join(safe_id(chat)).join("state.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default()
        })
    }

    /// Forgets a deleted story and removes its file.
    pub fn remove(&mut self, chat: &str) {
        self.map.remove(chat);
        let _ = fs::remove_file(self.dir.join(safe_id(chat)).join("state.json"));
    }

    pub fn save(&mut self, chat: &str) {
        let path = self.dir.join(safe_id(chat)).join("state.json");
        if let Some(s) = self.map.get_mut(chat) {
            if s.notes.len() > 4000 {
                // Old notes for long gone turns are never rendered again.
                s.notes.clear();
            }
            if let Ok(t) = serde_json::to_string(s) {
                let _ = write_atomic(&path, &t);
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
        let before = text[..a].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        // Plurals and possessives count: "goblin" fires on "goblins" and "goblin's".
        let rest = &text[b..];
        let ends = |r: &str| r.chars().next().is_none_or(|c| !c.is_alphanumeric());
        let after = ["", "s", "es", "'s", "\u{2019}s", "s'", "s\u{2019}"].iter().any(|suf| rest.starts_with(suf) && ends(&rest[suf.len()..]));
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

/// True when a Codex keyword is in the text (lowercase): as a whole word, plural or possessive,
/// and "city" also as "cities".
fn keyword_in(text: &str, kw: &str) -> bool {
    let kw = kw.trim().to_lowercase();
    has_word(text, &kw) || kw.strip_suffix('y').filter(|stem| stem.len() >= 2).is_some_and(|stem| has_word(text, &format!("{stem}ies")))
}

/// Codex entries whose keywords show up in the given text. Exact keyword hits always fire.
pub fn codex_hits<'a>(entries: &'a [CodexEntryIn], text: &str) -> Vec<&'a CodexEntryIn> {
    let lower = text.to_lowercase();
    entries
        .iter()
        .filter(|e| !e.description.trim().is_empty())
        .filter(|e| e.keywords.iter().any(|k| keyword_in(&lower, k)))
        .collect()
}

/// What the newest player turn is about: their message and the narration they're answering.
/// Keyword hits are scanned in it, and the meaning searches start from it.
pub fn scan_text(s: &StoryIn, last: usize) -> String {
    let mut scan = s.history[last].text.clone();
    if let Some(prev) = s.history[..last].iter().rev().find(|m| m.role == "narrator") {
        scan.push('\n');
        scan.push_str(&prev.text);
    }
    scan
}

/// Codex entries and memory passages already in front of the narrator: brought in by notes of
/// player turns still inside the window. They aren't sent again.
pub fn in_view(s: &StoryIn, state: &StoryState, start: usize, last: usize) -> (HashSet<String>, HashSet<String>) {
    let notes: Vec<&Note> = s.history[start.min(last)..last]
        .iter()
        .filter(|m| m.role == "player")
        .filter_map(|m| state.notes.get(&note_key(m)))
        .collect();
    (
        notes.iter().flat_map(|n| n.codex.iter().cloned()).collect(),
        notes.iter().flat_map(|n| n.memories.iter().cloned()).collect(),
    )
}

/// The most Codex lore one turn's note brings in, in characters (about 1,500 tokens). A hand made
/// Codex rarely reaches it; a large imported lorebook can. The first entry always comes in.
const MAX_LORE_CHARS: usize = 6000;

fn lore(e: &CodexEntryIn) -> String {
    let kws: Vec<String> = e.keywords.iter().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect();
    format!("<lore about=\"{}\">\n{}\n</lore>\n", compose::attr(&kws.join(", ")), compose::clean(&e.description))
}

/// Builds the GM note for the newest player turn: Codex lore that just came up (every exact
/// keyword hit, then the entries the hybrid search matched by meaning) and memories from earlier
/// in the story, leaving out whatever is already visible in the current window.
pub fn make_note(s: &StoryIn, state: &StoryState, start: usize, last: usize, found: &Recalled) -> Note {
    let (codex_seen, memories_seen) = in_view(s, state, start, last);
    let mut note = Note::default();
    let mut added: HashSet<&str> = HashSet::new();
    let by_meaning = found.codex.iter().filter_map(|id| s.codex.iter().find(|e| &e.id == id && !e.description.trim().is_empty()));
    let mut lore_chars = 0;
    for e in codex_hits(&s.codex, &scan_text(s, last)).into_iter().chain(by_meaning) {
        if codex_seen.contains(&e.id) || added.contains(e.id.as_str()) {
            continue;
        }
        let text = lore(e);
        // A big imported lorebook can match a dozen entries at once. Past the budget the rest
        // wait: they aren't marked as sent, so they come in on a later turn that names them.
        if !note.codex.is_empty() && lore_chars + text.len() > MAX_LORE_CHARS {
            continue;
        }
        added.insert(e.id.as_str());
        lore_chars += text.len();
        note.text += &text;
        note.codex.push(e.id.clone());
    }
    for m in found.memories.iter().filter(|m| !memories_seen.contains(&m.key)) {
        let place = m.place.as_deref().map(|p| format!(" where=\"{}\"", compose::attr(p))).unwrap_or_default();
        note.text += &format!("<memory when=\"{}\"{place}>\n{}\n</memory>\n", compose::attr(&m.when), compose::clean(&m.text));
        note.memories.push(m.key.clone());
    }
    // A habit showing across the narrator's last replies: one line of craft (radar.rs), and none
    // for a few turns after one went out.
    let given_lately = s.history[..last].iter().rev().filter(|m| m.role == "player").take(CRAFT_EVERY).any(|m| note_text(m, state).contains("<craft>"));
    if let Some(line) = super::radar::line(s, &s.history[..last], given_lately) {
        note.text += &format!("<craft>{line}</craft>\n");
    }
    note.text = note.text.trim_end().to_string();
    note
}

/// Turns between two craft lines.
const CRAFT_EVERY: usize = 3;

/// The GM note that rides with a player turn. A turn whose words were edited after it was
/// resolved keeps the note it was resolved with: the world still stands as that note says, and
/// without it the narrator would lose the outcome and the scene for that turn. (The newest turn
/// is resolved again under its new words before it's ever rendered, so this only reaches older
/// ones.) Among several old notes for one message the same one is always picked, so the prompt
/// stays stable.
fn note_text<'a>(m: &MessageIn, state: &'a StoryState) -> &'a str {
    if let Some(n) = state.notes.get(&note_key(m)) {
        return &n.text;
    }
    let prefix = format!("{}:", m.id);
    state.notes.iter().filter(|(k, _)| k.starts_with(&prefix)).max_by(|a, b| a.0.cmp(b.0)).map(|(_, n)| n.text.as_str()).unwrap_or("")
}

/// One history message rendered as prompt text.
pub fn render(m: &MessageIn, state: &StoryState) -> String {
    if m.role == "player" && m.afterword {
        compose::afterword_turn(&m.text)
    } else if m.role == "player" {
        compose::cued_turn(&m.text, &m.cue, note_text(m, state))
    } else if m.opening {
        compose::new_life_request() + &compose::model_turn(&m.text)
    } else if m.epilogue && m.finale {
        compose::finale_request(None) + &compose::model_turn(&m.text)
    } else if m.epilogue {
        compose::epilogue_request(None) + &compose::model_turn(&m.text)
    } else {
        compose::model_turn(&m.text)
    }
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

    #[test]
    fn an_edited_older_turn_keeps_the_note_it_was_resolved_with() {
        use super::{note_key, render, MessageIn, Note, StoryState};
        let msg = |text: &str| MessageIn { id: "p1".into(), role: "player".into(), text: text.into(), afterword: false, epilogue: false, finale: false, opening: false, nudge: String::new(), cue: Vec::new() };
        let mut state = StoryState::default();
        let said = msg("I buy the bread.");
        state.notes.insert(note_key(&said), Note { text: "<outcome>Wren buys the bread.</outcome>".into(), ..Default::default() });
        assert!(render(&said, &state).contains("Wren buys the bread."));
        // Reworded later: the world still stands as that note says, so the note stays.
        let edited = msg("I buy a loaf of bread.");
        let shown = render(&edited, &state);
        assert!(shown.contains("I buy a loaf of bread.") && shown.contains("Wren buys the bread."), "{shown}");
        // Another message's note is never borrowed.
        let other = MessageIn { id: "p10".into(), ..msg("I leave.") };
        assert!(!render(&other, &state).contains("<gm>"));
    }

    #[test]
    fn keywords_fire_on_plurals_and_possessives_but_not_inside_other_words() {
        use super::keyword_in;
        assert!(keyword_in("three goblins attack", "Goblin"));
        assert!(keyword_in("the goblin's blade", "goblin"));
        assert!(keyword_in("the goblin\u{2019}s blade", "goblin"));
        assert!(keyword_in("the guards' barracks", "guard"));
        assert!(keyword_in("two free cities", "City"));
        assert!(keyword_in("the dark lord rises", "Dark Lord"));
        assert!(keyword_in("kaito.", "Kaito"));
        assert!(!keyword_in("the hobgoblins attack", "goblin"));
        assert!(!keyword_in("a goblinoid shape", "goblin"));
        assert!(!keyword_in("an orchard", "orc"));
        assert!(!keyword_in("anything", ""));
    }
}
