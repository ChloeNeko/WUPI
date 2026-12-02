//! Last safety net for prose: the dash tokens are banned, but the model can still spell one out
//! with byte tokens or route around it with " - ". Works on a stream, holding back a few chars
//! so a pattern split across chunks still gets caught.

const DASHES: [char; 6] = ['\u{2014}', '\u{2013}', '\u{2012}', '\u{2015}', '\u{2E3A}', '\u{2E3B}'];

fn clean(s: &str) -> String {
    let mut t = s.to_string();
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
    clean(s.trim()).trim().to_string()
}
