//! Dialogue. Whatever sits between quotation marks is someone talking, and talk is only ever a
//! claim: a lie, a boast, a plan, a story about last winter. It never changes the world by itself.
//!
//! - The tracker and the Cartographer never see dialogue: Rust replaces it before their prompts
//!   are built, and checks every tracked change's quote against the replaced text, so nothing can
//!   come from inside the quotes. The interpreter sees it replaced too, except the player's own
//!   words when someone present trades (<said>), so "a bowl of stew, what do I owe you" can be a
//!   purchase; even then words alone are only talking or a deal (resolve::DEALS).
//! - Rust reads the player's own dialogue itself: it records what they said, works out who they're
//!   talking to from the names in it, and a turn that's only speech skips the interpreter (unless
//!   someone here trades) and can only be talking.

/// Stands in for each piece of dialogue that was taken out.
pub const SAID: &str = "\"...\"";

/// Splits text into pieces, each marked true when it's dialogue (with its quote marks).
/// Straight "...", curly \u{201C}...\u{201D} and guillemets. Speech running over several
/// paragraphs opens every paragraph without closing it, so a quote left open ends at the line break.
pub fn pieces(text: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut close: Option<&[char]> = None;
    for (i, c) in text.char_indices() {
        match close {
            None => {
                let closer: Option<&[char]> = match c {
                    '"' => Some(&['"', '\u{201D}']),
                    '\u{201C}' => Some(&['\u{201D}', '"']),
                    '\u{201E}' => Some(&['\u{201C}', '\u{201D}', '"']),
                    '\u{AB}' => Some(&['\u{BB}']),
                    _ => None,
                };
                if closer.is_some() {
                    if i > start {
                        out.push((false, &text[start..i]));
                    }
                    start = i;
                    close = closer;
                }
            }
            Some(cl) => {
                if c == '\n' {
                    out.push((true, &text[start..i]));
                    start = i;
                    close = None;
                } else if cl.contains(&c) {
                    let end = i + c.len_utf8();
                    out.push((true, &text[start..end]));
                    start = end;
                    close = None;
                }
            }
        }
    }
    if start < text.len() {
        out.push((close.is_some(), &text[start..]));
    }
    out
}

const MARKS: [char; 6] = ['"', '\u{201C}', '\u{201D}', '\u{201E}', '\u{AB}', '\u{BB}'];

/// What was said, piece by piece, without the quote marks.
pub fn spoken(text: &str) -> Vec<String> {
    pieces(text)
        .into_iter()
        .filter(|(said, _)| *said)
        .map(|(_, p)| p.trim_matches(|c: char| MARKS.contains(&c) || c.is_whitespace()).to_string())
        .filter(|p| !p.is_empty() && p != "...")
        .collect()
}

/// The text with every piece of dialogue replaced by "...".
pub fn without(text: &str) -> String {
    pieces(text).into_iter().map(|(said, p)| if said { SAID } else { p }).collect()
}

/// True when the player is talking to the storyteller about the game, not playing: the message
/// starts with an OOC mark, or is wrapped in double brackets. Rust reads the mark itself (no AI
/// guesses it), so a character giving up or changing plans is never mistaken for it.
pub fn is_ooc(text: &str) -> bool {
    let t = text.trim();
    let lower = t.to_lowercase();
    let opens = lower.trim_start_matches(['(', '[', '{', ' ']);
    let ooc_mark = opens.starts_with("ooc") && !opens[3..].starts_with(|c: char| c.is_alphanumeric());
    ooc_mark || (t.starts_with("((") && t.ends_with("))")) || (t.starts_with("[[") && t.ends_with("]]"))
}

/// True when the text has any dialogue in it.
pub fn has_speech(text: &str) -> bool {
    pieces(text).iter().any(|(said, _)| *said)
}

/// Only attribution outside the quotation can make this a private exchange.
/// A character saying "never whisper" is not an instruction to the game.
pub fn private_exchange(text: &str) -> bool {
    static PRIVATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        // "Only to find the door locked" is no confidence, "only to Oda" is.
        regex::Regex::new(r"(?i)\b(?:whisper(?:s|ed|ing)?|confid(?:e|es|ed|ing)|privately|in private|in confidence|only to (?:you|me|him|her|them|us|the|(?-i:\p{Lu})\p{L}*)|out of earshot|into [^.!?\n]{1,60}['’]s ear)\b").unwrap());
    // Rain and silk whisper all the time in prose, and nobody is keeping a secret.
    static SCENERY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"(?i)\b(?:wind|breeze|rain|snow|sleet|leaves|branches|trees|pines|grass|reeds|waves|water|tide|surf|sea|river|sand|silk|fabric|cloth|curtains?|pages|paper|embers|flames|fire|skirts?|robes?|cloaks?)\s+(?:\p{L}+ly\s+)?whisper(?:s|ed|ing)?\b").unwrap());
    PRIVATE.is_match(text) && pieces(text).iter().any(|(quoted, part)| !quoted && PRIVATE.is_match(&SCENERY.replace_all(part, "")))
}

/// Said to someone in particular ("I tell Oda", "she says to Pell") rather than to the player or
/// to the whole company. Call with the words around a line, never with the line itself.
pub fn told_someone(around: &str) -> bool {
    static TOLD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"(?i)\b(?:tell|tells|told|telling|(?:say|says|said|saying|mutters?|muttered|murmurs?|murmured|speaks?|spoke) to)\s+((?:the|an?)\s+)?([\p{L}'’-]+)").unwrap());
    const ALL: [&str; 22] = ["you", "me", "us", "myself", "everyone", "everybody", "anyone", "all", "if", "whether", "that", "by", "from", "how", "what", "which", "who", "where", "when", "no", "more", "it"];
    const COMPANY: [&str; 25] = ["table", "room", "group", "crowd", "company", "party", "others", "house", "hall", "tavern", "bar", "crew", "whole", "entire", "assembled", "truth", "story", "tale", "time", "rest", "difference", "news", "lie", "joke", "different"];
    TOLD.captures_iter(around).any(|c| {
        let word = c[2].to_lowercase();
        !(if c.get(1).is_some() { &COMPANY[..] } else { &ALL[..] }).contains(&word.as_str())
    })
}

/// Happening where the people here can't see or hear it.
pub fn offscreen(around: &str) -> bool {
    static AWAY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"(?i)\b(?:offscreen|off-screen|across town|elsewhere|out of sight|unbeknownst|secretly)\b").unwrap());
    AWAY.is_match(around)
}

/// True when `line` repeats something from `told`: "Violet, got it" gives away what one person
/// was just told as surely as the telling did.
pub fn echoes(told: &str, line: &str) -> bool {
    const PLAIN: [&str; 43] = [
        "that", "this", "with", "have", "what", "your", "will", "know", "there", "here", "from", "they", "them", "then", "than", "when", "where", "about", "just", "like", "want", "need", "think",
        "tell", "come", "going", "good", "well", "been", "were", "some", "would", "could", "should", "right", "time", "back", "look", "make", "take", "into", "over", "never",
    ];
    let known: std::collections::HashSet<String> =
        spoken(told).iter().flat_map(|s| words(s)).filter(|w| w.chars().count() >= 4 && !PLAIN.contains(&w.as_str())).collect();
    !known.is_empty() && spoken(line).iter().flat_map(|s| words(s)).any(|w| known.contains(&w))
}

/// Only what is outside the quotation marks.
pub fn around(text: &str) -> String {
    pieces(text).into_iter().map(|(said, p)| if said { "“…”" } else { p }).collect()
}

/// A spoken question can mention a bystander without addressing them. When
/// attribution fails, don't search everyone's memories for a plausible answer.
pub fn dialogue_question(text: &str) -> bool {
    let t = text.trim_start();
    (t.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("I ask ")) ||
        (t.contains('?') && pieces(t).iter().any(|(said,part)| *said && part.contains('?'))))
        && !is_ooc(t)
}

/// Words that only frame a line of dialogue ("I tell him quietly", "she says") and don't make an
/// action of their own.
const FRAMING: &[&str] = &[
    "everyone", "everybody", "both", "all", "privately", "only", "confide", "into", "ear",
    "i", "me", "my", "myself", "m", "ll", "d", "s", "re", "ve", "we", "us", "our", "you", "your", "he", "him", "his", "she", "her", "they", "them",
    "their", "it", "its", "to", "at", "toward", "towards", "the", "a", "an", "and", "then", "but", "so", "as", "with", "in", "on", "under", "out",
    "back", "up", "over", "again", "just", "simply", "also", "too", "still", "once", "more", "voice", "low", "tone", "breath", "quietly", "softly",
    "loudly", "calmly", "coldly", "firmly", "gently", "slowly", "finally", "sweetly", "flatly", "dryly", "sharply", "warmly", "say", "says", "said",
    "saying", "ask", "asks", "asked", "tell", "tells", "told", "reply", "replies", "replied", "answer", "answers", "answered", "whisper",
    "whispers", "whispered", "shout", "shouts", "shouted", "yell", "yells", "yelled", "call", "calls", "called", "mutter", "mutters", "muttered",
    "murmur", "murmurs", "murmured", "add", "adds", "added", "continue", "continues", "respond", "responds", "growl", "growls", "snap", "snaps",
    "sigh", "sighs", "laugh", "laughs", "chuckle", "chuckles", "scoff", "scoffs", "smile", "smiles", "grin", "grins", "nod", "nods", "shrug",
    "shrugs", "speak", "speaks", "greet", "greets", "insist", "insists", "plead", "pleads", "beg", "begs", "lie", "lies", "warn", "warns", "promise",
    "promises", "offer", "offers", "try", "tries", "go", "goes",
];

/// True when a turn is nothing but dialogue: there's speech, and every word outside the quotes
/// only frames it or names someone present ("I tell Oda quietly"). Such a turn can only be talk.
pub fn only_speech(text: &str, names: &[&str]) -> bool {
    if !has_speech(text) {
        return false;
    }
    let names: Vec<String> = names.iter().flat_map(|n| words(n)).collect();
    pieces(text)
        .into_iter()
        .filter(|(said, _)| !*said)
        .flat_map(|(_, p)| words(p))
        .all(|w| FRAMING.contains(&w.as_str()) || names.contains(&w))
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogue_is_found_and_taken_out() {
        let t = "Oda sighs. \"Page with the blue ribbon.\" She slides the ledger over. \u{201C}Keep the candle too,\u{201D} she says.";
        assert_eq!(without(t), "Oda sighs. \"...\" She slides the ledger over. \"...\" she says.");
        // Speech over two paragraphs only closes at the end; each paragraph's quote ends at the break.
        let t = "\"The ships went down on calm nights.\n\"All three of them.\" He drinks.";
        assert_eq!(without(t), "\"...\"\n\"...\" He drinks.");
        assert_eq!(without("No dialogue at all."), "No dialogue at all.");
        // Apostrophes aren't quote marks.
        assert_eq!(without("Pell's knife isn't drawn."), "Pell's knife isn't drawn.");
    }

    #[test]
    fn a_turn_of_only_speech_is_told_apart_from_one_that_does_something() {
        let names = ["Oda", "Watchman Pell"];
        assert!(only_speech("\"Get out of my way, or I'll put you through that wall.\"", &names));
        assert!(only_speech("\"Let's go,\" I tell Oda quietly.", &names));
        assert!(only_speech("I whisper to Pell, \"Meet me in the alley.\"", &names));
        assert!(!only_speech("I punch Pell. \"Die!\"", &names));
        assert!(!only_speech("\"Fine,\" I say, and walk out the door.", &names));
        assert!(!only_speech("I head for the door.", &names), "no speech at all");
    }

    #[test]
    fn only_real_confidences_are_private() {
        for text in ["I whisper to Oda, “Copper.”", "“Copper,” Oda says, only to Pell.", "Oda leans in and whispers. “Copper.”", "“Copper,” she breathes into Pell's ear."] {
            assert!(private_exchange(text), "{text}");
        }
        for text in ["Rain whispers against the glass. “Another round?”", "You hurry back, only to find the door locked.", "“Never whisper in my tavern,” Oda says.", "Her silk robes softly whisper as she turns."] {
            assert!(!private_exchange(text), "{text}");
        }
    }

    #[test]
    fn a_line_to_one_person_is_told_from_a_line_to_all() {
        for text in ["I tell Oda, ", " she says to Pell.", "Oda tells the smith ", "Pell told him ", "I tell them "] {
            assert!(told_someone(text), "{text}");
        }
        for text in ["Brenna tells the whole table ", "I tell everyone, ", " she tells you.", " he says to the room.", "I ask Oda, ", "You can't tell if she heard.", "He tells the truth."] {
            assert!(!told_someone(text), "{text}");
        }
        assert!(echoes("I tell Pell, “The sign is violet.”", "“Violet it is,” Pell says."));
        assert!(!echoes("I tell Pell, “The sign is violet.”", "“Another ale?” Oda asks."));
    }

    #[test]
    fn what_was_said_comes_out_clean() {
        assert_eq!(spoken("\"Evening, Oda.\" I sit. \u{201C}Quiet night?\u{201D}"), ["Evening, Oda.", "Quiet night?"]);
        assert!(spoken("No words.").is_empty());
    }
}
