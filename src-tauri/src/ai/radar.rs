//! A watch on the narrator's habits across replies. DRY only looks back about three replies, and
//! models also repeat themselves at a larger scale: every turn closing on a question to the
//! player, every paragraph opening the same way, the same images coming back turn after turn,
//! paragraphs all of one size. Rust reads the last ten replies (milliseconds, no AI) and, when one
//! of these shows, the turn's GM note carries one line of craft in positive terms as `<craft>`.
//! The words that repeat are never named, so they aren't planted. At most one line, and none for
//! three turns after one was given. Stored with the note, so the prompt stays append-only.

use std::collections::{HashMap, HashSet};

use super::compose::{MessageIn, StoryIn};
use super::phrases;

/// Replies read.
const WINDOW: usize = 10;
/// Fewer than this and there's nothing to judge yet.
const MIN_REPLIES: usize = 4;
/// Replies in a row closing on a question put to the player.
const QUESTION_STREAK: usize = 2;
/// Paragraphs needed to judge openings or rhythm.
const MIN_PARAGRAPHS: usize = 8;
/// The share of paragraphs opening on the same word that counts as a habit.
const OPENER_SHARE: f64 = 0.5;
/// Replies a phrase must turn up in.
const PHRASE_REPLIES: usize = 4;
/// Replies a single detail word is checked across, and the share of them it must turn up in.
/// One cat girl's tail came up in 21 of 23 replies, her pupils in 13 (friend's logs, Dec 2026):
/// each time in other words, so no phrase repeated.
const DETAIL_WINDOW: usize = 8;
const DETAIL_SHARE: f64 = 0.85;
/// Words any scene is full of, which say nothing about a habit.
const EVERYDAY: [&str; 24] = [
    "eye", "face", "hand", "head", "voice", "room", "look", "moment", "time", "say", "said", "back", "word", "thing", "way", "turn", "make", "take", "know", "want", "feel",
    "light", "door", "side",
];
/// Paragraph lengths this alike (spread against mean) read as one block after another.
const EVEN_RHYTHM: f64 = 0.2;

pub const ENDINGS: &str = "Close this turn on what is in front of the player character: a line someone speaks, or something happening that they can act on.";
pub const OPENINGS: &str = "Open each paragraph of this turn its own way: on a sound, a movement, a line of speech, a detail of the place.";
pub const IMAGES: &str = "Reach for images and wording this story hasn't used yet.";
pub const DETAILS: &str = "Let this turn's details come from what the last few turns left unshown: the place, its sounds and smells, what the others there are doing.";
pub const RHYTHM: &str = "Give this turn's paragraphs different lengths: a short one where something lands, a fuller one where the scene opens up.";

/// Narration paragraphs: blank line separated, without the ones that open on speech.
fn paragraphs(text: &str) -> Vec<&str> {
    text.split("\n\n").map(str::trim).filter(|p| !p.is_empty()).collect()
}

fn opens_on_speech(p: &str) -> bool {
    p.trim_start_matches(['*', '_']).starts_with(['"', '\u{201C}', '\u{2018}', '\'', '\u{00AB}'])
}

/// The reply closes on a question the narrator puts to the player, outside any speech.
fn ends_on_question(text: &str) -> bool {
    let Some(last) = paragraphs(text).last().copied() else { return false };
    let t = last.trim_end_matches(['*', '_', ' ']);
    if !t.ends_with('?') {
        return false;
    }
    // Inside speech when the quotes before the end are left open.
    let straight = t.matches('"').count();
    let opened = t.matches('\u{201C}').count();
    let closed = t.matches('\u{201D}').count();
    straight % 2 == 0 && opened == closed
}

/// Words written with a capital in the middle of a sentence: names of people and places, which
/// come back for good reason.
fn proper_words(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut prev = '.';
    let mut word = String::new();
    let mut word_after = '.';
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_alphanumeric() || c == '\'' || c == '\u{2019}' {
            if word.is_empty() {
                word_after = prev;
            }
            word.push(c);
        } else {
            if !word.is_empty() {
                let starts_sentence = matches!(word_after, '.' | '!' | '?' | '\n' | '"' | '\u{201C}' | '\u{201D}' | ':');
                if !starts_sentence && word.chars().next().is_some_and(char::is_uppercase) {
                    out.extend(phrases::words(&word));
                }
                prev = word.chars().last().unwrap_or(prev);
                word.clear();
            }
            if !c.is_whitespace() || c == '\n' {
                prev = c;
            }
        }
    }
    out
}

/// The craft line for the newest turn, if the replies before it call for one. `recent` is the
/// story up to (not including) the newest player turn; `given_lately` says a line went out in one
/// of the last few notes.
pub fn line(s: &StoryIn, recent: &[MessageIn], given_lately: bool) -> Option<&'static str> {
    if given_lately {
        return None;
    }
    // The model's own replies: not the card's introduction, not an epilogue. A Group's, a
    // World's and a Scenario's are read without the names their parts open on.
    let owned: Vec<String> = recent
        .iter()
        .enumerate()
        .filter(|(i, m)| m.role == "narrator" && !m.epilogue && !m.afterword && !(*i == 0 && !m.opening))
        .map(|(_, m)| if super::compose::has_cast(s) { super::compose::without_speakers(&m.text) } else { m.text.clone() })
        .filter(|t| !t.trim().is_empty())
        .collect();
    let replies: Vec<&str> = owned.iter().map(String::as_str).collect();
    let replies = &replies[replies.len().saturating_sub(WINDOW)..];
    if replies.len() < MIN_REPLIES {
        return None;
    }
    // 1. Closing turn after turn on a question to the player.
    if replies.iter().rev().take(QUESTION_STREAK).filter(|r| ends_on_question(r)).count() == QUESTION_STREAK {
        return Some(ENDINGS);
    }
    let paras: Vec<&str> = replies.iter().flat_map(|r| paragraphs(r)).collect();
    // 2. Paragraphs opening on the same word.
    let openers: Vec<String> = paras.iter().filter(|p| !opens_on_speech(p)).filter_map(|p| phrases::words(p).into_iter().next()).collect();
    if openers.len() >= MIN_PARAGRAPHS {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for o in &openers {
            *counts.entry(o.as_str()).or_default() += 1;
        }
        let top = counts.values().copied().max().unwrap_or(0);
        if top as f64 / openers.len() as f64 >= OPENER_SHARE {
            return Some(OPENINGS);
        }
    }
    // 3. The same images turn after turn, names aside.
    let mut names: HashSet<String> = HashSet::new();
    for n in std::iter::once(&s.card.name).chain(std::iter::once(&s.player.name)).chain(s.members.iter().map(|m| &m.name)) {
        names.extend(phrases::words(n));
    }
    for r in replies {
        names.extend(proper_words(r));
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    for r in replies {
        for g in phrases::ngrams(r) {
            if !g.split(' ').any(|w| names.contains(w)) {
                *seen.entry(g).or_default() += 1;
            }
        }
    }
    if seen.values().any(|n| *n >= PHRASE_REPLIES) {
        return Some(IMAGES);
    }
    // 3b. The same detail every turn, however it's worded.
    let lately = &replies[replies.len().saturating_sub(DETAIL_WINDOW)..];
    if lately.len() >= DETAIL_WINDOW {
        let mut in_replies: HashMap<String, usize> = HashMap::new();
        for r in lately {
            let words: HashSet<String> = phrases::words(r).into_iter().filter(|w| w.chars().count() >= 4 && phrases::content(w) && !names.contains(w)).map(|w| w.trim_end_matches('s').to_string()).filter(|w| !EVERYDAY.contains(&w.as_str())).collect();
            for w in words {
                *in_replies.entry(w).or_default() += 1;
            }
        }
        if in_replies.values().any(|n| *n as f64 >= DETAIL_SHARE * lately.len() as f64) {
            return Some(DETAILS);
        }
    }
    // 4. Every paragraph about the same size.
    if paras.len() >= MIN_PARAGRAPHS {
        let lens: Vec<f64> = paras.iter().map(|p| p.chars().count() as f64).collect();
        let mean = lens.iter().sum::<f64>() / lens.len() as f64;
        if mean > 0.0 {
            let spread = (lens.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / lens.len() as f64).sqrt() / mean;
            if spread < EVEN_RHYTHM {
                return Some(RHYTHM);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn story() -> StoryIn {
        serde_json::from_value(serde_json::json!({
            "chatId": "t", "card": { "kind": "world", "name": "Harrowmere", "description": "" },
            "player": { "name": "Wren" }, "profile": {}, "history": []
        }))
        .unwrap()
    }

    fn msgs(replies: &[&str]) -> Vec<MessageIn> {
        let mut out = vec![MessageIn { id: "intro".into(), role: "narrator".into(), text: "Intro? Intro?".into(), afterword: false, epilogue: false, finale: false, opening: false, nudge: String::new(), cue: Vec::new() }];
        for (i, r) in replies.iter().enumerate() {
            out.push(MessageIn { id: format!("p{i}"), role: "player".into(), text: "I look around.".into(), afterword: false, epilogue: false, finale: false, opening: false, nudge: String::new(), cue: Vec::new() });
            out.push(MessageIn { id: format!("n{i}"), role: "narrator".into(), text: r.to_string(), afterword: false, epilogue: false, finale: false, opening: false, nudge: String::new(), cue: Vec::new() });
        }
        out
    }

    const VARIED: [&str; 5] = [
        "Rain drums on the awning above the stall.\n\nA boy darts past with a basket of eels, and the fishwife shouts after him.\n\nSomewhere a bell rings twice.",
        "\"Three coppers,\" the woman says.\n\nShe wipes her hands on her apron and waits, unimpressed.",
        "Smoke drifts from the chandler's chimney.\n\nInside, candles hang in bundles from the beams, and the air is warm and sweet with tallow. Two apprentices argue over a ledger at the back, voices low.\n\nNobody looks up.",
        "Footsteps behind you. A man in a grey coat keeps his distance, stopping when you stop.",
        "The tide has turned. Boats knock together at the quay as the water drops, and gulls settle on the exposed mud to pick at what it left.",
    ];

    #[test]
    fn a_varied_story_gets_nothing() {
        assert_eq!(line(&story(), &msgs(&VARIED), false), None);
        assert_eq!(line(&story(), &msgs(&VARIED[..3]), false), None, "too few replies to judge");
    }

    #[test]
    fn turns_closing_on_a_question_to_the_player() {
        let mut r = VARIED.to_vec();
        r.push("The stair creaks under your weight.\n\nWhat do you do?");
        r.push("The door is locked. Do you knock, or try the window?");
        assert_eq!(line(&story(), &msgs(&r), false), Some(ENDINGS));
        // A question someone in the story asks is the story.
        r.pop();
        r.push("The guard looks you over. \"Business in Harrowmere?\"");
        assert_eq!(line(&story(), &msgs(&r), false), None);
        // And never two lines close together.
        r.push("Silence. What now?");
        r.push("Nothing moves. Will you wait?");
        assert_eq!(line(&story(), &msgs(&r), true), None);
    }

    #[test]
    fn paragraphs_opening_the_same_way() {
        let r = ["You walk.\n\nYou stop.", "You look.\n\nYou listen.\n\nThe wind rises.", "You wait.\n\nYou sit.", "You stand.\n\nA gull calls."];
        assert_eq!(line(&story(), &msgs(&r), false), Some(OPENINGS));
    }

    /// VARIED with a paragraph added to the first four replies.
    fn with_tail(tail: &str) -> Vec<String> {
        VARIED.iter().enumerate().map(|(i, r)| if i < 4 { format!("{r}\n\n{tail}") } else { r.to_string() }).collect()
    }

    #[test]
    fn the_same_images_turn_after_turn_but_not_names() {
        let r = with_tail("Her eyes glint with mischief.");
        let r: Vec<&str> = r.iter().map(String::as_str).collect();
        assert_eq!(line(&story(), &msgs(&r), false), Some(IMAGES));
        // A place's name coming back is just where the story is.
        let r = with_tail("The Gilded Heron looms ahead.");
        let r: Vec<&str> = r.iter().map(String::as_str).collect();
        assert_eq!(line(&story(), &msgs(&r), false), None);
    }

    #[test]
    fn paragraphs_all_one_size() {
        // Twelve paragraphs of the same length, each opening and worded its own way.
        let replies: Vec<String> = (0..4)
            .map(|i| (0..3).map(|j| 10 + i * 3 + j).map(|k| format!("Pk{k}a pk{k}b pk{k}c pk{k}d pk{k}e pk{k}f.")).collect::<Vec<_>>().join("\n\n"))
            .collect();
        let r: Vec<&str> = replies.iter().map(String::as_str).collect();
        assert_eq!(line(&story(), &msgs(&r), false), Some(RHYTHM));
    }
}
