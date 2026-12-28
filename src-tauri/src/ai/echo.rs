//! Keeps the storyteller from telling the player's own turn back to them: their line spoken again,
//! or the deed they just wrote told once more. Works sentence by sentence through a whole reply,
//! after scenery, speaker headings and engine outcomes alike.
//!
//! What's taken out is gone from the story for good (the saved reply, the tracker and every later
//! turn read what the player saw), so the rule is strict: a sentence only goes when *nothing in it
//! is new*. Every word has to come from the player's own turn, or be one of the plain words for how
//! a thing is done ("slowly", "your voice soft"). One word that's neither, and the sentence stays:
//! "You turn to find a stranger in the doorway", "You open the chest to a stack of silver". When
//! only part of a sentence is a retelling, the rest is kept: "You say it as she draws a knife"
//! becomes "She draws a knife". A repeat that slips through costs a reroll. A lost event can't be
//! brought back.
use crate::world::{speech, words};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// The most of one sentence ever held back, in bytes.
const MAX: usize = 3072;

fn normal(text: &str) -> String {
    words::normalize(text).replace('\'', "")
}

fn list(words: &'static str) -> HashSet<&'static str> {
    words.split_whitespace().collect()
}

/// The same, by root, so every form of the word counts.
fn roots(words: &'static str) -> HashSet<String> {
    words.split_whitespace().map(root).collect()
}

/// Words that carry no news by themselves.
static PLAIN: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    list(concat!(
        "a an the i me my mine myself you your yours yourself we us our ours she her hers herself he him his himself they them their theirs themselves it its itself this that these those ",
        "is are was were be been being am im youre has have had having do does did will would shall can and or so then than as while when if of to in on at by for from with without within into onto ",
        "over under up down out off forward mid across around about against along between through toward towards near beside behind beneath above below back away again still just very too also both each other another own ",
        "there here where which who whom what how all some any more most much little bit even only once one two"
    ))
});

/// How a thing is done. Only words that could never matter on their own: nothing here may name a
/// thing, a place, a hurt, or anything someone else does.
static MANNER: LazyLock<HashSet<String>> = LazyLock::new(|| {
    roots(concat!(
        "breath tone word line question sentence syllable silence air moment heartbeat beat instant pause while time way ",
        "touch grip hold grasp embrace warmth heat pressure weight texture curve motion movement gesture step pace stride effort ease care intent purpose practice attention focus presence closeness ",
        "smile grin nod sigh laugh chuckle look glance expression shrug ",
        "soft gentle warm firm steady slow careful quiet calm low deep slight small tender tight loose smooth easy quick swift sure certain perfect genuine simple deliberate practiced natural casual familiar delicate ",
        "secure heavy full entire whole long short brief single cool even close closer comfortable thoughtful sincere honest earnest fond affectionate confident solemn serious playful rare measured timed effortless mindful cautious ready light ",
        "relief amusement affection sincerity concern worry patience tenderness kindness curiosity admiration resolve determination conviction confidence comfort reassurance ",
        "let allow keep linger settle rest soften disturb stillness finish speak lean tilt turn"
    ))
});

/// What a deed is done with, or to. Plain when it's somebody's ("your hand", "the back of her
/// neck"), and news when it isn't: "a hand", "the body", "a voice".
static BODY: LazyLock<HashSet<String>> = LazyLock::new(|| {
    roots("hand finger fingertip thumb palm knuckle wrist arm elbow shoulder chest lap knee foot feet boot sleeve eye gaze head face cheek jaw chin lip mouth throat neck temple forehead brow waist side body frame voice sound echo")
});

/// How a line was said. Plain only around a line that's theirs.
static VOICE: LazyLock<HashSet<String>> = LazyLock::new(|| {
    roots(concat!(
        "voice sound drop dip lower raise rise fall carry cut ring land hang feel thick rough hoarse dry weighted audible clear bright crisp husky shaky edge trace hint sentiment compliment awe wonder desire ",
        "emphasize dramatic flourish conversational bridge barely heavy answer statement remark comment quip joke tease humor warning promise"
    ))
});

/// What only the player's character does and only shows how they are. Never in the player's turn,
/// it isn't a retelling, but it's part of one when it stands right next to it.
static GESTURE: LazyLock<HashSet<String>> =
    LazyLock::new(|| roots("smile grin nod sigh laugh chuckle pause hesitate shrug blink blush tilt lean look glance gaze stare turn breathe exhale inhale swallow"));

/// Words that say how something went, or that the player learns something. A sentence with one of
/// these is never a mere retelling.
static HINGE: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    list(concat!(
        "but however instead though although despite until till before after because unless except yet suddenly not never no nothing nobody none cannot cant couldnt wont wouldnt doesnt didnt isnt arent wasnt ",
        "hear hears heard see sees saw seen notice notices noticing noted note notes noting sense senses smell smells taste tastes feel feels felt spot spots glimpse find finds finding found discover discovers ",
        "realize realizes recognize recognizes remember remembers learn learns know knows understand understands watch watches watching read reads reading reveal reveals revealing"
    ))
});

static SPEAK: LazyLock<HashSet<String>> = LazyLock::new(|| {
    roots(concat!(
        "say ask reply tell answer speak whisper murmur mutter add shout call yell assure inform promise declare announce explain offer begin start continue remark respond insist plead repeat echo demand joke tease ",
        "breathe laugh cry warn command interject confess scream protest exclaim chuckle agree admit suggest interrupt snap wonder state voice manage deliver utter mention comment blurt greet finish purr growl hiss"
    ))
});

/// Deeds told in other words. Sharing a row is the same deed; a word in none is only itself.
static ALIKE: LazyLock<Vec<HashSet<String>>> = LazyLock::new(|| {
    [
        "walk step go head move stride pace hurry rush run approach",
        "enter arrive",
        "set lower place put lay ease settle deposit",
        "hold carry cradle sweep lift scoop hoist raise gather",
        "catch grab grasp clasp clutch seize",
        "touch brush stroke caress trace pet pat fondle rub glide",
        "rest settle place press lay",
        "squeeze grip tighten",
        "wrap drape tuck",
        "wipe polish clean rub",
        "look glance gaze stare turn",
        "lean bend tilt",
        "smile grin smirk",
        "laugh chuckle",
        "tap rap knock",
        "hug embrace",
        "point gesture",
    ]
    .into_iter()
    .map(roots)
    .collect()
});

/// Deeds that change what's held, owned, open or hurt. That one was done is worth saying unless
/// the player's turn already did exactly that and nothing was left to the dice.
static WEIGHTY: LazyLock<HashSet<String>> = LazyLock::new(|| {
    roots(concat!(
        "take give hand pay buy sell steal drop throw open close shut unlock lock break attack strike shoot stab hit cut kill eat drink draw pick push pull swing ",
        "enter arrive reach return leave exit cross climb descend escape"
    ))
});

/// Someone or something else acting in the same sentence.
static CLAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?P<join>[,;]\s+(?:(?:and|then|so|while|as|when)\s+)?|\s+(?:and|while|as|when)\s+)",
        r"(?P<who>she|he|they|it|her|his|their|the|an?|\p{Lu}[\p{L}'’]+)\s"
    ))
    .unwrap()
});

/// The bare form of a word, near enough to compare two of them.
fn root(word: &str) -> String {
    let w = match word {
        "said" => "say",
        "told" => "tell",
        "went" | "gone" => "go",
        "held" => "hold",
        "took" | "taken" => "take",
        "gave" | "given" => "give",
        "stood" => "stand",
        "sat" => "sit",
        "began" | "begun" => "begin",
        "caught" => "catch",
        "swept" => "sweep",
        "laid" => "lay",
        "leant" => "lean",
        "spoke" | "spoken" => "speak",
        "ran" => "run",
        "left" => "leave",
        "paid" => "pay",
        "kept" => "keep",
        "broke" | "broken" => "break",
        "drew" | "drawn" => "draw",
        "fell" | "fallen" => "fall",
        "came" => "come",
        "brought" => "bring",
        "made" => "make",
        w => w,
    };
    let mut r = w.to_string();
    if let Some(s) = w.strip_suffix("ies").filter(|s| s.len() > 1) {
        r = format!("{s}y");
    } else if let Some(s) = w.strip_suffix("ied").filter(|s| s.len() > 1) {
        r = format!("{s}y");
    } else if let Some(s) = w.strip_suffix("ing").or_else(|| w.strip_suffix("ed")).filter(|s| s.len() > 2 && s.contains(['a', 'e', 'i', 'o', 'u', 'y'])) {
        r = s.into();
    } else if let Some(s) = w.strip_suffix('s').filter(|s| s.len() > 1 && !s.ends_with('s')) {
        r = s.into();
    }
    if r.len() > 3 && let Some(s) = r.strip_suffix('e') {
        r = s.into();
    }
    let mut end = r.chars().rev();
    if r.len() > 3 && let (Some(a), Some(b)) = (end.next(), end.next()) && a == b {
        r.pop();
    }
    r
}

/// Whether a word only says how: "slowly". Not every word that ends like one does.
fn adverb(w: &str) -> bool {
    w.len() > 3 && w.ends_with("ly") && !matches!(w, "family" | "ally" | "belly" | "bully" | "jelly" | "lily" | "reply" | "assembly" | "deadly" | "ghostly" | "bodily" | "sickly" | "elderly" | "suddenly")
}

struct Word<'a> {
    low: String,
    root: String,
    at: usize,
    end: usize,
    /// What stands between this word and the next.
    gap: &'a str,
    capital: bool,
}

fn tokens(text: &str) -> Vec<Word<'_>> {
    let mut spans = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        if c.is_alphanumeric() || (start.is_some() && matches!(c, '\'' | '’')) {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            spans.push((s, i));
        }
    }
    let mut out = Vec::with_capacity(spans.len());
    for (n, &(at, end)) in spans.iter().enumerate() {
        let low = text[at..end].to_lowercase().replace(['\'', '’'], "");
        let next = spans.get(n + 1).map_or(text.len(), |s| s.0);
        out.push(Word { root: root(&low), low, at, end, gap: &text[end..next], capital: text[at..end].starts_with(char::is_uppercase) });
    }
    out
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

fn capital(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

/// What to do with a sentence.
#[derive(Debug, PartialEq)]
enum Edit {
    Keep,
    /// Nothing but a gesture of the player's character: goes only with the retelling next to it.
    Gesture,
    /// The player's own turn again, less whatever in it was new.
    Retold(String),
}

/// Who a piece of narration is about.
#[derive(Clone, Copy, PartialEq)]
enum Who {
    Player,
    Other,
    Nobody,
}

#[derive(Default)]
struct Turn {
    /// What the player's character goes by as the one acting ("you"; "kai reed", "kai"), and what's theirs.
    names: Vec<String>,
    own: Vec<String>,
    first: bool,
    /// Roots of everything in the turn, and of what the player's character did in it.
    known: HashSet<String>,
    deeds: HashSet<String>,
    /// Each line they spoke, and all of it in one run: a reply cuts it up as it likes.
    quotes: Vec<Vec<String>>,
    said: Vec<String>,
    /// The whole turn, for a line they gave in their own narration ("I tell her I'm sorry").
    whole: Vec<String>,
    asked: bool,
    him: bool,
    her: bool,
    outcome: bool,
}

impl Turn {
    fn new(text: &str, perspective: &str, player: &str, outcome: bool) -> Self {
        let mut names: Vec<String> = Vec::new();
        let mut own: Vec<String> = Vec::new();
        match perspective {
            "first" => (names.push("i".into()), own.push("my".into())),
            "third" => ((), ()),
            _ => (names.push("you".into()), own.push("your".into())),
        };
        let name = normal(player).trim().to_owned();
        if !name.is_empty() {
            // The story calls them by their first name as readily as by all of it.
            let given = name.split_whitespace().next().unwrap_or("");
            let alone = given.len() > 1 && !PLAIN.contains(given) && !matches!(given, "dr" | "mr" | "mrs" | "ms" | "sir" | "lady" | "lord" | "captain" | "doctor" | "agent" | "sergeant" | "old" | "young" | "saint" | "st");
            for n in [Some(name.as_str()), alone.then_some(given)].into_iter().flatten() {
                if !names.iter().any(|x| x == n) {
                    names.push(n.into());
                    own.push(format!("{n}s"));
                }
            }
        }
        let spoken: Vec<String> = speech::spoken(text);
        let quotes: Vec<Vec<String>> = spoken.iter().map(|q| normal(q).split_whitespace().map(String::from).collect()).collect();
        let bare = speech::without(text);
        let all = tokens(text);
        let has = |list: &[&str]| all.iter().any(|w| list.contains(&w.low.as_str()));
        Self {
            first: perspective == "first",
            known: all.iter().map(|w| w.root.clone()).chain(name.split_whitespace().map(root)).collect(),
            deeds: bare.split(['.', '!', '?', ';', '\n']).flat_map(deeds).collect(),
            whole: all.iter().map(|w| w.low.clone()).collect(),
            said: quotes.iter().flatten().cloned().collect(),
            asked: spoken.iter().any(|q| q.contains('?')),
            him: has(&["he", "him", "his"]),
            her: has(&["she", "her", "hers"]),
            quotes,
            names,
            own,
            outcome,
        }
    }

    /// Whether these are the player's own words again, whole or in part, give or take a mended one.
    fn spoke(&self, line: &str) -> bool {
        self.repeats(line, &self.said)
    }

    fn repeats(&self, line: &str, said: &[String]) -> bool {
        let line = normal(line);
        let line: Vec<&str> = line.split_whitespace().collect();
        let n = line.len();
        if n < 3 {
            // A word or two of a longer line is anybody's, unless the line opens or closes with them.
            return n > 0 && self.quotes.iter().any(|q| q.len() >= n && (q[..n].iter().eq(line.iter()) || q[q.len() - n..].iter().eq(line.iter())));
        }
        // The most words both have in the same order, anywhere in what was said, close together.
        let room = n + n / 3 + 1;
        (0..said.len()).any(|from| {
            let part = &said[from..said.len().min(from + room)];
            if part.first().map(String::as_str) != Some(line[0]) && part.first().map(String::as_str) != Some(line[1]) {
                return false;
            }
            let mut row = vec![0usize; part.len() + 1];
            for w in &line {
                let mut diagonal = 0;
                for (j, s) in part.iter().enumerate() {
                    let above = row[j + 1];
                    row[j + 1] = if s == w { diagonal + 1 } else { above.max(row[j]) };
                    diagonal = above;
                }
            }
            row[part.len()] * 4 >= n * 3
        })
    }

    /// The words after the player's name, and whether the name was only the owner of the subject
    /// ("your hand").
    fn subject(&self, w: &[Word]) -> Option<(usize, bool)> {
        let starts = |name: &str| {
            let n = name.split(' ').count();
            (w.len() > n && w.iter().zip(name.split(' ')).all(|(w, x)| w.low == x)).then_some(n)
        };
        self.names.iter().find_map(|n| starts(n).map(|n| (n, false))).or_else(|| self.own.iter().find_map(|n| starts(n).map(|n| (n, true))))
    }

    fn mine(&self, low: &str) -> bool {
        self.names.iter().any(|n| n == low) || self.own.iter().any(|n| n == low)
    }

    /// Whether the text says anything the player's turn didn't.
    /// `told`: the text is what stands around a line of theirs.
    fn news(&self, text: &str, told: bool) -> bool {
        let w = tokens(text);
        let clause = |i: usize| i == 0 || w[i - 1].gap.contains(',');
        // The last word before the next comma.
        let stop = |i: usize| (i..w.len()).find(|&j| w[j].gap.contains(',')).unwrap_or(w.len() - 1);
        let someone = |a: usize, b: usize| w[a..=b].iter().any(|x| matches!(x.low.as_str(), "she" | "he" | "they" | "who") || HINGE.contains(x.low.as_str()) || (x.capital && !self.mine(&x.low)));
        if text.contains([':', '—', '[', ']']) {
            return true;
        }
        if self.her && !self.him && w.iter().any(|x| matches!(x.low.as_str(), "he" | "him" | "his")) || self.him && !self.her && w.iter().any(|x| matches!(x.low.as_str(), "she" | "her" | "hers")) {
            return true;
        }
        let mut i = 0;
        while i < w.len() {
            let x = &w[i];
            let next = w.get(i + 1).map_or("", |n| n.low.as_str());
            // "careful so as not to wake her"
            if x.low == "so" && next == "as" && w.get(i + 2).is_some_and(|n| n.low == "not") {
                i += 3;
                continue;
            }
            // "murmur", "your voice low", when it's a line of theirs that's being given.
            if told && (SPEAK.contains(&x.root) || VOICE.contains(&x.root)) {
                i += 1;
                continue;
            }
            if HINGE.contains(x.low.as_str()) {
                return true;
            }
            // "like a prize": a picture, not a thing.
            if x.low == "like" && matches!(next, "a" | "an") && !someone(i, stop(i)) {
                i = stop(i) + 1;
                continue;
            }
            // ", a casual, proprietary gesture": what the deed amounted to.
            if clause(i) && i > 0 && matches!(x.low.as_str(), "a" | "an") {
                let head = (i + 1..w.len().min(i + 6)).find(|&j| matches!(w[j].low.as_str(), "gesture" | "move" | "motion" | "movement" | "touch" | "bridge"));
                if let Some(head) = head
                    && !someone(i, head)
                    && !w[i + 1..head].iter().any(|x| PLAIN.contains(x.low.as_str()))
                {
                    i = head + 1;
                    continue;
                }
            }
            // "knuckles cold": the player's own, after "your" or a comma. Hers would be a clue.
            if x.low == "cold" && i > 0 && BODY.contains(&w[i - 1].root) && w[i - 1].gap == " " && (i == 1 || w[i - 2].gap.contains(',') || self.own.contains(&w[i - 2].low)) {
                i += 1;
                continue;
            }
            // "You open the door to a laugh", "a hand", "the body": not somebody's, so it's something.
            let first = |from: usize| {
                let end = stop(from);
                !(from..=end.min(from + 3)).any(|j| self.known.contains(&w[j].root) && !PLAIN.contains(w[j].low.as_str()))
            };
            if matches!(x.low.as_str(), "a" | "an") && i > 0 && i + 1 < w.len() && matches!(w[i - 1].low.as_str(), "to" | "at" | "on" | "onto" | "from" | "by" | "over" | "behind" | "under" | "beside" | "near" | "and") && first(i + 1) {
                return true;
            }
            if BODY.contains(&x.root) && !self.known.contains(&x.root) {
                let whose = w[..i].iter().rev().take(4).find(|p| matches!(p.low.as_str(), "a" | "an" | "the") || matches!(p.low.as_str(), "your" | "my" | "her" | "his" | "their" | "its" | "our") || self.own.contains(&p.low));
                // ", knuckles cold": a body named right after a comma is still the player's.
                let plain = whose.is_some_and(|p| !matches!(p.low.as_str(), "a" | "an" | "the")) || i > 0 && clause(i) && matches!(x.root.as_str(), "knuckl" | "finger" | "ey" | "eye" | "head" | "arm" | "shoulder" | "lip" | "voic");
                if !plain && next != "of" {
                    return true;
                }
                i += 1;
                continue;
            }
            let old = PLAIN.contains(x.low.as_str()) || adverb(&x.low) || self.mine(&x.low) || self.known.contains(&x.root) || MANNER.contains(&x.root) || self.did(&x.root);
            if !old {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Whether the player's character did this in their turn, in these words or near ones.
    fn did(&self, verb: &str) -> bool {
        self.deeds.contains(verb) || ALIKE.iter().any(|row| row.contains(verb) && row.iter().any(|v| self.deeds.contains(v)))
    }

    /// The deed in a clause that has the player's character for its subject.
    fn deed(&self, w: &[Word], from: usize, body: bool) -> Option<Edit> {
        let rest = &w[from..];
        let mut at = rest.iter().position(|x| !adverb(&x.low) && !matches!(x.low.as_str(), "then" | "just" | "still" | "both" | "own"))?;
        if body {
            // "your free hand settles": the first word past the body that isn't about it.
            let part = rest.iter().position(|x| matches!(x.root.as_str(), "hand" | "finger" | "thumb" | "palm" | "knuckl" | "arm" | "sleev" | "boot" | "foot" | "feet" | "ey" | "gaz" | "head" | "lip" | "eye" | "gaze"))?;
            if part > at + 1 {
                return None;
            }
            at = part + 1 + rest[part + 1..].iter().position(|x| !adverb(&x.low))?;
        }
        let mut verb = &rest.get(at)?.root;
        // "you begin to walk", "you continue stroking"
        if matches!(verb.as_str(), "begin" | "start" | "continu" | "keep") && let Some(next) = rest[at + 1..].iter().find(|x| x.low != "to" && !adverb(&x.low)) {
            verb = &next.root;
        }
        if WEIGHTY.contains(verb) {
            return (self.deeds.contains(verb) && !self.outcome).then(|| Edit::Retold(String::new()));
        }
        if self.did(verb) {
            return Some(Edit::Retold(String::new()));
        }
        (!body && GESTURE.contains(verb)).then_some(Edit::Gesture)
    }

    /// Splits off the first clause where someone or something else acts, when it can stand alone.
    fn split<'a>(&self, text: &'a str) -> Option<(&'a str, &'a str)> {
        for c in CLAUSE.captures_iter(text) {
            let (join, who) = (c.name("join")?, c.name("who")?);
            let tail = text[who.start()..].trim();
            let head = text[..join.start()].trim();
            let link = join.as_str().trim_matches([',', ';', ' ']);
            let w = tokens(tail);
            if self.subject(&w).is_some() || head.rsplit(' ').next().is_some_and(|x| matches!(x, "well" | "soon" | "long" | "far" | "much" | "such" | "same" | "so" | "just")) {
                continue;
            }
            let acts = match who.as_str() {
                // Nothing is left to say what "it" was.
                "it" | "It" => false,
                "she" | "he" | "they" => w.len() > 1 && !matches!(w[1].low.as_str(), "and" | "or"),
                name => {
                    // A name, or "the lamp on the wall": the verb has to show itself.
                    let from = if name.starts_with(char::is_uppercase) { 1 } else { 2 };
                    let shown = w.iter().enumerate().take(9).skip(from).any(|(i, x)| {
                        let after = w.get(i + 1).map_or("", |n| n.low.as_str());
                        matches!(x.low.as_str(), "is" | "are" | "was" | "were" | "has" | "had")
                            || (x.low.ends_with('s') && !x.low.ends_with("ss") || x.low.ends_with("ed"))
                                && !tail[x.at..x.end].contains(['\'', '’'])
                                && !PLAIN.contains(x.low.as_str())
                                && x.gap == " "
                                && (from == 1 && i == 1 || matches!(name, "a" | "an") && after != "of" && after != "and" || !matches!(after, "" | "of" | "and" | "or" | "by" | "with" | "in" | "at" | "on" | "from" | "that" | "which" | "who"))
                            // "as the door opens." at the very end, after a word that needs a verb.
                            || i + 1 == w.len() && matches!(link, "as" | "while" | "when") && (x.low.ends_with('s') || x.low.ends_with("ed"))
                    });
                    // "the sword and the two guards" joins things, not deeds.
                    shown && (join.as_str().contains([',', ';']) && !link.is_empty() || matches!(link, "as" | "while" | "when"))
                }
            };
            if acts {
                return Some((head, tail));
            }
        }
        None
    }

    /// A stretch of narration that retells the player, less what's new in it. None: it's news.
    fn less(&self, text: &str, told: bool) -> Option<String> {
        if !self.news(text, told) {
            return Some(String::new());
        }
        let (head, tail) = self.split(text)?;
        (!self.news(head, told)).then(|| capital(tail))
    }

    /// Whose line a quotation is, by the words that come before it or after it.
    fn speaker(&self, before: &str, after: &str) -> Who {
        let other = |w: &[Word], i: usize| {
            matches!(w[i].low.as_str(), "she" | "he" | "they")
                || w[i].capital && i + 1 < w.len() && w[i].gap == " " && !PLAIN.contains(w[i].low.as_str()) && {
                    let next = &w[i + 1].low;
                    next.ends_with('s') || next.ends_with("ed") || adverb(next) || next == "said" || next == "told"
                }
        };
        let a = tokens(after);
        if let Some((_, body)) = self.subject(&a) {
            return if !body || a.get(1).is_some_and(|w| matches!(w.low.as_str(), "voice" | "words" | "question")) { Who::Player } else { Who::Nobody };
        }
        if !a.is_empty() && (other(&a, 0) || SPEAK.contains(&a[0].root)) {
            return Who::Other;
        }
        let b = tokens(before);
        // "Kai's voice echoes as he calls"
        if let Some((n, true)) = self.subject(&b) && matches!(b[n].low.as_str(), "voice" | "words" | "question") {
            return Who::Player;
        }
        for i in (0..b.len()).rev() {
            if let Some((_, body)) = self.subject(&b[i..]) {
                let says = b[i..].iter().any(|w| SPEAK.contains(&w.root) || matches!(w.low.as_str(), "voice" | "words" | "question"));
                // "your hand" on the way back to who's acting.
                if body && !says {
                    continue;
                }
                return if says { Who::Player } else { Who::Nobody };
            }
            if other(&b, i) {
                return Who::Other;
            }
        }
        Who::Nobody
    }

    /// Whether most of what's quoted here is the player's.
    fn theirs(&self, quotes: &[String]) -> bool {
        let count = |q: &String| normal(q).split_whitespace().count();
        let all: usize = quotes.iter().map(count).sum();
        let own: usize = quotes.iter().filter(|q| self.spoke(q)).map(count).sum();
        all > 0 && (own * 4 >= all * 3 || self.spoke(&quotes.join(" ")))
    }

    /// A sentence with speech in it.
    fn line(&self, text: &str, quotes: &[String], context: &Context) -> Edit {
        let pieces = speech::pieces(text);
        let outside: String = pieces.iter().filter(|p| !p.0).map(|p| p.1).collect::<Vec<_>>().join(" ");
        if !outside.contains(char::is_alphanumeric) {
            return self.bare(quotes, context);
        }
        let whole = quotes.join(" ");
        if !self.theirs(quotes) && !(normal(&whole).split_whitespace().count() >= 5 && self.repeats(&whole, &self.whole)) {
            return Edit::Keep;
        }
        let first = pieces.iter().position(|p| p.0).unwrap_or(0);
        let before = if first == 0 { "" } else { pieces[0].1 };
        let after = pieces.get(first + 1).map_or("", |p| p.1);
        let w = tokens(before);
        // "As you ask, “...,” she looks up": what follows is the rest of the sentence, not whose line it was.
        let framed = w.len() > 1 && matches!(w[0].low.as_str(), "as" | "when" | "while" | "after") && self.subject(&w[1..]).is_some();
        if self.speaker(before, if framed { "" } else { after }) != Who::Player {
            return Edit::Keep;
        }
        if before.is_empty() {
            // “Is anyone there?” you call, and a lantern flares on the stairs.
            let told = outside.split_whitespace().collect::<Vec<_>>().join(" ").replace(" ,", ",").replace(",,", ",");
            let told = told.trim_start_matches([',', ' ']);
            if let Some(rest) = self.less(told, true) {
                return Edit::Retold(rest);
            }
            // "you say, and you step over the body"
            static THEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i),\s+(?:and|then|and then)\s+").unwrap());
            for m in THEN.find_iter(told) {
                let tail = told[m.end()..].trim();
                if self.subject(&tokens(tail)).is_some() && !self.news(&told[..m.start()], true) {
                    return Edit::Retold(match self.filter(tail, context) {
                        Edit::Retold(rest) => rest,
                        _ => capital(tail),
                    });
                }
            }
            // Something in how it was said is new: only the words themselves go.
            return if self.subject(&tokens(told)).is_some_and(|s| !s.1) { Edit::Retold(capital(&told.replace(" .", "."))) } else { Edit::Keep };
        }
        let last = pieces.iter().rposition(|p| p.0).unwrap_or(0);
        let rest = pieces.get(last + 1).map_or("", |p| p.1).trim().trim_start_matches([',', ' ']);
        if framed && tokens(rest).len() > 2 {
            // “When you ask, “Who's there?” the lamp goes out.”
            return if self.news(before, true) { Edit::Keep } else { Edit::Retold(capital(rest)) };
        }
        let joined = format!("{} {rest}", before.trim_end_matches([',', ' ', ':']));
        if let Some(rest) = self.less(joined.trim(), true) {
            return Edit::Retold(rest);
        }
        // "You step over the body and ask, “Who did this?”": the step is new, the words aren't.
        static ASKED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:,\s+(?:and\s+)?|\s+and\s+|,?\s+as\s+(?:you|i|he|she|they|\p{Lu}\p{L}+)\s+)(?:then\s+)?(?:\w+ly\s+)?(?P<verb>\p{L}+)(?:\s+\w+ly)?\s*[,:]?\s*$").unwrap());
        if tokens(rest).is_empty()
            && let Some(c) = ASKED.captures(before)
            && SPEAK.contains(&root(&c["verb"].to_lowercase()))
        {
            return Edit::Retold(format!("{}.", before[..c.get(0).unwrap().start()].trim_end()));
        }
        Edit::Keep
    }

    /// A line with nobody's name to it.
    fn bare(&self, quotes: &[String], context: &Context) -> Edit {
        let retold = Edit::Retold(String::new());
        if context.player_part {
            return retold;
        }
        if context.tagged || context.repeated || !quotes.iter().all(|q| self.spoke(q)) {
            return Edit::Keep;
        }
        // "“Psycho stuff?” Mira laughs.": what the player stated, asked back at them.
        if !self.asked && quotes.iter().any(|q| q.trim_end().ends_with('?')) {
            return Edit::Keep;
        }
        let count: usize = quotes.iter().map(|q| normal(q).split_whitespace().count()).sum();
        let sure = if context.other { 6 } else if context.recent { 1 } else { 3 };
        if count >= sure || context.sounded { retold } else { Edit::Keep }
    }

    fn filter(&self, text: &str, context: &Context) -> Edit {
        let quotes = speech::spoken(text);
        if !quotes.is_empty() {
            return self.line(text, &quotes, context);
        }
        if text.contains(['"', '“', '«']) || context.tagged && self.first {
            return Edit::Keep;
        }
        let w = tokens(text);
        if w.is_empty() {
            return Edit::Keep;
        }
        // What's left of a retelling: "It's a rare sound." "The question hangs in the air."
        let lead = (w[0].low.as_str(), w.get(1).map_or("", |x| x.low.as_str()));
        if matches!(lead, ("its", "a" | "an") | ("the", "sound" | "words" | "word" | "question" | "movement" | "motion" | "gesture" | "contact")) {
            let sound = w.last().filter(|x| lead.0 == "its" && x.low == "sound").map_or(text.len(), |x| x.at);
            return if self.news(&text[..sound], false) { Edit::Keep } else { Edit::Gesture };
        }
        // "A quiet laugh escapes you."
        if matches!(lead.0, "a" | "an") {
            let slips = w.iter().position(|x| matches!(x.low.as_str(), "escapes" | "leaves" | "slips" | "crosses"));
            return match slips {
                Some(i) if w[i + 1..].iter().any(|x| self.mine(&x.low)) && !self.news(&text[..w[i].at], false) && !self.news(&text[w[i].end..], false) => Edit::Gesture,
                _ => Edit::Keep,
            };
        }
        if let Some((from, body)) = self.subject(&w) {
            // "“Who's there?” Kai calls.": the line went, and so does whose it was.
            if context.unnamed && !body && w[from..].iter().find(|x| !adverb(&x.low)).is_some_and(|x| SPEAK.contains(&x.root)) {
                return self.less(text, true).map_or(Edit::Keep, Edit::Retold);
            }
            return self.told(text, &w, from, body);
        }
        // "Then you nod." "And you hold her."
        if matches!(lead.0, "then" | "and" | "still") || adverb(lead.0) {
            return match self.subject(&w[1..]) {
                Some((from, body)) => self.told(text, &w[1..], from, body),
                None => Edit::Keep,
            };
        }
        let skip = match lead {
            ("as" | "when" | "while", _) => 1,
            ("the", "moment") => 2,
            _ => 0,
        };
        // "With a nod, you ...", "Smiling, you ..."
        let intro = matches!(lead.0, "with" | "without") || lead.0.ends_with("ing");
        let framed = skip > 0 && self.subject(&w[skip..]).is_some();
        if !framed && !intro {
            return Edit::Keep;
        }
        // Where the main clause begins: the first comma after which somebody acts.
        for (i, _) in text.match_indices(',') {
            let main = text[i + 1..].trim_start();
            let m = tokens(main);
            if m.is_empty() {
                break;
            }
            let player = self.subject(&m).filter(|s| framed || !s.1).is_some();
            let acts = player || framed && self.split(&format!("thus, as {main}")).is_some_and(|(_, t)| t.len() == main.trim_end().len());
            if !acts {
                continue;
            }
            let head = &text[..i];
            let manner = intro && w.len() > 3 && w[1].low != "the" && w[2..w.len().min(5)].iter().any(|x| matches!(x.low.as_str(), "ease" | "care" | "smile" | "nod" | "sigh" | "tenderness" | "grace" | "patience"))
                && !w.iter().take_while(|x| x.at < i).any(|x| HINGE.contains(x.low.as_str()) || matches!(x.low.as_str(), "she" | "he" | "they"));
            let (from, _) = self.subject(&w[skip..]).unwrap_or_default();
            let spoke = framed && w.get(skip + from).is_some_and(|x| SPEAK.contains(&x.root) || x.low == "voice") && !self.said.is_empty();
            if self.news(head, spoke) && !manner {
                return Edit::Keep;
            }
            if framed && !player {
                let (from, body) = self.subject(&w[skip..]).unwrap_or_default();
                return if spoke || matches!(self.deed(&w[skip..], from, body), Some(Edit::Retold(_))) { Edit::Retold(capital(main)) } else { Edit::Keep };
            }
            return match self.filter(main, context) {
                Edit::Keep if framed => {
                    let (from, body) = self.subject(&w[skip..]).unwrap_or_default();
                    if matches!(self.deed(&w[skip..], from, body), Some(Edit::Retold(_))) { Edit::Retold(capital(main)) } else { Edit::Keep }
                }
                edit => edit,
            };
        }
        Edit::Keep
    }

    /// A sentence whose subject is the player's character.
    fn told(&self, text: &str, w: &[Word], from: usize, body: bool) -> Edit {
        match self.deed(w, from, body) {
            Some(Edit::Retold(_)) => self.less(text, false).map_or(Edit::Keep, Edit::Retold),
            Some(Edit::Gesture) if !self.news(text, false) => Edit::Gesture,
            _ => Edit::Keep,
        }
    }

    /// Whether a sentence that opens like this can turn out to be one of those. Anything else is
    /// shown as it's written.
    fn candidate(&self, text: &str) -> bool {
        if text.starts_with(['"', '“', '«', '[']) {
            return true;
        }
        let Some((first, rest)) = text.split_once(char::is_whitespace) else { return true };
        let first = normal(first.trim_matches(['*', '_']));
        let first = first.trim();
        if first == "the" {
            let Some((second, _)) = rest.trim_start().split_once(char::is_whitespace) else { return true };
            return matches!(second, "moment" | "sound" | "words" | "word" | "question" | "movement" | "motion" | "gesture" | "contact");
        }
        matches!(first, "as" | "when" | "while" | "then" | "and" | "still" | "with" | "without" | "a" | "an" | "its")
            || first.ends_with("ly")
            || first.ends_with("ing")
            || self.names.iter().chain(&self.own).any(|n| n.split(' ').next() == Some(first))
    }
}

/// What the player's character did in one sentence of their turn, as roots. Someone else's deeds
/// ("I watch Mira open it"), what they only try, plan or won't do, and speech are left out: the
/// reply saying how those went is news.
fn deeds(sentence: &str) -> Vec<String> {
    let w = tokens(sentence);
    let mut out = Vec::new();
    // Whoever the clause is about: the player, unless somebody else is named.
    let mut theirs = true;
    for (i, x) in w.iter().enumerate() {
        let low = x.low.as_str();
        if matches!(low, "try" | "tries" | "trying" | "tried" | "attempt" | "attempting" | "want" | "wanting" | "hope" | "hoping" | "if" | "would" | "could" | "might" | "should" | "will" | "ill" | "gonna" | "plan" | "planning" | "not" | "never" | "dont" | "didnt" | "cant" | "cannot" | "wont" | "without" | "refuse" | "almost" | "nearly" | "about") {
            // "holding her about the waist" is still holding her: only what follows is in doubt.
            if low != "about" || w.get(i + 1).is_some_and(|n| n.low == "to") {
                break;
            }
        }
        match low {
            "i" | "we" | "im" | "ive" => {
                theirs = true;
                continue;
            }
            "she" | "he" | "they" | "it" | "you" | "who" | "which" => {
                theirs = false;
                continue;
            }
            _ => {}
        }
        // "my hand on the gate"
        if theirs && BODY.contains(&x.root) && i > 0 && w[i - 1].low == "my" && w.get(i + 1).is_some_and(|n| matches!(n.low.as_str(), "on" | "at" | "in" | "against" | "over" | "around")) {
            out.push("rest".into());
        }
        if PLAIN.contains(low) || adverb(low) {
            continue;
        }
        // The word before it that isn't about how.
        let before = w[..i].iter().rev().find(|x| !adverb(&x.low) && !matches!(x.low.as_str(), "then" | "just" | "both" | "now" | "finally" | "keep" | "keeps" | "start" | "begin" | "go"));
        let does = match before {
            None => true,
            Some(b) if b.gap.contains([',', ':']) => theirs,
            Some(b) => match b.low.as_str() {
                "i" | "we" | "im" => true,
                "and" | "then" | "as" | "while" | "to" | "am" | "are" => theirs,
                // "my hand rests", "my other hand goes"
                _ if low.ends_with("ing") => theirs,
                _ => BODY.contains(&b.root) && w[..i].iter().rev().take(4).any(|x| x.low == "my"),
            },
        };
        if does {
            out.push(x.root.clone());
        }
    }
    out
}

/// Whether the player's instructions for a rewrite ask for their own turn not to be told again:
/// "Do not repeat my dialogue", "stop speaking for me".
pub(super) fn unwanted(instructions: &str) -> bool {
    static AGAIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(?:(?:do(?:n['’]?t| not)|stop|without|never|no|quit|avoid|not|remove|less|cut(?: out)?)\s+(?:\p{L}+\s+){0,3}?(?:repeat\w*|re-?tell\w*|echo\w*|re-?stat\w*|recap\w*|parrot\w*)",
            r"|(?:do(?:n['’]?t| not)|stop|without|never|quit|avoid|not|remove|cut(?: out)?|leave out|take out|delete)\s+(?:\p{L}+\s+){0,3}?(?:my|user['’]?s?)\s+(?:\p{L}+\s+)?(?:own\s+)?(?:dialogue|dialog|words|lines?|speech|actions?|turn|message)",
            r"|(?:do(?:n['’]?t| not)|stop|without|never|quit|avoid|not)\s+(?:\p{L}+\s+){0,2}?(?:speak\w*|talk\w*|act\w*|writ\w+|decid\w+|control\w*|play\w*)\s+(?:for|as)\s+(?:me|my|user))\b"
        ))
        .unwrap()
    });
    AGAIN.is_match(&instructions.replace(['{', '}'], ""))
}

/// A rewritten passage without the player's own turn told again, or None when that was all it
/// was. A passage that already had it, rewritten with no word against it, is the player's to keep.
pub(super) fn rewritten(player: &str, perspective: &str, name: &str, instructions: &str, original: &str, text: String) -> Option<String> {
    let asked = unwanted(instructions);
    let less = |s: &str| Narration::new(player, perspective, name, !asked).push(s.into(), true);
    if !asked && less(original).trim() != original.trim() {
        return Some(text);
    }
    let out = less(&text).trim().to_string();
    (!out.is_empty()).then_some(out)
}

/// What stands around a sentence.
#[derive(Default)]
struct Context {
    /// Under somebody else's name.
    tagged: bool,
    /// Under the player's.
    player_part: bool,
    /// The last thing in the reply was a retelling.
    recent: bool,
    /// And it was a line with nobody's name to it.
    unnamed: bool,
    /// Somebody else has just done something in this paragraph, so an unnamed line is likely theirs.
    other: bool,
    /// What follows says who repeats the line, or that it was the player's.
    repeated: bool,
    sounded: bool,
}

#[derive(Default)]
pub(super) struct Narration {
    turn: Option<Turn>,
    held: String,
    emitted: usize,
    gap: String,
    /// Gestures waiting to see whether a retelling follows, each with the space before it.
    waiting: String,
    /// Everything so far, while none of it has been shown.
    raw: String,
    recent: bool,
    unnamed: bool,
    shown: bool,
    tagged: bool,
    player_part: bool,
    other: bool,
    newlines: usize,
}

impl Narration {
    pub fn new(text: &str, perspective: &str, player: &str, outcome: bool) -> Self {
        if speech::is_ooc(text) {
            return Self::default();
        }
        Self { turn: Some(Turn::new(text, perspective, player, outcome)), ..Self::default() }
    }

    pub fn reset(&mut self) {
        *self = Self { turn: self.turn.take(), ..Self::default() }
    }

    /// The reply as it was written, when nothing in it was more than a retelling.
    pub fn unshown(&mut self) -> String {
        if self.shown { String::new() } else { std::mem::take(&mut self.raw) }
    }

    pub fn push(&mut self, chunk: String, last: bool) -> String {
        let Some(turn) = &self.turn else { return chunk };
        self.held.push_str(&chunk);
        if !self.shown {
            self.raw.push_str(&chunk);
        }
        let mut out = String::new();
        loop {
            if self.emitted == 0 {
                let gap = self.held.len() - self.held.trim_start().len();
                if gap != 0 {
                    let ws = &self.held[..gap];
                    self.newlines += ws.matches('\n').count();
                    if self.newlines > 0 {
                        self.other = false;
                    }
                    if self.newlines >= 2 {
                        self.player_part = false;
                    }
                    if (self.shown || !self.waiting.is_empty()) && (self.gap.is_empty() || ws.contains('\n') && !self.gap.contains("\n\n")) {
                        if ws.contains('\n') && !self.gap.contains('\n') {
                            self.gap.clear()
                        }
                        self.gap.push_str(ws);
                        if self.gap.matches('\n').count() >= 2 {
                            self.gap = "\n\n".into()
                        }
                    }
                    self.held.drain(..gap);
                }
            }
            if self.held.is_empty() {
                break;
            }
            self.newlines = 0;
            let end = sentence(&self.held, last);
            // A space after a closing quote can still be followed by a
            // speech tag. Do not commit the separator before its boundary.
            let len = end.unwrap_or_else(|| self.held.trim_end().len());
            let s = &self.held[..len];
            let candidate = self.emitted == 0 && (self.player_part || turn.candidate(s));
            if end.is_none() && candidate && len < MAX {
                break;
            }
            let mut edit = Edit::Keep;
            if candidate && len < MAX {
                let mut context = Context { tagged: self.tagged, player_part: self.player_part, recent: self.recent, unnamed: self.unnamed, other: self.other, ..Context::default() };
                let mut body = s;
                let mut heading = false;
                if let Some((label, suffix)) = s.strip_prefix('[').and_then(|s| s.split_once(']')) {
                    let who = normal(label);
                    let you = suffix.trim_start().strip_prefix("(You)");
                    let named = matches!(who.trim(), "you" | "player") || turn.names.iter().any(|n| n == who.trim());
                    self.player_part = named || you.is_some();
                    self.tagged = !self.player_part && !matches!(who.trim(), "scene" | "narrator");
                    self.other = false;
                    context.player_part = self.player_part;
                    heading = true;
                    body = you.unwrap_or(suffix).trim();
                }
                if heading {
                    // The player's name goes. What stands beside it is read like the rest of their part.
                    if self.player_part {
                        edit = match turn.filter(body, &context) {
                            Edit::Keep if !body.is_empty() => Edit::Retold(body.into()),
                            Edit::Retold(rest) => Edit::Retold(rest),
                            _ => Edit::Retold(String::new()),
                        };
                    }
                } else {
                    // An unnamed line can be somebody asking it back. Wait for what comes after it.
                    if s.starts_with(['"', '“']) && speech::pieces(s).iter().all(|p| p.0 || p.1.trim().is_empty()) && speech::spoken(s).iter().any(|q| turn.spoke(q)) {
                        let following = self.held[len..].trim_start_matches([' ', '\t']);
                        if !last && !following.contains('\n') && sentence(following, last).is_none() && following.len() < MAX {
                            break;
                        }
                        let next = following.split('\n').next().unwrap_or("");
                        let next = &next[..sentence(next, true).unwrap_or(next.len())];
                        let w = tokens(next);
                        let about = turn.subject(&w).is_some();
                        context.repeated = !about && !next.starts_with(['"', '“', '[']) && w.iter().take(6).any(|x| SPEAK.contains(&x.root)) && !matches!(w.first().map(|x| x.low.as_str()), Some("the" | "your"));
                        context.sounded = about && w.iter().take(4).any(|x| SPEAK.contains(&x.root))
                            || matches!(w.first().map(|x| x.low.as_str()), Some("the")) && matches!(w.get(1).map(|x| x.low.as_str()), Some("sound" | "words" | "word")) && w.iter().any(|x| turn.mine(&x.low));
                    }
                    edit = turn.filter(s, &context);
                    if self.player_part && edit == Edit::Gesture {
                        edit = Edit::Retold(String::new());
                    }
                }
            }
            if end.is_some() || edit != Edit::Keep {
                // Whether the paragraph is now somebody else's.
                let w = tokens(&self.held[..len]);
                self.other = match w.first() {
                    Some(x) if self.held.starts_with(['"', '“']) => self.other && x.low.is_empty(),
                    Some(x) => matches!(x.low.as_str(), "she" | "he" | "they" | "her" | "his") || w.len() > 1 && x.capital && !PLAIN.contains(x.low.as_str()) && !turn.mine(&x.low) && !adverb(&x.low) && w[1].root != w[1].low,
                    None => false,
                };
            }
            self.unnamed = edit != Edit::Keep && self.held.starts_with(['"', '“']) && self.held[..len].ends_with(['"', '”']);
            match edit {
                Edit::Keep => {
                    out.push_str(&std::mem::take(&mut self.waiting));
                    out.push_str(&std::mem::take(&mut self.gap));
                    out.push_str(&self.held[self.emitted..len]);
                    self.shown = true;
                    self.recent = false;
                }
                Edit::Gesture if self.recent => {}
                Edit::Gesture => {
                    self.waiting.push_str(&std::mem::take(&mut self.gap));
                    self.waiting.push_str(&self.held[..len]);
                }
                Edit::Retold(rest) => {
                    // The break before a gesture that goes is the break before whatever comes next.
                    let waiting = std::mem::take(&mut self.waiting);
                    let before = &waiting[..waiting.len() - waiting.trim_start().len()];
                    if !self.shown {
                        self.gap.clear();
                    } else if before.matches('\n').count() > self.gap.matches('\n').count() || self.gap.is_empty() {
                        self.gap = before.into();
                    }
                    self.recent = rest.is_empty();
                    if !rest.is_empty() {
                        out.push_str(&std::mem::take(&mut self.gap));
                        out.push_str(&rest);
                        self.shown = true;
                    }
                }
            }
            if self.shown {
                self.raw.clear();
            }
            if end.is_none() {
                self.emitted = len;
                break;
            }
            self.held.drain(..len);
            self.emitted = 0;
        }
        if last && !self.waiting.is_empty() {
            out.push_str(&std::mem::take(&mut self.waiting));
            self.shown = true;
            self.raw.clear();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(player: &str, view: &str, name: &str, outcome: bool, raw: &str) -> String {
        let mut guard = Narration::new(player, view, name, outcome);
        let whole = guard.push(raw.into(), true);
        for split in raw.char_indices().map(|(n, _)| n).chain([raw.len()]) {
            guard.reset();
            let mut out = guard.push(raw[..split].into(), false);
            out += &guard.push(raw[split..].into(), false);
            out += &guard.push(String::new(), true);
            assert_eq!(out, whole, "split {split}");
        }
        guard.reset();
        let mut out = String::new();
        for c in raw.chars() {
            out += &guard.push(c.to_string(), false)
        }
        out += &guard.push(String::new(), true);
        assert_eq!(out, whole);
        whole
    }
    #[track_caller]
    fn check(player: &str, raw: &str, expected: &str) {
        assert_eq!(run(player, "second", "Kai Reed", false, raw), expected);
    }

    /// What the guard may never touch: everything here is told through "you", and all of it is news.
    #[test]
    fn arrivals_discoveries_and_other_people_are_never_taken_out() {
        for (player, reply) in [
            ("I open the door.", "You turn to find a stranger standing in the doorway, a knife in his hand. He smiles."),
            ("I open the door.", "You open the door on a room full of smoke. Someone coughs."),
            ("I walk to the tavern.", "You step into the tavern, where forty faces turn toward the door. The barkeep spits."),
            ("I walk to the tavern.", "You reach the tavern at dusk. It is burned to the ground."),
            ("I walk to the tavern.", "You enter the tavern. The barkeep spits."),
            ("I look around.", "You stand in a narrow hall lined with iron doors. Water drips."),
            ("I look around.", "You look around at a ceiling painted with drowned saints. Water drips."),
            ("I look at her hand.", "You look at her hand and the ring that isn't there. She hides it."),
            ("I wait for her.", "You wait until Mira returns with a lantern and a dead gull. She drops both on the table."),
            ("I follow Mira.", "You follow Mira down to the cellar, past the body of the cook. She doesn't look at it."),
            ("I ask, “Where is the key?”", "You watch Mira slide the key across the table. The room is quiet."),
            ("I read the letter.", "You read the letter: the ferry sank on Tuesday, all hands lost. Mira looks away."),
            ("I open the chest.", "You open the chest to a stack of silver bars and a child's shoe. Mira swears."),
            ("I search the desk.", "You search the desk and turn up a brass key wrapped in red thread. Mira whistles."),
            ("I kiss her.", "You kiss her until she pushes you away. The rain stops."),
            ("I sit down.", "You sit down across from Oda, who has not touched her food. The clock ticks."),
            ("I ask, “Who did this?”", "You know the answer before she speaks: her brother. Mira nods."),
            ("I open the door.", "You open the door on a body. Someone coughs."),
            ("I open the door.", "You open the door to a voice. Someone coughs."),
            ("I open the door.", "You open the door and the body falls. Someone coughs."),
            ("I open the door.", "You open the door to a laugh. Someone coughs."),
            ("I take her hand.", "You take her hand and leave. Nobody follows."),
            ("I take her hand.", "You take her hand and a ring. Nobody follows."),
            ("I walk on.", "You walk toward the sound. Nobody follows."),
            ("I nod.", "“You decide,” Mira says. You are cold. She waits."),
            ("I drive on.", "You drive until the road ends at a flooded bridge. Lights blink on the far side."),
            ("I take her hand.", "You take her hand, and it is cold. She doesn't wake."),
            ("I take her hand.", "You take her cold hand. She doesn't wake."),
            ("I squeeze her hand.", "You squeeze her hand, the locket cutting into your palm. She smiles."),
            ("I hold her.", "You hold her, a gunshot cracking somewhere below. She flinches."),
            ("I hold her.", "You hold her, a knife still in your other hand. She flinches."),
            ("I set her down on the bench.", "You set her down on the burning bench. She screams."),
            ("I lift the bar.", "You lift the bar, but it snaps. Mira screams."),
            ("I lift her hand.", "You lift his hand. A bell rings."),
            ("I knock.", "You feel a draft under the door. Nobody comes."),
            ("I knock.", "You lose your footing. Nobody comes."),
            ("I knock.", "You step into the street. Nobody comes."),
            ("I lean on the rail.", "You lean on the rail as if the ship were already sinking. It isn't, yet."),
            ("I smile.", "You smile at the wrong man. He stands."),
            ("I look at the door.", "You look at the door and the two guards. Neither moves."),
            ("I try to open the door.", "You open the door. A bell rings."),
            ("I do not open the door.", "You open the door. A bell rings."),
            ("I watch Mira open the door.", "You open the door. A bell rings."),
            ("I see the door open.", "You open the door. A bell rings."),
        ] {
            for outcome in [false, true] {
                assert_eq!(run(player, "second", "Kai Reed", outcome, reply), reply);
            }
        }
        // What the dice decided is told even when it's what the player set out to do.
        for (player, reply) in [("I open the door.", "You open the door. A bell rings."), ("I take the coin.", "You take the coin. Mira swears.")] {
            assert_eq!(run(player, "second", "Kai Reed", true, reply), reply);
            assert_ne!(run(player, "second", "Kai Reed", false, reply), reply);
        }
    }

    #[test]
    fn only_what_was_told_already_goes() {
        let input = "I open the brass door.";
        for s in [
            "You open the brass door, revealing a staircase.",
            "You open the brass door but the chain holds.",
            "[Mira]\nI open the brass door.",
            "You hear the brass door swing open.",
            "You open the second door.",
        ] {
            check(input, s, s)
        }
        check(input, "You open the brass door.\n\n[Mira]\n“Look!”", "[Mira]\n“Look!”");
        check(input, "You open the brass door. Mira recoils.", "Mira recoils.");
        check(input, "Rain falls.\n\nYou slowly open the brass door. You smile.\n\nMira recoils.", "Rain falls.\n\nMira recoils.");
        check(input, "You open the brass door. “Wait!”", "“Wait!”");
        check(input, "You open the brass door, and Mira recoils from the smoke.", "Mira recoils from the smoke.");
        check(input, "As you open the brass door, a bell clatters to the floor.", "A bell clatters to the floor.");
        check(input, "As you open the brass door, you see a ghost.", "You see a ghost.");
        // A gesture on its own is no retelling.
        check(input, "Mira waits. You smile. She smiles back.", "Mira waits. You smile. She smiles back.");
    }

    #[test]
    fn skips_two_replayed_actions_and_a_nearly_verbatim_quote() {
        let input = "I carefully lift my lantern, wiping a layer of harbor soot from its glass. I tap the railing and call, \"Well the ferry doesnt cross without a proper bell you know?\"";
        let raw = "You slowly lift your lantern, very carefully. Your sleeve wipes a layer of harbor soot from its glass. You polish the glass.\r\n\r\nYou tap the railing, knuckles cold, and call, “Well, the ferry doesn’t cross without a proper bell, know?” You pause.\r\n\r\nMira grins. “Really?”";
        check(input, raw, "Mira grins. “Really?”");
    }

    #[test]
    fn embellished_deeds_do_not_turn_into_a_second_player_turn() {
        let player = "I slowly turn my head and brush the lint from her coat. I squeeze her hand. “The boat leaves in five minutes.”";
        let text = "You gently turn your head, careful so as not to disturb the stillness. Your fingers gently brush the lint from her coat, a simple, casual gesture. \n\nYou squeeze her hand like a promise. You lean closer and murmur, “The boat leaves in five minutes.” You pause.\n\nMira looks up.";
        check(player, text, "Mira looks up.");
    }

    #[test]
    fn the_players_own_line_is_never_said_twice() {
        let input = "“I wonder who planted all these roses.”\nI ask, my hand on the gate.";
        for retold in [
            "You rest your hand on the gate. “I wonder who planted all these roses,” you say, your tone light. ",
            "\"I wonder,\" you begin, \"who planted all these roses?\" You tilt your head.\n\n",
            "A quiet laugh escapes you. It's a rare sound. “I wonder who planted all these roses.” ",
            "Your voice rings clear as you ask, “I wonder who planted all these roses?” ",
            "You smile. “I wonder who planted all these roses,” you say. You smile again, closer. ",
        ] {
            check(input, &format!("{retold}Oda sets down her shears. “My mother.”"), "Oda sets down her shears. “My mother.”");
        }
        for (raw, rest) in [
            ("You feel a thorn. “I wonder who planted all these roses,” you say. Oda nods.", "You feel a thorn. Oda nods."),
            ("“I wonder who planted all these roses,” you say as she draws a knife. Oda nods.", "She draws a knife. Oda nods."),
            ("“I wonder who planted all these roses,” you say, and a crow lands on the wall. Oda nods.", "A crow lands on the wall. Oda nods."),
            ("“I wonder who planted all these roses,” you say, blood running down your wrist. Oda nods.", "You say, blood running down your wrist. Oda nods."),
            ("You step over the dead dog and ask, “I wonder who planted all these roses?” Oda nods.", "You step over the dead dog. Oda nods."),
            ("When you ask, “I wonder who planted all these roses,” the shears stop. Oda nods.", "The shears stop. Oda nods."),
            ("As you ask, “I wonder who planted all these roses,” she looks up at the wall. Oda nods.", "She looks up at the wall. Oda nods."),
            ("Your voice echoes down the hall as you ask, “I wonder who planted all these roses?” Oda nods.", "Your voice echoes down the hall. Oda nods."),
            ("“I wonder who planted all these roses,” you say, your voice small against the storm outside. Oda nods.", "You say, your voice small against the storm outside. Oda nods."),
            ("“I wonder who planted all these roses,” you say softly, your voice low, and you step over a dead crow. Oda nods.", "You step over a dead crow. Oda nods."),
            ("Rain falls. “I wonder who planted all these roses,” you say.", "Rain falls."),
            ("You step into the garden. “I wonder who planted all these roses,” you say. Oda nods.", "You step into the garden. Oda nods."),
        ] {
            check(input, raw, rest);
        }
        // Somebody else saying it, asking it back, or the storyteller giving the player a new line.
        for s in [
            "“I wonder who planted all these roses,” Oda repeats, smiling.",
            "“I wonder who planted all these roses.” Oda repeats it slowly.",
            "“Who planted all these roses?” Her shears stop. “My mother.”",
            "Oda smiles. “All these roses.” She shakes her head.",
            "“My mother planted them,” you say. Oda nods.",
            "[Oda]\n“I wonder who planted all these roses.”",
        ] {
            check(input, s, s);
        }
        check("I ask, “Can we leave?”", "“Can we leave?” she echoes.", "“Can we leave?” she echoes.");
        check("I hand Mira my coat. “Take it, you're freezing.”", "The coat settles around her. “Take it, you’re freezing.” She pulls it close.", "The coat settles around her. She pulls it close.");
        check("I catch her. “Mira!”", "“Mira!” you call out. You catch her. She steadies herself.", "She steadies herself.");
        check("I catch her. “Mira!”", "“Mira!” The sound is sharp, and you react at once. She gasps.", "The sound is sharp, and you react at once. She gasps.");
        let mut g = Narration::new("I walk in. “Welcome back.”", "second", "Kai", true);
        assert_eq!(g.push("You lose three coins. “Welcome back,” you inform her. Mira nods.".into(), true), "You lose three coins. Mira nods.");
        let mut g = Narration::new("OOC: Are we ready?", "second", "Kai", false);
        assert_eq!(g.push("You say yes.".into(), true), "You say yes.");
    }

    #[test]
    fn a_part_under_the_players_own_name_keeps_only_what_happens_to_them() {
        check("I knock.", "[Kai Reed] (You)\n“Come out!”\n\nThe latch falls.", "The latch falls.");
        check("I tap the reader.", "The gate unlocks.\n\n[Kai]\n“Let's run.”\n[Mira]\n“Ready?”", "The gate unlocks.\n\n[Mira]\n“Ready?”");
        check("I knock.", "[Kai] (You)\nA hand closes on your collar.\n\nThe latch falls.", "A hand closes on your collar.\n\nThe latch falls.");
    }

    #[test]
    fn a_rewrite_leaves_the_players_turn_out_when_asked_to() {
        for s in ["Do not repeat my actions or dialogue in her", "don't repeat me", "Stop repeating what I said", "without echoing my words", "never speak for me", "stop talking for {{user}}", "Remove my dialogue", "no repeats please", "leave out my actions"] {
            assert!(unwanted(s), "{s}");
        }
        for s in ["", "shorter", "make her angrier", "repeat the warning twice", "she repeats the question", "more dialogue", "keep my actions", "describe the actions of the crowd", "don't mention the knife"] {
            assert!(!unwanted(s), "{s}");
        }
        let player = "I lift the lantern. “Who goes there?”";
        let again = "You lift the lantern. “Who goes there?” you call. Mira steps out of the dark.";
        let ask = |note: &str, original: &str, text: &str| rewritten(player, "second", "Kai", note, original, text.into());
        assert_eq!(ask("do not repeat my dialogue", again, again).as_deref(), Some("Mira steps out of the dark."));
        assert_eq!(ask("do not repeat my dialogue", again, "You lift the lantern."), None);
        // Nothing said against it, and it was there before: kept as it is.
        assert_eq!(ask("sharper", again, again).as_deref(), Some(again));
        // It wasn't there before, so the rewrite doesn't bring it in.
        assert_eq!(ask("sharper", "Mira waits.", "“Who goes there?” you call. Mira waits in the dark.").as_deref(), Some("Mira waits in the dark."));
    }

    #[test]
    fn respects_point_of_view_and_restart() {
        let input = "I lift the lantern. “Who's there?”";
        for (view, me) in [("first", "I lift"), ("third", "Kai Reed lifts"), ("third", "Kai lifts"), ("second", "Kai lifts")] {
            assert_eq!(run(input, view, "Kai Reed", false, &format!("{me} the lantern.\n\nLight spills out.")), "Light spills out.");
        }
        assert_eq!(run(input, "third", "Kai Reed", false, "“Who’s there?” Kai calls. Mira gasps."), "Mira gasps.");
        assert_eq!(run(input, "third", "Kai Reed", false, "Kai’s voice echoes as he calls, “Who’s there?” Mira gasps."), "Mira gasps.");
        for s in ["Kai sees a stranger on the stairs. Mira gasps.", "“Who’s there?” Mira calls. Kai lifts the lantern higher and finds a body."] {
            assert_eq!(run(input, "third", "Kai Reed", false, s), s);
        }
        // A name that opens with a title or an ordinary word is only that name whole.
        for name in ["The Warden", "Dr. Reed"] {
            let s = "The lantern lifts by itself. Dr. Oda calls, “Who’s there?”";
            assert_eq!(run(input, "third", name, false, s), s);
        }
        let mut g = Narration::new(input, "second", "Kai", false);
        assert_eq!(g.push("Mira nods".into(), false), "Mira nods");
        g.reset();
        assert_eq!(g.push("You lift the lantern.".into(), true), "");
        assert_eq!(g.unshown(), "You lift the lantern.");
        g.reset();
        g.push("You lift the lantern. Mira nods.".into(), true);
        assert_eq!(g.unshown(), "");
    }
}
