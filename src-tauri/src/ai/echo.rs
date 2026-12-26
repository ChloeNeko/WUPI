//! Guards the start of live prose: a reply that opens by telling the player's own turn back to
//! them ("You turn to her. “Same as ever,” you say.") starts after that instead. Two readings,
//! and either is enough:
//! - a line the player just spoke, spoken again by the player's character: everything up to it
//!   had already happened when the player sent the turn;
//! - a paragraph that repeats the player's action on the same thing.
//!
//! Only sentences about the player's character are ever taken out. The first one that is about
//! anyone or anything else, that the player's senses bring, or that says how something went,
//! ends the guard, and everything from there is shown. Never edits saved messages or speaker
//! parts, and never leaves a reply empty.
use crate::world::{speech, words};
use regex::Regex;
use std::sync::LazyLock;

/// The most of an opening ever held back, in bytes.
const MAX: usize = 2048;

/// Words that say how something went, or that something else happened.
const TELLS: [&str; 18] = [
    "but", "however", "instead", "fails", "fail", "though", "suddenly", "revealing", "reveals", "pain", "blood", "injury", "cant", "cannot", "never", "doesnt", "wont", "despite",
];
/// What the player's senses bring is news, however it's told.
const SENSES: [&str; 18] = [
    "hear", "feel", "see", "notice", "find", "sense", "realize", "watch", "spot", "catch", "smell", "glimpse", "recognize", "remember", "know", "wake", "learn", "discover",
];
/// Where the player's character is and what they hold or suffer: told of them without the player
/// having said it, that's something the story did, and everything after it stands on it.
const CHANGES: [&str; 46] = [
    "enter", "leave", "arrive", "reach", "cross", "climb", "descend", "walk", "step", "run", "follow", "return", "head", "drive", "ride", "sit", "stand", "rise", "fall", "collapse", "stagger",
    "stumble", "faint", "die", "kill", "lose", "win", "gain", "receive", "take", "grab", "give", "hand", "pay", "buy", "sell", "steal", "drop", "break", "open", "close", "unlock", "draw", "drink", "eat", "bleed",
];
/// Someone else doing something in the same sentence: "you say as she draws a knife".
static ANOTHER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:(?:as|while|because|before|until|when|where)\s+(?:she|he|they|it|the|an?|her|his|their|\p{Lu}\p{Ll}+)|(?:and|then|so)\s+(?:she|he|they|\p{Lu}\p{Ll}+))\b").unwrap());
/// The same, once the player has said their part: a clause of its own counts too.
static CLAUSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[;:,]\s+(?:she|he|they|\p{Lu}\p{Ll}+)\s").unwrap());
static SAYS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:sa(?:y|ys|id)|asks?|asked|tells?|told|repl(?:y|ies|ied)|whispers?|murmurs?|mutters?|adds?|answers?|echo(?:es|ed)?|repeats?|calls?|shouts?|breathes?|purrs?|laughs?)\b").unwrap()
});

fn normal(text: &str) -> String {
    words::normalize(text).replace('\'', "")
}

fn action(text: &str) -> Vec<&str> {
    text.split_whitespace()
        .filter(|w| !matches!(*w, "a" | "an" | "the") && !w.ends_with("ly"))
        .map(|w| match w {
            "your" => "my",
            _ => w,
        })
        .collect()
}

fn quoted_again(input: &[String], reply: &str) -> bool {
    let normalized = normal(reply);
    let words = normalized.split_whitespace().collect::<Vec<_>>();
    words.len() >= 5
        && input.iter().any(|s| {
            let mut source = s.split_whitespace().peekable();
            let mut matched = 0;
            for &word in &words {
                if source.peek() == Some(&word) {
                    matched += 1;
                    source.next();
                } else if source.clone().nth(1) == Some(word) {
                    matched += 1;
                    source.nth(1);
                }
            }
            matched * 10 >= words.len().max(s.split_whitespace().count()) * 9
        })
}

/// Where the sentence that starts here ends, or None while more of it may come. A line of speech
/// that closes on a full stop ends one too, unless its sentence goes on ("“Ready?” you ask.").
fn sentence(text: &str, last: bool) -> Option<usize> {
    let stop = |c: char| matches!(c, '.' | '!' | '?' | '…');
    let mut quoted = false;
    let mut before = ' ';
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        if c == '\n' {
            return Some(i);
        }
        let closes = quoted && matches!(c, '"' | '”');
        if closes || (!quoted && stop(c)) {
            let rest = &text[end..];
            let next = rest.trim_start_matches([' ', '\t']).chars().next();
            match next {
                None => return last.then_some(end),
                Some('\n') => return Some(end),
                Some(n) if closes => {
                    if stop(before) && (n.is_uppercase() || matches!(n, '"' | '“')) {
                        return Some(end);
                    }
                }
                Some(_) => {
                    if rest.starts_with([' ', '\t']) {
                        return Some(end);
                    }
                }
            }
        }
        if closes {
            quoted = false;
        } else if !quoted && matches!(c, '"' | '“') {
            quoted = true;
        }
        before = c;
    }
    last.then_some(text.len())
}

struct Turn {
    actor: String,
    /// What the player did, when the turn says it plainly enough to be compared.
    body: Option<String>,
    quotes: Vec<String>,
    /// Everything they said, in one run of words: a reply cuts it up as it likes.
    said: Vec<String>,
    /// Every word of the turn.
    whole: String,
}

impl Turn {
    fn new(text: &str, perspective: &str, player: &str) -> Option<Self> {
        let actor = match perspective {
            "first" => "i".into(),
            "third" => player.trim().to_lowercase(),
            _ => "you".into(),
        };
        if actor.is_empty() || actor.len() > 64 || speech::is_ooc(text) {
            return None;
        }
        let body = normal(&speech::without(text));
        let plain = body.contains(" i ")
            && action(&body).len() >= 3
            && !body.split_whitespace().any(|w| matches!(w, "if" | "unless" | "might" | "could" | "would" | "dont" | "didnt" | "cannot" | "cant" | "never"));
        let quotes: Vec<String> = speech::spoken(text).iter().map(|q| normal(q)).collect();
        let said: Vec<String> = quotes.iter().flat_map(|q| q.split_whitespace()).map(String::from).collect();
        (plain || !said.is_empty()).then_some(Self { actor, body: plain.then_some(body), quotes, said, whole: normal(text) })
    }

    /// Whether these words are the player's own again, whole or in part, give or take a mended
    /// word. `partly`: the line is still being written, so it only has to be on its way there.
    fn spoke(&self, line: &str, partly: bool) -> bool {
        let line = normal(line);
        let line: Vec<&str> = line.split_whitespace().collect();
        if line.is_empty() {
            return partly;
        }
        if !partly && line.len() < 3 {
            return self.quotes.iter().any(|q| q.split_whitespace().eq(line.iter().copied()));
        }
        // The longest run of words both share, in order.
        let mut row = vec![0usize; self.said.len() + 1];
        for w in &line {
            let mut diagonal = 0;
            for (j, s) in self.said.iter().enumerate() {
                let above = row[j + 1];
                row[j + 1] = if s == w { diagonal + 1 } else { above.max(row[j]) };
                diagonal = above;
            }
        }
        let shared = row[self.said.len()];
        if partly { line.len() < 4 || shared * 2 >= line.len() } else { shared * 4 >= line.len() * 3 }
    }

    /// The words the player's character goes by as the narration's subject, and what's theirs.
    fn named(&self) -> (&str, String) {
        match self.actor.as_str() {
            "you" => ("you", "your".into()),
            "i" => ("i", "my".into()),
            name => {
                let first = name.split_whitespace().next().unwrap_or(name);
                (first, format!("{first}s"))
            }
        }
    }

    /// Whether a sentence (its speech taken out) only tells what the player's character does.
    fn theirs(&self, outside: &str) -> bool {
        let plain = normal(outside);
        let w: Vec<&str> = plain.split_whitespace().collect();
        let (me, my) = self.named();
        let mine = |x: &str| x == me || x == my;
        let Some(&first) = w.first() else { return false };
        let second = w.get(1).copied().unwrap_or("");
        let leads = match first {
            f if mine(f) => true,
            f if f.ends_with("ly") || f.ends_with("ing") || matches!(f, "with" | "without" | "then" | "and" | "still") => w.contains(&me),
            // "A laugh escapes you."
            "a" | "an" => w.iter().any(|x| matches!(*x, "escapes" | "escape" | "leaves" | "slips")) && w.iter().any(|x| mine(x)),
            "the" | "this" | "that" => matches!(second, "contact" | "movement" | "motion" | "gesture" | "touch" | "words" | "word" | "sound" | "laugh" | "question"),
            // What was just named, described: "It's a rare sound."
            "its" => second == "a" || second == "an",
            "it" | "they" => matches!(second, "is" | "are"),
            _ => false,
        };
        let sensed = w.iter().enumerate().any(|(i, x)| {
            *x == me && !(i > 0 && w[i - 1] == "do") && w[i + 1..].iter().find(|v| !v.ends_with("ly")).is_some_and(|v| SENSES.iter().any(|s| v.strip_suffix('s').unwrap_or(v) == *s || v == s))
        });
        leads && !sensed && !w.iter().any(|x| TELLS.contains(x)) && !ANOTHER.is_match(outside) && !outside.contains(['[', ']'])
    }

    /// Whether a sentence moves the player's character, or changes what they have or how they are,
    /// in a way the player's turn never said: "You step into the street."
    fn changes(&self, outside: &str) -> bool {
        let plain = normal(outside);
        let w: Vec<&str> = plain.split_whitespace().collect();
        let (me, _) = self.named();
        w.iter().enumerate().any(|(i, x)| {
            let verb = CHANGES.iter().find(|c| x == *c || x.strip_suffix('s') == Some(**c) || x.strip_suffix("es") == Some(**c));
            // "your hand", "her head" are no deeds.
            let deed = i > 0 && !matches!(w[i - 1], "your" | "my" | "her" | "his" | "their" | "the" | "a" | "an" | "other" | "one" | "free" | "to") && w[..i].contains(&me);
            deed && verb.is_some_and(|v| !words::mentions(&self.whole, v))
        })
    }

    /// Whether a sentence still being written can turn out to be one of those.
    fn may_be(&self, text: &str) -> bool {
        if text.starts_with(['"', '“']) {
            let said = text.trim_start_matches(['"', '“']);
            return match said.find(['"', '”', '\n']) {
                // "“I wonder,” you begin, “who...”": the first words of a line may stand alone.
                Some(end) => self.spoke(&said[..end], said[..end].split_whitespace().count() < 3),
                None => self.spoke(said.rsplit_once(char::is_whitespace).map_or("", |s| s.0), true),
            };
        }
        // Its first word, once it's whole.
        let Some((first, rest)) = text.split_once(char::is_whitespace) else { return text.len() < 24 };
        let first = normal(first);
        let first = first.trim();
        let (me, my) = self.named();
        if first == me || first == my || first.ends_with("ly") || first.ends_with("ing") {
            return true;
        }
        match first {
            "with" | "without" | "then" | "and" | "still" | "a" | "an" | "its" => true,
            "the" | "this" | "that" | "it" | "they" => !rest.contains(char::is_whitespace) || self.theirs(&format!("{first} {}", rest.split_whitespace().next().unwrap_or(""))),
            _ => false,
        }
    }

    /// How much of the start of a reply only tells the player's turn again: 0 for none, None
    /// while there's too little of it to say.
    fn retold(&self, text: &str, last: bool) -> Option<usize> {
        let (mut cut, mut at, mut line_start, mut paragraphs) = (0, 0, true, 0);
        // Whether the paragraph it's in has already had the player's words.
        let mut heard = false;
        loop {
            let rest = &text[at..];
            let gap = rest.len() - rest.trim_start_matches([' ', '\t', '*', '_', '\r', '\n']).len();
            if rest[..gap].contains('\n') {
                (line_start, heard) = (true, false);
            }
            at += gap;
            let rest = &text[at..];
            if rest.is_empty() {
                return (last || at > MAX).then_some(cut);
            }
            if at > MAX {
                return Some(cut);
            }
            if line_start {
                line_start = false;
                let (line, whole) = rest.split_once('\n').map_or((rest, last), |(l, _)| (l, true));
                if paragraphs < 2 && line.len() <= MAX && self.possible(line) {
                    if !whole {
                        return None;
                    }
                    if self.replay(line) {
                        paragraphs += 1;
                        at += line.len();
                        cut = at;
                        continue;
                    }
                }
            }
            if self.said.is_empty() {
                return Some(cut);
            }
            let Some(end) = sentence(rest, last) else {
                return if rest.len() <= MAX && self.may_be(rest) { None } else { Some(cut) };
            };
            let whole = &rest[..end];
            let quotes = speech::spoken(whole);
            let outside: String = speech::pieces(whole).into_iter().filter(|p| !p.0).map(|p| p.1).collect();
            // One line said in two halves is read as one.
            if !quotes.iter().all(|q| self.spoke(q, false)) && !(quotes.len() > 1 && self.spoke(&quotes.join(" "), false)) {
                return Some(cut);
            }
            let bare = !outside.contains(char::is_alphanumeric);
            if bare {
                // Their words with nobody's name to them. Whoever comes next may be the one saying
                // them: "“We leave now?” Oda repeats."
                if quotes.is_empty() || (!heard && quotes.iter().all(|q| q.split_whitespace().count() < 4)) {
                    return Some(cut);
                }
                let next = rest[end..].split('\n').next().unwrap_or("").trim_start();
                let open = !last && !rest[end..].contains('\n');
                if next.is_empty() && open {
                    return None;
                }
                if !next.is_empty() && !next.starts_with(['"', '“']) {
                    let Some(n) = sentence(next, last || !open) else { return None };
                    if !self.theirs(&next[..n]) && SAYS.is_match(&next[..n]) {
                        return Some(cut);
                    }
                }
            } else if !self.theirs(&outside) || self.changes(&outside) || ((heard || !quotes.is_empty()) && CLAUSE.is_match(&outside)) {
                return Some(cut);
            }
            at += end;
            if !quotes.is_empty() {
                heard = true;
            }
            // What the player's character is made to do after their words was never theirs to
            // begin with. Before them, it's only a retelling once the words come.
            if heard {
                cut = at;
            }
        }
    }

    /// How many of the reply's first words have to be the player's own, and whether they are.
    fn same_deed(&self, used: &[&str]) -> Option<bool> {
        let n = if used.get(1).is_some_and(|w| matches!(*w, "my" | "her" | "his" | "their" | "our" | "to" | "at" | "in" | "on" | "with")) { 3 } else { 2 };
        let original = action(self.body.as_deref()?);
        (used.len() >= n).then(|| original.windows(n + 1).any(|p| p[0] == "i" && p[1..] == used[..n]))
    }

    /// The action words that follow the player's name, the verb as "I" has it.
    fn deed<'a>(&self, plain: &'a str) -> Vec<&'a str> {
        let mut used = action(plain);
        if let Some(verb) = used.first_mut()
            && self.actor != "you"
            && self.actor != "i"
            && let Some(root) = verb.strip_suffix('s')
        {
            *verb = root
        }
        used
    }

    /// Stops the wait for a paragraph as soon as its opening words rule a retold action out.
    fn possible(&self, raw: &str) -> bool {
        let Some(body) = &self.body else { return false };
        let opening = raw.trim_start_matches([' ', '\t', '*', '_', '\r', '\n']);
        let head = opening[..opening.floor_char_boundary(160)].to_lowercase();
        if head.len() <= self.actor.len() {
            return self.actor.starts_with(&head);
        }
        let Some(rest) = head.strip_prefix(&self.actor).filter(|r| r.starts_with(char::is_whitespace)) else { return false };
        // The last word may not be whole yet.
        let known = rest.rsplit_once(char::is_whitespace).map_or("", |s| s.0);
        if known.contains(['"', '“']) {
            return true;
        }
        let plain = normal(known);
        let used = self.deed(&plain);
        match self.same_deed(&used) {
            Some(same) => same,
            None => used.first().is_none_or(|verb| body.contains(verb)),
        }
    }

    fn replay(&self, raw: &str) -> bool {
        let Some(rest) = raw.trim_start_matches([' ', '\t', '*', '_']).get(self.actor.len()..) else { return false };
        let unspoken = speech::without(rest);
        let plain = normal(&unspoken);
        let Some(body) = &self.body else { return false };
        let original = action(body);
        let used = self.deed(&plain);
        if self.same_deed(&used) != Some(true) || SENSES.contains(&used[0]) || matches!(used[0], "try" | "can" | "cannot" | "are" | "have") {
            return false;
        }
        if raw.contains(['[', ']', ';', '—'])
            || plain.split_whitespace().any(|w| TELLS.contains(&w) || matches!(w, "before" | "until" | "when" | "only"))
        {
            return false;
        }
        let quotes = speech::spoken(raw);
        if !quotes.iter().all(|q| quoted_again(&self.quotes, q)) {
            return false;
        }
        // A new speaker or independent event in this paragraph must survive.
        for sentence in unspoken.split(['.', '!', '?']).skip(1) {
            let lead = sentence.trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
            if !lead.is_empty() && !lead.starts_with(&self.actor) && !(self.actor == "i" && lead.starts_with("my ")) {
                return false;
            }
        }
        if !quotes.is_empty() {
            return plain
                .split_whitespace()
                .any(|w| matches!(w, "say" | "ask" | "tell" | "reply" | "whisper" | "murmur" | "add" | "answer" | "mutter" | "call" | "shout"));
        }
        if original.windows(used.len() + 1).any(|p| p[0] == "i" && p[1..] == used) {
            return true;
        }
        let common = used
            .iter()
            .copied()
            .filter(|w| w.len() >= 4 && !matches!(*w, "with" | "from" | "their" | "into" | "this" | "that" | "them") && original.contains(w))
            .collect::<std::collections::HashSet<_>>();
        common.len() >= 5 && raw.matches(". ").count() >= 2
    }
}

/// Holds the start of a reply back while it may be the player's turn again, and lets the rest go.
#[derive(Default)]
pub(super) struct Opening {
    turn: Option<Turn>,
    held: String,
    done: bool,
}

impl Opening {
    pub fn new(text: &str, perspective: &str, player: &str) -> Self {
        Self { turn: Turn::new(text, perspective, player), ..Self::default() }
    }

    pub fn reset(&mut self) {
        self.held.clear();
        self.done = false;
    }

    pub fn push(&mut self, chunk: String, last: bool) -> String {
        let Some(turn) = &self.turn else { return chunk };
        if self.done {
            return chunk;
        }
        self.held.push_str(&chunk);
        let Some(cut) = turn.retold(&self.held, last) else { return String::new() };
        self.done = true;
        let held = std::mem::take(&mut self.held);
        let rest = held[cut..].trim_start();
        // A reply that was nothing else is still the only one there is.
        if cut == 0 || rest.is_empty() { held } else { rest.to_string() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(player: &str, raw: &str, expected: &str) {
        let mut guard = Opening::new(player, "second", "Kai");
        for split in raw.char_indices().map(|(n, _)| n).chain([raw.len()]) {
            guard.reset();
            let mut out = guard.push(raw[..split].into(), false);
            out += &guard.push(raw[split..].into(), false);
            out += &guard.push(String::new(), true);
            assert_eq!(out, expected, "split {split}");
        }
        guard.reset();
        let mut out = String::new();
        for c in raw.chars() {
            out += &guard.push(c.to_string(), false)
        }
        out += &guard.push(String::new(), true);
        assert_eq!(out, expected);
    }
    #[test]
    fn skips_two_replayed_actions_and_a_nearly_verbatim_quote() {
        let input = "I carefully lift my lantern, wiping a layer of harbor soot from its glass. I tap the railing and call, \"Well the ferry doesnt cross without a proper bell you know?\"";
        let raw = "You slowly lift your lantern, very carefully. Your sleeve wipes a layer of harbor soot from its glass. You polish it clean.\r\n\r\nYou tap the railing, knuckles cold, and call, “Well, the ferry doesn’t cross without a proper bell, know?” You pause.\r\n\r\nMira grins. “Really?”";
        check(input, raw, "Mira grins. “Really?”");
    }
    #[test]
    fn keeps_mixed_paragraphs_outcomes_and_other_speakers() {
        let input = "I open the brass door.";
        for s in [
            "You open the brass door, revealing a staircase.",
            "You open the brass door. Mira recoils.",
            "You open the brass door. “Wait!”",
            "You open the brass door but the chain holds.",
            "[Mira]\nI open the brass door.",
            "You hear the brass door swing open.",
            "You open the second door.",
        ] {
            check(input, s, s)
        }
        check(input, "You open the brass door.\n\n[Mira]\n“Look!”", "[Mira]\n“Look!”");
        check(input, "You open the brass door.", "You open the brass door.");
        let result = "You open the door.\n\nA bell rings.";
        for attempt in ["I try to open the door.", "I do not open the door.", "I watch Mira open the door."] {
            check(attempt, result, result);
        }
        let result = "You lift his hand.\n\nA bell rings.";
        check("I lift her hand.", result, result);
        check("I ask, “Can we leave?”", "“Can we leave?” she echoes.", "“Can we leave?” she echoes.");
    }
    #[test]
    fn starts_after_the_line_the_player_already_said() {
        let input = "“I wonder who planted all these roses.”\nI ask, my hand on the gate.";
        for retold in [
            "You rest your hand on the gate, your fingers tracing the rust. “I wonder who planted all these roses,” you say, your tone light. ",
            "\"I wonder,\" you begin, \"who planted all these roses?\" You tilt your head.\n\n",
            "A quiet laugh escapes you. It's a rare sound. “I wonder who planted all these roses.” ",
        ] {
            check(input, &format!("{retold}Oda sets down her shears. “My mother.”"), "Oda sets down her shears. “My mother.”");
        }
    }
    #[test]
    fn keeps_what_the_player_never_said() {
        let input = "“I wonder who planted all these roses.”";
        for s in [
            // Someone else says it, or the player says something else.
            "“I wonder who planted all these roses,” Oda repeats, smiling.",
            "“I wonder who planted all these roses.” Oda repeats it slowly.",
            "“My mother planted them,” you say. Oda nods.",
            // The story moves them, hurts them or shows them something.
            "You step into the garden. “I wonder who planted all these roses,” you say. Oda nods.",
            "You feel a thorn. “I wonder who planted all these roses,” you say. Oda nods.",
            "You say it aloud as she draws a knife. “I wonder who planted all these roses.” Oda nods.",
            "Rain falls. “I wonder who planted all these roses,” you say.",
            // Nothing but the retelling.
            "“I wonder who planted all these roses,” you say.",
        ] {
            check(input, s, s);
        }
        check(input, "“I wonder who planted all these roses,” you say. You collapse. Oda runs over.", "You collapse. Oda runs over.");
        check(input, "“I wonder who planted all these roses,” you say. You see a grave. Oda sighs.", "You see a grave. Oda sighs.");
    }
    #[test]
    fn respects_point_of_view_and_restart() {
        for (view, lead) in [("first", "I lift"), ("third", "Kai Reed lifts")] {
            let mut g = Opening::new("I lift the lantern.", view, "Kai Reed");
            assert_eq!(g.push("Mira".into(), false), "Mira");
            g.reset();
            assert_eq!(g.push(format!("{lead} the lantern.\n\nLight spills out."), true), "Light spills out.");
        }
    }
}
