//! Per story bookkeeping that keeps the narrator prompt append-only:
//! - the epoch start: the message the current history window begins at. It only moves at an epoch
//!   boundary (history too long), so between boundaries every prompt extends the last one exactly.
//! - GM notes: the extra facts that ride along with each player turn (Codex lore for now, referee
//!   outcomes, state changes and memories later). Stored, so the same turn always renders the same.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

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
    /// Refresh quotations on a retry without rerolling the outcome or nudges.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refresh_memory: bool,
    /// The turn was the player's word (a nudge that overrules, nudge.rs): nothing was rolled, and
    /// the tracker records its reply with the referee's limits lifted.
    #[serde(default)]
    pub directed: bool,
    /// Replies generated separately are addressed to the player. A vocative
    /// in one line cannot turn another speaker into a witness.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub isolated: bool,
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
    /// Safe to include in shared context. Evidence still determines witnesses.
    pub shared: bool,
}

/// Ends the tag of a memory that can stay in the story when company is present.
pub const SHARED: &str = " scope=\"scene history\"";
const LEGACY_SHARED: &str = " heard_by=\"everyone there\"";

/// A Director choice and the actions it carries, so sending it unedited skips the interpreter.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Choice {
    pub pinned: crate::world::resolve::PinnedIntent,
    pub seq: u64,
    /// The narrator message it was offered after (`moment`). Empty for one kept before this was
    /// noted, which is never used: nobody can say what it was about.
    #[serde(default)]
    pub after: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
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
    /// Older caches claimed a whole room heard a recalled passage. Keep its
    /// chronology without inferring any witness. Rebuild unsafe quotations.
    fn refresh_legacy_notes(&mut self) {
        for note in self.notes.values_mut() {
            if !note.text.contains("<memory ") { continue; }
            let unsafe_quote = note.text.split("<memory ").skip(1).any(|block| {
                let Some((_, body)) = block.split_once('>') else { return true };
                let Some((body, _)) = body.split_once("</memory>") else { return true };
                super::prose::planning(body) || crate::world::speech::without_messages(body) != body
            });
            if unsafe_quote {
                note.clear_quotations();
            } else if note.text.contains(LEGACY_SHARED) {
                note.text = note.text.replace(LEGACY_SHARED, SHARED);
            }
        }
    }

    /// Remove derived quotations, keeping the resolved outcome and other GM instructions.
    pub fn invalidate_memories(&mut self, turns: &HashSet<String>) {
        for note in self.notes.values_mut() {
            if !note.memories.iter().any(|key| key.rsplit_once('/').is_some_and(|(turn, _)| turns.contains(turn))) {
                continue;
            }
            // Older saved notes have no per-block offsets. Discard all memory blocks in
            // the affected note so the next lookup can choose the best current passages.
            note.clear_quotations();
        }
    }

    /// A nudge already read, with these people there (nudge::cast), or with `cast` None the
    /// newest reading of it whoever was there.
    pub fn reading(&self, key: &str, cast: Option<&str>) -> Option<super::nudge::Reading> {
        let fits = |k: &str| match cast {
            Some(c) => k.split_once('@') == Some((key, c)),
            None => k.split('@').next() == Some(key),
        };
        self.nudges.iter().rev().find(|(k, _)| fits(k)).map(|(_, r)| r.clone())
    }

    /// Keeps a nudge's reading, and only the most recent few dozen.
    pub fn keep_reading(&mut self, key: &str, cast: &str, r: super::nudge::Reading) {
        let key = format!("{key}@{cast}");
        self.nudges.retain(|(k, _)| *k != key);
        self.nudges.push((key, r));
        let over = self.nudges.len().saturating_sub(super::nudge::CACHED);
        self.nudges.drain(..over);
    }

    /// The actions a Director choice carries, when these words are one offered after this very
    /// message. The same words from an earlier moment ("I open the door.") mean this door now,
    /// not that one: they're read like any other turn.
    pub fn choice(&self, text: &str, after: Option<&MessageIn>) -> Option<crate::world::resolve::PinnedIntent> {
        let c = self.choices.get(&choice_key(text))?;
        after.is_some_and(|m| c.after == moment(m)).then(|| c.pinned.clone())
    }

    /// Keeps a choice offered after `after`, and only the most recent few dozen.
    pub fn keep_choice(&mut self, text: &str, after: Option<&MessageIn>, pinned: crate::world::resolve::PinnedIntent) {
        self.choice_seq += 1;
        self.choices.insert(choice_key(text), Choice { pinned, seq: self.choice_seq, after: after.map(moment).unwrap_or_default() });
        if self.choices.len() > 60 {
            let cutoff = self.choice_seq.saturating_sub(60);
            self.choices.retain(|_, c| c.seq > cutoff);
        }
    }
}

/// A point in the story: a message, in the version it stands in.
pub fn moment(m: &MessageIn) -> String {
    format!("{}:{}", m.id, variant(&m.text))
}

/// Choices are matched by their words, not how they're typed: the play screen curls quotes and may trim spaces.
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
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    crate::folder::write_whole(path, text.as_bytes())
}

/// Notes are keyed by message id and text, so editing a player message makes a fresh note.
pub fn note_key(m: &MessageIn) -> String {
    format!("{}:{:x}", m.id, hash(m.text.trim()))
}

/// Every story's notes, read from its folder the first time they're needed: state.json, with the
/// version before it beside it (state.prev.json) for when that one can't be read.
pub struct Stories {
    dir: PathBuf,
    map: HashMap<String, StoryState>,
    /// Stories whose files belong to someone else now (deleted, or being replaced from a backup):
    /// a job finishing late mustn't write them back.
    closed: HashSet<String>,
    /// Stories whose notes are there but couldn't be opened. Never saved over.
    locked: HashSet<String>,
    /// What the player should hear about their notes, until it's told.
    warnings: HashMap<String, String>,
}

fn safe_id(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

/// A notes file as it was found.
enum Found {
    Notes(Box<StoryState>),
    Missing,
    /// It opens, and what's in it isn't notes.
    Damaged(String),
    /// It's there and wouldn't open.
    Locked(String),
}

fn read_notes(path: &Path) -> Found {
    let mut why = String::new();
    // Something else reading it (a virus scanner, a copy being made) is done in moments.
    for n in 0..5 {
        if n > 0 {
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        match fs::read(path) {
            Ok(bytes) => {
                return match serde_json::from_slice(&bytes) {
                    Ok(s) => Found::Notes(Box::new(s)),
                    Err(e) => Found::Damaged(e.to_string()),
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Found::Missing,
            Err(e) => why = e.to_string(),
        }
    }
    Found::Locked(why)
}

impl Stories {
    pub fn new(dir: PathBuf) -> Self {
        Stories { dir, map: HashMap::new(), closed: HashSet::new(), locked: HashSet::new(), warnings: HashMap::new() }
    }

    fn files(&self, chat: &str) -> (PathBuf, PathBuf) {
        let dir = self.dir.join(safe_id(chat));
        (dir.join("state.json"), dir.join("state.prev.json"))
    }

    pub fn get(&mut self, chat: &str) -> &mut StoryState {
        if !self.map.contains_key(chat) {
            let mut state = self.load(chat);
            state.refresh_legacy_notes();
            self.map.insert(chat.to_string(), state);
        }
        self.map.get_mut(chat).expect("just read")
    }

    fn load(&mut self, chat: &str) -> StoryState {
        let (main, prev) = self.files(chat);
        self.locked.remove(chat);
        let why = match read_notes(&main) {
            Found::Notes(s) => return *s,
            // Never played, or cut off between the two renames in `save`: the version before
            // stands, and nothing is wrong with it.
            Found::Missing => {
                return match read_notes(&prev) {
                    Found::Notes(s) => *s,
                    _ => StoryState::default(),
                }
            }
            Found::Damaged(e) => {
                // Kept beside the new one, never written over.
                let aside = (1..).map(|n| main.with_file_name(format!("state.damaged{n}.json"))).find(|p| !p.exists()).expect("a free name");
                match fs::rename(&main, &aside) {
                    Ok(()) => format!("{e}; kept as {}", aside.display()),
                    Err(r) => {
                        self.locked.insert(chat.to_string());
                        format!("{e}; and it couldn't be set aside: {r}")
                    }
                }
            }
            Found::Locked(e) => {
                self.locked.insert(chat.to_string());
                e
            }
        };
        let (state, told) = match read_notes(&prev) {
            Found::Notes(s) => (*s, "The newest notes on this story couldn't be read, so the ones from just before are used. Your messages and world are untouched."),
            _ => (StoryState::default(), "The storyteller's notes on this story couldn't be read. Your messages and world are untouched, but it may miss details of how earlier turns went."),
        };
        eprintln!("[story] the notes for {chat} couldn't be read ({why}): {told}");
        self.warnings.insert(chat.to_string(), told.to_string());
        state
    }

    /// What to tell the player about their notes, once.
    pub fn warning(&mut self, chat: &str) -> Option<String> {
        self.get(chat);
        self.warnings.remove(chat)
    }

    /// Gives a story carrying on as a new save (Ai::copy_story) the notes made so far, so its
    /// earlier turns read as they did. The replies kept for learning phrases stay with the first
    /// save: counted for both, each reroll would weigh twice.
    pub fn copy(&mut self, from: &str, to: &str) {
        let state = StoryState { generated: Vec::new(), ..self.get(from).clone() };
        self.map.insert(to.to_string(), state);
        self.save(to);
    }

    /// Lets go of a story without touching its files, and writes none until `reopen`.
    pub fn close(&mut self, chat: &str) {
        self.map.remove(chat);
        self.warnings.remove(chat);
        self.closed.insert(chat.to_string());
    }

    /// The story's files are its own again: they're read afresh.
    pub fn reopen(&mut self, chat: &str) {
        self.map.remove(chat);
        self.warnings.remove(chat);
        self.closed.remove(chat);
    }

    /// Forgets a deleted story and removes its files.
    pub fn remove(&mut self, chat: &str) {
        self.close(chat);
        let (main, prev) = self.files(chat);
        let _ = (fs::remove_file(main), fs::remove_file(prev));
    }

    pub fn save(&mut self, chat: &str) {
        if self.closed.contains(chat) {
            return;
        }
        if self.locked.contains(chat) {
            eprintln!("[story] the notes for {chat} weren't saved: the ones there couldn't be read, and they aren't written over");
            return;
        }
        let (main, prev) = self.files(chat);
        let Some(s) = self.map.get(chat) else { return };
        let result = serde_json::to_string(s).map_err(std::io::Error::other).and_then(|t| {
            // The new one is whole on the disk before the last good one moves aside for it.
            let next = main.with_extension("next");
            crate::folder::write_whole(&next, t.as_bytes())?;
            match fs::rename(&main, &prev) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            fs::rename(&next, &main)
        });
        if let Err(e) = result {
            eprintln!("[story] could not save GM notes for {chat}: {e}");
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

/// Expand short follow-ups like the embedding query. A new topic should
/// not bring back lore solely because the previous reply mentioned it.
pub fn scan_text(s: &StoryIn, last: usize) -> String {
    super::query_at(s, last)
}

/// Codex entries and memory passages already in front of the narrator: brought in by notes of
/// player turns still inside the window. They aren't sent again.
pub fn in_view(s: &StoryIn, state: &StoryState, start: usize, last: usize) -> (HashSet<String>, HashSet<String>) {
    let notes: Vec<&Note> = (start.min(last)..last)
        .filter(|&i| s.history[i].role == "player" && !compose::is_commentary(&s.history,i))
        .filter_map(|i| note_for(&s.history[i], state))
        .collect();
    (
        notes.iter().flat_map(|n| n.codex.iter().cloned()).collect(),
        notes.iter().flat_map(|n| n.memories.iter().cloned()).collect(),
    )
}

/// Maximum bytes of lore, including the markup, even for the first matching entry.
const MAX_LORE_CHARS: usize = 6000;

fn lore(e: &CodexEntryIn) -> String {
    let kws: Vec<String> = e.keywords.iter().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect();
    let title = compose::attr(crate::world::memory::clip(&kws.join(", "), 256));
    let room = MAX_LORE_CHARS.saturating_sub(title.len() + 32);
    format!("<lore about=\"{title}\">\n{}\n</lore>\n", crate::world::memory::clip(&compose::clean(&e.description), room))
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
        if lore_chars + text.len() > MAX_LORE_CHARS {
            continue;
        }
        added.insert(e.id.as_str());
        lore_chars += text.len();
        note.text += &text;
        note.codex.push(e.id.clone());
    }
    note.append_memories(found.memories.iter().filter(|m| !memories_seen.contains(&m.key)));
    // A habit showing across the narrator's last replies: one line of craft (radar.rs), and none
    // for a few turns after one went out.
    let given_lately = s.history[..last].iter().rev().filter(|m| m.role == "player").take(CRAFT_EVERY).any(|m| note_text(m, state).contains("<craft>"));
    if let Some(line) = super::radar::line(s, &s.history[..last], given_lately) {
        note.text += &format!("<craft>{}</craft>\n", super::prompts::live(line));
    }
    note.text = note.text.trim_end().to_string();
    note
}

/// Turns between two craft lines.
const CRAFT_EVERY: usize = 3;

impl Note {
    fn clear_quotations(&mut self) {
        while let Some(start) = self.text.find("<memory ") {
            let end = self.text[start..].find("</memory>").map_or(self.text.len(), |n| start + n + "</memory>".len());
            self.text.replace_range(start..end, "");
        }
        self.memories.clear();
        self.refresh_memory = true;
    }

    pub fn append_memories<'a>(&mut self, memories: impl Iterator<Item = &'a Memory>) {
        self.refresh_memory = false;
        for m in memories {
            let place = m.place.as_deref().map(|p| format!(" where=\"{}\"", compose::attr(p))).unwrap_or_default();
            if !self.text.is_empty() && !self.text.ends_with('\n') {
                self.text.push('\n');
            }
            let body = compose::untag(&compose::clean(&m.text));
            let shared = if m.shared { SHARED } else { "" };
            self.text += &format!("<memory when=\"{}\"{place}{shared}>\n{body}\n</memory>\n", compose::attr(&m.when));
            self.memories.push(m.key.clone());
        }
    }
}

/// The GM note that rides with a player turn. A turn whose words were edited after it was
/// resolved keeps the note it was resolved with: the world still stands as that note says, and
/// without it the narrator would lose the outcome and the scene for that turn. (The newest turn
/// is resolved again under its new words before it's ever rendered, so this only reaches older
/// ones.) Among several old notes for one message the same one is always picked, so the prompt
/// stays stable.
fn note_for<'a>(m: &MessageIn, state: &'a StoryState) -> Option<&'a Note> {
    if let Some(n) = state.notes.get(&note_key(m)) {
        return Some(n);
    }
    let prefix = format!("{}:", m.id);
    state.notes.iter().filter(|(k, _)| k.starts_with(&prefix)).max_by(|a, b| a.0.cmp(b.0)).map(|(_, n)| n)
}

fn note_text<'a>(m: &MessageIn, state: &'a StoryState) -> &'a str {
    note_for(m, state).map(|n| n.text.as_str()).unwrap_or("")
}

/// One history message rendered as prompt text.
pub fn render_scene(history: &[MessageIn], i: usize, state: &StoryState, shared: bool) -> String {
    let m = &history[i];
    if m.role == "narrator" && super::prose::planning(&m.text) { return String::new(); }
    let previous_private = i > 0 && m.role == "narrator" && history[i-1].role == "player"
        && crate::world::speech::confided(&history[i-1].text);
    if (shared || previous_private || crate::world::speech::confided(&m.text)) && !m.afterword && !m.epilogue && !m.opening {
        let text = if shared { super::privacy::group_history(history, i) } else { super::privacy::shared_text(history, i) };
        return if m.role == "player" {
            compose::cued_turn(&text, &m.cue, &super::privacy::shared_note(note_text(m, state)))
        } else {
            compose::model_turn(&text)
        };
    }
    render(m, state)
}

/// The same with every word in it, for when the only person the player has ever met is the one
/// they're with (World::sole_company): what the two of them whispered is theirs to go on from.
pub fn render_whole(history: &[MessageIn], i: usize, state: &StoryState) -> String {
    let m = &history[i];
    if m.role == "narrator" && super::prose::planning(&m.text) { return String::new(); }
    render(m, state)
}

fn render(m:&MessageIn,state:&StoryState)->String {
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
        compose::model_turn(super::prose::without_intro(&m.text))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notes_that_cant_be_read_fall_back_to_the_version_before() {
        use super::{Note, Stories};
        let dir = std::env::temp_dir().join(format!("wupi-notes-lost-{}-{}", std::process::id(), super::super::profiles::seed()));
        let at = |f: &str| dir.join("s").join(f);
        let add = |st: &mut Stories, n: &str| {
            st.get("s").notes.insert(n.into(), Note { text: format!("outcome {n}"), ..Default::default() });
            st.save("s");
        };
        let mut st = Stories::new(dir.clone());
        assert!(st.warning("s").is_none(), "a new story has nothing wrong with it");
        add(&mut st, "a");
        add(&mut st, "b");

        // Cut off mid write, or zeroed by a power cut: the one before is used, the player hears
        // once, and the damaged one is kept.
        for (n, bad) in ["{\"notes\":{\"a\":", "\0\0\0\0"].iter().enumerate() {
            std::fs::write(at("state.json"), bad).unwrap();
            let mut st = Stories::new(dir.clone());
            assert_eq!(st.get("s").notes["a"].text, "outcome a");
            assert!(st.warning("s").unwrap().contains("just before"));
            assert!(st.warning("s").is_none());
            assert_eq!(std::fs::read_to_string(at(&format!("state.damaged{}.json", n + 1))).unwrap(), *bad);
            // Saving on doesn't replace the good version with nothing.
            add(&mut st, "c");
            add(&mut st, "d");
            assert!(Stories::new(dir.clone()).get("s").notes.contains_key("d"));
        }

        // Cut off between the two renames: nothing lost worth a warning.
        std::fs::rename(at("state.json"), at("state.prev.json")).unwrap();
        let mut st = Stories::new(dir.clone());
        assert!(st.get("s").notes.contains_key("d") && st.warning("s").is_none());

        // Neither can be read: the player hears that too.
        for f in ["state.json", "state.prev.json"] {
            std::fs::write(at(f), "nope").unwrap();
        }
        let mut st = Stories::new(dir.clone());
        assert!(st.get("s").notes.is_empty());
        assert!(st.warning("s").unwrap().contains("may miss"));

        // A closed story's files are left alone by a job that finishes late.
        add(&mut st, "e");
        st.close("s");
        st.get("s").notes.clear();
        st.save("s");
        st.reopen("s");
        assert!(st.get("s").notes.contains_key("e"));
        st.remove("s");
        st.save("s");
        assert!(!at("state.json").exists() && !at("state.prev.json").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_memory_labels_do_not_assign_witnesses_or_expose_messages() {
        let mut s = super::StoryState::default();
        for (key, body) in [("safe", "A bell rang."), ("phone", "I type back: “Copper.”"), ("plan", "The user wants me to rewrite everything.")] {
            let text = format!("<outcome>Done.</outcome><memory when=\"then\"{}>\n{body}\n</memory>", super::LEGACY_SHARED);
            s.notes.insert(key.into(), super::Note { text, ..Default::default() });
        }
        s.refresh_legacy_notes();
        assert!(s.notes["safe"].text.contains("A bell rang."));
        assert!(!s.notes["safe"].text.contains("heard_by"));
        for key in ["phone", "plan"] {
            assert_eq!(s.notes[key].text, "<outcome>Done.</outcome>");
            assert!(s.notes[key].refresh_memory);
        }
    }

    #[test]
    fn an_invalidated_memory_does_not_erase_the_resolved_outcome() {
        let mut s = super::StoryState::default();
        let outcome = "<outcome>The gate opens.</outcome>";
        let mut note = super::Note { text: outcome.into(), ..Default::default() };
        let quote = super::Memory { key: "r/turn.0".into(), when: "earlier".into(), place: None, text: "A tag </memory> and a sapphire".into(), shared: false };
        note.append_memories(std::iter::once(&quote));
        note.text.push_str("<craft>Stay concise.</craft>");
        s.notes.insert("p".into(), note);
        s.invalidate_memories(&["r".into()].into_iter().collect());
        let note = &s.notes["p"];
        assert!(note.memories.is_empty());
        assert!(!note.text.contains("sapphire"));
        assert!(note.text.contains(outcome) && note.text.contains("<craft>"));
    }

    #[test]
    fn a_choice_matches_after_the_screen_curls_its_quotes() {
        let made = "I nod and hand her the coins. \"That sounds fair enough.\"";
        let sent = "I nod and hand her the coins. \u{201C}That sounds fair enough.\u{201D} ";
        assert_eq!(super::choice_key(made), super::choice_key(sent));
        assert_ne!(super::choice_key(made), super::choice_key("I nod and hand her the coins."));
    }

    #[test]
    fn a_choice_only_counts_after_the_message_it_was_offered_for() {
        let msg = |id: &str, text: &str| -> super::MessageIn { serde_json::from_value(serde_json::json!({ "id": id, "role": "narrator", "text": text })).unwrap() };
        let door = msg("n1", "A cellar door stands ajar.");
        let mut s = super::StoryState::default();
        s.keep_choice("I open the door.", Some(&door), Default::default());
        assert!(s.choice("I open the door. ", Some(&door)).is_some());
        assert!(s.choice("I open the door.", Some(&msg("n2", "You reach the bank vault."))).is_none(), "a later moment");
        assert!(s.choice("I open the door.", Some(&msg("n1", "The cellar door is bolted."))).is_none(), "another version of it");
        assert!(s.choice("I open the door.", None).is_none());
        // Saved before the moment was noted: read like any other turn.
        s.choices.values_mut().for_each(|c| c.after.clear());
        assert!(s.choice("I open the door.", Some(&door)).is_none());
        let old: super::Choice = serde_json::from_value(serde_json::json!({ "pinned": serde_json::to_value(crate::world::resolve::PinnedIntent::default()).unwrap(), "seq": 3 })).unwrap();
        assert!(old.after.is_empty());
    }

    #[test]
    fn a_nudge_is_read_again_for_other_people() {
        use super::super::nudge::{Reading, cast};
        let (inn, dock) = (cast(&[(2, "Mira".into())]), cast(&[(5, "Kaito".into())]));
        let mut s = super::StoryState::default();
        s.keep_reading("k", &inn, Reading { heat: "inn".into(), ..Default::default() });
        assert!(s.reading("k", Some(&dock)).is_none());
        assert_eq!(s.reading("k", Some(&inn)).unwrap().heat, "inn");
        s.keep_reading("k", &dock, Reading { heat: "dock".into(), ..Default::default() });
        assert_eq!(s.reading("k", None).unwrap().heat, "dock", "one kept from now on: the newest");
        assert_eq!(s.nudges.len(), 2);
        s.nudges = vec![("k".into(), Reading::default())];
        assert!(s.reading("k", None).is_some() && s.reading("k", Some(&inn)).is_none(), "one saved before this");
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
