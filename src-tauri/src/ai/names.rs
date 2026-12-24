//! Keeps the names models overuse out of the narrator's prose (the Cartographer has its own
//! retry, build::OVERUSED). The list is never shown to the model, since that would only plant
//! the names. Instead the stream is watched word by word: when one of them is about to appear,
//! the generation is cut just before it and steered past it (narrate_job), so the player never
//! sees it. A name the story already uses (in the card, a member, the player, the Codex or any
//! message) stays allowed, so a character the writer named that way is never touched.
//!
//! The player's own banned words (Settings > Local, local.rs) ride the same guard: any word, in any
//! case, never allowed, however the story uses it. So do the phrases learned from the player's
//! rerolls and edits (phrases.rs): the stream holds back only words that could still begin one,
//! and on a match it's cut at the phrase's first word that carries meaning.

use super::compose::StoryIn;
use crate::world::build::OVERUSED;

/// The overused names this story hasn't used itself, lowercase.
pub fn banned_for(s: &StoryIn) -> Vec<String> {
    let mut seen = String::new();
    for t in s.cards().flat_map(|c| [&c.name, &c.description]).chain([&s.player.name, &s.player.description]) {
        seen.push_str(t);
        seen.push(' ');
    }
    for m in &s.members {
        seen.push_str(&m.name);
        seen.push(' ');
        seen.push_str(&m.description);
        seen.push(' ');
    }
    for c in &s.codex {
        seen.push_str(&c.keywords.join(" "));
        seen.push(' ');
        seen.push_str(&c.description);
        seen.push(' ');
    }
    for m in &s.history {
        seen.push_str(&m.text);
        seen.push(' ');
    }
    let used: std::collections::HashSet<String> = seen.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect();
    OVERUSED.iter().filter(|n| !used.contains(**n)).map(|n| n.to_string()).collect()
}

/// What a chunk of the stream comes to.
#[derive(Debug, PartialEq)]
pub enum Push {
    /// Safe to show (may be empty: held back until the word it's part of is complete).
    Text(String),
    /// An overused name began: `safe` is everything before it (and the space before it), the
    /// rest of the generation is to be dropped.
    Hit { safe: String, name: String },
}

/// Holds back the word being written (and the space before it) until it's complete, so a name
/// can be caught before any of it is shown.
pub struct NameGuard {
    /// Overused names, lowercase: caught only written as a name, with a capital.
    banned: Vec<String>,
    /// Banned words, lowercase: caught however they're written.
    words: Vec<String>,
    /// Learned phrases, as the words phrases.rs matches.
    phrases: Vec<Vec<String>>,
    held: String,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '\'' || c == '\u{2019}'
}

/// A word without a possessive ending, straight or curly.
fn bare(word: &str) -> &str {
    word.strip_suffix("'s").or_else(|| word.strip_suffix("\u{2019}s")).unwrap_or(word)
}

/// A word as learned phrases are matched (phrases::words).
fn phrase_word(word: &str) -> String {
    word.replace('\u{2019}', "'").trim_matches('\'').to_lowercase()
}

impl NameGuard {
    #[cfg(test)]
    pub fn new(banned: Vec<String>) -> Self {
        Self::with_words(banned, Vec::new())
    }

    #[cfg(test)]
    pub fn with_words(banned: Vec<String>, words: Vec<String>) -> Self {
        Self::guard(banned, words, Vec::new())
    }

    pub fn guard(banned: Vec<String>, words: Vec<String>, phrases: Vec<Vec<String>>) -> Self {
        let phrases = phrases.into_iter().filter(|p| p.len() >= 2).collect();
        NameGuard { banned, words, phrases, held: String::new() }
    }

    /// The word where a learned phrase that ends at the last of `done` should be cut, if one does:
    /// its first word that carries meaning, so the little words before it still show.
    fn phrase_at(&self, done: &[(usize, usize, String)]) -> Option<usize> {
        self.phrases.iter().find_map(|p| {
            let k = p.len();
            let from = done.len().checked_sub(k)?;
            done[from..].iter().zip(p).all(|(d, w)| d.2 == *w).then(|| from + p.iter().position(|w| super::phrases::content(w)).unwrap_or(0))
        })
    }

    /// Where the complete words that could still begin a learned phrase start, if any do.
    fn phrase_start(&self, done: &[(usize, usize, String)]) -> Option<usize> {
        let longest = self.phrases.iter().map(Vec::len).max()?;
        let first = done.len().saturating_sub(longest.saturating_sub(1));
        (first..done.len()).find(|&s| {
            let tail = &done[s..];
            self.phrases.iter().any(|p| p.len() > tail.len() && tail.iter().zip(p).all(|(d, w)| d.2 == *w))
        })
    }

    /// Everything before byte `from` is safe; the rest of the generation is dropped.
    fn cut(&mut self, from: usize, name: String) -> Push {
        let mut cut = from;
        while cut > 0 && self.held[..cut].ends_with(' ') {
            cut -= 1;
        }
        let safe = self.held[..cut].to_string();
        self.held.clear();
        Push::Hit { safe, name }
    }

    pub fn push(&mut self, chunk: &str) -> Push {
        self.held.push_str(chunk);
        self.scan(false)
    }

    /// The stream ended: the last word is complete too.
    pub fn finish(&mut self) -> Push {
        self.scan(true)
    }

    fn scan(&mut self, end: bool) -> Push {
        let chars: Vec<(usize, char)> = self.held.char_indices().collect();
        // Complete words held so far, for learned phrases: (start, end, matchable form).
        let mut done: Vec<(usize, usize, String)> = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            if !is_word(chars[i].1) {
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len() && is_word(chars[i].1) {
                i += 1;
            }
            // Still being written: decide once it's done.
            if i == chars.len() && !end {
                break;
            }
            let from = chars[start].0;
            let to = chars.get(i).map(|c| c.0).unwrap_or(self.held.len());
            let word = &self.held[from..to];
            let capital = word.chars().next().is_some_and(char::is_uppercase);
            let bare = bare(word);
            let lower = (!self.words.is_empty()).then(|| (phrase_word(word), phrase_word(bare)));
            let named = capital && self.banned.iter().any(|b| b.eq_ignore_ascii_case(bare));
            let banned_word = lower.is_some_and(|(w, b)| self.words.iter().any(|x| *x == w || *x == b));
            if named || banned_word {
                let name = word.to_string();
                return self.cut(from, name);
            }
            if !self.phrases.is_empty() {
                let w = phrase_word(word);
                if !w.is_empty() {
                    done.push((from, to, w));
                    if let Some(at) = self.phrase_at(&done) {
                        let (from, to) = (done[at].0, done[at].1);
                        let name = self.held[from..to].to_string();
                        return self.cut(from, name);
                    }
                }
            }
        }
        if end {
            return Push::Text(std::mem::take(&mut self.held));
        }
        // Keep the trailing word and the spaces before it; everything earlier is checked.
        let keep = {
            let mut k = self.held.len();
            let tail: Vec<(usize, char)> = self.held.char_indices().rev().collect();
            let mut it = tail.into_iter().peekable();
            while let Some(&(p, c)) = it.peek() {
                if is_word(c) {
                    k = p;
                    it.next();
                } else {
                    break;
                }
            }
            while let Some(&(p, c)) = it.peek() {
                if c == ' ' {
                    k = p;
                    it.next();
                } else {
                    break;
                }
            }
            k
        };
        // And the complete words that could still be the start of a learned phrase.
        let keep = match self.phrase_start(&done) {
            Some(s) => {
                let mut k = done[s].0;
                while k > 0 && self.held[..k].ends_with(' ') {
                    k -= 1;
                }
                keep.min(k)
            }
            None => keep,
        };
        let out = self.held[..keep].to_string();
        self.held = self.held[keep..].to_string();
        Push::Text(out)
    }
}

/// Streams a prose completion through a NameGuard, calling `show` with every piece that's safe
/// to show. When an overused name begins, the stream is dropped just before it, one token is
/// generated with the name's first token banned (and, if that one leads back to the same name,
/// that token too), and the stream carries on from there. Banned words (`words`) go the same
/// way, and so do learned phrases (`phrases`), cut at their first word that carries meaning.
/// After six catches in one reply the rest is let through rather than mangling the prose.
/// `first` is the request body for `prompt`.
#[allow(clippy::too_many_arguments)]
pub async fn guarded_stream(
    http: &reqwest::Client,
    server: &super::engine::Server,
    first: &serde_json::Value,
    prompt: &str,
    budget: u32,
    bans: &[u32],
    mut banned: Vec<String>,
    mut words: Vec<String>,
    mut phrases: Vec<Vec<String>>,
    cancel: &mut tokio::sync::oneshot::Receiver<()>,
    mut show: impl FnMut(&str),
) -> Result<super::llama::StreamEnd, String> {
    use super::llama;
    use serde_json::json;
    let mut kept = String::new();
    let mut steer: Vec<u32> = Vec::new();
    let mut steer_at = usize::MAX;
    let mut hits = 0;
    let mut end = llama::StreamEnd { timings: None };
    loop {
        let mut guard = NameGuard::guard(banned.clone(), words.clone(), phrases.clone());
        let mut body = first.clone();
        body["prompt"] = json!(format!("{prompt}{kept}"));
        body["n_predict"] = json!(budget.saturating_sub((kept.chars().count() / 4) as u32).max(32));
        let mut lead = String::new();
        if !steer.is_empty() {
            let mut one = body.clone();
            one["n_predict"] = json!(1);
            one["logit_bias"] = json!(bans.iter().chain(steer.iter()).map(|&id| json!([id, false])).collect::<Vec<_>>());
            let (t, ids) = llama::complete_tokens(http, server, one).await?;
            // If this one comes back to the same name, its first token is banned as well.
            steer.extend(ids);
            lead = t;
            body["prompt"] = json!(format!("{prompt}{kept}{lead}"));
        }
        let mut hit: Option<(String, String)> = None;
        let mut keep = |safe: &str, kept: &mut String| {
            kept.push_str(safe);
            if !safe.is_empty() {
                show(safe);
            }
        };
        match guard.push(&lead) {
            Push::Text(t) => keep(&t, &mut kept),
            Push::Hit { safe, name } => hit = Some((safe, name)),
        }
        if hit.is_none() {
            end = llama::stream(http, server, body, cancel, |t| {
                // What came before was a draft: the reply starts over.
                let t = match super::prose::restarted(t) {
                    Some(rest) => {
                        guard = NameGuard::guard(banned.clone(), words.clone(), phrases.clone());
                        keep(super::prose::RESTARTED, &mut kept);
                        kept.clear();
                        rest
                    }
                    None => t,
                };
                match guard.push(t) {
                    Push::Text(s) => {
                        keep(&s, &mut kept);
                        true
                    }
                    Push::Hit { safe, name } => {
                        hit = Some((safe, name));
                        false
                    }
                }
            })
            .await?;
            if hit.is_none() {
                match guard.finish() {
                    Push::Text(t) => keep(&t, &mut kept),
                    Push::Hit { safe, name } => hit = Some((safe, name)),
                }
            }
        }
        let Some((safe, name)) = hit else { break };
        keep(&safe, &mut kept);
        hits += 1;
        eprintln!("[ai] narrator reached for a banned word, overused name or learned phrase ({name}); steering past it");
        if steer_at != kept.len() {
            steer.clear();
            steer_at = kept.len();
        }
        let bare = bare(&name).to_string();
        let spaced = if kept.ends_with(|c: char| !c.is_whitespace() && !matches!(c, '"' | '\u{201C}' | '(' | '[')) { format!(" {bare}") } else { bare.clone() };
        for variant in [spaced, bare] {
            if let Some(id) = llama::tokenize(http, server, &variant).await?.first() {
                steer.push(*id);
            }
        }
        if hits >= 6 {
            banned.clear();
            words.clear();
            phrases.clear();
            steer.clear();
        }
    }
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand in for llama-server that streams each script in turn: its pieces, then why it
    /// stopped. Returns the requests it got.
    fn scripted(scripts: Vec<(Vec<&'static str>, &'static str)>) -> (u16, std::thread::JoinHandle<Vec<serde_json::Value>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let run = std::thread::spawn(move || {
            let mut asked = Vec::new();
            let mut scripts = scripts.into_iter();
            while scripts.len() > 0 {
                let (mut c, _) = l.accept().unwrap();
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut path, mut len) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    if path.is_empty() {
                        path = line.clone();
                    }
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        len = n.trim().parse().unwrap();
                    }
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let out = if path.contains("/completion") {
                    let (pieces, stop) = scripts.next().unwrap();
                    asked.push(body);
                    let mut out = String::new();
                    for p in pieces {
                        out += &format!("data: {}\n\n", serde_json::json!({ "content": p, "stop": false }));
                    }
                    out + &format!("data: {}\n\n", serde_json::json!({ "content": "", "stop": true, "stop_type": stop, "timings": { "predicted_n": 1 } }))
                } else {
                    serde_json::json!({ "tokens": [] }).to_string()
                };
                write!(c, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{out}", out.len()).unwrap();
            }
            asked
        });
        (port, run)
    }

    #[tokio::test]
    async fn a_draft_is_taken_back_and_its_room_given_to_the_reply() {
        let prompt = format!("{}{}", super::super::compose::turn("user", "I knock."), super::super::compose::MODEL_OPEN);
        let (port, run) = scripted(vec![
            (vec!["The bell", " rings. ", "Rain.", "<channel|>", "She waves. ", "“Come"], "limit"),
            (vec![" in.”", " She steps aside."], "eos"),
        ]);
        for _ in 0..3 {
            super::super::format::note_reply(false);
        }
        let http = reqwest::Client::new();
        let server = super::super::engine::Server::at(port);
        let (_keep, mut cancel) = tokio::sync::oneshot::channel();
        let first = serde_json::json!({ "prompt": prompt, "n_predict": 6 });
        let (mut screen, mut back) = (String::new(), 0);
        guarded_stream(&http, &server, &first, &prompt, 6, &[], vec!["elara".into()], Vec::new(), Vec::new(), &mut cancel, |s| {
            if s == super::super::prose::RESTARTED {
                assert!(screen.starts_with("The bell rings."), "the draft was on screen: {screen:?}");
                back += 1;
                screen.clear();
            } else {
                screen.push_str(s);
            }
        })
        .await
        .unwrap();
        assert_eq!((screen.as_str(), back), ("She waves. “Come in.” She steps aside.", 1));
        let asked = run.join().unwrap();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[1]["prompt"], format!("{prompt}The bell rings. Rain.<channel|>She waves. “Come"));
        assert_eq!(asked[1]["n_predict"], 4, "the four tokens the draft took");
        // It writes drafts: the next replies are held until it's shown it stopped.
        assert!(super::super::format::hold_reply());
    }

    fn run(chunks: &[&str]) -> (String, Option<String>) {
        let mut g = NameGuard::new(vec!["kaelen".into(), "elara".into()]);
        let mut out = String::new();
        for c in chunks {
            match g.push(c) {
                Push::Text(t) => out += &t,
                Push::Hit { safe, name } => return (out + &safe, Some(name)),
            }
        }
        match g.finish() {
            Push::Text(t) => (out + &t, None),
            Push::Hit { safe, name } => (out + &safe, Some(name)),
        }
    }

    #[test]
    fn a_name_is_caught_before_any_of_it_shows() {
        assert_eq!(run(&["A man named", " Ka", "el", "en steps", " forward."]), ("A man named".into(), Some("Kaelen".into())));
        assert_eq!(run(&["\"", "Elara's", " gone,\" he says."]), ("\"".into(), Some("Elara's".into())));
        assert_eq!(run(&["The end, Elara"]), ("The end,".into(), Some("Elara".into())));
    }

    #[test]
    fn banned_words_are_caught_in_any_case() {
        let catch = |chunks: &[&str]| {
            let mut g = NameGuard::with_words(Vec::new(), vec!["ozone".into(), "tapestry".into()]);
            let mut out = String::new();
            for c in chunks {
                match g.push(c) {
                    Push::Text(t) => out += &t,
                    Push::Hit { safe, name } => return (out + &safe, Some(name)),
                }
            }
            match g.finish() {
                Push::Text(t) => (out + &t, None),
                Push::Hit { safe, name } => (out + &safe, Some(name)),
            }
        };
        assert_eq!(catch(&["The air smelled of oz", "one and rain."]), ("The air smelled of".into(), Some("ozone".into())));
        assert_eq!(catch(&["Ozone hung there."]), ("".into(), Some("Ozone".into())));
        assert_eq!(catch(&["A rich tapestry's threads."]), ("A rich".into(), Some("tapestry's".into())));
        assert_eq!(catch(&["Ozonelike haze."]), ("Ozonelike haze.".into(), None), "only the whole word");
    }

    fn phrased(chunks: &[&str]) -> (Vec<String>, Option<(String, String)>) {
        let p = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let mut g = NameGuard::guard(Vec::new(), Vec::new(), vec![p("shiver runs down"), p("the air thick with")]);
        let mut shown = Vec::new();
        for c in chunks {
            match g.push(c) {
                Push::Text(t) => shown.push(t),
                Push::Hit { safe, name } => return (shown, Some((safe, name))),
            }
        }
        match g.finish() {
            Push::Text(t) => shown.push(t),
            Push::Hit { safe, name } => return (shown, Some((safe, name))),
        }
        (shown, None)
    }

    #[test]
    fn a_learned_phrase_is_caught_at_its_first_word_that_means_something() {
        let (shown, hit) = phrased(&["A shiver", " runs ", "down your spine."]);
        assert_eq!(shown.concat(), "A");
        assert_eq!(hit, Some((String::new(), "shiver".into())));
        // The little words before it still show; the cut is at "air".
        let (shown, hit) = phrased(&["She waits. The air", " thick with smoke."]);
        assert_eq!(shown.concat() + &hit.as_ref().unwrap().0, "She waits. The");
        assert_eq!(hit.unwrap().1, "air");
        // Curly quotes and capitals don't hide it.
        let (_, hit) = phrased(&["\u{201C}Shiver runs down", " me,\u{201D} she says."]);
        assert_eq!(hit.unwrap().1, "Shiver");
    }

    #[test]
    fn only_words_that_could_begin_a_phrase_are_held_back() {
        let (shown, hit) = phrased(&["A shiver of cold ", "runs down your back."]);
        assert_eq!((shown.concat().as_str(), hit), ("A shiver of cold runs down your back.", None));
        // Words that can't begin one go out as soon as they're complete.
        let mut g = NameGuard::guard(Vec::new(), Vec::new(), vec![vec!["shiver".into(), "runs".into(), "down".into()]]);
        assert_eq!(g.push("The door opens and "), Push::Text("The door opens and".into()));
        assert_eq!(g.push("a shiver runs "), Push::Text(" a".into()), "held from where the phrase could start");
        assert_eq!(g.push("away."), Push::Text(" shiver runs away.".into()));
    }

    #[test]
    fn everything_else_passes_untouched() {
        let text = "Eleanor said elara is a word nobody uses, and the bells rang twice.";
        let (out, hit) = run(&[&text[..10], &text[10..31], &text[31..]]);
        assert_eq!((out.as_str(), hit), (text, None));
    }

    #[test]
    fn names_the_story_uses_are_allowed() {
        let s: StoryIn = serde_json::from_value(serde_json::json!({
            "chatId": "t", "card": { "kind": "character", "name": "Silas", "description": "A smuggler." },
            "player": { "name": "Wren" }, "profile": {}, "history": [{ "id": "1", "role": "narrator", "text": "Elara waves." }]
        }))
        .unwrap();
        let banned = banned_for(&s);
        assert!(!banned.contains(&"silas".to_string()) && !banned.contains(&"elara".to_string()));
        assert!(banned.contains(&"kaelen".to_string()));
    }
}
