//! Matching cue words in free text (the player's words, an action's "how", an NPC's intent)
//! without the accidents plain substring checks make: "night" inside "knight", "merc" inside
//! "mercy", "hurt" in "would never hurt her". Every keyword check in the engine goes through
//! here, and none of them can do more than steer an action the player (or an AI job) already
//! chose: words alone never start a roll, an injury or an event.
//!
//! A cue matches at the start of a word and must end there too, give or take an ordinary
//! ending: "fight" matches fights, fighting, fighter; "run" matches running; "carry" matches
//! carries. A cue ending in '*' is a stem and matches any word it starts ("carpent*" for
//! carpenter and carpentry). A cue of several words matches them in a row.

/// Lowercase words separated by single spaces, apostrophes kept, padded with a space each side.
pub fn normalize(text: &str) -> String {
    let t = text.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'");
    let t: String = t.chars().map(|c| if c.is_alphanumeric() || c == '\'' { c } else { ' ' }).collect();
    format!(" {} ", t.split_whitespace().collect::<Vec<_>>().join(" "))
}

const ENDINGS: [&str; 12] = ["", "s", "es", "ed", "d", "ing", "er", "ers", "ly", "'s", "ings", "ment"];

fn ending_ok(cue: &str, rest: &str) -> bool {
    if ENDINGS.contains(&rest) {
        return true;
    }
    // A doubled last letter before the ending: running, stopped.
    if let Some(last) = cue.chars().last() {
        if let Some(r) = rest.strip_prefix(last) {
            if ["ed", "ing", "er", "ers"].contains(&r) {
                return true;
            }
        }
    }
    false
}

/// Where a cue occurs in normalized text, as byte offsets of the start of each match.
fn find_in(t: &str, cue: &str) -> Vec<usize> {
    let (stem, prefix) = match cue.strip_suffix('*') {
        Some(s) => (s, true),
        None => (cue, false),
    };
    let c = normalize(stem);
    let c = c.trim();
    if c.is_empty() {
        return Vec::new();
    }
    // The last word of the cue may carry an ending; the ones before it must be whole.
    let (head, last) = match c.rsplit_once(' ') {
        Some((h, l)) => (format!("{h} "), l),
        None => (String::new(), c),
    };
    let mut out = Vec::new();
    let mut scan = |needle: String, ok: &dyn Fn(&str) -> bool| {
        let mut from = 0;
        while let Some(i) = t[from..].find(&needle) {
            let at = from + i;
            let after = at + needle.len();
            let rest_end = t[after..].find(' ').map(|j| after + j).unwrap_or(t.len());
            if prefix || ok(&t[after..rest_end]) {
                out.push(at + 1);
            }
            from = at + 1;
        }
    };
    scan(format!(" {head}{last}"), &|rest| ending_ok(last, rest));
    // carry: carries, carried.
    if let Some(stem) = last.strip_suffix('y').filter(|_| !prefix) {
        scan(format!(" {head}{stem}i"), &|rest| matches!(rest, "es" | "ed"));
    }
    out.sort_unstable();
    out
}

/// Whether the text mentions this cue.
pub fn mentions(text: &str, cue: &str) -> bool {
    !find_in(&normalize(text), cue).is_empty()
}

/// Every place a cue occurs in already normalized text (see `normalize`).
pub fn positions(normalized: &str, cue: &str) -> Vec<usize> {
    find_in(normalized, cue)
}

/// Where in the text a cue first and last occurs (offsets in the normalized text), so two
/// mentions can be put in order.
pub fn first_at(text: &str, cue: &str) -> Option<usize> {
    find_in(&normalize(text), cue).first().copied()
}

pub fn last_at(text: &str, cue: &str) -> Option<usize> {
    find_in(&normalize(text), cue).last().copied()
}

/// Whether the text mentions any of these cues.
pub fn any(text: &str, cues: &[&str]) -> bool {
    let t = normalize(text);
    cues.iter().any(|c| !find_in(&t, c).is_empty())
}

const NEGATIONS: [&str; 12] = ["not", "never", "no", "don't", "doesn't", "won't", "wouldn't", "didn't", "can't", "cannot", "without", "refuses"];

/// Whether the text says it, not its opposite: some cue appears without a negation in the few
/// words before it ("means to hurt her", never "would never hurt her").
pub fn affirms(text: &str, cues: &[&str]) -> bool {
    let t = normalize(text);
    cues.iter().any(|c| {
        find_in(&t, c).into_iter().any(|at| {
            let before: Vec<&str> = t[..at].split_whitespace().rev().take(4).collect();
            !before.iter().any(|w| NEGATIONS.contains(w) || w.ends_with("n't") || ["avoid", "avoids", "stop", "stops", "refuse"].contains(w))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_words_with_ordinary_endings() {
        assert!(mentions("I rest for the night", "night"));
        assert!(!mentions("I rest beside the knight", "night"));
        assert!(mentions("A sellsword, a merc for hire", "merc"));
        assert!(!mentions("I beg for mercy", "merc"));
        assert!(mentions("He's fighting in the pits", "fight"));
        assert!(mentions("Running errands all day", "run"));
        assert!(!mentions("Carve a rune", "run"));
        assert!(mentions("She carries the letter", "carry"));
        assert!(!mentions("Stretch my elbow", "bow"));
        assert!(mentions("the carpentry trade", "carpent*"));
        assert!(mentions("Go to bed, it's late", "bed"));
        assert!(!mentions("Sit by the bedside", "bed"));
        assert!(mentions("Keep an eye on him", "keep an eye"));
        assert!(!mentions("Keep an eyeglass", "keep an eye"));
        assert!(mentions("Watch over the gate", "watch over"));
        assert!(!mentions("In case it rains", "case the"));
    }

    #[test]
    fn a_negated_cue_doesnt_count() {
        assert!(affirms("Means to hurt Wren for what she did", &["hurt"]));
        assert!(!affirms("Would never hurt Wren", &["hurt"]));
        assert!(!affirms("Doesn't want to hurt Wren", &["hurt"]));
        assert!(!affirms("Hopes to avoid a fight with Wren", &["fight"]));
        assert!(affirms("Won't rest until Wren is dead; plans to kill her", &["kill"]));
    }
}
