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
    let t = text.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_' | '#' | '-'));
    let head = t[..t.floor_char_boundary(24)].to_ascii_lowercase();
    ["<continuity", "<prior_reactions", "<pace", "the player", "player", "the user", "the narrative", "the scene is set", "the memory recall", "self-correction", "original passage:", "the gm", "current state:", "analysis:", "plan:", "i will write", "i need to", "i should", "current thread objective", "the key instruction", "the previous response"]
        .iter()
        .any(|p| head.starts_with(p) || p.starts_with(&head))
}

/// Check each paragraph, including instructions pasted inside a rewrite.
pub(super) fn planning(text: &str) -> bool {
    // A cutoff before the closing marker can leave only a plan. Never
    // promote a clearly labelled plan into a turn when the stream ends.
    static PLAN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?im)^[\t *_#-]*(?:(?:current state|analysis|plan|original passage|self-correction(?:/refinement)?):",
            r"|current thread objective|the narrative (?:is flowing|has shifted)|the user (?:is |has |ask|wants|requested)",
            r"|the key instruction|the previous response|the memory recall is clean|the scene is set:",
            r"|i (?:need to|should) (?:describe|narrate|rewrite|continue the scene|write the response)\b",
            r"|i (?:will|need to) write (?:the scene|a response|the next|a reply)\b|the gm has presented",
            r"|the player(?: character)?(?:, [^,\n]+,| \([^)\n]+\))? (?:ask(?:s|ed)? a direct\b|has (?:chosen to engage|acknowledged|validated|reinforced|requested)\b|responded with a|is (?:offering|asking|reacting)|wants me to))"
        ))
        .unwrap()
    });
    PLAN.is_match(text) || text.contains("<continuity>") || text.contains("<prior_reactions>") || text.contains("<pace>") || text.contains("current thread objective") || text.contains("<|channel>")
        || text.contains("<channel|>") || text.contains("<think>") || text.contains("</think>")
}

fn answer(text: &str) -> &str {
    let rest = without_intro(text);
    if planning(rest) { "" } else { rest }
}

/// Validate the final text after removing any wrapper. Never force a
/// shorter edit by cutting the last sentences (which can carry facts).
pub(super) fn replacement(original: &str, raw: &str, limited: bool) -> Option<String> {
    if limited { return None; }
    let original = original.trim();
    let clean = super::sanitize::clean_text(raw);
    let quoted = |s: &str| (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('“') && s.ends_with('”'));
    let out = if quoted(&clean) && !quoted(original) {
        let mut chars = clean.chars();
        chars.next();
        chars.next_back();
        chars.as_str().trim()
    } else {
        clean.trim()
    };
    let ends = |s: &str| s.trim_end_matches(['”', '"', '’', ')', ']']).ends_with(['.', '?', '!', '…']);
    if out.is_empty() || out == original || planning(out) || without_intro(out) != out || (ends(original) && !ends(out)) {
        return None;
    }
    Some(out.to_string())
}

/// Ignore punctuation and a changed opening word. Never reject a short
/// refrain or quoted dialogue just because someone said it before.
pub(super) fn copied<'a>(reply: &str, recent: impl Iterator<Item = &'a str>) -> bool {
    if reply.len() < 160 { return false; }
    let words = |s: &str| crate::world::speech::without(s)
        .split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
        .map(str::to_lowercase).collect::<Vec<_>>();
    let body = words(reply);
    if body.len() < 48 { return false; }
    let size = (body.len() * 3 / 4).max(40);
    let mut recent = recent.take(4);
    recent.any(|s| {
        let old = words(s);
        [0, (body.len() - size) / 2, body.len() - size].into_iter()
            .any(|i| old.windows(size).any(|w| w == &body[i..i + size]))
    })
}

// A late unmatched close can strand only an unrelated cutaway after
// several paragraphs of dialogue. Never promote the private draft. Hold
// this uncommon suffix until it has a voice or point of view of its own.
fn dialogue_draft(text: &str) -> bool {
    text.len() >= 800 && text.lines().filter(|l| !l.trim().is_empty()).take(3).count() == 3
        && text.contains(['“', '"']) && !planning(text)
}

fn lost_reply(text: &str) -> bool {
    !text.contains(['“', '"', '[']) && !crate::world::words::any(text,
        &["i", "me", "my", "you", "your", "we", "our", "us", "she", "he", "they"])
}

/// Whether held-back text can't be a lost reply any more, whatever follows it. Only whole words
/// count: "A me" can still become "A meadow".
fn has_voice(text: &str) -> bool {
    let whole = text.rfind(|c: char| !c.is_alphanumeric()).map_or("", |i| &text[..i]);
    text.contains(['“', '"', '[']) || !lost_reply(whole)
}

/// Sent in place of text when what was shown so far turned out to be a draft: the reply starts
/// over after it. No model writes it (Gate drops it from what one does).
pub(super) const RESTART: char = '\u{1}';
pub(super) const RESTARTED: &str = "\u{1}";

/// The text after the newest restart in a piece of a reply, when there is one.
pub(super) fn restarted(piece: &str) -> Option<&str> {
    piece.rsplit_once(RESTART).map(|(_, rest)| rest)
}

pub(super) struct Gate {
    pending: String,
    opening: String,
    wait_for_close: bool,
    started: bool,
    interrupted_dialogue: bool,
    rejected: bool,
    depth: usize,
    ended: bool,
    /// Text already went out, and may be taken back with RESTART (local replies only).
    shown: bool,
    may_restart: bool,
    /// How many thoughts or drafts have ended so far, and whether any had no opening marker.
    closed: usize,
    drafted: bool,
}

impl Gate {
    pub fn new(hold: bool) -> Self {
        Self { pending: String::new(), opening: String::new(), wait_for_close: hold, started: false, interrupted_dialogue: false, rejected: false, depth: 0, ended: false, shown: false, may_restart: false, closed: 0, drafted: false }
    }

    /// For the local model: its words go out as they're written, and a draft that got out is taken
    /// back with RESTART. With `hold`, nothing goes out until it's clear it isn't a draft.
    pub fn local(hold: bool) -> Self {
        Self { may_restart: true, ..Self::new(hold) }
    }

    /// The start of this reply is on screen already, from an earlier request.
    pub fn resume(&mut self) {
        self.shown = true;
    }

    /// How many thoughts or drafts have ended: what came before each used up reply tokens.
    pub fn closed(&self) -> usize {
        self.closed
    }

    /// Whether the model wrote a draft with nothing marking its start.
    pub fn drafted(&self) -> bool {
        self.drafted
    }

    pub fn push(&mut self, chunk: &str) -> String {
        let clean;
        let chunk = if chunk.contains(RESTART) {
            clean = chunk.replace(RESTART, "");
            &clean
        } else {
            chunk
        };
        let out = self.read(chunk);
        self.shown |= !out.trim().is_empty();
        out
    }

    fn prose(&mut self, s: &str, out: &mut String) {
        if self.depth > 0 || self.rejected || s.is_empty() {
            return;
        }
        if self.wait_for_close {
            self.opening.push_str(s);
            if !(self.interrupted_dialogue && has_voice(&self.opening)) {
                return;
            }
            // Past the draft, and it has a voice: nothing left to wait for.
            self.wait_for_close = false;
            self.interrupted_dialogue = false;
            let held = std::mem::take(&mut self.opening);
            return self.prose(&held, out);
        }
        for part in s.split_inclusive('\n') {
            if self.started {
                out.push_str(part);
            } else {
                self.opening.push_str(part);
                if possible_plan(&self.opening) && !part.ends_with('\n') { continue; }
                let safe = answer(&self.opening);
                if safe.is_empty() && planning(&self.opening) {
                    self.rejected = true;
                    self.opening.clear();
                    return;
                }
                out.push_str(safe);
                self.opening.clear();
            }
            self.started = !part.ends_with('\n');
        }
    }

    fn read(&mut self, chunk: &str) -> String {
        if self.ended {
            return String::new();
        }
        if self.pending.is_empty() && !chunk.contains('<') {
            if self.started && self.depth == 0 && !chunk.contains('\n') && !self.rejected {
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
                    self.closed += 1;
                    if self.depth == 0 {
                        // An unmatched end token is the only evidence that
                        // the preceding, possibly ordinary prose was a draft.
                        self.drafted = true;
                        self.interrupted_dialogue |= self.wait_for_close && dialogue_draft(&self.opening);
                        self.opening.clear();
                        if self.may_restart {
                            self.started = false;
                            self.rejected = false;
                            out.clear();
                            if self.shown {
                                self.shown = false;
                                out.push(RESTART);
                            }
                        }
                    } else {
                        self.depth -= 1;
                    }
                    self.wait_for_close = self.interrupted_dialogue;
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
        if self.rejected || self.opening.is_empty() || (self.pending.len() > 1 && self.wait_for_close) {
            return String::new();
        }
        let text = answer(&self.opening);
        if self.interrupted_dialogue && lost_reply(text) { return String::new(); }
        text.to_string()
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
}

impl Sentences {
    pub fn push(&mut self, text: &str) -> String {
        if let Some(rest) = restarted(text) {
            *self = Self::default();
            return format!("{RESTART}{}", self.push(rest));
        }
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
            // A line's end closes whatever it left open: one stray quote mark mustn't hold back
            // the rest of the reply.
            self.quoted &= c != '\n';
            if !self.quoted && (matches!(c, '.' | '!' | '?' | '…' | '\n') || closes) {
                end = self.tail.len();
            }
        }
        self.tail.drain(..end).collect()
    }

    pub fn finish(self, limited: bool) -> String {
        if limited && self.tail.chars().any(char::is_alphanumeric) { String::new() } else { self.tail }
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
        assert_eq!(sentences.finish(true), "");
        let mut sentences = Sentences::default();
        assert_eq!(sentences.push("The shelf is 9\" deep.\n\nDust. And"), "The shelf is 9\" deep.\n\nDust.");
        assert_eq!(sentences.finish(true), "");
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

    /// What the player is left with, a piece at a time, and whether anything had to be taken back.
    fn read_local(raw: &str, hold: bool) -> (String, bool) {
        let (mut gate, mut tail) = (Gate::local(hold), Sentences::default());
        let (mut shown, mut back) = (String::new(), false);
        let mut take = |piece: String| match restarted(&piece) {
            Some(rest) => {
                back = true;
                shown = rest.to_string();
            }
            None => shown += &piece,
        };
        for c in raw.chars() {
            take(tail.push(&gate.push(c.encode_utf8(&mut [0; 4]))));
        }
        take(tail.push(&gate.finish()));
        take(tail.finish(false));
        (shown, back)
    }

    #[test]
    fn a_local_reply_shows_as_it_is_written_and_a_draft_is_taken_back() {
        let mut gate = Gate::local(false);
        assert_eq!(gate.push("Rain falls. "), "Rain falls. ");
        assert_eq!(gate.push("“Come in"), "“Come in");
        assert!(!gate.drafted());
        let raw = "Token laughs. “Oh, stop.”<channel|>She turns away. “Fine.”";
        assert_eq!(read_local(raw, false), ("She turns away. “Fine.”".into(), true));
        assert_eq!(read_local(raw, true), ("She turns away. “Fine.”".into(), false));
        // A plan is known for one by its opening, so none of it is ever shown.
        let plan = "The user wants a storm.\nI should narrate the storm.<channel|>Thunder rolls.";
        assert_eq!(read_local(plan, false), ("Thunder rolls.".into(), false));
        // Whole in one piece: nothing was shown yet, so there's nothing to take back.
        assert_eq!(Gate::local(false).push(raw), "She turns away. “Fine.”");
        let mut gate = Gate::local(false);
        gate.push(raw);
        assert_eq!((gate.drafted(), gate.closed()), (true, 1));
        // An ordinary thought is no draft, and takes nothing back.
        let mut gate = Gate::local(false);
        assert_eq!(gate.push("A bell. <|channel>thought\nnotes<channel|>Rain."), "A bell. Rain.");
        assert_eq!((gate.drafted(), gate.closed()), (false, 1));
    }

    #[test]
    fn a_reply_after_a_long_draft_shows_once_it_has_a_voice() {
        let draft = "“Where are you?” she asked, glancing over the harbor.\n".repeat(18);
        let mut gate = Gate::local(true);
        assert_eq!(gate.push(&format!("{draft}<channel|>A me")), "");
        assert_eq!(gate.push("adow bird lands."), "");
        assert_eq!(gate.push(" She"), "");
        assert_eq!(gate.push(" waves."), "A meadow bird lands. She waves.");
        assert_eq!(gate.push(" Rain."), " Rain.");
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
    fn a_late_marker_cannot_turn_a_lost_conversation_into_an_unrelated_cutaway() {
        let draft = "“Where are you?” she asked, glancing over the harbor.\n".repeat(18);
        check_chunks(&format!("{draft}<channel|>A distant bird lands on the pier."), "", true);
        check_chunks(&format!("{draft}<channel|>“Here.”"), "“Here.”", true);
        check_chunks(&format!("{draft}<channel|>She waves."), "She waves.", true);
    }

    #[test]
    fn fresh_state_is_never_prose() {
        for message in ["<continuity>Mana = 7</continuity>", "<pace>Slow burn.</pace>", "<prior_reactions>Not for narration."] {
            assert!(planning(message));
            assert_eq!(visible(message), "");
            assert!(replacement("He waits.",message,false).is_none());
        }
    }

    #[test]
    fn plans_and_rewrite_instructions_never_become_story_text() {
        for gemma in [true, false] {
            for plan in ["- The user wants a rewrite.", "I should narrate the outcome.", "The player has acknowledged the discussion.", "The user wants me to rewrite it.",
                "The user wants a recap.", "**Original Passage:**", "*Self-Correction/Refinement:* A draft."] {
                check_chunks(plan, "", gemma);
                check_chunks(&format!("<|channel>thought\nnotes<channel|>{plan}"), "", gemma);
            }
        }
        check_chunks("An ambiguous draft.<channel|><|channel>thought\n<channel|>The player has acknowledged it.", "", true);
        assert!(planning("She waves.\nThe user wants me to rewrite the scene."));
        assert!(!planning("“The user wants a recap,” she said."));
        let text = "The scent of spices drifted through the open door. ".repeat(8);
        assert!(copied(&text.replacen("scent", "smell", 1), [text.as_str()].into_iter()));
        assert!(!copied("She waves.", ["She waves."].into_iter()));
    }

    #[test]
    fn an_incomplete_or_wrapped_directive_never_replaces_a_selection() {
        let old = "The bell sounds.";
        for raw in [old, "A chime rings. The", "“The user wants me to rewrite it.”", "“The player is Rowan.”"] {
            assert!(replacement(old, raw, false).is_none());
        }
        assert!(replacement(old, "A bell rings.", true).is_none());
        assert_eq!(replacement(old, "“A chime rings.”", false).as_deref(), Some("A chime rings."));
        assert_eq!(replacement("red", "blue", false).as_deref(), Some("blue"));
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
        let mut rejected = 0;
        let mut clipped = 0;
        let mut side_plans = 0;
        let mut tokens = 0;
        for path in std::env::split_paths(&std::env::var_os("WUPI_REPLAY_LOGS").unwrap()) {
            let log = std::fs::read_to_string(path).unwrap();
            let mut output = None;
            let mut call = String::new();
            let mut raw = String::new();
            for line in log.lines() {
                if line.contains("├─ call #") && line.ends_with(" output") {
                    call = line.split('#').next_back().unwrap_or("").split_whitespace().next().unwrap_or("").to_string();
                    output = Some(String::new());
                } else if line.contains("├─ call #") && line.ends_with(" timings") {
                    raw = output.take().unwrap_or_default();
                    if raw.starts_with("The user wants") {
                        assert!(super::super::sanitize::clean_text(&raw).is_empty());
                        assert!(replacement("A passage.", &raw, false).is_none());
                        eprintln!("Withheld side-job plan #{call}");
                        side_plans += 1;
                    }
                } else if let Some(text) = output.as_mut() {
                    text.push_str(line);
                    text.push('\n');
                } else if line.starts_with('{') && line.contains("\"predicted_n\"") {
                    tokens = serde_json::from_str::<serde_json::Value>(line).unwrap()["predicted_n"].as_u64().unwrap();
                } else if line.contains("[chat] NARRATOR ") {
                    let scene = visible(&raw);
                    assert!(!planning(&scene), "planning text escaped the gate");
                    // A raw, single unmatched close marks the end of a hidden draft.
                    if let Some((draft, rest)) = raw.split_once("<channel|>")
                        && !rest.contains("<|channel>") && !planning(rest) && !rest.contains("<think>") {
                        if dialogue_draft(draft) && lost_reply(rest) {
                            assert!(scene.is_empty());
                        } else {
                            assert!(scene == without_intro(rest));
                        }
                    }
                    let mut gate = Gate::new(true);
                    let mut shown = String::new();
                    for c in raw.chars() {
                        shown += &gate.push(c.encode_utf8(&mut [0; 4]));
                        assert!(scene.starts_with(&shown));
                    }
                    shown += &gate.finish();
                    assert!(shown == scene);
                    let mut tail = Sentences::default();
                    let mut output = String::new();
                    for c in shown.chars() {
                        output += &tail.push(c.encode_utf8(&mut [0; 4]));
                    }
                    output += &tail.finish(tokens == 520);
                    assert!(scene.starts_with(&output));
                    if output.trim().is_empty() {
                        rejected += 1;
                        eprintln!("Withheld narration #{call}");
                    }
                    clipped += usize::from(scene.trim() != output.trim());
                    count += 1;
                    raw.clear();
                }
            }
        }
        eprintln!("Replayed {count} narrator completions, rejected {rejected}, trimmed {clipped} incomplete endings, withheld {side_plans} side-job plans");
        assert!(count > 0);
    }
}
