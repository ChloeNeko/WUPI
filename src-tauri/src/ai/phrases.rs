//! Phrases the player keeps throwing away, learned from their own choices with no AI at all.
//!
//! Every reply the narrator writes is kept for a while (`Generated`, in the story's state.json),
//! under the turn it answered. Once the story has moved past a reply, Rust compares what the
//! player kept with what they threw away:
//! - **rerolls:** the version on screen was kept, every other version was rejected;
//! - **edits:** Fix Wording, a typo fix or a highlight rewrite left a reply close to one the
//!   narrator wrote but not the same: that original was rejected, and counts double, since the
//!   player went to the trouble of changing it by hand.
//!
//! Runs of 3 or 4 words (with at least two that carry meaning) found in rejected text but not in
//! the version kept are counted per story. A phrase rejected 3 times or more across all stories,
//! and almost never kept, is learned: the narrator's stream is steered past it the way overused
//! names are (names.rs), so the player never sees it again. At most 40 are learned, and any can
//! be forgotten from Settings > Local, for good.
//!
//! Saved in Data\Settings\phrases.json. Deterministic, milliseconds, and only ever counts.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use super::compose::{MessageIn, StoryIn};

/// Phrase lengths, in words.
const NGRAMS: [usize; 2] = [3, 4];
/// Words in a phrase that carry meaning (not stopwords, numbers or tiny words).
const MIN_CONTENT: usize = 2;
/// An edit by hand counts as two rerolls.
const EDIT_WEIGHT: u32 = 2;
/// How alike a kept reply and a narrator original must be to count as an edit of it.
const EDIT_MIN_SIMILARITY: f64 = 0.5;
/// A story keeps a phrase's count once it was rejected this often in it.
const MIN_REJECTED_PER_STORY: u32 = 2;
/// Rejected this often across every story, and it's learned...
pub const MIN_REJECTED: u32 = 3;
/// ...as long as kept replies use it at most this often per rejection.
const MAX_KEPT_RATIO: f64 = 0.25;
/// The most phrases learned at once.
pub const MAX_LEARNED: usize = 40;
/// Narrator replies remembered per story.
pub const MAX_GENERATED: usize = 200;
/// Phrases the player told WUPI to forget, kept so they're never learned again.
const MAX_FORGOTTEN: usize = 400;

/// Words too common to make a phrase on their own.
pub const STOPWORDS: &[&str] = &[
    "a", "about", "above", "after", "again", "against", "all", "am", "an", "and", "any", "are", "as", "at", "be", "because", "been", "before", "being", "below", "between",
    "both", "but", "by", "can", "could", "did", "do", "does", "doing", "down", "during", "each", "few", "for", "from", "further", "had", "has", "have", "having", "he", "her",
    "here", "hers", "herself", "him", "himself", "his", "how", "i", "if", "in", "into", "is", "it", "its", "itself", "just", "me", "more", "most", "my", "myself", "no",
    "nor", "not", "now", "of", "off", "on", "once", "only", "or", "other", "our", "ours", "out", "over", "own", "same", "she", "should", "so", "some", "such", "than",
    "that", "the", "their", "theirs", "them", "themselves", "then", "there", "these", "they", "this", "those", "through", "to", "too", "under", "until", "up", "very",
    "was", "we", "were", "what", "when", "where", "which", "while", "who", "whom", "why", "will", "with", "would", "you", "your", "yours", "yourself", "yourselves",
    "one", "still", "back", "even", "like", "almost", "something", "anything", "nothing", "though", "yet", "away", "around", "onto", "upon", "across", "along",
    "don't", "can't", "won't", "it's", "i'm", "you're", "he's", "she's", "that's", "there's", "they're", "we're", "isn't", "wasn't", "didn't", "doesn't",
];

/// Words as phrases are matched: lowercase, curly apostrophes made straight, split on anything
/// that isn't a letter, digit or apostrophe, quote marks around a word dropped.
pub fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}'))
        .map(|w| w.replace('\u{2019}', "'").trim_matches('\'').to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// A word that carries meaning.
pub fn content(w: &str) -> bool {
    w.chars().count() > 2 && !STOPWORDS.contains(&w) && !w.chars().all(|c| c.is_ascii_digit())
}

/// Every 3 and 4 word run in the text with at least two words that carry meaning.
pub fn ngrams(text: &str) -> HashSet<String> {
    let ws = words(text);
    let mut out = HashSet::new();
    for n in NGRAMS {
        for g in ws.windows(n) {
            if g.iter().filter(|w| content(w)).count() >= MIN_CONTENT {
                out.insert(g.join(" "));
            }
        }
    }
    out
}

/// The text as one line of matchable words, padded so " phrase " finds whole words only.
fn padded(text: &str) -> String {
    format!(" {} ", words(text).join(" "))
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    inter as f64 / (a.len() + b.len() - inter) as f64
}

/// A reply the narrator wrote, under the turn it answered (story::note_key of the message
/// before it, so a turn whose words were edited and replayed starts a fresh count).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Generated {
    pub after: String,
    pub text: String,
}

/// Keeps a reply the narrator just wrote, and only the most recent few hundred.
pub fn remember(list: &mut Vec<Generated>, after: &str, text: &str) {
    if words(text).is_empty() {
        return;
    }
    let key = padded(text);
    if list.iter().any(|g| g.after == after && padded(&g.text) == key) {
        return;
    }
    list.push(Generated { after: after.to_string(), text: text.trim().to_string() });
    if list.len() > MAX_GENERATED {
        let cut = list.len() - MAX_GENERATED;
        list.drain(..cut);
    }
}

/// One reply thrown away, against the one kept in its place.
#[derive(Debug, PartialEq)]
pub struct Pair {
    pub rejected: String,
    pub kept: String,
    /// The player's turn it answered. Their own words told back to them are no habit of the
    /// narrator's, and people in the story have to be free to use them.
    pub said: String,
    pub weight: u32,
}

/// Rejected and kept replies from a story, and every reply the story kept. Only replies the
/// story has moved past count: the newest one may still be rerolled.
pub fn pairs(history: &[MessageIn], generated: &[Generated]) -> (Vec<Pair>, Vec<String>) {
    let mut out = Vec::new();
    let mut kept_texts = Vec::new();
    for i in 0..history.len().saturating_sub(1) {
        let m = &history[i];
        if m.role != "narrator" || m.epilogue || m.afterword || m.opening || m.text.trim().is_empty() {
            continue;
        }
        kept_texts.push(m.text.clone());
        let Some(before) = i.checked_sub(1).map(|j| &history[j]) else { continue };
        let after = super::story::note_key(before);
        let kept_key = padded(&m.text);
        let mut gens: Vec<&Generated> = Vec::new();
        for g in generated.iter().filter(|g| g.after == after) {
            if !gens.iter().any(|x| padded(&x.text) == padded(&g.text)) {
                gens.push(g);
            }
        }
        if gens.is_empty() {
            continue;
        }
        // Kept as written, or changed by hand: the original is the narrator's reply most like it.
        let edited_from = if gens.iter().any(|g| padded(&g.text) == kept_key) {
            None
        } else {
            let kept_words: HashSet<String> = words(&m.text).into_iter().collect();
            gens.iter()
                .map(|g| (g, jaccard(&kept_words, &words(&g.text).into_iter().collect())))
                .filter(|(_, sim)| (EDIT_MIN_SIMILARITY..1.0).contains(sim))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(g, _)| padded(&g.text))
        };
        for g in gens {
            let key = padded(&g.text);
            if key == kept_key {
                continue;
            }
            let weight = if edited_from.as_deref() == Some(key.as_str()) { EDIT_WEIGHT } else { 1 };
            out.push(Pair { rejected: g.text.clone(), kept: m.text.clone(), said: if before.role == "player" { before.text.clone() } else { String::new() }, weight });
        }
    }
    (out, kept_texts)
}

/// A phrase's count in one story: how often it was thrown away, and how many kept replies use it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Stat {
    pub phrase: String,
    pub rejected: u32,
    pub kept: u32,
}

/// Phrases in rejected replies that the reply kept in their place doesn't have.
pub fn count(pairs: &[Pair], kept_texts: &[String]) -> Vec<Stat> {
    let mut rejected: HashMap<String, u32> = HashMap::new();
    for p in pairs {
        let kept = ngrams(&p.kept);
        let said = ngrams(&p.said);
        for g in ngrams(&p.rejected) {
            if !kept.contains(&g) && !said.contains(&g) {
                *rejected.entry(g).or_default() += p.weight;
            }
        }
    }
    let kept: Vec<String> = kept_texts.iter().map(|t| padded(t)).collect();
    let mut out: Vec<Stat> = rejected
        .into_iter()
        .filter(|(_, r)| *r >= MIN_REJECTED_PER_STORY)
        .map(|(phrase, r)| {
            let key = format!(" {phrase} ");
            let k = kept.iter().filter(|t| t.contains(&key)).count() as u32;
            Stat { phrase, rejected: r, kept: k }
        })
        .collect();
    out.sort_by(|a, b| a.phrase.cmp(&b.phrase));
    out
}

/// The shortest form of each: a longer phrase holding one already kept adds nothing.
fn dedupe(mut phrases: Vec<String>) -> Vec<String> {
    phrases.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    let mut out: Vec<String> = Vec::new();
    for p in phrases {
        let wrapped = format!(" {p} ");
        if !out.iter().any(|q| wrapped.contains(&format!(" {q} "))) {
            out.push(p);
        }
    }
    out
}

#[derive(Serialize, Deserialize, Default, Debug)]
#[serde(default)]
struct Book {
    /// Each story's counts, by chat id.
    stories: HashMap<String, Vec<Stat>>,
    /// Never learned again.
    forgotten: Vec<String>,
}

impl Book {
    fn learned(&self) -> Vec<String> {
        let mut sum: HashMap<&str, (u32, u32)> = HashMap::new();
        for s in self.stories.values().flatten() {
            let e = sum.entry(s.phrase.as_str()).or_default();
            e.0 += s.rejected;
            e.1 += s.kept;
        }
        let mut top: Vec<(&str, u32)> = sum
            .into_iter()
            .filter(|(p, (r, k))| *r >= MIN_REJECTED && *k as f64 <= *r as f64 * MAX_KEPT_RATIO && !self.forgotten.iter().any(|f| f == p))
            .map(|(p, (r, _))| (p, r))
            .collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let mut out = dedupe(top.into_iter().take(MAX_LEARNED * 2).map(|(p, _)| p.to_string()).collect());
        out.truncate(MAX_LEARNED);
        out.sort();
        out
    }
}

struct Store {
    file: PathBuf,
    book: RwLock<Book>,
}

static STORE: OnceLock<Store> = OnceLock::new();

/// Loads what was learned, once (later calls, from an engine restart, keep what's loaded).
pub fn init(data: &Path) {
    let file = data.join("Settings").join("phrases.json");
    let book: Book = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let _ = STORE.set(Store { file, book: RwLock::new(book) });
}

fn save(s: &Store, book: &Book) {
    match serde_json::to_string(book) {
        Ok(t) => {
            if let Err(e) = super::story::write_atomic(&s.file, &t) {
                eprintln!("[ai] couldn't save the learned phrases: {e}");
            }
        }
        Err(e) => eprintln!("[ai] couldn't save the learned phrases: {e}"),
    }
}

/// Counts a story again from its messages and the replies kept for it. Idempotent; the file is
/// only written when something changed.
pub fn relearn(chat: &str, history: &[MessageIn], generated: &[Generated]) {
    let Some(s) = STORE.get() else { return };
    let (p, kept) = pairs(history, generated);
    let stats = count(&p, &kept);
    let Ok(mut book) = s.book.write() else { return };
    let before = book.learned();
    let same = match book.stories.get(chat) {
        Some(old) => *old == stats,
        None => stats.is_empty(),
    };
    if same {
        return;
    }
    if stats.is_empty() {
        book.stories.remove(chat);
    } else {
        book.stories.insert(chat.to_string(), stats);
    }
    let after = book.learned();
    if after != before {
        let new: Vec<&String> = after.iter().filter(|p| !before.contains(p)).collect();
        if !new.is_empty() {
            crate::logs::line(&format!("[phrases] learned from the player's rerolls and edits: {}", new.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(", ")));
        }
    }
    save(s, &book);
}

/// A deleted story's counts go with it.
pub fn forget_story(chat: &str) {
    let Some(s) = STORE.get() else { return };
    let Ok(mut book) = s.book.write() else { return };
    if book.stories.remove(chat).is_some() {
        save(s, &book);
    }
}

/// Every phrase learned now, for Settings.
pub fn learned() -> Vec<String> {
    STORE.get().and_then(|s| s.book.read().ok().map(|b| b.learned())).unwrap_or_default()
}

/// The player took a phrase off the list: it's never learned again.
pub fn forget(phrase: &str) -> Result<(), String> {
    let s = STORE.get().ok_or("the learned phrases aren't loaded")?;
    let key = words(phrase).join(" ");
    if key.is_empty() {
        return Ok(());
    }
    let mut book = s.book.write().map_err(|_| "the learned phrases are locked".to_string())?;
    if !book.forgotten.contains(&key) {
        book.forgotten.push(key.clone());
        if book.forgotten.len() > MAX_FORGOTTEN {
            let cut = book.forgotten.len() - MAX_FORGOTTEN;
            book.forgotten.drain(..cut);
        }
    }
    crate::logs::line(&format!("[phrases] forgotten for good: \"{key}\""));
    save(s, &book);
    Ok(())
}

/// The learned phrases this story's narrator is steered past, as words. A phrase with a word
/// from one of this story's own names (the card, a member, the player) is left out: a story may
/// name its people however it likes.
pub fn for_story(s: &StoryIn) -> Vec<Vec<String>> {
    for_names(&learned(), s)
}

fn for_names(learned: &[String], s: &StoryIn) -> Vec<Vec<String>> {
    let mut names: HashSet<String> = HashSet::new();
    for n in s.names() {
        names.extend(words(n));
    }
    learned.iter().map(|p| words(p)).filter(|ws| ws.len() >= 2 && !ws.iter().any(|w| names.contains(w))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, role: &str, text: &str) -> MessageIn {
        MessageIn { id: id.into(), role: role.into(), text: text.into(), afterword: false, epilogue: false, finale: false, opening: false, nudge: String::new(), cue: Vec::new() }
    }

    const SLOP: &str = "A shiver runs down your spine as the old door groans open.";
    const CLEAN: &str = "The old door groans open on cold hinges.";

    #[test]
    fn words_are_matched_whatever_the_quotes_and_case() {
        assert_eq!(words("\u{201C}Don\u{2019}t,\u{201D} she said. 'Fine.'"), ["don't", "she", "said", "fine"]);
        assert!(ngrams(SLOP).contains("shiver runs down"));
        assert!(!ngrams("and then of the").iter().any(|g| g == "and then of"), "needs two words that mean something");
    }

    #[test]
    fn a_reroll_rejects_the_versions_not_kept_and_only_once_the_story_moved_on() {
        let p1 = msg("p1", "player", "I open the door.");
        let history = vec![msg("n0", "narrator", "Intro."), p1.clone(), msg("n1", "narrator", CLEAN), msg("p2", "player", "I step in.")];
        let after = super::super::story::note_key(&p1);
        let mut gens = Vec::new();
        remember(&mut gens, &after, SLOP);
        remember(&mut gens, &after, CLEAN);
        remember(&mut gens, &after, CLEAN);
        assert_eq!(gens.len(), 2, "the same reply is kept once");
        let (pairs_, kept) = pairs(&history, &gens);
        assert_eq!(pairs_, vec![Pair { rejected: SLOP.into(), kept: CLEAN.into(), said: "I open the door.".into(), weight: 1 }]);
        assert_eq!(kept.len(), 2);
        // The newest reply may still be rerolled: it doesn't count yet.
        let (none, _) = pairs(&history[..3], &gens);
        assert!(none.is_empty());
    }

    #[test]
    fn the_players_own_words_are_never_learned() {
        let p1 = msg("p1", "player", "“Look what the harbor market sells these days,” I say.");
        let told = "“Look what the harbor market sells these days,” you say, voice velvet soft. Oda snorts.";
        let history = vec![p1.clone(), msg("n1", "narrator", "Oda snorts."), msg("p2", "player", "I wait.")];
        let gens = vec![Generated { after: super::super::story::note_key(&p1), text: told.into() }];
        let (mut p, _) = pairs(&history, &gens);
        p.push(Pair { rejected: told.into(), kept: "Oda snorts.".into(), said: p1.text.clone(), weight: 2 });
        let stats = count(&p, &[]);
        assert!(!stats.iter().any(|s| s.phrase.contains("harbor market")), "{stats:?}");
        assert!(stats.iter().any(|s| s.phrase == "voice velvet soft"), "{stats:?}");
    }

    #[test]
    fn an_edit_by_hand_counts_double_and_a_replayed_turn_starts_fresh() {
        let p1 = msg("p1", "player", "I open the door.");
        let edited = "A chill runs down your spine as the old door groans open.";
        let history = vec![p1.clone(), msg("n1", "narrator", edited), msg("p2", "player", "I wait.")];
        let gens = vec![Generated { after: super::super::story::note_key(&p1), text: SLOP.into() }];
        let (p, _) = pairs(&history, &gens);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].weight, 2);
        let stats = count(&p, &[edited.to_string()]);
        assert!(stats.iter().any(|s| s.phrase == "shiver runs down" && s.rejected == 2 && s.kept == 0), "{stats:?}");
        assert!(!stats.iter().any(|s| s.phrase.contains("door groans")), "what was kept isn't rejected");
        // The same message replayed under new words: the old replies answered something else.
        let reworded = vec![msg("p1", "player", "I kick the door."), msg("n1", "narrator", edited), msg("p2", "player", "I wait.")];
        assert!(pairs(&reworded, &gens).0.is_empty());
    }

    #[test]
    fn learned_takes_three_rejections_across_stories_and_little_keeping() {
        let stat = |p: &str, r, k| Stat { phrase: p.into(), rejected: r, kept: k };
        let mut book = Book::default();
        book.stories.insert("a".into(), vec![stat("shiver runs down", 2, 0), stat("shiver runs down your", 2, 0), stat("air thick with", 2, 0), stat("heart pounds hard", 2, 0)]);
        assert!(book.learned().is_empty(), "two isn't enough");
        book.stories.insert("b".into(), vec![stat("shiver runs down", 1, 0), stat("shiver runs down your", 2, 0), stat("air thick with", 2, 1), stat("heart pounds hard", 2, 3)]);
        assert_eq!(book.learned(), ["air thick with", "shiver runs down"], "kept too often doesn't count, and the longer form adds nothing");
        book.forgotten.push("air thick with".into());
        assert_eq!(book.learned(), ["shiver runs down"]);
    }

    #[test]
    fn a_story_keeps_its_own_names() {
        let s: StoryIn = serde_json::from_value(serde_json::json!({
            "chatId": "t", "card": { "kind": "character", "name": "Silver Hand", "description": "" },
            "player": { "name": "Wren" }, "profile": {}, "history": []
        }))
        .unwrap();
        let got = for_names(&["silver hand gleams".to_string(), "shiver runs down".to_string()], &s);
        assert_eq!(got, vec![vec!["shiver".to_string(), "runs".into(), "down".into()]]);
    }
}
