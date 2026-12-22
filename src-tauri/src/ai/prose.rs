//! Separate a model's scratch work from its answer before it reaches the
//! name guard, the UI or the story. A Gemma completion can start *inside*
//! a thought, even after the prompt already closed an empty thought.
use regex::Regex;
use std::sync::LazyLock;

const OPEN: [&str; 2] = ["<|channel>", "<think>"];
const CLOSE: [&str; 2] = ["<channel|>", "</think>"];
const TURN: [&str; 4] = ["<|turn>", "<turn|>", "<|im_start|>", "<|im_end|>"];

/// Also recognize a bare cast introduction without a delimiter. Restrict
/// this to the head of an answer and a name, never quoted dialogue.
pub(super) fn without_intro(text: &str) -> &str {
    static INTRO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^\s*[*_# ]*(?i:the player(?: character)? is|player(?: character)?:)[ \t]+[*_]*",
            r"\p{Lu}[\p{L}'’\-]*(?:[ \t]+\p{Lu}[\p{L}'’\-]*){0,5}[*_]*",
            r"(?:\.[*_]*|[ \t]*(?:\r?\n|$))\s*"
        ))
        .unwrap()
    });
    let mut rest = text;
    while let Some(m) = INTRO.find(rest) {
        rest = &rest[m.end()..];
    }
    rest
}

fn possible_plan(text: &str) -> bool {
    let t = text.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_' | '#'));
    let head = t[..t.floor_char_boundary(24)].to_ascii_lowercase();
    ["the player", "player", "the user", "the narrative", "the gm", "current state:", "analysis:", "plan:", "i will write", "i need to write"]
        .iter()
        .any(|p| head.starts_with(p) || p.starts_with(&head))
}

fn answer(text: &str) -> &str {
    let rest = without_intro(text);
    // A cutoff before the closing marker can leave only a plan. Never
    // promote a clearly labelled plan into a turn when the stream ends.
    static PLAN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^\s*[*_# ]*(?:(?:current state|analysis|plan):|the narrative is flowing|the user (?:is|has|ask)",
            r"|i (?:will|need to) write (?:the scene|a response|the next|a reply)\b|the gm has presented",
            r"|the player(?: character)?(?:, [^,\n]+,| \([^)\n]+\))? (?:ask(?:s|ed)? a direct\b|has chosen to engage\b))"
        ))
        .unwrap()
    });
    if PLAN.is_match(rest) { "" } else { rest }
}

pub(super) struct Gate {
    pending: String,
    opening: String,
    wait_for_close: bool,
    started: bool,
    depth: usize,
    ended: bool,
}

impl Gate {
    pub fn new(gemma: bool) -> Self {
        Self { pending: String::new(), opening: String::new(), wait_for_close: gemma, started: false, depth: 0, ended: false }
    }

    fn prose(&mut self, s: &str, out: &mut String) {
        if self.depth > 0 || s.is_empty() {
            return;
        }
        if self.started {
            out.push_str(s);
            return;
        }
        self.opening.push_str(s);
        if !self.wait_for_close && !possible_plan(&self.opening) {
            self.started = true;
            out.push_str(&self.opening);
            self.opening.clear();
        }
    }

    pub fn push(&mut self, chunk: &str) -> String {
        if self.ended {
            return String::new();
        }
        if self.pending.is_empty() && !chunk.contains('<') {
            if self.started && self.depth == 0 {
                return chunk.to_owned();
            }
            let mut out = String::new();
            self.prose(chunk, &mut out);
            return out;
        }
        let mut input = std::mem::take(&mut self.pending);
        input.push_str(chunk);
        let mut s = input.as_str();
        let mut out = String::new();
        while let Some(i) = s.find('<') {
            self.prose(&s[..i], &mut out);
            s = &s[i..];
            let mut markers = OPEN.iter().chain(&CLOSE).chain(&TURN);
            if let Some(tag) = markers.clone().find(|tag| s.starts_with(**tag)) {
                if TURN.contains(tag) {
                    self.ended = true;
                    return out;
                } else if OPEN.contains(tag) {
                    self.depth += 1;
                } else {
                    if self.depth == 0 {
                        // An unmatched end token is the only evidence that
                        // the preceding, possibly ordinary prose was a draft.
                        self.opening.clear();
                    } else {
                        self.depth -= 1;
                    }
                    self.wait_for_close = false;
                }
                s = &s[tag.len()..];
            } else if markers.any(|tag| tag.starts_with(s)) {
                self.pending.push_str(s);
                return out;
            } else {
                self.prose("<", &mut out);
                s = &s[1..];
            }
        }
        self.prose(s, &mut out);
        out
    }

    /// Only called on normal completion. Discard partial control tokens
    /// and unfinished thoughts. A cancelled request drops the entire gate.
    pub fn finish(self) -> String {
        if self.opening.is_empty() || (self.pending.len() > 1 && self.wait_for_close) {
            return String::new();
        }
        answer(&self.opening).to_string()
    }
}

pub(super) fn visible(text: &str) -> String {
    let mut gate = Gate::new(true);
    let mut out = gate.push(text);
    out.push_str(&gate.finish());
    out
}

/// A hidden draft can consume most of Gemma's reply budget. Hold the
/// unfinished sentence so an actual token cutoff needn't enter the story.
#[derive(Default)]
pub(super) struct Sentences {
    tail: String,
    quoted: bool,
    sent: usize,
}

impl Sentences {
    pub fn push(&mut self, text: &str) -> String {
        let mut end = 0;
        for c in text.chars() {
            match c {
                '"' => self.quoted = !self.quoted,
                '“' => self.quoted = true,
                '”' => self.quoted = false,
                _ => (),
            }
            let closes = matches!(c, '"' | '”') && self.tail.ends_with(['.', '!', '?', '…']);
            self.tail.push(c);
            if !self.quoted && (matches!(c, '.' | '!' | '?' | '…') || closes) {
                end = self.tail.len();
            }
        }
        self.sent += end;
        self.tail.drain(..end).collect()
    }

    pub fn finish(self, limited: bool) -> String {
        if limited && self.sent > self.tail.len() && self.tail.chars().any(char::is_alphanumeric) { String::new() } else { self.tail }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_chunks(raw: &str, expected: &str, gemma: bool) {
        let mut gate = Gate::new(gemma);
        let mut shown = String::new();
        for c in raw.chars() {
            shown += &gate.push(c.encode_utf8(&mut [0; 4]));
            assert!(expected.starts_with(&shown), "unwanted text reached the stream");
        }
        shown += &gate.finish();
        assert_eq!(shown, expected);
        for i in raw.char_indices().map(|(i, _)| i) {
            let mut g = Gate::new(gemma);
            let output = g.push(&raw[..i]) + &g.push(&raw[i..]) + &g.finish();
            assert_eq!(output, expected, "split at {i}");
        }
    }

    #[test]
    fn only_a_real_cutoff_drops_an_unfinished_tail() {
        for limited in [false, true] {
            let mut sentences = Sentences::default();
            assert_eq!(sentences.push("It rains. “Who?"), "It rains.");
            assert_eq!(sentences.push(" Me?” Then he"), " “Who? Me?”");
            assert_eq!(sentences.finish(limited), if limited { "" } else { " Then he" });
        }
        let mut sentences = Sentences::default();
        assert_eq!(sentences.push("Only one"), "");
        assert_eq!(sentences.finish(true), "Only one");
    }

    #[test]
    fn drafts_can_sound_like_a_scene_until_the_closing_marker() {
        check_chunks("A bell rings. I will write her response.<channel|>No one moves.", "No one moves.", true);
        check_chunks("The player asked about the tower.</think>Rain falls.", "Rain falls.", false);
        check_chunks("The player asks a direct question. I should", "", true);
        check_chunks("A draft.<chan", "", true);
        let mut gemma = Gate::new(true);
        assert_eq!(gemma.push("A draft."), "");
        assert_eq!(gemma.push("<channel|>She waves."), "She waves.");
    }

    #[test]
    fn explicit_blocks_are_private_even_mid_sentence_or_truncated() {
        for gemma in [false, true] {
            check_chunks("<|channel>thought\nnotes<channel|>A <think>draft</think>bell.", "A bell.", gemma);
            check_chunks("Zoë <think>first<think>second</think>last</think>smiles.<turn|>junk", "Zoë smiles.", gemma);
            check_chunks("A pause.<think>internal", "A pause.", gemma);
            check_chunks("<think>unfinished", "", gemma);
            check_chunks("A < B. [Mira]\n“Go.”", "A < B. [Mira]\n“Go.”", gemma);
        }
        let mut qwen = Gate::new(false);
        assert_eq!(qwen.push("Rain falls."), "Rain falls.");
    }

    #[test]
    fn only_leading_player_labels_are_removed() {
        for gemma in [false, true] {
            check_chunks("The player is Rowan Grey. A bell rings.", "A bell rings.", gemma);
            check_chunks("**The player is Zoë.**\n[Scene]\nRain.", "[Scene]\nRain.", gemma);
            check_chunks("The player is Rowan Grey.", "", gemma);
            for story in [
                "I will write a letter.",
                "The player asked for a card.",
                "“The player is Rowan Grey.”",
                "The player is holding a card.",
                "The players run.",
                "[Al]\n\"The player is Rowan.\"",
            ] {
                check_chunks(story, story, gemma);
            }
        }
    }

    /// Optional local regression check. Use the raw completion, not a
    /// prompt or the old, already joined chat text. Never print story data.
    #[test]
    #[ignore]
    fn replay_logged_narration() {
        let mut count = 0;
        let mut clipped = 0;
        let mut tokens = 0;
        for path in std::env::split_paths(&std::env::var_os("WUPI_REPLAY_LOGS").unwrap()) {
            let log = std::fs::read_to_string(path).unwrap();
            let mut output = None;
            let mut raw = String::new();
            for line in log.lines() {
                if line.contains("├─ call #") && line.ends_with(" output") {
                    output = Some(String::new());
                } else if line.contains("├─ call #") && line.ends_with(" timings") {
                    raw = output.take().unwrap_or_default();
                } else if let Some(text) = output.as_mut() {
                    text.push_str(line);
                    text.push('\n');
                } else if line.starts_with('{') && line.contains("\"predicted_n\"") {
                    tokens = serde_json::from_str::<serde_json::Value>(line).unwrap()["predicted_n"].as_u64().unwrap();
                } else if line.contains("[chat] NARRATOR ") {
                    let Some((_, scene)) = raw.split_once("<channel|>") else { continue };
                    let mut gate = Gate::new(true);
                    let mut shown = String::new();
                    for c in raw.chars() {
                        shown += &gate.push(c.encode_utf8(&mut [0; 4]));
                        assert!(scene.starts_with(&shown));
                    }
                    shown += &gate.finish();
                    assert!(shown == scene && visible(&raw) == scene && !scene.trim().is_empty());
                    let mut tail = Sentences::default();
                    let mut output = String::new();
                    for c in shown.chars() {
                        output += &tail.push(c.encode_utf8(&mut [0; 4]));
                    }
                    output += &tail.finish(tokens == 520);
                    assert!(scene.starts_with(&output) && !output.trim().is_empty());
                    clipped += usize::from(scene.trim() != output.trim());
                    count += 1;
                    raw.clear();
                }
            }
        }
        eprintln!("Replayed {count} marked narrator completions, trimmed {clipped} incomplete endings");
        assert!(count > 0);
    }
}
