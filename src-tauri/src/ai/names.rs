//! Keeps the names models overuse out of the narrator's prose (the Cartographer has its own
//! retry, build::OVERUSED). The list is never shown to the model, since that would only plant
//! the names. Instead the stream is watched word by word: when one of them is about to appear,
//! the generation is cut just before it and steered past it (narrate_job), so the player never
//! sees it. A name the story already uses (in the card, a member, the player, the Codex or any
//! message) stays allowed, so a character the writer named that way is never touched.
//!
//! The player's own banned words (Settings > AI, local.rs) ride the same guard: any word, in any
//! case, never allowed, however the story uses it.

use super::compose::StoryIn;
use crate::world::build::OVERUSED;

/// The overused names this story hasn't used itself, lowercase.
pub fn banned_for(s: &StoryIn) -> Vec<String> {
    let mut seen = String::new();
    for t in [&s.card.name, &s.card.description, &s.player.name, &s.player.description] {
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
    held: String,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '\''
}

impl NameGuard {
    #[cfg(test)]
    pub fn new(banned: Vec<String>) -> Self {
        Self::with_words(banned, Vec::new())
    }

    pub fn with_words(banned: Vec<String>, words: Vec<String>) -> Self {
        NameGuard { banned, words, held: String::new() }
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
            let bare = word.trim_end_matches("'s");
            let lower = (!self.words.is_empty()).then(|| (word.to_lowercase(), bare.to_lowercase()));
            let named = capital && self.banned.iter().any(|b| b.eq_ignore_ascii_case(bare));
            let banned_word = lower.is_some_and(|(w, b)| self.words.iter().any(|x| *x == w || *x == b));
            if named || banned_word {
                let mut cut = from;
                while cut > 0 && self.held[..cut].ends_with(' ') {
                    cut -= 1;
                }
                let safe = self.held[..cut].to_string();
                let name = word.to_string();
                self.held.clear();
                return Push::Hit { safe, name };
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
        let out = self.held[..keep].to_string();
        self.held = self.held[keep..].to_string();
        Push::Text(out)
    }
}

/// Streams a prose completion through a NameGuard, calling `show` with every piece that's safe
/// to show. When an overused name begins, the stream is dropped just before it, one token is
/// generated with the name's first token banned (and, if that one leads back to the same name,
/// that token too), and the stream carries on from there. Banned words (`words`) go the same
/// way. After six catches in one reply the rest is let through rather than mangling the prose.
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
        let mut guard = NameGuard::with_words(banned.clone(), words.clone());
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
            end = llama::stream(http, server, body, cancel, |t| match guard.push(t) {
                Push::Text(s) => {
                    keep(&s, &mut kept);
                    true
                }
                Push::Hit { safe, name } => {
                    hit = Some((safe, name));
                    false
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
        eprintln!("[ai] narrator reached for a banned word or overused name ({name}); steering past it");
        if steer_at != kept.len() {
            steer.clear();
            steer_at = kept.len();
        }
        let bare = name.trim_end_matches("'s").to_string();
        let spaced = if kept.ends_with(|c: char| !c.is_whitespace() && !matches!(c, '"' | '\u{201C}' | '(' | '[')) { format!(" {bare}") } else { bare.clone() };
        for variant in [spaced, bare] {
            if let Some(id) = llama::tokenize(http, server, &variant).await?.first() {
                steer.push(*id);
            }
        }
        if hits >= 6 {
            banned.clear();
            words.clear();
            steer.clear();
        }
    }
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;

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
