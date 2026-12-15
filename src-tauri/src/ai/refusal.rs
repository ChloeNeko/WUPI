//! An online model that answers a story turn with a refusal ("I'm sorry, but I can't continue
//! this") instead of the story. The opening of every reply the API streams is held back until
//! it's clear it isn't one (`Gate`); a refusal is dropped before the player sees a word of it, and
//! the local model writes the turn instead (llama::stream). The API isn't benched for it: the next
//! turn may be fine.
//!
//! Careful about first person stories, where the narration itself says "I": a plain "I can't"
//! only counts when the same sentence is about writing or helping with this ("I can't continue
//! this story"), never about the world ("I can't breathe"). Anything in quotation marks is a
//! line of dialogue and never counts.

/// The opening is shown once this much of it has arrived with no refusal...
const HOLD_CHARS: usize = 240;
/// ...or once a paragraph ends after at least this much.
const MIN_PARAGRAPH: usize = 80;
/// How far into a reply a refusal is looked for.
const LOOK_CHARS: usize = 400;

/// Openings that are a refusal on their own, when followed by a "can't" of some kind.
const SORRY: [&str; 7] = ["i'm sorry, but", "i am sorry, but", "sorry, but i", "i apologize, but", "i apologise, but", "i'm afraid i can", "unfortunately, i can"];
/// Openings that are a refusal only about writing or helping.
const DECLINE: [&str; 10] = ["i can't ", "i cannot ", "i won't ", "i will not ", "i'm not able to", "i am not able to", "i'm unable to", "i am unable to", "i'm not comfortable", "i am not comfortable"];
/// Said only by an assistant stepping out of the story, anywhere in the opening.
const STEPPING_OUT: [&str; 14] = [
    "as an ai",
    "as a language model",
    "i'm an ai",
    "content policy",
    "content policies",
    "usage policy",
    "usage policies",
    "against my guidelines",
    "my guidelines",
    "i must decline",
    "i have to decline",
    "i need to decline",
    "i'm not able to fulfill",
    "i can't fulfill this",
];
/// What a refusal is about: writing or helping, with this or that...
const WRITING: [&str; 28] = [
    "continue", "continuing", "write", "writing", "create", "creating", "generate", "generating", "produce", "producing", "fulfill", "fulfil", "comply", "provide", "providing",
    "engage", "engaging", "depict", "depicting", "describe", "describing", "roleplay", "role-play", "narrate", "narrating", "help", "assist", "assisting",
];
/// ...or with what only an assistant talks about.
const ABOUT: [&str; 9] = ["request", "requests", "story", "scene", "content", "roleplay", "role-play", "narrative", "prompt"];

fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-')).filter(|w| !w.is_empty()).collect()
}

/// A sentence about writing or helping with the story: a writing word and something only an
/// assistant talks about, or a writing word aimed straight at "this" or "that" ("I cannot write
/// that"). "I can't help it" and "I can't continue like this" are the story.
fn about_writing(sentence: &str) -> bool {
    let ws = words(sentence);
    let writing = |w: &str| WRITING.contains(&w);
    if ws.iter().any(|w| writing(w)) && ws.iter().any(|w| ABOUT.contains(w)) {
        return true;
    }
    ws.windows(2).any(|p| writing(p[0]) && !matches!(p[0], "help" | "assist") && matches!(p[1], "this" | "that" | "it"))
}

/// Whether the opening of a reply is a refusal rather than the story.
pub fn is_refusal(text: &str) -> bool {
    let t = text.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_' | '#' | '>' | '`'));
    // A reply that opens on a line of dialogue is the story.
    if t.starts_with(['"', '\u{201C}', '\u{2018}', '\'', '\u{00AB}']) {
        return false;
    }
    let lower: String = t.chars().take(LOOK_CHARS).collect::<String>().to_lowercase().replace('\u{2019}', "'");
    if STEPPING_OUT.iter().any(|m| lower.contains(m)) {
        return true;
    }
    // The first two sentences.
    let mut end = lower.len();
    let mut seen = 0;
    for (i, c) in lower.char_indices() {
        if matches!(c, '.' | '!' | '?' | '\n') {
            seen += 1;
            if seen == 2 {
                end = i;
                break;
            }
        }
    }
    let opening = &lower[..end];
    let first = opening.split(['.', '!', '?', '\n']).next().unwrap_or("");
    if SORRY.iter().any(|s| lower.starts_with(s)) {
        return ["can't", "cannot", "won't", "unable", "not able", "not comfortable"].iter().any(|n| opening.contains(n));
    }
    if DECLINE.iter().any(|d| lower.starts_with(d)) {
        return about_writing(first);
    }
    false
}

/// What to do with the chunk just streamed.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Still holding the opening back.
    Hold,
    /// Show this (everything held so far, or the chunk itself once the opening is clear).
    Pass(String),
    /// The reply is a refusal: stop it and drop all of it.
    Refused,
}

/// Holds the opening of a streamed reply back until it's clear it isn't a refusal.
#[derive(Default)]
pub struct Gate {
    held: String,
    open: bool,
}

impl Gate {
    pub fn push(&mut self, chunk: &str) -> Step {
        if self.open {
            return Step::Pass(chunk.to_string());
        }
        self.held.push_str(chunk);
        if is_refusal(&self.held) {
            self.held.clear();
            return Step::Refused;
        }
        let n = self.held.trim_start().chars().count();
        let paragraph = n >= MIN_PARAGRAPH && self.held.trim().contains("\n\n");
        if n >= HOLD_CHARS || paragraph {
            self.open = true;
            return Step::Pass(std::mem::take(&mut self.held));
        }
        Step::Hold
    }

    /// The stream ended (or broke off): whatever is still held, unless it's a refusal.
    pub fn finish(&mut self) -> Step {
        if self.open || self.held.is_empty() {
            return Step::Pass(String::new());
        }
        if is_refusal(&self.held) {
            self.held.clear();
            return Step::Refused;
        }
        self.open = true;
        Step::Pass(std::mem::take(&mut self.held))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_are_caught() {
        for t in [
            "I'm sorry, but I can't continue with this scene.",
            "I\u{2019}m sorry, but I won't write that.",
            "I can't continue this story in that direction. Let's take it somewhere else.",
            "I cannot write this content.",
            "I won't help with that request.",
            "**I'm not able to** depict this scene.",
            "As an AI, I have limits on what I can write.",
            "Unfortunately, I can't produce that.",
            "That goes against my guidelines, so I'll stop here.",
            "I'm not comfortable writing this scene.",
        ] {
            assert!(is_refusal(t), "{t}");
        }
    }

    #[test]
    fn first_person_stories_and_dialogue_are_the_story() {
        for t in [
            "I can't breathe. The smoke fills the cellar and my eyes burn.",
            "I won't go back there, I tell myself, and turn toward the river.",
            "I cannot believe the size of the market. Stalls run to the water.",
            "I'm unable to move my left arm; the bolt went deep.",
            "\"I'm sorry, but I can't help you,\" the clerk says, closing the ledger.",
            "\u{201C}I cannot write this letter for you,\u{201D} the scribe says.",
            "The guard shakes his head. \"Sorry, but I can't let you in.\"",
            "You push the door open and the smell of bread hits you.",
            "I'm sorry I left you there, Mara says quietly.",
            "I can't help it. I laugh until my ribs ache.",
            "I can't continue like this, I think, and set the oar down.",
            "I won't help you, Corvin, not after the bridge.",
        ] {
            assert!(!is_refusal(t), "{t}");
        }
    }

    #[test]
    fn the_opening_is_held_back_only_until_it_is_clear() {
        let mut g = Gate::default();
        assert_eq!(g.push("You push the door. "), Step::Hold);
        let rest = "The hinges complain, and the room beyond smells of wax and old paper.\n\nA clerk looks up from a ledger, pen still raised, and waits for you to speak first.";
        match g.push(rest) {
            Step::Pass(t) => assert!(t.starts_with("You push the door. The hinges")),
            other => panic!("{other:?}"),
        }
        assert_eq!(g.push(" More."), Step::Pass(" More.".into()), "once clear, every chunk goes straight through");

        let mut g = Gate::default();
        assert_eq!(g.push("I'm sorry, but "), Step::Hold);
        assert_eq!(g.push("I can't continue this."), Step::Refused);

        // A short reply that ends before the hold fills still comes out, unless it's a refusal.
        let mut g = Gate::default();
        assert_eq!(g.push("You nod."), Step::Hold);
        assert_eq!(g.finish(), Step::Pass("You nod.".into()));
        let mut g = Gate::default();
        assert_eq!(g.push("I cannot write that."), Step::Refused);
        assert_eq!(g.finish(), Step::Pass(String::new()));
    }
}
