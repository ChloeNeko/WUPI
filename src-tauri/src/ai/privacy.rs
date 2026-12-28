//! Project the saved conversation into story input once, before any inference,
//! logging, interpretation, recall, or prompt construction. The library owns
//! the original player text and never writes this projection back to a save.
use super::compose::{MessageIn, PersonIn};
use crate::world::speech;
use regex::Regex;
use serde::{Deserialize, Deserializer};
use std::borrow::Cow;
use std::sync::LazyLock;

static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[\[<]\s*(/?)\s*(private|secret[s]?|thought[s]?|inner[_ ]monologue)\s*[\]>]").unwrap());
static LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^[\t *>#_-]*(?:my |self[- ])?(?:private(?: (?:notes?|thoughts?))?|secrets?|thoughts?|inner monologue|hidden (?:agenda|identity)|unknown to others)[ \t]*:(?:[ \t*]*\r?\n(?:[ \t]*\S[^\n]*(?:\n|$))+|[^\n]*)").unwrap()
});
static INLINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\[(?:private|secrets?|thoughts?|inner monologue)\s*:[^\]]*(?:\]|$)").unwrap());
static MENTAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)\b(?:
        i\s+(?:(?:silently|privately|secretly|inwardly|quietly)\s+)?
        (?:think(?:\s+to\s+myself)?|wonder|imagine|hope|worry|suspect|realize|fear|wish|know\s+that|remember|decide\s+that|plan\s+to|intend\s+to
        |tell\s+myself|say\s+(?:to\s+myself|in\s+my\s+head)|keep\s+[^.!?;\n]*?to\s+myself
        |(?:don['’]t|do\s+not|never)\s+(?:tell|mention|reveal|say)|hide\s+the\s+fact)
        |in\s+my\s+(?:head|mind|thoughts)|to\s+myself\s+i|my\s+(?:secret\s+(?:is|was|that)|private\s+thought|inner\s+voice|real\s+name\s+is)
        |unbeknownst\s+to\s+(?:them|everyone|anyone|the\s+others)|nobody\s+knows|no\s+one\s+knows
        |i(?:'m|’m|\s+am)\s+(?:thinking|wondering)|thinking\s+to\s+myself|internally|mentally
    )\b",
    )
    .unwrap()
});
/// What can follow a thought in the same sentence: "..., so I open the chest", "... and use it".
static NEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?P<link>,\s*(?:(?:and|then|so|but)\s+)*|\s(?:and|then|so|but)\s+(?:then\s+)?)(?P<me>i\s+(?:(?:then|just|simply|quickly|slowly|quietly|carefully|finally)\s+)?)?(?P<verb>[\p{L}'’]+)").unwrap()
});
/// "I" and one of these is still the thought, or says nothing anyone could see.
const INNER: [&str; 45] = [
    "am", "was", "have", "had", "know", "think", "wonder", "imagine", "hope", "worry", "suspect", "realize", "fear", "wish", "remember", "decide", "plan", "intend", "want", "need", "love", "hate", "like",
    "feel", "believe", "doubt", "trust", "will", "would", "could", "can", "might", "may", "should", "must", "never", "always", "still", "really", "only", "secretly", "privately", "silently", "inwardly",
    "mentally",
];
/// Things a player does, in the form "I" takes, for a sentence that doesn't say "I" again.
const DEEDS: [&str; 62] = [
    "say", "ask", "tell", "call", "reply", "whisper", "shout", "answer", "nod", "smile", "walk", "turn", "wave", "leave", "open", "pick", "hand", "step", "reach", "look", "use", "take", "grab", "go", "head",
    "run", "sit", "stand", "climb", "jump", "kick", "push", "pull", "throw", "cast", "draw", "attack", "hit", "strike", "swing", "shoot", "stab", "hide", "sneak", "follow", "enter", "search", "check",
    "examine", "read", "write", "drink", "eat", "buy", "sell", "pay", "give", "put", "close", "lock", "unlock", "wait",
];
/// Words that may give those to someone else: "I think Oda will pick the lock and open the vault".
const OTHERS: [&str; 20] =
    ["will", "would", "could", "can", "might", "may", "should", "must", "to", "they", "we", "you", "if", "whether", "did", "does", "do", "come", "stay", "keep"];

/// Where what the player does begins again after a thought, and whether its "I" has to be said.
/// A thought never takes the rest of the turn with it: "I wonder what's inside, so I open the
/// chest" was once an empty turn, and nothing happened.
fn deed(rest: &str) -> Option<(usize, bool)> {
    let has = |text: &str, list: &[&str]| text.split(|c: char| !c.is_alphanumeric()).any(|w| list.iter().any(|l| w.eq_ignore_ascii_case(l)));
    NEXT.captures_iter(rest).find_map(|c| {
        let (link, verb) = (&c["link"], c.name("verb").unwrap());
        let before = &rest[..c.get(0).unwrap().start()];
        let joined = link.contains(char::is_alphabetic);
        let word = verb.as_str().split(['\'', '’']).next().unwrap_or("");
        match c.name("me") {
            // "If he moves, I shoot him" is still a plan.
            Some(me) => (!has(word, &INNER) && !verb.as_str().contains(['\'', '’']) && (joined || !has(before, &["if", "when", "once", "unless", "until", "before", "after"]))).then_some((me.start(), false)),
            None => (joined && has(word, &DEEDS) && !has(before, &OTHERS) && !has(before, &DEEDS)).then_some((verb.start(), true)),
        }
    })
}

/// "I think I'll head to the market", "I wish to buy a sword": what they do, put politely.
fn meant(mark: &str, after: &str) -> bool {
    static MEANS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s+(?:i|we)(?:['’]ll|['’]d\s+(?:better|like)|\s+(?:will|should|would\s+like)|(?:['’]m|\s+am|['’]re|\s+are)\s+going\s+to)\b").unwrap());
    let mark = mark.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    match mark.as_str() {
        "i think" | "i decide that" => MEANS.is_match(after),
        "i wish" | "i remember" => after.trim_start().get(..3).is_some_and(|w| w.eq_ignore_ascii_case("to ")),
        _ => false,
    }
}

static SPOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:say|ask|tell|reply|whisper|shout|call|answer|murmur|announce|speak)\b").unwrap());
static DISCLOSURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*\*?i (?:tell|say to|whisper to) (?:[\p{L}'’-]+ ){1,3}that\s+$").unwrap());

// Nested or unfinished blocks fail closed. No dependence on a particular
// language, punctuation, or how the player formats their dialogue.
pub(super) fn explicit(text: &mut String) {
    if text.contains(['[', '<']) {
        let mut stack = Vec::new();
        let mut end = 0;
        let mut out = String::new();
        for caps in TAGS.captures_iter(text) {
            let tag = caps.get(0).unwrap();
            if caps[1].is_empty() {
                if stack.is_empty() {
                    out.push_str(&text[end..tag.start()]);
                }
                stack.push(&text[caps.get(2).unwrap().range()]);
            } else if stack.last().is_some_and(|s| s.eq_ignore_ascii_case(&caps[2])) {
                stack.pop();
                if stack.is_empty() {
                    end = tag.end();
                    out.push(' ');
                }
            }
        }
        if !stack.is_empty() || end != 0 {
            if stack.is_empty() {
                out.push_str(&text[end..]);
            }
            *text = out;
        }
        if text.contains('[') && text.contains(':') {
            *text = INLINE.replace_all(text, " ").into_owned();
        }
    }
}

pub(super) fn remove_private_labels(text: &mut String) {
    explicit(text);
    if text.contains(':') && LABEL.is_match(text) {
        *text = LABEL.replace_all(text, "").into_owned();
    }
}

fn project(text: &mut String) {
    remove_private_labels(text);
    if !MENTAL.is_match(text) {
        return;
    }
    // Sentence stops in quoted words are not boundaries. An explicit thought
    // attribution on either side of a quotation keeps that quotation private.
    let mut public = String::with_capacity(text.len());
    let mut clause = String::new();
    let mut hidden = false;
    let mut quote = None;
    for (spoken, piece) in speech::pieces(text) {
        if spoken {
            if !hidden {
                quote = Some(clause.len());
                clause.push_str(piece);
            } else if piece.trim_end_matches(['"', '”', '»']).ends_with(['.', '?', '!']) {
                hidden = false;
                clause.push(' ');
            }
            continue;
        }
        for part in piece.split_inclusive(['.', '!', '?', ';', '\n']) {
            let mut rest = part;
            loop {
                if hidden {
                    let Some((at, unsaid)) = deed(rest) else { break };
                    rest = &rest[at..];
                    hidden = false;
                    quote = None;
                    clause.push_str(if unsaid { " I " } else { " " });
                }
                let Some(mark) = MENTAL.find(rest) else {
                    clause.push_str(rest);
                    break;
                };
                let before = &rest[..mark.start()];
                // "I tell Oda that my real name is ..." deliberately reveals
                // information. Only accept an explicit reporting clause.
                if DISCLOSURE.is_match(before) || meant(mark.as_str(), &rest[mark.end()..]) {
                    clause.push_str(&rest[..mark.end()]);
                    rest = &rest[mark.end()..];
                    continue;
                }
                if let Some(pos) = quote.take().filter(|&i| before.trim_matches([' ', ',', '*', '—', '-']).is_empty() && !SPOKEN.is_match(&clause[..i])) {
                    clause.truncate(pos);
                } else {
                    clause.push_str(before.trim_end_matches([' ', ',', '*', '—', '-']));
                }
                hidden = true;
                rest = &rest[mark.end()..];
            }
            if part.ends_with(['.', '!', '?', ';', '\n']) {
                if hidden && !clause.trim().is_empty() && !clause.ends_with(['.', '!', '?']) {
                    clause.push('.');
                }
                if !clause.trim().is_empty() {
                    public.push_str(&clause);
                }
                clause.clear();
                hidden = false;
                quote = None;
            }
        }
    }
    public.push_str(&clause);
    *text = public.trim().trim_matches('*').trim().to_string();
}

pub(super) fn public_player(mut player: PersonIn) -> PersonIn {
    project(&mut player.description);
    player
}

pub(super) fn player<'de, D: Deserializer<'de>>(d: D) -> Result<PersonIn, D::Error> {
    PersonIn::deserialize(d).map(public_player)
}

pub(super) fn kept<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let mut kept = Vec::<String>::deserialize(d)?;
    for nudge in &mut kept {
        explicit(nudge);
    }
    kept.retain(|n| !n.trim().is_empty());
    Ok(kept)
}

/// A confidence and its reply must not become shared history on the next
/// turn. Keep the full text for personal evidence, undo, editing and saves.
pub(super) fn shared_text(history: &[MessageIn], i: usize) -> Cow<'_, str> {
    let m = &history[i];
    if m.role == "narrator" && super::prose::planning(&m.text) { return Cow::Borrowed(""); }
    let previous = i.checked_sub(1).map(|j| &history[j]).filter(|p| p.role == "player" && m.role == "narrator");
    if speech::confided(&m.text) {
        let answer = previous.is_some_and(|p| speech::confided(&p.text));
        return Cow::Owned(whispered(&speech::without_messages(&m.text), answer, previous.map_or("", |p| &p.text)));
    }
    if previous.is_some_and(|p| speech::confided(&p.text)) {
        return Cow::Borrowed("(private reply)");
    }
    // Only the words of a written message are private, never the turn it was written in.
    let text = if m.role == "narrator" { super::prose::without_intro(&m.text) } else { &m.text };
    match previous {
        Some(p) => speech::without_message_reply(&p.text, text),
        None => speech::without_messages(text),
    }
}

/// A sentence of a reply, with the words said in it.
struct Told {
    text: String,
    line: usize,
    quoted: bool,
    /// It says itself that it was kept from the others.
    confided: bool,
    hidden: bool,
}

/// A reply as its sentences. A quotation belongs to the sentence around it, and closes it when it
/// ends one and something new begins.
fn sentences(text: &str) -> Vec<Told> {
    fn close(out: &mut Vec<Told>, text: &mut String, quoted: &mut bool, line: usize) {
        if !text.is_empty() {
            let text = std::mem::take(text);
            out.push(Told { confided: speech::confided(&text), text, line, quoted: std::mem::take(quoted), hidden: false });
        }
    }
    let mut out = Vec::new();
    for (line, part) in text.split_inclusive('\n').enumerate() {
        let (mut sentence, mut quoted, mut ended) = (String::new(), false, false);
        for (said, piece) in speech::pieces(part) {
            if said {
                // “One,” “two.”: a quotation right after a finished one starts afresh.
                if ended {
                    close(&mut out, &mut sentence, &mut quoted, line);
                }
                sentence.push_str(piece);
                (quoted, ended) = (true, piece.trim_end_matches(['"', '”', '»', ' ']).ends_with(['.', '?', '!', '…']));
                continue;
            }
            if ended && piece.trim_start().starts_with(char::is_uppercase) && !ATTRIBUTED.is_match(piece) {
                close(&mut out, &mut sentence, &mut quoted, line);
            }
            ended = ended && piece.trim().is_empty();
            for bit in piece.split_inclusive(['.', '?', '!', ';']) {
                sentence.push_str(bit);
                if bit.ends_with(['.', '?', '!', ';']) {
                    close(&mut out, &mut sentence, &mut quoted, line);
                }
            }
        }
        close(&mut out, &mut sentence, &mut quoted, line);
    }
    out
}

/// “Bar the door!” Mira whispers. The name after the line says whose it is.
static ATTRIBUTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\p{Lu}[\p{L}'’-]*(?: \p{Lu}[\p{L}'’-]*)? (?:\p{L}+ly )?(?:whisper|confid|say|said|ask|add|repl|answer|murmur|mutter|breath|continu)\p{L}*\b").unwrap());

/// Signs that a whisper is a secret, and not only somebody's soft voice.
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:privately|in private|in confidence|confid(?:e|es|ed|ing)|only to|out of earshot|secret\p{L}*|conspir\p{L}*|ears?|overhear\p{L}*|eavesdrop\p{L}*",
        r"|(?:lean|bend|step|draw|pull|mov|shift|press)\p{L}* (?:\p{L}+ ){0,3}?(?:in|close|closer|near|nearer)",
        r"|glanc\p{L}* (?:around|about|at the (?:door|others)|over)|check\p{L}* (?:the door|over)|so (?:that )?(?:no one|nobody|only)|(?:no one|nobody)(?: else)?|only you|just you|(?:the )?others (?:can|could|can['’]t|won['’]t|do not|don['’]t))\b"
    )).unwrap()
});

/// It goes on as quietly as it began.
static QUIET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:adds?|added|continu(?:e|es|ed)|finish(?:es|ed)|goes on|went on|breath(?:e|es|ed)|murmur\p{L}*|mutter\p{L}*|softly|quietly|hush\p{L}*|undertone|under (?:her|his|their|my|your) breath)\b").unwrap()
});

/// The text without what was confided in it. The whisper goes, and what plainly goes on from it;
/// what the same person said aloud before or after it, the storyteller has to remember having
/// said, or it says it again (friend's logs, Dec 2026). A soft voice in the middle of an open talk
/// took the whole of it away. `all`: it answers a confidence, so none of it was aloud. `asked` is
/// what the player had just said for all to hear: words from there are nobody's secret.
fn whispered(text: &str, all: bool, asked: &str) -> String {
    let mut told = sentences(text);
    let lines = told.last().map_or(0, |t| t.line + 1);
    // How a sentence reads without its quotations, and how many words that is.
    let around: Vec<String> = told.iter().map(|t| speech::pieces(&t.text).into_iter().filter(|(said, _)| !said).map(|(_, p)| p).collect()).collect();
    let words = |i: usize| around[i].split_whitespace().filter(|w| w.contains(char::is_alphanumeric)).count();
    let mut strict = vec![all; lines];
    for (i, t) in told.iter().enumerate().filter(|(_, t)| t.confided) {
        // The sentences beside it say what kind of whisper it is.
        let near = (i.saturating_sub(1)..(i + 2).min(told.len())).filter(|&j| told[j].line == t.line);
        strict[t.line] |= near.into_iter().any(|j| SECRET.is_match(&around[j]));
    }
    for t in &mut told {
        t.hidden = t.quoted && (strict[t.line] || t.confided);
    }
    let speaks: Vec<bool> = (0..lines).map(|l| told.iter().any(|t| t.line == l && t.quoted)).collect();
    // Onward from the whisper, then back from it: a line with less than two sentences between is
    // still the whisper. In a paragraph of its own it is when next to nothing stands around it.
    for back in [false, true] {
        let order: Vec<usize> = if back { (0..told.len()).rev().collect() } else { (0..told.len()).collect() };
        // The paragraph of the last whisper, the sentences since, and whether its words are still to come.
        let mut from: Option<(usize, usize, bool)> = None;
        for i in order {
            let (line, quoted) = (told[i].line, told[i].quoted);
            if told[i].confided || told[i].hidden {
                from = Some((line, 0, !quoted && !speaks[line]));
                continue;
            }
            let Some((at, between, awaited)) = from else { continue };
            if !quoted {
                if !told[i].text.trim().is_empty() {
                    from = Some((at, between + 1, awaited));
                }
                continue;
            }
            let goes_on = if line == at {
                between < 2 || QUIET.is_match(&around[i])
            } else {
                awaited || !back && ((words(i) <= 4 && told.iter().filter(|t| t.line == line && !t.quoted && !t.text.trim().is_empty()).count() == 0) || QUIET.is_match(&around[i]))
            };
            told[i].hidden = goes_on;
            from = goes_on.then_some((line, 0, false));
        }
    }
    // Whatever says the whispered words again gives them away. Those already said for all to hear
    // are no secret.
    let plain = |s: &str| -> Vec<String> { s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect() };
    let mut open: std::collections::HashSet<String> = if all { Default::default() } else { speech::spoken(asked).iter().flat_map(|s| plain(s)).collect() };
    let mut secret = String::new();
    for t in told.iter().filter(|t| t.quoted) {
        let said = speech::spoken(&t.text);
        if t.hidden {
            let kept: Vec<String> = said.iter().flat_map(|s| plain(s)).filter(|w| !open.contains(w)).collect();
            secret += &format!("“{}”", kept.join(" "));
        } else if secret.is_empty() {
            open.extend(said.iter().flat_map(|s| plain(s)));
        }
    }
    for t in told.iter_mut().filter(|t| t.quoted && !t.hidden) {
        t.hidden = speech::echoes(&secret, &t.text);
    }
    // A sentence goes whole, the words in it with it. No mark stands where they were: the
    // storyteller takes it for speech and writes it back.
    let mut out = String::with_capacity(text.len());
    for t in &told {
        if t.hidden || t.confided {
            out.push_str(" (private exchange) ");
            out.push_str(if t.text.ends_with('\n') { "\n" } else { "" });
        } else {
            out.push_str(&t.text);
        }
    }
    out
}

/// A line from a different point of view is still personal even if its
/// writer did not use the word "whisper". This applies to past turns only.
/// The actual recipients retain their full evidence in the world journal.
/// What was said aloud stays word for word: everyone here heard it.
pub(super) fn group_history(history: &[MessageIn], i: usize) -> Cow<'_, str> {
    static SIGHT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:\b(\p{L}+)\s+)?\b(?:sees|saw|witnessed|notices|noticed)\b").unwrap());
    // What the player sees is theirs to act on, and the storyteller's to remember.
    let sighting = |s: &str| SIGHT.captures_iter(s).any(|c| !c.get(1).is_some_and(|w| ["i", "you", "we"].iter().any(|p| w.as_str().eq_ignore_ascii_case(p))));
    let personal = |s: &str| speech::told_someone(s) || speech::offscreen(s);
    let text = shared_text(history, i);
    // The answer to something one person was told can repeat it.
    let told = i.checked_sub(1).map(|j| &history[j]).filter(|p| history[i].role == "narrator" && p.role == "player" && speech::told_someone(&speech::around(&p.text)));
    let repeats = |line: &str| told.is_some_and(|p| speech::echoes(&p.text, line));
    let outside = speech::around(&text);
    if !personal(&outside) && !sighting(&outside) && !repeats(&text) {
        return text;
    }
    let mut public = String::new();
    for line in text.split_inclusive('\n') {
        // One paragraph, one speaker: a confidence can run on over several quotations.
        let hidden = personal(&speech::around(line)) || repeats(line);
        let (mut said, mut sentence) = (String::new(), String::new());
        let mut close = |said: &mut String, sentence: &mut String| {
            let told = speech::around(sentence);
            // No mark stands in for the words: the storyteller would write it back as speech.
            if personal(&told) || sighting(&told) || hidden && speech::has_speech(sentence) {
                public.push_str(said);
                public.push_str(" (personal account) ");
            } else {
                public.push_str(sentence);
            }
            said.clear();
            sentence.clear();
        };
        let mut ended = false;
        for (quoted, piece) in speech::pieces(line) {
            // `Nia says, "At dawn." A bell chimes.` is two sentences.
            if !quoted && ended && piece.trim_start().starts_with(char::is_uppercase) {
                close(&mut said, &mut sentence);
            }
            ended = quoted && piece.trim_end_matches(['"', '”', '»', ' ']).ends_with(['.', '?', '!', '…']);
            if quoted {
                sentence.push_str(if hidden { "“…”" } else { piece });
                if !hidden {
                    said.push_str(piece);
                }
                continue;
            }
            for part in piece.split_inclusive(['.', '?', '!', ';', '\n']) {
                sentence.push_str(part);
                if part.ends_with(['.', '?', '!', ';', '\n']) {
                    close(&mut said, &mut sentence);
                }
            }
        }
        close(&mut said, &mut sentence);
    }
    Cow::Owned(public)
}

/// Whether everything in this exchange could be seen and heard by whoever was there, so a memory
/// of it can be told in company.
pub(super) fn open(history: &[MessageIn], i: usize) -> bool {
    // The words of a written message are already out of `shared_text`, which memories are made of.
    let whole = |k: usize| !speech::confided(&history[k].text) && group_history(history, k) == shared_text(history, k);
    let answers = i > 0 && history[i].role == "narrator" && history[i - 1].role == "player" && speech::confided(&history[i - 1].text);
    if answers {
        return false;
    }
    whole(i) && (i == 0 || history[i - 1].role != "player" || whole(i - 1))
}

/// Old notes may predate speaker isolation. Keep mechanical outcomes intact
/// while removing personal snapshots from a shared scene.
pub(super) fn shared_note(note: &str) -> Cow<'_, str> {
    let mut text = Cow::Borrowed(note);
    for (start, end) in [("<people>", "</people>"), ("<view ", "</view>"), ("<memory ", "</memory>")] {
        let mut from = 0;
        while let Some(i) = text[from..].find(start).map(|i| from + i) {
            let stop = text[i..].find(end).map_or(text.len(), |len| i + len + end.len());
            // A moment everyone there shared (`open`) is no secret.
            if text[i..stop].split('>').next().is_some_and(|tag| tag.ends_with(super::story::SHARED))
                && !speech::confided(&text[i..stop]) && speech::without_messages(&text[i..stop]) == text[i..stop] && !super::prose::planning(&text[i..stop]) {
                from = stop;
                continue;
            }
            text.to_mut().replace_range(i..stop, "");
        }
    }
    text
}

pub(super) fn history<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<MessageIn>, D::Error> {
    let mut history = Vec::<MessageIn>::deserialize(d)?;
    for m in &mut history {
        if m.role == "player" {
            if m.afterword || speech::is_ooc(&m.text) {
                explicit(&mut m.text);
            } else {
                project(&mut m.text);
            }
            explicit(&mut m.nudge);
        }
    }
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn told(lines: &[&str]) -> Vec<MessageIn> {
        lines.iter().enumerate().map(|(i, t)| serde_json::from_value(serde_json::json!({"id": i.to_string(), "role": if i % 2 == 0 { "player" } else { "narrator" }, "text": t})).unwrap()).collect()
    }

    #[test]
    fn open_talk_stays_whole_in_company() {
        let h = told(&[
            "I raise my voice and ask the barkeep, \"What was the last ship in?\"",
            "Brenna sets down the mug. \"The Nautilus, out of Dunwall.\" You notice Mira stiffen.\n\"Bad luck, that one,\" Kaito tells the table.",
            "I turn to Mira. \"You heard that?\"",
            "Rain whispers against the glass. \"Every word,\" Mira says, only to find her cup empty.",
        ]);
        for i in 0..h.len() {
            assert_eq!(group_history(&h, i), h[i].text, "{i}");
            assert_eq!(shared_text(&h, i), h[i].text, "{i}");
            assert!(open(&h, i), "{i}");
        }
    }

    #[test]
    fn what_one_person_was_told_stays_theirs_in_company() {
        let h = told(&[
            "I tell Pell, \"The sign is violet. The date is Tuesday.\"",
            "\"Violet, then,\" Pell says.\nBrenna wipes the bar. \"Another round?\"",
            "I whisper to Oda, \"The code is copper.\"",
            "Oda nods. \"Copper.\"",
            "I wait.",
            "Oda sees Wren hide the ring. The fire is low. \"Cold night,\" Brenna says.\nMira tells Kaito, \"The ring is glass.\" She sits. \"All of it.\"",
            "I drink.",
            "Across town, Nia says, \"The ruby is at Silvergate.\" A bell chimes.",
        ]);
        let seen = |i| group_history(&h, i).into_owned();
        assert!(!seen(0).contains("violet") && !seen(0).contains("Tuesday"));
        assert!(!seen(1).contains("Violet") && seen(1).contains("\"Another round?\""), "{}", seen(1));
        assert!(!seen(2).contains("copper") && !seen(3).contains("Copper"));
        assert!(!seen(5).contains("ring") && !seen(5).contains("All of it") && seen(5).contains("The fire is low.") && seen(5).contains("\"Cold night,\" Brenna says."), "{}", seen(5));
        assert!(!seen(7).contains("Silvergate") && seen(7).contains("A bell chimes."));
        assert!([0, 1, 2, 3, 5, 7].iter().all(|&i| !open(&h, i)));
    }

    #[test]
    fn a_turn_with_a_message_in_it_is_remembered_without_the_message() {
        let h = told(&[
            "I text my sister, “The key is copper.” Then I buy the red umbrella from Pell and step into the bank.",
            "Pell counts the silver. Your phone buzzes. “Copper, got it.”\nThe bank is cold and bright.",
            "I read the message carved into the wall and step through the arch.",
            "A garden of glass. “Mind the frost,” Pell says.",
        ]);
        let seen = |i| group_history(&h, i).into_owned();
        assert!(seen(0).contains("red umbrella") && seen(0).contains("I text my sister") && !seen(0).contains("copper"), "{}", seen(0));
        assert!(seen(1).contains("Pell counts") && seen(1).contains("cold and bright") && !seen(1).contains("Copper"), "{}", seen(1));
        assert_eq!((seen(2), seen(3)), (h[2].text.clone(), h[3].text.clone()));
        assert!((0..4).all(|i| open(&h, i)));
        let note = format!("<memory when=\"then\"{}>\n{}\n</memory>", super::super::story::SHARED, shared_text(&h, 0));
        assert_eq!(shared_note(&note), note);
        // Alone with the storyteller, there's nobody to keep it from.
        let alone = super::super::story::render_scene(&h, 0, &Default::default(), false);
        assert!(alone.contains("The key is copper."), "{alone}");
        // A whisper waits for the one it was meant for, unless they're all there ever was.
        let h = told(&["I whisper to Oda, “The key is copper.”", "Oda nods. “Copper,” she breathes."]);
        let whispered = |i| (super::super::story::render_scene(&h, i, &Default::default(), false), super::super::story::render_whole(&h, i, &Default::default()));
        assert!(!whispered(0).0.contains("copper") && whispered(0).1.contains("The key is copper."));
        assert!(!whispered(1).0.contains("Copper") && whispered(1).1.contains("“Copper,” she breathes."));
    }

    #[test]
    fn a_whisper_only_quiets_its_own_paragraph() {
        let h = told(&[
            "I open the door. “Did the ferry come in?”",
            "Mira sets down the lamp. “The ferry sank at dawn,” she says.\n\nRain taps the glass. Her voice drops to a near-whisper. “Pell was aboard.”\n\nShe straightens. “Coffee?”\n\n“You knew Pell,” she says to the window. The lamp gutters.",
            "I sit down.",
            "She pours. Her voice falls to a whisper.\n\n“The key is copper.” She pushes the cup over.\n\n“Milk?” She reaches for the jug on the shelf.",
            "I wait.",
            "“The code is copper,” Mira whispers.\n\n“Under the mill,” she adds.\n\n“Nobody else knows.”\n\nBrenna slams the door and stamps the snow off her boots. “Cold night!”",
        ]);
        let seen = shared_text(&h, 1);
        for kept in ["The ferry sank at dawn", "Rain taps the glass.", "She straightens. “Coffee?”", "The lamp gutters."] {
            assert!(seen.contains(kept), "{kept}: {seen}");
        }
        assert!(!seen.contains("aboard") && !seen.contains("knew Pell") && !seen.contains('…'), "{seen}");
        let seen = shared_text(&h, 3);
        assert!(!seen.contains("copper") && seen.contains("She pours.") && seen.contains("She pushes the cup over.") && seen.contains("“Milk?”"), "{seen}");
        // The rest of a whisper is still the whisper.
        let seen = shared_text(&h, 5);
        assert!(!seen.contains("copper") && !seen.contains("mill") && !seen.contains("Nobody") && seen.contains("“Cold night!”"), "{seen}");
        // A soft voice in the middle of open talk takes only its own words. A secret takes more.
        let h = told(&[
            "I sit down. “Did Pell give you trouble?”",
            "“P-Pell was... thorough,” she whispers, almost fondly. A cart rattles by outside. The cat stirs on the sill. “So many lists. He counts the spoons.” She pours the tea. “Pell means well.”",
            "I nod.",
            "She leans close and whispers. “The key is copper.” She looks at the lamp. The rain has stopped. The boards creak. “Under the mill.”",
        ]);
        let seen = shared_text(&h, 1);
        assert!(!seen.contains("thorough") && seen.contains("“So many lists. He counts the spoons.”") && seen.contains("“Pell means well.”"), "{seen}");
        let seen = shared_text(&h, 3);
        assert!(!seen.contains("copper") && !seen.contains("mill") && seen.contains("The rain has stopped."), "{seen}");
        // What it reads back has no stand-in for the words it can't see, and no empty reply.
        let read = |h: &[MessageIn], i| super::super::story::render_scene(h, i, &Default::default(), true);
        assert!(!read(&h, 1).contains("(private") && !read(&h, 1).contains('…'), "{}", read(&h, 1));
        let h = told(&["I whisper to Oda, “The key is copper.”", "“Copper,” Oda says.", "I tell Pell, “The sign is violet.”", "“Violet,” Pell says.\nBrenna wipes the bar."]);
        assert!(read(&h, 1).contains("too quietly") && !read(&h, 1).to_lowercase().contains("copper"));
        assert!(!read(&h, 3).contains('…') && !read(&h, 3).contains("(personal") && read(&h, 3).contains("Brenna wipes the bar."), "{}", read(&h, 3));
    }

    #[test]
    fn a_hidden_screen_stays_private_even_in_an_old_shared_note() {
        let note = format!("<outcome>Won.</outcome><memory when=\"then\"{}>I type back: “Copper.” Nobody else can see the screen.</memory>", super::super::story::SHARED);
        assert_eq!(shared_note(&note), "<outcome>Won.</outcome>");
    }

    #[test]
    fn a_shared_memory_outlives_company_and_a_personal_one_does_not() {
        let note = format!("<outcome>Won.</outcome>\n<memory when=\"earlier\"{}>\nThe Nautilus sank.\n</memory>\n<memory when=\"earlier\">\nOda hid the ring.\n</memory>\n<people>x</people>", super::super::story::SHARED);
        let left = shared_note(&note);
        assert!(left.contains("Nautilus") && left.contains("Won.") && !left.contains("ring") && !left.contains("<people>"), "{left}");
    }

    #[test]
    fn marked_private_content_never_crosses_the_boundary() {
        for raw in [
            "I nod. [PRIVATE]α [thought]β[/thought] λ[/Private] I wave.",
            "I nod. <secret>β\nλ</secret> I wave.",
            "I nod. [thought: λ] I wave.",
            "I nod.\nSelf-secret: β. λ\nI wave.",
            "I nod.\nSecrets:\nβ\nλ\n\nI wave.",
        ] {
            let mut t = raw.to_owned();
            project(&mut t);
            assert_eq!(t.split_whitespace().collect::<Vec<_>>().join(" "), "I nod. I wave.");
        }
        let mut t = "I nod. [private]Do not say λ".to_string();
        project(&mut t);
        assert_eq!(t.trim(), "I nod.");
    }
    #[test]
    fn spoken_and_unspoken_are_independent() {
        for raw in [
            "I think to myself, “the password is copper.” Then I whisper to Oda, “Ready.”",
            "“Copper,” I think. I say “Ready.”",
            "I wonder if copper will work, then I say “Ready.”",
            "*I secretly hope copper works.* I say “Ready.”",
            "I say “Ready.” I think about copper.",
            "I don't tell Oda about copper. I say “Ready.”",
            "I keep copper to myself. I say “Ready.”",
            "My real name is Copper. I say “Ready.”",
        ] {
            let mut t = raw.to_string();
            project(&mut t);
            assert!(!t.to_lowercase().contains("copper"), "{raw} -> {t}");
            assert_eq!(speech::spoken(&t), vec!["Ready."], "{raw} -> {t}");
        }
        for orig in ["I tell Oda, “I think the password is copper.”", "I tell Oda that my real name is Copper.", "I feel the wall for a hidden catch."] {
            let mut t = orig.to_string();
            project(&mut t);
            assert_eq!(t, orig);
        }
    }
    #[test]
    fn a_thought_never_takes_the_action_with_it() {
        let seen = |raw: &str| {
            let mut t = raw.to_string();
            project(&mut t);
            t
        };
        for same in [
            "I think I'll head to the market.", "I think I will buy two ales.", "I think we should go.", "I decide that I'm going to leave.", "I wish to buy a sword.", "I remember to lock the door.",
            "I take out my secret weapon.", "I look at the map and try to remember the way.",
        ] {
            assert_eq!(seen(same), same);
        }
        for (raw, left) in [
            ("I hope to find Oda, so I walk to the inn.", "I walk to the inn."),
            ("I wonder what is inside, so I open the chest.", "I open the chest."),
            ("I realize the door is locked and I kick it down.", "I kick it down."),
            ("I know that he is lying, and I draw my sword.", "I draw my sword."),
            ("I worry about her, but I run to the docks.", "I run to the docks."),
            ("Nobody knows me here, so I sit by the fire.", "I sit by the fire."),
            ("I remember the key and use it on the door.", "I use it on the door."),
            ("I imagine a wall of fire and cast it at the guards.", "I cast it at the guards."),
            ("I think about it, then grab the rope.", "I grab the rope."),
            ("I suspect a trap. I step back.", "I step back."),
        ] {
            assert_eq!(seen(raw), left, "{raw}");
        }
        // Still only thoughts, and nobody else's deeds become the player's.
        for private in [
            "I wonder if copper will work.", "I suspect he's lying, and I love her.", "I plan to rob the bank tonight.", "I decide that if he moves, I shoot him.", "My secret is copper.",
            "I wonder if Oda will pick the lock and open the vault.", "I imagine the guards open the gate and walk in.", "I silently think I'll kill him.", "I hope she stays, and I can't say it.",
        ] {
            assert_eq!(seen(private), "", "{private}");
        }
    }
}
