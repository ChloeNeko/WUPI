//! Card creation and assistant tools.

pub(crate) mod designer {
    //! Card creation, editing, Quick Play and Codex tools.
    //!
    //! Descriptions are written as XML sections, a tag each (`<appearance>` ... `</appearance>`),
    //! so every AI that reads a card finds each fact under its name. The model answers in JSON
    //! (`{tag, text}` pairs, held to the allowed tags by the schema) and Rust renders the XML, so the
    //! tags are always well formed. Whatever an author wrote outside any tag stays above the sections.

    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};
    use tauri::State;

    use crate::narration::{Ai, AiState, engine, llama, lock, profiles, queue, sanitize};
    use crate::npc::compose::{self, BOS, CardIn, MODEL_OPEN, MessageIn, PersonIn, ProfileIn, StoryIn, attr, clean, turn, untag};
    use crate::prompts;

    /* Sections */

    pub const KINDS: [&str; 3] = ["character", "scenario", "world"];
    pub const CHARACTER: [&str; 8] = ["identity", "appearance", "personality", "speech", "background", "wants", "relationships", "setting"];
    pub const GROUP: [&str; 5] = ["identity", "dynamic", "relationships", "setting", "wants"];
    pub const WORLD: [&str; 8] = ["setting", "history", "places", "factions", "people", "rules", "culture", "player_role"];
    pub const SCENARIO: [&str; 6] = ["setting", "situation", "people", "places", "stakes", "player_role"];
    pub const PLAYER: [&str; 6] = ["identity", "appearance", "personality", "background", "skills", "belongings"];
    pub const PROFILE: [&str; 3] = ["about", "interests", "preferences"];

    fn kind_of(s: &str) -> &'static str {
        match s {
            "scenario" => "scenario",
            "world" => "world",
            _ => "character",
        }
    }

    fn is_group(kind: &str, cast: Option<&str>) -> bool {
        kind_of(kind) == "character" && cast == Some("group")
    }

    /// The sections a card of this kind is written in, in order.
    fn tags_for(kind: &str, cast: Option<&str>) -> &'static [&'static str] {
        match kind_of(kind) {
            "world" => &WORLD,
            "scenario" => &SCENARIO,
            _ if is_group(kind, cast) => &GROUP,
            _ => &CHARACTER,
        }
    }

    /// Every section a solo character, scenario or world can have, for the jobs that pick the kind.
    fn card_tags() -> Vec<&'static str> {
        let mut all: Vec<&'static str> = Vec::new();
        for t in CHARACTER.iter().chain(SCENARIO.iter()).chain(WORLD.iter()) {
            if !all.contains(t) {
                all.push(t);
            }
        }
        all
    }

    /// The opening tag's name, when a trimmed line opens on one of ours.
    fn tag_name(line: &str) -> Option<&str> {
        let inner = line.strip_prefix('<')?;
        let end = inner.find('>')?;
        let name = &inner[..end];
        (!name.is_empty() && name.len() <= 32 && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')).then_some(name)
    }

    fn put(list: &mut Vec<(String, String)>, tag: &str, text: &str) {
        let text = text.trim();
        match list.iter_mut().find(|(t, _)| t == tag) {
            Some((_, body)) if !text.is_empty() => {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(text);
            }
            Some(_) => {}
            None => list.push((tag.to_string(), text.to_string())),
        }
    }

    /// A description's tagged sections in order, and whatever stands outside any of them.
    pub fn parse(desc: &str) -> (String, Vec<(String, String)>) {
        let lines: Vec<&str> = desc.lines().collect();
        let mut loose: Vec<&str> = Vec::new();
        let mut sections: Vec<(String, String)> = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            let t = lines[i].trim();
            if let Some(name) = tag_name(t) {
                let close = format!("</{name}>");
                let rest = &t[name.len() + 2..];
                if let Some(body) = rest.strip_suffix(close.as_str()) {
                    put(&mut sections, name, body);
                    i += 1;
                    continue;
                }
                if let Some(n) = lines[i + 1..].iter().position(|l| l.trim().ends_with(close.as_str())) {
                    let mut body: Vec<&str> = Vec::new();
                    if !rest.trim().is_empty() {
                        body.push(rest);
                    }
                    body.extend(&lines[i + 1..i + 1 + n]);
                    let last = lines[i + 1 + n].trim();
                    let before = &last[..last.len() - close.len()];
                    if !before.trim().is_empty() {
                        body.push(before);
                    }
                    put(&mut sections, name, &body.join("\n"));
                    i += n + 2;
                    continue;
                }
            }
            loose.push(lines[i]);
            i += 1;
        }
        (loose.join("\n").trim().to_string(), sections)
    }

    /// Sections as XML, in the kind's order (any others after, as they came), empty ones left out.
    pub fn render(loose: &str, sections: &[(String, String)], order: &[&str]) -> String {
        let rank = |t: &str| order.iter().position(|o| *o == t).unwrap_or(order.len());
        let mut kept: Vec<&(String, String)> = sections.iter().filter(|(_, b)| !b.trim().is_empty()).collect();
        kept.sort_by_key(|(t, _)| rank(t));
        let mut parts: Vec<String> = Vec::new();
        if !loose.trim().is_empty() {
            parts.push(loose.trim().to_string());
        }
        for (t, b) in kept {
            parts.push(format!("<{t}>\n{}\n</{t}>", b.trim()));
        }
        parts.join("\n\n")
    }

    /// The description with these sections replaced, added, or (empty text) removed.
    pub fn merge(desc: &str, changes: &[(String, String)], order: &[&str]) -> String {
        let (loose, mut sections) = parse(desc);
        for (tag, text) in changes {
            match sections.iter_mut().find(|(t, _)| t == tag) {
                Some(s) => s.1 = text.clone(),
                None => sections.push((tag.clone(), text.clone())),
            }
        }
        render(&loose, &sections, order)
    }

    /// Model text, made safe to keep: the usual clean up, and no angle brackets (they'd break the tags).
    fn tidy(s: &str) -> String {
        sanitize::clean_text(s).replace(['<', '>'], "").trim().to_string()
    }

    /// One line, at most 80 characters (a name), ending on a whole word.
    fn tidy_line(s: &str) -> String {
        capped(&tidy(s).split_whitespace().collect::<Vec<_>>().join(" "), 80).trim_end_matches(['.', ',']).to_string()
    }

    /// The `{tag, text}` pairs of an answer, only the allowed tags. Empty texts are kept only when
    /// they mean "remove this section" (the Card Wizard).
    fn sections_of(v: &Value, allowed: &[&str], keep_empty: bool) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for s in v.as_array().into_iter().flatten() {
            let tag = s["tag"].as_str().unwrap_or("");
            if !allowed.contains(&tag) {
                continue;
            }
            let text = capped(&tidy(s["text"].as_str().unwrap_or("")), MAX_TEXT);
            if text.is_empty() && !keep_empty {
                continue;
            }
            match out.iter_mut().find(|(t, _)| t == tag) {
                Some(x) => x.1 = text,
                None => out.push((tag.to_string(), text)),
            }
        }
        out
    }

    /// No length limits on text in the grammar: llama.cpp writes a `maxLength` of hundreds as that
    /// many nested optional rules, which cut a section off mid-word where the limit fell and slowed
    /// writing from 43 to 11 tokens a second (lab, 2026-12-18). Lengths are kept in Rust instead
    /// (`sections_of`, `capped`) and by each call's token budget.
    fn sections_schema(tags: &[&str], min: usize, allow_empty: bool) -> Value {
        json!({
            "type": "array",
            "minItems": min,
            "maxItems": tags.len(),
            "items": {
                "type": "object",
                "properties": {
                    "tag": { "type": "string", "enum": tags },
                    "text": { "type": "string", "minLength": if allow_empty { 0 } else { 1 } }
                },
                "required": ["tag", "text"]
            }
        })
    }

    fn intros_schema(min: usize, max: usize) -> Value {
        json!({ "type": "array", "minItems": min, "maxItems": max, "items": { "type": "string", "minLength": 1 } })
    }

    /// The most a section (or an introduction, or a Codex entry) is kept to, cut back to its last
    /// whole sentence.
    const MAX_TEXT: usize = 2400;

    /// Text held to `max` characters, ending on a whole sentence (or a whole word).
    fn capped(t: &str, max: usize) -> String {
        let t = t.trim();
        if t.chars().count() <= max {
            return t.to_string();
        }
        let head: String = t.chars().take(max).collect();
        match sentence_end(&head) {
            Some(end) if end > head.len() / 2 => head[..end].trim().to_string(),
            _ => head[..head.rfind(' ').unwrap_or(head.len())].trim().to_string(),
        }
    }

    /// Where the text's last sentence ends: the byte just past its last closing mark. A curly
    /// quote is three bytes, so the end is counted past the whole character, never inside it.
    fn sentence_end(t: &str) -> Option<usize> {
        t.char_indices().rev().find(|(_, c)| matches!(c, '.' | '!' | '?' | '"' | '\u{201D}')).map(|(i, c)| i + c.len_utf8())
    }

    /// Back to the last whole sentence, when a prose answer was cut off mid-sentence.
    fn whole_sentences(s: &str) -> String {
        let t = s.trim();
        if t.ends_with(['.', '!', '?', '"', '\u{201D}', '*', ')']) {
            return t.to_string();
        }
        match sentence_end(t) {
            Some(end) if end > t.len() / 2 => t[..end].trim().to_string(),
            _ => t.to_string(),
        }
    }

    fn cut(t: &str, n: usize) -> String {
        let t = clean(t);
        if t.chars().count() > n { t.chars().take(n).collect::<String>() + "..." } else { t }
    }

    /* What the frontend sends and gets back */

    /// A card as the editor or the wizard has it.
    #[derive(Deserialize, Clone, Default)]
    #[serde(rename_all = "camelCase", default)]
    pub struct DraftIn {
        pub kind: String,
        pub cast: Option<String>,
        pub name: String,
        pub description: String,
        pub goal: String,
        pub introductions: Vec<String>,
    }

    #[derive(Serialize, Default)]
    #[serde(rename_all = "camelCase")]
    pub struct DraftOut {
        kind: String,
        cast: Option<String>,
        name: String,
        description: String,
        goal: String,
        introductions: Vec<String>,
    }

    impl DraftOut {
        fn from_in(d: &DraftIn) -> DraftOut {
            let kind = kind_of(&d.kind).to_string();
            let cast = (kind == "character").then(|| d.cast.clone().unwrap_or_else(|| "solo".into()));
            DraftOut {
                kind,
                cast,
                name: d.name.clone(),
                description: d.description.clone(),
                goal: d.goal.clone(),
                introductions: d.introductions.clone(),
            }
        }
    }

    fn default_profile() -> ProfileIn {
        ProfileIn {
            pronouns: String::new(),
            distance: String::new(),
            narration: String::new(),
            tracking: String::new(),
        }
    }

    /// A story around a card that has none yet, for the blocks every prose job reads (<style>, the
    /// card, <player>).
    fn story_of(d: &DraftIn, members: &[PersonIn], player: PersonIn, profile: &ProfileIn) -> StoryIn {
        let kind = kind_of(&d.kind);
        // A Scenario's Goal goes where the frontend puts it, so world_block cuts it out of sight.
        let goal = d.goal.trim();
        let description =
            if kind == "scenario" && !goal.is_empty() { format!("{}\n\n# Goal\n{goal}", d.description.trim_end()) } else { d.description.clone() };
        StoryIn {
            chat_id: String::new(),
            card: CardIn { kind: kind.into(), name: d.name.clone(), description, cast: d.cast.clone(), quick: false, themes: Vec::new(), perspective: String::new() },
            setting: None,
            members: members.to_vec(),
            player,
            codex: Vec::new(),
            profile: profile.clone(),
            history: Vec::new(),
            reroll_of: None,
            legacy: None,
            systems: crate::npc::systems::Systems::all_on(),
            kept: Vec::new(),
            reworded: None,
            skip_update: None,
            meters: Vec::new(),
        }
    }

    /// A card (or the wizard's draft) as the Designer reads it.
    fn card_block(tag: &str, d: &DraftIn, members: &[PersonIn]) -> String {
        let kind = kind_of(&d.kind);
        let cast = if kind == "character" { format!(" cast=\"{}\"", attr(d.cast.as_deref().unwrap_or("solo"))) } else { String::new() };
        let mut out = format!("<{tag} kind=\"{kind}\"{cast} name=\"{}\">\n", attr(&clean(&d.name)));
        let (open, _) = crate::world::scenario::split(&d.description);
        out += &format!("<description>\n{}\n</description>\n", cut(&open, 8000));
        if kind == "scenario" && !d.goal.trim().is_empty() {
            out += &format!("<goal>{}</goal>\n", untag(&clean(&d.goal)));
        }
        for i in d.introductions.iter().filter(|t| !t.trim().is_empty()).take(4) {
            out += &format!("<introduction>\n{}\n</introduction>\n", untag(&cut(i, 1500)));
        }
        out += &format!("</{tag}>\n");
        for m in members {
            out += &format!("<member name=\"{}\">\n{}\n</member>\n", attr(&clean(&m.name)), cut(&m.description, 1500));
        }
        out
    }

    pub(in crate::narration) fn instructions_block(i: &str) -> String {
        let i = clean(i);
        if i.is_empty() { String::new() } else { format!("<instructions>\n{}\n</instructions>\n", untag(&i)) }
    }

    /// One of the jobs that write a card: what they share, the job, then its data.
    fn card_job(job: &str, data: &str) -> String {
        compose::system(&format!("{}\n\n{job}", prompts::CARDS), data)
    }

    pub(in crate::narration) fn whole_prompt(system: &str, user: &str) -> String {
        let context = if system.trim().is_empty() { String::new() } else { turn("system", system) };
        BOS.to_string() + &context + &turn("user", user.trim_end()) + MODEL_OPEN
    }

    /// One structured Designer call, retried as every structured job is.
    async fn ask_json(ai: &Ai, label: &str, prompt: &str, n: u32, schema: Value) -> Result<Value, String> {
        let bans = ai.bans().await.clone();
        ai.ask::<Value>(queue::TURN, label, || profiles::data_prose(engine::SLOT_MISC, prompt, n, 0.8, schema.clone(), &bans)).await
    }

    /// The engine ready, and any story reply being written finished first.
    pub(in crate::narration) async fn ready(ai: &Ai) -> Result<(), String> {
        ai.engine.narrator.ready().await?;
        ai.wait_narrator_idle().await;
        Ok(())
    }

    /// A new introduction for a card: its opening scene, in the player's <style>.
    async fn write_intro(
        ai: &Ai,
        d: &DraftIn,
        members: &[PersonIn],
        profile: &ProfileIn,
        instructions: &str,
    ) -> Result<String, String> {
        // Written for whoever plays the card next.
        let s = story_of(d, members, PersonIn { name: "{{user}}".into(), description: String::new() }, profile);
        let system = compose::system(prompts::INTRODUCTION, &(compose::style_block(&s) + &compose::world_block(&s, 6000)));
        let inner = instructions_block(instructions);
        let request = if inner.is_empty() { "<introduction/>".to_string() } else { format!("<introduction>\n{inner}</introduction>") };
        let p = whole_prompt(&system, &request);
        let bans = ai.bans().await.clone();
        let n = profiles::REPLY_TOKENS + 200;
        let body = profiles::prose(engine::SLOT_MISC, &p, n, 1.0, &bans);
        let text = ai.gpu.run(queue::TURN, "designer introduction", || llama::complete(&ai.http, &ai.engine.narrator, body.clone())).await?;
        let out = whole_sentences(&sanitize::clean_text(&text));
        if out.trim().is_empty() {
            return Err("the introduction came back empty".into());
        }
        Ok(out)
    }

    /* The card editor's assist buttons */

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct AssistIn {
        /// description, name, goal or introduction.
        field: String,
        #[serde(default)]
        card: DraftIn,
        #[serde(default)]
        members: Vec<PersonIn>,
        #[serde(default)]
        instructions: String,
        #[serde(default = "default_profile")]
        profile: ProfileIn,
    }

    /// One field of a card, written by the Designer: the description (in sections), the name, a
    /// Scenario's goal, or a new introduction.
    #[tauri::command]
    pub async fn ai_card_assist(ai: State<'_, AiState>, input: AssistIn) -> Result<String, String> {
        card_assist(&*ai.get()?, input).await
    }

    async fn card_assist(ai: &Ai, input: AssistIn) -> Result<String, String> {
        ready(ai).await?;
        let d = &input.card;
        if input.field == "introduction" {
            return write_intro(ai, d, &input.members, &input.profile, &input.instructions).await;
        }
        let kind = kind_of(&d.kind);
        let cast = d.cast.as_deref();
        let tags = tags_for(kind, cast);
        let field = match input.field.as_str() {
            "name" => "name",
            "goal" => "goal",
            _ => "description",
        };
        let user = format!("{}{}<field name=\"{field}\"/>", card_block("card", d, &input.members), instructions_block(&input.instructions));
        let p = whole_prompt(&card_job(prompts::CARD_FIELD, ""), &user);
        match field {
            "name" => {
                let schema = json!({ "type": "object", "properties": { "name": { "type": "string", "minLength": 1 } }, "required": ["name"] });
                let v = ask_json(ai, "designer name", &p, 80, schema).await?;
                Ok(tidy_line(v["name"].as_str().unwrap_or("")))
            }
            "goal" => {
                let schema = json!({ "type": "object", "properties": { "goal": { "type": "string", "minLength": 1 } }, "required": ["goal"] });
                let v = ask_json(ai, "designer goal", &p, 260, schema).await?;
                Ok(capped(&tidy(v["goal"].as_str().unwrap_or("")), 600))
            }
            _ => {
                let schema = json!({ "type": "object", "properties": { "sections": sections_schema(tags, 3, false) }, "required": ["sections"] });
                let v = ask_json(ai, "designer description", &p, 4200, schema).await?;
                let written = render("", &sections_of(&v["sections"], tags, false), tags);
                if written.is_empty() {
                    return Err("the description came back empty".into());
                }
                // A Scenario's Goal, Milestones, Endings and Timeline sections stay as the author wrote them.
                let hidden = crate::world::scenario::split(&d.description).1.unwrap_or_default();
                Ok(if hidden.trim().is_empty() { written } else { format!("{written}\n\n{}", hidden.trim()) })
            }
        }
    }

    /* A character brought into a story */

    #[derive(Deserialize)]
    pub struct FitIn {
        name: String,
        description: String,
        /// The story's card, and the World or Scenario it's set in.
        world: Vec<DraftIn>,
    }

    /// A character's description, changed only where the story's world needs it, for the player to
    /// look over before bringing them in (Journal.tsx). The card itself stays as it is.
    #[tauri::command]
    pub async fn ai_fit_character(ai: State<'_, AiState>, input: FitIn) -> Result<String, String> {
        let ai = ai.get()?;
        ready(&ai).await?;
        let schema = json!({ "type": "object", "properties": { "sections": sections_schema(&CHARACTER, 1, false) }, "required": ["sections"] });
        let v = ask_json(&ai, "designer fit", &whole_prompt(prompts::PERSON_FIT, &fit_request(&input)), 4200, schema).await?;
        let written = render("", &sections_of(&v["sections"], &CHARACTER, false), &CHARACTER);
        if written.is_empty() { Err("the description came back empty".into()) } else { Ok(written) }
    }

    /// The world is read as far as the player's own card shows it: a Scenario's Goal stays hidden,
    /// since what comes back is on screen.
    fn fit_request(input: &FitIn) -> String {
        let mut user = String::new();
        for w in input.world.iter().take(2) {
            user += &card_block("world", &DraftIn { goal: String::new(), introductions: Vec::new(), ..w.clone() }, &[]);
        }
        user + &format!("<character name=\"{}\">\n{}\n</character>", attr(&clean(&input.name)), cut(&input.description, 8000))
    }

    /* Player Cards and the profile */

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct PersonAssistIn {
        /// player (a Player Card) or profile (Settings).
        kind: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        instructions: String,
    }

    /// A Player Card's description, or the profile's, rewritten in sections.
    #[tauri::command]
    pub async fn ai_person_assist(ai: State<'_, AiState>, input: PersonAssistIn) -> Result<String, String> {
        person_assist(&*ai.get()?, input).await
    }

    async fn person_assist(ai: &Ai, input: PersonAssistIn) -> Result<String, String> {
        ready(ai).await?;
        let profile = input.kind == "profile";
        let (tag, tags): (&str, &[&str]) = if profile { ("profile", &PROFILE) } else { ("player", &PLAYER) };
        if profile && input.description.trim().is_empty() {
            return Err("there's nothing written to tidy yet".into());
        }
        let user = format!(
            "<{tag} name=\"{}\">\n<description>\n{}\n</description>\n</{tag}>\n{}<field name=\"description\"/>",
            attr(&clean(&input.name)),
            cut(&input.description, 6000),
            instructions_block(&input.instructions)
        );
        let schema = json!({ "type": "object", "properties": { "sections": sections_schema(tags, 1, false) }, "required": ["sections"] });
        let (label, job) = if profile { ("designer profile", prompts::PROFILE) } else { ("designer player", prompts::PLAYER_CARD) };
        let v = ask_json(ai, label, &whole_prompt(job, &user), 3000, schema).await?;
        let written = render("", &sections_of(&v["sections"], tags, false), tags);
        if written.is_empty() {
            return Err("the description came back empty".into());
        }
        Ok(written)
    }

    /* Meters */

    #[derive(Deserialize)]
    pub struct MeterIn {
        /// What the player wants kept count of, in their own words.
        description: String,
        /// The names of the meters there already.
        #[serde(default)]
        taken: Vec<String>,
    }

    /// A meter filled in from the player's own words, for them to look over (Meters.tsx).
    #[tauri::command]
    pub async fn ai_meter_assist(ai: State<'_, AiState>, input: MeterIn) -> Result<Value, String> {
        let ai = ai.get()?;
        ready(&ai).await?;
        let asked = clean(&input.description);
        if asked.is_empty() {
            return Err("there's nothing to make a meter from".into());
        }
        let taken = input.taken.iter().map(|t| untag(&clean(t))).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ");
        let user = format!("<wanted>\n{}\n</wanted>\n<taken>{taken}</taken>", untag(&cut(&asked, 1200)));
        let schema = json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "minLength": 1 },
                "rises": { "type": "string" },
                "falls": { "type": "string" },
                "levels": { "type": "array", "maxItems": 8, "items": { "type": "string", "minLength": 1 } },
                "lowest": { "type": "integer" },
                "highest": { "type": "integer" },
                "start": { "type": "integer" },
                "each_day": { "type": "integer" },
                "harder": { "type": "string", "enum": HARDER }
            },
            "required": ["name", "rises", "falls", "levels", "lowest", "highest", "start", "each_day", "harder"]
        });
        let v = ask_json(&ai, "designer meter", &whole_prompt(prompts::METER, &user), 400, schema).await?;
        meter_of(&v).ok_or_else(|| "the meter came back without a name".into())
    }

    /// When a meter makes things harder, as the Designer says it.
    pub const HARDER: [&str; 3] = ["never", "when low", "when high"];

    /// A meter as the page takes it (lib/story/meters.ts), which holds it to its limits.
    fn meter_of(v: &Value) -> Option<Value> {
        let line = |k: &str| tidy(v[k].as_str().unwrap_or("")).trim_end_matches('.').to_string();
        let whole = |k: &str, or: i64| v[k].as_i64().unwrap_or(or);
        let label = line("name");
        let levels: Vec<String> = v["levels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|l| tidy(l).trim_end_matches('.').to_string())
            .filter(|l| !l.is_empty())
            .collect();
        (!label.is_empty()).then(|| {
            json!({
                "label": label, "rises": line("rises"), "falls": line("falls"), "levels": levels,
                "min": whole("lowest", 0), "max": whole("highest", 100), "initial": whole("start", 0), "daily": whole("each_day", 0), "enabled": true,
                "weighs": v["harder"].as_str().and_then(|h| h.strip_prefix("when ")).unwrap_or("")
            })
        })
    }

    /* Codex */

    #[derive(Deserialize, Clone)]
    pub struct EntryIn {
        #[serde(default)]
        id: String,
        #[serde(default)]
        keywords: Vec<String>,
        #[serde(default)]
        description: String,
    }

    #[derive(Deserialize)]
    pub struct LoreCardIn {
        #[serde(default)]
        kind: String,
        #[serde(default)]
        name: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct LoreIn {
        /// entry (one entry written whole) or entries (new ones).
        field: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        entries: Vec<EntryIn>,
        #[serde(default)]
        cards: Vec<LoreCardIn>,
        /// The entry to write, for "entry".
        #[serde(default)]
        target: String,
        #[serde(default)]
        instructions: String,
    }

    #[derive(Serialize)]
    pub struct EntryOut {
        keywords: Vec<String>,
        description: String,
    }

    /// Single words only (the Codex finishes a keyword at a space, comma or period), each once, none
    /// another entry already has.
    fn keywords_of(v: &Value, taken: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for k in v.as_array().into_iter().flatten().filter_map(Value::as_str) {
            for w in tidy(k).split(|c: char| c.is_whitespace() || c == ',' || c == '.') {
                let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'');
                if w.is_empty() || w.chars().count() > 40 {
                    continue;
                }
                let lw = w.to_lowercase();
                if out.iter().any(|o| o.to_lowercase() == lw) || taken.iter().any(|t| t.to_lowercase() == lw) {
                    continue;
                }
                out.push(w.to_string());
            }
        }
        out.truncate(6);
        out
    }

    /// The Codex editor's assist: one entry written whole with its keywords, or new entries.
    /// Answers {keywords, description} or {entries: [...]}.
    #[tauri::command]
    pub async fn ai_lore_assist(ai: State<'_, AiState>, input: LoreIn) -> Result<Value, String> {
        lore_assist(&*ai.get()?, input).await
    }

    /// The Codex entries a request shows: the first sixty, and always the one being written. In a
    /// longer Codex, one past the sixtieth was rewritten without the writer ever seeing it.
    fn codex_shown<'a>(entries: &'a [EntryIn], target: &str) -> Vec<&'a EntryIn> {
        const SHOWN: usize = 60;
        let mut out: Vec<&EntryIn> = entries.iter().take(SHOWN).collect();
        if let Some(t) = entries.iter().skip(SHOWN).find(|e| !target.is_empty() && e.id == target) {
            out.pop();
            out.push(t);
        }
        out
    }

    async fn lore_assist(ai: &Ai, input: LoreIn) -> Result<Value, String> {
        ready(ai).await?;
        let mut user = format!("<codex name=\"{}\">\n", attr(&clean(&input.name)));
        for e in codex_shown(&input.entries, if input.field == "entry" { &input.target } else { "" }) {
            let kw = e.keywords.iter().map(|k| attr(&clean(k))).collect::<Vec<_>>().join(", ");
            // The one being written is shown whole; the rest are there for context.
            let most = if e.id == input.target { MAX_TEXT } else { 1200 };
            user += &format!("<entry id=\"{}\" keywords=\"{kw}\">\n{}\n</entry>\n", attr(&e.id), untag(&cut(&e.description, most)));
        }
        user += "</codex>\n";
        if !input.cards.is_empty() {
            user += "<cards>\n";
            for c in input.cards.iter().take(12) {
                user += &format!("<card kind=\"{}\" name=\"{}\"/>\n", attr(&c.kind), attr(&clean(&c.name)));
            }
            user += "</cards>\n";
        }
        user += &instructions_block(&input.instructions);
        let entry = input.field == "entry";
        user += &if entry { format!("<field name=\"entry\" target=\"{}\"/>", attr(&input.target)) } else { "<field name=\"entries\"/>".to_string() };
        let p = whole_prompt(prompts::CODEX, &user);
        let one = json!({
            "type": "object",
            "properties": {
                "keywords": { "type": "array", "minItems": 1, "maxItems": 6, "items": { "type": "string", "minLength": 1 } },
                "description": { "type": "string", "minLength": 1 }
            },
            "required": ["keywords", "description"]
        });
        if entry {
            let taken: Vec<String> = input.entries.iter().filter(|e| e.id != input.target).flat_map(|e| e.keywords.clone()).collect();
            let v = ask_json(ai, "designer codex entry", &p, 700, one).await?;
            let out = EntryOut {
                keywords: keywords_of(&v["keywords"], &taken),
                description: capped(&tidy(v["description"].as_str().unwrap_or("")), MAX_TEXT),
            };
            return serde_json::to_value(out).map_err(|e| e.to_string());
        }
        let schema = json!({ "type": "object", "properties": { "entries": { "type": "array", "minItems": 1, "maxItems": 8, "items": one } }, "required": ["entries"] });
        let v = ask_json(ai, "designer codex entries", &p, 4000, schema).await?;
        let mut taken: Vec<String> = input.entries.iter().flat_map(|e| e.keywords.clone()).collect();
        let mut out: Vec<EntryOut> = Vec::new();
        for e in v["entries"].as_array().into_iter().flatten() {
            let keywords = keywords_of(&e["keywords"], &taken);
            let description = capped(&tidy(e["description"].as_str().unwrap_or("")), MAX_TEXT);
            if keywords.is_empty() || description.is_empty() {
                continue;
            }
            taken.extend(keywords.iter().cloned());
            out.push(EntryOut { keywords, description });
        }
        Ok(json!({ "entries": out }))
    }

    /* The Card Wizard */

    #[derive(Deserialize)]
    pub struct WizardMessage {
        /// user or wizard.
        role: String,
        text: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct WizardIn {
        #[serde(default)]
        draft: DraftIn,
        messages: Vec<WizardMessage>,
        #[serde(default = "default_profile")]
        profile: ProfileIn,
    }

    #[derive(Serialize)]
    pub struct WizardOut {
        reply: String,
        draft: DraftOut,
    }

    /// One turn of the Card Wizard: what it says, and the draft with what changed applied.
    #[tauri::command]
    pub async fn ai_card_wizard(ai: State<'_, AiState>, input: WizardIn) -> Result<WizardOut, String> {
        card_wizard(&*ai.get()?, input).await
    }

    /// The draft's introductions after the wizard wrote some. It's told to write them all whenever
    /// one changes, and asked for another it wrote only the new one, saying it kept the rest, and the
    /// rest were gone (lab, Dec 2026). So with fewer than there were, the others stay unless the user
    /// asked for them to go: one that's a rewrite takes its old one's place, a new one goes last.
    fn keep_introductions(had: &[String], wrote: Vec<String>, asked: &str) -> Vec<String> {
        const GO: [&str; 18] = [
            "remove",
            "delete",
            "drop",
            "scrap",
            "replace",
            "instead",
            "only",
            "just one",
            "get rid",
            "start over",
            "from scratch",
            "lose the",
            "cut the",
            "without the",
            "redo",
            "rewrite",
            "different",
            "not that",
        ];
        if wrote.len() >= had.len() || crate::npc::words::any(asked, &GO) {
            return wrote;
        }
        let words = |t: &str| -> std::collections::HashSet<String> {
            t.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3).map(str::to_lowercase).collect()
        };
        let mut out = had.to_vec();
        for new in wrote {
            let n = words(&new);
            let alike = |old: &String| {
                let o = words(old);
                n.intersection(&o).count() as f32 / n.len().min(o.len()).max(1) as f32
            };
            match out.iter().map(alike).enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).filter(|(_, a)| *a >= 0.6) {
                Some((i, _)) => out[i] = new,
                None => out.push(new),
            }
        }
        out
    }

    async fn card_wizard(ai: &Ai, input: WizardIn) -> Result<WizardOut, String> {
        ready(ai).await?;
        let d = &input.draft;
        let s = story_of(d, &[], PersonIn { name: "{{user}}".into(), description: String::new() }, &input.profile);
        let system = card_job(prompts::CARD_WIZARD, &compose::style_block(&s));
        let mut user = card_block("draft", d, &[]);
        user += "<conversation>\n";
        let start = input.messages.len().saturating_sub(16);
        for m in &input.messages[start..] {
            let from = if m.role == "user" { "user" } else { "wizard" };
            user += &format!("<message from=\"{from}\">\n{}\n</message>\n", untag(&cut(&m.text, 1500)));
        }
        user += "</conversation>";
        let tags = card_tags();
        let schema = json!({
            "type": "object",
            "properties": {
                "changes": {
                    "type": "object",
                    "properties": {
                        "kind": { "type": "string", "enum": KINDS },
                        "name": { "type": "string" },
                        "goal": { "type": "string" },
                        "sections": sections_schema(&tags, 0, true),
                        "introductions": intros_schema(1, 3)
                    }
                },
                "reply": { "type": "string", "minLength": 1 }
            },
            "required": ["changes", "reply"]
        });
        let v = ask_json(ai, "card wizard", &whole_prompt(&system, &user), 5000, schema).await?;
        let c = &v["changes"];
        let mut draft = DraftOut::from_in(d);
        if let Some(k) = c["kind"].as_str() {
            let k = kind_of(k);
            if k != draft.kind {
                draft.cast = (k == "character").then(|| "solo".into());
                draft.kind = k.into();
            }
        }
        if let Some(n) = c["name"].as_str().map(tidy_line).filter(|n| !n.is_empty()) {
            draft.name = n;
        }
        // An empty goal is a field left as it was (the grammar lets every change be written blank),
        // never the author's goal wiped.
        if let Some(g) = c["goal"].as_str().map(tidy).filter(|g| !g.is_empty()) {
            draft.goal = g;
        }
        let changed = sections_of(&c["sections"], &tags, true);
        if !changed.is_empty() {
            draft.description = merge(&draft.description, &changed, tags_for(&draft.kind, draft.cast.as_deref()));
        }
        let intros: Vec<String> = c["introductions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|t| capped(&whole_sentences(&sanitize::clean_text(t)), 4000))
            .filter(|t| !t.is_empty())
            .collect();
        if !intros.is_empty() {
            let asked = input.messages.iter().rev().find(|m| m.role == "user").map(|m| m.text.as_str()).unwrap_or("");
            draft.introductions = keep_introductions(&draft.introductions, intros, asked);
        }
        if draft.kind != "scenario" {
            draft.goal.clear();
        }
        let reply = capped(&tidy(v["reply"].as_str().unwrap_or("")), 1200).replace("{{user}}", "the player");
        Ok(WizardOut { reply, draft })
    }

    /* A Quick Play story kept as a card */

    /// The story as the Designer reads it: how it began and its latest messages, as XML.
    fn story_excerpt(s: &StoryIn) -> String {
        let msgs: Vec<&MessageIn> = s.history.iter().filter(|m| !m.text.trim().is_empty() && !m.afterword).collect();
        let (head, tail) = if msgs.len() > 28 { (&msgs[..3], &msgs[msgs.len() - 24..]) } else { (&msgs[..], &msgs[..0]) };
        let line = |m: &MessageIn| {
            let (from, name) = if m.role == "player" { ("player", &s.player.name) } else { ("narrator", &s.card.name) };
            format!("<message from=\"{from}\" name=\"{}\">\n{}\n</message>\n", attr(&clean(name)), untag(&cut(&m.text, 1500)))
        };
        let mut out = String::new();
        for m in head {
            out += &line(m);
        }
        if !tail.is_empty() {
            out += "<skipped/>\n";
            for m in tail {
                out += &line(m);
            }
        }
        out
    }

    /// A Quick Play story turned into a card of its own, to play again from the beginning: the
    /// card, what the story has established, and where it stands now.
    #[tauri::command]
    pub async fn ai_card_from_story(ai: State<'_, AiState>, story: StoryIn) -> Result<DraftOut, String> {
        card_from_story(&*ai.get()?, story).await
    }

    async fn card_from_story(ai: &Ai, story: StoryIn) -> Result<DraftOut, String> {
        ready(ai).await?;
        // Where the story stands, once its world is set up (the tracker done with the latest reply).
        let state = if story.history.iter().any(|m| m.role == "player") {
            let _slot = ai.slot0.lock().await;
            ai.world(&story.chat_id).ok().and_then(|world| {
                let w = lock(&world);
                w.scene().ok().map(|s| s.to_json())
            })
        } else {
            None
        };
        let system = card_job(prompts::CARD_FROM_STORY, &(compose::style_block(&story) + &compose::world_block(&story, 8000)));
        let mut user = String::new();
        if let Some(st) = state {
            user += &format!("<state>\n{}\n</state>\n", cut(&st, 8000));
        }
        user += &format!("<story>\n{}</story>", story_excerpt(&story));
        let tags = card_tags();
        let schema = json!({
            "type": "object",
            "properties": {
                "kind": { "type": "string", "enum": KINDS },
                "name": { "type": "string", "minLength": 1 },
                "sections": sections_schema(&tags, 4, false),
                "goal": { "type": "string" },
                "introductions": intros_schema(2, 2)
            },
            "required": ["kind", "name", "sections", "goal", "introductions"]
        });
        let v = ask_json(ai, "designer story to card", &whole_prompt(&system, &user), 6500, schema).await?;
        let kind = kind_of(v["kind"].as_str().unwrap_or(&story.card.kind));
        let mut out = DraftOut {
            kind: kind.into(),
            cast: (kind == "character").then(|| "solo".into()),
            name: tidy_line(v["name"].as_str().unwrap_or("")),
            description: render("", &sections_of(&v["sections"], &tags, false), tags_for(kind, None)),
            goal: if kind == "scenario" { tidy(v["goal"].as_str().unwrap_or("")) } else { String::new() },
            introductions: v["introductions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|t| capped(&whole_sentences(&sanitize::clean_text(t)), 4000))
                .filter(|t| !t.is_empty())
                .collect(),
        };
        if out.name.is_empty() {
            out.name = if story.card.quick { "Quick Play".into() } else { clean(&story.card.name) };
        }
        if out.description.is_empty() {
            out.description = story.card.description.clone();
        }
        Ok(out)
    }
}

pub(crate) mod wupi {
    //! WUPI, the assistant cat in the bottom right corner, with tools.
    //!
    //! The assistant chat runs a small loop: the frontend sends the conversation so far, the model
    //! answers with one JSON object (a short plan, then either tool calls or a reply), the frontend
    //! runs the calls and sends their results back, and so on until WUPI replies. Rust builds every
    //! token of the prompt and holds every answer to a schema made for this moment: each call is one
    //! of the tools, with its fields, and every ref it names is one that exists right now (a Codex
    //! entry's is checked in wupiTools.ts). A tool or a ref that isn't there can't be written at all.
    //!
    //! Most of what the prompt could hold waits in guides (prompts::GUIDES), which work like a Codex:
    //! a message brings the ones its words call for, and WUPI looks up the rest when it needs them.
    //!
    //! Tools that touch the library, settings or the screen run in the frontend, where those live.
    //! Tools that reach into a story's world run here (`ai_wupi_tool`), as author's edits made with
    //! the turn journal off (world.rs). Every change hands back how to undo it.
    //!
    //! What WUPI can't do by construction: anything outside its tools. No files, no shell, nothing
    //! that could break the app. Deleting asks the user first (the frontend shows the question).

    use serde::{Deserialize, Serialize};
    use serde_json::{Map, Value, json};
    use tauri::State;

    use crate::narration::{AiState, engine, llama, lock, profiles, queue, sanitize};
    use crate::npc::{compose, words};
    use crate::prompts::{self, Guide};
    use crate::world::assist::{self, AFFECTION, FEAR, GREED, HONESTY, TRUST};
    use crate::world::{memory, threads};

    /// The conversation is cut from the front, a whole exchange at a time, past this many characters
    /// (about 12K tokens), so a long chat never crowds the shared cache.
    const MAX_CHARS: usize = 44_000;
    /// Room for one answer: a whole card written into a call fits.
    const ANSWER_TOKENS: u32 = 2400;
    /// A message no longer than this (bytes) is a greeting or a thank you when no guide knows a word of it.
    const HELLO: usize = 12;
    /// The words of longer greetings and thanks.
    const SMALL_TALK: &[&str] = &[
        "hello", "hi", "hey", "hiya", "there", "wupi", "good", "morning", "afternoon", "evening", "night", "how", "how's", "it", "going", "are", "you",
        "doing", "today", "thank", "thanks", "so", "very", "much", "a", "lot", "that", "that's", "worked", "perfect",
    ];
    /// Tools per answer.
    const MAX_CALLS: usize = 6;
    /// Thinking at the start of a request. Measured on the lab's two requests (2026-11-18): 124 to
    /// 314 tokens, 2.6 to 7.2 s, always closed on its own; the cap only stops a ramble.
    const THINK_TOKENS: u32 = 400;
    /// Thinking again after a call failed: just enough to see what went wrong.
    const RETHINK_TOKENS: u32 = 200;

    /// Where the user is when they write.
    #[derive(Deserialize, Default)]
    #[serde(rename_all = "camelCase")]
    pub struct NowIn {
        #[serde(default)]
        pub page: String,
        #[serde(default)]
        pub user: String,
        /// The open story's ref, its card's name and who it's played as.
        #[serde(default)]
        pub story: Option<String>,
        #[serde(default)]
        pub story_card: Option<String>,
        #[serde(default)]
        pub playing_as: Option<String>,
        /// The user's Profile (Settings): their pronouns and how WUPI describes them. Sent with the
        /// first message of a chat and again whenever it changes, not with every message.
        #[serde(default)]
        pub pronouns: Option<String>,
        #[serde(default)]
        pub about: Option<String>,
    }

    #[derive(Deserialize, Default)]
    pub struct MsgIn {
        /// "user", "model" (its JSON answer, exactly as written) or "results".
        pub role: String,
        pub text: String,
        #[serde(default)]
        pub now: Option<NowIn>,
        /// Model turns: what it thought before answering, if it did.
        #[serde(default)]
        pub thought: Option<String>,
    }

    /// Every ref that exists right now, so the schema can allow exactly those.
    #[derive(Deserialize, Default, Clone)]
    pub struct RefsIn {
        #[serde(default)]
        pub cards: Vec<String>,
        /// Characters: the only cards that can be members. A Group takes just the Solo ones, which
        /// wupiTools.ts checks.
        #[serde(default)]
        pub characters: Vec<String>,
        #[serde(default)]
        pub codex: Vec<String>,
        #[serde(default)]
        pub players: Vec<String>,
        #[serde(default)]
        pub stories: Vec<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct WupiIn {
        pub messages: Vec<MsgIn>,
        #[serde(default)]
        pub refs: RefsIn,
        /// The loop's last step: only a reply is allowed.
        #[serde(default)]
        pub last_step: bool,
    }

    #[derive(Serialize)]
    pub struct Step {
        /// The answer as the model wrote it, sent back as the model's turn next time so the cached
        /// prompt carries on exactly.
        raw: String,
        /// What it thought first, to send back with the answer while the request lasts.
        thought: Option<String>,
        plan: String,
        calls: Vec<Value>,
        reply: Option<String>,
    }

    /* Prompt */

    /// Opens a model turn that thinks first (Gemma 4's thought channel).
    const THINK_OPEN: &str = "<|turn>model\n<|channel>thought\n";

    fn now_tag(n: &NowIn) -> String {
        let mut out = format!("<now page=\"{}\"", compose::attr(&n.page));
        if !n.user.trim().is_empty() {
            out += &format!(" user=\"{}\"", compose::attr(n.user.trim()));
        }
        if let Some(p) = n.pronouns.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            out += &format!(" pronouns=\"{}\"", compose::attr(p));
        }
        if let Some(a) = n.about.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
            out += &format!(" about_user=\"{}\"", compose::attr(a));
        }
        if let Some(s) = &n.story {
            out += &format!(" open_story=\"{}\"", compose::attr(s));
            if let Some(c) = &n.story_card {
                out += &format!(" story_card=\"{}\"", compose::attr(c));
            }
            if let Some(p) = &n.playing_as {
                out += &format!(" playing_as=\"{}\"", compose::attr(p));
            }
        }
        out + "/>"
    }

    /// One message. `current` is true for the request being worked on (after the newest user
    /// message): only its model turns keep their thoughts, as Gemma 4's template does. Earlier ones
    /// keep the empty thought block they'd have had without thinking.
    fn render(m: &MsgIn, current: bool, guides: &[&Guide]) -> String {
        let guides: String = guides.iter().map(|g| format!("<guide topic=\"{}\">\n{}\n</guide>\n", g.topic, g.text)).collect();
        match m.role.as_str() {
            "model" => match m.thought.as_deref().map(str::trim).filter(|t| current && !t.is_empty()) {
                Some(t) => format!("{THINK_OPEN}{}\n<channel|>{}<turn|>\n", compose::clean(t), compose::clean(&m.text)),
                None => compose::model_turn(&m.text),
            },
            // The line after them keeps a small model from going on to tools nobody asked for.
            "results" => compose::turn("user", &format!("{guides}<results>\n{}\n</results>\nWith the request done, answer with only \"reply\".", compose::clean(&m.text))),
            _ => {
                let now = m.now.as_ref().map(now_tag).unwrap_or_default();
                compose::turn("user", &format!("{now}\n{guides}{}", compose::clean(&m.text)))
            }
        }
    }

    /// Where the conversation starts: as much of it as fits, from a user message on.
    fn start(input: &WupiIn) -> usize {
        let last_user = input.messages.iter().rposition(|m| m.role == "user").unwrap_or(0);
        let mut start = 0;
        let mut total: usize = input.messages.iter().map(|m| m.text.len()).sum();
        while total > MAX_CHARS && start < last_user {
            total -= input.messages[start].text.len();
            start += 1;
        }
        while start < last_user && input.messages[start].role != "user" {
            start += 1;
        }
        start
    }

    /// The guides each message brings: those one of its words calls for, or the ones WUPI just asked
    /// for. A request none of them knows a word of (another language, "Make Mira taller") brings all
    /// that are left, since a small model starts guessing before it looks anything up. Each comes
    /// once. Read from the messages alone, so every step writes them in the same places and the
    /// cached prompt carries on.
    fn guides(messages: &[MsgIn]) -> Vec<Vec<&'static Guide>> {
        let mut given: Vec<&str> = Vec::new();
        let mut out = Vec::new();
        for (i, m) in messages.iter().enumerate() {
            let mut new = match m.role.as_str() {
                "user" => user_guides(&m.text),
                "results" if i > 0 => {
                    let asked = looked_up(&messages[i - 1].text);
                    prompts::GUIDES.iter().filter(|g| asked.iter().any(|t| t == g.topic)).collect()
                }
                _ => vec![],
            };
            new.retain(|g| !given.contains(&g.topic));
            given.extend(new.iter().map(|g| g.topic));
            out.push(new);
        }
        out
    }

    fn user_guides(text: &str) -> Vec<&'static Guide> {
        let normalized = words::normalize(text);
        // Only a message of nothing else is safe to skip. "Thanks, now give me gold" still needs tools.
        if normalized.split_whitespace().all(|w| SMALL_TALK.contains(&w)) {
            return vec![];
        }
        // "Turn off World Tracking" names a switch. Its individual words would also load
        // the guides to playing a turn and writing a world card.
        let topics = normalized.replace(" world tracking ", " tracking ").replace(" player tracking ", " tracking ")
            .replace(" npc tracking ", " tracking ")
            .replace(" turn off ", " disable ").replace(" turn on ", " enable ");
        let mut matches: Vec<_> = prompts::GUIDES.iter()
            .filter(|g| g.words.iter().any(|w| !words::positions(&topics, w).is_empty()))
            .collect();
        if matches.is_empty() && text.trim().len() > HELLO {
            matches.extend(prompts::GUIDES);
        }
        matches
    }

    /// The topics an answer of WUPI's looked up.
    fn looked_up(answer: &str) -> Vec<String> {
        let v: Value = serde_json::from_str(answer).unwrap_or_default();
        let calls = v["calls"].as_array().into_iter().flatten().filter(|c| c["tool"] == "look_up");
        calls.flat_map(|c| c["args"]["topics"].as_array().into_iter().flatten()).filter_map(|t| t.as_str().map(String::from)).collect()
    }

    pub(in crate::narration) fn wupi_prompt(input: &WupiIn) -> String {
        let messages = &input.messages[start(input)..];
        let last_user = messages.iter().rposition(|m| m.role == "user").unwrap_or(0);
        let parts: String = messages.iter().zip(guides(messages)).enumerate().map(|(i, (m, g))| render(m, i > last_user, &g)).collect();
        // Gemma 4 thinks when its system turn opens with this marker (ai.rs takes it out for Qwen).
        let system = format!("<|think|>\n{}", prompts::ASSISTANT);
        format!("{}{}{parts}", compose::BOS, compose::turn("system", &system))
    }

    /// Whether this text describes the tool: "name {".
    fn describes(text: &str, tool: &str) -> bool {
        text.match_indices(&format!("{tool} {{")).any(|(i, _)| !text[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
    }

    /// The tools WUPI has been told of so far: the ones always there and those in its guides. The
    /// ones for a story wait until one has come up, open on the screen or in a result: with none, a
    /// small model asked for the status of a story1 it was never shown, over and over.
    fn told(input: &WupiIn) -> Vec<Value> {
        let messages = &input.messages[start(input)..];
        let here: Vec<&Guide> = guides(messages).into_iter().flatten().collect();
        let seen = |r: &String| messages.iter().any(|m| m.text.contains(&format!("\"{r}\"")) || m.now.as_ref().is_some_and(|n| n.story.as_ref() == Some(r)));
        let mut refs = input.refs.clone();
        refs.stories.retain(seen);
        let mut t = tools(&refs);
        t.retain(|t| {
            let name = t["properties"]["tool"]["const"].as_str().unwrap_or("");
            describes(prompts::ASSISTANT, name) || here.iter().any(|g| describes(g.text, name))
        });
        // A guide that's here already isn't looked up again, and one look per request is enough: a
        // small model that didn't see its answer went through topic after topic.
        let asked = messages.iter().rev().take_while(|m| m.role != "user").any(|m| m.role == "model" && !looked_up(&m.text).is_empty());
        let left: Vec<&str> = prompts::GUIDES.iter().map(|g| g.topic).filter(|t| !here.iter().any(|g| g.topic == *t)).collect();
        if left.is_empty() || asked {
            t.retain(|t| t["properties"]["tool"]["const"] != "look_up");
        } else if let Some(t) = t.iter_mut().find(|t| t["properties"]["tool"]["const"] == "look_up") {
            t["properties"]["args"]["properties"]["topics"]["items"] = choice(&left);
        }
        t
    }

    /// Whether this step thinks first: at the start of a request, and after a call failed.
    fn thinks(input: &WupiIn) -> Option<u32> {
        if input.last_step {
            return None;
        }
        match input.messages.last() {
            Some(m) if m.role == "user" => Some(THINK_TOKENS),
            Some(m) if m.role == "results" && m.text.contains("\"ok\":false") => Some(RETHINK_TOKENS),
            _ => None,
        }
    }

    /* Schema */

    fn text() -> Value {
        json!({ "type": "string", "minLength": 1 })
    }

    fn texts() -> Value {
        json!({ "type": "array", "items": text() })
    }

    fn number() -> Value {
        json!({ "type": "integer", "minimum": 1 })
    }

    fn choice(values: &[&str]) -> Value {
        json!({ "enum": values })
    }

    fn switch() -> Value {
        json!({ "type": "boolean" })
    }

    /// A list of changes, each a field and a value it takes, in any order. As an object's own fields
    /// the grammar takes them only in the schema's order, and one wanted after a later one came out as
    /// another field nobody asked to change.
    fn changes(fields: Vec<(&str, Value)>) -> (&'static str, Option<Value>, bool) {
        let each: Vec<Value> = fields
            .into_iter()
            .map(|(name, value)| json!({ "type": "object", "properties": { "field": { "const": name }, "value": value }, "required": ["field", "value"] }))
            .collect();
        ("changes", Some(json!({ "type": "array", "minItems": 1, "items": { "anyOf": each } })), true)
    }

    fn refs(values: &[String]) -> Option<Value> {
        (!values.is_empty()).then(|| json!({ "enum": values }))
    }

    fn ref_list(values: &[String]) -> Option<Value> {
        refs(values).map(|r| json!({ "type": "array", "items": r }))
    }

    /// One tool: {"tool": name, "args": {...}}. Fields marked true are required.
    fn tool(name: &str, fields: Vec<(&str, Option<Value>, bool)>) -> Value {
        let mut props = Map::new();
        let mut required = Vec::new();
        for (key, schema, req) in fields {
            let Some(schema) = schema else { continue };
            props.insert(key.into(), schema);
            if req {
                required.push(key);
            }
        }
        json!({
            "type": "object",
            "properties": { "tool": { "const": name }, "args": { "type": "object", "properties": props, "required": required } },
            "required": ["tool", "args"]
        })
    }

    /// Every tool there is for these refs. A tool that needs a ref of a kind that doesn't exist
    /// (no cards yet, no stories yet) is left out, so it can't be called.
    pub(in crate::narration) fn tools(r: &RefsIn) -> Vec<Value> {
        let o = |v: Value| Some(v);
        let card = refs(&r.cards);
        let codex = refs(&r.codex);
        let story = refs(&r.stories);
        let kind = choice(&["character", "scenario", "world"]);
        let cast = choice(&["solo", "group"]);
        let topics: Vec<&str> = prompts::GUIDES.iter().map(|g| g.topic).collect();

        let entry_new = json!({
            "type": "object",
            "properties": { "keywords": { "type": "array", "minItems": 1, "items": text() }, "description": text() },
            "required": ["keywords", "description"]
        });
        let mut t = vec![
            tool("list_cards", vec![("kind", o(kind.clone()), false)]),
            tool(
                "create_card",
                vec![
                    ("kind", o(kind), true),
                    ("name", o(text()), true),
                    ("description", o(text()), true),
                    ("introductions", o(texts()), true),
                    ("goal", o(text()), false),
                    ("codex", ref_list(&r.codex), false),
                    ("cast", o(cast.clone()), false),
                    ("members", ref_list(&r.characters), false),
                ],
            ),
            tool("list_codex", vec![]),
            tool(
                "create_codex",
                vec![
                    ("name", o(text()), true),
                    ("entries", o(json!({ "type": "array", "minItems": 1, "items": entry_new })), true),
                    ("attach_to", ref_list(&r.cards), false),
                ],
            ),
            tool("list_player_cards", vec![]),
            tool("create_player_card", vec![("name", o(text()), true), ("description", o(text()), true), ("codex", ref_list(&r.codex), false)]),
            // Themes are checked in wupiTools.ts, whose answer lists them when one isn't there.
            tool("quick_play", vec![("perspective", o(choice(&["first", "second", "third"])), false), ("themes", o(texts()), false), ("player", refs(&r.players), false)]),
            tool("get_settings", vec![]),
            tool(
                "change_settings",
                vec![changes(vec![
                    // As long as Settings > Profile takes them.
                    ("name", json!({ "type": "string", "minLength": 1, "maxLength": 40 })),
                    ("pronouns", json!({ "type": "string", "maxLength": 30 })),
                    ("description", json!({ "type": "string" })),
                    ("measurement", choice(&["imperial", "metric"])),
                    ("suggest_choices", switch()),
                    ("story_notifications", switch()),
                    ("reply_sound", switch()),
                    ("autocorrect", switch()),
                    ("phrase_prediction", switch()),
                    // SYSTEM_GROUPS in src/lib/app/prefs.tsx.
                    ("story_recap", switch()),
                    ("skill_check", switch()),
                    ("player_tracking", switch()),
                    ("npc_tracking", switch()),
                    ("world_tracking", switch()),
                    ("show_wupi", switch()),
                    ("reduce_motion", switch()),
                    // Mirrors DISTANCES, BACKGROUNDS, TEXT_SIZES and UPDATE_MODES in src/lib/app/prefs.tsx.
                    ("background", choice(&["none", "dim", "normal", "vivid"])),
                    // Checked in wupiTools.ts: held to the colors there are, "purple" came out as "pink".
                    ("story_text", text()),
                    ("dialogue", text()),
                    ("asterisks", text()),
                    ("text_size", choice(&["tiny", "small", "medium", "large", "huge"])),
                    ("automatic_backups", switch()),
                    ("updates", choice(&["auto", "ask", "manual"])),
                    ("update_alerts", switch()),
                ])],
            ),
            tool(
                "go_to",
                vec![
                    ("page", o(choice(&["home", "explore", "cards", "codex", "saves", "player", "settings"])), true),
                    ("section", o(choice(&["profile", "general", "appearance", "local", "online", "prompts", "storage", "about"])), false),
                ],
            ),
            tool("look_up", vec![("topics", o(json!({ "type": "array", "minItems": 1, "items": choice(&topics) })), true)]),
            tool("list_stories", vec![]),
            tool("write_turn", vec![("text", o(text()), true)]),
        ];
        if let Some(c) = &card {
            t.extend([
                tool("read_card", vec![("card", o(c.clone()), true)]),
                tool(
                    "update_card",
                    vec![
                        ("card", o(c.clone()), true),
                        ("name", o(text()), false),
                        ("description", o(text()), false),
                        ("introductions", o(texts()), false),
                        ("add_introduction", o(text()), false),
                        ("goal", o(text()), false),
                        ("attach_codex", ref_list(&r.codex), false),
                        ("detach_codex", ref_list(&r.codex), false),
                        ("cast", o(cast), false),
                        ("members", ref_list(&r.characters), false),
                    ],
                ),
                tool("delete_card", vec![("card", o(c.clone()), true)]),
                tool("open_card", vec![("card", o(c.clone()), true)]),
                tool("play_card", vec![("card", o(c.clone()), true), ("player", refs(&r.players), false)]),
            ]);
        }
        if let Some(x) = &codex {
            // Any entry's ref fits here, and wupiTools.ts turns away one that hasn't been read. Held to
            // the read ones, an edit meant for another would land on one of those.
            let entry = json!({ "type": "string", "pattern": "^entry[0-9]{1,6}$" });
            let edit = json!({
                "type": "object",
                "properties": { "entry": entry, "keywords": { "type": "array", "minItems": 1, "items": text() }, "description": text() },
                "required": ["entry"]
            });
            t.extend([
                tool("read_codex", vec![("codex", o(x.clone()), true), ("search", o(text()), false)]),
                tool(
                    "update_codex",
                    vec![
                        ("codex", o(x.clone()), true),
                        // In this order, since a small model fills in the first ones it comes to.
                        ("edit_entries", o(json!({ "type": "array", "items": edit })), false),
                        ("add_entries", o(json!({ "type": "array", "items": entry_new })), false),
                        ("remove_entries", o(json!({ "type": "array", "items": entry })), false),
                        ("name", o(text()), false),
                    ],
                ),
                tool("delete_codex", vec![("codex", o(x.clone()), true)]),
            ]);
        }
        if let Some(p) = refs(&r.players) {
            t.extend([
                tool("read_player_card", vec![("player", o(p.clone()), true)]),
                tool(
                    "update_player_card",
                    vec![
                        ("player", o(p.clone()), true),
                        ("name", o(text()), false),
                        ("description", o(text()), false),
                        ("attach_codex", ref_list(&r.codex), false),
                        ("detach_codex", ref_list(&r.codex), false),
                    ],
                ),
                tool("delete_player_card", vec![("player", o(p), true)]),
            ]);
        }
        if let Some(s) = &story {
            let s = || o(s.clone());
            t.extend([
                tool("read_story", vec![("story", s(), true), ("last", o(json!({ "type": "integer", "minimum": 1, "maximum": 30 })), false)]),
                tool("open_story", vec![("story", s(), true)]),
                tool("delete_story", vec![("story", s(), true)]),
                tool("story_status", vec![("story", s(), true)]),
                tool("list_people", vec![("story", s(), true), ("scope", o(choice(&["known", "here", "all"])), true), ("search", o(text()), false)]),
                tool("read_person", vec![("story", s(), true), ("person", o(number()), true)]),
                tool(
                    "change_person",
                    vec![
                        ("story", s(), true),
                        ("person", o(number()), true),
                        changes(vec![
                            ("name", text()),
                            ("description", text()),
                            ("personality", text()),
                            ("goals", texts()),
                            ("doing", text()),
                            ("feels", text()),
                            ("intends", json!({ "type": "string" })),
                            ("remember", text()),
                            ("trust", choice(&assist::words(&TRUST))),
                            ("affection", choice(&assist::words(&AFFECTION))),
                            ("fear", choice(&assist::words(&FEAR))),
                            ("honesty", choice(&assist::words(&HONESTY))),
                            ("greed", choice(&assist::words(&GREED))),
                            ("hostile", switch()),
                        ]),
                    ],
                ),
                tool("search_memory", vec![("story", s(), true), ("query", o(text()), true)]),
                tool("add_memory", vec![("story", s(), true), ("text", o(text()), true)]),
                tool("edit_memory", vec![("story", s(), true), ("memory", o(number()), true), ("text", o(text()), true)]),
                tool("forget_memory", vec![("story", s(), true), ("memory", o(number()), true)]),
                tool(
                    "add_thread",
                    vec![
                        ("story", s(), true),
                        ("kind", o(choice(&threads::KINDS)), true),
                        ("text", o(text()), true),
                        ("who", o(json!({ "type": "string" })), false),
                        ("due_hours", o(json!({ "type": "integer", "minimum": 0, "maximum": 8760 })), false),
                    ],
                ),
                tool(
                    "settle_thread",
                    vec![
                        ("story", s(), true),
                        ("thread", o(number()), true),
                        ("status", o(choice(&threads::STATUSES)), true),
                        ("note", o(json!({ "type": "string" })), false),
                    ],
                ),
                tool(
                    "give_item",
                    vec![
                        ("story", s(), true),
                        ("name", o(text()), true),
                        ("count", o(json!({ "type": "integer", "minimum": 1, "maximum": 999 })), false),
                        ("description", o(json!({ "type": "string" })), false),
                    ],
                ),
                tool("take_item", vec![("story", s(), true), ("item", o(number()), true), ("count", o(number()), false)]),
                tool(
                    "change_money",
                    vec![
                        ("story", s(), true),
                        ("direction", o(choice(&["give", "take"])), true),
                        ("amount", o(number()), true),
                        ("coin", o(text()), true),
                    ],
                ),
            ]);
        }
        t
    }

    /// One answer: a plan, then calls or a reply. On the loop's last step, only a reply. After results
    /// a reply comes without a plan: having planned to answer, a small model often wrote calls all the
    /// same. To a new message it always plans first, or it may just say that it will do it.
    pub(in crate::narration) fn schema(input: &WupiIn) -> Value {
        let plan = json!({ "type": "string", "minLength": 1, "maxLength": 240 });
        let text = json!({ "type": "string", "minLength": 1 });
        let only = json!({ "type": "object", "properties": { "reply": text }, "required": ["reply"] });
        if input.last_step {
            return only;
        }
        let reply = if input.messages.last().is_some_and(|m| m.role == "results") {
            only
        } else {
            json!({ "type": "object", "properties": { "plan": plan, "reply": text }, "required": ["plan", "reply"] })
        };
        let calls = json!({
            "type": "object",
            "properties": { "plan": plan, "calls": { "type": "array", "minItems": 1, "maxItems": MAX_CALLS, "items": { "anyOf": told(input) } } },
            "required": ["plan", "calls"]
        });
        json!({ "anyOf": [calls, reply] })
    }

    /// The prompt with every guide in it.
    #[cfg(test)]
    fn everything() -> String {
        let all = prompts::GUIDES.iter().map(|g| g.text).collect::<Vec<_>>().join("\n");
        format!("{}\n{all}", prompts::ASSISTANT.split_once("<tools>").unwrap().1)
    }

    #[test]
    fn assistant_lists_all_available_tools_and_arguments() {
        let refs = RefsIn {
            cards: vec!["card1".into()],
            characters: vec!["card1".into()],
            players: vec!["player1".into()],
            stories: vec!["story1".into()],
            codex: vec!["codex1".into()],
        };
        let guide = everything();
        let signature = regex::Regex::new(r"([a-z_]+) \{([^{}]*)\}").unwrap();
        let mut signatures: std::collections::HashMap<_, _> = signature.captures_iter(&guide)
            .map(|m| (m.get(1).unwrap().as_str(), m.get(2).unwrap().as_str()))
            .collect();
        for tool in tools(&refs) {
            let props = &tool["properties"];
            let name = props["tool"]["const"].as_str().unwrap();
            let args = &props["args"];
            let required = args["required"].as_array().unwrap();
            let fields = args["properties"].as_object().unwrap().keys()
                .map(|field| if required.iter().any(|v| v == field) { field.clone() } else { format!("{field}?") })
                .collect::<Vec<_>>();
            assert_eq!(signatures.remove(name).expect(name), fields.join(", "), "{name}");
        }
        assert!(signatures.is_empty(), "unknown tools: {signatures:?}");
    }

    /// The schema only lets it write one of a field's values. One it hasn't been told of would be
    /// swapped for whatever is spelled closest to what it meant.
    #[test]
    fn assistant_is_told_every_value_it_can_pick() {
        fn values<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
            match v {
                Value::Object(o) => {
                    for (k, v) in o {
                        if k == "enum" {
                            out.extend(v.as_array().unwrap().iter().filter_map(Value::as_str));
                        } else if k == "const" {
                            out.extend(v.as_str());
                        } else {
                            values(v, out);
                        }
                    }
                }
                Value::Array(a) => a.iter().for_each(|v| values(v, out)),
                _ => {}
            }
        }
        let all = Value::Array(tools(&RefsIn { stories: vec!["story1".into()], ..Default::default() }));
        let mut picks = Vec::new();
        values(&all, &mut picks);
        assert!(picks.contains(&"vivid") && picks.contains(&"deeply attached"));
        let told = everything().to_lowercase();
        for p in picks {
            assert!(regex::Regex::new(&format!(r"\b{}\b", regex::escape(p))).unwrap().is_match(&told), "{p} isn't in the prompt");
        }
    }

    #[test]
    fn thinking_is_switched_on_and_a_long_chat_is_cut_from_the_front() {
        let msg = |role: &str, text: String| MsgIn { role: role.into(), text, ..Default::default() };
        let input = WupiIn {
            messages: vec![msg("user", "a".repeat(30_000)), msg("model", "{}".into()), msg("user", "b".repeat(30_000)), msg("model", "{}".into()), msg("user", "and now?".into())],
            refs: RefsIn::default(),
            last_step: false,
        };
        let p = wupi_prompt(&input);
        assert!(p.starts_with(&format!("{}<|turn>system\n<|think|>\n<assistant>", compose::BOS)));
        assert!(!p.contains("aaaa") && p.contains("bbbb"));
        assert!(p.ends_with("and now?<turn|>\n"));
        assert!(!crate::narration::ai::format::to_qwen(&p).contains("think|"));
    }

    #[test]
    fn a_guide_comes_once_with_its_tools_when_a_word_or_look_up_calls_for_it() {
        let now = || Some(NowIn { story: Some("story1".into()), ..Default::default() });
        let msg = |role: &str, text: &str| MsgIn { role: role.into(), text: text.into(), now: now(), ..Default::default() };
        let refs = || RefsIn { stories: vec!["story1".into()], ..Default::default() };
        let can = |messages: Vec<MsgIn>| {
            let input = WupiIn { messages, refs: refs(), last_step: false };
            let names: Vec<String> = told(&input).iter().map(|t| t["properties"]["tool"]["const"].as_str().unwrap().into()).collect();
            (names, wupi_prompt(&input))
        };
        let (tools, hello) = can(vec![msg("user", "Hi there!")]);
        assert!(!hello.contains("<guide topic") && tools.contains(&"look_up".to_string()) && !tools.contains(&"give_item".to_string()));

        let (tools, all) = can(vec![msg("user", "Make Mira taller")]);
        assert!(all.matches("<guide topic").count() == prompts::GUIDES.len() && tools.contains(&"change_person".to_string()));
        assert!(!tools.contains(&"look_up".to_string()), "nothing is left to look up");

        let first = || msg("user", "Give me 50 gold");
        let (tools, one) = can(vec![first()]);
        assert!(tools.contains(&"change_money".to_string()) && !tools.contains(&"change_person".to_string()));
        let look = || msg("model", r#"{"plan":"Look.","calls":[{"tool":"look_up","args":{"topics":["people","belongings"]}}]}"#);
        let (tools, _) = can(vec![first(), look(), msg("results", "[]")]);
        assert!(!tools.contains(&"look_up".to_string()), "it looked already");
        let (tools, two) = can(vec![first(), look(), msg("results", "[]"), msg("user", "and more gold")]);
        assert!(two.starts_with(&one), "the cached prompt carries on");
        assert!(tools.contains(&"change_person".to_string()));
        let (tools, _) = can(vec![MsgIn { now: None, ..first() }]);
        assert!(!tools.contains(&"change_money".to_string()), "no story has come up");
        assert_eq!(two.matches("<guide topic=\"belongings\">").count(), 1);
        assert!(two.contains("<guide topic=\"people\">"));
    }

    #[test]
    fn tracking_switches_and_small_talk_do_not_load_unrelated_guides() {
        let topics = |text: &str| user_guides(text).iter().map(|g| g.topic).collect::<Vec<_>>();
        for switch in ["World Tracking", "Player Tracking", "NPC Tracking"] {
            assert_eq!(topics(&format!("Turn off {switch}.")), ["settings", "tracking"]);
        }
        assert!(topics("Give me a story recap").contains(&"stories"));
        assert_eq!(topics("Set up a hunger meter"), ["cards", "tracking"]);
        for talk in ["Thank you so much!", "Hello! How are you today?", "Good morning, WUPI!"] {
            assert!(topics(talk).is_empty());
        }
        assert_eq!(topics("How much is that?").len(), prompts::GUIDES.len());
        assert_eq!(topics("Thank you so much, give me 5 gold."), ["belongings"]);
        assert_eq!(topics("Turn on NPC Tracking and read the Codex"), ["codex", "settings", "tracking", "stories"]);
    }

    #[test]
    fn a_new_message_is_planned_first_and_results_can_be_answered_right_away() {
        let msg = |role: &str| MsgIn { role: role.into(), text: "Make it large.".into(), ..Default::default() };
        let needs = |roles: &[&str], last_step: bool| {
            let s = schema(&WupiIn { messages: roles.iter().map(|r| msg(r)).collect(), refs: RefsIn::default(), last_step });
            s["anyOf"].as_array().cloned().unwrap_or(vec![s]).iter().map(|s| s["required"].clone()).collect::<Vec<_>>()
        };
        assert_eq!(needs(&["user"], false), [json!(["plan", "calls"]), json!(["plan", "reply"])]);
        assert_eq!(needs(&["user", "model", "results"], false), [json!(["plan", "calls"]), json!(["reply"])]);
        assert_eq!(needs(&["user"], true), [json!(["reply"])]);
    }

    /// Every topic look_up takes is in the prompt's list, and nothing else is.
    #[test]
    fn every_guide_is_named_in_the_prompt() {
        let list = prompts::ASSISTANT.split_once("The topics:\n").unwrap().1.split_once("\n</tools>").unwrap().0;
        let named: Vec<&str> = list.lines().map(|l| l.split_once(':').unwrap().0).collect();
        assert_eq!(named, prompts::GUIDES.iter().map(|g| g.topic).collect::<Vec<_>>());
    }

    /* Commands */

    /// One step of the assistant's loop. `job` lets the chat's stop button cancel it.
    #[tauri::command]
    pub async fn ai_wupi(ai: State<'_, AiState>, input: WupiIn, job: String) -> Result<Step, String> {
        let ai = ai.get()?;
        let mut cancel = ai.job(&job);
        let result = async {
            ai.engine.narrator.ready().await?;
            // A story reply being written finishes first; then WUPI goes ahead of anything in the
            // background, like any request the user is waiting on.
            ai.wait_narrator_idle().await;
            let bans = ai.bans().await.clone();
            let base = wupi_prompt(&input);
            // Thinking first, in a call of its own: grammar would hold the thought to the JSON too.
            // The answer's call then carries on from the same prompt, so the slot's cache holds.
            let mut thought = None;
            if let Some(cap) = thinks(&input) {
                let mut body = profiles::prose(engine::SLOT_WUPI, &format!("{base}{THINK_OPEN}"), cap, 0.7, &bans);
                body["stop"] = json!(["<channel|>", "<turn|>", "<|turn>"]);
                let started = std::time::Instant::now();
                let (text, cut) = tokio::select! {
                    r = ai.gpu.run(queue::TURN, "wupi thinking", || llama::complete_full(&ai.http, &ai.engine.narrator, body.clone())) => r?,
                    _ = &mut cancel => return Err("stopped".to_string()),
                };
                let t = compose::clean(&text);
                eprintln!("[ai] wupi thought {} chars in {}ms{}", t.len(), started.elapsed().as_millis(), if cut { " (cut at the cap)" } else { "" });
                thought = Some(t).filter(|t| !t.is_empty());
            }
            let prompt = match &thought {
                Some(t) => format!("{base}{THINK_OPEN}{t}\n<channel|>"),
                None => format!("{base}{}", compose::MODEL_OPEN),
            };
            let body = profiles::data_prose(engine::SLOT_WUPI, &prompt, ANSWER_TOKENS, 0.7, schema(&input), &bans);
            let (v, raw) = tokio::select! {
                r = ai.ask_text::<Value>(queue::TURN, "wupi", || body.clone()) => r?,
                _ = &mut cancel => return Err("stopped".to_string()),
            };
            let calls: Vec<Value> = v["calls"].as_array().cloned().unwrap_or_default().into_iter().take(MAX_CALLS).collect();
            let reply = v["reply"].as_str().map(sanitize::clean_text).filter(|t| !t.trim().is_empty());
            Ok(Step { raw: raw.trim().to_string(), thought, plan: v["plan"].as_str().unwrap_or("").to_string(), calls, reply })
        }
        .await;
        ai.done(&job);
        result
    }

    fn int(args: &Value, key: &str) -> Result<i64, String> {
        args.get(key).and_then(Value::as_i64).ok_or_else(|| format!("{key} is missing"))
    }

    fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
        args.get(key).and_then(Value::as_str).unwrap_or("")
    }

    /// One tool inside a story's world. Returns {"result", "undo"}: undo is the list of calls (to
    /// this same command) that take the change back, newest first. Tools starting with "_" are only
    /// for Undo.
    #[tauri::command]
    pub async fn ai_wupi_tool(ai: State<'_, AiState>, chat_id: String, tool: String, args: Value) -> Result<Value, String> {
        let ai = ai.get()?;
        let id: String = chat_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        if !ai.paths.world_db(&id).is_file() {
            return Err("this story hasn't been played yet, so its world doesn't exist until it's opened".into());
        }
        // The embedder works outside the world's lock.
        let vec_for = |text: String, query: bool| {
            let ai = ai.clone();
            async move {
                match ai.embed(std::slice::from_ref(&text), query).await {
                    Ok(mut v) => v.pop(),
                    Err(e) => {
                        eprintln!("[ai] wupi embedding failed, words only: {e}");
                        None
                    }
                }
            }
        };
        let vec = match tool.as_str() {
            "search_memory" => vec_for(str_arg(&args, "query").to_string(), true).await,
            "add_memory" | "edit_memory" => vec_for(str_arg(&args, "text").trim().to_string(), false).await,
            _ => None,
        };
        let world = ai.world(&chat_id)?;
        let w = lock(&world);
        let changed = if matches!(tool.as_str(), "edit_memory" | "forget_memory") {
            w.db.query_row("SELECT turn FROM memories WHERE id=?1", [int(&args, "memory")?], |r| r.get::<_, String>(0)).ok()
        } else {
            None
        };
        let undo = |t: &str, a: Value| json!([{ "tool": t, "args": a }]);
        let out = match tool.as_str() {
            "story_status" => json!({ "result": w.wupi_status()? }),
            "list_people" => json!({ "result": w.wupi_people(str_arg(&args, "scope"), str_arg(&args, "search"))? }),
            "read_person" => json!({ "result": w.wupi_person(int(&args, "person")?)? }),
            "change_person" => {
                let person = int(&args, "person")?;
                let out = w.wupi_change_person(person, &args)?;
                let mut back = out["before"].clone();
                back["person"] = json!(person);
                let name = w.wupi_person(person)?["name"].clone();
                json!({ "result": { "person": person, "name": name, "changed": out["changed"] }, "undo": undo("change_person", back) })
            }
            "search_memory" => {
                let hits = w.recall(str_arg(&args, "query"), vec.as_deref(), 10, &Default::default())?;
                let list: Vec<Value> = hits
                .into_iter()
                .map(|h| json!({ "memory": h.id, "text": memory::clip(&h.text, 500), "when": h.when(), "where": h.place, "added_by_hand": h.kind == "fact" }))
                .collect();
                json!({ "result": list })
            }
            "add_memory" => {
                let id = w.untracked(|w| w.wupi_add_memory(str_arg(&args, "text"), vec.as_deref()))?;
                json!({ "result": { "memory": id }, "undo": undo("forget_memory", json!({ "memory": id })) })
            }
            "edit_memory" => {
                let id = int(&args, "memory")?;
                let old = w.untracked(|w| w.wupi_edit_memory(id, str_arg(&args, "text"), vec.as_deref()))?;
                json!({ "result": { "memory": id, "was": old }, "undo": undo("edit_memory", json!({ "memory": id, "text": old })) })
            }
            "forget_memory" => {
                let id = int(&args, "memory")?;
                let old = w.untracked(|w| w.wupi_forget_memory(id))?;
                json!({ "result": { "forgot": old }, "undo": undo("add_memory", json!({ "text": old })) })
            }
            "add_thread" => {
                let id = w.wupi_add_thread(
                    str_arg(&args, "kind"),
                    str_arg(&args, "text"),
                    str_arg(&args, "who"),
                    args.get("due_hours").and_then(Value::as_i64).unwrap_or(0),
                )?;
                json!({ "result": { "thread": id }, "undo": undo("_remove_thread", json!({ "thread": id })) })
            }
            "settle_thread" => {
                let id = int(&args, "thread")?;
                let (status, note) = w.wupi_set_thread(id, str_arg(&args, "status"), str_arg(&args, "note"))?;
                json!({ "result": { "thread": id, "was": status }, "undo": undo("settle_thread", json!({ "thread": id, "status": status, "note": note })) })
            }
            "_remove_thread" => {
                w.wupi_remove_thread(int(&args, "thread")?)?;
                json!({ "result": "removed" })
            }
            "give_item" => {
                let count = args.get("count").and_then(Value::as_i64).unwrap_or(1);
                let id = w.wupi_give_item(str_arg(&args, "name"), count, str_arg(&args, "description"))?;
                json!({ "result": { "item": id }, "undo": undo("_delete_item", json!({ "item": id })) })
            }
            "take_item" => {
                let id = int(&args, "item")?;
                let out = w.wupi_take_item(id, args.get("count").and_then(Value::as_i64))?;
                let back = json!({ "item": id, "row": out["row"], "whole": out["whole"] });
                json!({ "result": { "item": id, "name": out["name"], "taken": out["taken"], "left": out["left"] }, "undo": undo("_restore_item", back) })
            }
            "_delete_item" => {
                w.wupi_delete_item(int(&args, "item")?)?;
                json!({ "result": "removed" })
            }
            "_restore_item" => {
                let id = w.wupi_restore_item(int(&args, "item")?, &args["row"], args["whole"].as_bool().unwrap_or(true))?;
                json!({ "result": { "item": id } })
            }
            "change_money" => {
                let give = str_arg(&args, "direction") != "take";
                let amount = int(&args, "amount")?;
                let coin = str_arg(&args, "coin");
                let purse = w.wupi_money(give, amount, coin)?;
                let back = json!({ "direction": if give { "take" } else { "give" }, "amount": amount, "coin": coin });
                json!({ "result": { "purse_now": purse }, "undo": undo("change_money", back) })
            }
            other => return Err(format!("there's no story tool called {other}")),
        };
        drop(w);
        if let Some(turn) = changed {
            let mut st = lock(&ai.stories);
            st.get(&chat_id).invalidate_memories(&[turn].into_iter().collect());
            st.save(&chat_id);
        }
        Ok(out)
    }
}
