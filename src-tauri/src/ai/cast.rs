//! A multi-party exchange uses independent requests. Construct every prompt
//! before generating the first line. Display order is not evidence of hearing.
use super::{Ai, Open, Query, Resolved, StoryIn, compose, lock, note_key, prompt, prompts::live, sanitize, speech, story};

pub(super) struct Request {
    pub prompt: String,
    pub speaker: Option<String>,
}

impl Request {
    // Only show this person's dialogue. In particular, a generated second
    // heading must never turn into another person's words in the journal.
    pub fn dialogue(&self, output: &str) -> String {
        let Some(name) = self.speaker.as_deref() else {
            // In a mixed turn only the world can narrate the action. Drop
            // any dialogue or speaker section the model appended to it.
            let prose = output.split('[').next().unwrap_or_default().trim();
            return speech::pieces(prose).first().filter(|(quoted, _)| !*quoted).map(|(_, s)| sanitize::clean_text(s)).unwrap_or_default();
        };
        let header = format!("[{name}]");
        let text = output.trim();
        let text = text.strip_prefix(&header).unwrap_or(text).trim_start();
        let mut words = Vec::new();
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                break;
            }
            let before = line.split_once('[').map_or(line, |p| p.0);
            for (quoted, part) in speech::pieces(before) {
                if !quoted && !part.trim().is_empty() {
                    break;
                }
                if quoted {
                    words.extend(speech::spoken(part));
                }
            }
            if before.len() != line.len() {
                break;
            }
        }
        let reply = sanitize::clean_text(&words.join(" "));
        if reply.is_empty() { format!("{header}\n…") } else { format!("{header}\n\"{reply}\"") }
    }
}

impl Ai {
    /// Mandatory events and resolved actions still need the world narrator.
    pub(super) fn dialogue_note(&self, s: &StoryIn, turn: Option<&Resolved>) -> Option<story::Note> {
        let last = s.history.last()?;
        if !s.systems.world
            || last.cue.iter().any(|name| name.trim() == compose::SCENE_CUE)
            || !s.systems.performer
            || last.role != "player"
            || last.afterword
            || !last.nudge.trim().is_empty()
            || !s.kept.is_empty()
            || turn.is_some_and(|t| t.directed || !t.nudge.is_empty())
        {
            return None;
        }
        let existing = lock(&self.stories).get(&s.chat_id).notes.get(&note_key(last)).cloned();
        let note = existing.unwrap_or_else(|| story::Note { text: turn.map(|t| t.note.clone()).unwrap_or_default(), ..Default::default() });
        // The first question in a place also carries a scene description.
        // It can stay in the journal. Actual travel needs the world narrator.
        if note.directed
            || (note.text.contains("<scene") && note.text.contains("<outcome>"))
            || ["<event", "<ending", "<direction", "<decree"].iter().any(|tag| note.text.contains(tag))
        {
            return None;
        }
        Some(note)
    }

    fn separate_voices(&self, s: &StoryIn, turn: Option<&Resolved>,query:&Query) -> Result<Vec<Request>, String> {
        let Some(last) = s.history.last() else { return Ok(Vec::new()) };
        if !compose::has_cast(s) || !speech::has_speech(&last.text) {
            return Ok(Vec::new());
        }
        let Some(note) = self.dialogue_note(s, turn) else { return Ok(Vec::new()) };
        let world = self.world(&s.chat_id)?;
        let parts = lock(&world).dialogue_parts(&compose::clean(&s.player.name), &last.text, &last.cue, &last.id,query.personal())?;
        if parts.is_empty() {
            return Ok(Vec::new());
        }
        let mut requests = Vec::with_capacity(parts.len());
        if parts[0].needs_scene || note.text.contains("<outcome>") {
            let action = speech::without(&super::privacy::shared_text(&s.history, s.history.len() - 1));
            let mut visible = String::new();
            for tag in ["outcome", "condition", "here"] {
                if let Some((_, tail)) = note.text.split_once(&format!("<{tag}>"))
                    && let Some((body, _)) = tail.split_once(&format!("</{tag}>"))
                {
                    visible += &format!("<{tag}>{body}</{tag}>\n");
                }
            }
            let system = format!("{}\n{}", live(prompt::ACTION_ONLY), compose::style_block(s));
            let input = compose::player_turn(&action, &visible);
            let prompt = format!("{}{}{}{}", compose::BOS, compose::turn("system", &system), input, compose::MODEL_OPEN);
            requests.push(Request { speaker: None, prompt });
        }
        for part in parts {
            let name = compose::untag(&compose::clean(&part.name)).replace(['[', ']', '\r', '\n'], " ");
            let voice = super::character::voice(s, &part.name);
            let prompt = if part.heard.contains('?') {
                let user = format!(
                    "<speaker>{name}</speaker>\n<asking>{}</asking>\n{}\n<question>{}</question>",
                    compose::untag(&compose::clean(&s.player.name)),
                    part.view,
                    compose::untag(&compose::clean(&part.heard))
                );
                let system = format!("{}{voice}\n{}\n{}", live(prompt::PERSONAL_ANSWER), compose::measure_line(s), live(prompt::LINE_ONLY));
                format!("{}{}{}{}", compose::BOS, compose::turn("system", &system), compose::turn("user", &user), compose::MODEL_OPEN)
            } else {
                let user = format!(
                    "<speaker>{name}</speaker>\n<from>{}</from>\n{}\n<heard>{}</heard>",
                    compose::untag(&compose::clean(&s.player.name)),
                    part.view,
                    compose::untag(&compose::clean(&part.heard))
                );
                let system = format!("{}{voice}\n{}", live(prompt::PERSONAL_LINE), compose::measure_line(s));
                format!("{}{}{}{}", compose::BOS, compose::turn("system", &system), compose::turn("user", &user), compose::MODEL_OPEN)
            };
            requests.push(Request { speaker: Some(name), prompt });
        }
        let mut st = lock(&self.stories);
        st.get(&s.chat_id).notes.entry(note_key(last)).or_insert(note).isolated = true;
        st.save(&s.chat_id);
        Ok(requests)
    }

    pub(super) async fn reply_requests(&self, s: &StoryIn, open: Open, turn: Option<&Resolved>, query: &Query) -> Result<Vec<Request>, String> {
        if open == Open::Reply {
            let voices = self.separate_voices(s, turn,query)?;
            if !voices.is_empty() {
                return Ok(voices);
            }
        }
        Ok(vec![Request { speaker: None, prompt: self.narrator_prompt(s, open, turn, query).await }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_outgoing_voice_per_request() {
        let part = Request { speaker: Some("Oda".into()), prompt: String::new() };
        assert_eq!(part.dialogue("[Oda]\n\"Yes.\"\n[Pell]\n\"I saw it.\""), "[Oda]\n\"Yes.\"");
        assert_eq!(part.dialogue("[Pell]\n\"I saw it.\""), "[Oda]\n…");
        assert_eq!(part.dialogue("“Yes.” [Pell] \"No.\""), "[Oda]\n\"Yes.\"");
    }
}
