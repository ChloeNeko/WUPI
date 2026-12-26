//! Keep later character fields available without increasing the card budget.
//! Never write a shortened description back to the library.
use super::{compose, privacy};
use regex::Regex;
use std::sync::LazyLock;

// Accept natural headings, Markdown and exported JSON-like cards. Many pasted
// cards aren't valid JSON. Delimit by headings, not braces in the prose.
static FIELD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?m)(?:^[ \t#>*_-]*|[,{][ \t]*["'])(?P<label>["']?[\pL][\pL _/&-]{0,42})["']?[\t *]*(?::|$)"#).unwrap());

fn label(s: &str) -> String {
    s.trim_matches(['"', '\'', ' ', '*']).to_lowercase().replace(['_', '-'], " ")
}

fn core(key: &str) -> bool {
    matches!(
        key,
        "personality"
            | "personality traits"
            | "traits"
            | "temperament"
            | "voice"
            | "speech"
            | "speech style"
            | "speech patterns"
            | "speaking style"
            | "mannerisms"
            | "dialogue"
            | "dialogue examples"
            | "example dialogue"
            | "behavior"
            | "behaviour"
            | "quirks"
            | "habits"
            | "values"
            | "motivation"
            | "goals"
            | "boundaries"
            | "relationships"
            | "relationship"
            | "likes"
            | "dislikes"
    )
}

fn hidden(key: &str) -> bool {
    matches!(
        key,
        "private"
            | "private notes"
            | "private thoughts"
            | "thoughts"
            | "inner monologue"
            | "secret"
            | "secrets"
            | "hidden agenda"
            | "hidden identity"
            | "self secret"
            | "self secrets"
            | "unknown to others"
            | "private note"
            | "thought"
    )
}

// Clip on character boundaries. Never join unrelated fragments into a new fact.
fn excerpt(text: &str, n: usize) -> String {
    if text.chars().nth(n).is_none() {
        return text.to_owned();
    }
    if n < 16 {
        return text.chars().take(n).collect();
    }
    let room = n - 5;
    let front = room * 2 / 3;
    let start = text.char_indices().nth(front).unwrap().0;
    let end = text.char_indices().rev().nth(room - front - 1).unwrap().0;
    let head = &text[..start];
    let tail = &text[end..];
    let head = head.rsplit_once(char::is_whitespace).filter(|(_, s)| s.len() < 32).map_or(head, |(s, _)| s);
    let tail = tail.split_once(char::is_whitespace).filter(|(s, _)| s.len() < 32).map_or(tail, |(_, s)| s);
    format!("{head}\n...\n{tail}")
}

// Nested values under a private key must disappear as a unit. A field
// scanner alone could mistake their children for public headings.
fn redact_json(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(obj) => {
            obj.retain(|key, _| !hidden(&label(key)));
            obj.values_mut().for_each(redact_json);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(redact_json),
        _ => {}
    }
}

pub(super) fn fit(raw: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    let mut text = compose::clean(raw);
    if text.starts_with(['{', '['])
        && FIELD.captures_iter(&text).any(|m| hidden(&label(&m["label"])))
        && let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&text)
    {
        redact_json(&mut value);
        text = value.to_string();
    }
    privacy::remove_private_labels(&mut text);
    let fits = text.chars().nth(limit).is_none();
    if fits && !text.contains(['"', '\'', '#', '*', '\n', ':']) {
        return text;
    }
    let mut starts = vec![(0, false, false)];
    for field in FIELD.captures_iter(&text) {
        let key = label(&field["label"]);
        let heading = field.get(0).unwrap();
        if !heading.as_str().ends_with(':') && !heading.as_str().trim_start().starts_with(['#', '*']) && !core(&key) && !hidden(&key) {
            continue;
        }
        let offset = heading.start();
        let pos = if matches!(text.as_bytes().get(offset), Some(b',' | b'{')) { offset + 1 } else { offset };
        let item = (pos, core(&key), hidden(&key));
        if pos == 0 { starts[0] = item } else { starts.push(item) }
    }
    if fits && !starts.iter().any(|s| s.2) {
        return text;
    }
    let parts: Vec<_> = starts
        .iter()
        .enumerate()
        .filter_map(|(i, &(from, important, private))| {
            if private {
                return None;
            }
            let to = starts.get(i + 1).map_or(text.len(), |x| x.0);
            let part = text[from..to].trim();
            (!part.is_empty()).then_some((part, important))
        })
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    if parts.len() == 1 {
        return excerpt(parts[0].0, limit);
    }
    if parts.len() > limit / 20 {
        // With hundreds of fields retain identity plus the voice-bearing
        // sections. Avoid paying more for separators than for descriptions.
        let selected = parts.iter().enumerate().filter(|(i, (_, core))| *i == 0 || *core).map(|(_, p)| p.0).collect::<Vec<_>>();
        if selected.len() > 1 {
            return excerpt(&selected.join("\n"), limit);
        }
        return excerpt(&parts.iter().map(|p| p.0).collect::<Vec<_>>().join("\n"), limit);
    }
    let remaining = limit - (parts.len() - 1);
    let lengths = parts.iter().map(|(s, _)| s.chars().count()).collect::<Vec<_>>();
    let share = compose::fair_share(&lengths, remaining, remaining);
    let mut sizes = lengths.iter().map(|&n| n.min(share)).collect::<Vec<_>>();
    let mut extra = remaining - sizes.iter().sum::<usize>();
    for (i, n) in sizes.iter_mut().enumerate() {
        let add = extra.min(lengths[i] - *n);
        *n += add;
        extra -= add;
    }
    // A long biography cannot crowd out the character's speech and limits.
    for (i, (_, priority)) in parts.iter().enumerate() {
        if !priority || sizes[i] == lengths[i] {
            continue;
        }
        let mut need = (lengths[i] - sizes[i]).min(share);
        for j in 0..parts.len() {
            if parts[j].1 || sizes[j] <= share / 2 {
                continue;
            }
            let give = need.min(sizes[j] - share / 2);
            sizes[j] -= give;
            sizes[i] += give;
            need -= give;
            if need == 0 {
                break;
            }
        }
    }
    parts.iter().zip(sizes).map(|((s, _), n)| excerpt(s, n)).collect::<Vec<_>>().join("\n")
}

// Personal answers intentionally exclude biographies. Use only a small set
// of speech cues from the uniquely matched character's public trait fields.
pub(super) fn voice(story: &compose::StoryIn, name: &str) -> String {
    let main = (story.card.kind == "character" && story.card.cast.as_deref() != Some("group")).then_some((&story.card.name, &story.card.description));
    let mut matches = main
        .into_iter()
        .chain(story.members.iter().map(|p| (&p.name, &p.description)))
        .filter(|(who, _)| who.trim().eq_ignore_ascii_case(name.trim()));
    let Some((_, desc)) = matches.next() else { return String::new() };
    if matches.next().is_some() {
        return String::new();
    }
    let text = fit(&crate::world::scenario::split(desc).0, 6000);
    let mut cues = Vec::new();
    for field in FIELD.captures_iter(&text) {
        if !matches!(
            label(&field["label"]).as_str(),
            "voice" | "personality" | "speech" | "speech style" | "speaking style" | "tone" | "speech patterns" | "temperament"
        ) {
            continue;
        }
        let rest = &text[field.get(0).unwrap().end()..];
        let line = rest.trim_start().split(['\n', '}', ']']).next().unwrap_or_default();
        let line = &line[..FIELD.find(line).filter(|m| m.as_str().ends_with(':')).map_or(line.len(), |m| m.start())];
        static STYLE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"(?i)\b(?:terse|formal|informal|dry humor|soft[- ]spoken|blunt|wry|reserved|sarcastic|playful|theatrical|polite|hesitant|direct|gentle|cheerful|deadpan|quiet|talkative|warm)\b"
        ).unwrap()
        });
        for hit in STYLE.find_iter(line) {
            let word = hit.as_str().to_ascii_lowercase().replace('-', " ");
            if !cues.contains(&word) && crate::world::words::affirms(line, &[&word]) {
                cues.push(word)
            }
            if cues.len() >= 3 {
                break;
            }
        }
        if cues.len() >= 3 {
            break;
        }
    }
    if cues.is_empty() { String::new() } else { format!("\nSpeech style: {}.", cues.join(", ")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_late_fields_inside_budget() {
        let raw = format!(
            "{{\n  \"Backstory\": \"{}\",\n  \"Appearance\": \"green\",\n  \"Personality\": \"reserved\",\n  \"Speech\": \"dry humor\"\n}}",
            "Mira 夢 ".repeat(800)
        );
        for n in [160, 1500, 6000] {
            let out = fit(&raw, n);
            assert!(out.chars().count() <= n && out.contains("Mira") && out.contains("reserved") && out.contains("dry humor"), "{out}");
        }
        assert_eq!(fit("A shy sailor's daughter.", 100), "A shy sailor's daughter.");
        for n in 0..130 {
            assert!(fit(&raw, n).chars().count() <= n);
        }
    }
    #[test]
    fn holds_back_private_fields() {
        for raw in [
            r#"{"Secrets":"orchard","Voice":"quiet"}"#,
            r#"{"Secrets":{"Place":"orchard"},"Voice":"quiet"}"#,
            "Voice: quiet\n# Secrets\norchard",
            "Voice: quiet\n# Secrets\nThe orchard is behind the iron gate.",
            "Voice: quiet\nPrivate: orchard",
        ] {
            let out = fit(raw, 6000);
            assert!(!out.contains("orchard") && out.contains("quiet"), "{out}");
        }
    }
    #[test]
    fn prose_retains_both_ends() {
        let raw = format!("Mira {} speaks in riddles.", "sails ".repeat(1500));
        let out = fit(&raw, 1500);
        assert!(out.starts_with("Mira ") && out.ends_with("speaks in riddles.") && out.chars().count() <= 1500);
    }
}
