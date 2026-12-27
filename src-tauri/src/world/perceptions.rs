//! Personal evidence is journaled with the message that delivered it. Never infer a
//! listener from a name inside a story, an internal thought, or a global memory hit.
use super::{Result, World, clock, err, memory, minds, speech};
use rusqlite::{params,OptionalExtension};

type Roster = [(i64, String)];

#[derive(Default)]
pub(super) struct Barriers {
    pub(super) sight: std::collections::HashSet<i64>,
    sound: std::collections::HashSet<i64>,
    distant: std::collections::HashSet<i64>,
}

/// Talk everyone present overheard is kept beside personal evidence, but never counts as knowing
/// someone, never crowds out what a person remembers, and asks for no reaction of its own.
pub(super) fn personal(col: &str) -> String {
    format!("({col} NOT LIKE 'Aloud, % said: “%' AND {col} NOT LIKE 'Of %, who died: Aloud, % said: “%')")
}
/// Lines of one message worth keeping for the people who overheard it.
const ALOUD: usize = 12;

/// A separate input for a single voice. Never pass a sibling's lines or
/// generated answer to another voice just because both are on screen.
pub(crate) struct DialoguePart {
    pub name: String,
    pub heard: String,
    pub view: String,
    pub needs_scene: bool,
}

pub(crate) struct ReactionJob {
    pub id: i64,
    pub peers: Vec<i64>,
    pub body: String,
    pub involves_player: bool,
}

impl ReactionJob {
    pub fn restrict(&self, reaction: &mut minds::Reaction) {
        reaction.others.retain(|other| self.peers.contains(&other.id));
        if !self.involves_player {
            reaction.trust = 0;
            reaction.affection = 0;
            reaction.fear = 0;
            reaction.secret.clear();
            reaction.peer_only = true;
            reaction.facet.clear();
        }
    }
}

fn words(s: &str) -> String {
    s.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ").to_lowercase()
}

// A partial name must identify exactly one person in the room.
fn named(room: &Roster, name: &str) -> Option<i64> {
    let name = words(name);
    if name.is_empty() {
        return None;
    }
    let mut exact = room.iter().filter(|(_, n)| words(n) == name);
    if let Some(person) = exact.next() {
        return exact.next().is_none().then_some(person.0);
    }
    let mut ids = room.iter().filter(|(_, n)| words(n) == name || (name.chars().count() >= 3 && minds::mentioned(&name, n) && words(n).split_whitespace().any(|w| w == name)));
    let id = ids.next()?.0;
    ids.next().is_none().then_some(id)
}

fn guarded(s: &str) -> bool {
    s.split_whitespace().any(|w| {
        w.ends_with("n't")
            || matches!(
                w,
                "not"
                    | "never"
                    | "without"
                    | "unseen"
                    | "unheard"
                    | "if"
                    | "would"
                    | "could"
                    | "might"
                    | "imagine"
                    | "imagines"
                    | "dream"
                    | "dreams"
                    | "think"
                    | "thinks"
                    | "thought"
                    | "silently"
                    | "mentally"
                    | "internally"
                    | "pretends"
                    | "unless"
                    | "unaware"
                    | "asleep"
                    | "absent"
            )
    })
}

// Resolve the entire list or none of it. A shared first name or an absent
// addressee is never grounds for guessing who was present.
fn named_list(room: &Roster, target: &str) -> Option<Vec<i64>> {
    if let Some(id) = named(room, target) {
        return Some(vec![id]);
    }
    let mut ids = Vec::new();
    for name in target.split(" and ") {
        let id = named(room, name)?;
        if ids.contains(&id) {
            return None;
        }
        ids.push(id);
    }
    (!ids.is_empty()).then_some(ids)
}

fn address(room: &Roster, line: &str, player: Option<&str>, spoken: &str) -> Option<(Vec<i64>, String)> {
    let s = words(line);
    let s = s.strip_prefix("then ").unwrap_or(&s);
    if guarded(s) {
        return None;
    }
    let parts: Vec<_> = s.split_whitespace().collect();
    let verb = parts.iter().position(|v| {
        matches!(
            *v,
            "say"
                | "says"
                | "said"
                | "tell"
                | "tells"
                | "told"
                | "whisper"
                | "whispers"
                | "whispered"
                | "confide"
                | "confides"
                | "confided"
                | "ask"
                | "asks"
                | "asked"
                | "murmur"
                | "murmurs"
                | "murmured"
                | "reply"
                | "replies"
                | "replied"
                | "shout"
                | "shouts"
                | "shouted"
                | "call"
                | "calls"
                | "called"
        )
    });
    let mut speaker_id = None;
    let speaker = match (player, verb) {
        (Some(p), Some(i)) if matches!(parts[..i].join(" ").as_str(), "i" | "i quietly" | "i privately" | "i softly") => p.to_string(),
        (Some(p), None) if s.is_empty() => p.to_string(),
        (None, Some(i)) => {
            let id = named(room, &parts[..i].join(" "))?;
            speaker_id = Some(id);
            room.iter().find(|x| x.0 == id)?.1.clone()
        }
        _ => return None,
    };
    let tail = verb.map(|i| parts[i + 1..].join(" ")).unwrap_or_default();
    let tail = tail.strip_prefix("quietly ").or_else(|| tail.strip_prefix("softly ")).unwrap_or(&tail);
    let target = tail.strip_prefix("only to ").or_else(|| tail.strip_prefix("to ")).or_else(|| tail.strip_prefix("into ")).unwrap_or(tail);
    let target = target
        .strip_suffix("'s ear")
        .or_else(|| target.strip_suffix(" alone"))
        .or_else(|| target.strip_suffix(" quietly"))
        .or_else(|| target.strip_suffix(" privately"))
        .unwrap_or(target);
    let audience = |name: &str| {
        let name = words(name);
        if matches!(name.as_str(), "everyone" | "everybody" | "you all" | "all of you" | "both" | "both of you" | "you both" | "the table" | "the whole table" | "the room" | "the whole room" | "the group") {
            if parts.iter().any(|w| w.starts_with("whisper") || matches!(*w, "privately" | "only" | "quietly")) {
                return None;
            }
            let ids: Vec<_> = room.iter().map(|item| item.0).filter(|&id| Some(id) != speaker_id).collect();
            return (!ids.is_empty() && (!name.contains("both") || ids.len() == 2)).then_some(ids);
        }
        let ids = named_list(room, &name)?;
        (!ids.iter().any(|&id| Some(id) == speaker_id)).then_some(ids)
    };
    let called = spoken.trim_start();
    let called = called.split_once(' ').filter(|(word, _)| matches!(word.to_ascii_lowercase().as_str(), "so" | "hey" | "oh"))
        .map_or(called, |(_, rest)| rest);
    let recipients = if !target.is_empty() {
        audience(target)?
    } else if let Some((vocative, _)) = called.split_once([',', ':', '!', '?'])
        && let Some(ids) = audience(vocative)
    {
        ids
    } else if let Some((_, vocative)) = spoken.trim_end_matches(['.', '?', '!']).rsplit_once(',')
        && let Some(ids) = audience(vocative)
    {
        ids
    } else if spoken.contains([',', ':']) || spoken.trim_end_matches(['?', '!']).contains(['?', '!']) {
        return None;
    } else if player.is_some() && room.len() == 1 && (verb.is_none() || matches!(parts[verb?], "say" | "said" | "ask" | "reply")) {
        vec![room[0].0]
    } else {
        return None;
    };
    Some((recipients, speaker))
}

// Only a named observer or a direct participant in a narrated, completed action.
// Never take a player's attempted action or a model's free-form guess as a sighting.
fn observed(room: &Roster, line: &str) -> Option<Vec<i64>> {
    let s = words(line);
    if guarded(&s) || line.contains('?') {
        return None;
    }
    let parts: Vec<_> = s.split_whitespace().collect();
    let i = parts.iter().position(|v| {
        matches!(
            *v,
            "sees"
                | "see"
                | "watch"
                | "witness"
                | "notice"
                | "saw"
                | "watches"
                | "watched"
                | "witnesses"
                | "witnessed"
                | "notices"
                | "noticed"
                | "accepts"
                | "accepted"
                | "receives"
                | "received"
                | "takes"
                | "took"
                | "hands"
                | "handed"
                | "gives"
                | "gave"
                | "returns"
                | "returned"
                | "nods"
                | "nodded"
                | "smiles"
                | "smiled"
                | "frowns"
                | "frowned"
        )
    })?;
    if matches!(parts[i], "nods" | "nodded" | "smiles" | "smiled" | "frowns" | "frowned") && parts.len() != i + 1 {
        return None;
    }
    if parts[i + 1..].iter().any(|w| {
        matches!(
            *w,
            "but"
                | "while"
                | "although"
                | "whereas"
                | "secretly"
                | "thinks"
                | "knows"
                | "hopes"
                | "wonders"
                | "remembers"
                | "wishes"
                | "feels"
                | "plans"
                | "intends"
                | "and"
                | "unbeknownst"
                | "meanwhile"
                | "privately"
                | "as"
                | "behind"
                | "elsewhere"
                | "because"
                | "thinking"
                | "hoping"
                | "knowing"
                | "unseen"
                | "imagining"
                | "remembering"
        )
    }) {
        return None;
    }
    named_list(room, &parts[..i].join(" "))
}

fn delivered(room: &Roster, text: &str, player: Option<&str>) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    if let Some(sender) = player.filter(|_| speech::written_exchange(text)) {
        // Only an explicit sender and recipient can deliver a typed line.
        let parts = speech::pieces(text);
        for pair in parts.windows(2) {
            if let [(false, intro), (true, quote)] = pair {
                let action = words(intro.trim().rsplit(['.', '!', '?', '\n']).next().unwrap_or(""));
                if let Some(target) = action.strip_prefix("i text ").or_else(|| action.strip_prefix("i message "))
                    && let Some(id) = named(room, target)
                    && let Some(line) = speech::spoken(quote).first() {
                    out.push((id, format!("Heard {sender} say (written claim): “{line}”")));
                }
            }
        }
    }
    // Whatever else was said in the same turn was said aloud.
    let text = &*speech::without_messages(text);
    if player.is_none() && text.contains('[') {
        // The narrator uses [Name] headers. A header identifies the speaker,
        // never an audience. A new part cannot attribute the prior quote.
        let mut speaker = None;
        let mut start = 0;
        let mut offset = 0;
        for line in text.split_inclusive('\n') {
            if let Some(header) = line.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                out.extend(deliver_part(room, &text[start..offset], None, speaker));
                speaker = named(room, header);
                start = offset + line.len();
            }
            offset += line.len();
        }
        out.extend(deliver_part(room, &text[start..], None, speaker));
        return out;
    }
    out.extend(deliver_part(room, text, player, None));
    out
}

/// The player's lines that name nobody, for the one person they can only be meant for: whoever
/// they turn to in the same breath ("I smile at Oda. “You came.”"), the character the story is with
/// (`partner`), or the only person here. How it's said doesn't matter ("I say trying to sound kind,
/// as best I could"), only that it's said aloud, and to nobody else. Lines `delivered` already
/// placed are left alone.
fn meant_for(room: &Roster, text: &str, player: &str, partner: Option<&str>) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    let partner = match room {
        [only] => Some(only.0),
        _ => partner.and_then(|name| named(room, name)),
    };
    let text = &*speech::without_messages(text);
    let pieces = speech::pieces(text);
    let mut before = None;
    for (i, (quoted, raw)) in pieces.iter().enumerate() {
        if !quoted {
            continue;
        }
        if let Some((ids, ..)) = quote_delivery(room, &pieces, i, Some(player), None) {
            before = <[i64; 1]>::try_from(ids).ok().map(|[id]| id);
            continue;
        }
        let lead = i.checked_sub(1).map(|j| pieces[j].1.trim_end()).unwrap_or("");
        let ended = lead.ends_with(['.', '!', '?', ';']);
        let lead = lead.trim_end_matches(['.', '!', '?', ';', ':', ',']).rsplit(['.', '!', '?', ';', '\n']).next().unwrap_or("");
        // What follows on a line of its own is the next thing that happens.
        let tail = pieces.get(i + 1).map(|p| p.1).unwrap_or("");
        let own_line = tail.starts_with(['\n', '\r']);
        let tail = tail.trim_start().split(['.', '!', '?', ';', '\n']).next().unwrap_or("");
        let attributed = !own_line || words(tail).starts_with("i say");
        let around = [lead, if attributed { tail } else { "" }];
        if around.iter().any(|s| speech::confided(s) || speech::offscreen(s) || to_nobody(&words(s))) {
            before = None;
            continue;
        }
        // "Oda says" makes it Oda's line. A sentence that ended can't attribute this one.
        let someone_else = |s: &str| voice(&words(s)).is_some_and(|by| by != "i" && !by.starts_with("i ") && !by.is_empty());
        // "The bell calls to her as we sit" is no line of anyone's: what counts is what the player
        // does last, unless it's a person who says it.
        let theirs = |s: &str| {
            let s = words(s);
            let someone = voice(&s).is_some_and(|by| ["she", "he", "they"].contains(&by.split_whitespace().next().unwrap_or("")) || room.iter().any(|(_, name)| minds::mentioned(&by, name)));
            let at = [" i ", " we "].iter().filter_map(|w| s.rfind(w).map(|at| at + w.len())).max().unwrap_or(0);
            someone_else(if someone { &s } else { &s[at..] })
        };
        if (!ended && theirs(lead)) || (attributed && someone_else(tail)) {
            before = None;
            continue;
        }
        let spoken = speech::spoken(raw).join(" ");
        if !spoken.contains(char::is_alphanumeric) {
            continue;
        }
        let toward: Vec<i64> = around.iter().flat_map(|s| turned_to(room, s)).collect();
        let told = around.iter().any(|s| speech::told_someone(s));
        let id = called(room, &spoken).or(match toward[..] {
            [] if told => None,
            // “One.” I pour. “Two.” goes to whoever the first was for.
            [] => before.or(partner),
            [first, ref rest @ ..] => rest.iter().all(|id| *id == first).then_some(first),
        });
        before = id;
        let Some(id) = id else { continue };
        let kind = if spoken.contains('?') { "question" } else { "claim" };
        out.push((id, format!("Heard {player} say ({kind}): “{spoken}”")));
    }
    // "I admit that the ledger is mine": said, only not word for word.
    if let Some(id) = partner {
        for (_, prose) in pieces.iter().filter(|p| !p.0) {
            for line in prose.split_inclusive(['.', '!', '?', ';', '\n']).map(str::trim) {
                if let Some(c) = REPORTED.captures(line) && !guarded(&words(&c[1])) && address(room, line.split(" that ").next().unwrap_or(""), Some(player), "").is_none() {
                    out.push((id, format!("Heard {player} say (claim): {}.", c[2].trim())));
                }
            }
        }
    }
    out
}

static REPORTED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
    regex::Regex::new(r"(?i)^i ((?:\p{L}+ly )?(?:say|state|explain|admit|confess|insist|argue|warn|promise|suggest|declare|reveal|mention|tell (?:her|him|them))(?: \p{L}+ly)?) that ([^,;.!?\n]{3,})").unwrap());

/// Thought, written, or said where nobody here is meant to catch it.
fn to_nobody(s: &str) -> bool {
    unspoken(s) || crate::world::words::any(s, &["to myself", "under my breath", "in my head", "into the phone", "on the phone", "into my phone", "into the radio", "to nobody", "to no one"])
}

/// Everyone here a sentence turns to: "I smile at Oda", "I look over to Pell".
fn turned_to(room: &Roster, sentence: &str) -> Vec<i64> {
    let s = format!(" {} ", words(sentence));
    room.iter()
        .filter(|(_, name)| {
            let name = words(name);
            let first = name.split_whitespace().next().unwrap_or("");
            [name.as_str(), first].iter().filter(|n| n.chars().count() >= 3).any(|n| {
                ["at", "to", "toward", "towards", "facing", "tell", "ask", "hug", "kiss"].iter().any(|v| s.contains(&format!(" {v} {n} ")) || s.contains(&format!(" {v} the {n} ")))
            })
        })
        .map(|(id, _)| *id)
        .collect()
}

/// Who a line calls by name: “So Oda? Sit down.” or “Sit down, Oda.”
fn called(room: &Roster, spoken: &str) -> Option<i64> {
    let start = spoken.trim_start();
    let start = start.split_once([' ', ',']).filter(|(w, _)| matches!(w.to_ascii_lowercase().as_str(), "so" | "hey" | "oh" | "well" | "okay" | "ok" | "listen")).map_or(start, |(_, rest)| rest.trim_start());
    start.split_once([',', ':', '!', '?', '.']).and_then(|(name, _)| named(room, name))
        .or_else(|| spoken.trim_end_matches(['.', '?', '!', '…']).rsplit_once(',').and_then(|(_, name)| named(room, name)))
}

fn quote_delivery(room: &Roster, pieces: &[(bool, &str)], i: usize, player: Option<&str>, speaker: Option<i64>) -> Option<(Vec<i64>, String, String)> {
    let raw = pieces[i].1;
    let before = i.checked_sub(1).map(|j| pieces[j].1.trim()).unwrap_or("");
    let mut after = pieces.get(i + 1).map(|p| p.1.trim()).unwrap_or("");
    // In “Blue.” I tell Pell, “Green.” the verb introduces Green.
    // In “Blue,” I tell Oda. “Green.” it belongs to Blue.
    if pieces.get(i + 2).is_some_and(|p| p.0) && after.ends_with([',', ':']) && !after.contains(['.', '!', '?', ';', '\n']) {
        after = "";
    }
    let before = before.trim_end_matches([':', ',']).rsplit(['.', '!', '?', ';', '\n']).next().unwrap_or("").trim();
    let after = after.split(['.', '!', '?', ';', '\n']).next().unwrap_or("").trim_matches([',', ' ']);
    let spoken = speech::spoken(raw).join(" ");
    if spoken.is_empty() {
        return None;
    }
    let prefix = address(room, before, player, &spoken);
    let suffix = (!after.is_empty()).then(|| address(room, after, player, &spoken)).flatten();
    if prefix.is_some() && suffix.is_some() && prefix != suffix {
        return None;
    }
    let trailing_action = speaker.is_some_and(|id| observed(room, after).is_some_and(|ids| ids == [id]));
    let recipient = if before.is_empty() && !after.is_empty() && !trailing_action {
        // A trailing player action can follow a direct vocative. Never
        // override a conflicting attribution, unknown speaker or a thought.
        let action = words(after);
        if suffix.is_none() && player.is_some() && !unspoken(&action) && !guarded(&action)
            && ["i say trying ", "i say smiling", "i say as i ", "i say with a "].iter().any(|p| action.starts_with(p))
            && !room.iter().any(|(_, name)| minds::mentioned(&action, name))
            && spoken.contains([',', ':', '?', '!']) {
            prefix
        } else { suffix }
    } else if before.is_empty()
        && let Some((_, name)) = room.iter().find(|x| Some(x.0) == speaker)
    {
        address(room, &format!("{name} says"), None, &spoken)
    } else {
        prefix
    };

    let (ids, from) = recipient?;
    if speaker.is_some() && named(room, &from) != speaker {
        return None;
    }
    Some((ids, from, spoken))
}

fn deliver_part(room: &Roster, text: &str, player: Option<&str>, speaker: Option<i64>) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    let pieces = speech::pieces(text);
    for (i, (quoted, raw)) in pieces.iter().enumerate() {
        if *quoted {
            if let Some((ids, from, spoken)) = quote_delivery(room, &pieces, i, player, speaker) {
                let kind = if spoken.contains('?') { "question" } else { "claim" };
                for id in ids {
                    out.push((id, format!("Heard {from} say ({kind}): “{spoken}”")));
                }
            }
        } else {
            for line in raw.split_inclusive(['.', '!', '?', ';', '\n']).map(str::trim) {
                // Indirect speech still needs an explicit, local addressee.
                if let Some(i) = line.to_ascii_lowercase().find(" that ")
                    && let Some((ids, from)) = address(room, &line[..i], player, "")
                    && (speaker.is_none() || named(room, &from) == speaker)
                    && !line[i + 6..].contains([',', ';'])
                    && !words(&line[i + 6..]).split_whitespace().any(|w| matches!(w, "but" | "while" | "secretly" | "privately"))
                {
                    for id in ids {
                        out.push((id, format!("Heard {from} say (claim): {}", &line[i + 6..])));
                    }
                } else if player.is_none()
                    && let Some(ids) = observed(room, line)
                {
                    for id in ids {
                        out.push((id, format!("Witnessed: {line}")))
                    }
                }
            }
        }
    }
    out
}

/// Lines said to nobody in particular, as (who said it, the words). Everyone in the room heard
/// them. A question carries no news, and a line meant for one person stays theirs. `before` is
/// the player's message a reply answers.
fn aloud(room: &Roster, text: &str, player: Option<&str>, before: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    if speech::confided(text) || speech::confided(before) || speech::is_ooc(text) {
        return out;
    }
    // What was typed or came in on a screen was never said.
    let text = &*if player.is_some() { speech::without_messages(text) } else { speech::without_message_reply(before, text) };
    let told = speech::told_someone(&speech::around(before));
    let mut header = None;
    for line in text.lines().map(str::trim) {
        if player.is_none() && let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            header = Some(named(room, name));
            continue;
        }
        let outside = speech::around(line);
        if !speech::has_speech(line) || speech::told_someone(&outside) || speech::offscreen(&outside) || (told && speech::echoes(before, line)) {
            continue;
        }
        let pieces = speech::pieces(line);
        let speaker = header.flatten();
        let mut said: Vec<(String, String)> = Vec::new();
        for (i, (quoted, raw)) in pieces.iter().enumerate() {
            if !quoted || quote_delivery(room, &pieces, i, player, speaker).is_some() {
                continue;
            }
            let near = i.checked_sub(1).map(|j| pieces[j].1).unwrap_or("").trim().trim_end_matches([':', ',']);
            let near = words(near.rsplit(['.', '!', '?', ';']).next().unwrap_or(""));
            let after = words(pieces.get(i + 1).map(|p| p.1).unwrap_or("").split(['.', '!', '?', ';']).next().unwrap_or(""));
            if unspoken(&near) || unspoken(&after) {
                continue;
            }
            let spoken = speech::spoken(raw).join(" ");
            // "Pell, the bead is blue" is Pell's, whoever said it.
            let calls = |name: Option<&str>| name.is_some_and(|n| named(room, n).is_some());
            if calls(spoken.split_once([',', ':', '!']).map(|p| p.0)) || calls(spoken.trim_end_matches(['.', '?', '!']).rsplit_once(',').map(|p| p.1)) {
                continue;
            }
            let news = spoken.split_inclusive(['.', '!', '?']).filter(|s| !s.trim_end().ends_with('?')).collect::<String>().trim().to_string();
            if !news.contains(char::is_alphanumeric) {
                continue;
            }
            let who = match (player, speaker) {
                (Some(p), _) => match voice(&near).or_else(|| voice(&after)) {
                    Some(by) if by != "i" && !by.starts_with("i ") => continue,
                    _ => p.to_string(),
                },
                (None, Some(id)) => room.iter().find(|x| x.0 == id).map(|x| x.1.clone()).unwrap_or_default(),
                (None, None) => {
                    let by = voice(&after).or_else(|| voice(&near));
                    if by.as_deref().is_some_and(|b| b.split(' ').any(|w| w == "you")) {
                        continue;
                    }
                    let one = |s: &str| {
                        let mut hits = room.iter().filter(|(_, n)| minds::mentioned(s, n));
                        hits.next().filter(|_| hits.next().is_none()).map(|x| x.1.clone())
                    };
                    by.as_deref().and_then(one).or_else(|| one(&near)).or_else(|| subject(room, &pieces[..i])).or_else(|| one(&outside)).unwrap_or_else(|| "someone here".into())
                }
            };
            match said.iter_mut().find(|(name, _)| *name == who) {
                Some((_, all)) => {
                    all.push(' ');
                    all.push_str(&news);
                }
                None => said.push((who, news)),
            }
        }
        out.extend(said);
    }
    out.truncate(ALOUD);
    out
}

/// Whoever the sentence before a line opens with: "Brenna leans toward Mira. “At dawn.”"
fn subject(room: &Roster, before: &[(bool, &str)]) -> Option<String> {
    let (_, prose) = before.iter().rev().find(|(quoted, p)| !quoted && p.contains(char::is_alphanumeric))?;
    let sentence = words(prose.split(['.', '!', '?', ';']).rfind(|s| s.contains(char::is_alphanumeric))?);
    let opening = sentence.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
    let mut hits = room.iter().filter(|(_, n)| minds::mentioned(&opening, n));
    hits.next().filter(|_| hits.next().is_none()).map(|x| x.1.clone())
}

/// Thought, written, or only imagined: nobody heard it.
fn unspoken(s: &str) -> bool {
    s.split_whitespace().any(|w| {
        matches!(w, "think" | "thinks" | "thought" | "thinking" | "would" | "might" | "mentally" | "internally" | "silently" | "writes" | "wrote" | "written" | "reads" | "read" | "sign" | "letter" | "note")
            || ["imagin", "dream", "remember", "recall"].iter().any(|p| w.starts_with(p))
    })
}

/// Who the words around a line say is speaking: "brenna" in "Brenna says to you", "you" in "you say".
fn voice(s: &str) -> Option<String> {
    const SAY: [&str; 22] = [
        "say", "says", "said", "ask", "asks", "asked", "reply", "replies", "replied", "answers", "answered", "calls", "called", "shouts", "shouted", "adds", "added", "mutters", "murmurs", "announces", "announce", "tells",
    ];
    let parts: Vec<_> = s.split_whitespace().collect();
    let i = parts.iter().position(|w| SAY.contains(w))?;
    // "Says Brenna" puts the name after.
    Some(if i == 0 { parts[1..].iter().take(3).copied().collect::<Vec<_>>().join(" ") } else { parts[..i].join(" ") })
}

pub(super) fn listener(room: &Roster, text: &str) -> Option<i64> {
    if speech::is_ooc(text) {
        return None;
    }
    if speech::has_speech(text) {
        let direct = delivered(room, text, Some("player"));
        let id = direct.first()?.0;
        return (direct.len() == speech::spoken(text).len() && direct.iter().all(|(target, _)| *target == id)).then_some(id);
    }
    let text = words(text);
    if let Some(rest) = text.strip_prefix("i ask ") {
        for separator in [" where ", " when ", " why ", " if ", " what ", " whether ", " about ", " who ", " how "] {
            if let Some((name, _)) = rest.split_once(separator)
                && let Some(id) = named(room, name)
            {
                return Some(id);
            }
        }
    }
    let direct = delivered(room, &text, Some("player"));
    (direct.len() == 1).then(|| direct[0].0)
}

impl World {
    /// Only split a turn that can be answered by the named listeners alone.
    /// Actions and transactions still need the shared scene and referee.
    pub(crate) fn dialogue_parts(&self, player: &str, text: &str, cues: &[String], turn: &str, semantic:Option<(&[f32],f32)>) -> Result<Vec<DialoguePart>> {
        let skip = || Ok(Vec::new());
        if speech::is_ooc(text) || !speech::has_speech(text) || self.disguise()?.is_some() {
            return skip();
        }
        let Some(pid) = self.player()? else { return skip() };
        let Some(loc) = self.entity_location(pid)? else { return skip() };
        let room = self.audience(loc)?;
        let blocked=self.barriers(&room,text)?;
        if room.is_empty() {
            return skip();
        }
        let names: Vec<_> = room.iter().map(|(_, n)| n.as_str()).collect();
        let needs_scene = !speech::only_speech(text, &names);
        if needs_scene && (!text.contains('?') || room.len() < 2) {
            return skip();
        }
        let pieces = speech::pieces(text);
        let mut heard: Vec<(i64, String)> = Vec::new();
        let mut shared_questions: Vec<(Vec<i64>, String)> = Vec::new();
        let mut quotes = 0;
        for (i, (quoted, _)) in pieces.iter().enumerate() {
            if !quoted {
                continue;
            }
            let Some((ids, _, line)) = quote_delivery(&room, &pieces, i, Some(player), None) else { return skip() };
            if words(&line).split_whitespace().any(|word| matches!(word, "buy" | "sell" | "cost" | "pay" | "price" | "give" | "hire" | "trade" | "attack")) {
                return skip();
            }
            let shared = ids.len()>1;
            let ids:Vec<_>=ids.into_iter().filter(|id|!blocked.sound.contains(id)).collect();
            if ids.is_empty(){return skip()}
            quotes += 1;
            if shared && line.contains('?') {
                shared_questions.push((ids.clone(), line.clone()));
            }
            for id in ids {
                if let Some((_, body)) = heard.iter_mut().find(|(who, _)| *who == id) {
                    body.push('\n');
                    body.push_str(&line);
                } else {
                    heard.push((id, line.clone()));
                }
            }
        }
        // A single ordinary line can use the normal answer/scene path.
        if heard.is_empty() || heard.len() > 6 || (quotes == 1 && heard.len() == 1 && !needs_scene && !speech::private_exchange(text) && (room.len() == 1 || text.contains('?'))) {
            return skip();
        }
        let Some(order) = cues.iter().map(|cue| named(&room, cue)).collect::<Option<Vec<_>>>() else { return skip() };
        if order.iter().any(|id| !heard.iter().any(|(who, _)| who == id)) {
            return skip();
        }
        heard.sort_by_key(|(who, _)| order.iter().position(|id| id == who).unwrap_or(usize::MAX));
        let mut parts = Vec::new();
        let semantic=semantic.filter(|_|heard.len()==1 && quotes==1);
        for (id, mut line) in heard {
            if self.knowledge("entity", id)?.is_none_or(|k| k == super::fog::SENSED) {
                continue;
            }
            let Some((_, name)) = room.iter().find(|(who, _)| *who == id) else { continue };
            // A public answer must not repeat a confidence from earlier in
            // this message. Those words remain in the recipient's journal.
            let questions: Vec<_> = shared_questions.iter().filter(|(ids, _)| ids.contains(&id)).map(|(_, line)| line.as_str()).collect();
            if !questions.is_empty() {
                line = questions.join("\n");
            }
            let mut view = self.speaker_view((id, name), player, &line, turn, line.contains('?'), false, semantic)?;
            if view.is_empty() {
                continue;
            }
            if !line.contains('?') {
                let talk = self.aloud_evidence(id, name, &line, turn)?;
                if let Some(end) = view.rfind("</view>").filter(|_| !talk.is_empty()) {
                    view.insert_str(end, &format!("Talk {name} was there for, oldest first:\n{}\n", talk.join("\n")));
                }
            }
            parts.push(DialoguePart { name: name.clone(), heard: line, view, needs_scene });
        }
        Ok(parts)
    }

    pub(crate) fn audience(&self, loc: i64) -> Result<Vec<(i64, String)>> {
        let mut q = self.db.prepare_cached("SELECT id,name FROM entities WHERE location_id=?1 AND kind='npc' AND alive=1 AND health>5 ORDER BY id").map_err(err)?;
        q.query_map([loc], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)
    }

    pub(crate) fn shared_scene(&self) -> Result<bool> {
        let Some(pid) = self.player()? else { return Ok(false) };
        let Some(loc) = self.entity_location(pid)? else { return Ok(false) };
        self.db.prepare_cached("SELECT 1 FROM entities WHERE location_id=?1 AND kind='npc' AND alive=1 AND health>5 LIMIT 1 OFFSET 1").map_err(err)?.exists([loc]).map_err(err)
    }

    /// Whether the player is with the one person they've met in the whole story, and nobody else is
    /// there: two sailors on one small boat. As soon as anyone else is met, it's never true again.
    pub(crate) fn sole_company(&self) -> Result<bool> {
        let Some(loc) = self.player()?.map(|p| self.entity_location(p)).transpose()?.flatten() else { return Ok(false) };
        let met: Vec<(Option<i64>, bool)> = {
            let mut stmt = self.db.prepare_cached("SELECT e.location_id, e.alive = 1 FROM entities e JOIN knowledge k ON k.subject = 'entity' AND k.subject_id = e.id WHERE e.kind = 'npc' LIMIT 2").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        Ok(met == [(Some(loc), true)] && !self.shared_scene()?)
    }

    /// Only a direct information question can omit the rest of the scene.
    /// Keep action, trade, mixed audience and ambiguous turns on the full path.
    pub(crate) fn question_speaker(&self, text: &str, cues: &[String]) -> Result<Option<String>> {
        if cues.len() > 1 || speech::is_ooc(text) || self.disguise()?.is_some() {
            return Ok(None);
        }
        let Some(id) = self.focus_listener(text, cues)? else { return Ok(None) };
        if self.knowledge("entity", id)?.is_none_or(|k| k == super::fog::SENSED) {
            return Ok(None);
        }
        let name: String = self.db.query_row("SELECT name FROM entities WHERE id=?1", [id], |r| r.get(0)).map_err(err)?;
        let spoken = speech::spoken(text);
        let question = if spoken.len() == 1 && speech::only_speech(text, &[&name]) {
            words(&spoken[0])
        } else if spoken.is_empty() && words(text).starts_with("i ask ") && !text.trim_end_matches(['.', '?']).contains([';', '\n', '.', '?', '!']) {
            words(text)
        } else {
            return Ok(None);
        };
        let mut info = false;
        for word in question.split_whitespace() {
            match word {
                "remember" | "recall" | "where" | "who" | "when" | "what" | "why" | "heard" | "happened" | "witnessed" | "saw" | "told" | "know" => info = true,
                "buy" | "sell" | "cost" | "pay" | "price" | "give" | "hire" | "trade" | "attack" | "then" | "much" => return Ok(None),
                _ => {}
            }
        }
        Ok((info && (text.contains('?') || words(text).starts_with("i ask "))).then_some(name))
    }

    /// Scope direct questions to the listener. Names buried inside the speech
    /// cannot make the person discussed a participant.
    pub(crate) fn focus_listener(&self, text: &str, cues: &[String]) -> Result<Option<i64>> {
        if speech::is_ooc(text) {
            return Ok(None);
        }
        let Some(pid) = self.player()? else { return Ok(None) };
        let Some(loc) = self.entity_location(pid)? else { return Ok(None) };
        let room = self.audience(loc)?;
        let blocked=self.barriers(&room,text)?;
        let recipient = listener(&room, text).filter(|id|!blocked.sound.contains(id));
        if cues.len() == 1 {
            let cue = named(&room, &cues[0]);
            if speech::has_speech(text) || words(text).starts_with("i ask ") {
                return Ok(recipient.filter(|id| Some(*id) == cue));
            }
            return Ok(cue.filter(|id|!blocked.sound.contains(id)));
        }
        Ok(recipient)
    }

    pub(crate) fn reaction_jobs(&self, player_turn: &str, reply: &str, player: &str) -> Result<Vec<ReactionJob>> {
        let Some(p) = self.player()? else { return Ok(Vec::new()) };
        let Some(loc) = self.entity_location(p)? else { return Ok(Vec::new()) };
        let room = self.minded_at(loc)?;
        let time = clock::describe(self.now()?);
        let mut jobs = Vec::new();
        let (mut direct, mut witnessed) = (0usize, 0usize);
        for (id, name) in &room {
            let mut evidence = self.perceived_turn(*id, player_turn, reply)?;
            let mut stmt = self
                .db
                .prepare_cached(
                    "SELECT CASE WHEN b.how='saw' THEN 'Witnessed: ' ELSE 'Told (claim): ' END || f.summary
                FROM beliefs b JOIN facts f ON f.id=b.fact_id WHERE b.entity_id=?1 AND b.source_turn IN (?2,?3) ORDER BY b.fact_id DESC LIMIT 4",
                )
                .map_err(err)?;
            let facts = stmt.query_map(params![id, player_turn, reply], |r| r.get::<_, String>(0)).map_err(err)?;
            for fact in facts {
                evidence.push(fact.map_err(err)?);
            }
            if evidence.is_empty() {
                continue;
            }
            direct += evidence.iter().filter(|line| line.starts_with("Heard ")).count();
            witnessed += evidence.iter().filter(|line| line.starts_with("Witnessed")).count();
            let mut peers = Vec::new();
            let mut participants = String::new();
            for (other, who) in &room {
                if other != id
                    && evidence.iter().any(|line| {
                        let action = line.split_once(" say (").map(|x| x.0).unwrap_or(line);
                        minds::mentioned(action, who)
                    })
                {
                    peers.push(*other);
                    participants += &format!("id {other}: {}\n", excerpt(who));
                }
            }
            let mut cast = self.react_block(*id, player)? + &self.plan_block(*id)?;
            let history = self.bond_history(*id, p)?;
            if !history.is_empty() {
                cast += &format!("\n<prior_reactions>Past feelings toward the player, subjective and possibly outdated.\n{history}</prior_reactions>");
            }
            let happened = evidence.iter().take(8).map(|s| excerpt(s)).collect::<Vec<_>>().join("\n");
            let prior = self.earlier_evidence(*id, name, &happened, player_turn, reply)?.join("\n");
            let involves_player = evidence.iter().any(|line| {
                if line.starts_with("Heard ") {
                    return line.starts_with(&format!("Heard {player} say ("));
                }
                minds::mentioned(line, player) || minds::mentioned(line, "you") || minds::mentioned(line, "your")
            });
            let direction = if involves_player {
                "Trust, affection and fear concern the player only. Put feelings about anyone else in others."
            } else {
                "The player did nothing here. Keep trust, affection and fear at zero. Record a change toward another participant only in others."
            };
            let body =
                format!("<react/>\n<time>{time}</time>\n{cast}\n<participants>{participants}</participants>\n<prior>{prior}</prior>\n<happened>{happened}</happened>\n{direction}");
            jobs.push(ReactionJob { id: *id, peers, body, involves_player });
            if jobs.len() == 6 {
                break;
            }
        }
        eprintln!("[ai] performer evidence: {} present, {direct} direct, {witnessed} witnessed, {} without personal evidence", room.len(), room.len() - jobs.len());
        Ok(jobs)
    }

    // Resolve addresses against the full roster first. Filtering it early
    // turns a blocked listener's namesake into an unambiguous addressee.
    fn barriers(&self,room:&Roster,text:&str)->Result<Barriers> {
        let mut barriers=self.active_barriers()?;
        if room.is_empty(){return Ok(barriers)}
        let scene=speech::without(text);
        if !barriers.distant.is_empty() && !(speech::spoken(text).len()==1 && super::words::affirms(&scene,&["shout","yell","scream"])) {
            barriers.sound.extend(&barriers.distant);
        }
        if super::words::any(&scene,&["asleep","headphones","earshot","closed door","cannot hear","can't hear"]){
            for (id,name) in room {
                let has=|phrases:&[&str]|phrases.iter().any(|s|super::words::affirms(&scene,&[&format!("{name} {s}")]));
                if has(&["is asleep","falls asleep","is behind a closed door"]){
                    barriers.sight.insert(*id);
                    barriers.sound.insert(*id);
                }else if has(&["puts on headphones","is wearing headphones","is out of earshot","cannot hear","can't hear"]){
                    barriers.sound.insert(*id);
                }
            }
        }
        Ok(barriers)
    }

    pub(super) fn active_barriers(&self)->Result<Barriers>{
        let mut barriers=Barriers::default();
        let mut q=self.db.prepare_cached("SELECT x.actor,x.detail FROM episodes x INDEXED BY episode_active
          WHERE x.kind='physical' AND x.until_at>?1 AND x.subject IN ('hearing','sleep','distance')
          AND (x.subject<>'distance' OR x.place=(SELECT location_id FROM entities WHERE id=x.actor))
          AND x.id=(SELECT max(id) FROM episodes WHERE actor=x.actor AND kind=x.kind AND subject=x.subject)").map_err(err)?;
        for row in q.query_map([self.now()?],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).map_err(err)?{
            let (id,detail)=row.map_err(err)?;
            match detail.as_str(){
                "asleep"|"behind a closed door"=>{barriers.sight.insert(id);barriers.sound.insert(id);}
                "distant"=>{barriers.distant.insert(id);}
                "clear"=>{}
                _=>{barriers.sound.insert(id);}
            }
        }
        Ok(barriers)
    }

    fn hear_reply_slice(&self, text:&str, before:&str, room:Option<&Roster>)->Result<()>{
        if text.trim().is_empty(){return Ok(())}
        let record=|chunk:&str|->Result<()>{
            if chunk.trim().is_empty(){return Ok(())}
            if room.is_some(){self.perceive(chunk,None,None,room)?}else{self.record_perceptions(chunk,None)?}
            self.aloud_for(chunk,None,before,room)?;
            self.physical(chunk,false)
        };
        // A change of hearing between quotes affects only subsequent lines.
        // Keep private, written and attributed multi-speaker blocks intact.
        if text.contains('[') || speech::private_exchange(text) || !speech::has_speech(text) ||
            !super::words::any(text,&["headphones","asleep","wakes up","woke up","earshot","closed door","across the room","comes closer"]) {
            return record(text)
        }
        let (mut start,mut offset)=(0,0);
        for (said,part) in speech::pieces(text){
            if said {offset+=part.len();continue}
            for clause in part.split_inclusive(['.','!',';','\n']){
                if super::words::any(clause,&["headphones","asleep","wakes up","woke up","earshot","closed door","across the room","comes closer"]){
                    record(&text[start..offset])?;
                    record(clause)?;
                    start=offset+clause.len();
                }
                offset+=clause.len();
            }
        }
        record(&text[start..])
    }

    pub(crate) fn hear_reply(&self,visible:&str,reply:&str,before:&str)->Result<()> {
        let Some(pid)=self.player()? else{return Ok(())};
        let Some(loc)=self.entity_location(pid)? else{return Ok(())};
        let tx=self.tx()?;
        let snapshot=self.db.prepare_cached("SELECT detail FROM episodes WHERE turn=?1 AND kind='audience' LIMIT 1").map_err(err)?
            .query_row([&self.turn],|r|r.get::<_,String>(0)).optional().map_err(err)?;
        if let Some(snapshot)=snapshot {
            let (quote,old):(String,Vec<(i64,String)>)=serde_json::from_str(&snapshot).map_err(err)?;
            let now=self.audience(loc)?;
            let common=old.iter().filter(|p|now.contains(p)).cloned().collect::<Vec<_>>();
            let record=|slice:&str,room:&Roster| self.hear_reply_slice(slice,before,Some(room));
            // Only a unique, unspoken anchor can put an utterance on one
            // side of the move. Ambiguous changes retain continuous witnesses.
            let anchor=if quote.is_empty(){None}else{
                let mut offset=0;
                let mut hits=Vec::new();
                for (spoken,part) in speech::pieces(visible) {
                    if !spoken {hits.extend(part.match_indices(&quote).map(|(i,_)|offset+i));}
                    offset+=part.len();
                }
                if hits.len()==1 { Some(hits[0]) } else { None }
            };
            if let Some(i)=anchor {
                record(&visible[..i],&old)?;
                record(&visible[i..],&now)?;
            }else{record(visible,&common)?;}
            if let Some(extra)=reply.strip_prefix(visible){self.aloud_for(extra,None,before,Some(&now))?;}
        }else{
            self.hear_reply_slice(visible,before,None)?;
            if let Some(extra)=reply.strip_prefix(visible).filter(|s|!s.is_empty()){
                self.record_aloud(extra,None,before)?;
            }
        }
        tx.commit().map_err(err)
    }

    // Travel dialogue is heard only by confirmed companions until an explicit
    // arrival. A quote about the road does not establish travel.
    pub(crate) fn hear_journey(&self,text:&str,player:&str,focus:Option<&str>,companions:&[i64])->Result<()>{
        static TRANSIT:std::sync::LazyLock<regex::Regex>=std::sync::LazyLock::new(||regex::Regex::new(r"(?i)\b(?:on (?:the|our|my) way|en route|during the (?:trip|drive|ride)|while (?:we |i )?(?:walk|drive|ride|travel)(?:ing)?|as (?:we|i) (?:walk|drive|ride|travel))\b").unwrap());
        static ARRIVE:std::sync::LazyLock<regex::Regex>=std::sync::LazyLock::new(||regex::Regex::new(r"(?i)\b(?:upon arrival|after arriving|(?:we|i) (?:arrive|reach|enter|step inside|get there)|once (?:inside|there))\b").unwrap());
        let mut offset=0;
        let mut moving=false;
        let mut arrival=text.len();
        for (said,part) in speech::pieces(text){
            if !said {
                let start=if moving {Some(0)} else {TRANSIT.find(part).map(|m|m.end())};
                if let Some(i)=start{
                    moving=true;
                    if let Some(m)=ARRIVE.find(&part[i..]){arrival=offset+i+m.start();break;}
                }
            }
            offset+=part.len();
        }
        if !moving{return self.hear_segment(text,player,focus)}
        let Some(pid)=self.player()? else{return Ok(())};
        let Some(loc)=self.entity_location(pid)? else{return Ok(())};
        let mut walking=self.audience(loc)?;
        walking.retain(|(id,_)|companions.contains(id));
        let tx=self.tx()?;
        let road=&text[..arrival];
        self.perceive(road,Some(player),Some(focus),Some(&walking))?;
        self.aloud_for(road,Some(player),"",Some(&walking))?;
        self.hear_segment(&text[arrival..],player,focus)?;
        tx.commit().map_err(err)
    }

    /// The rest of what the player said on a turn that took them somewhere: everything after
    /// `boundary` (see `continuity::crossing`), or the whole turn when their words don't show where
    /// they set off. `left` is who was with them before. Then it's known only by those it can't have
    /// missed: whoever made the trip too, whoever it names, and the one the story is with.
    pub(crate) fn hear_crossing(&self, text: &str, boundary: Option<usize>, player: &str, focus: Option<&str>, left: &Roster) -> Result<()> {
        let Some(pid) = self.player()? else { return Ok(()) };
        let Some(loc) = self.entity_location(pid)? else { return Ok(()) };
        let here = self.audience(loc)?;
        let behind: Vec<(i64, String)> = left.iter().filter(|p| !here.contains(p)).cloned().collect();
        let tx = self.tx()?;
        if let Some(at) = boundary {
            let came: Vec<i64> = left.iter().filter(|p| here.contains(p)).map(|p| p.0).collect();
            self.hear_journey(&text[at..], player, focus, &came)?;
            // “Good night, Oda!” called back from the door still reaches Oda.
            let farewells: Vec<(i64, String)> = speech::spoken(&speech::without_messages(&text[at..]))
                .into_iter()
                .filter(|said| called(&here, said).is_none())
                .filter_map(|said| Some((called(&behind, &said)?, said)))
                .collect();
            for (id, said) in farewells {
                if let Some(person) = behind.iter().find(|p| p.0 == id) {
                    self.perceive(&format!("“{said}”"), Some(player), Some(None), Some(std::slice::from_ref(person)))?;
                }
            }
        } else {
            let everyone: Vec<(i64, String)> = here.iter().chain(&behind).cloned().collect();
            let partner = focus.and_then(|name| named(&everyone, name));
            // Named in the telling or called by name; someone only talked about is neither.
            let telling = speech::around(text);
            let spoken: Vec<i64> = speech::spoken(text).iter().filter_map(|said| called(&everyone, said)).collect();
            let sure = |p: &(i64, String)| left.contains(p) && here.contains(p) || Some(p.0) == partner || spoken.contains(&p.0) || minds::mentioned(&telling, &p.1);
            let mut sure: Vec<(i64, String)> = everyone.iter().filter(|p| sure(p)).cloned().collect();
            if sure.is_empty() && (here.is_empty() || behind.is_empty()) {
                sure = everyone;
            }
            self.perceive(text, Some(player), Some(focus), Some(&sure))?;
            self.aloud_for(text, Some(player), "", Some(&sure))?;
        }
        tx.commit().map_err(err)
    }

    pub(crate) fn hear_segment(&self,text:&str,player:&str,focus:Option<&str>)->Result<()>{
        if text.trim().is_empty() || speech::is_ooc(text){return Ok(())}
        let tx=self.tx()?;
        self.record_words(text,player,focus)?;
        self.record_aloud(text,Some(player),"")?;
        tx.commit().map_err(err)
    }

    /// Player dialogue is captured before travel. Narrated evidence is captured
    /// under the reply variant, so cycling it leaves the player's words in place.
    pub(crate) fn record_perceptions(&self, text: &str, speaker: Option<&str>) -> Result<()> {
        self.perceive(text, speaker, None, None)
    }

    /// The player's words, for whoever they were meant for even when no name says so. `partner` is
    /// the character the story is with, when it's with one.
    pub(crate) fn record_words(&self, text: &str, player: &str, partner: Option<&str>) -> Result<()> {
        self.perceive(text, Some(player), Some(partner), None)
    }

    fn perceive(&self, text: &str, speaker: Option<&str>, partner: Option<Option<&str>>, roster: Option<&Roster>) -> Result<()> {
        if self.turn.is_empty() || speech::is_ooc(text) {
            return Ok(());
        }
        let Some(pid) = self.player()? else { return Ok(()) };
        let Some(loc) = self.entity_location(pid)? else { return Ok(()) };
        let local;
        let room = match roster { Some(list)=>list, None=>{local=self.audience(loc)?; &local} };
        let disguised = self.disguise()?.is_some();
        let speaker = if speaker.is_some() && disguised { Some("a disguised stranger") } else { speaker };
        let mut rows = delivered(room, text, speaker);
        if let (Some(player), Some(partner)) = (speaker, partner) {
            rows.extend(meant_for(room, text, player, partner));
        }
        if !rows.is_empty(){
            let blocked=self.barriers(room,text)?;
            rows.retain(|(id,line)|if line.starts_with("Witnessed:"){!blocked.sight.contains(id)}else{!blocked.sound.contains(id)});
        }
        if speaker.is_some() && speech::written_exchange(text) {
            // A recipient may be elsewhere. Resolve against all identified
            // contacts, refusing names that collide across locations.
            let mut stmt=self.db.prepare_cached("SELECT e.id,e.name FROM entities e JOIN knowledge k ON k.subject='entity' AND k.subject_id=e.id
              WHERE e.kind='npc' AND e.alive=1 AND k.state IN ('noticed','known')").map_err(err)?;
            let contacts=stmt.query_map([],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
            rows.retain(|(_,s)| !s.contains(" say (written claim):"));
            rows.extend(delivered(&contacts,text,speaker).into_iter().filter(|(_,s)|s.contains(" say (written claim):")));
        }
        if disguised && speaker.is_none() {
            // The referee applies disguise recognition to observed actions.
            rows.retain(|(_, body)| !body.starts_with("Witnessed:"));
        }
        if rows.is_empty() {
            return Ok(());
        }
        let tx = self.tx()?;
        let now = self.now()?;
        for (id, body) in rows {
            if speaker.is_some() && self.knowledge("entity", id)?.is_none_or(|k| k == super::fog::SENSED) {
                continue;
            }
            self.db
                .execute(
                    "INSERT INTO npc_memories(entity_id,at,source_turn,text)
                SELECT ?1,?2,?3,?4 WHERE NOT EXISTS(SELECT 1 FROM npc_memories WHERE source_turn=?3 AND entity_id=?1 AND text=?4)",
                    params![id, now, self.turn, body],
                )
                .map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    /// What was said out loud in front of everyone, kept for each person who was there, the
    /// speaker included, so anyone can be asked about it later.
    pub(crate) fn record_aloud(&self, text: &str, player: Option<&str>, before: &str) -> Result<()> {
        self.aloud_for(text,player,before,None)
    }

    fn aloud_for(&self, text: &str, player: Option<&str>, before: &str, roster:Option<&Roster>) -> Result<()> {
        if self.turn.is_empty() || !speech::has_speech(text) {
            return Ok(());
        }
        let Some(pid) = self.player()? else { return Ok(()) };
        let Some(loc) = self.entity_location(pid)? else { return Ok(()) };
        let local;
        let room = match roster { Some(list)=>list, None=>{local=self.audience(loc)?; &local} };
        let player = if player.is_some() && self.disguise()?.is_some() { Some("a disguised stranger") } else { player };
        let lines = if room.is_empty() { Vec::new() } else { aloud(room, text, player, before) };
        if lines.is_empty() {
            return Ok(());
        }
        let tx = self.tx()?;
        let now = self.now()?;
        let blocked=self.barriers(room,text)?;
        for (who, line) in lines {
            let body = format!("Aloud, {who} said: “{line}”");
            for (id, _) in room {
                if blocked.sound.contains(id){continue}
                // Told it in person already, and that's how they remember it.
                let heard: String = self.db.query_row(
                    "SELECT COALESCE(group_concat(text,char(10)),'') FROM npc_memories WHERE entity_id=?1 AND source_turn=?2 AND text LIKE 'Heard %'",
                    params![id, self.turn], |r| r.get(0)).map_err(err)?;
                if !heard.is_empty() && line.split_inclusive(['.', '!', '?']).all(|s| heard.contains(s.trim())) {
                    continue;
                }
                self.db
                    .execute(
                        "INSERT INTO npc_memories(entity_id,at,source_turn,text)
                    SELECT ?1,?2,?3,?4 WHERE NOT EXISTS(SELECT 1 FROM npc_memories WHERE source_turn=?3 AND entity_id=?1 AND text=?4)",
                        params![id, now, self.turn, body],
                    )
                    .map_err(err)?;
            }
        }
        tx.commit().map_err(err)
    }

    /// Talk this person was there for: the newest of it, whatever it was about, and older lines
    /// that match the question. "What ship?" shares no word with "The Nautilus, at dawn".
    pub(super) fn aloud_evidence(&self, id: i64, name: &str, query: &str, player_turn: &str) -> Result<Vec<String>> {
        let row = |r: &rusqlite::Row| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?));
        let mut recent: Vec<(i64, i64, String)> = Vec::new();
        {
            let mut q = self
                .db
                .prepare_cached(&format!("SELECT id,at,text FROM npc_memories WHERE entity_id=?1 AND source_turn IS NOT ?2 AND NOT {} ORDER BY id DESC LIMIT 8", personal("text")))
                .map_err(err)?;
            for hit in q.query_map(params![id, player_turn], row).map_err(err)? {
                recent.push(hit.map_err(err)?);
            }
        }
        let mut rows = Vec::new();
        if let Some(search) = memory::fts_query(&asked(query, name)) {
            let mut q = self
                .db
                .prepare_cached(&format!(
                    "SELECT m.id,m.at,m.text FROM npc_memory_fts JOIN npc_memories m ON m.id=npc_memory_fts.rowid
                    WHERE npc_memory_fts MATCH ?1 AND m.entity_id=?2 AND m.source_turn IS NOT ?3 AND NOT {personal} ORDER BY rank LIMIT 4",
                    personal = personal("m.text")
                ))
                .map_err(err)?;
            for hit in q.query_map(params![search, id, player_turn], row).map_err(err)? {
                rows.push(hit.map_err(err)?);
            }
        }
        // Matching dialogue has priority over filler, even if it is old.
        // Fill remaining room with recent talk, then restore delivery order.
        let mut budget = 1600_usize;
        let mut seen = std::collections::HashSet::new();
        let mut chosen = Vec::new();
        for (id, at, s) in rows.into_iter().chain(recent) {
            if !seen.insert(id) { continue; }
            let line = format!("{} — {}", clock::describe(at), excerpt(&s));
            if let Some(left) = budget.checked_sub(line.len()+1) {
                chosen.push((at,id,line));
                budget = left;
            }
        }
        chosen.sort_by_key(|&(at,id,_)| (at,id));
        Ok(chosen.into_iter().map(|(_,_,s)|s).collect())
    }

    pub(crate) fn perceived_turn(&self, id: i64, player_turn: &str, reply: &str) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached(&format!("SELECT text FROM npc_memories m WHERE entity_id=?1 AND source_turn IN (?2,?3) AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND {} ORDER BY id", personal("text"))).map_err(err)?;
        q.query_map(params![id, player_turn, reply], |r| r.get(0)).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)
    }

    /// Rank only after checking the listener. Reserve space for the newest relevant
    /// account, even when an older version has a stronger lexical match.
    #[cfg(test)]
    pub(crate) fn recollections(&self, id: i64, name: &str, query: &str) -> Result<Vec<String>> {
        self.earlier_evidence(id, name, query, "", "")
    }

    pub(super) fn earlier_evidence(&self, id: i64, name: &str, query: &str, player_turn: &str, reply: &str) -> Result<Vec<String>> {
        let Some(search) = memory::fts_query(&asked(query, name)) else { return Ok(Vec::new()) };
        let mut rows = Vec::new();
        let mine = format!(
            "SELECT m.at,m.id,m.text,rank FROM npc_memory_fts JOIN npc_memories m ON m.id=npc_memory_fts.rowid
                WHERE NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND npc_memory_fts MATCH ?1 AND m.entity_id=?2 AND m.source_turn IS NOT ?3 AND m.source_turn IS NOT ?4
                AND m.text NOT LIKE 'Heard % say (question):%' AND {}",
            personal("m.text")
        );
        for (sql, kind) in [
            (mine.as_str(), 0),
            (
                "SELECT b.at,b.fact_id,CASE WHEN b.how='saw' THEN 'Witnessed: ' ELSE 'Told (claim): ' ||
                CASE WHEN b.confidence<50 THEN '(uncertain) ' ELSE '' END ||
                CASE WHEN src.name IS NOT NULL THEN 'via '||src.name||' — ' ELSE '' END END || f.summary,rank
                FROM fact_fts JOIN facts f ON f.id=fact_fts.rowid JOIN beliefs b ON b.fact_id=f.id
                LEFT JOIN entities src ON src.id=b.from_id AND (src.kind='player' OR EXISTS(SELECT 1 FROM knowledge k WHERE k.subject='entity' AND k.subject_id=src.id AND k.state='known'))
                WHERE fact_fts MATCH ?1 AND b.entity_id=?2 AND b.source_turn IS NOT ?3 AND b.source_turn IS NOT ?4",
                1,
            ),
        ] {
            for order in ["rank, 1 DESC, 2 DESC", "1 DESC, 2 DESC"] {
                let mut q = self.db.prepare_cached(&format!("{sql} ORDER BY {order} LIMIT 3")).map_err(err)?;
                let hits = q
                    .query_map(params![search, id, player_turn, reply], |r| Ok((r.get::<_, i64>(0)?, kind, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, f64>(3)?)))
                    .map_err(err)?;
                for hit in hits {
                    rows.push(hit.map_err(err)?)
                }
            }
        }
        rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.2.cmp(&a.2)));
        let mut seen = std::collections::HashSet::new();
        rows.retain(|r| seen.insert(r.3.clone()));
        if rows.len() > 4 {
            rows[1..].sort_by(|a, b| a.4.total_cmp(&b.4));
            rows.truncate(4);
        }
        rows.sort_by_key(|r| (r.0, r.1, r.2));
        Ok(rows.into_iter().map(|(at, _, _, s, _)| format!("{} — {}", clock::describe(at), excerpt(&s))).collect())
    }
}

/// The words of a question worth searching a person's memory for.
fn asked(query: &str, name: &str) -> String {
    words(query)
        .split_whitespace()
        .filter(|word| {
            !matches!(*word, "ask" | "tell" | "remember" | "recall" | "know" | "heard" | "told" | "claim" | "question" | "witnessed" | "whisper" | "please" | "aloud" | "said")
                && !minds::mentioned(word, name)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn excerpt(s: &str) -> String {
    let t = memory::clip(s, 320);
    let mut text = t.replace('<', "‹").replace('>', "›").replace(['\r', '\n'], " ");
    if t.len() < s.len() {
        text.push('…')
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> (World, i64, i64, i64) {
        let w = World::in_memory().unwrap();
        let pid = w.ensure_player("Wren", "Inn").unwrap();
        let here = w.entity_location(pid).unwrap().unwrap();
        let npc = |name: &str| {
            let id = w.add_entity("npc", name, Some(here), 2).unwrap();
            w.db.execute("INSERT INTO npc_minds(entity_id) VALUES(?1)", [id]).unwrap();
            w.seed_mind(id, "Careful.", &[], "neutral").unwrap();
            w.learn("entity", id, "known").unwrap();
            id
        };
        let oda = npc("Oda");
        let pell = npc("Pell");
        (w, pid, oda, pell)
    }

    #[test]
    fn sole_company_is_one_person_met_and_present() {
        let (w, p, oda, pell) = room();
        assert!(!w.sole_company().unwrap(), "two people here");
        w.db.execute("UPDATE entities SET location_id = NULL WHERE id = ?1", [pell]).unwrap();
        assert!(!w.sole_company().unwrap(), "somebody else has been met");
        w.db.execute("DELETE FROM knowledge WHERE subject = 'entity' AND subject_id = ?1", [pell]).unwrap();
        assert!(w.sole_company().unwrap());
        let here = w.entity_location(p).unwrap();
        w.db.execute("UPDATE entities SET location_id = ?1 WHERE id = ?2", params![here, pell]).unwrap();
        assert!(!w.sole_company().unwrap(), "someone not met yet is listening");
        w.db.execute("UPDATE entities SET location_id = NULL WHERE id IN (?1, ?2)", [oda, pell]).unwrap();
        assert!(!w.sole_company().unwrap(), "nobody here");
    }

    #[test]
    fn legacy_personal_evidence_is_indexed_without_changing_the_owner() {
        let (w, p, oda, pell) = room();
        w.db.execute("INSERT INTO npc_memories(entity_id,at,text) VALUES(?1,480,'The citrine is missing.')", [oda]).unwrap();
        w.learn_claim(pell, "Wren sailed to Dunwall.", 60, Some(p), false, 2).unwrap();
        // Recreate the previous column sets and remove the search structures.
        for table in ["npc_memories", "beliefs"] {
            for suffix in ["i", "u", "d"] {
                w.db.execute_batch(&format!("DROP TRIGGER undo_{table}_{suffix}")).unwrap();
            }
        }
        w.db.execute_batch(
            "DROP TRIGGER personal_i; DROP TRIGGER personal_d; DROP TRIGGER personal_u;
            DROP TRIGGER fact_i; DROP TRIGGER fact_d; DROP TRIGGER fact_u;
            DROP TABLE npc_memory_fts; DROP TABLE fact_fts;
            DROP INDEX npc_memory_turn; DROP INDEX beliefs_turn;
            ALTER TABLE npc_memories DROP COLUMN source_turn;
            ALTER TABLE beliefs DROP COLUMN source_turn;
            PRAGMA user_version=16;",
        )
        .unwrap();
        let w = World::init(w.db).unwrap();
        assert_eq!(w.recollections(oda, "Oda", "citrine").unwrap().len(), 1);
        assert!(w.recollections(pell, "Pell", "citrine").unwrap().is_empty());
        assert_eq!(w.recollections(pell, "Pell", "Dunwall").unwrap().len(), 1);
        assert!(w.recollections(oda, "Oda", "Dunwall").unwrap().is_empty());
    }

    #[test]
    fn failed_reaction_rolls_back_feelings_and_retries_only_once() {
        let (mut w, _, oda, pell) = room();
        w.set_turn("r", "v").unwrap();
        let trust = || w.db.query_row("SELECT trust FROM npc_minds WHERE entity_id=?1", [oda], |r| r.get::<_, i64>(0)).unwrap();
        let before = trust();
        let r = minds::Reaction { id: oda, trust: -2, others: vec![minds::Toward { id: pell, feels: "disappointed".into() }], ..Default::default() };
        let jobs = [(r, vec![pell])];
        w.db.execute_batch("CREATE TEMP TRIGGER test_abort BEFORE INSERT ON relationships BEGIN SELECT RAISE(ABORT,'failed write'); END;").unwrap();
        assert!(w.commit_reactions(&jobs, "performed:r", "v").is_err());
        assert_eq!(trust(), before);
        assert_eq!(w.meta("performed:r").unwrap(), None);
        w.db.execute_batch("DROP TRIGGER test_abort;").unwrap();
        assert_eq!(w.commit_reactions(&jobs, "performed:r", "v").unwrap(), 1);
        assert_eq!(w.commit_reactions(&jobs, "performed:r", "v").unwrap(), 0);
        assert_eq!(trust(), before - 2);
    }

    #[test]
    fn one_listener_rule_handles_speaker_headers_suffixes_and_ambiguous_names() {
        let room = vec![(1, "Oda".to_string()), (2, "Pell".to_string()), (3, "Ava Reed".to_string()), (4, "Ava Brook".to_string())];
        for text in [
            "I whisper to Oda, “Pell has the key.”",
            "“Pell has the key,” I whisper to Oda.",
            "“Oda, did Pell arrive?”",
            "“Have you seen Pell, Oda?”",
            "I ask Oda what Pell knows.",
        ] {
            assert_eq!(listener(&room, text), Some(1), "{text}");
        }
        for text in [
            "“Does Pell have a key?”",
            "I tell Ava, “The code is blue.”",
            "I think, “Pell, the key.”",
            "I tell Oda, “Blue.” I tell Pell, “Green.”",
            "I whisper to a stranger, “Pell, the key.”",
        ] {
            assert_eq!(listener(&room, text), None, "{text}");
        }
        let lines = delivered(&room, "[Oda]\n“Pell, the bead is blue.”\n[Pell]\n“Oda, the ring is red.”", None);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].0 == 2 && lines[0].1.contains("Heard Oda"));
        assert!(lines[1].0 == 1 && lines[1].1.contains("Heard Pell"));
        let lines = delivered(&room, "“Blue,” I tell Oda. “Green,” I tell Pell.", Some("Wren"));
        assert_eq!(lines.iter().map(|x| x.0).collect::<Vec<_>>(), vec![1, 2]);
        let lines = delivered(&room, "I tell Oda, “Blue.” I tell Pell, “Green.”", Some("Wren"));
        assert_eq!(lines.iter().map(|x| x.0).collect::<Vec<_>>(), vec![1, 2]);
        assert!(lines[0].1.contains("Blue") && lines[1].1.contains("Green"));
        assert_eq!(delivered(&room, "[Oda]\n“Pell, the bead is blue.” Oda smiles.", None)[0].0, 2);
        assert!(listener(&room[..1], "“Pell! Where is the key?”").is_none());
    }

    #[test]
    fn casual_address_reaches_only_the_named_listener() {
        let (mut w, _, oda, pell) = room();
        w.set_turn("turn", "").unwrap();
        let text = "“So Oda? Thank you for coming.” I say trying to smile.";
        w.record_perceptions(text, Some("Wren")).unwrap();
        w.record_aloud(text, Some("Wren"), "").unwrap();
        // What she last felt isn't in her request to be given back; what she meant to do is its own part.
        w.db.execute("UPDATE npc_minds SET thoughts='Tired of the rain.', intent='Mend the net.' WHERE entity_id=?1", [oda]).unwrap();
        let jobs = w.reaction_jobs("turn", "reply", "Wren").unwrap();
        assert!(jobs[0].body.contains("<plan>Mend the net.</plan>") && !jobs[0].body.contains("Tired of") && !jobs[0].body.contains("Intends:"), "{}", jobs[0].body);
        assert_eq!(jobs.iter().map(|j| j.id).collect::<Vec<_>>(), [oda]);
        assert!(jobs[0].involves_player);
        assert!(w.perceived_turn(pell, "turn", "reply").unwrap().is_empty());
        let r = vec![(oda, "Oda".into()), (pell, "Pell".into())];
        assert!(aloud(&r, text, Some("Wren"), "").is_empty());
        for conflict in ["“Oda, listen.” I say to Pell.", "“Oda, listen.” I say to an unseen stranger.", "“Oda, listen.” I say in my head."] {
            assert!(delivered(&r, conflict, Some("Wren")).is_empty(), "{conflict}");
        }
        let typed = "I text Oda, “Meet at dawn.”";
        assert!(aloud(&r, typed, Some("Wren"), "").is_empty());
        assert_eq!(delivered(&r, typed, Some("Wren"))[0].0, oda);
        assert!(delivered(&r, "I type back: “Pell, meet at dawn.”", Some("Wren")).is_empty());
    }

    #[test]
    fn an_explicit_audience_differs_from_an_uninvolved_bystander() {
        let (mut w, p, oda, pell) = room();
        let nia = w.add_entity("npc", "Nia", w.entity_location(p).unwrap(), 2).unwrap();
        w.learn("entity", nia, "known").unwrap();
        w.set_turn("g", "").unwrap();
        w.record_perceptions("I tell Oda and Pell, “Nia owns the emerald.” I whisper to Nia, “The signal is blue.”", Some("Wren")).unwrap();
        w.record_perceptions("Oda and Pell saw Wren take the compass. Nia could have seen the compass.", None).unwrap();
        w.record_perceptions("[Oda]\nOda tells Pell that the rose is gone.\n[Pell]\n“Nia, the coin is gone.”", None).unwrap();
        w.record_perceptions("I tell everyone, “It is midnight.”", Some("Wren")).unwrap();
        for id in [oda, pell, nia] {
            let seen = w.perceived_turn(id, "g", "").unwrap().join("\n");
            assert!(seen.contains("midnight"));
            assert_eq!(seen.contains("emerald"), id != nia);
            assert_eq!(seen.contains("compass"), id != nia);
            assert_eq!(seen.contains("blue"), id == nia);
            assert_eq!(seen.contains("coin"), id == nia);
            assert_eq!(seen.contains("rose"), id == pell);
        }
    }

    #[test]
    fn words_that_name_nobody_reach_whoever_they_are_meant_for() {
        let (mut w, _, oda, pell) = room();
        let mut n = 0;
        let mut heard = |text: &str, partner: Option<&str>| {
            n += 1;
            let turn = format!("t{n}");
            w.set_turn(&turn, "").unwrap();
            w.record_words(text, "Wren", partner).unwrap();
            w.record_aloud(text, Some("Wren"), "").unwrap();
            w.set_turn("", "").unwrap();
            [oda, pell].map(|id| w.perceived_turn(id, &turn, "").unwrap().len())
        };
        // The way players write: the line, and then how they said it.
        for text in [
            "“So Oda? Ill be plain you are the first smith ive met who likes the rain. I bet your proud” \nI say trying to cheer her up a bit as best I could",
            "I look at her grinning saying\n“This is such a bad idea”\nDespite saying this I keep rowing",
            "I look amazed at her ledger.\n“You must have counted it all twice.”\nThe market closes as I have Pell come back to weigh the fish",
            "I settle down and light the lamp\n“You are staying for supper now right?”\nI pour the tea",
            "“Well this looks fresh.”",
            "I watch Pell leave. “What a fool.”",
            "The bell calls to her as we both start to get tired “Gosh I forgot how far it was”",
            "I admit clearly that the ledger is mine, and wait.",
        ] {
            assert_eq!(heard(text, Some("Oda")), [1, 0], "{text}");
        }
        // Someone else is meant, or nobody.
        assert_eq!(heard("I turn to Pell. “Another ale.”", Some("Oda")), [0, 1]);
        assert_eq!(heard("“Pell, another ale,” I say as loud as I could.", Some("Oda")), [0, 1]);
        assert_eq!(heard("I text my sister, “The key is copper.” “One minute,” I tell Pell.", Some("Oda")), [0, 1]);
        for text in ["I think, “What a fool.”", "I mutter under my breath, “What a fool.”", "I whisper to a stranger, “Copper.”", "I tell the guard, “Copper.”", "“Copper,” Pell says.", "Pell says as I sit “Copper.”", "The guard says “Copper.”", "OOC: “Copper.”",
            "I text my sister, “The key is copper.”", "I read the note. “Copper.”"] {
            assert_eq!(heard(text, Some("Oda")), [0, 0], "{text}");
        }
        // With nobody the story is about, only what the words themselves show.
        assert_eq!(heard("“Well this looks fresh.”", None), [0, 0]);
        assert_eq!(heard("I smile at Pell. “You came.”", None), [0, 1]);
    }

    #[test]
    fn everyone_there_remembers_what_was_said_aloud() {
        let (mut w, p, oda, pell) = room();
        let nia = w.add_entity("npc", "Nia", None, 2).unwrap();
        w.db.execute("INSERT INTO npc_minds(entity_id) VALUES(?1)", [nia]).unwrap();
        w.seed_mind(nia, "Careful.", &[], "neutral").unwrap();
        w.learn("entity", nia, "known").unwrap();
        let ask = "I raise my voice. “What was the last ship in?”";
        w.set_turn("p", "").unwrap();
        w.record_aloud(ask, Some("Wren"), "").unwrap();
        w.set_turn("n", "v").unwrap();
        w.record_aloud("Oda sets down a mug. “The Nautilus, out of Dunwall. Know it?” Pell grunts.", None, ask).unwrap();
        w.set_turn("", "").unwrap();
        for (id, name) in [(oda, "Oda"), (pell, "Pell")] {
            assert_eq!(w.aloud_evidence(id, name, "What did she say?", "next").unwrap().len(), 1);
            // It never reads as a personal memory, and asks for no reaction.
            assert!(w.memories_shown(id).is_empty() && w.perceived_turn(id, "p", "n").unwrap().is_empty());
            let view = w.viewpoints("Wren", &format!("I ask {name}, “What ship was it?”"), &[], "next").unwrap();
            assert!(view.contains("Aloud, Oda said: “The Nautilus, out of Dunwall.”") && !view.contains("no recorded answer"), "{view}");
        }
        assert!(w.reaction_jobs("p", "n", "Wren").unwrap().is_empty());
        // Someone who wasn't there can't tell you.
        w.move_entity(nia, w.entity_location(p).unwrap().unwrap()).unwrap();
        let view = w.viewpoints("Wren", "I ask Nia, “What ship was it?”", &[], "next").unwrap();
        assert!(view.contains("no recorded answer") && !view.contains("Nautilus"), "{view}");
        // Undone with the reply that told it.
        w.sync(&[super::super::undo::Live { id: "n".into(), variant: "other".into() }], None).unwrap();
        assert!(w.aloud_evidence(pell, "Pell", "ship", "next").unwrap().is_empty());
    }

    #[test]
    fn a_secret_is_never_kept_as_open_talk() {
        let room = vec![(1, "Oda".to_string()), (2, "Pell".to_string())];
        for (text, player, before) in [
            ("I whisper to Oda, “Copper.” “Nice night,” I say.", Some("Wren"), ""),
            ("I tell Oda, “Copper.”", Some("Wren"), ""),
            ("I tell a stranger, “Copper.”", Some("Wren"), ""),
            ("I think, “Copper.”", Some("Wren"), ""),
            ("OOC: “Copper.”", Some("Wren"), ""),
            ("“Pell, it's copper.”", Some("Wren"), ""),
            ("“Copper,” Oda says.", None, "I whisper to Oda, “Copper.”"),
            ("“Copper, got it,” Oda says.", None, "I tell Oda, “It's copper.”"),
            ("Across town, Nia says, “Copper.”", None, ""),
            ("Oda tells Pell, “Copper.” She nods. “All of it.”", None, ""),
            ("“Copper?” Oda asks.", None, ""),
        ] {
            assert!(aloud(&room, text, player, before).is_empty(), "{text}: {:?}", aloud(&room, text, player, before));
        }
        let said = |text: &str| aloud(&room, text, None, "");
        assert_eq!(said("“Storm's coming,” Pell says to you."), [("Pell".to_string(), "Storm's coming,".to_string())]);
        assert_eq!(said("[Oda]\n“Storm's coming.”")[0].0, "Oda");
        assert_eq!(said("Oda leans toward Pell. “Storm's coming.”")[0].0, "Oda");
        assert_eq!(said("“Storm's coming,” a sailor says.")[0].0, "someone here");
        assert!(said("“Storm's coming,” you say.").is_empty());
    }

    #[test]
    fn an_unconscious_npc_or_conflicting_cue_cannot_borrow_knowledge() {
        let (mut w, _, oda, pell) = room();
        w.set_turn("t", "").unwrap();
        let question = "I ask Oda, “Where is the garnet?”";
        assert!(w.question_speaker(question, &["Pell".into()]).unwrap().is_none());
        w.db.execute("UPDATE entities SET health=5 WHERE id=?1", [oda]).unwrap();
        assert!(w.question_speaker(question, &[]).unwrap().is_none());
        w.record_perceptions("I tell Oda, “The garnet is gone.”", Some("Wren")).unwrap();
        w.record_perceptions("Oda sees Wren take the garnet. Pell smiles, thinking of the garnet.", None).unwrap();
        for id in [oda, pell] {
            assert!(w.perceived_turn(id, "t", "").unwrap().is_empty());
        }
        w.put_on_disguise("trader", 0.9).unwrap();
        w.record_perceptions("I tell Pell, “The garnet is gone.”", Some("Wren")).unwrap();
        w.record_perceptions("Pell sees Wren take the garnet.", None).unwrap();
        let lines = w.perceived_turn(pell, "t", "").unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("stranger") && !lines[0].contains("Wren"));
    }

    #[test]
    fn a_mention_is_neither_a_listener_nor_a_witness() {
        let (mut w, _, oda, pell) = room();
        w.set_turn("p", "").unwrap();
        let line = "I whisper to Oda, “Pell buried a sapphire.” I think about the warrant.";
        for text in [line, line, "I think, “Pell, you are guilty.”", "I whisper to Nobody, “Oda, stay away.”", "OOC: I tell Pell, “The blackmail.”"] {
            w.record_perceptions(text, Some("Wren")).unwrap();
        }
        w.set_turn("n", "v").unwrap();
        w.record_perceptions("Pell never saw the sapphire. Oda smiles. Pell nods. Oda imagines the vault.", None).unwrap();
        let jobs = w.reaction_jobs("p", "n", "Wren").unwrap();
        let job = |id| jobs.iter().find(|j| j.id == id).unwrap();
        assert!(job(oda).body.contains("sapphire"));
        assert!(!job(pell).body.contains("sapphire"));
        assert!(job(oda).peers.is_empty());
        assert_eq!(w.perceived_turn(oda, "p", "n").unwrap().len(), 2);
        assert!(jobs.iter().all(|j| !["guilty", "warrant", "vault", "blackmail", "stay away"].iter().any(|bad| j.body.contains(bad))));
        assert!(w.recollections(pell, "Pell", "sapphire").unwrap().is_empty());
        let ambiguous = w.viewpoints("Wren", "“Where is the sapphire?”", &[], "").unwrap();
        assert!(ambiguous.contains("No single listener") && !ambiguous.contains("sapphire"));
    }

    #[test]
    fn claims_witnesses_and_corrections_are_personal_after_two_thousand_events() {
        let (mut w, p, oda, pell) = room();
        w.set_turn("a", "").unwrap();
        w.record_perceptions("I tell Oda, \"The moonstone is at the mill.\"", Some("Wren")).unwrap();
        w.set_turn("b", "").unwrap();
        w.record_perceptions("Oda sees Wren move the moonstone to the tower.", None).unwrap();
        w.set_turn("c", "").unwrap();
        w.record_perceptions("Oda whispers to Pell, “The moonstone is at the mill.”", None).unwrap();
        w.set_turn("d", "").unwrap();
        w.record_perceptions("I tell Oda, \"The moonstone was stolen from the tower.\"", Some("Wren")).unwrap();
        w.set_turn("", "").unwrap();
        w.db.execute_batch(
            "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<2100)
            INSERT INTO npc_memories(entity_id,at,text) SELECT e.id,500+n,'Bread bought on street '||n FROM entities e CROSS JOIN seq WHERE kind='npc';",
        )
        .unwrap();
        let search = |id, name| w.recollections(id, name, "Where is the moonstone?").unwrap().join("\n");
        let first = search(oda, "Oda");
        let second = search(pell, "Pell");
        assert!(first.find("mill").unwrap() < first.find("Witnessed").unwrap());
        assert!(first.find("Witnessed").unwrap() < first.find("stolen").unwrap());
        assert!(second.contains("Heard Oda") && second.contains("mill") && !second.contains("tower"));
        w.learn_claim(oda, "Wren owns an amethyst.", 30, Some(p), false, 2).unwrap();
        assert!(w.recollections(oda, "Oda", "amethyst").unwrap()[0].contains("claim"));
        assert!(w.recollections(pell, "Pell", "amethyst").unwrap().is_empty());
    }

    #[test]
    fn relationship_and_evidence_follow_variant_undo_and_retry() {
        let (mut w, p, oda, pell) = room();
        let loc = w.entity_location(p).unwrap().unwrap();
        w.set_turn("n", "a").unwrap();
        w.record_perceptions("Pell tells Oda, “I hid the sapphire.”", None).unwrap();
        let jobs = w.reaction_jobs("p", "n", "Wren").unwrap();
        assert_eq!(jobs[0].peers, vec![pell]);
        let mut misplaced = minds::Reaction { id: oda, trust: -3, affection: -2, fear: 3, ..Default::default() };
        jobs[0].restrict(&mut misplaced);
        assert_eq!((misplaced.trust, misplaced.affection, misplaced.fear), (0, 0, 0));
        let react = |feels: &str| (minds::Reaction { id: oda, trust: -1, others: vec![minds::Toward { id: pell, feels: feels.into() }], ..Default::default() }, vec![pell]);
        assert_eq!(w.commit_reactions(&[react("angry")], "performed:n", "a").unwrap(), 1);
        assert_eq!(w.commit_reactions(&[react("angry")], "performed:n", "a").unwrap(), 0);
        assert!(w.people_note(loc, p, "Wren").unwrap().unwrap().contains("Pell: angry"));
        assert!(!w.cast_block(&[pell], "Wren", false).unwrap().contains("angry"));
        w.set_turn("", "").unwrap();
        let variant = |v: &str| [super::super::undo::Live { id: "n".into(), variant: v.into() }];
        w.sync(&variant("b"), None).unwrap();
        assert!(w.recollections(oda, "Oda", "sapphire").unwrap().is_empty());
        w.set_turn("n", "b").unwrap();
        w.record_perceptions("Pell tells Oda, “I returned the ruby.”", None).unwrap();
        w.commit_reactions(&[react("grateful")], "performed:n", "b").unwrap();
        w.set_turn("", "").unwrap();
        assert!(w.viewpoints("Wren", "Oda", &[], "").unwrap().contains("grateful"));
        w.sync(&variant("a"), None).unwrap();
        assert!(w.recollections(oda, "Oda", "ruby").unwrap().is_empty());
        assert_eq!(w.recollections(oda, "Oda", "sapphire").unwrap().len(), 1);
        let lines = w.viewpoints("Wren", "Oda", &[], "").unwrap();
        assert!(lines.contains("angry") && !lines.contains("grateful"));
    }
}
