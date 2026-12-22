//! Last safety net for prose: the dash tokens are banned, but the model can still spell one out
//! with byte tokens or route around it with " - ". Works on a stream, holding back a few chars
//! so a pattern split across chunks still gets caught.

const DASHES: [char; 6] = ['\u{2014}', '\u{2013}', '\u{2012}', '\u{2015}', '\u{2E3A}', '\u{2E3B}'];

/// A character of a script other than English's: Chinese, Japanese, Korean, Cyrillic, Greek,
/// Arabic, Hebrew, the Indic scripts, Thai and the rest, and the fullwidth forms Chinese text
/// writes its punctuation in. A multilingual model slips into another language now and then (a
/// Qwen 4 Performer line once ended "decide whether to刃", lab 2026-12-18), so its tokens are
/// banned outright (gguf::banned_token_ids) and anything that still gets through (an online
/// model, a character spelled out byte by byte) is taken out here. Latin letters with accents
/// (Zoë, café, Nguyễn), punctuation, symbols and emoji are all kept.
pub fn foreign(c: char) -> bool {
    matches!(c as u32,
        0x0370..=0x03FF // Greek
        | 0x0400..=0x07FF // Cyrillic, Armenian, Hebrew, Arabic, Syriac, Thaana, N'Ko
        | 0x0800..=0x1DFF // Indic, Thai, Lao, Tibetan, Myanmar, Georgian, Hangul Jamo, Ethiopic, Khmer, Mongolian
        | 0x1F00..=0x1FFF // Greek with accents
        | 0x2E80..=0x2FFF // CJK radicals
        | 0x3000..=0xD7FF // CJK punctuation, kana, CJK, Hangul
        | 0xE000..=0xFDFF // private use, CJK compatibility, Arabic forms
        | 0xFE10..=0xFE1F // vertical forms
        | 0xFE30..=0xFFEF // CJK compatibility forms, small forms, Arabic forms, fullwidth forms
        | 0xFFF0..=0xFFFF // specials, the replacement character a broken byte sequence leaves
        | 0x20000..=0x3FFFF // CJK extensions
    )
}

/// Chinese and Japanese punctuation, as the English mark it stands for.
fn english_mark(c: char) -> Option<char> {
    Some(match c {
        '\u{FF0C}' | '\u{3001}' => ',',
        '\u{3002}' | '\u{FF0E}' => '.',
        '\u{FF01}' => '!',
        '\u{FF1F}' => '?',
        '\u{FF1A}' => ':',
        '\u{FF1B}' => ';',
        '\u{FF08}' => '(',
        '\u{FF09}' => ')',
        '\u{300C}' | '\u{300D}' | '\u{300E}' | '\u{300F}' | '\u{FF02}' => '"',
        _ => return None,
    })
}

/// `s` without any character `foreign` keeps out (its punctuation becomes the English mark), and
/// without the double space one leaves.
pub fn without_foreign(s: &str) -> String {
    if !s.chars().any(foreign) {
        return s.to_string();
    }
    let mut kept = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(m) = english_mark(c) {
            kept.push(m);
            // "nods，then" reads "nods, then".
            if matches!(m, ',' | '.' | '!' | '?' | ':' | ';') && chars.peek().is_some_and(|n| n.is_alphanumeric()) {
                kept.push(' ');
            }
        } else if !foreign(c) {
            kept.push(c);
        }
    }
    let mut out = String::with_capacity(kept.len());
    for c in kept.chars() {
        if c == ' ' && out.ends_with(' ') {
            continue;
        }
        if matches!(c, '.' | ',' | '!' | '?' | ';' | ':') && out.ends_with(' ') && !out.trim_end().is_empty() {
            out.pop();
        }
        out.push(c);
    }
    out
}

fn clean(s: &str) -> String {
    let mut t = without_foreign(s);
    for d in DASHES {
        t = t.replace(&format!(" {d} "), ", ").replace(d, ", ");
    }
    t = t.replace(" -- ", ", ").replace("--", ", ").replace(" - ", ", ");
    // Markdown emphasis (the story is plain prose; asterisks never belong in it).
    t = t.replace('*', "");
    // Strip chat template markers if the model ever echoes one.
    for m in ["<|turn>", "<turn|>", "<|channel>", "<channel|>"] {
        t = t.replace(m, "");
    }
    t.replace(" ,", ",").replace(",,", ",")
}

#[derive(Default)]
pub struct DashFilter {
    held: String,
    started: bool,
}

impl DashFilter {
    /// Feeds a chunk, returns the text that is safe to show now.
    pub fn push(&mut self, chunk: &str) -> String {
        self.held.push_str(chunk);
        if !self.started {
            let trimmed = self.held.trim_start().to_string();
            self.held = trimmed;
            if self.held.is_empty() {
                return String::new();
            }
            self.started = true;
        }
        // Hold back a short tail that could be the start of a pattern.
        let keep = self
            .held
            .char_indices()
            .rev()
            .take(4)
            .filter(|(_, c)| *c == ' ' || *c == '-' || *c == '<' || DASHES.contains(c))
            .last()
            .map(|(i, _)| i)
            .unwrap_or(self.held.len());
        let ready: String = self.held[..keep].to_string();
        let ready = clean(&ready);
        self.held = self.held[keep..].to_string();
        ready
    }

    /// Whatever is still held back, once the stream ends.
    pub fn finish(&mut self) -> String {
        let rest = clean(&self.held);
        self.held.clear();
        rest.trim_end().to_string()
    }
}

/// One shot version for whole texts.
pub fn clean_text(s: &str) -> String {
    clean(super::prose::visible(s).trim()).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_scripts_go_and_english_with_its_accents_stays() {
        assert_eq!(without_foreign("She'll decide whether to刃."), "She'll decide whether to.");
        assert_eq!(without_foreign("Mira 说 smiles"), "Mira smiles");
        assert_eq!(without_foreign("He nods，then leaves。"), "He nods, then leaves.");
        assert_eq!(without_foreign("Привет, Wren"), ", Wren");
        assert_eq!(without_foreign("とても good"), " good");
        for kept in ["Zoë orders a café crème.", "Nguyễn waves.", "\u{201C}Fine,\u{201D} she says\u{2026}", "A heart \u{2764}\u{FE0F} and a dragon \u{1F409}.", "Señor Muñoz pays 5\u{00D7} the price."] {
            assert_eq!(without_foreign(kept), kept, "{kept}");
        }
        // The streaming filter takes them out too.
        let mut f = DashFilter::default();
        let mut out = f.push("Kaito grins. \"Sure");
        out += &f.push("刃 thing.\"");
        out += &f.finish();
        assert_eq!(out, "Kaito grins. \"Sure thing.\"");
    }
}
