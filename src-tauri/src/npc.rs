//! Characters and interactions. Each section folds independently.
//! - Minds, perception, knowledge and party membership
//! - Health, abilities, effects and meters
//! - Actions, combat and checks
//! - Conversation, speech and speaker selection
//! - Turn resolution, relationships and reactions

// region: Character knowledge and relationships

pub(crate) mod minds {
    //! Minds: the inner lives of the people who matter. A named NPC with a personality has hidden
    //! feelings toward the player (trust, affection, fear), goals, what they're doing, what they feel
    //! and intend, and memories of the player. The Performer proposes how each moment lands; Rust
    //! caps every shift and applies it under the turn, so deleting or rerolling the message undoes
    //! it. Feelings are numbers only in here: every AI and the narrator get them as words.
    //!
    //! Anti bias rules, all Rust's: a moment shifts a feeling by at most 3; warming up gets harder
    //! the warmer someone already is (at most 2 once they trust or like you, 1 once it's deep),
    //! while souring never gets harder. Trust is slow to win and quick to lose: warming is also
    //! capped at WARM_PER_DAY a story day per person (trust and affection each), so a few good
    //! moments in one afternoon don't make a stranger a confidant (playtest 4's Maud went from
    //! barely knowing the player to trusting her a lot in two scenes).
    //!
    //! Nobody is omniscient: a person's "Knows" comes only from their own beliefs (npc.rs).
    //! They decide what to do with what they know about the player (keep it, tell, report, spread,
    //! blackmail). When they mean to deceive the player the narrator is told so it can play the lie
    //! well, and nothing more: seeing through it is the player's job, never a roll.

    use std::collections::HashSet;

    use rusqlite::{OptionalExtension, params};
    use serde::Deserialize;
    use serde_json::{Value, json};

    use crate::world::clock::DAY;
    use crate::world::fog::SENSED;
    use crate::world::{Result, World, err};

    pub const FEELING_MAX: i32 = 10;
    pub const SHIFT_MAX: i32 = 3;
    /// How far trust or affection can warm toward the player in one story day.
    pub const WARM_PER_DAY: i32 = 2;
    /// Memories of the player each character carries into a prompt (the newest).
    const MEMORIES_SHOWN: usize = 6;
    /// Memories shown to the narrator in <people>.
    const MEMORIES_NOTED: usize = 3;

    /// How a moment landed for one character (the Performer's <react>).
    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct Reaction {
        pub id: i64,
        #[serde(skip)]
        pub peer_only: bool,
        #[serde(default)]
        pub feels: String,
        #[serde(default)]
        pub trust: i32,
        #[serde(default)]
        pub affection: i32,
        #[serde(default)]
        pub fear: i32,
        #[serde(default)]
        pub facet: String,
        #[serde(default)]
        pub why: String,
        #[serde(default)]
        pub intent: String,
        #[serde(default)]
        pub secret: String,
        #[serde(default)]
        pub deceiving: bool,
        #[serde(default)]
        pub others: Vec<Toward>,
    }

    /// How a character now feels about another character in the cast.
    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct Toward {
        pub id: i64,
        #[serde(default)]
        pub feels: String,
    }

    /// What one character did while the player was away (the Performer's <offscreen>).
    #[derive(Clone, Debug, Default, Deserialize)]
    pub struct Offscreen {
        pub id: i64,
        #[serde(default)]
        pub did: String,
        #[serde(default)]
        pub goal: String,
        #[serde(default)]
        pub moved_to: Option<i64>,
        #[serde(default)]
        pub intent: String,
        #[serde(default)]
        pub secret: String,
    }

    const SECRET: [&str; 6] = ["none", "keep", "tell", "report", "spread", "blackmail"];

    /// Trims, drops dashes the house style bans, and cuts to `max` characters. Text that reaches
    /// `max` was cut off there (the schema's maxLength stops a long sentence mid-word: Qwen 4 writes
    /// right up to it, "whether he likes what he'."), so it ends on its last whole sentence when
    /// that keeps most of it, else on its last whole word, never half a word or a stray escape.
    pub(in crate::narration) fn tidy(s: &str, max: usize) -> String {
        let full = s.trim().replace(['\u{2014}', '\u{2013}'], ", ");
        if full.chars().count() < max {
            return full;
        }
        let cut: String = full.chars().take(max).collect();
        // Ended right on a sentence: nothing was lost.
        if full.chars().count() == max && cut.trim_end().ends_with(['.', '!', '?', '"', '\u{201D}']) {
            return cut.trim().to_string();
        }
        if let Some(i) = cut.rfind(['.', '!', '?']).filter(|&i| i >= cut.len() / 2) {
            return cut[..=i].trim().to_string();
        }
        let cut = match cut.rfind(' ') {
            Some(i) if i > 0 => &cut[..i],
            _ => cut.as_str(),
        };
        cut.trim_end_matches([',', ';', ':', ' ', '\\', '\u{2019}', '\'']).trim().to_string()
    }

    fn trust_word(v: i32) -> &'static str {
        match v {
            i32::MIN..=-7 => "deeply distrusts",
            -6..=-4 => "distrusts",
            -3..=-1 => "is wary of",
            0 => "neither trusts nor distrusts",
            1..=3 => "somewhat trusts",
            4..=6 => "trusts",
            _ => "trusts completely",
        }
    }

    fn affection_word(v: i32) -> &'static str {
        match v {
            i32::MIN..=-7 => "hates",
            -6..=-4 => "dislikes",
            -3..=-1 => "is cool toward",
            0 => "has no feelings either way for",
            1..=3 => "likes",
            4..=6 => "is fond of",
            _ => "is deeply attached to",
        }
    }

    fn fear_word(v: i32) -> &'static str {
        match v {
            i32::MIN..=0 => "isn't afraid of",
            1..=3 => "is uneasy around",
            4..=6 => "is afraid of",
            _ => "is terrified of",
        }
    }

    /// The one word the interpreter, the tracker and the scene use for how someone takes the player.
    pub fn attitude_word(trust: i32, affection: i32, fear: i32, hostile: bool) -> &'static str {
        if hostile {
            "hostile"
        } else if fear >= 4 {
            "afraid"
        } else if affection <= -4 || trust <= -4 {
            "resentful"
        } else if affection >= 4 && trust >= 2 {
            "warm"
        } else if trust < 0 {
            "wary"
        } else if affection > 0 {
            "friendly"
        } else {
            "neutral"
        }
    }

    /// Starting feelings from the Cartographer's word for how someone takes the player.
    pub fn seed_feelings(attitude: &str) -> (i32, i32, i32) {
        let a = attitude.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| a.contains(w));
        if has(&["hostile", "angry", "hateful", "contempt"]) {
            (-4, -4, 0)
        } else if has(&["afraid", "scared", "fearful", "nervous", "terrified"]) {
            (0, 0, 3)
        } else if has(&["suspicious", "wary", "cautious", "distrust", "guarded", "cold"]) {
            (-2, 0, 0)
        } else if has(&["warm", "friendly", "kind", "welcoming", "fond", "cheerful"]) {
            (1, 2, 0)
        } else {
            (0, 0, 0)
        }
    }

    /// Where someone stands with the player when a story begins, as the cards make it plain
    ///. Each starts their feelings as (trust, affection, fear); the story moves
    /// them from there as it always does.
    pub const BONDS: [(&str, i32, i32, i32); 11] = [
        ("stranger", 0, 0, 0),
        ("friend", 3, 3, 0),
        ("close_friend", 6, 6, 0),
        ("lover", 8, 8, 0),
        ("family", 7, 6, 0),
        ("admirer", 2, 6, 0),
        ("wary", -3, -1, 1),
        ("afraid", -1, 0, 6),
        ("rival", -2, -3, 0),
        ("enemy", -6, -6, 1),
        ("nemesis", -9, -9, 0),
    ];

    /// The starting feelings of a bond, or None for one that isn't in BONDS.
    pub fn bond_feelings(bond: &str) -> Option<(i32, i32, i32)> {
        BONDS.iter().find(|(b, ..)| *b == bond).map(|&(_, t, a, f)| (t, a, f))
    }

    /// The answer to the relationship scan: for each card it was given, the name the story calls them by
    /// and their bond.
    pub fn bonds_schema(cards: &[String]) -> Value {
        let bonds: Vec<&str> = BONDS.iter().map(|(b, ..)| *b).collect();
        json!({
            "type": "object",
            "properties": {
                "people": {
                    "type": "array",
                    "maxItems": 12,
                    "items": {
                        "type": "object",
                        "properties": {
                            "card": { "type": "string", "enum": cards },
                            "name": { "type": "string", "maxLength": 60 },
                            "bond": { "type": "string", "enum": bonds }
                        },
                        "required": ["card", "name", "bond"]
                    }
                }
            },
            "required": ["people"]
        })
    }

    /// The same person by name: the whole name, or a one word name that's the other's first name
    /// ("Maddy" and "Maddy Hale").
    pub fn same_person(a: &str, b: &str) -> bool {
        let (x, y) = (crate::world::build::simplify(a), crate::world::build::simplify(b));
        if x.len() < 3 || y.len() < 3 {
            return !x.is_empty() && x == y;
        }
        let first = |s: &str| s.split(' ').next().unwrap_or("").to_string();
        x == y || (!x.contains(' ') && first(&y) == x) || (!y.contains(' ') && first(&x) == y)
    }

    /// A shift as Rust allows it (see the module notes).
    pub fn allowed_shift(current: i32, shift: i32) -> i32 {
        let s = shift.clamp(-SHIFT_MAX, SHIFT_MAX);
        if s <= 0 {
            s
        } else if current >= 7 {
            s.min(1)
        } else if current >= 4 {
            s.min(2)
        } else {
            s
        }
    }

    /// Whether a name comes up in the text: the full name, or any part of it of 3 letters or more
    /// that isn't a title, as a whole word.
    pub fn mentioned(text: &str, name: &str) -> bool {
        let lower = text.to_lowercase();
        let whole = |w: &str| {
            let mut from = 0;
            while let Some(i) = lower[from..].find(w) {
                let a = from + i;
                let b = a + w.len();
                let before = lower[..a].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
                let after = lower[b..].chars().next().is_none_or(|c| !c.is_alphanumeric());
                if before && after {
                    return true;
                }
                from = b;
            }
            false
        };
        let name = name.trim().to_lowercase();
        if name.is_empty() {
            return false;
        }
        whole(&name) || name.split_whitespace().filter(|p| names_someone(p)).any(whole)
    }

    /// Whether one word of a name, in lower case, can stand for the whole of it.
    pub(in crate::narration) fn names_someone(part: &str) -> bool {
        const TITLES: [&str; 12] = ["the", "old", "young", "lady", "lord", "sir", "watchman", "captain", "master", "mistress", "father", "mother"];
        // Small words in a described name ("Scavenger and former monk") name nobody.
        const SMALL: [&str; 12] = ["and", "with", "from", "for", "who", "her", "his", "their", "its", "one", "two", "former"];
        part.chars().count() >= 3 && !TITLES.contains(&part) && !SMALL.contains(&part)
    }

    /// "3 days", "2 weeks"...
    pub fn span(minutes: i64) -> String {
        let days = minutes / DAY;
        let (n, unit) = if days >= 60 {
            (days / 30, "month")
        } else if days >= 14 {
            (days / 7, "week")
        } else if days >= 1 {
            (days, "day")
        } else {
            (minutes / 60, "hour")
        };
        format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
    }

    /// Goals are kept as [{"text", "status"}]; older saves may hold plain strings.
    fn parse_goals(json: &str) -> Vec<(String, String)> {
        let v: Value = serde_json::from_str(json).unwrap_or(json!([]));
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|g| match g {
                        Value::String(s) => Some((s.clone(), "active".to_string())),
                        Value::Object(o) => {
                            Some((o.get("text")?.as_str()?.to_string(), o.get("status").and_then(Value::as_str).unwrap_or("active").to_string()))
                        }
                        _ => None,
                    })
                    .filter(|(t, _)| !t.trim().is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn goals_json(goals: &[(String, String)]) -> String {
        Value::Array(goals.iter().map(|(t, s)| json!({ "text": t, "status": s })).collect()).to_string()
    }

    fn goals_text(goals: &[(String, String)]) -> String {
        goals
            .iter()
            .map(|(t, s)| if s == "active" { t.trim_end_matches('.').to_string() } else { format!("{} ({s})", t.trim_end_matches('.')) })
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn ids_schema(ids: &[i64]) -> Value {
        json!({ "type": "integer", "enum": ids })
    }

    fn s(max: u32) -> Value {
        json!({ "type": "string", "maxLength": max })
    }

    fn shift() -> Value {
        json!({ "type": "integer", "minimum": -SHIFT_MAX, "maximum": SHIFT_MAX })
    }

    /// The Performer's <react> answer, with ids limited to the cast it was shown.
    pub fn react_schema(ids: &[i64]) -> Value {
        let item = json!({
            "type": "object",
            "properties": {
                "id": ids_schema(ids), "feels": s(200), "trust": shift(), "affection": shift(), "fear": shift(),
                "why": s(100), "intent": s(160),
                "facet": { "enum": ["", "familiarity", "respect", "attraction", "resentment", "obligation", "vulnerability", "repair", "boundary"] },
                "secret": { "enum": SECRET },
                "deceiving": { "type": "boolean" },
                "others": { "type": "array", "maxItems": ids.len().saturating_sub(1), "items": {
                    "type": "object", "properties": { "id": ids_schema(ids), "feels": s(60) }, "required": ["id", "feels"]
                } }
            },
            "required": ["id", "feels", "trust", "affection", "fear", "why", "intent", "secret", "deceiving", "others"]
        });
        json!({ "type": "object", "properties": { "cast": { "type": "array", "maxItems": ids.len(), "items": item } }, "required": ["cast"] })
    }

    /// One character decides. Other named participants may be the target of a
    /// relationship change, never a second mind the model can write.
    pub fn personal_schema(id: i64, peers: &[i64]) -> Value {
        let mut ids = vec![id];
        ids.extend(peers);
        let mut schema = react_schema(&ids);
        let cast = &mut schema["properties"]["cast"];
        cast["maxItems"] = json!(1);
        let props = &mut cast["items"]["properties"];
        props["id"] = ids_schema(&[id]);
        if !peers.is_empty() {
            props["others"]["items"]["properties"]["id"] = ids_schema(peers);
        }
        schema
    }

    /// The Performer's <offscreen> answer, with ids and places limited to what it was shown.
    pub fn offscreen_schema(ids: &[i64], places: &[i64]) -> Value {
        let moved = if places.is_empty() {
            json!({ "type": "null" })
        } else {
            json!({ "anyOf": [{ "type": "integer", "enum": places }, { "type": "null" }] })
        };
        let item = json!({
            "type": "object",
            "properties": {
                "id": ids_schema(ids), "did": s(240), "goal": { "enum": ["advanced", "stalled", "setback", "done", "abandoned"] },
                "moved_to": moved, "intent": s(160), "secret": { "enum": SECRET }
            },
            "required": ["id", "did", "goal", "moved_to", "intent", "secret"]
        });
        json!({ "type": "object", "properties": { "cast": { "type": "array", "maxItems": ids.len(), "items": item } }, "required": ["cast"] })
    }

    /// A plan given back unchanged this many times in a row isn't shown again: the next one is new.
    /// At two, one plan ran for three turns on end (friend's logs, Dec 2026).
    const PLAN_REPEATS: u32 = 1;

    /// A plan whatever its case, punctuation and little words: "I will tell him" is "To tell him".
    fn plan_mark(intent: &str) -> String {
        const LITTLE: [&str; 21] = [
            "i", "ill", "will", "would", "to", "the", "a", "an", "my", "he", "she", "they", "him", "her", "them", "his", "their", "is", "am", "are",
            "going",
        ];
        let plain = crate::world::build::simplify(intent);
        let said = plain.split_whitespace().filter(|w| !LITTLE.contains(w)).collect::<Vec<_>>().join(" ");
        format!("{:x}", crate::stable_hash(if said.is_empty() { &plain } else { &said }))
    }

    /// What someone is in the middle of ("tapping a tablet by the door"), unlike where life has them:
    /// away on an errand, held, at work for the player or traveling with them. Those last.
    fn momentary(activity: &str) -> bool {
        !["held captive by ", "away: ", "working at ", "traveling with "].iter().any(|s| activity.starts_with(s))
    }

    struct Mind {
        name: String,
        personality: String,
        goals: Vec<(String, String)>,
        activity: String,
        thoughts: String,
        intent: String,
        trust: i32,
        affection: i32,
        fear: i32,
        updated_at: i64,
        deceiving: bool,
    }

    impl World {
        fn mind(&self, id: i64) -> Result<Option<Mind>> {
            self.db
                .query_row(
                    "SELECT e.name, m.personality, m.goals, m.doing, m.feeling, m.intent, m.trust, m.affection, m.fear, m.updated_at, m.deceiving
                 FROM entities e JOIN current_minds m ON m.entity_id = e.id WHERE e.id = ?1",
                    params![id],
                    |r| {
                        Ok(Mind {
                            name: r.get(0)?,
                            personality: r.get(1)?,
                            goals: parse_goals(&r.get::<_, String>(2)?),
                            activity: r.get(3)?,
                            thoughts: r.get(4)?,
                            intent: r.get(5)?,
                            trust: r.get(6)?,
                            affection: r.get(7)?,
                            fear: r.get(8)?,
                            updated_at: r.get(9)?,
                            deceiving: r.get(10)?,
                        })
                    },
                )
                .optional()
                .map_err(err)
        }

        fn memories_of(&self, id: i64, n: usize) -> Result<Vec<String>> {
            let mut stmt = self
            .db
            .prepare_cached(&format!("SELECT text FROM npc_memories m WHERE entity_id = ?1 AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND text NOT LIKE 'Heard % say (question):%' AND {} ORDER BY id DESC LIMIT ?2", crate::npc::perceptions::personal("text")))
            .map_err(err)?;
            let rows = stmt.query_map(params![id, n as i64], |r| Ok(crate::npc::perceptions::excerpt(&r.get::<_, String>(0)?))).map_err(err)?;
            let mut v: Vec<String> = rows.collect::<std::result::Result<_, _>>().map_err(err)?;
            v.reverse();
            Ok(v)
        }

        fn relations_of(&self, id: i64) -> Result<Vec<String>> {
            let mut stmt = self
            .db
            .prepare("SELECT e.name, r.state FROM relationships r JOIN entities e ON e.id = r.b WHERE r.a = ?1 AND e.alive = 1 ORDER BY e.name LIMIT 6")
            .map_err(err)?;
            let rows = stmt.query_map(params![id], |r| Ok(format!("{}: {}", r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// Gives someone the Cartographer created a mind worth simulating: a personality, goals, and
        /// starting feelings from how they take the player.
        pub fn seed_mind(&self, id: i64, personality: &str, goals: &[String], attitude: &str) -> Result<()> {
            let personality = tidy(personality, 200);
            if personality.is_empty() {
                return Ok(());
            }
            let goals: Vec<(String, String)> =
                goals.iter().map(|g| tidy(g, 100)).filter(|g| !g.is_empty()).take(2).map(|g| (g, "active".to_string())).collect();
            let (t, a, f) = seed_feelings(attitude);
            self.db
                .execute(
                    // Someone the card gave a bond (apply_bonds) keeps the feelings it gave them.
                    "UPDATE npc_minds SET personality = ?2, goals = ?3,
                     trust = CASE WHEN bond IN ('', 'kept') THEN ?4 ELSE trust END,
                     affection = CASE WHEN bond IN ('', 'kept') THEN ?5 ELSE affection END,
                     fear = CASE WHEN bond IN ('', 'kept') THEN ?6 ELSE fear END
                 WHERE entity_id = ?1",
                    params![id, personality, goals_json(&goals), t, a, f],
                )
                .map_err(err)?;
            Ok(())
        }

        /// Gives a mind to people the Codex describes who don't have one yet (someone the story
        /// brought in by name, not the Cartographer): who they are comes from their entry. Playtest
        /// 3's Bruna Hallow, the card's strong character, was met through the narration and never
        /// had a mind, so nothing she felt was kept and the trust milestone could never come.
        /// `entries` are (keywords, description). Returns how many got one.
        pub fn minds_from_codex(&self, entries: &[(String, String)]) -> Result<usize> {
            // (id, name, has a mind of its own already). Someone the Cartographer made with a name
            // before the Codex was read (playtest 4's Maud Sandever) keeps how they feel but takes
            // who they are from their entry, once: a meta mark says it's done.
            let people: Vec<(i64, String, bool)> = {
                let mut stmt = self
                .db
                .prepare(
                    "SELECT e.id, e.name, (m.entity_id IS NOT NULL AND m.personality <> '' AND m.personality NOT LIKE 'As first seen:%') FROM entities e
                     LEFT JOIN npc_minds m ON m.entity_id = e.id
                     WHERE e.kind = 'npc' AND e.alive = 1 AND NOT EXISTS (SELECT 1 FROM meta WHERE key = 'codex_mind:' || e.id)",
                )
                .map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
                rows.filter_map(|r| r.ok()).collect()
            };
            let mut n = 0;
            for (id, name, minded) in people {
                let full = crate::world::build::simplify(&name);
                if full.len() < 3 {
                    continue;
                }
                let entry = entries.iter().find(|(keys, _)| {
                    keys.split(',')
                        .map(crate::world::build::simplify)
                        .any(|k| !k.is_empty() && (k == full || (k.len() >= 4 && full.split(' ').next() == Some(k.as_str()))))
                });
                let Some((_, about)) = entry else { continue };
                if about.trim().is_empty() {
                    continue;
                }
                if minded {
                    let personality = tidy(about, 200);
                    self.db.execute("UPDATE npc_minds SET personality = ?2 WHERE entity_id = ?1", params![id, personality]).map_err(err)?;
                } else {
                    self.db.execute("INSERT OR IGNORE INTO npc_minds (entity_id) VALUES (?1)", params![id]).map_err(err)?;
                    let attitude: String =
                        self.db.query_row("SELECT attitude FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                    self.seed_mind(id, about, &[], &attitude)?;
                }
                self.db.execute("UPDATE entities SET important = 1 WHERE id = ?1", params![id]).map_err(err)?;
                self.set_meta(&format!("codex_mind:{id}"), "1")?;
                n += 1;
            }
            Ok(n)
        }

        /// Gives the people a story's cards name their bond with the player (BONDS), read from the
        /// cards: each wanted bond is (names it goes by, bond). Given once, to someone who has no
        /// bond yet (people met in saves from before bonds keep how they feel). Not journaled: it's
        /// where they start, like a place's people. Returns who got one, as "name bond".
        pub fn apply_bonds(&self, wanted: &[(Vec<String>, String)]) -> Result<Vec<String>> {
            let people: Vec<(i64, String, String, bool)> = {
                let mut stmt = self
                .db
                .prepare("SELECT e.id, e.name, COALESCE(m.bond, ''), e.hostile FROM entities e LEFT JOIN npc_minds m ON m.entity_id = e.id WHERE e.kind = 'npc' AND e.alive = 1")
                .map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0))).map_err(err)?;
                rows.filter_map(|r| r.ok()).collect()
            };
            let mut out = Vec::new();
            for (id, name, current, hostile) in people {
                if !current.is_empty() {
                    continue;
                }
                let Some((_, bond)) = wanted.iter().find(|(names, _)| names.iter().any(|n| same_person(n, &name))) else { continue };
                let Some((t, a, f)) = bond_feelings(bond) else { continue };
                let mark = format!("read:{bond}");
                self.db.execute("INSERT OR IGNORE INTO npc_minds (entity_id) VALUES (?1)", params![id]).map_err(err)?;
                self.db
                    .execute(
                        "UPDATE npc_minds SET trust = ?2, affection = ?3, fear = ?4, attitude = ?5, bond = ?6 WHERE entity_id = ?1",
                        params![id, t, a, f, attitude_word(t, a, f, hostile), mark],
                    )
                    .map_err(err)?;
                self.db.execute("UPDATE entities SET important = 1 WHERE id = ?1", params![id]).map_err(err)?;
                out.push(format!("{name} {bond}"));
            }
            Ok(out)
        }

        pub fn is_minded(&self, id: i64) -> Result<bool> {
            Ok(self
                .db
                .query_row("SELECT personality <> '' FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get::<_, bool>(0))
                .optional()
                .map_err(err)?
                .unwrap_or(false))
        }

        /// What a player's nudge says people now mean to do and feel toward the player character
        /// (npc.rs), for those with a mind: their intent, and a shift in their feelings
        /// (`feeling`, one of nudge::FEELINGS). It's the player's word, so the Performer's caps and
        /// the day's warming limit don't hold it back; the Performer carries on from it after the
        /// reply. Call with the turn set, so deleting the message takes it back. Returns how many
        /// people it reached.
        pub fn set_aims(&self, aims: &[(i64, String, String)]) -> Result<usize> {
            let mut n = 0;
            for (id, intent, feeling) in aims {
                let Some(m) = self.mind(*id)? else { continue };
                let (dt, da, df) = match feeling.as_str() {
                    "warmer" => (2, 2, 0),
                    "much warmer" => (5, 5, 0),
                    "colder" => (-2, -2, 0),
                    "much colder" => (-5, -5, 0),
                    "afraid" => (0, 0, 4),
                    "at ease" => (0, 0, -4),
                    _ => (0, 0, 0),
                };
                let intent = tidy(intent, 160);
                // The player's word starts a plan afresh, even one already being kept to.
                let kept = format!("plan_kept:{id}");
                if !intent.is_empty() && self.meta(&kept)?.is_some() {
                    self.set_meta(&kept, "")?;
                }
                let t = (m.trust + dt).clamp(-FEELING_MAX, FEELING_MAX);
                let a = (m.affection + da).clamp(-FEELING_MAX, FEELING_MAX);
                let f = (m.fear + df).clamp(0, FEELING_MAX);
                let hostile: bool = self.db.query_row("SELECT hostile FROM entities WHERE id = ?1", params![id], |x| x.get(0)).map_err(err)?;
                n += self
                .db
                .execute(
                    "UPDATE npc_minds SET trust = ?2, affection = ?3, fear = ?4, intent = ?5, attitude = ?6 WHERE entity_id = ?1 AND personality <> ''",
                    params![id, t, a, f, if intent.is_empty() { m.intent } else { intent }, attitude_word(t, a, f, hostile)],
                )
                .map_err(err)?;
            }
            Ok(n)
        }

        /// The living people with a mind at a place: (id, name).
        pub fn minded_at(&self, loc: i64) -> Result<Vec<(i64, String)>> {
            let mut stmt = self
            .db
            .prepare_cached("SELECT e.id, e.name FROM entities e JOIN npc_minds m ON m.entity_id = e.id WHERE e.location_id = ?1 AND e.alive = 1 AND e.health > 5 AND e.kind = 'npc' AND m.personality <> '' ORDER BY e.id")
            .map_err(err)?;
            let rows = stmt.query_map(params![loc], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// The Performer's <cast>: each character as data, feelings as words. `away` adds how long
        /// each has been out of the player's sight (for <offscreen>).
        pub fn cast_block(&self, ids: &[i64], player: &str, away: bool) -> Result<String> {
            self.cast_lines(ids, player, away, true)
        }

        /// The same for one person about to react, without what they last felt and meant to do. Shown
        /// under the names of the very fields it was to fill, the model gave both back word for word
        /// every turn (friend's logs, Dec 2026): the storyteller heard one mood and one plan for six
        /// replies running. How they feel about the player is still there, and so is the plan, in
        /// words of its own (plan_block).
        pub(in crate::narration) fn react_block(&self, id: i64, player: &str) -> Result<String> {
            self.cast_lines(&[id], player, false, false)
        }

        /// What someone about to react meant to do before this, as <plan>, or nothing: no plan, or
        /// one they've already given back unchanged so often that its moment is surely gone. One they
        /// hide from the player is never let go of that way.
        pub(in crate::narration) fn plan_block(&self, id: i64) -> Result<String> {
            let Some(m) = self.mind(id)?.filter(|m| !m.intent.is_empty()) else { return Ok(String::new()) };
            if !m.deceiving && self.plan_repeats(id, &m.intent)? >= PLAN_REPEATS {
                return Ok(String::new());
            }
            Ok(format!("\n<plan>{}</plan>", m.intent.replace(['<', '>'], " ")))
        }

        /// Whether life has them there for good (`momentary`), whoever wrote the words: the
        /// Cartographer's "working at the loom" is only a moment.
        fn lasting(&self, id: i64, activity: &str) -> Result<bool> {
            Ok(!momentary(activity)
            && self
                .db
                .prepare_cached("SELECT 1 FROM party WHERE entity_id=?1 UNION ALL SELECT 1 FROM errands WHERE agent_id=?1 AND status IN('out','held') UNION ALL SELECT 1 FROM jobs WHERE worker_id=?1 AND status='active'")
                .map_err(err)?
                .exists([id])
                .map_err(err)?)
        }

        /// What someone was in the middle of is over once they've answered to something: a first pose
        /// was still being sent many replies after they'd left the room (friend's logs, Dec 2026). What the replies say since is where they are now.
        fn pose_over(&self, id: i64) -> Result<()> {
            let activity: Option<String> = self
                .db
                .prepare_cached("SELECT activity FROM npc_minds WHERE entity_id = ?1")
                .map_err(err)?
                .query_row([id], |r| r.get(0))
                .optional()
                .map_err(err)?;
            if activity.is_some_and(|a| !a.is_empty() && !self.lasting(id, &a).unwrap_or(true)) {
                self.db.execute("UPDATE npc_minds SET activity = '' WHERE entity_id = ?1", [id]).map_err(err)?;
            }
            Ok(())
        }

        /// What someone is doing, for an arrival: nothing when the storyteller was already told it on
        /// an earlier one (`poses_told`). A routine keeps its own hours, so it always counts.
        pub(in crate::narration) fn doing_now(&self, id: i64) -> Result<String> {
            let found: Option<(String, String)> = self
                .db
                .prepare_cached("SELECT doing, activity FROM current_minds WHERE entity_id = ?1")
                .map_err(err)?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(err)?;
            let Some((doing, activity)) = found else { return Ok(String::new()) };
            let told = doing == activity
                && self.meta(&format!("pose_told:{id}"))? == Some(format!("{:x}", crate::stable_hash(&doing)))
                && !self.lasting(id, &doing)?;
            Ok(if told { String::new() } else { doing })
        }

        /// Marks what the people here are doing as told. Call after the arrival's note is written,
        /// with the turn set.
        pub(crate) fn poses_told(&self, loc: i64) -> Result<()> {
            let mut stmt = self.db.prepare_cached("SELECT m.entity_id, m.activity FROM npc_minds m JOIN entities e ON e.id = m.entity_id WHERE e.location_id = ?1 AND m.activity <> ''").map_err(err)?;
            let here: Vec<(i64, String)> =
                stmt.query_map([loc], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)?;
            for (id, activity) in here {
                // Someone out of sight, or on a routine just then, hasn't been told of.
                let routine: bool = self
                    .db
                    .prepare_cached("SELECT doing <> activity FROM current_minds WHERE entity_id = ?1")
                    .map_err(err)?
                    .query_row([id], |r| r.get(0))
                    .map_err(err)?;
                if routine || self.knowledge("entity", id)?.is_none_or(|k| k == crate::world::fog::SENSED) {
                    continue;
                }
                self.set_meta(&format!("pose_told:{id}"), &format!("{:x}", crate::stable_hash(&activity)))?;
            }
            Ok(())
        }

        /// How many reactions in a row gave this plan back as it was.
        fn plan_repeats(&self, id: i64, intent: &str) -> Result<u32> {
            let kept = self.meta(&format!("plan_kept:{id}"))?.unwrap_or_default();
            let (plan, times) = kept.split_once(',').unwrap_or_default();
            Ok(if plan == plan_mark(intent) { times.parse().unwrap_or(0) } else { 0 })
        }

        fn cast_lines(&self, ids: &[i64], player: &str, away: bool, inner: bool) -> Result<String> {
            let now = self.now()?;
            let mut out = String::from("<cast>\n");
            for &id in ids {
                let Some(m) = self.mind(id)? else { continue };
                let gone = if away { format!(" away=\"{}\"", span(now - m.updated_at)) } else { String::new() };
                out += &format!("<character id=\"{id}\" name=\"{}\"{gone}>\n", m.name.replace('"', "'"));
                out += &format!("Personality: {}\n", m.personality);
                out += &format!("Goals: {}\n", if m.goals.is_empty() { "none of note".to_string() } else { goals_text(&m.goals) });
                if !m.activity.is_empty() {
                    out += &format!("Doing: {}\n", m.activity);
                }
                if let Some(s) = self.standing_line(id, player)? {
                    out += &format!("With {player}: {s}\n");
                }
                out += &format!("Toward {player}: {} them, {} them, {} them.\n", trust_word(m.trust), affection_word(m.affection), fear_word(m.fear));
                if inner && !m.thoughts.is_empty() {
                    out += &format!("Feels: {}\n", m.thoughts);
                }
                if inner && !m.intent.is_empty() {
                    out += &format!("Intends: {}\n", m.intent);
                }
                let mem = self.memories_of(id, MEMORIES_SHOWN)?;
                out += &format!("Remembers: {}\n", if mem.is_empty() { format!("nothing about {player} yet") } else { mem.join(" ") });
                if let Some(pid) = self.player()? {
                    let knows = self.knows_lines(id, pid, 4)?;
                    out += &format!(
                        "Knows about {player}: {}\n",
                        if knows.is_empty() { "nothing beyond their own dealings".to_string() } else { knows.join("; ") }
                    );
                }
                let rel = self.relations_of(id)?;
                if !rel.is_empty() {
                    out += &format!("Relationships: {}\n", rel.join("; "));
                }
                out += "</character>\n";
            }
            out += "</cast>";
            Ok(out)
        }

        pub(crate) fn commit_reactions(&self, jobs: &[(Reaction, Vec<i64>)], marker: &str, variant: &str) -> Result<usize> {
            let tx = self.tx()?;
            if self.meta(marker)?.as_deref() == Some(variant) {
                return Ok(0);
            }
            let mut n = 0;
            for (r, peers) in jobs {
                let mut allowed = vec![r.id];
                allowed.extend(peers);
                n += self.apply_reactions(std::slice::from_ref(r), &allowed)?;
            }
            self.set_meta(marker, variant)?;
            tx.commit().map_err(err)?;
            Ok(n)
        }

        /// Applies the Performer's reactions, capped (see the module notes). Ids it wasn't shown
        /// are ignored. Journaled like any change: call with the turn set. Returns how many changed.
        pub fn apply_reactions(&self, reactions: &[Reaction], allowed: &[i64]) -> Result<usize> {
            let now = self.now()?;
            let player = self.player()?;
            let mut done = HashSet::new();
            for r in reactions.iter().filter(|r| allowed.contains(&r.id)) {
                if !done.insert(r.id) {
                    continue;
                }
                let Some(m) = self.mind(r.id)? else { continue };
                let hostile: bool = self.db.query_row("SELECT hostile FROM entities WHERE id = ?1", params![r.id], |x| x.get(0)).map_err(err)?;
                // What they've warmed already today: "day,trust,affection".
                let key = format!("warm:{}", r.id);
                let today = now.div_euclid(DAY);
                let (mut wt, mut wa) = match self.meta(&key)?.map(|v| v.split(',').map(|x| x.parse::<i64>().unwrap_or(0)).collect::<Vec<_>>()) {
                    Some(v) if v.len() == 3 && v[0] == today => (v[1] as i32, v[2] as i32),
                    _ => (0, 0),
                };
                let warm = |shift: i32, used: &mut i32| {
                    if shift <= 0 {
                        return shift;
                    }
                    let s = shift.min((WARM_PER_DAY - *used).max(0));
                    *used += s;
                    s
                };
                let t = (m.trust + warm(allowed_shift(m.trust, r.trust), &mut wt)).clamp(-FEELING_MAX, FEELING_MAX);
                let a = (m.affection + warm(allowed_shift(m.affection, r.affection), &mut wa)).clamp(-FEELING_MAX, FEELING_MAX);
                if wt > 0 || wa > 0 {
                    self.set_meta(&key, &format!("{today},{wt},{wa}"))?;
                }
                let f = (m.fear + allowed_shift(m.fear, r.fear)).clamp(0, FEELING_MAX);
                let feels = tidy(&r.feels, 200);
                let intent = tidy(&r.intent, 160);
                if !intent.is_empty() && plan_mark(&intent) == plan_mark(&m.intent) {
                    let times = self.plan_repeats(r.id, &m.intent)? + 1;
                    self.set_meta(&format!("plan_kept:{}", r.id), &format!("{},{times}", plan_mark(&intent)))?;
                }
                // Felt again in the same words, it lasts on from now.
                if !feels.is_empty() {
                    self.episode(r.id, "emotion", "mood", &feels, false, Some(now + 180))?;
                }
                if let Some(p) = player
                    && !r.peer_only
                {
                    let facet = match r.facet.as_str() {
                        "familiarity" | "respect" | "attraction" | "resentment" | "obligation" | "vulnerability" | "repair" | "boundary" => {
                            r.facet.as_str()
                        }
                        _ => "",
                    };
                    let why = tidy(&r.why, 100);
                    if !why.is_empty() && (!facet.is_empty() || (t, a, f) != (m.trust, m.affection, m.fear)) {
                        let detail = format!("{facet} (trust {:+}, affection {:+}, fear {:+}) — {why}", t - m.trust, a - m.affection, f - m.fear);
                        self.episode(r.id, "bond", &p.to_string(), detail.trim(), false, None)?;
                    }
                }
                self.db
                .execute(
                    "UPDATE npc_minds SET trust = ?2, affection = ?3, fear = ?4, thoughts = ?5, intent = ?6, attitude = ?7, updated_at = ?8, deceiving = ?9 WHERE entity_id = ?1",
                    params![
                        r.id,
                        t,
                        a,
                        f,
                        if feels.is_empty() { m.thoughts } else { feels },
                        if intent.is_empty() { m.intent } else { intent },
                        attitude_word(t, a, f, hostile),
                        now,
                        if r.peer_only { m.deceiving } else { r.deceiving }
                    ],
                )
                .map_err(err)?;
                self.pose_over(r.id)?;
                // Only attributed dialogue and observed events enter long-term evidence.
                if let Some(p) = player {
                    self.act_on_secret(r.id, p, &r.secret)?;
                }
                for o in r.others.iter().filter(|o| o.id != r.id && allowed.contains(&o.id)) {
                    let feels = tidy(&o.feels, 40);
                    if !feels.is_empty() {
                        self.episode(r.id, "bond", &o.id.to_string(), &feels, false, None)?;
                        self.db
                            .execute(
                                "INSERT INTO relationships (a, b, state) VALUES (?1, ?2, ?3) ON CONFLICT(a, b) DO UPDATE SET state = excluded.state",
                                params![r.id, o.id, feels],
                            )
                            .map_err(err)?;
                    }
                }
            }
            Ok(done.len())
        }

        fn person_line(&self, id: i64, player_id: i64, player: &str) -> Result<Option<String>> {
            let Some(m) = self.mind(id)? else { return Ok(None) };
            let mut line =
                format!("{}: {} {player}, {} {player}, {} {player}.", m.name, trust_word(m.trust), affection_word(m.affection), fear_word(m.fear));
            if !m.goals.is_empty() {
                line += &format!(" Wants: {}.", goals_text(&m.goals));
            }
            if !m.thoughts.is_empty() {
                line += &format!(" Feels: {}", m.thoughts);
                if !line.ends_with(['.', '!', '?']) {
                    line.push('.');
                }
            }
            if !m.intent.is_empty() {
                line += &format!(" Intends: {}", m.intent);
                if !line.ends_with(['.', '!', '?']) {
                    line.push('.');
                }
            }
            let mem = self.memories_of(id, MEMORIES_NOTED)?;
            if !mem.is_empty() {
                line += &format!(" Remembers: {}", mem.join(" "));
                if !line.ends_with(['.', '!', '?']) {
                    line.push('.');
                }
            }
            let relationships = self.relations_of(id)?;
            if !relationships.is_empty() {
                line += &format!(" Relationships: {}.", relationships.join("; "));
            }
            let knows = self.knows_lines(id, player_id, 3)?;
            line += &format!(
                " Knows about {player}: {}.",
                if knows.is_empty() { "only their own dealings with them".to_string() } else { knows.join("; ") }
            );
            if m.deceiving {
                line += &format!(" Means to mislead {player}.");
            }
            if let Some(s) = self.standing_line(id, player)? {
                line += &format!(" {s}");
            }
            Ok(Some(line))
        }

        /// One listener's evidence. The caller supplies only words delivered to that
        /// listener. Never use unfiltered recent memories to fill a gap in a question.
        #[allow(clippy::too_many_arguments)]
        pub(in crate::narration) fn speaker_view(
            &self,
            person: (i64, &str),
            player: &str,
            query: &str,
            turn: &str,
            question: bool,
            recent: bool,
            semantic: Option<(&[f32], f32)>,
        ) -> Result<String> {
            let (id, name) = person;
            let Some(m) = self.mind(id)? else { return Ok(String::new()) };
            let rel = self.relations_of(id)?.join("; ");
            let mut line = format!("{} toward {player}: {}, {}, {}.", name, trust_word(m.trust), affection_word(m.affection), fear_word(m.fear));
            if !rel.is_empty() {
                line += &format!(" Other relationships: {}.", rel.trim_end_matches('.'))
            }
            // Allow only speech descriptors, never biography or a private goal,
            // to travel with a speaker into an isolated dialogue request.
            let traits =
                ["terse", "formal", "soft-spoken", "blunt", "wry", "reserved", "polite", "hesitant", "sarcastic", "plainspoken", "playful", "softly"];
            let voice = traits.iter().filter(|word| crate::npc::words::affirms(&m.personality, &[*word])).copied().take(2).collect::<Vec<_>>();
            if !voice.is_empty() {
                line += &format!(" Voice: {}.", voice.join(", "));
            }
            let mut evidence = self.earlier_evidence(id, name, query, turn, "")?;
            if question && let Some((q, threshold)) = semantic {
                for related in self.semantic_evidence(id, turn, q, threshold)? {
                    if !evidence.contains(&related) {
                        evidence.push(related);
                    }
                }
                evidence.sort_by_key(|s| {
                    s.split_once(" — ")
                        .and_then(|(stamp, _)| stamp.split_once(", "))
                        .map(|(d, t)| (d.trim_start_matches("Day ").parse::<i64>().unwrap_or(0), t.to_string()))
                });
            }
            let aloud = if question { self.aloud_evidence(id, name, query, turn)? } else { Vec::new() };
            if question {
                if !aloud.is_empty() {
                    evidence.push(format!("Talk {name} was there for, oldest first:\n{}", aloud.join("\n")));
                }
            } else if evidence.is_empty() && recent {
                evidence = self.memories_of(id, 2)?;
                if let Some(pid) = self.player()? {
                    evidence.extend(self.knows_lines(id, pid, 1)?);
                }
            }
            let text = format!("{line}\n{}", evidence.join("\n")).replace('<', "‹").replace('>', "›");
            let row = format!("<view id=\"{id}\">\n{text}\n</view>\n");
            Ok(row)
        }

        /// The shared scene gets demeanor, never the personal testimony, goals,
        /// relationship notes or inner monologues used by isolated requests.
        pub(crate) fn public_cast(&self) -> Result<String> {
            let Some(pid) = self.player()? else { return Ok(String::new()) };
            let Some(loc) = self.entity_location(pid)? else { return Ok(String::new()) };
            let disguised = self.disguise()?.is_some();
            let mut out = String::from("<view>\n");
            for (id, name) in self.minded_at(loc)?.into_iter().take(12) {
                if self.knowledge("entity", id)?.is_none_or(|k| k == SENSED) {
                    continue;
                }
                let Some(m) = self.mind(id)? else { continue };
                let name = crate::npc::perceptions::excerpt(&name);
                if disguised {
                    out += &format!("{name} is here.\n");
                } else {
                    out += &format!("{name} toward the player: {}, {}, {}.\n", trust_word(m.trust), affection_word(m.affection), fear_word(m.fear));
                }
            }
            out += "</view>";
            Ok(out)
        }

        /// Re-anchor active speakers after a window cut or a long absence. A shared
        /// narrator may know the whole story, but each row belongs to one person.
        pub(crate) fn viewpoints(&self, player: &str, query: &str, cues: &[String], turn: &str) -> Result<String> {
            self.viewpoints_for(player, query, cues, turn, None)
        }
        pub(crate) fn viewpoints_for(
            &self,
            player: &str,
            query: &str,
            cues: &[String],
            turn: &str,
            semantic: Option<(&[f32], f32)>,
        ) -> Result<String> {
            let Some(pid) = self.player()? else { return Ok(String::new()) };
            let Some(loc) = self.entity_location(pid)? else { return Ok(String::new()) };
            let mut people = self.minded_at(loc)?;
            let listener = self.focus_listener(query, cues)?;
            if listener.is_none() && crate::npc::speech::dialogue_question(query) {
                return Ok(String::new());
            }
            if let Some(listener) = listener {
                people.retain(|(id, _)| *id == listener);
            }
            let focus = |name: &str| mentioned(query, name) || cues.iter().any(|c| mentioned(c, name));
            people.sort_by_key(|(_, name)| !focus(name));
            let mut block = String::new();
            let mut count = 0;
            for (id, name) in people {
                if self.knowledge("entity", id)?.is_none_or(|k| k == SENSED) {
                    continue;
                }
                let question = listener.is_some() && (query.contains('?') || query.to_lowercase().starts_with("i ask "));
                let row = self.speaker_view(
                    (id, &name),
                    player,
                    query,
                    turn,
                    question,
                    focus(&name) || count == 0,
                    semantic.filter(|_| listener == Some(id)),
                )?;
                // Never discard the selected witness and fall through to a
                // transcript containing other characters' private knowledge.
                if listener.is_none() && block.len() + row.len() > 4200 {
                    continue;
                }
                block += &row;
                count += 1;
                if count == 6 {
                    break;
                }
            }
            Ok(block)
        }

        /// The narrator's <people>: for each person with a mind here whom the player has noticed,
        /// how they feel about the player, what they want, feel and intend, what they remember. Only
        /// people whose inner state changed since the narrator was last told, so a quiet turn adds
        /// nothing. Someone who means to mislead the player is marked so the narrator plays the lie
        /// well; seeing through it is the player's job, never a roll. Call with the turn set: what
        /// was told is journaled with it.
        pub fn people_note(&self, loc: i64, player_id: i64, player: &str) -> Result<Option<String>> {
            self.people_for(loc, player_id, player, None)
        }

        pub(crate) fn people_for(&self, loc: i64, player_id: i64, player: &str, focus: Option<i64>) -> Result<Option<String>> {
            let mut lines = Vec::new();
            for (id, _) in self.minded_at(loc)? {
                if focus.is_some_and(|speaker| speaker != id) {
                    continue;
                }
                if self.knowledge("entity", id)?.is_none_or(|k| k == SENSED) {
                    continue;
                }
                let Some(line) = self.person_line(id, player_id, player)? else { continue };
                let key = format!("shown_mind:{id}");
                let stamp = format!("{:x}", crate::stable_hash(&line));
                if self.meta(&key)?.as_deref() == Some(stamp.as_str()) {
                    continue;
                }
                self.set_meta(&key, &stamp)?;
                lines.push(line);
            }
            Ok((!lines.is_empty()).then(|| format!("<people>\n{}\n</people>", lines.join("\n"))))
        }

        /// People the player has dealt with, out of sight for at least a day of story time, who are
        /// due an offscreen update. Never anyone where the player is.
        pub fn offscreen_due(&self, player_loc: Option<i64>, limit: usize) -> Result<Vec<i64>> {
            let now = self.now()?;
            let mut stmt = self
                .db
                .prepare(
                    "SELECT e.id FROM entities e JOIN npc_minds m ON m.entity_id = e.id
                 WHERE e.alive = 1 AND e.kind = 'npc' AND m.personality <> '' AND m.updated_at > 0 AND m.updated_at <= ?1
                 AND (e.location_id IS NULL OR e.location_id <> ?2)
                 AND e.id NOT IN (SELECT entity_id FROM party) AND e.id NOT IN (SELECT agent_id FROM errands WHERE status IN ('out', 'held'))
                 AND e.id NOT IN (SELECT worker_id FROM jobs WHERE status = 'active')
                 AND NOT EXISTS (SELECT 1 FROM episodes x WHERE x.actor=e.id AND x.kind='routine' AND x.subject='activity'
                    AND x.place=e.location_id AND x.until_at>?4)
                 ORDER BY m.updated_at, e.id LIMIT ?3",
                )
                .map_err(err)?;
            let rows = stmt.query_map(params![now - DAY, player_loc.unwrap_or(-1), limit as i64, now], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// Where these people could plausibly have gone: where they are, what that's part of, the
        /// places next to it and their home. As <places> plus the ids allowed.
        pub fn offscreen_places(&self, ids: &[i64], player_loc: Option<i64>) -> Result<(String, Vec<i64>)> {
            let mut places: Vec<i64> = Vec::new();
            let add = |p: Option<i64>, places: &mut Vec<i64>| {
                if let Some(p) = p.filter(|p| Some(*p) != player_loc && !places.contains(p)) {
                    places.push(p);
                }
            };
            for &id in ids {
                let (loc, home): (Option<i64>, Option<i64>) = self
                    .db
                    .query_row(
                        "SELECT e.location_id, m.home_id FROM entities e JOIN npc_minds m ON m.entity_id = e.id WHERE e.id = ?1",
                        params![id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .map_err(err)?;
                add(loc, &mut places);
                if let (Some(l), Some(h)) = (loc, home)
                    && self.can_cross(l, h)?
                {
                    add(home, &mut places);
                }
                if let Some(l) = loc {
                    let parent: Option<i64> = self
                        .db
                        .query_row("SELECT parent_id FROM locations WHERE id = ?1", params![l], |r| r.get(0))
                        .optional()
                        .map_err(err)?
                        .flatten();
                    if let Some(p) = parent
                        && self.can_cross(l, p)?
                    {
                        add(parent, &mut places);
                    }
                    let mut stmt = self.db.prepare("SELECT CASE WHEN a = ?1 THEN b ELSE a END FROM routes WHERE blocked=0 AND requires IS NULL AND concealment=0 AND (a=?1 OR (b=?1 AND one_way=0)) LIMIT 8").map_err(err)?;
                    let next: Vec<i64> =
                        stmt.query_map(params![l], |r| r.get(0)).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
                    for n in next {
                        add(Some(n), &mut places);
                    }
                }
            }
            places.truncate(16);
            let mut block = String::from("<places>\n");
            for &p in &places {
                let (name, kind): (String, String) =
                    self.db.query_row("SELECT name, kind FROM locations WHERE id = ?1", params![p], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                block += &format!("<place id=\"{p}\" name=\"{}\" kind=\"{kind}\"/>\n", name.replace('"', "'"));
            }
            block += "</places>";
            Ok((block, places))
        }

        /// Applies what people did while away. Only ids and places they were shown, never into the
        /// player's place. Returns how many changed.
        pub fn apply_offscreen(&self, outs: &[Offscreen], allowed: &[i64], places: &[i64], player_loc: Option<i64>) -> Result<usize> {
            let now = self.now()?;
            let mut done = HashSet::new();
            for o in outs.iter().filter(|o| allowed.contains(&o.id)) {
                if !done.insert(o.id) {
                    continue;
                }
                let Some(m) = self.mind(o.id)? else { continue };
                if self.state_detail(o.id,"routine","activity")?.is_some()
                || self.entity_location(o.id)?.is_some_and(|l|Some(l)==player_loc)
                || self.db.prepare_cached("SELECT 1 FROM party WHERE entity_id=?1 UNION ALL SELECT 1 FROM errands WHERE agent_id=?1 AND status IN('out','held') UNION ALL SELECT 1 FROM jobs WHERE worker_id=?1 AND status='active'").map_err(err)?.exists([o.id]).map_err(err)? {
                continue;
            }
                let mut goals = m.goals.clone();
                if let Some(g) = goals.iter_mut().find(|(_, s)| s != "done" && s != "abandoned") {
                    match o.goal.as_str() {
                        "advanced" => g.1 = "advancing".into(),
                        "setback" => g.1 = "setback".into(),
                        "done" => g.1 = "done".into(),
                        "abandoned" => g.1 = "abandoned".into(),
                        _ => {}
                    }
                }
                let did = tidy(&o.did, 240);
                let intent = tidy(&o.intent, 160);
                self.db
                    .execute(
                        "UPDATE npc_minds SET goals = ?2, activity = ?3, intent = ?4, updated_at = ?5 WHERE entity_id = ?1",
                        params![
                            o.id,
                            goals_json(&goals),
                            if did.is_empty() { m.activity } else { did },
                            if intent.is_empty() { m.intent } else { intent },
                            now
                        ],
                    )
                    .map_err(err)?;
                if let Some(p) = o.moved_to.filter(|p| places.contains(p) && Some(*p) != player_loc)
                    && let Some(from) = self.entity_location(o.id)?
                    && Some(from) != player_loc
                    && self.can_cross(from, p)?
                {
                    self.db.execute("UPDATE entities SET location_id = ?2 WHERE id = ?1", params![o.id, p]).map_err(err)?;
                }
                if let Some(pl) = self.player()? {
                    self.act_on_secret(o.id, pl, &o.secret)?;
                }
            }
            Ok(done.len())
        }
    }
}

pub(crate) mod perceptions {
    //! Personal evidence is journaled with the message that delivered it. Never infer a
    //! listener from a name inside a story, an internal thought, or a global memory hit.
    use crate::npc::{minds, speech};
    use crate::world::{Result, World, clock, err, memory};
    use rusqlite::{OptionalExtension, params};

    type Roster = [(i64, String)];

    #[derive(Default)]
    pub(in crate::narration) struct Barriers {
        pub(in crate::narration) sight: std::collections::HashSet<i64>,
        sound: std::collections::HashSet<i64>,
        distant: std::collections::HashSet<i64>,
    }

    /// Talk everyone present overheard is kept beside personal evidence, but never counts as knowing
    /// someone, never crowds out what a person remembers, and asks for no reaction of its own.
    pub(in crate::narration) fn personal(col: &str) -> String {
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
        let mut ids = room.iter().filter(|(_, n)| {
            words(n) == name || (name.chars().count() >= 3 && minds::mentioned(&name, n) && words(n).split_whitespace().any(|w| w == name))
        });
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
            if matches!(
                name.as_str(),
                "everyone"
                    | "everybody"
                    | "you all"
                    | "all of you"
                    | "both"
                    | "both of you"
                    | "you both"
                    | "the table"
                    | "the whole table"
                    | "the room"
                    | "the whole room"
                    | "the group"
            ) {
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
        let called = called
            .split_once(' ')
            .filter(|(word, _)| matches!(word.to_ascii_lowercase().as_str(), "so" | "hey" | "oh"))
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
                        && let Some(line) = speech::spoken(quote).first()
                    {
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
                let someone = voice(&s).is_some_and(|by| {
                    ["she", "he", "they"].contains(&by.split_whitespace().next().unwrap_or(""))
                        || room.iter().any(|(_, name)| minds::mentioned(&by, name))
                });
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
                    if let Some(c) = REPORTED.captures(line)
                        && !guarded(&words(&c[1]))
                        && address(room, line.split(" that ").next().unwrap_or(""), Some(player), "").is_none()
                    {
                        out.push((id, format!("Heard {player} say (claim): {}.", c[2].trim())));
                    }
                }
            }
        }
        out
    }

    static REPORTED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^i ((?:\p{L}+ly )?(?:say|state|explain|admit|confess|insist|argue|warn|promise|suggest|declare|reveal|mention|tell (?:her|him|them))(?: \p{L}+ly)?) that ([^,;.!?\n]{3,})").unwrap()
    });

    /// Thought, written, or said where nobody here is meant to catch it.
    fn to_nobody(s: &str) -> bool {
        unspoken(s)
            || crate::npc::words::any(
                s,
                &[
                    "to myself",
                    "under my breath",
                    "in my head",
                    "into the phone",
                    "on the phone",
                    "into my phone",
                    "into the radio",
                    "to nobody",
                    "to no one",
                ],
            )
    }

    /// Everyone here a sentence turns to: "I smile at Oda", "I look over to Pell".
    fn turned_to(room: &Roster, sentence: &str) -> Vec<i64> {
        let s = format!(" {} ", words(sentence));
        room.iter()
            .filter(|(_, name)| {
                let name = words(name);
                let first = name.split_whitespace().next().unwrap_or("");
                [name.as_str(), first].iter().filter(|n| n.chars().count() >= 3).any(|n| {
                    ["at", "to", "toward", "towards", "facing", "tell", "ask", "hug", "kiss"]
                        .iter()
                        .any(|v| s.contains(&format!(" {v} {n} ")) || s.contains(&format!(" {v} the {n} ")))
                })
            })
            .map(|(id, _)| *id)
            .collect()
    }

    /// Who a line calls by name: “So Oda? Sit down.” or “Sit down, Oda.”
    fn called(room: &Roster, spoken: &str) -> Option<i64> {
        let start = spoken.trim_start();
        let start = start
            .split_once([' ', ','])
            .filter(|(w, _)| matches!(w.to_ascii_lowercase().as_str(), "so" | "hey" | "oh" | "well" | "okay" | "ok" | "listen"))
            .map_or(start, |(_, rest)| rest.trim_start());
        start
            .split_once([',', ':', '!', '?', '.'])
            .and_then(|(name, _)| named(room, name))
            .or_else(|| spoken.trim_end_matches(['.', '?', '!', '…']).rsplit_once(',').and_then(|(_, name)| named(room, name)))
    }

    fn quote_delivery(
        room: &Roster,
        pieces: &[(bool, &str)],
        i: usize,
        player: Option<&str>,
        speaker: Option<i64>,
    ) -> Option<(Vec<i64>, String, String)> {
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
            if suffix.is_none()
                && player.is_some()
                && !unspoken(&action)
                && !guarded(&action)
                && ["i say trying ", "i say smiling", "i say as i ", "i say with a "].iter().any(|p| action.starts_with(p))
                && !room.iter().any(|(_, name)| minds::mentioned(&action, name))
                && spoken.contains([',', ':', '?', '!'])
            {
                prefix
            } else {
                suffix
            }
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
            if player.is_none()
                && let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            {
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
                if calls(spoken.split_once([',', ':', '!']).map(|p| p.0))
                    || calls(spoken.trim_end_matches(['.', '?', '!']).rsplit_once(',').map(|p| p.1))
                {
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
                        by.as_deref()
                            .and_then(one)
                            .or_else(|| one(&near))
                            .or_else(|| subject(room, &pieces[..i]))
                            .or_else(|| one(&outside))
                            .unwrap_or_else(|| "someone here".into())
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
            matches!(
                w,
                "think"
                    | "thinks"
                    | "thought"
                    | "thinking"
                    | "would"
                    | "might"
                    | "mentally"
                    | "internally"
                    | "silently"
                    | "writes"
                    | "wrote"
                    | "written"
                    | "reads"
                    | "read"
                    | "sign"
                    | "letter"
                    | "note"
            ) || ["imagin", "dream", "remember", "recall"].iter().any(|p| w.starts_with(p))
        })
    }

    /// Who the words around a line say is speaking: "brenna" in "Brenna says to you", "you" in "you say".
    fn voice(s: &str) -> Option<String> {
        const SAY: [&str; 22] = [
            "say",
            "says",
            "said",
            "ask",
            "asks",
            "asked",
            "reply",
            "replies",
            "replied",
            "answers",
            "answered",
            "calls",
            "called",
            "shouts",
            "shouted",
            "adds",
            "added",
            "mutters",
            "murmurs",
            "announces",
            "announce",
            "tells",
        ];
        let parts: Vec<_> = s.split_whitespace().collect();
        let i = parts.iter().position(|w| SAY.contains(w))?;
        // "Says Brenna" puts the name after.
        Some(if i == 0 { parts[1..].iter().take(3).copied().collect::<Vec<_>>().join(" ") } else { parts[..i].join(" ") })
    }

    pub(in crate::narration) fn listener(room: &Roster, text: &str) -> Option<i64> {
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
        pub(crate) fn dialogue_parts(
            &self,
            player: &str,
            text: &str,
            cues: &[String],
            turn: &str,
            semantic: Option<(&[f32], f32)>,
        ) -> Result<Vec<DialoguePart>> {
            let skip = || Ok(Vec::new());
            if speech::is_ooc(text) || !speech::has_speech(text) || self.disguise()?.is_some() {
                return skip();
            }
            let Some(pid) = self.player()? else { return skip() };
            let Some(loc) = self.entity_location(pid)? else { return skip() };
            let room = self.audience(loc)?;
            let blocked = self.barriers(&room, text)?;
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
                if words(&line)
                    .split_whitespace()
                    .any(|word| matches!(word, "buy" | "sell" | "cost" | "pay" | "price" | "give" | "hire" | "trade" | "attack"))
                {
                    return skip();
                }
                let shared = ids.len() > 1;
                let ids: Vec<_> = ids.into_iter().filter(|id| !blocked.sound.contains(id)).collect();
                if ids.is_empty() {
                    return skip();
                }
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
            if heard.is_empty()
                || heard.len() > 6
                || (quotes == 1 && heard.len() == 1 && !needs_scene && !speech::private_exchange(text) && (room.len() == 1 || text.contains('?')))
            {
                return skip();
            }
            let Some(order) = cues.iter().map(|cue| named(&room, cue)).collect::<Option<Vec<_>>>() else { return skip() };
            if order.iter().any(|id| !heard.iter().any(|(who, _)| who == id)) {
                return skip();
            }
            heard.sort_by_key(|(who, _)| order.iter().position(|id| id == who).unwrap_or(usize::MAX));
            let mut parts = Vec::new();
            let semantic = semantic.filter(|_| heard.len() == 1 && quotes == 1);
            for (id, mut line) in heard {
                if self.knowledge("entity", id)?.is_none_or(|k| k == crate::world::fog::SENSED) {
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
            let mut q = self
                .db
                .prepare_cached("SELECT id,name FROM entities WHERE location_id=?1 AND kind='npc' AND alive=1 AND health>5 ORDER BY id")
                .map_err(err)?;
            q.query_map([loc], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)
        }

        pub(crate) fn shared_scene(&self) -> Result<bool> {
            let Some(pid) = self.player()? else { return Ok(false) };
            let Some(loc) = self.entity_location(pid)? else { return Ok(false) };
            self.db
                .prepare_cached("SELECT 1 FROM entities WHERE location_id=?1 AND kind='npc' AND alive=1 AND health>5 LIMIT 1 OFFSET 1")
                .map_err(err)?
                .exists([loc])
                .map_err(err)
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
            if self.knowledge("entity", id)?.is_none_or(|k| k == crate::world::fog::SENSED) {
                return Ok(None);
            }
            let name: String = self.db.query_row("SELECT name FROM entities WHERE id=?1", [id], |r| r.get(0)).map_err(err)?;
            let spoken = speech::spoken(text);
            let question = if spoken.len() == 1 && speech::only_speech(text, &[&name]) {
                words(&spoken[0])
            } else if spoken.is_empty()
                && words(text).starts_with("i ask ")
                && !text.trim_end_matches(['.', '?']).contains([';', '\n', '.', '?', '!'])
            {
                words(text)
            } else {
                return Ok(None);
            };
            let mut info = false;
            for word in question.split_whitespace() {
                match word {
                    "remember" | "recall" | "where" | "who" | "when" | "what" | "why" | "heard" | "happened" | "witnessed" | "saw" | "told"
                    | "know" => info = true,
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
            let blocked = self.barriers(&room, text)?;
            let recipient = listener(&room, text).filter(|id| !blocked.sound.contains(id));
            if cues.len() == 1 {
                let cue = named(&room, &cues[0]);
                if speech::has_speech(text) || words(text).starts_with("i ask ") {
                    return Ok(recipient.filter(|id| Some(*id) == cue));
                }
                return Ok(cue.filter(|id| !blocked.sound.contains(id)));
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
                    cast += &format!(
                        "\n<prior_reactions>Past feelings toward the player, subjective and possibly outdated.\n{history}</prior_reactions>"
                    );
                }
                let happened = evidence.iter().take(8).map(|s| excerpt(s)).collect::<Vec<_>>().join("\n");
                let prior = self.earlier_evidence(*id, name, &happened, player_turn, reply)?.join("\n");
                let involves_player = evidence.iter().any(|line| {
                    if line.starts_with("Heard ") {
                        return line.starts_with(&format!("Heard {player} say ("));
                    }
                    minds::mentioned(line, player) || minds::mentioned(line, "you") || minds::mentioned(line, "your")
                });
                let body = format!(
                    "<react/>\n<time>{time}</time>\n{cast}\n<participants>{participants}</participants>\n<prior>{prior}</prior>\n<happened>{happened}</happened>"
                );
                jobs.push(ReactionJob { id: *id, peers, body, involves_player });
                if jobs.len() == 6 {
                    break;
                }
            }
            eprintln!(
                "[ai] performer evidence: {} present, {direct} direct, {witnessed} witnessed, {} without personal evidence",
                room.len(),
                room.len() - jobs.len()
            );
            Ok(jobs)
        }

        // Resolve addresses against the full roster first. Filtering it early
        // turns a blocked listener's namesake into an unambiguous addressee.
        fn barriers(&self, room: &Roster, text: &str) -> Result<Barriers> {
            let mut barriers = self.active_barriers()?;
            if room.is_empty() {
                return Ok(barriers);
            }
            let scene = speech::without(text);
            if !barriers.distant.is_empty() && !(speech::spoken(text).len() == 1 && crate::npc::words::affirms(&scene, &["shout", "yell", "scream"]))
            {
                barriers.sound.extend(&barriers.distant);
            }
            if crate::npc::words::any(&scene, &["asleep", "headphones", "earshot", "closed door", "cannot hear", "can't hear"]) {
                for (id, name) in room {
                    let has = |phrases: &[&str]| phrases.iter().any(|s| crate::npc::words::affirms(&scene, &[&format!("{name} {s}")]));
                    if has(&["is asleep", "falls asleep", "is behind a closed door"]) {
                        barriers.sight.insert(*id);
                        barriers.sound.insert(*id);
                    } else if has(&["puts on headphones", "is wearing headphones", "is out of earshot", "cannot hear", "can't hear"]) {
                        barriers.sound.insert(*id);
                    }
                }
            }
            Ok(barriers)
        }

        pub(in crate::narration) fn active_barriers(&self) -> Result<Barriers> {
            let mut barriers = Barriers::default();
            let mut q = self
                .db
                .prepare_cached(
                    "SELECT x.actor,x.detail FROM episodes x INDEXED BY episode_active
          WHERE x.kind='physical' AND x.until_at>?1 AND x.subject IN ('hearing','sleep','distance')
          AND (x.subject<>'distance' OR x.place=(SELECT location_id FROM entities WHERE id=x.actor))
          AND x.id=(SELECT max(id) FROM episodes WHERE actor=x.actor AND kind=x.kind AND subject=x.subject)",
                )
                .map_err(err)?;
            for row in q.query_map([self.now()?], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(err)? {
                let (id, detail) = row.map_err(err)?;
                match detail.as_str() {
                    "asleep" | "behind a closed door" => {
                        barriers.sight.insert(id);
                        barriers.sound.insert(id);
                    }
                    "distant" => {
                        barriers.distant.insert(id);
                    }
                    "clear" => {}
                    _ => {
                        barriers.sound.insert(id);
                    }
                }
            }
            Ok(barriers)
        }

        fn hear_reply_slice(&self, text: &str, before: &str, room: Option<&Roster>) -> Result<()> {
            if text.trim().is_empty() {
                return Ok(());
            }
            let record = |chunk: &str| -> Result<()> {
                if chunk.trim().is_empty() {
                    return Ok(());
                }
                if room.is_some() {
                    self.perceive(chunk, None, None, room)?
                } else {
                    self.record_perceptions(chunk, None)?
                }
                self.aloud_for(chunk, None, before, room)?;
                self.physical(chunk, false)
            };
            // A change of hearing between quotes affects only subsequent lines.
            // Keep private, written and attributed multi-speaker blocks intact.
            if text.contains('[')
                || speech::private_exchange(text)
                || !speech::has_speech(text)
                || !crate::npc::words::any(
                    text,
                    &["headphones", "asleep", "wakes up", "woke up", "earshot", "closed door", "across the room", "comes closer"],
                )
            {
                return record(text);
            }
            let (mut start, mut offset) = (0, 0);
            for (said, part) in speech::pieces(text) {
                if said {
                    offset += part.len();
                    continue;
                }
                for clause in part.split_inclusive(['.', '!', ';', '\n']) {
                    if crate::npc::words::any(
                        clause,
                        &["headphones", "asleep", "wakes up", "woke up", "earshot", "closed door", "across the room", "comes closer"],
                    ) {
                        record(&text[start..offset])?;
                        record(clause)?;
                        start = offset + clause.len();
                    }
                    offset += clause.len();
                }
            }
            record(&text[start..])
        }

        pub(crate) fn hear_reply(&self, visible: &str, reply: &str, before: &str) -> Result<()> {
            let Some(pid) = self.player()? else { return Ok(()) };
            let Some(loc) = self.entity_location(pid)? else { return Ok(()) };
            let tx = self.tx()?;
            let snapshot = self
                .db
                .prepare_cached("SELECT detail FROM episodes WHERE turn=?1 AND kind='audience' LIMIT 1")
                .map_err(err)?
                .query_row([&self.turn], |r| r.get::<_, String>(0))
                .optional()
                .map_err(err)?;
            if let Some(snapshot) = snapshot {
                let (quote, old): (String, Vec<(i64, String)>) = serde_json::from_str(&snapshot).map_err(err)?;
                let now = self.audience(loc)?;
                let common = old.iter().filter(|p| now.contains(p)).cloned().collect::<Vec<_>>();
                let record = |slice: &str, room: &Roster| self.hear_reply_slice(slice, before, Some(room));
                // Only a unique, unspoken anchor can put an utterance on one
                // side of the move. Ambiguous changes retain continuous witnesses.
                let anchor = if quote.is_empty() {
                    None
                } else {
                    let mut offset = 0;
                    let mut hits = Vec::new();
                    for (spoken, part) in speech::pieces(visible) {
                        if !spoken {
                            hits.extend(part.match_indices(&quote).map(|(i, _)| offset + i));
                        }
                        offset += part.len();
                    }
                    if hits.len() == 1 { Some(hits[0]) } else { None }
                };
                if let Some(i) = anchor {
                    record(&visible[..i], &old)?;
                    record(&visible[i..], &now)?;
                } else {
                    record(visible, &common)?;
                }
                if let Some(extra) = reply.strip_prefix(visible) {
                    self.aloud_for(extra, None, before, Some(&now))?;
                }
            } else {
                self.hear_reply_slice(visible, before, None)?;
                if let Some(extra) = reply.strip_prefix(visible).filter(|s| !s.is_empty()) {
                    self.record_aloud(extra, None, before)?;
                }
            }
            tx.commit().map_err(err)
        }

        // Travel dialogue is heard only by confirmed companions until an explicit
        // arrival. A quote about the road does not establish travel.
        pub(crate) fn hear_journey(&self, text: &str, player: &str, focus: Option<&str>, companions: &[i64]) -> Result<()> {
            static TRANSIT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                regex::Regex::new(r"(?i)\b(?:on (?:the|our|my) way|en route|during the (?:trip|drive|ride)|while (?:we |i )?(?:walk|drive|ride|travel)(?:ing)?|as (?:we|i) (?:walk|drive|ride|travel))\b").unwrap()
            });
            static ARRIVE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                regex::Regex::new(
                    r"(?i)\b(?:upon arrival|after arriving|(?:we|i) (?:arrive|reach|enter|step inside|get there)|once (?:inside|there))\b",
                )
                .unwrap()
            });
            let mut offset = 0;
            let mut moving = false;
            let mut arrival = text.len();
            for (said, part) in speech::pieces(text) {
                if !said {
                    let start = if moving { Some(0) } else { TRANSIT.find(part).map(|m| m.end()) };
                    if let Some(i) = start {
                        moving = true;
                        if let Some(m) = ARRIVE.find(&part[i..]) {
                            arrival = offset + i + m.start();
                            break;
                        }
                    }
                }
                offset += part.len();
            }
            if !moving {
                return self.hear_segment(text, player, focus);
            }
            let Some(pid) = self.player()? else { return Ok(()) };
            let Some(loc) = self.entity_location(pid)? else { return Ok(()) };
            let mut walking = self.audience(loc)?;
            walking.retain(|(id, _)| companions.contains(id));
            let tx = self.tx()?;
            let road = &text[..arrival];
            self.perceive(road, Some(player), Some(focus), Some(&walking))?;
            self.aloud_for(road, Some(player), "", Some(&walking))?;
            self.hear_segment(&text[arrival..], player, focus)?;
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
                let sure = |p: &(i64, String)| {
                    left.contains(p) && here.contains(p) || Some(p.0) == partner || spoken.contains(&p.0) || minds::mentioned(&telling, &p.1)
                };
                let mut sure: Vec<(i64, String)> = everyone.iter().filter(|p| sure(p)).cloned().collect();
                if sure.is_empty() && (here.is_empty() || behind.is_empty()) {
                    sure = everyone;
                }
                self.perceive(text, Some(player), Some(focus), Some(&sure))?;
                self.aloud_for(text, Some(player), "", Some(&sure))?;
            }
            tx.commit().map_err(err)
        }

        pub(crate) fn hear_segment(&self, text: &str, player: &str, focus: Option<&str>) -> Result<()> {
            if text.trim().is_empty() || speech::is_ooc(text) {
                return Ok(());
            }
            let tx = self.tx()?;
            self.record_words(text, player, focus)?;
            self.record_aloud(text, Some(player), "")?;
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
            let room = match roster {
                Some(list) => list,
                None => {
                    local = self.audience(loc)?;
                    &local
                }
            };
            let disguised = self.disguise()?.is_some();
            let speaker = if speaker.is_some() && disguised { Some("a disguised stranger") } else { speaker };
            let mut rows = delivered(room, text, speaker);
            if let (Some(player), Some(partner)) = (speaker, partner) {
                rows.extend(meant_for(room, text, player, partner));
            }
            if !rows.is_empty() {
                let blocked = self.barriers(room, text)?;
                rows.retain(|(id, line)| if line.starts_with("Witnessed:") { !blocked.sight.contains(id) } else { !blocked.sound.contains(id) });
            }
            if speaker.is_some() && speech::written_exchange(text) {
                // A recipient may be elsewhere. Resolve against all identified
                // contacts, refusing names that collide across locations.
                let mut stmt = self
                    .db
                    .prepare_cached(
                        "SELECT e.id,e.name FROM entities e JOIN knowledge k ON k.subject='entity' AND k.subject_id=e.id
              WHERE e.kind='npc' AND e.alive=1 AND k.state IN ('noticed','known')",
                    )
                    .map_err(err)?;
                let contacts = stmt
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                    .map_err(err)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(err)?;
                rows.retain(|(_, s)| !s.contains(" say (written claim):"));
                rows.extend(delivered(&contacts, text, speaker).into_iter().filter(|(_, s)| s.contains(" say (written claim):")));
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
                if speaker.is_some() && self.knowledge("entity", id)?.is_none_or(|k| k == crate::world::fog::SENSED) {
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
            self.aloud_for(text, player, before, None)
        }

        fn aloud_for(&self, text: &str, player: Option<&str>, before: &str, roster: Option<&Roster>) -> Result<()> {
            if self.turn.is_empty() || !speech::has_speech(text) {
                return Ok(());
            }
            let Some(pid) = self.player()? else { return Ok(()) };
            let Some(loc) = self.entity_location(pid)? else { return Ok(()) };
            let local;
            let room = match roster {
                Some(list) => list,
                None => {
                    local = self.audience(loc)?;
                    &local
                }
            };
            let player = if player.is_some() && self.disguise()?.is_some() { Some("a disguised stranger") } else { player };
            let lines = if room.is_empty() { Vec::new() } else { aloud(room, text, player, before) };
            if lines.is_empty() {
                return Ok(());
            }
            let tx = self.tx()?;
            let now = self.now()?;
            let blocked = self.barriers(room, text)?;
            for (who, line) in lines {
                let body = format!("Aloud, {who} said: “{line}”");
                for (id, _) in room {
                    if blocked.sound.contains(id) {
                        continue;
                    }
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
        pub(in crate::narration) fn aloud_evidence(&self, id: i64, name: &str, query: &str, player_turn: &str) -> Result<Vec<String>> {
            let row = |r: &rusqlite::Row| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?));
            let mut recent: Vec<(i64, i64, String)> = Vec::new();
            {
                let mut q = self
                    .db
                    .prepare_cached(&format!(
                        "SELECT id,at,text FROM npc_memories WHERE entity_id=?1 AND source_turn IS NOT ?2 AND NOT {} ORDER BY id DESC LIMIT 8",
                        personal("text")
                    ))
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
                if !seen.insert(id) {
                    continue;
                }
                let line = format!("{} — {}", clock::describe(at), excerpt(&s));
                if let Some(left) = budget.checked_sub(line.len() + 1) {
                    chosen.push((at, id, line));
                    budget = left;
                }
            }
            chosen.sort_by_key(|&(at, id, _)| (at, id));
            Ok(chosen.into_iter().map(|(_, _, s)| s).collect())
        }

        pub(crate) fn perceived_turn(&self, id: i64, player_turn: &str, reply: &str) -> Result<Vec<String>> {
            let mut q = self.db.prepare_cached(&format!("SELECT text FROM npc_memories m WHERE entity_id=?1 AND source_turn IN (?2,?3) AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND {} ORDER BY id", personal("text"))).map_err(err)?;
            q.query_map(params![id, player_turn, reply], |r| r.get(0)).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)
        }

        pub(in crate::narration) fn earlier_evidence(&self, id: i64, name: &str, query: &str, player_turn: &str, reply: &str) -> Result<Vec<String>> {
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
                !matches!(
                    *word,
                    "ask"
                        | "tell"
                        | "remember"
                        | "recall"
                        | "know"
                        | "heard"
                        | "told"
                        | "claim"
                        | "question"
                        | "witnessed"
                        | "whisper"
                        | "please"
                        | "aloud"
                        | "said"
                ) && !minds::mentioned(word, name)
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub(in crate::narration) fn excerpt(s: &str) -> String {
        let t = memory::clip(s, 320);
        let mut text = t.replace('<', "‹").replace('>', "›").replace(['\r', '\n'], " ");
        if t.len() < s.len() {
            text.push('…')
        }
        text
    }
}

pub(crate) mod knowledge {
    //! Facts and beliefs: what happened, and who knows it.
    //!
    //! The world holds what's true; each knower holds what they believe, with how they came to know
    //! it and how sure they are. Nobody is omniscient: the Performer and the narrator's <people> get
    //! only a person's own beliefs.
    //!
    //! - **Witnesses.** When the referee resolves something notable (an attack, a killing, being
    //!   caught stealing, a lie seen through, a threat), Rust records it as a fact and gives a belief
    //!   to each named person who perceived it. A crowd seeds the town's hearsay instead: nobody
    //!   tracks every drinker. No witness, no fact: what happens in the secret dungeon stays there.
    //! - **Claims.** Deliveries carry their own confidence. Dialogue stays attributed to its speaker.
    //! - **Secrets are choices.** A person with a mind decides what to do with what they know about
    //!   the player: keep it, tell someone, report it to the law, spread it, or use it as leverage.
    //!   People without a mind gossip by rule.
    //! - **Hearsay** is what a whole town has heard, as a share of it. It grows faster the juicier
    //!   it is, dull talk dies out, and once a town is talking it travels along the roads at the
    //!   setting's speed of news to towns further away. It never grants personal knowledge by itself.
    //! - **The law.** A crime reported to it, witnessed by someone of it, or talked about by most
    //!   of a town makes the culprit wanted there.

    use std::collections::{BinaryHeap, HashMap};

    use rusqlite::{OptionalExtension, params};

    use crate::world::clock::DAY;
    use crate::world::{Result, World, err};

    /// How far news travels in a day when the setting says nothing (word of mouth, riders).
    pub const NEWS_KM_PER_DAY: f64 = 40.0;
    /// Words that mark someone as the law.
    const LAW: [&str; 12] =
        ["guard", "watch", "constable", "soldier", "sheriff", "patrol", "officer", "police", "marshal", "warden", "sentry", "knight"];

    /// Something notable that just happened, for `witnessed`.
    #[derive(Clone, Debug)]
    pub struct FactIn {
        pub kind: String,
        pub summary: String,
        pub actor: Option<i64>,
        pub victim: Option<i64>,
        pub location: Option<i64>,
        /// 1 dull .. 5 the talk of the town.
        pub juice: i32,
        pub crime: bool,
    }

    #[derive(Clone, Debug)]
    pub struct Belief {
        pub fact: i64,
        pub summary: String,
        pub how: String,
        pub confidence: i32,
        pub crime: bool,
        pub juice: i32,
        pub acted: String,
    }

    /// Distinguish a claim from an event even when the listener believes it.
    fn belief_words(b: &Belief) -> String {
        let lead = match (b.how.as_str(), b.confidence) {
            ("saw", _) => "saw it happen",
            ("rumor", _) => "has heard talk",
            (_, c) if c >= 80 => "was told, and believes it",
            (_, c) if c >= 50 => "was told, and half believes it",
            _ => "was told, and doubts it",
        };
        format!("{lead}: {}", b.summary.trim_end_matches('.'))
    }

    impl World {
        fn is_law(&self, id: i64) -> Result<bool> {
            let (name, detail): (String, String) =
                self.db.query_row("SELECT name, detail FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            let text = format!("{name} {detail}").to_lowercase();
            Ok(LAW.iter().any(|w| {
                text.split(|c: char| !c.is_alphanumeric())
                    .any(|t| t == *w || t == format!("{w}s") || t == format!("{w}man") || t == format!("{w}men"))
            }))
        }

        fn settlement_id(&self, loc: Option<i64>) -> Result<Option<i64>> {
            match loc {
                Some(l) => Ok(self.settlement_of(l)?.map(|s| s.location_id)),
                None => Ok(None),
            }
        }

        fn add_fact(&self, f: &FactIn, publicity: &str) -> Result<i64> {
            self.db
            .execute(
                "INSERT INTO facts (at, kind, summary, actor_id, victim_id, location_id, publicity, juice, crime) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![self.now()?, f.kind, f.summary.trim(), f.actor, f.victim, f.location, publicity, f.juice.clamp(1, 5), f.crime],
            )
            .map_err(err)?;
            Ok(self.db.last_insert_rowid())
        }

        fn believe(&self, knower: i64, fact: i64, how: &str, confidence: i32, from: Option<i64>) -> Result<()> {
            self.db
            .execute(
                "INSERT INTO beliefs (entity_id, fact_id, how, confidence, at, from_id, source_turn) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULLIF(?7,''))
                 ON CONFLICT(entity_id, fact_id) DO UPDATE SET confidence=excluded.confidence,
                    how=excluded.how, from_id=excluded.from_id, at=excluded.at, source_turn=excluded.source_turn
                 WHERE beliefs.how <> 'saw' AND (excluded.how='saw' OR excluded.confidence>beliefs.confidence)",
                params![knower, fact, how, confidence.clamp(0, 100), self.now()?, from, self.turn],
            )
            .map_err(err)?;
            Ok(())
        }

        /// Adds to how much of a town has heard something.
        pub fn seed_hearsay(&self, settlement: i64, fact: i64, amount: f64) -> Result<()> {
            if amount <= 0.0 {
                return Ok(());
            }
            self.db
                .execute(
                    "INSERT INTO hearsay (location_id, fact_id, reach, at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(location_id, fact_id) DO UPDATE SET reach = MIN(1.0, reach + excluded.reach)",
                    params![settlement, fact, amount.min(1.0), self.now()?],
                )
                .map_err(err)?;
            Ok(())
        }

        fn make_wanted(&self, settlement: i64, who: i64, fact: i64) -> Result<()> {
            self.db
                .execute(
                    "INSERT OR IGNORE INTO wanted (location_id, entity_id, fact_id, at) VALUES (?1, ?2, ?3, ?4)",
                    params![settlement, who, fact, self.now()?],
                )
                .map_err(err)?;
            Ok(())
        }

        /// Records something notable and who perceived it (ids of whoever was there and could see:
        /// named people believe it firsthand; a group adds to the town's hearsay by its size). A
        /// named member of the law seeing a crime makes the culprit wanted, unless they have a mind
        /// of their own, in which case it's their choice (see `act_on_secret`). Returns the fact, or
        /// None when nobody saw. Call with the turn set.
        pub fn witnessed(&self, f: &FactIn, witnesses: &[i64]) -> Result<Option<i64>> {
            // Filter before disguise checks too. A stale roster must not give a departed
            // character the disguised actor's real identity or count a witness twice.
            let mut present = Vec::new();
            let mut check = self
                .db
                .prepare_cached("SELECT 1 FROM entities WHERE id=?1 AND alive=1 AND health>5 AND (?2 IS NULL OR location_id=?2)")
                .map_err(err)?;
            let blocked = self.active_barriers()?.sight;
            for &id in witnesses {
                if Some(id) != f.actor && !present.contains(&id) && check.exists(params![id, f.location]).map_err(err)? && !blocked.contains(&id) {
                    present.push(id);
                }
            }
            if present.is_empty() {
                return Ok(None);
            }
            let witnesses = present.as_slice();
            // In disguise, it was a stranger who did it, except to those who saw through it.
            let (masked, knew) = self.mask_fact(&mut crate::npc::referee::Referee::new(), f, witnesses)?;
            if masked.actor != f.actor {
                if let Some(pid) = f.actor {
                    for &w in &knew {
                        self.learn_claim(
                            w,
                            &format!("{} (it was them, in disguise)", f.summary.trim_end_matches('.')),
                            95,
                            Some(pid),
                            f.crime,
                            f.juice,
                        )?;
                    }
                }
                return self.witnessed_as_is(&masked, witnesses);
            }
            self.witnessed_as_is(f, witnesses)
        }

        fn witnessed_as_is(&self, f: &FactIn, witnesses: &[i64]) -> Result<Option<i64>> {
            let mut named = Vec::new();
            let mut crowd = 0;
            for &w in witnesses {
                let (kind, count, alive): (String, i32, bool) = self
                    .db
                    .query_row("SELECT kind, count, alive FROM entities WHERE id = ?1", params![w], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(err)?;
                if !alive || Some(w) == f.actor {
                    continue;
                }
                if kind == "group" {
                    crowd += count.max(1);
                } else {
                    named.push(w);
                }
            }
            if named.is_empty() && crowd == 0 {
                return Ok(None);
            }
            let publicity = if crowd >= 5 || named.len() >= 4 { "public" } else { "private" };
            let id = self.add_fact(f, publicity)?;
            let town = self.settlement_id(f.location)?;
            for &w in &named {
                self.believe(w, id, "saw", 100, None)?;
                // People without a mind talk, by rule. People with one decide.
                if !self.is_minded(w)? {
                    if let Some(t) = town {
                        self.seed_hearsay(t, id, 0.02 * f.juice as f64)?;
                    }
                    if f.crime
                        && self.is_law(w)?
                        && let (Some(t), Some(culprit)) = (town, f.actor)
                    {
                        self.make_wanted(t, culprit, id)?;
                    }
                }
            }
            if let Some(t) = town {
                self.seed_hearsay(t, id, (crowd as f64 * 0.012 * f.juice as f64).min(0.4))?;
            }
            Ok(Some(id))
        }

        /// Something someone was told and now believes, at a confidence from 0 to 100.
        pub fn learn_claim(&self, knower: i64, what: &str, confidence: i32, about: Option<i64>, crime: bool, juice: i32) -> Result<i64> {
            let loc: Option<i64> = self.db.query_row("SELECT location_id FROM entities WHERE id = ?1", params![knower], |r| r.get(0)).map_err(err)?;
            let f = FactIn { kind: "claim".into(), summary: what.trim().to_string(), actor: about, victim: None, location: loc, juice, crime };
            let id = self.add_fact(&f, "private")?;
            self.believe(knower, id, "told", confidence, None)?;
            Ok(id)
        }

        /// Town reach describes public circulation. Only recorded deliveries and witnesses
        /// can supply an individual's beliefs, even when all of town is talking.
        pub fn beliefs_about(&self, knower: i64, subject: i64, n: usize) -> Result<Vec<Belief>> {
            let mut stmt = self
                .db
                .prepare_cached(
                    "SELECT f.id, f.summary, b.how, b.confidence, f.crime, f.juice, b.acted FROM beliefs b JOIN facts f ON f.id = b.fact_id
             WHERE b.entity_id = ?1 AND (f.actor_id = ?2 OR f.victim_id = ?2)
             ORDER BY f.crime DESC, f.juice DESC, b.at DESC, f.id DESC LIMIT ?3",
                )
                .map_err(err)?;
            let rows = stmt
                .query_map(params![knower, subject, n as i64], |r| {
                    Ok(Belief {
                        fact: r.get(0)?,
                        summary: r.get(1)?,
                        how: r.get(2)?,
                        confidence: r.get(3)?,
                        crime: r.get(4)?,
                        juice: r.get(5)?,
                        acted: r.get(6)?,
                    })
                })
                .map_err(err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(err)
        }

        /// A person's beliefs about the player, as lines for prompts.
        pub fn knows_lines(&self, knower: i64, player: i64, n: usize) -> Result<Vec<String>> {
            Ok(self.beliefs_about(knower, player, n)?.iter().map(belief_words).collect())
        }

        /// What a person with a mind does with the most pressing thing they know about the player
        /// that they haven't acted on yet: keep, tell (a friend), report (to the law), spread (to
        /// anyone who'll listen) or blackmail (hold it over them; they say what they want). Returns
        /// what happened, for logs. Call with the turn set.
        pub fn act_on_secret(&self, knower: i64, player: i64, action: &str) -> Result<Option<String>> {
            if !matches!(action, "keep" | "tell" | "report" | "spread" | "blackmail") {
                return Ok(None);
            }
            let Some(b) = self.beliefs_about(knower, player, 8)?.into_iter().find(|b| b.acted.is_empty() && b.how != "rumor") else {
                return Ok(None);
            };
            let loc: Option<i64> = self.db.query_row("SELECT location_id FROM entities WHERE id = ?1", params![knower], |r| r.get(0)).map_err(err)?;
            let town = self.settlement_id(loc)?;
            let acted = match action {
                "keep" => "kept",
                "tell" => "told",
                "report" => "reported",
                "spread" => "spread",
                _ => "blackmail",
            };
            self.db.execute("UPDATE beliefs SET acted = ?3 WHERE entity_id = ?1 AND fact_id = ?2", params![knower, b.fact, acted]).map_err(err)?;
            if let Some(t) = town {
                match action {
                    "tell" => self.seed_hearsay(t, b.fact, 0.04)?,
                    "spread" => self.seed_hearsay(t, b.fact, 0.08 + 0.04 * b.juice as f64)?,
                    "report" => {
                        self.seed_hearsay(t, b.fact, 0.03)?;
                        if b.crime && b.confidence >= 50 {
                            self.make_wanted(t, player, b.fact)?;
                        }
                    }
                    _ => {}
                }
            }
            Ok(Some(format!("{acted}: {}", b.summary)))
        }

        /// Lets news move: town talk grows (faster the juicier), dull talk dies out, a crime most of
        /// a town is talking about reaches the law, and once a town is talking the news travels the
        /// roads to towns further off at the setting's speed of news. Cheap; call every turn with the
        /// turn set.
        pub fn spread_news(&self) -> Result<()> {
            // One write for all of it, however many towns are talking.
            let tx = self.tx()?;
            let now = self.now()?;
            let rows: Vec<(i64, i64, f64, i64, i32, bool, Option<i64>, i64)> = {
                let mut stmt = self
                .db
                .prepare("SELECT h.location_id, h.fact_id, h.reach, h.at, f.juice, f.crime, f.actor_id, f.at FROM hearsay h JOIN facts f ON f.id = h.fact_id")
                .map_err(err)?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))
                    .map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let speed: f64 = self.meta("news_km_per_day")?.and_then(|v| v.parse().ok()).unwrap_or(NEWS_KM_PER_DAY);
            // Talk that travels: (town, fact, how far it has had time to go).
            let mut travels: Vec<(i64, i64, f64)> = Vec::new();
            let mut grow = self.db.prepare_cached("UPDATE hearsay SET reach = ?3, at = ?4 WHERE location_id = ?1 AND fact_id = ?2").map_err(err)?;
            for (town, fact, reach, at, juice, crime, actor, happened) in rows {
                let days = (now - at) as f64 / DAY as f64;
                if days < 0.04 {
                    continue;
                }
                let r = if juice <= 1 {
                    reach * 0.8f64.powf(days)
                } else {
                    let k = 0.12 * juice as f64;
                    (reach + k * reach * (1.0 - reach) * days.min(10.0)).min(0.98)
                };
                if r < 0.02 {
                    self.db.execute("DELETE FROM hearsay WHERE location_id = ?1 AND fact_id = ?2", params![town, fact]).map_err(err)?;
                    continue;
                }
                // Talk the whole town already has can't grow: rewriting it every turn changes nothing
                // and only fills the undo journal.
                if (r - reach).abs() > 1e-9 {
                    grow.execute(params![town, fact, r, now]).map_err(err)?;
                }
                if crime
                    && juice >= 3
                    && r >= 0.6
                    && let Some(who) = actor
                {
                    self.make_wanted(town, who, fact)?;
                }
                if r >= 0.3 && juice >= 2 {
                    travels.push((town, fact, (now - happened) as f64 / DAY as f64 * speed));
                }
            }
            // The roads out of each talking town are walked once, as far as its furthest news has
            // gone, instead of once per piece of news.
            let mut far: HashMap<i64, f64> = HashMap::new();
            for (town, _, km) in &travels {
                let best = far.entry(*town).or_insert(0.0);
                *best = best.max(*km);
            }
            let mut around: HashMap<i64, Vec<(i64, f64)>> = HashMap::new();
            for (town, km) in far {
                around.insert(town, self.towns_within(town, km)?);
            }
            let mut heard = self.db.prepare_cached("SELECT EXISTS (SELECT 1 FROM hearsay WHERE location_id = ?1 AND fact_id = ?2)").map_err(err)?;
            for (town, fact, km) in travels {
                for &(other, d) in around.get(&town).into_iter().flatten() {
                    if d > km {
                        continue;
                    }
                    let has: bool = heard.query_row(params![other, fact], |x| x.get(0)).map_err(err)?;
                    if !has {
                        self.seed_hearsay(other, fact, 0.04)?;
                    }
                }
            }
            tx.commit().map_err(err)?;
            Ok(())
        }

        /// Other settlements within `km` by known and unknown roads alike (news doesn't need a map),
        /// with their distance. Bounded, so a big world stays cheap.
        fn towns_within(&self, town: i64, km: f64) -> Result<Vec<(i64, f64)>> {
            if km <= 0.0 {
                return Ok(Vec::new());
            }
            #[derive(PartialEq)]
            struct Node(f64, i64);
            impl Eq for Node {}
            impl PartialOrd for Node {
                fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
                    Some(self.cmp(o))
                }
            }
            impl Ord for Node {
                fn cmp(&self, o: &Self) -> std::cmp::Ordering {
                    o.0.partial_cmp(&self.0).unwrap_or(std::cmp::Ordering::Equal)
                }
            }
            // Everything inside the town starts at distance 0.
            let mut start = vec![town];
            let mut stmt = self.db.prepare("SELECT id FROM locations WHERE parent_id = ?1").map_err(err)?;
            let mut i = 0;
            while i < start.len() && start.len() < 200 {
                let kids: Vec<i64> =
                    stmt.query_map(params![start[i]], |r| r.get(0)).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
                start.extend(kids);
                i += 1;
            }
            let mut dist: HashMap<i64, f64> = HashMap::new();
            let mut heap = BinaryHeap::new();
            for s in &start {
                dist.insert(*s, 0.0);
                heap.push(Node(0.0, *s));
            }
            let mut routes = self.db.prepare("SELECT a, b, distance_km FROM routes WHERE a = ?1 OR b = ?1").map_err(err)?;
            let mut found: HashMap<i64, f64> = HashMap::new();
            let mut visited = 0;
            while let Some(Node(d, at)) = heap.pop() {
                visited += 1;
                if visited > 400 || d > km {
                    break;
                }
                if dist.get(&at).is_some_and(|best| *best < d) {
                    continue;
                }
                if let Some(s) = self.settlement_of(at)?.map(|s| s.location_id)
                    && s != town
                {
                    found.entry(s).or_insert(d);
                }
                let next: Vec<(i64, i64, f64)> = routes
                    .query_map(params![at], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(err)?
                    .collect::<std::result::Result<_, _>>()
                    .map_err(err)?;
                for (a, b, len) in next {
                    let to = if a == at { b } else { a };
                    let nd = d + len.max(0.1);
                    if nd <= km && dist.get(&to).is_none_or(|best| nd < *best) {
                        dist.insert(to, nd);
                        heap.push(Node(nd, to));
                    }
                }
            }
            Ok(found.into_iter().collect())
        }

        /// The narrator's <rumor> for where the player is: whether the law here wants them, and what
        /// this town says about them, by how many have heard. Only when it changed since the narrator
        /// was last told. Call with the turn set.
        pub fn rumor_note(&self, loc: i64, player: i64, player_name: &str) -> Result<Option<String>> {
            let Some(town) = self.settlement_id(Some(loc))? else { return Ok(None) };
            let mut lines = Vec::new();
            {
                let mut stmt = self
                .db
                .prepare("SELECT f.summary FROM wanted w JOIN facts f ON f.id = w.fact_id WHERE w.location_id = ?1 AND w.entity_id = ?2 ORDER BY f.juice DESC LIMIT 2")
                .map_err(err)?;
                let crimes: Vec<String> =
                    stmt.query_map(params![town, player], |r| r.get(0)).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
                if !crimes.is_empty() {
                    lines.push(format!(
                        "The law here is looking for {player_name}, for this: {}",
                        crimes.iter().map(|c| c.trim_end_matches('.')).collect::<Vec<_>>().join("; ")
                    ));
                }
            }
            let mut stmt = self
            .db
            .prepare(
                "SELECT f.summary, h.reach, f.kind = 'rumor' FROM hearsay h JOIN facts f ON f.id = h.fact_id
                 WHERE h.location_id = ?1 AND (f.actor_id = ?2 OR f.victim_id = ?2 OR f.kind = 'rumor') AND h.reach >= 0.15 ORDER BY f.kind = 'rumor', f.juice DESC, h.reach DESC LIMIT 4",
            )
            .map_err(err)?;
            let talk: Vec<(String, f64, bool)> = stmt
                .query_map(params![town, player], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(err)?
                .collect::<std::result::Result<_, _>>()
                .map_err(err)?;
            for (summary, reach, rumor) in talk {
                if rumor {
                    lines.push(format!("People here are saying: {}", summary.trim_end_matches('.')));
                    continue;
                }
                let who = if reach >= 0.7 {
                    "Most people here have heard"
                } else if reach >= 0.4 {
                    "Many people here have heard"
                } else {
                    "A few people here have heard"
                };
                lines.push(format!("{who} that {}", summary.trim_end_matches('.')));
            }
            if lines.is_empty() {
                return Ok(None);
            }
            let text = format!("<rumor>\n{}\n</rumor>", lines.join("\n"));
            let key = format!("shown_rumor:{town}");
            let stamp = format!("{:x}", crate::stable_hash(&text));
            if self.meta(&key)?.as_deref() == Some(stamp.as_str()) {
                return Ok(None);
            }
            self.set_meta(&key, &stamp)?;
            Ok(Some(text))
        }

        /// Whether `attacker` already started a fight with `victim` (so killing them later is still
        /// on the one who started it, even though they were fighting back by then).
        pub fn started_fight(&self, attacker: i64, victim: i64) -> Result<bool> {
            self.db
                .query_row(
                    "SELECT COUNT(*) > 0 FROM facts WHERE kind IN ('assault', 'brawl') AND actor_id = ?1 AND victim_id = ?2",
                    params![attacker, victim],
                    |r| r.get(0),
                )
                .map_err(err)
        }

        pub fn place_name(&self, loc: Option<i64>) -> Result<String> {
            Ok(match loc {
                Some(l) => self
                    .db
                    .query_row("SELECT name FROM locations WHERE id = ?1", params![l], |r| r.get(0))
                    .optional()
                    .map_err(err)?
                    .unwrap_or_default(),
                None => String::new(),
            })
        }
    }
}

pub(crate) mod party {
    //! The player's party: companions who come along out of loyalty, hirelings who come for pay.
    //!
    //! - **Joining.** Asking someone to come along is a persuasion check against their wits, eased
    //!   by how much they trust and like the player and made harder by having a life to leave.
    //!   Hiring is money talking: a daily wage at local prices, by their skill and strength, the
    //!   first day paid up front.
    //! - **Following.** Members with the player go wherever the player goes, through doors and on
    //!   journeys. Told to wait, they stay put until told to follow again.
    //! - **Fighting.** When it comes to blows, members fight alongside the player, and foes may turn
    //!   on them instead. They can be hurt, knocked out or killed like anyone.
    //! - **Leaving.** A companion who has come to distrust, dislike or fear the player walks away.
    //!   A hireling whose wages can't be paid leaves the player's service.
    //! - At most PARTY_MAX travel with the player.

    use rusqlite::{OptionalExtension, params};

    use crate::npc::referee::{Degree, Referee};
    use crate::npc::resolve::{Body, Harm, after_hit};
    use crate::world::clock::DAY;
    use crate::world::{Result, World, err};

    pub const PARTY_MAX: usize = 5;

    #[derive(Clone, Debug)]
    pub struct Member {
        pub id: i64,
        pub name: String,
        pub role: String,
        pub status: String,
        pub wage: i64,
        pub task: String,
    }

    /// Words that say a hire is for fighting.
    const FIGHTING: [&str; 10] = ["guard", "bodyguard", "sword", "sellsword", "mercenary", "merc", "fight", "protect", "escort", "soldier"];

    pub fn for_fighting(words: &str) -> bool {
        crate::npc::words::any(words, &FIGHTING)
    }

    /// Words that name a crowd, not a person: a setup or tracker sometimes files "Fishermen" as one
    /// person, and a crowd never gets a portrait of its own beside the message box.
    const CROWDS: &[&str] = &[
        "men",
        "women",
        "fishermen",
        "guardsmen",
        "watchmen",
        "longshoremen",
        "townsfolk",
        "folk",
        "people",
        "crowd",
        "crew",
        "guards",
        "soldiers",
        "sailors",
        "patrons",
        "villagers",
        "bandits",
        "thugs",
        "merchants",
        "workers",
        "dockworkers",
        "dockhands",
        "deckhands",
        "laborers",
        "labourers",
        "porters",
        "hands",
        "children",
        "priests",
        "monks",
        "knights",
        "mercenaries",
        "pirates",
        "smugglers",
        "drinkers",
        "gamblers",
        "players",
        "travelers",
        "travellers",
        "pilgrims",
        "farmers",
        "regulars",
        "locals",
        "onlookers",
        "guests",
        "customers",
        "revelers",
        "revellers",
        "drunks",
        "beggars",
        "urchins",
        "nobles",
        "fishers",
        "fishwives",
        "traders",
        "peddlers",
        "hunters",
        "miners",
        "servants",
        "maids",
        "musicians",
    ];

    /// Whether a name is a crowd's ("Fishermen", "the dock guards"), by its last word.
    pub fn is_crowd(name: &str) -> bool {
        let s = crate::world::build::simplify(name);
        s.split(' ').next_back().is_some_and(|w| CROWDS.contains(&w))
    }

    /// Whether a name in the world is the one on a card: the same name, or one of them is the
    /// other's first name ("Mira" and "Mira Solis"). Simplified first, so case and marks don't matter.
    pub fn same_person(world_name: &str, card_name: &str) -> bool {
        let a = crate::world::build::simplify(world_name);
        let b = crate::world::build::simplify(card_name);
        if a.is_empty() || b.is_empty() {
            return false;
        }
        let first = |s: &str| s.split(' ').next().unwrap_or("").to_string();
        a == b || (b.len() >= 3 && first(&a) == b) || (a.len() >= 3 && first(&b) == a)
    }

    impl World {
        /// Of these card names, the people the world knows to be somewhere other than the player
        /// character, or dead: the portraits beside the message box dim them, so nobody three towns
        /// away is asked to answer. Someone the world hasn't met yet, or hasn't placed, isn't away.
        pub fn away_of(&self, names: &[String]) -> Result<Vec<String>> {
            let Some(p) = self.player()? else { return Ok(Vec::new()) };
            let here = self.entity_location(p)?;
            let mut stmt = self.db.prepare("SELECT name, location_id, alive FROM entities WHERE kind <> 'player'").map_err(err)?;
            let people: Vec<(String, Option<i64>, bool)> =
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
            let mut away = Vec::new();
            for name in names {
                let found: Vec<&(String, Option<i64>, bool)> = people.iter().filter(|(n, _, _)| same_person(n, name)).collect();
                // Anyone of that name alive and here (or unplaced) can answer; two people sharing a
                // first name never dim the one who's here.
                let can = found.is_empty() || found.iter().any(|(_, at, alive)| *alive && (at.is_none() || *at == here));
                if !can {
                    away.push(name.clone());
                }
            }
            Ok(away)
        }

        /// The people who matter that the player character can see right now: single people with a
        /// name of their own and a mind (npc_minds), alive and in the same place, and not hidden from
        /// them (present_names keeps the fog). For the portraits beside the message box, beside the card's
        /// characters, so an important newcomer can be asked to answer too.
        pub fn people_here(&self) -> Result<Vec<String>> {
            let Some(p) = self.player()? else { return Ok(Vec::new()) };
            let Some(here) = self.entity_location(p)? else { return Ok(Vec::new()) };
            let seen = self.present_names(here)?;
            let mut stmt = self
            .db
            .prepare("SELECT e.name FROM entities e JOIN npc_minds m ON m.entity_id = e.id WHERE e.kind = 'npc' AND e.alive = 1 AND e.location_id = ?1 ORDER BY e.id")
            .map_err(err)?;
            let minds: Vec<String> = stmt.query_map(params![here], |r| r.get(0)).map_err(err)?.filter_map(|r| r.ok()).collect();
            let mut out: Vec<String> = Vec::new();
            for n in minds {
                // A person of name ("Etta Grell", "Captain Hale"), never a role ("Dockhand") or a crowd.
                if seen.contains(&n) && !out.contains(&n) && !is_crowd(&n) && crate::world::delta::personal_name(&n) {
                    out.push(n);
                }
            }
            Ok(out)
        }

        pub fn party(&self) -> Result<Vec<Member>> {
            let mut stmt = self
            .db
            .prepare("SELECT p.entity_id, e.name, p.role, p.status, p.wage, p.task FROM party p JOIN entities e ON e.id = p.entity_id WHERE e.alive = 1 ORDER BY p.joined_at, p.entity_id")
            .map_err(err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(Member { id: r.get(0)?, name: r.get(1)?, role: r.get(2)?, status: r.get(3)?, wage: r.get(4)?, task: r.get(5)? })
                })
                .map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        pub fn member(&self, id: i64) -> Result<Option<Member>> {
            Ok(self.party()?.into_iter().find(|m| m.id == id))
        }

        /// Members traveling with the player right now (not waiting, not away).
        pub fn party_with(&self) -> Result<Vec<Member>> {
            Ok(self.party()?.into_iter().filter(|m| m.status == "with").collect())
        }

        fn feelings(&self, id: i64) -> Result<Option<(i32, i32, i32)>> {
            self.db
                .query_row("SELECT trust, affection, fear FROM npc_minds WHERE entity_id = ?1", params![id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .optional()
                .map_err(err)
        }

        fn join(&self, id: i64, role: &str, wage: i64, task: &str, player: &str) -> Result<()> {
            let now = self.now()?;
            self.db
            .execute(
                "INSERT OR REPLACE INTO party (entity_id, role, wage, paid_until, status, joined_at, task) VALUES (?1, ?2, ?3, ?4, 'with', ?5, ?6)",
                params![id, role, wage, if wage > 0 { now + DAY } else { 0 }, now, task],
            )
            .map_err(err)?;
            self.db
                .execute("UPDATE npc_minds SET activity = ?2 WHERE entity_id = ?1", params![id, format!("traveling with {player}")])
                .map_err(err)?;
            self.db.execute("UPDATE entities SET hostile = 0, aware = 1 WHERE id = ?1", params![id]).map_err(err)?;
            Ok(())
        }

        /// Asks someone to come along, for no pay.
        pub fn recruit(&self, referee: &mut Referee, key: &str, pname: &str, who: &Body, ability: f64, attitude_shift: f64) -> Result<String> {
            if self.member(who.id)?.is_some() {
                return Ok(format!("{} is already with {pname}.", who.name));
            }
            if self.party()?.len() >= PARTY_MAX {
                return Ok(format!("{pname} asks {} to come along, but already has as many people as anyone could lead.", who.name));
            }
            if who.hostile {
                return Ok(format!("{pname} asks {} to come along; they won't hear of it.", who.name));
            }
            if who.kind != "npc" {
                return Ok(format!("{pname} asks {} to come along, but that's not something they'll do for the asking.", who.name));
            }
            let feelings = self.feelings(who.id)?;
            // Nobody drops their own life for a stranger; trust and warmth make it easier.
            let (t, a, f) = feelings.unwrap_or((0, 0, 0));
            let difficulty = who.shrewd() + attitude_shift + if feelings.is_some() { 2.0 } else { 4.0 } - 0.4 * (t + a) as f64 + 0.3 * f as f64;
            let c = self.check_once(referee, key, ability, difficulty)?;
            let line = match c.degree {
                Degree::CriticalSuccess => format!("{pname} asks {} to come along: they agree gladly.", who.name),
                Degree::Success => format!("{pname} asks {} to come along: they agree.", who.name),
                Degree::Partial => format!("{pname} asks {} to come along: they agree, with misgivings.", who.name),
                Degree::Failure => format!("{pname} asks {} to come along: they decline.", who.name),
                Degree::CriticalFailure => format!("{pname} asks {} to come along: they refuse, and think less of {pname} for asking.", who.name),
            };
            if c.degree.succeeded() {
                self.join(who.id, "companion", 0, "", pname)?;
            } else if c.degree == Degree::CriticalFailure && feelings.is_some() {
                self.db.execute("UPDATE npc_minds SET trust = MAX(-10, trust - 1) WHERE entity_id = ?1", params![who.id]).map_err(err)?;
            }
            Ok(line)
        }

        /// Takes someone on for pay to travel with the player (a guard, a guide, a porter).
        pub fn hire_member(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, who: &Body, here: i64, task: &str) -> Result<String> {
            if let Some(m) = self.member(who.id)?
                && m.role == "hireling"
            {
                return Ok(format!("{} already works for {pname}.", who.name));
            }
            if self.member(who.id)?.is_none() && self.party()?.len() >= PARTY_MAX {
                return Ok(format!("{pname} wants to hire {}, but already has as many people as anyone could lead.", who.name));
            }
            if who.hostile || who.kind == "creature" {
                return Ok(format!("{pname} tries to hire {}; that's not going to happen.", who.name));
            }
            let fighting = for_fighting(task);
            let wage = self.haggled(who.id, self.wage_of(here, who.id, if fighting { "melee" } else { "" }, fighting)?, true)?;
            let purse = self.purse(pid)?;
            let have = self.balance(purse)?;
            if have < wage {
                return Ok(format!("{} would want {} a day, and {pname} only has {}.", who.name, self.money(wage)?, self.money(have)?));
            }
            if let Some((t, _, _)) = self.feelings(who.id)? {
                if t <= -4 {
                    return Ok(format!("{pname} offers {} work at {} a day; they won't work for {pname} at any price.", who.name, self.money(wage)?));
                }
                // Money talks, louder to the greedy, softer to those with a life to leave.
                let difficulty = who.shrewd() - 3.0 - (self.greed(who.id)? - 50.0) / 25.0 - 0.3 * t as f64;
                let c = self.check_once(referee, key, 6.0, difficulty)?;
                if !c.degree.succeeded() {
                    return Ok(format!("{pname} offers {} work at {} a day; they turn it down.", who.name, self.money(wage)?));
                }
            }
            let till = self.purse(who.id)?;
            self.transfer(purse, till, wage, "a day's wages")?;
            self.join(who.id, "hireling", wage, task.trim(), pname)?;
            let what = if task.trim().is_empty() { String::new() } else { format!(" ({})", task.trim()) };
            Ok(format!("{pname} hires {}{what} for {} a day, paying the first day now.", who.name, self.money(wage)?))
        }

        /// Lets a member go. They stay where they are.
        pub fn dismiss_member(&self, pname: &str, id: i64) -> Result<Option<String>> {
            let Some(m) = self.member(id)? else { return Ok(None) };
            self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![id]).map_err(err)?;
            self.db.execute("UPDATE npc_minds SET activity = '' WHERE entity_id = ?1", params![id]).map_err(err)?;
            Ok(Some(if m.role == "hireling" {
                format!("{pname} lets {} go from their service.", m.name)
            } else {
                format!("{pname} and {} part ways.", m.name)
            }))
        }

        /// Tells a member to wait here or to follow again.
        pub fn order_member(&self, pname: &str, id: i64, words: &str) -> Result<Option<String>> {
            let Some(m) = self.member(id)? else { return Ok(None) };
            if m.status == "away" {
                return Ok(Some(format!("{} is away and can't hear {pname}.", m.name)));
            }
            const STAY: [&str; 6] = ["wait", "stay", "remain", "hold", "keep watch", "guard this"];
            const FOLLOW: [&str; 6] = ["follow", "come", "with me", "let's go", "lets go", "keep up"];
            // "Stay close to me" and "stay with me" ask them along, not to stay behind.
            const CLOSE: [&str; 16] = [
                "stay close",
                "stay with me",
                "stay with us",
                "stay near me",
                "stay beside me",
                "stay behind me",
                "stay by my side",
                "stay at my side",
                "stay by me",
                "stay together",
                "stick together",
                "stick close",
                "stick with me",
                "keep close",
                "hold my hand",
                "hold on to me",
            ];
            let mut said = words.split([',', '.', ';', '!', '?']).map(crate::npc::words::normalize).collect::<Vec<_>>().join(",");
            for c in CLOSE {
                said = said.replace(&format!(" {c} "), " follow ");
            }
            // Told not to do one is told to do the other, clause by clause: "don't wait, come on".
            let clauses: Vec<&str> = said.split(',').collect();
            let told = |cues: &[&str]| clauses.iter().any(|c| crate::npc::words::affirms(c, cues));
            let refused = |cues: &[&str]| clauses.iter().any(|c| crate::npc::words::any(c, cues) && !crate::npc::words::affirms(c, cues));
            let stay = told(&STAY) || (refused(&FOLLOW) && !told(&FOLLOW));
            let follow = told(&FOLLOW) || refused(&STAY);
            if stay {
                self.db.execute("UPDATE party SET status = 'waiting' WHERE entity_id = ?1", params![id]).map_err(err)?;
                return Ok(Some(format!("{} stays here, as {pname} asked.", m.name)));
            }
            if follow {
                self.db.execute("UPDATE party SET status = 'with' WHERE entity_id = ?1", params![id]).map_err(err)?;
                return Ok(Some(format!("{} comes along with {pname}.", m.name)));
            }
            Ok(None)
        }

        /// Members traveling with the player go where the player is. Call after anything that
        /// moves the player.
        pub fn bring_party(&self, pid: i64) -> Result<()> {
            let Some(here) = self.entity_location(pid)? else { return Ok(()) };
            for m in self.party_with()? {
                // Someone knocked senseless or dying doesn't walk anywhere.
                let health: i32 = self.db.query_row("SELECT health FROM entities WHERE id = ?1", params![m.id], |r| r.get(0)).map_err(err)?;
                if health > 5 {
                    self.move_entity(m.id, here)?;
                }
            }
            Ok(())
        }

        /// Wages fall due and loyalty is tested. Lines for anything the player would notice.
        pub fn party_upkeep(&self, pid: i64, pname: &str) -> Result<Vec<String>> {
            let now = self.now()?;
            let mut lines = Vec::new();
            self.db.execute("DELETE FROM party WHERE entity_id IN (SELECT id FROM entities WHERE alive = 0)", []).map_err(err)?;
            let purse = self.purse(pid)?;
            for m in self.party()? {
                if m.role == "hireling" && m.wage > 0 && m.status != "away" {
                    let mut paid: i64 =
                        self.db.query_row("SELECT paid_until FROM party WHERE entity_id = ?1", params![m.id], |r| r.get(0)).map_err(err)?;
                    let mut left = false;
                    let mut days = 0;
                    while paid <= now && days < 60 {
                        days += 1;
                        if self.balance(purse)? >= m.wage {
                            let till = self.purse(m.id)?;
                            self.transfer(purse, till, m.wage, "a day's wages")?;
                            paid += DAY;
                        } else {
                            left = true;
                            break;
                        }
                    }
                    if left {
                        self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![m.id]).map_err(err)?;
                        self.db
                            .execute("UPDATE npc_minds SET activity = '', trust = MAX(-10, trust - 2) WHERE entity_id = ?1", params![m.id])
                            .map_err(err)?;
                        lines.push(format!("{pname} can't pay {} what they're owed, and {} leaves {pname}'s service.", m.name, m.name));
                        continue;
                    }
                    self.db.execute("UPDATE party SET paid_until = ?2 WHERE entity_id = ?1", params![m.id, paid]).map_err(err)?;
                    if days > 0 {
                        lines.push(format!("{pname} pays {} {} in wages.", m.name, self.money(m.wage * days)?));
                    }
                }
                if let Some((t, a, f)) = self.feelings(m.id)? {
                    let (limit_t, limit_a) = if m.role == "hireling" { (-6, -8) } else { (-4, -6) };
                    if t <= limit_t || a <= limit_a || f >= 8 {
                        self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![m.id]).map_err(err)?;
                        self.db.execute("UPDATE npc_minds SET activity = '' WHERE entity_id = ?1", params![m.id]).map_err(err)?;
                        let why = if f >= 8 {
                            "too afraid of them to stay"
                        } else if t <= limit_t {
                            "no longer trusting them"
                        } else {
                            "having had enough of them"
                        };
                        lines.push(format!("{} leaves {pname}, {why}.", m.name));
                    }
                }
            }
            Ok(lines)
        }

        /// When it comes to blows: every member here who can fight attacks a foe (the one the
        /// player went for, if they're still standing). Lines for the outcome.
        pub fn party_fights(&self, referee: &mut Referee, pid: i64, pname: &str, focus: Option<i64>, here: i64) -> Result<Vec<String>> {
            let mut lines = Vec::new();
            let present = self.others_here(here, pid)?;
            let others: Vec<i64> = present.iter().map(|b| b.id).collect();
            let foes: Vec<Body> = present.into_iter().filter(|b| b.hostile && b.aware).collect();
            if foes.is_empty() {
                return Ok(lines);
            }
            for m in self.party_with()? {
                let me = self.body(m.id)?;
                if me.health <= 5 || self.entity_location(m.id)? != Some(here) {
                    continue;
                }
                let alive: Vec<Body> = foes.iter().filter_map(|f| self.body(f.id).ok()).filter(|f| f.health > 0 && f.hostile).collect();
                let Some(target) = focus.and_then(|t| alive.iter().find(|f| f.id == t)).or_else(|| alive.first()).cloned() else { break };
                let e = referee.exchange(&self.fighter(&me, 0)?, &self.fighter(&target, 0)?);
                self.exert(m.id, 6)?;
                let them = self.harm(&target, e.harm_to_defender, true)?;
                let us = self.harm(&me, e.harm_to_attacker, true)?;
                let mut line = format!("{} fights alongside {pname}, going for {}", m.name, target.name);
                line += match e.check.degree {
                    Degree::CriticalSuccess | Degree::Success => ": a clean hit.",
                    Degree::Partial => ": both land blows.",
                    _ => ": the blow is turned aside.",
                };
                match them {
                    Harm::Dead => line += &format!(" {} is dead.", target.name),
                    Harm::Hurt => line += &format!(" {} is now {}.", target.name, after_hit(self.body(target.id)?.health)),
                    _ => {}
                }
                match us {
                    Harm::Dead => line += &format!(" {} is killed.", m.name),
                    Harm::Hurt => line += &format!(" {} is hurt, now {}.", m.name, after_hit(self.body(m.id)?.health)),
                    _ => {}
                }
                lines.push(line);
                if them == Harm::Dead {
                    // The kill is on whoever made it, seen by everyone here.
                    let place = self.place_name(Some(here))?;
                    let started = !target.hostile;
                    let f = crate::npc::knowledge::FactIn {
                        kind: if started { "killing".into() } else { "deed".into() },
                        summary: format!("{} killed {} at {place}, fighting beside {pname}.", m.name, target.name),
                        actor: Some(m.id),
                        victim: Some(target.id),
                        location: Some(here),
                        juice: 2,
                        crime: started,
                    };
                    self.witnessed(&f, &others)?;
                }
            }
            Ok(lines)
        }

        /// Who a foe swings at: the player, or one of the members fighting beside them. Kept per
        /// turn, so a reroll of the prose keeps it.
        pub fn foe_target(&self, referee: &mut Referee, foe: i64, pid: i64, here: i64) -> Result<i64> {
            let mut standing = Vec::new();
            for m in self.party_with()? {
                if self.entity_location(m.id)? == Some(here) && self.body(m.id)?.health > 5 {
                    standing.push(m.id);
                }
            }
            if standing.is_empty() || self.happens_once(referee, &format!("foe:{foe}:player"), 1.0 / (standing.len() as f64 + 1.0))? {
                return Ok(pid);
            }
            Ok(standing[(foe.rem_euclid(standing.len() as i64)) as usize])
        }

        /// One line on someone's standing with the player, for the narrator and the Performer.
        pub fn standing_line(&self, id: i64, player: &str) -> Result<Option<String>> {
            if let Some(m) = self.member(id)? {
                let what = match (m.role.as_str(), m.status.as_str()) {
                    ("hireling", _) if !m.task.is_empty() => format!("Works for {player} for pay, as {}", m.task),
                    ("hireling", _) => format!("Works for {player} for pay"),
                    _ => format!("Travels with {player} as a companion"),
                };
                let status = match m.status.as_str() {
                    "waiting" => format!(", waiting where {player} left them"),
                    "away" => match self.captor_of(id)? {
                        Some(by) => format!(", held captive by {}", self.body_name(by).unwrap_or_else(|_| "someone".into())),
                        None => ", away on an errand".to_string(),
                    },
                    _ => String::new(),
                };
                return Ok(Some(format!("{what}{status}.")));
            }
            if let Some(line) = self.staff_line(id, player)? {
                return Ok(Some(line));
            }
            self.errand_line(id, player)
        }
    }
}

// endregion

// region: Health and abilities

pub(crate) mod body {
    //! Bodies: wounds heal and strength comes back with time and rest; exertion wears people down.
    //!
    //! Health and stamina are hidden numbers (0 to 100); the narrator gets words. Rust heals every
    //! living body whenever time passes (`World::advance`), at rates set by how bad the wound is:
    //! bruises fade in a day, a real wound takes days, a bad one heals only slowly unless it's been
    //! tended, and someone barely standing doesn't recover at all on their own. Getting hurt again
    //! undoes the tending. The player recovers faster resting and fastest asleep. Stamina drains
    //! with fighting, running, climbing and travel and comes back with rest; worn out, everyone does
    //! worse at everything.

    use rusqlite::params;

    use crate::world::clock::{DAY, HOUR};
    use crate::world::{Result, World, err};

    /// Beyond this, time heals everything that's still alive (a New Life years later).
    const FULL_RECOVERY: i64 = 60 * DAY;

    /// Health regained per hour, by how hurt someone is and whether the wound was tended.
    fn heal_rate(health: i32, tended: bool) -> f64 {
        match health {
            70.. => 1.0,
            45..=69 => 0.5,
            20..=44 if tended => 0.35,
            20..=44 => 0.08,
            _ if tended => 0.2,
            _ => 0.0,
        }
    }

    /// How the player is resting: "sleep", "rest" or "" (up and about).
    fn rest_rates(resting: &str) -> (f64, f64) {
        match resting {
            "sleep" => (2.0, 25.0),
            "rest" => (1.5, 15.0),
            _ => (1.0, 4.0),
        }
    }

    /// The word for how worn out someone is, when it shows.
    pub fn fatigue(stamina: i32) -> Option<&'static str> {
        match stamina {
            70.. => None,
            40..=69 => Some("a little tired"),
            15..=39 => Some("tired"),
            1..=14 => Some("exhausted"),
            _ => Some("spent"),
        }
    }

    /// How much worse someone does at everything when worn out (subtracted from their ability).
    pub fn fatigue_penalty(stamina: i32) -> f64 {
        match stamina {
            40.. => 0.0,
            15..=39 => 1.5,
            _ => 3.0,
        }
    }

    /// Stamina spent per hour of travel by each way of getting about. Being up and about gives back
    /// 4 an hour, so a full day on foot (8 hours) leaves a traveler a little tired, a forced march
    /// tired, riding about even, and a cart or a ship rested.
    pub fn travel_exertion(method: &str) -> i32 {
        match method {
            "walk" => 9,
            "ride" => 4,
            _ => 2,
        }
    }

    impl World {
        /// Time passing for every living body. Called by `advance`.
        pub fn recover(&self, minutes: i64) -> Result<()> {
            if minutes <= 0 {
                return Ok(());
            }
            // Poison, sickness, hunger and the rest run on the same clock.
            self.tick_effects(minutes)?;
            let resting = self.meta("resting")?.unwrap_or_default();
            let rows: Vec<(i64, String, i32, i32, bool, f64, f64)> = {
                let mut stmt = self
                .db
                .prepare("SELECT id, kind, health, stamina, tended, heal_carry, rest_carry FROM entities WHERE alive = 1 AND (health < 100 OR stamina < 100)")
                .map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            // Prepared once: writing its journal triggers out again for every body took most of the time.
            let mut write = self
            .db
            .prepare_cached("UPDATE entities SET health = ?2, stamina = ?3, heal_carry = ?4, rest_carry = ?5, tended = CASE WHEN ?2 >= 70 THEN 0 ELSE tended END WHERE id = ?1")
            .map_err(err)?;
            for (id, kind, health, stamina, tended, carry_h, carry_s) in rows {
                if minutes >= FULL_RECOVERY {
                    self.db
                        .execute(
                            "UPDATE entities SET health = 100, stamina = 100, tended = 0, heal_carry = 0, rest_carry = 0 WHERE id = ?1",
                            params![id],
                        )
                        .map_err(err)?;
                    continue;
                }
                let (heal_mult, stamina_rate) = if kind == "player" { rest_rates(&resting) } else { (1.2, 6.0) };
                let (mut h, mut s) = (health as f64 + carry_h, stamina as f64 + carry_s);
                let mut left = minutes as f64 / HOUR as f64;
                // In steps, so someone healing out of a bad wound speeds up as they go.
                while left > 1e-9 && h < 100.0 {
                    let step = left.min(6.0);
                    h = (h + heal_rate(h.floor() as i32, tended) * heal_mult * step).min(100.0);
                    left -= step;
                }
                s = (s + stamina_rate * minutes as f64 / HOUR as f64).min(100.0);
                let (nh, ns) = (h.floor() as i32, s.floor() as i32);
                let (ch, cs) = (if nh >= 100 { 0.0 } else { h - nh as f64 }, if ns >= 100 { 0.0 } else { s - ns as f64 });
                // Nothing moved (someone too hurt to heal on their own, already rested): no write,
                // so the undo journal doesn't fill with rows that change nothing.
                let same = nh.max(health) == health
                    && ns.max(stamina) == stamina
                    && (ch - carry_h).abs() < 1e-9
                    && (cs - carry_s).abs() < 1e-9
                    && !(tended && nh >= 70);
                if same {
                    continue;
                }
                write.execute(params![id, nh.max(health), ns.max(stamina), ch, cs]).map_err(err)?;
            }
            Ok(())
        }

        /// Spends someone's stamina.
        pub fn exert(&self, id: i64, amount: i32) -> Result<()> {
            if amount > 0 {
                self.db.execute("UPDATE entities SET stamina = MAX(0, stamina - ?2) WHERE id = ?1", params![id, amount]).map_err(err)?;
            }
            Ok(())
        }

        /// Wounds cleaned and bound: they heal at the proper rate now.
        pub fn tend(&self, id: i64, bonus: i32) -> Result<()> {
            self.db
                .execute("UPDATE entities SET tended = 1, health = MIN(100, health + ?2) WHERE id = ?1", params![id, bonus.max(0)])
                .map_err(err)?;
            Ok(())
        }

        /// How the player is resting from now on: "sleep", "rest" or "" (up and about).
        pub fn set_resting(&self, how: &str) -> Result<()> {
            if self.meta("resting")?.unwrap_or_default() != how {
                self.set_meta("resting", how)?;
            }
            Ok(())
        }
    }

    /// How long a rest lasts from the player's words: a number or a word ("two hours", "a few
    /// minutes"), or the default for the kind of rest.
    pub fn rest_minutes(words: &str, sleep: bool, now: i64) -> i64 {
        if sleep {
            // A sleep given a length is that long ("a nap for an hour", "I sleep for two hours"),
            // unless the words also name the night or the morning, which is a night's sleep.
            let lower = words.to_lowercase();
            let till_morning = crate::npc::words::any(&lower, &["morning", "dawn", "sunrise", "first light", "daybreak", "night"]);
            if let Some(m) = slept_for(&lower).filter(|_| !till_morning) {
                return m.clamp(5, 12 * HOUR);
            }
            return night_minutes(words, now);
        }
        let t = crate::world::amounts::tokens(words);
        if let Some(l) = (0..t.len()).find_map(|i| crate::world::amounts::length(&t, i, &hours_or_minutes)) {
            return (l.minutes.round() as i64).clamp(5, 12 * HOUR);
        }
        until(&t, now).unwrap_or(HOUR)
    }

    fn hours_or_minutes(w: &str) -> Option<i64> {
        match w {
            "hour" | "hours" | "hr" | "hrs" => Some(HOUR),
            "minute" | "minutes" | "min" | "mins" => Some(1),
            _ => None,
        }
    }

    /// Minutes until the part of the day the words wait for: "until nightfall", "till dawn". Only
    /// what's said to be waited for counts, so "until the guard who came at dawn leaves" is no time.
    fn until(t: &[String], now: i64) -> Option<i64> {
        let at = |i: usize| t.get(i).map_or("", String::as_str);
        let hour = |i: usize| -> Option<i64> {
            Some(match at(i) {
                "dawn" | "daybreak" | "sunrise" | "sunup" => 6,
                "first" if at(i + 1) == "light" => 6,
                "morning" | "daylight" | "tomorrow" => 7,
                "noon" | "midday" => 12,
                "afternoon" => 14,
                "evening" | "dusk" | "sunset" | "sundown" => 19,
                "dark" | "nightfall" | "night" | "darkness" => 20,
                "midnight" => 24,
                _ => return None,
            })
        };
        // "Until it gets dark", "until the next morning", "for nightfall".
        let i = (0..t.len()).find_map(|i| {
            let far = match at(i) {
                "until" | "till" | "til" => 3,
                "for" if !matches!(at(i + 1), "a" | "the") || !matches!(at(i + 2), "night" | "morning" | "evening" | "afternoon") => 1,
                _ => return None,
            };
            (i + 1..=i + far)
                .take_while(|j| matches!(at(*j), "the" | "it" | "is" | "s" | "gets" | "next") || hour(*j).is_some())
                .find(|j| hour(*j).is_some())
        })?;
        // "The morning bell" is a bell. A time of day ends there, or the sentence goes on from it.
        let after = at(i + if at(i) == "first" { 2 } else { 1 });
        if !matches!(
            after,
            "" | "and"
                | "to"
                | "then"
                | "before"
                | "with"
                | "by"
                | "in"
                | "at"
                | "here"
                | "for"
                | "so"
                | "comes"
                | "falls"
                | "breaks"
                | "when"
                | "on"
                | "under"
                | "inside"
                | "outside"
                | "beside"
                | "near"
        ) {
            return None;
        }
        let left = (hour(i)? * HOUR - now.rem_euclid(DAY)).rem_euclid(DAY);
        Some(if left == 0 { DAY } else { left })
    }

    /// How long a wait lasts, when the words say: a length of time, up to a week, or until a part of
    /// the day. A wait that names neither lets the story carry on, and passes no time of its own.
    pub fn wait_minutes(words: &str, now: i64) -> Option<i64> {
        let t = crate::world::amounts::tokens(words);
        let unit = |w: &str| {
            hours_or_minutes(w).or(match w {
                "day" | "days" => Some(DAY),
                "night" | "nights" => Some(DAY),
                "week" | "weeks" => Some(7 * DAY),
                _ => None,
            })
        };
        let said = (0..t.len()).find_map(|i| crate::world::amounts::length(&t, i, &unit).filter(|l| l.counted || hours_or_minutes(&t[i]).is_some()));
        said.map(|l| (l.minutes.round() as i64).clamp(5, 7 * DAY)).or_else(|| until(&t, now))
    }

    /// A night's sleep from now, whatever length was said: until the morning the words ask for.
    pub fn night_minutes(words: &str, now: i64) -> i64 {
        // Until morning: the next 07:00 that's at least four hours away, or a night's worth of
        // sleep for someone turning in at dawn. Asked for until morning, it's morning, however
        // early they turned in, even from midday after a night's work (playtest 3 slept a flat
        // 8 hours there and woke at 20:00 while the story had them waking at dawn); only someone
        // turning in just after dawn gets a night's worth instead of a whole day.
        let today = now - now.rem_euclid(DAY);
        let mut wake = today + 7 * HOUR;
        while wake - now < 4 * HOUR {
            wake += DAY;
        }
        let morning = crate::npc::words::any(words, &["morning", "dawn", "sunrise", "first light", "daybreak"]);
        if wake - now > 12 * HOUR && !(morning && wake - now <= 20 * HOUR) { 8 * HOUR } else { wake - now }
    }

    /// A length of sleep said in so many words: "for two hours", "for an hour", "a three hour nap",
    /// "20 minutes of sleep". Only a number said with it counts, so a story's "at this late hour"
    /// or "an hour before dawn" is no length.
    pub fn slept_for(lower: &str) -> Option<i64> {
        let t = crate::world::amounts::tokens(lower);
        for i in 0..t.len() {
            let Some(l) = crate::world::amounts::length(&t, i, &hours_or_minutes).filter(|l| l.counted) else { continue };
            // Said as how long the sleep is: "for ..." before it, or the sleep named right after it.
            let mut start = l.start;
            while start >= 1 && matches!(t[start - 1].as_str(), "about" | "around" | "roughly" | "nearly" | "almost" | "just" | "only" | "maybe") {
                start -= 1;
            }
            let lasting =
                (start >= 1 && t[start - 1] == "for") || (start >= 3 && t[start - 3..start] == ["for", "the", "next"]) || t[l.start] == "another";
            let sleepy = |k: usize| t.get(k).is_some_and(|w| matches!(w.as_str(), "nap" | "sleep" | "doze" | "kip" | "rest" | "shut"));
            let named = sleepy(l.end) || (matches!(t.get(l.end).map(String::as_str), Some("s" | "of")) && sleepy(l.end + 1));
            if lasting || named {
                return Some(l.minutes.round() as i64);
            }
        }
        None
    }
}

pub(crate) mod captives {
    //! Captives: someone caught on an errand for the player (world.rs) isn't always beaten and sent
    //! home. When there's someone there to hold them, they're kept, and word of it reaches the player.
    //!
    //! - **Getting them out** is the player's to work out: talk or scare whoever holds them into it,
    //!   beat them, or slip in and free the captive unseen. Rust decides whether it works; a captive
    //!   with nobody left standing over them is simply free.
    //! - **Left there,** they may get away on their own in time. Nobody stays a captive forever because
    //!   the player forgot them, and nobody forgets who came.

    use rusqlite::{OptionalExtension, params};

    use crate::npc::referee::Referee;
    use crate::npc::resolve::Body;
    use crate::npc::words;
    use crate::world::clock::{self, DAY};
    use crate::world::{Result, World, err};

    /// What a player says or does to get someone out.
    const RELEASE: [&str; 13] = [
        "release",
        "free",
        "let go",
        "let them go",
        "let him go",
        "let her go",
        "hand over",
        "give back",
        "ransom",
        "untie",
        "unlock",
        "rescue",
        "cut loose",
    ];

    /// Whether these words are about letting `name` go: said of them, or of nobody else in particular.
    fn asks_release(said: &str, name: &str) -> bool {
        // "Let Bram go", "hand Bram over": the name splits the phrase.
        words::affirms(said, &RELEASE)
            || (crate::npc::minds::mentioned(said, name)
                && words::affirms(said, &["let", "set", "hand", "give", "turn", "cut"])
                && words::any(said, &["go", "loose", "over", "back"]))
    }

    impl World {
        /// Who could hold a captive caught at `place`: whoever they were sent after when that's who
        /// caught them, else the strongest person there who means the player's side harm. Beasts
        /// keep nobody.
        pub(in crate::narration) fn captor_for(&self, agent: i64, place: i64, target: Option<i64>) -> Result<Option<(i64, i64)>> {
            self.db
            .query_row(
                "SELECT id, location_id FROM entities WHERE alive = 1 AND health > 5 AND id <> ?1 AND kind IN ('npc', 'group') AND location_id IS NOT NULL
                 AND location_id IS NOT (SELECT location_id FROM entities WHERE kind = 'player' LIMIT 1)
                 AND id NOT IN (SELECT entity_id FROM party)
                 AND (id = ?3 OR (location_id = ?2 AND hostile = 1)) ORDER BY id IS NOT ?3, tier DESC, id LIMIT 1",
                params![agent, place, target],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)
        }

        /// Marks someone as held by `by`. The errand's own row says since when.
        pub(in crate::narration) fn hold_captive(&self, agent: i64, (by, at): (i64, i64)) -> Result<String> {
            let name = self.body_name(by)?;
            self.set_meta(&format!("held:{agent}"), &by.to_string())?;
            self.db.execute("UPDATE entities SET location_id = ?2 WHERE id = ?1", params![agent, at]).map_err(err)?;
            self.db
                .execute("UPDATE npc_minds SET activity = ?2 WHERE entity_id = ?1", params![agent, format!("held captive by {name}")])
                .map_err(err)?;
            Ok(name)
        }

        /// Who holds them, when they're held.
        pub(in crate::narration) fn captor_of(&self, agent: i64) -> Result<Option<i64>> {
            let held: bool = self
                .db
                .query_row("SELECT EXISTS(SELECT 1 FROM errands WHERE agent_id = ?1 AND status = 'held')", params![agent], |r| r.get(0))
                .map_err(err)?;
            Ok(if held { Some(self.meta(&format!("held:{agent}"))?.and_then(|v| v.parse().ok()).unwrap_or(0)) } else { None })
        }

        /// Everyone held somewhere, as (errand, who).
        fn captives(&self) -> Result<Vec<(i64, i64)>> {
            let mut stmt = self.db.prepare_cached("SELECT id, agent_id FROM errands WHERE status = 'held' ORDER BY id").map_err(err)?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// Whether the player has had word that this one is held.
        pub(in crate::narration) fn captivity_known(&self, agent: i64) -> Result<bool> {
            self.db
                .query_row("SELECT EXISTS(SELECT 1 FROM errands WHERE agent_id = ?1 AND status = 'held' AND overdue_told = 1)", params![agent], |r| {
                    r.get(0)
                })
                .map_err(err)
        }

        /// Whoever holds them is right there and on their feet.
        fn guarded(&self, by: i64, here: i64) -> Result<bool> {
            self.db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM entities WHERE id = ?1 AND alive = 1 AND health > 5 AND location_id = ?2)",
                    params![by, here],
                    |r| r.get(0),
                )
                .map_err(err)
        }

        /// A captive is out. They go with the player again if they traveled together.
        fn set_free(&self, errand: i64, agent: i64, told: bool) -> Result<()> {
            self.db
                .execute(
                    "UPDATE errands SET status = 'back', report = ?2, told = ?3, overdue_told = 1 WHERE id = ?1",
                    params![errand, "was caught and held, and got away", told],
                )
                .map_err(err)?;
            self.db.execute("UPDATE party SET status = 'with' WHERE entity_id = ?1", params![agent]).map_err(err)?;
            self.db.execute("UPDATE npc_minds SET activity = 'just out of captivity' WHERE entity_id = ?1", params![agent]).map_err(err)?;
            Ok(())
        }

        /// The player got them out: they're free, and they remember who came.
        fn rescued(&self, errand: i64, agent: i64, pname: &str) -> Result<String> {
            self.set_free(errand, agent, true)?;
            self.learn("entity", agent, "known")?;
            if self.is_minded(agent)? {
                let (trust, affection): (i32, i32) = self
                    .db
                    .query_row("SELECT trust, affection FROM npc_minds WHERE entity_id = ?1", params![agent], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(err)?;
                self.db
                    .execute(
                        "UPDATE npc_minds SET trust = MIN(10, trust + ?2), affection = MIN(10, affection + ?3) WHERE entity_id = ?1",
                        params![agent, crate::npc::minds::allowed_shift(trust, 2), crate::npc::minds::allowed_shift(affection, 2)],
                    )
                    .map_err(err)?;
                self.db
                    .execute(
                        "INSERT INTO npc_memories (entity_id, at, text) VALUES (?1, ?2, ?3)",
                        params![agent, self.now()?, format!("{pname} came and got them out when they were held captive.")],
                    )
                    .map_err(err)?;
            }
            Ok(format!("{} is free, and knows it was {pname} who came.", self.body_name(agent)?))
        }

        /// Captives here with nobody left to hold them are free.
        pub(in crate::narration) fn free_unguarded(&self, here: i64, pname: &str) -> Result<Vec<String>> {
            let mut lines = Vec::new();
            for (errand, agent) in self.captives()? {
                let by = self.captor_of(agent)?.unwrap_or(0);
                if self.entity_location(agent)? == Some(here) && self.body(agent)?.health > 0 && !self.guarded(by, here)? {
                    lines.push(self.rescued(errand, agent, pname)?);
                }
            }
            Ok(lines)
        }

        /// A captor here was just talked or scared into something. If that was letting a captive go,
        /// they do.
        pub(in crate::narration) fn released_by(&self, captor: i64, said: &str, pname: &str) -> Result<Vec<String>> {
            let mut lines = Vec::new();
            for (errand, agent) in self.captives()? {
                if self.captor_of(agent)? == Some(captor)
                    && self.entity_location(agent)? == self.entity_location(captor)?
                    && asks_release(said, &self.body_name(agent)?)
                {
                    lines.push(self.rescued(errand, agent, pname)?);
                }
            }
            Ok(lines)
        }

        /// Something the player does with a captive in front of them. Getting them loose under their
        /// captor's nose takes not being noticed, which is far harder once the captor knows the
        /// player is there; sending or ordering a captive off is the same attempt. None when
        /// they aren't one, or were only spoken to.
        pub(in crate::narration) fn with_captive(
            &self,
            referee: &mut Referee,
            key: &str,
            me: &Body,
            stealth: f64,
            b: &Body,
            kind: &str,
            how: &str,
        ) -> Result<Option<String>> {
            let going = matches!(kind, "order" | "recruit" | "hire" | "send");
            if !going && !matches!(kind, "force" | "pick" | "take" | "use" | "other") {
                return Ok(None);
            }
            let Some(by) = self.captor_of(b.id)? else { return Ok(None) };
            if !going && !words::any(how, &RELEASE) {
                return Ok(None);
            }
            let Some((errand, _)) = self.captives()?.into_iter().find(|(_, a)| *a == b.id) else { return Ok(None) };
            if !self.guarded(by, self.entity_location(b.id)?.unwrap_or(-1))? {
                return Ok(Some(self.rescued(errand, b.id, &me.name)?));
            }
            let captor = self.body(by)?;
            let trying = format!("{} tries to get {} away", me.name, b.name);
            let watched = if captor.aware { 5.0 } else { 0.0 };
            if self.check_once(referee, key, stealth, captor.sharp() + watched)?.degree.succeeded() {
                return Ok(Some(format!("{trying}: {} doesn't notice. {}", captor.name, self.rescued(errand, b.id, &me.name)?)));
            }
            self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![by]).map_err(err)?;
            Ok(Some(format!("{trying}: {} notices and puts a stop to it.", captor.name)))
        }

        /// Time passes for everyone held: after a few days they may slip away on their own, and one
        /// who died there is lost. Call with the turn set.
        pub(in crate::narration) fn captivity_goes_on(&self, referee: &mut Referee) -> Result<()> {
            let now = self.now()?;
            for (errand, agent) in self.captives()? {
                if self.body(agent)?.health <= 0 {
                    self.db.execute("UPDATE errands SET status = 'lost', overdue_told = 1 WHERE id = ?1", params![errand]).map_err(err)?;
                    self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![agent]).map_err(err)?;
                    continue;
                }
                let (due, home): (i64, Option<i64>) = self
                    .db
                    .query_row("SELECT due_at, return_to FROM errands WHERE id = ?1", params![errand], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(err)?;
                // Each day held past the third is one more chance, counted once however time went by.
                let days = (now - due).div_euclid(DAY) - 3;
                let key = format!("held_days:{errand}");
                let tried = self.meta(&key)?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
                let player_at = self.player()?.map(|p| self.entity_location(p)).transpose()?.flatten();
                if days <= tried || self.entity_location(agent)? == player_at {
                    continue;
                }
                self.set_meta(&key, &days.to_string())?;
                if self.happens_once(referee, &key, 1.0 - 0.85f64.powi((days - tried).min(60) as i32))? {
                    self.set_free(errand, agent, false)?;
                    let to = if self.member(agent)?.is_some() { player_at } else { home };
                    if let Some(to) = to {
                        self.move_entity(agent, to)?;
                    }
                }
            }
            Ok(())
        }

        /// The word that reaches the player about someone who was caught, once it has had a day to.
        pub(in crate::narration) fn captive_news(&self, pname: &str) -> Result<Vec<String>> {
            let now = self.now()?;
            let mut lines = Vec::new();
            for (errand, agent) in self.captives()? {
                let (task, due, told): (String, i64, bool) = self
                    .db
                    .query_row("SELECT task, due_at, overdue_told FROM errands WHERE id = ?1", params![errand], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .map_err(err)?;
                if told || due + clock::DAY / 2 > now {
                    continue;
                }
                self.db.execute("UPDATE errands SET overdue_told = 1 WHERE id = ?1", params![errand]).map_err(err)?;
                let by = self.body_name(self.captor_of(agent)?.unwrap_or(0)).unwrap_or_else(|_| "someone".into());
                let at = match self.entity_location(agent)? {
                    Some(l) => {
                        self.learn("location", l, "known")?;
                        self.location_name(l)?
                    }
                    None => continue,
                };
                lines.push(format!(
                    "Word reaches {pname}: {} was caught on the errand ({task}), and {by} is holding them captive at {at}.",
                    self.body_name(agent)?
                ));
            }
            Ok(lines)
        }
    }
}

pub(crate) mod disguise {
    //! Disguises: a belief about who someone is, not a single roll. Putting one on sets how good
    //! it is (the attempt's check). While it holds:
    //! - what the player does is remembered as done by a stranger dressed that way, so crimes in
    //!   disguise don't lead the law back to them, except for witnesses who see through it;
    //! - the watch doesn't come for a wanted man it can't recognize;
    //! - people who know the player get a look at them, once per disguise, and may see through it.
    //!
    //! Taking it off, being knocked out or going to sleep ends it.

    use rusqlite::params;
    use serde_json::json;

    use crate::npc::knowledge::FactIn;
    use crate::npc::referee::Referee;
    use crate::world::{Result, World, err};

    impl World {
        /// The current disguise: what the player passes as, and how good it is.
        pub fn disguise(&self) -> Result<Option<(String, f64, i64)>> {
            let Some(j) = self.meta("disguise")? else { return Ok(None) };
            let v: serde_json::Value = serde_json::from_str(&j).unwrap_or(json!({}));
            Ok(v["as"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|a| (a.to_string(), v["score"].as_f64().unwrap_or(5.0), v["since"].as_i64().unwrap_or(0))))
        }

        pub fn put_on_disguise(&self, as_what: &str, score: f64) -> Result<()> {
            let what = as_what.trim().trim_start_matches("as ").trim();
            let what = if what.is_empty() { "someone else" } else { what };
            self.set_meta("disguise", &json!({ "as": what, "score": score, "since": self.now()? }).to_string())
        }

        pub fn drop_disguise(&self) -> Result<bool> {
            let had = self.disguise()?.is_some();
            if had {
                self.db.execute("DELETE FROM meta WHERE key = 'disguise'", []).map_err(err)?;
            }
            Ok(had)
        }

        /// How well someone knows the player: met them, remembers them, has feelings about them.
        pub(in crate::narration) fn familiarity(&self, watcher: i64) -> Result<f64> {
            // Having been in the same room while people talked isn't knowing someone.
            let memories: i64 = self
            .db
            .query_row(&format!("SELECT COUNT(*) FROM (SELECT 1 FROM npc_memories m WHERE entity_id = ?1 AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text) AND {} LIMIT 3)", crate::npc::perceptions::personal("text")), params![watcher], |r| r.get(0))
            .map_err(err)?;
            let feelings: i64 = self
                .db
                .query_row("SELECT COALESCE(ABS(trust) + ABS(affection), 0) FROM npc_minds WHERE entity_id = ?1", params![watcher], |r| r.get(0))
                .unwrap_or(0);
            let party: bool =
                self.db.query_row("SELECT COUNT(*) > 0 FROM party WHERE entity_id = ?1", params![watcher], |r| r.get(0)).map_err(err)?;
            Ok(if party {
                6.0
            } else if memories >= 3 || feelings >= 6 {
                4.0
            } else if memories > 0 || feelings > 0 {
                2.0
            } else {
                0.0
            })
        }

        /// Whether `watcher` sees through the disguise: their eye and how well they know the
        /// player, against how good it is. Rolled once per watcher and disguise.
        pub fn sees_through(&self, referee: &mut Referee, watcher: i64, extra: f64) -> Result<bool> {
            let Some((_, score, since)) = self.disguise()? else { return Ok(true) };
            let eye = self.eye(watcher)? + self.familiarity(watcher)? + extra;
            Ok(self.check_once(referee, &format!("disguise:{since}:{watcher}"), eye, score)?.degree.succeeded())
        }

        /// A fact about to be witnessed, as the witnesses will remember it: done by a stranger in
        /// disguise, unless they see through it. Returns the masked fact and who saw through.
        pub fn mask_fact(&self, referee: &mut Referee, f: &FactIn, witnesses: &[i64]) -> Result<(FactIn, Vec<i64>)> {
            let Some(pid) = self.player()? else { return Ok((f.clone(), vec![])) };
            let Some((as_what, _, _)) = self.disguise()? else { return Ok((f.clone(), vec![])) };
            if f.actor != Some(pid) {
                return Ok((f.clone(), vec![]));
            }
            let name: String = self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![pid], |r| r.get(0)).map_err(err)?;
            let mut masked = f.clone();
            masked.actor = None;
            masked.summary = f.summary.replace(&name, &format!("someone disguised as {as_what}"));
            let mut knew = Vec::new();
            for &w in witnesses {
                if self.is_minded(w)? && self.sees_through(referee, w, 0.0)? {
                    knew.push(w);
                }
            }
            Ok((masked, knew))
        }

        /// People here who know the player, getting a look at them in disguise. Lines for the
        /// narrator about anyone who saw through it. Call with the turn set.
        pub fn disguise_looks(&self, referee: &mut Referee, pid: i64, pname: &str) -> Result<Vec<String>> {
            let Some((as_what, _, since)) = self.disguise()? else { return Ok(vec![]) };
            let Some(here) = self.entity_location(pid)? else { return Ok(vec![]) };
            let mut lines = Vec::new();
            for (id, name) in self.minded_at(here)? {
                if self.familiarity(id)? <= 0.0 {
                    continue;
                }
                // Each looks once per disguise; it's kept, so they don't keep rolling.
                let key = format!("disguise_looked:{id}:{since}");
                if self.meta(&key)?.is_some() {
                    continue;
                }
                self.set_meta(&key, "1")?;
                if self.sees_through(referee, id, 0.0)? {
                    self.learn_claim(id, &format!("{pname} is going about disguised as {as_what}."), 95, Some(pid), false, 2)?;
                    lines.push(format!("{name} looks twice at {pname} and knows them, disguise or not."));
                }
            }
            Ok(lines)
        }
    }
}

pub(crate) mod effects {
    //! What's affecting a body beyond its wounds: poison, sickness, drink, curses, blessings and
    //! wards, infection, lasting injuries, hunger and thirst. Each has a strength (added to every
    //! check and every fight, as words only to the AIs), may hurt over time, and ends at a set
    //! moment (absolute, so "until dawn" means dawn) or lasts until cured.
    //!
    //! - **Poison** hurts fast and fades; **sickness** and **infection** hurt slowly until treated.
    //!   Infection sets into wounds left untended for a day or more, likelier the worse they are.
    //! - **Drink** stacks: every drink makes it worse for a few hours.
    //! - **Curses** last until lifted; **blessings** and **wards** come only from the engine (an
    //!   ability, an item), never from narration alone.
    //! - **Lasting injuries** come from the worst blows: a cracked rib heals in weeks, a lost eye
    //!   never does.
    //! - **Hunger and thirst** (the player only; meta "survival" = "off" turns them off): hungry
    //!   after most of a day without food, starving after a day and a half, then it starts to kill.
    //!   Food they carry gets eaten when they're hungry. Water is everywhere people live; only deep
    //!   places, deserts and the sea make thirst a danger.
    //!
    //! The clock ends things between turns, so what the player would notice of it (an effect of
    //! theirs or a companion's wearing off, a companion's wound going bad, someone they know dying of
    //! it) waits in the "body_news" meta until the narrator is told, once (`body_news`).

    use rusqlite::{OptionalExtension, params};

    use crate::npc::referee::Referee;
    use crate::world::clock::{DAY, HOUR};
    use crate::world::{Result, World, err};

    pub const KINDS: [&str; 9] = ["poison", "sickness", "infection", "drunk", "curse", "blessing", "ward", "injury", "other"];
    /// Kinds narration alone may never put on the player: good things come from the engine.
    pub const GRANTED: [&str; 2] = ["blessing", "ward"];

    /// Default strength, health lost per hour, and hours for each kind (0 = until cured).
    fn defaults(kind: &str) -> (f64, f64, i64) {
        match kind {
            "poison" => (-1.5, 3.0, 6),
            "sickness" => (-1.5, 0.5, 72),
            "infection" => (-1.5, 0.4, 0),
            "drunk" => (-1.0, 0.0, 3),
            "curse" => (-2.0, 0.0, 0),
            "blessing" => (1.5, 0.0, 12),
            "ward" => (2.0, 0.0, 10),
            "injury" => (-1.0, 0.0, 0),
            _ => (-0.5, 0.0, 6),
        }
    }

    /// Lasting injuries from a terrible blow: name, strength, days to heal (0 = never).
    const INJURIES: [(&str, f64, i64); 6] = [
        ("a deep scar", 0.0, 0),
        ("a cracked rib", -1.0, 21),
        ("a broken arm", -1.5, 42),
        ("a wrecked knee", -1.0, 60),
        ("a torn shoulder", -1.0, 35),
        ("a lost eye", -1.5, 0),
    ];

    const ALCOHOL: [&str; 14] =
        ["ale", "beer", "wine", "mead", "cider", "whisky", "whiskey", "rum", "grog", "brandy", "gin", "vodka", "sake", "spirits"];

    /// A number in 0..1 fixed by the words, so the same moment always decides the same way.
    fn stable_unit(key: &str) -> f64 {
        let mut h = crate::stable_hash(key);
        // Mixed, so keys that differ only at the end still land far apart.
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        h ^= h >> 33;
        (h >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn is_alcohol(name: &str) -> bool {
        let n = name.to_lowercase();
        n.split(|c: char| !c.is_alphanumeric()).any(|w| ALCOHOL.contains(&w))
    }

    /// A passing pose is not a lasting condition. Do not hide named magical
    /// effects, injuries, or any condition carrying additional evidence.
    pub(in crate::narration) fn transient_pose(kind: &str, name: &str) -> bool {
        if kind != "other" {
            return false;
        }
        let mut pose = false;
        for word in name.split_whitespace() {
            match word.to_ascii_lowercase().as_str() {
                "silent" | "quiet" | "motionless" | "still" | "smiling" | "frowning" => pose = true,
                "very" | "and" | "perfectly" | "completely" => (),
                _ => return false,
            }
        }
        pose
    }

    fn effect_word(kind: &str, name: &str) -> String {
        match kind {
            "poison" => "poisoned".into(),
            "sickness" => "sick".into(),
            "infection" => "a wound going bad".into(),
            "curse" => "cursed".into(),
            "blessing" => "blessed".into(),
            "ward" => "warded".into(),
            _ => name.to_string(),
        }
    }

    /// How an effect that ran its course is told.
    fn ended_line(kind: &str, name: &str, who: &str) -> String {
        match kind {
            "poison" => format!("The poison has left {who}'s body."),
            "sickness" => format!("{who} has got over the sickness."),
            "infection" => format!("{who}'s wound is clean again."),
            "drunk" => format!("{who} is sober again."),
            "curse" => format!("The curse on {who} has lifted."),
            "blessing" => format!("The blessing on {who} has faded."),
            "ward" => format!("The ward on {who} has faded."),
            "injury" => format!("{who} has healed from {name}."),
            _ => format!("What was affecting {who} has worn off: {name}."),
        }
    }

    impl World {
        /// Puts an effect on someone. `hours` 0 uses the kind's usual span; negative means until
        /// cured. Drink stacks; anything else of the same name is refreshed instead of doubled.
        pub fn add_effect(&self, id: i64, name: &str, kind: &str, hours: i64) -> Result<()> {
            let now = self.now()?;
            let kind = if KINDS.contains(&kind) { kind } else { "other" };
            let (strength, harm, usual) = defaults(kind);
            let span = if hours > 0 {
                hours
            } else if hours < 0 {
                0
            } else {
                usual
            };
            let until = (span > 0).then_some(now + span * HOUR);
            let name = name.trim().chars().take(40).collect::<String>();
            if kind == "drunk" {
                let existing: Option<(i64, f64)> = self
                    .db
                    .query_row("SELECT id, strength FROM effects WHERE entity_id = ?1 AND kind = 'drunk'", params![id], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()
                    .map_err(err)?;
                if let Some((e, s)) = existing {
                    let words = if s - 1.0 <= -3.0 { "very drunk" } else { "drunk" };
                    self.db
                        .execute(
                            "UPDATE effects SET strength = MAX(-4.0, strength - 1.0), until = ?2, name = ?3 WHERE id = ?1",
                            params![e, until, words],
                        )
                        .map_err(err)?;
                    return Ok(());
                }
                self.db
                    .execute(
                        "INSERT INTO effects (entity_id, name, kind, strength, harm, since, until) VALUES (?1, 'tipsy', 'drunk', ?2, 0, ?3, ?4)",
                        params![id, strength, now, until],
                    )
                    .map_err(err)?;
                return Ok(());
            }
            let same: Option<i64> = self
                .db
                .query_row("SELECT id FROM effects WHERE entity_id = ?1 AND kind = ?2 AND name = ?3", params![id, kind, name], |r| r.get(0))
                .optional()
                .map_err(err)?;
            match same {
                Some(e) => {
                    self.db.execute("UPDATE effects SET until = ?2 WHERE id = ?1", params![e, until]).map_err(err)?;
                }
                None => {
                    self.db
                        .execute(
                            "INSERT INTO effects (entity_id, name, kind, strength, harm, since, until) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                            params![id, name, kind, strength, harm, now, until],
                        )
                        .map_err(err)?;
                }
            }
            Ok(())
        }

        /// Ends effects matching a name (or every effect of the given kinds). Returns how many.
        pub fn cure(&self, id: i64, name: &str, kinds: &[&str]) -> Result<usize> {
            let mut n = 0;
            let want = crate::world::build::simplify(name);
            let rows: Vec<(i64, String, String)> = {
                let mut stmt = self.db.prepare("SELECT id, name, kind FROM effects WHERE entity_id = ?1").map_err(err)?;
                let rows = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (e, n2, k) in rows {
                let hit = kinds.contains(&k.as_str())
                    || (!want.is_empty()
                        && (crate::world::build::simplify(&n2).contains(&want) || want.contains(&crate::world::build::simplify(&n2)) || want == k));
                if hit {
                    self.db.execute("DELETE FROM effects WHERE id = ?1", params![e]).map_err(err)?;
                    n += 1;
                }
            }
            Ok(n)
        }

        /// Everything affecting someone, added up, for checks and fights.
        pub fn effect_bonus(&self, id: i64) -> Result<f64> {
            let mut total: f64 =
                self.db.query_row("SELECT COALESCE(SUM(strength), 0) FROM effects WHERE entity_id = ?1", params![id], |r| r.get(0)).map_err(err)?;
            if Some(id) == self.player()? {
                total += self.hunger_penalty()? + self.meter_burden(id)?;
            }
            Ok(total.clamp(-6.0, 3.0))
        }

        /// What's affecting someone, in words, for the narrator.
        pub fn effect_words(&self, id: i64) -> Result<Vec<String>> {
            let mut stmt = self.db.prepare("SELECT kind, name FROM effects WHERE entity_id = ?1 ORDER BY id").map_err(err)?;
            let rows = stmt.query_map(params![id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
            let mut words: Vec<String> =
                rows.filter_map(|r| r.ok()).filter(|(k, n)| !transient_pose(k, n)).map(|(k, n)| effect_word(&k, &n)).collect();
            if Some(id) == self.player()? {
                words.extend(self.hunger_words()?);
            }
            // Two poisons are still just "poisoned", wherever they sit in the list.
            let mut seen = std::collections::HashSet::new();
            words.retain(|w| seen.insert(w.clone()));
            Ok(words)
        }

        fn survival_on(&self) -> Result<bool> {
            Ok(self.meta("survival")?.as_deref() != Some("off"))
        }

        fn since(&self, key: &str) -> Result<f64> {
            let now = self.now()?;
            Ok(match self.meta(key)?.and_then(|v| v.parse::<i64>().ok()) {
                Some(t) => (now - t) as f64 / HOUR as f64,
                None => 0.0,
            })
        }

        fn hunger_penalty(&self) -> Result<f64> {
            if !self.survival_on()? {
                return Ok(0.0);
            }
            let (fed, drank) = (self.since("fed_at")?, self.since("drank_at")?);
            let h = if fed > 36.0 {
                -1.5
            } else if fed > 16.0 {
                -0.5
            } else {
                0.0
            };
            let t = if drank > 30.0 {
                -2.0
            } else if drank > 12.0 {
                -0.5
            } else {
                0.0
            };
            Ok(h + t)
        }

        fn hunger_words(&self) -> Result<Vec<String>> {
            if !self.survival_on()? {
                return Ok(vec![]);
            }
            let (fed, drank) = (self.since("fed_at")?, self.since("drank_at")?);
            let mut w = Vec::new();
            if fed > 72.0 {
                w.push("starving and weakening".to_string());
            } else if fed > 36.0 {
                w.push("starving".to_string());
            } else if fed > 16.0 {
                w.push("hungry".to_string());
            }
            if drank > 48.0 {
                w.push("dying of thirst".to_string());
            } else if drank > 30.0 {
                w.push("parched".to_string());
            } else if drank > 12.0 {
                w.push("thirsty".to_string());
            }
            Ok(w)
        }

        /// The player ate, drank, or both.
        pub fn eat(&self, food: bool, drink: bool) -> Result<()> {
            let now = self.now()?.to_string();
            if food {
                self.set_meta("fed_at", &now)?;
            }
            if drink {
                self.set_meta("drank_at", &now)?;
            }
            Ok(())
        }

        /// Something consumed by the player: food feeds, any drink waters, strong drink goes to
        /// their head.
        pub fn consume(&self, pid: i64, category: &str, name: &str) -> Result<()> {
            match category {
                "food" => self.eat(true, false)?,
                "drink" => {
                    self.eat(false, true)?;
                    if is_alcohol(name) {
                        self.add_effect(pid, "tipsy", "drunk", 0)?;
                    }
                }
                _ => {}
            }
            Ok(())
        }

        /// A terrible blow may leave something lasting. Rolled once per hit, kept with the turn.
        pub fn maybe_injure(&self, referee: &mut Referee, key: &str, id: i64, amount: i32) -> Result<Option<String>> {
            if amount < 30 {
                return Ok(None);
            }
            let alive: bool = self.db.query_row("SELECT alive FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
            if !alive || !self.happens_once(referee, &format!("{key}:injury:{id}"), ((amount - 25) as f64 / 100.0).min(0.5))? {
                return Ok(None);
            }
            // Which injury is kept with the turn too, so resolving it again leaves the same one.
            let pick = self.check_once(referee, &format!("{key}:injury_kind:{id}"), 0.0, 0.0)?.roll;
            let (name, strength, days) = INJURIES[((pick * INJURIES.len() as f64) as usize).min(INJURIES.len() - 1)];
            let now = self.now()?;
            let until = (days > 0).then_some(now + days * DAY);
            self.db
                .execute(
                    "INSERT INTO effects (entity_id, name, kind, strength, harm, since, until, lasting) VALUES (?1, ?2, 'injury', ?3, 0, ?4, ?5, 1)",
                    params![id, name, strength, now, until],
                )
                .map_err(err)?;
            let who: String = self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
            Ok(Some(format!("The blow leaves {who} with {name}.")))
        }

        /// Whether what happens to this body is the player's to notice: their own, or that of a
        /// companion at their side.
        fn close_by(&self, id: i64, player: Option<i64>) -> Result<bool> {
            if player.is_none() || Some(id) == player {
                return Ok(player.is_some());
            }
            self.db.query_row("SELECT EXISTS(SELECT 1 FROM party WHERE entity_id = ?1 AND status = 'with')", params![id], |r| r.get(0)).map_err(err)
        }

        /// Keeps a line for the narrator's next turn; only the newest few.
        fn add_body_news(&self, line: String) -> Result<()> {
            let kept = self.meta("body_news")?.unwrap_or_default();
            let mut lines: Vec<&str> = kept.lines().filter(|l| *l != line).collect();
            lines.push(&line);
            let from = lines.len().saturating_sub(6);
            self.set_meta("body_news", &lines[from..].join("\n"))
        }

        /// What the clock did to the player and those with them since the narrator was last told.
        /// Told once: call with the turn set, so undoing the turn tells it again.
        pub fn body_news(&self) -> Result<Vec<String>> {
            let Some(kept) = self.meta("body_news")? else { return Ok(vec![]) };
            self.db.execute("DELETE FROM meta WHERE key = 'body_news'", []).map_err(err)?;
            Ok(kept.lines().map(String::from).collect())
        }

        /// Ends every effect whose time is up. One that still has another of its kind behind it (a
        /// second poison) isn't over yet, and the dead have nothing left to get over.
        fn end_effects(&self, now: i64, player: Option<i64>) -> Result<()> {
            let ended: Vec<(i64, String, String, String, bool)> = {
                let mut stmt = self
                .db
                .prepare_cached("SELECT f.entity_id, e.name, f.kind, f.name, e.alive FROM effects f JOIN entities e ON e.id = f.entity_id WHERE f.until <= ?1 ORDER BY f.until, f.id")
                .map_err(err)?;
                let rows = stmt.query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            self.db.execute("DELETE FROM effects WHERE until <= ?1", params![now]).map_err(err)?;
            for (id, who, kind, name, alive) in ended {
                if !alive || transient_pose(&kind, &name) || !self.close_by(id, player)? {
                    continue;
                }
                let word = effect_word(&kind, &name);
                let more = self.effect_words(id)?.contains(&word);
                if !more {
                    self.add_body_news(ended_line(&kind, &name, &who))?;
                }
            }
            Ok(())
        }

        /// Time passing for every effect (called by `recover`): harm over time, endings, infection
        /// setting into untended wounds, hunger and thirst. A death from it is recorded.
        pub fn tick_effects(&self, minutes: i64) -> Result<()> {
            if minutes <= 0 {
                return Ok(());
            }
            let now = self.now()?;
            let then = now - minutes;
            let player = self.player()?;
            // Harm over time, up to when each effect ends.
            let rows: Vec<(i64, i64, f64, Option<i64>, f64, String)> = {
                let mut stmt = self.db.prepare("SELECT id, entity_id, harm, until, carry, kind FROM effects WHERE harm > 0").map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (e, who, harm, until, carry, kind) in rows {
                let end = until.map(|u| u.min(now)).unwrap_or(now);
                let hours = (end - then).max(0) as f64 / HOUR as f64;
                let total = harm * hours + carry;
                let whole = total.floor() as i32;
                // An effect that already ran out before this stretch has nothing left to do.
                if whole == 0 && hours <= 0.0 {
                    continue;
                }
                self.db.execute("UPDATE effects SET carry = ?2 WHERE id = ?1", params![e, total - whole as f64]).map_err(err)?;
                if whole > 0 {
                    self.hurt_over_time(who, whole, player, &kind)?;
                }
            }
            self.end_effects(now, player)?;
            // Untended wounds go bad: every full day a wound has been left untended rolls once,
            // however that day passed (one long step, a night's sleep, a journey's hour long legs or
            // a scene's minutes). The time left untended so far is kept per body.
            {
                let mut ids: Vec<i64> = player.into_iter().collect();
                ids.extend(self.party()?.iter().map(|m| m.id));
                for id in ids {
                    let key = format!("untended:{id}");
                    let (health, tended, alive): (i32, bool, bool) = self
                        .db
                        .query_row("SELECT health, tended, alive FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                        .map_err(err)?;
                    let infected: bool = self
                        .db
                        .query_row("SELECT COUNT(*) > 0 FROM effects WHERE entity_id = ?1 AND kind = 'infection'", params![id], |r| r.get(0))
                        .map_err(err)?;
                    let kept = self.meta(&key)?;
                    if !alive || tended || infected || health >= 70 {
                        // Tended, healed or already bad: the count starts over.
                        if kept.is_some() {
                            self.db.execute("DELETE FROM meta WHERE key = ?1", params![key]).map_err(err)?;
                        }
                        continue;
                    }
                    let mut left = kept.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0) + minutes;
                    let p = (0.15 + 0.2 * (70 - health) as f64 / 70.0).min(0.5);
                    let mut went_bad = false;
                    let mut day = 0;
                    while left >= DAY && !went_bad {
                        // Stable per wound and day, so the same stretch of time decides the same way.
                        if stable_unit(&format!("infect:{id}:{}:{day}", now / DAY)) < p {
                            self.add_effect(id, "a wound going bad", "infection", -1)?;
                            went_bad = true;
                            // The player's own shows in their condition.
                            if Some(id) != player && self.close_by(id, player)? {
                                let name: String =
                                    self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                                self.add_body_news(format!("{name}'s untended wound is going bad."))?;
                            }
                        }
                        left -= DAY;
                        day += 1;
                        if day >= 30 {
                            left = left.min(DAY - 1);
                        }
                    }
                    if went_bad {
                        self.db.execute("DELETE FROM meta WHERE key = ?1", params![key]).map_err(err)?;
                    } else {
                        self.set_meta(&key, &left.to_string())?;
                    }
                }
            }
            // Hunger and thirst, for the player.
            if let Some(p) = player.filter(|_| self.survival_on().unwrap_or(true)) {
                if self.meta("fed_at")?.is_none() {
                    self.set_meta("fed_at", &then.to_string())?;
                }
                if self.meta("drank_at")?.is_none() {
                    self.set_meta("drank_at", &then.to_string())?;
                }
                // Water is everywhere people live; only some places make it scarce.
                let dry = match self.entity_location(p)? {
                    Some(l) => matches!(self.location_kind(l)?.as_str(), "dungeon" | "cave" | "ship" | "room") && self.settlement_of(l)?.is_none(),
                    None => false,
                };
                if !dry {
                    self.set_meta("drank_at", &now.to_string())?;
                }
                // Hungry with food in the pack: they eat it.
                if self.since("fed_at")? > 16.0 {
                    let food: Option<(i64, i64, String)> = self
                    .db
                    .query_row("SELECT i.id, i.quantity, i.name FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND COALESCE(t.category, i.category) = 'food' ORDER BY i.id LIMIT 1", params![p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .optional()
                    .map_err(err)?;
                    if let Some((item, qty, _)) = food {
                        if qty > 1 {
                            self.db.execute("UPDATE items SET quantity = quantity - 1 WHERE id = ?1", params![item]).map_err(err)?;
                        } else {
                            self.db.execute("DELETE FROM items WHERE id = ?1", params![item]).map_err(err)?;
                        }
                        self.eat(true, false)?;
                    }
                }
                let (fed, drank) = (self.since("fed_at")?, self.since("drank_at")?);
                let hours = minutes as f64 / HOUR as f64;
                let starving = if fed > 72.0 { 0.5 * hours.min(fed - 72.0) } else { 0.0 };
                let dying = if drank > 48.0 { 2.0 * hours.min(drank - 48.0) } else { 0.0 };
                let kept = self.meta("hunger_carry")?;
                if starving + dying > 0.0 {
                    // The part of a point left over is kept, or short turns would never add up to one.
                    let harm = starving + dying + kept.and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                    self.set_meta("hunger_carry", &format!("{:.4}", harm.fract()))?;
                    if harm >= 1.0 {
                        self.hurt_over_time(p, harm.floor() as i32, player, "")?;
                    }
                } else if kept.is_some() {
                    self.db.execute("DELETE FROM meta WHERE key = 'hunger_carry'", []).map_err(err)?;
                }
            }
            Ok(())
        }

        fn hurt_over_time(&self, who: i64, amount: i32, player: Option<i64>, kind: &str) -> Result<()> {
            let (health, alive, name): (i32, bool, String) = self
                .db
                .query_row("SELECT health, alive, name FROM entities WHERE id = ?1", params![who], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(err)?;
            // Poison has nothing left to do to the dead.
            if !alive {
                return Ok(());
            }
            let left = (health - amount).max(0);
            self.db.execute("UPDATE entities SET health = ?2, alive = ?3 WHERE id = ?1", params![who, left, left > 0]).map_err(err)?;
            if left == 0 && Some(who) == player {
                self.record_death()?;
            } else if left == 0 {
                // A companion, or someone the player knows dying where they are, is a death they see.
                let seen = match player {
                    Some(p) => {
                        self.close_by(who, player)?
                            || (self.knowledge("entity", who)?.is_some_and(|k| k != crate::world::fog::SENSED)
                                && self.entity_location(who)?.is_some_and(|l| self.entity_location(p).ok().flatten() == Some(l)))
                    }
                    None => false,
                };
                if seen {
                    let of = match kind {
                        "poison" => "the poison",
                        "sickness" => "the sickness",
                        "infection" => "a wound gone bad",
                        _ => "what was done to them",
                    };
                    self.add_body_news(format!("{name} dies of {of}."))?;
                }
                self.drop_belongings(who)?;
            }
            Ok(())
        }
    }
}

pub(crate) mod growth {
    //! Growth: people get better at what they actually do. No levels, no experience points on
    //! screen: every skill has a hidden rank, shown only as a word (untrained, novice, practiced,
    //! skilled, expert, master), and hidden practice toward the next.
    //!
    //! - **Field practice.** A skill grows from being used when it matters: a check with real odds
    //!   teaches the most, a sure thing teaches nothing, a hopeless one little. Danger (enemies at
    //!   hand) teaches more. A day only holds so much learning per skill, so grinding doesn't work.
    //! - **Training.** Time spent practicing, alone or with a teacher. A teacher better than you
    //!   speeds it up a lot, but you can't train past your teacher, and alone you can't train past
    //!   skilled: expert and master only come from the field.
    //! - **Tier** (raw capability, 1 to 10) grows slowly from hardship: surviving real fights against
    //!   foes as strong or stronger, and coming back from the brink. Mortals top out at 8.
    //! - **Mood**: how the player character feels, only ever as the player wrote it (the interpreter
    //!   reads it from their actions, never invents it). It fades back to steady after a few hours of
    //!   story time unless the player shows it again. Magic draws on it (npc.rs).

    use rusqlite::{OptionalExtension, params};

    use crate::world::clock::DAY;
    use crate::world::{Result, World, err};

    pub const RANKS: [&str; 6] = ["untrained", "novice", "practiced", "skilled", "expert", "master"];
    /// What each rank adds to a check (ability is tier x 3, so master is worth two tiers).
    const BONUS: [f64; 6] = [-1.5, 0.0, 1.5, 3.0, 4.5, 6.0];
    /// Skills nobody has without learning them. Everything else, everyone does a little.
    const SPECIALIZED: [&str; 7] = ["lockpicking", "medicine", "sailing", "riding", "magic", "sleight of hand", "archery"];
    /// Practice from using a skill in the field, per skill per story day.
    const FIELD_PER_DAY: f64 = 3.0;
    /// Practice from training, per skill per story day.
    const TRAINING_PER_DAY: f64 = 6.0;
    /// Highest rank training alone can reach.
    pub const SELF_TAUGHT_MAX: i32 = 3;
    const MORTAL_TIER_MAX: i32 = 8;

    /// The moods the interpreter may report, plus "steady" when nothing in particular shows.
    pub const MOODS: [&str; 12] =
        ["steady", "calm", "focused", "determined", "joyful", "hopeful", "afraid", "shaken", "furious", "grieving", "desperate", "protective"];
    /// Words that show each mood: the feeling named, or the body showing it. A mood the interpreter
    /// reports only counts when the player's own words carry one of these (mood_shown), because a
    /// mood that isn't really there can make magic surge or turn wild. Matched at the start of a
    /// word, so "furious" also covers "furiously"; a cue with a space in it is matched as written
    /// (a trailing space ends the word there). A missed mood only means steady; a false one
    /// changes what happens, so these lean toward missing.
    const MOOD_WORDS: [(&str, &[&str]); 11] = [
        ("calm", &["calm", "serene", "composed", "unhurried", "relax", "at ease", "deep breath", "steady my", "collect myself"]),
        ("focused", &["focus", "concentrat", "intently", "single-minded", "all my attention", "zero in on", "narrow my eyes"]),
        (
            "determined",
            &[
                "determin",
                "resolve",
                "resolute",
                "won't give up",
                "will not give up",
                "refuse to give up",
                "no matter what",
                "grit my teeth",
                "set my jaw",
                "steel myself",
                "stubborn",
            ],
        ),
        (
            "joyful",
            &[
                "joy", "happy", "happi", "delight", "laugh", " grin ", " grins", "grinning", "beaming", "giddy", "elated", "thrilled", "glee",
                "overjoy", "cheerful",
            ],
        ),
        ("hopeful", &[" hope ", " hopes ", "hopeful", "hoping", "optimis", "maybe this time", "eager"]),
        (
            "afraid",
            &[
                "afraid",
                " fear ",
                " fears ",
                "fearful",
                "scared",
                "terrif",
                "frighten",
                "panic",
                "dread",
                "trembl",
                "nervous",
                "anxious",
                "terror",
                "heart pounding",
                "heart racing",
            ],
        ),
        ("shaken", &["shaken", "rattled", "stunned", "reeling", "unsteady", "dazed", " numb ", "numbly", "shaky", "trembl", "can't stop shaking"]),
        (
            "furious",
            &[
                "furious", "fury", " rage ", "raging", "enrag", "angry", "anger", "angri", "livid", "seeth", "incens", "wrath", " hate ", "hatred",
                "snarl", "fuming", "outraged",
            ],
        ),
        (
            "grieving",
            &["griev", "grief", "mourn", " sob ", " sobs", "sobbing", "weep", "in tears", "tearful", "crying", "heartbroken", "sorrow", "bereft"],
        ),
        ("desperate", &["desperat", "frantic", "plead", "begging", " beg ", "last chance", "nothing left", "please , please"]),
        (
            "protective",
            &[
                "protect",
                "keep her safe",
                "keep him safe",
                "keep them safe",
                "keep you safe",
                "shield her",
                "shield him",
                "shield them",
                "get behind me",
                "stay back",
            ],
        ),
    ];

    /// Whether the player's own words show this mood. "none" and unknown moods never do.
    pub fn mood_shown(text: &str, mood: &str) -> bool {
        let Some((_, cues)) = MOOD_WORDS.iter().find(|(m, _)| *m == mood) else { return false };
        // Words separated by single spaces, apostrophes kept and commas standing on their own.
        let t = text.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'").replace(',', " , ");
        let t: String = t.chars().map(|c| if c.is_alphanumeric() || c == '\'' || c == ',' { c } else { ' ' }).collect();
        let t = format!(" {} ", t.split_whitespace().collect::<Vec<_>>().join(" "));
        cues.iter().any(|cue| if cue.contains(' ') { t.contains(cue) } else { t.contains(&format!(" {cue}")) })
    }

    /// Moods strong enough to make magic wild.
    pub const INTENSE: [&str; 5] = ["afraid", "furious", "grieving", "desperate", "shaken"];
    /// How long a mood lasts without the player showing it again.
    const MOOD_MINUTES: i64 = 180;

    /// A mood as the feeling itself, for outcome lines ("fury feeding it").
    pub fn mood_noun(mood: &str) -> &'static str {
        match mood {
            "calm" => "calm",
            "focused" => "focus",
            "determined" => "determination",
            "joyful" => "joy",
            "hopeful" => "hope",
            "afraid" => "fear",
            "shaken" => "unease",
            "furious" => "fury",
            "grieving" => "grief",
            "desperate" => "desperation",
            "protective" => "the need to protect",
            _ => "steadiness",
        }
    }

    pub fn rank_bonus(rank: i32) -> f64 {
        BONUS[rank.clamp(0, 5) as usize]
    }

    pub fn rank_word(rank: i32) -> &'static str {
        RANKS[rank.clamp(0, 5) as usize]
    }

    /// Practice needed to go from `rank` to the next one: each rank takes twice the last.
    pub fn needed(rank: i32) -> f64 {
        12.0 * 2f64.powi(rank.clamp(0, 5))
    }

    /// How much a check teaches, from its odds of success: real odds teach, sure things don't.
    pub fn lesson(chance: f64) -> f64 {
        match chance {
            c if c >= 0.92 => 0.0,
            c if c >= 0.75 => 0.4,
            c if c >= 0.25 => 1.0,
            c if c >= 0.08 => 0.7,
            _ => 0.2,
        }
    }

    /// The skill a training session is about, from the player's words.
    pub fn skill_named(words: &str) -> Option<&'static str> {
        const WORDS: [(&str, &str); 40] = [
            ("sword", "melee"),
            ("blade", "melee"),
            ("spear", "melee"),
            ("axe", "melee"),
            ("fencing", "melee"),
            ("melee", "melee"),
            ("fist", "melee"),
            ("martial", "melee"),
            ("bow", "archery"),
            ("archery", "archery"),
            ("arrow", "archery"),
            ("aim", "archery"),
            ("climb", "athletics"),
            ("run", "athletics"),
            ("strength", "athletics"),
            ("athletic*", "athletics"),
            ("acrobat*", "acrobatics"),
            ("tumbl*", "acrobatics"),
            ("balance", "acrobatics"),
            ("stealth", "stealth"),
            ("sneak", "stealth"),
            ("lockpick*", "lockpicking"),
            ("pickpocket", "sleight of hand"),
            ("sleight", "sleight of hand"),
            ("medicine", "medicine"),
            ("heal", "medicine"),
            ("herb*", "medicine"),
            ("track", "survival"),
            ("hunt", "survival"),
            ("survival", "survival"),
            ("ride", "riding"),
            ("riding", "riding"),
            ("horse", "riding"),
            ("sail", "sailing"),
            ("swim", "swimming"),
            ("magic", "magic"),
            ("spell", "magic"),
            ("mana", "magic"),
            ("persua*", "persuasion"),
            ("craft", "crafting"),
        ];
        WORDS.iter().find(|(k, _)| crate::npc::words::mentions(words, k)).map(|(_, s)| *s)
    }

    /// How a skill is kept: a skill, or an ability by its id ("ability:12").
    pub fn ability_skill(ability: i64) -> String {
        format!("ability:{ability}")
    }

    impl World {
        /// Someone's rank in a skill. Without a record: novice in what everyone does a little,
        /// untrained in what has to be learned, novice in their own abilities.
        pub fn skill_rank(&self, id: i64, skill: &str) -> Result<i32> {
            let r: Option<i32> = self
                .db
                .query_row("SELECT rank FROM skills WHERE entity_id = ?1 AND skill = ?2", params![id, skill], |r| r.get(0))
                .optional()
                .map_err(err)?;
            Ok(r.unwrap_or(if SPECIALIZED.contains(&skill) { 0 } else { 1 }))
        }

        /// Sets a rank outright (character sheets).
        pub fn set_skill_rank(&self, id: i64, skill: &str, rank: i32) -> Result<()> {
            self.db
            .execute(
                "INSERT INTO skills (entity_id, skill, level, rank) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(entity_id, skill) DO UPDATE SET rank = excluded.rank, level = excluded.level",
                // The legacy level column follows the rank, so a look at the save isn't misleading.
                params![id, skill, if rank >= 3 { 1 } else if rank <= 0 { -1 } else { 0 }, rank.clamp(0, 5)],
            )
            .map_err(err)?;
            Ok(())
        }

        /// Adds practice to a skill, within the day's limit for this way of learning, and raises the
        /// rank when enough has built up. `ceiling` caps the rank this practice can reach (a
        /// teacher's own rank, or skilled for training alone). Returns the new rank's word when it
        /// grew. Journaled with the turn like everything in skills.
        pub fn practice(&self, id: i64, skill: &str, gain: f64, training: bool, ceiling: i32) -> Result<Option<&'static str>> {
            if gain <= 0.0 {
                return Ok(None);
            }
            let day = self.now()? / DAY;
            let rank = self.skill_rank(id, skill)?;
            let row: Option<(f64, i64, f64, f64)> = self
                .db
                .query_row(
                    "SELECT practice, practice_day, field_today, trained_today FROM skills WHERE entity_id = ?1 AND skill = ?2",
                    params![id, skill],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(err)?;
            let existed = row.is_some();
            let (practice, last_day, field, trained) = row.unwrap_or((0.0, day, 0.0, 0.0));
            let (field, trained) = if last_day == day { (field, trained) } else { (0.0, 0.0) };
            let room = if training { TRAINING_PER_DAY - trained } else { FIELD_PER_DAY - field };
            let got = gain.min(room.max(0.0));
            if got <= 0.0 || rank >= ceiling.min(5) {
                // Already marked today: writing it again would change nothing.
                if existed && last_day == day {
                    return Ok(None);
                }
                // Still mark the day, so the cap is per day.
                self.db
                .execute(
                    "INSERT INTO skills (entity_id, skill, level, rank, practice_day) VALUES (?1, ?2, 0, ?3, ?4) ON CONFLICT(entity_id, skill) DO UPDATE SET practice_day = ?4,
                     field_today = CASE WHEN practice_day = ?4 THEN field_today ELSE 0 END, trained_today = CASE WHEN practice_day = ?4 THEN trained_today ELSE 0 END",
                    params![id, skill, rank, day],
                )
                .map_err(err)?;
                return Ok(None);
            }
            let mut p = practice + got;
            let mut r = rank;
            let mut grew = false;
            while r < ceiling.min(5) && p >= needed(r) {
                p -= needed(r);
                r += 1;
                grew = true;
            }
            let (f2, t2) = if training { (field, trained + got) } else { (field + got, trained) };
            self.db
            .execute(
                "INSERT INTO skills (entity_id, skill, level, rank, practice, practice_day, field_today, trained_today) VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(entity_id, skill) DO UPDATE SET rank = ?3, practice = ?4, practice_day = ?5, field_today = ?6, trained_today = ?7",
                params![id, skill, r, p, day, f2, t2],
            )
            .map_err(err)?;
            Ok(grew.then(|| rank_word(r)))
        }

        /// Hardship: a real fight survived against someone as strong or stronger, or coming back
        /// from the brink. Enough of it, and someone's raw capability grows a tier. Returns the new
        /// tier when it grew.
        pub fn harden(&self, id: i64, amount: f64) -> Result<Option<i32>> {
            if amount <= 0.0 {
                return Ok(None);
            }
            let (tier, hardship): (i32, f64) =
                self.db.query_row("SELECT tier, hardship FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            if tier >= MORTAL_TIER_MAX {
                return Ok(None);
            }
            let mut h = hardship + amount;
            let need = 25.0 * tier as f64;
            let grew = h >= need;
            if grew {
                h -= need;
            }
            let t = if grew { tier + 1 } else { tier };
            self.db.execute("UPDATE entities SET tier = ?2, hardship = ?3 WHERE id = ?1", params![id, t, h]).map_err(err)?;
            if grew {
                // Sharper eyes and wits come with it (they're tier x 3 at heart).
                self.db
                .execute("UPDATE entities SET perception = perception + 3, wits = wits + 3, stealth = CASE WHEN stealth > 0 THEN stealth + 3 ELSE 0 END WHERE id = ?1", params![id])
                .map_err(err)?;
            }
            Ok(grew.then_some(t))
        }

        /// The player character's mood as the player last showed it, or steady once it has faded.
        pub fn mood(&self) -> Result<String> {
            let mood = self.meta("mood")?.unwrap_or_default();
            let at: i64 = self.meta("mood_at")?.and_then(|v| v.parse().ok()).unwrap_or(0);
            Ok(if mood.is_empty() || self.now()? - at > MOOD_MINUTES { "steady".into() } else { mood })
        }

        /// Records the mood the player showed this turn ("none" changes nothing).
        pub fn set_mood(&self, mood: &str) -> Result<()> {
            if mood == "none" || !MOODS.contains(&mood) {
                return Ok(());
            }
            self.set_meta("mood", mood)?;
            self.set_meta("mood_at", &self.now()?.to_string())
        }
    }
}

pub(crate) mod meters {
    //! Meters: amounts a story keeps for its player character (mana, sanity, standing with a guild).
    //! The player names them, on a card or in the Chronicle. A plain one is an exact amount only the
    //! player's own words and the calendar move (world.rs). One with levels, or with reasons to
    //! rise and fall, is graded: the storyteller reads it as a word, time moves it hour by hour, and
    //! the Tracker says when a passage gave it one of its reasons. How far it moves is decided here.
    use crate::world::journal::Counter;
    use crate::world::{Result, World, err};
    use rusqlite::params;

    /// The most meters one story keeps.
    pub(crate) const MOST: usize = 12;

    /// How a passage can move a meter, as the Tracker says it, with the share of its range.
    const MOVES: [(&str, f64); 8] = [
        ("filled", 1.0),
        ("rose a lot", 0.25),
        ("rose", 0.1),
        ("rose a little", 0.04),
        ("fell a little", -0.04),
        ("fell", -0.1),
        ("fell a lot", -0.25),
        ("emptied", -1.0),
    ];

    /// The words the Tracker can pick from.
    pub const CHANGES: [&str; 8] = {
        let mut words = [""; 8];
        let mut i = 0;
        while i < 8 {
            words[i] = MOVES[i].0;
            i += 1;
        }
        words
    };

    /// What a graded meter reads as when its author named no levels.
    const LEVELS: [&str; 5] = ["very low", "low", "middling", "high", "very high"];

    /// Words of the player's that reach a prompt: one short line with no markup.
    fn plain(s: &str, most: usize) -> bool {
        s.trim() == s && s.chars().count() <= most && !s.contains(['<', '>', '{', '}', '|']) && !s.chars().any(char::is_control)
    }

    impl Counter {
        /// Whether it can be kept: a readable name, a sensible range, short plain reasons.
        pub(crate) fn sound(&self) -> bool {
            const FAR: i64 = 1_000_000;
            (8..=48).contains(&self.id.len())
                && self.id.bytes().all(|x| x.is_ascii_alphanumeric() || x == b'-')
                && crate::world::journal::label(&self.label)
                && self.min >= -FAR
                && self.max <= FAR
                && self.min < self.max
                && (self.min..=self.max).contains(&self.initial)
                && self.daily.unsigned_abs() <= FAR as u64
                && plain(&self.rises, 160)
                && plain(&self.falls, 160)
                && self.levels.len() != 1
                && self.levels.len() <= 8
                && self.levels.iter().all(|l| !l.is_empty() && plain(l, 32))
                && matches!(self.weighs.as_str(), "" | "low" | "high")
        }

        /// Read as a word, not as an amount.
        pub(crate) fn graded(&self) -> bool {
            !(self.levels.is_empty() && self.rises.is_empty() && self.falls.is_empty())
        }

        /// Where in its range a value lies, from 0 to 1.
        fn share(&self, value: i64) -> f64 {
            ((value - self.min) as f64 / (self.max - self.min).max(1) as f64).clamp(0.0, 1.0)
        }

        /// The word for a value: the author's levels, lowest first, split its range evenly.
        pub(crate) fn level(&self, value: i64) -> &str {
            let n = if self.levels.is_empty() { LEVELS.len() } else { self.levels.len() };
            let at = ((self.share(value) * n as f64) as usize).min(n - 1);
            self.levels.get(at).map_or_else(|| LEVELS[at.min(LEVELS.len() - 1)], String::as_str)
        }

        /// How the storyteller reads it.
        pub(crate) fn reading(&self, value: i64) -> String {
            if self.graded() { format!("{} is {}", self.label, self.level(value)) } else { format!("{} = {value}", self.label) }
        }

        /// What passing time does to it. A graded one drifts by the hour, and a day always adds up to
        /// its daily change. A plain one turns over with the calendar's day.
        pub(crate) fn drift(&self, from: i64, to: i64) -> i64 {
            let sum = |t: i64| {
                if self.graded() {
                    self.daily.saturating_mul(t.div_euclid(60)).div_euclid(24)
                } else {
                    self.daily.saturating_mul(t.div_euclid(crate::world::clock::DAY))
                }
            };
            if self.enabled && self.daily != 0 { sum(to).saturating_sub(sum(from)) } else { 0 }
        }

        /// What its bad end costs the player character's checks and blows.
        fn burden(&self, value: i64) -> f64 {
            let left = match self.weighs.as_str() {
                "low" => self.share(value),
                "high" => 1.0 - self.share(value),
                _ => return 0.0,
            };
            if left <= 0.1 {
                -1.5
            } else if left <= 0.25 {
                -0.5
            } else {
                0.0
            }
        }
    }

    impl World {
        /// The meters the story itself moves, as the Tracker is shown them: the name, how it stands,
        /// what raises it and what lowers it.
        pub(in crate::narration) fn story_meters(&self) -> Result<Vec<(String, String, String, String)>> {
            let Some(pid) = self.player()? else { return Ok(Vec::new()) };
            let mut out = Vec::new();
            for c in self.options()?.1.counters.into_iter().filter(|c| c.enabled && !(c.rises.is_empty() && c.falls.is_empty())) {
                let now = c.level(self.value_of(pid, &c)?).to_string();
                out.push((c.label, now, c.rises, c.falls));
            }
            Ok(out)
        }

        /// How every meter in use stands, as the storyteller reads it.
        pub(in crate::narration) fn meter_readings(&self, pid: i64) -> Result<Vec<String>> {
            self.options()?.1.counters.iter().filter(|c| c.enabled).map(|c| Ok(c.reading(self.value_of(pid, c)?))).collect()
        }

        /// Where a move the Tracker read would take a meter, as (the meter, now, then). None when it
        /// would change nothing: no such meter, no reason of its author's for that direction, already
        /// at that end, or the player's own words moved it on the turn this passage answers.
        fn metered(&self, name: &str, change: &str) -> Result<Option<(i64, Counter, i64, i64)>> {
            let Some(pid) = self.player()? else { return Ok(None) };
            let Some(&(_, share)) = MOVES.iter().find(|(w, _)| *w == change) else { return Ok(None) };
            let Some(c) = self.options()?.1.counters.into_iter().find(|c| c.enabled && c.label.eq_ignore_ascii_case(name.trim())) else {
                return Ok(None);
            };
            if (if share > 0.0 { &c.rises } else { &c.falls }).is_empty() || self.meter_answered(&c.id)? {
                return Ok(None);
            }
            let now = self.value_of(pid, &c)?;
            let step = ((c.max - c.min) as f64 * share).round() as i64;
            let then = now.saturating_add(if step == 0 { share.signum() as i64 } else { step }).clamp(c.min, c.max);
            Ok((now != then).then_some((pid, c, now, then)))
        }

        fn meter_answered(&self, id: &str) -> Result<bool> {
            self.db
            .prepare_cached("SELECT 1 FROM episodes WHERE turn=(SELECT value FROM meta WHERE key='resolved_turn') AND kind='change' AND subject=?1 AND detail LIKE '%(action)'")
            .map_err(err)?
            .exists(params![id])
            .map_err(err)
        }

        pub(in crate::narration) fn meter_moves(&self, name: &str, change: &str) -> Result<bool> {
            Ok(self.metered(name, change)?.is_some())
        }

        pub(in crate::narration) fn move_meter(&self, name: &str, change: &str) -> Result<()> {
            match self.metered(name, change)? {
                Some((pid, c, now, then)) => self.adjust(pid, &c, then - now, "story"),
                None => Ok(()),
            }
        }

        /// What the player character's meters cost them where they weigh on what they do.
        pub(in crate::narration) fn meter_burden(&self, pid: i64) -> Result<f64> {
            let mut total = 0.0;
            for c in self.options()?.1.counters.iter().filter(|c| c.enabled && !c.weighs.is_empty()) {
                total += c.burden(self.value_of(pid, c)?);
            }
            Ok(f64::max(total, -3.0))
        }

        /// The meters its cards bring into a story, each once. From then on they're the story's own,
        /// changed in the Chronicle.
        pub(crate) fn card_meters(&self, brought: &[Counter]) -> Result<()> {
            if brought.is_empty() {
                return Ok(());
            }
            let (revision, mut options) = self.options()?;
            let had = options.counters.len();
            for c in brought.iter().filter(|c| c.sound()) {
                if options.counters.len() < MOST && !options.counters.iter().any(|x| x.id == c.id || x.label.to_lowercase() == c.label.to_lowercase())
                {
                    options.counters.push(c.clone());
                }
            }
            if options.counters.len() == had { Ok(()) } else { self.save_options(revision + 1, &options) }
        }
    }
}

// endregion

// region: Actions and combat

pub(crate) mod interpret {
    //! Making the interpreter's reading of a turn harder to get wrong, without any word ever causing
    //! anything by itself:
    //!
    //! - **Confidence** (`confidence`): how sure the model was of the words that decide the most
    //!   (whether the player leaves, each action's kind, whether there's a trip and where to), from
    //!   the probabilities llama-server reports for the tokens it wrote.
    //! - **Votes** (`vote`): a reading that's unsure and costs something real (`risky`) is asked for
    //!   twice more, and the reading most of them agree on is kept; with no majority, the one that
    //!   does the least (`weight`).

    use crate::npc::resolve::{Intent, Kind, RISKY, Scene};

    /// Below this, the model wasn't sure of a deciding word.
    pub const CONFIDENT: f64 = 0.6;

    /// Readings asked for in all when one is unsure and risky: the first and two more.
    pub const VOTES: usize = 3;

    /// How hot the extra readings are: hot enough to disagree when the turn really is unclear.
    pub const VOTE_TEMPERATURE: f32 = 0.7;

    /* Confidence */

    /// How sure the model was of the words that decide the turn: the lowest probability among the
    /// first token of "goes", of each action's "kind", of "travel" (null or a trip) and of its
    /// "to". None when it can't be told (no token probabilities, or tokens that don't spell the
    /// text): then nothing is asked again on its account.
    pub fn confidence(text: &str, tokens: &[(String, f64)]) -> Option<f64> {
        if tokens.is_empty() {
            return None;
        }
        // Where each token starts in the text.
        let mut starts = Vec::with_capacity(tokens.len());
        let mut spelled = String::with_capacity(text.len());
        for (t, _) in tokens {
            starts.push(spelled.len());
            spelled.push_str(t);
        }
        if spelled != text {
            return None;
        }
        let token_at = |pos: usize| -> Option<usize> {
            if pos >= text.len() {
                return None;
            }
            Some(starts.partition_point(|s| *s <= pos).saturating_sub(1))
        };
        let mut lowest: Option<f64> = None;
        for key in ["\"goes\"", "\"kind\"", "\"travel\"", "\"to\""] {
            let mut from = 0;
            while let Some(i) = text[from..].find(key) {
                let after = from + i + key.len();
                from = after;
                // The value starts after the colon, any spaces and an opening quote.
                let rest = &text[after..];
                let Some(colon) = rest.find(':') else { continue };
                if !rest[..colon].trim().is_empty() {
                    continue;
                }
                let mut at = after + colon + 1;
                while text[at..].starts_with([' ', '\n', '\t']) {
                    at += 1;
                }
                if text[at..].starts_with('"') {
                    at += 1;
                }
                if let Some(n) = token_at(at) {
                    let p = tokens[n].1;
                    lowest = Some(lowest.map_or(p, |l: f64| l.min(p)));
                }
            }
        }
        lowest
    }

    /// Whether a reading costs something real if it's wrong: a trip, leaving, or an action that
    /// spends money, time or blood.
    pub fn risky(i: &Intent) -> bool {
        i.travel.is_some() || i.goes == "leaves" || i.actions.iter().any(|a| RISKY.contains(&a.kind.as_str()))
    }

    /// An equipment operation that cannot reference a carried item is a
    /// no-op in the resolver. Do not spend two votes on the item's wording.
    pub fn risky_in_scene(i: &Intent, scene: &Scene) -> bool {
        if !risky(i) {
            return false;
        }
        let mut normalized = i.clone();
        normalized.normalize(scene);
        normalized.actions.retain(|a| {
            !matches!(a.kind.as_str(), "equip" | "unequip")
                || [a.target, a.with].into_iter().flatten().any(|id| scene.thing(id).is_some_and(|t| t.kind == Kind::Carried))
        });
        risky(&normalized)
    }

    /* Votes */

    /// What a reading decides, for telling readings apart: whether they leave, where to, and what
    /// they do to what. Read after normalizing (Rust's own clean up), so two readings that come to
    /// the same thing count as the same.
    pub fn signature(i: &Intent, scene: &Scene) -> String {
        let mut n = i.clone();
        n.normalize(scene);
        let mut acts: Vec<String> = n
            .actions
            .iter()
            .map(|a| {
                format!(
                    "{}{}>{}",
                    a.kind,
                    if a.kills { " kills" } else if a.done { " done" } else { "" },
                    a.target.map(|t| t.to_string()).or_else(|| a.target_name.as_deref().map(|s| s.trim().to_lowercase())).unwrap_or_default()
                )
            })
            .collect();
        acts.sort();
        let trip = n.travel.as_ref().map(|t| t.place.map(|p| format!("#{p}")).unwrap_or_else(|| t.to_name.trim().to_lowercase())).unwrap_or_default();
        format!("{}|{}|{}", if n.travel.is_some() { "leaves" } else { n.goes.as_str() }, trip, acts.join(","))
    }

    /// How much a reading does, for picking the smaller one when readings disagree: a trip most of
    /// all, then leaving, then each risky action, then any action.
    pub fn weight(i: &Intent) -> u32 {
        let risky = i.actions.iter().filter(|a| a.kind == "kill" || RISKY.contains(&a.kind.as_str())).count() as u32;
        (if i.travel.is_some() { 100 } else { 0 }) + (if i.goes == "leaves" { 20 } else { 0 }) + risky * 5 + i.actions.len() as u32
    }

    /// The reading to keep: the one most readings agree on (the first reading when it's among
    /// them), and with no majority, the one that does the least. Readings are as the model wrote
    /// them; the chosen one is normalized later like any other.
    pub fn vote(readings: Vec<Intent>, scene: &Scene) -> (Intent, String) {
        let sigs: Vec<String> = readings.iter().map(|r| signature(r, scene)).collect();
        let majority = (0..readings.len()).find(|&i| sigs.iter().filter(|s| **s == sigs[i]).count() * 2 > readings.len());
        let pick = match majority {
            Some(i) => i,
            None => (0..readings.len()).min_by_key(|&i| (weight(&readings[i]), i)).unwrap_or(0),
        };
        let how = if majority.is_some() { "majority" } else { "no majority, the smaller reading" };
        let mut readings = readings;
        (readings.swap_remove(pick), format!("{how}: {}", sigs[pick]))
    }
}

pub(crate) mod resolve {
    //! Turning what the player attempts into what actually happens.
    //!
    //! The interpreter (an AI job) reads the player's message and lists the actions they're trying,
    //! aimed at things by short local ids from the scene it was shown. This module checks those
    //! against the world, rolls the referee where the outcome is uncertain, applies what changed
    //! (journaled under the player's message, so deleting or editing it undoes everything), and
    //! writes the plain facts the narrator turns into the story. The AI never decides whether
    //! anything works.
    //!
    //! What the engine can't judge yet (talking to someone it doesn't track, buying, magic) gets no
    //! outcome, and the narrator judges it honestly by the fiction.

    use rusqlite::{OptionalExtension, params};
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};

    use crate::npc::body;
    use crate::npc::growth;
    use crate::npc::knowledge::FactIn;
    use crate::npc::referee::{Degree, Fighter, Referee, condition};
    use crate::world::amounts::Said;
    use crate::world::build::{self, simplify};
    use crate::world::clock;
    use crate::world::fog::{KNOWN, SENSED};
    use crate::world::items::{To, some_of};
    use crate::world::{Result, World, err};

    /// Every kind of action the interpreter may name.
    pub const KINDS: [&str; 45] = [
        "attack",
        "defend",
        "flee",
        "move",
        "sneak",
        "hide",
        "look",
        "search",
        "talk",
        "persuade",
        "deceive",
        "intimidate",
        "bargain",
        "buy",
        "sell",
        "give",
        "take",
        "steal",
        "use",
        "equip",
        "unequip",
        "drop",
        "ability",
        "climb",
        "jump",
        "swim",
        "force",
        "pick",
        "disguise",
        "treat",
        "craft",
        "study",
        "track",
        "rest",
        "wait",
        "train",
        "recruit",
        "hire",
        "dismiss",
        "send",
        "order",
        "acquire",
        "manage",
        "work",
        "other",
    ];

    /// Advantages the player may claim. Rust only counts the ones that are real.
    pub const EDGES: [&str; 10] =
        ["surprise", "hidden", "high_ground", "cover", "flanking", "darkness", "distraction", "help", "preparation", "terrain"];

    pub const METHODS: [&str; 6] = ["walk", "ride", "cart", "ship", "fly", "teleport"];

    /// Whether the turn takes the player character out of where they are (the interpreter's first
    /// word): "leaves" through an exit or on a trip anywhere, "stays" otherwise.
    pub const GOES: [&str; 2] = ["stays", "leaves"];

    /// Kinds that cost something real when read wrongly: money, time, blood, or the player's place
    /// in the world. A low confidence answer with one of these is asked again (narration::mod, votes).
    pub const RISKY: [&str; 21] = [
        "attack", "flee", "steal", "buy", "sell", "give", "acquire", "manage", "hire", "send", "work", "rest", "train", "ability", "force", "jump",
        "climb", "swim", "pick", "craft", "move",
    ];

    /// How many known places elsewhere the interpreter is shown (Scene::places).
    pub const PLACES_MAX: usize = 30;

    /// The longest walk between two spots in one town that is still a step, not a journey.
    pub const STEP_KM: f64 = 2.0;

    /// What a companion with the player can do when told to (an action's "by").
    pub const ACTABLE: [&str; 19] = [
        "attack",
        "search",
        "treat",
        "sneak",
        "hide",
        "steal",
        "pick",
        "climb",
        "jump",
        "swim",
        "force",
        "persuade",
        "deceive",
        "intimidate",
        "track",
        "study",
        "craft",
        "take",
        "look",
    ];

    /// What the player character does by their own hand, so the player may write it as done and skip
    /// the dice. What another person agrees to or pays is never in here: that stays theirs to decide.
    /// A written blow lands, and what it does to the one it hits is still the referee's.
    const OWN_DEEDS: [&str; 19] = [
        "attack", "flee", "move", "sneak", "hide", "steal", "climb", "jump", "swim", "force", "track", "pick", "take", "use", "craft", "treat",
        "ability", "disguise", "other",
    ];

    /// The strongest someone can be and still simply die when the player writes that they do. Most
    /// people are no stronger; past this, their strength has its say.
    const ORDINARY: i32 = 3;

    /// Attempts that don't get easier by asking for the dice again.
    const RETRIED: [&str; 7] = ["persuade", "deceive", "intimidate", "bargain", "pick", "force", "climb"];

    /// The words in how something is done that say what's different about it.
    fn telling_words(how: &str) -> std::collections::HashSet<String> {
        crate::npc::words::normalize(how)
            .split_whitespace()
            .filter(|w| {
                w.chars().count() >= 4
                    && ![
                        "with", "again", "into", "that", "this", "them", "their", "using", "from", "then", "more", "harder", "once", "very", "trying",
                    ]
                    .contains(w)
            })
            .map(String::from)
            .collect()
    }

    /// The only kinds a turn made of nothing but dialogue can be: words are never a deed.
    pub const SOCIAL: [&str; 5] = ["talk", "persuade", "deceive", "intimidate", "bargain"];

    /// What spoken words can also be, with someone here who trades: asking for something and paying.
    pub const DEALS: [&str; 4] = ["buy", "sell", "give", "hire"];

    /// Words for making something, which turn a "use" into "craft".
    const MAKING: [&str; 20] = [
        "carve", "whittle", "forge", "sew", "stitch", "brew", "knit", "weave", "craft", "fashion", "fletch", "smith", "tan", "cobble", "assemble",
        "cook", "bake", "mend", "repair", "build",
    ];

    /// Whether the player only asks what something costs ("I ask the innkeeper what a loft bed costs
    /// for the night") without taking it. Then nothing is bought: the seller names the engine's own
    /// price instead, so the story and a later purchase agree on it. Only ever holds a purchase
    /// back, never starts one. Playtest 3 bought the bed on the question and drained the purse.
    pub fn price_only(text: &str) -> bool {
        let price =
            crate::npc::words::any(text, &["cost", "costs", "price", "prices", "how much", "charge", "charges", "rate", "rates", "fee", "fees"]);
        let asking =
            text.contains('?') || crate::npc::words::any(text, &["ask", "inquire", "enquire", "wonder", "how much", "find out", "check what"]);
        if !price || !asking {
            return false;
        }
        // Taking it, said outright: "I'll take a bed", "and buy one", "I pay him". Not when it's
        // part of the question ("whether I can take it", "what it would cost to rent").
        const COMMIT: [&str; 13] =
            ["take", "buy", "pay", "purchase", "order", "rent", "hire", "hand over", "count out", "accept", "agree", "settle", "i'll have"];
        const QUESTION: [&str; 9] = ["whether", "if", "could", "can", "would", "what", "how", "might", "should"];
        let t = crate::npc::words::normalize(text);
        !COMMIT.iter().any(|c| {
            crate::npc::words::positions(&t, c).into_iter().any(|at| {
                let before: Vec<&str> = t[..at].split_whitespace().rev().take(4).collect();
                !before.iter().any(|w| QUESTION.contains(w) || ["not", "never", "don't", "won't"].contains(w))
            })
        })
    }

    /// Whether words said to someone who sells could be an order, a sale or a hire. Leans toward
    /// yes: a missed order is worse than a second's wait, so only talk with no sign of one is let go.
    pub fn may_be_deal(said: &[String], scene: &Scene) -> bool {
        const SIGNS: &[&str] = &[
            "buy",
            "buying",
            "sell",
            "selling",
            "trade",
            "swap",
            "barter",
            "pay",
            "paying",
            "paid",
            "coin",
            "coins",
            "copper",
            "coppers",
            "silver",
            "silvers",
            "gold",
            "money",
            "price",
            "cost",
            "how much",
            "worth",
            "offer",
            "take",
            "taking",
            "want",
            "need",
            "i'd like",
            "we'd like",
            "would like",
            "give",
            "get",
            "grab",
            "bring",
            "fetch",
            "pour",
            "fill",
            "serve",
            "order",
            "another",
            "again",
            "same",
            "usual",
            "round",
            "rounds",
            "drink",
            "drinks",
            "ale",
            "beer",
            "wine",
            "food",
            "meal",
            "eat",
            "hungry",
            "thirsty",
            "room",
            "rooms",
            "bed",
            "bunk",
            "stay",
            "rent",
            "hire",
            "work",
            "job",
            "help",
            "guard",
            "escort",
            "join",
            "come with",
            "deal",
            "done",
            "agreed",
            "fair",
            "fine",
            "sure",
            "yes",
            "yeah",
            "aye",
            "okay",
            "please",
            "whatever",
            "something",
            "anything",
            "everything",
            "spare",
            "i'll have",
            "we'll have",
            "do you have",
            "have you got",
            "got any",
            "let me have",
            "have a",
            "have some",
            "keep",
            "change",
        ];
        const COUNTS: [&str; 13] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "dozen", "half", "pair"];
        let all = said.join(" ");
        if all.contains(|c: char| c.is_ascii_digit()) || crate::npc::words::any(&all, SIGNS) || crate::npc::words::any(&all, &COUNTS) {
            return true;
        }
        // "Stew and bread." A few words that ask nothing can be an order in full.
        if said.iter().any(|w| !w.contains('?') && w.split_whitespace().count() <= 6) {
            return true;
        }
        // Anything for sale here, or carried, by any word of its name.
        scene.things.iter().filter(|t| matches!(t.kind, Kind::Ware | Kind::Carried)).any(|t| {
            let name = crate::npc::words::normalize(&t.name);
            name.split_whitespace()
                .filter(|w| w.chars().count() > 2 && !["the", "and", "for"].contains(w))
                .any(|w| crate::npc::words::mentions(&all, w))
        })
    }

    /// What a price question asks about: "how much for a private room" -> "private room", "what
    /// does the loft bunk cost" -> "loft bunk", "the price of a cork float" -> "cork float".
    pub fn price_subject(text: &str) -> Option<String> {
        let t = crate::npc::words::normalize(text).replace(['?', ',', '.'], " ");
        let w: Vec<&str> = t.split_whitespace().collect();
        const SKIP: [&str; 14] = ["is", "are", "for", "does", "do", "would", "will", "a", "an", "the", "your", "one", "of", "it's"];
        const STOP: [&str; 24] = [
            "cost", "costs", "be", "go", "run", "tonight", "here", "now", "please", "and", "or", "with", "from", "at", "in", "to", "for", "you", "i",
            "me", "is", "are", "this", "that",
        ];
        let take = |from: usize| -> Option<String> {
            let mut i = from;
            while i < w.len() && SKIP.contains(&w[i]) {
                i += 1;
            }
            let words: Vec<&str> = w[i..].iter().take_while(|x| !STOP.contains(x) && !x.contains('"')).take(5).copied().collect();
            (!words.is_empty()).then(|| words.join(" ").trim_matches(|c: char| !c.is_alphanumeric()).to_string()).filter(|s| s.len() >= 3)
        };
        for i in 0..w.len() {
            if w[i] == "much"
                && i > 0
                && w[i - 1] == "how"
                && let Some(s) = take(i + 1)
            {
                return Some(s);
            }
            if (w[i] == "price" || w[i] == "cost" || w[i] == "rate")
                && w.get(i + 1) == Some(&"of")
                && let Some(s) = take(i + 2)
            {
                return Some(s);
            }
            if w[i] == "what"
                && let Some(end) = w[i + 1..].iter().position(|x| *x == "cost" || *x == "costs").map(|p| p + i + 1)
            {
                let mut j = i + 1;
                while j < end && SKIP.contains(&w[j]) {
                    j += 1;
                }
                let words = &w[j..end];
                if !words.is_empty() && words.len() <= 5 && !words.iter().any(|x| STOP.contains(x)) {
                    return Some(words.join(" "));
                }
            }
        }
        None
    }

    /// The word a thing is named by: the last word before any "of", "from", "at" and the like.
    /// "A pint of house ale" is a pint, "eggs from the farm" are eggs, "cottage cheese" is cheese,
    /// "the empty stall on the west side" is a stall.
    fn head_word(name: &str) -> String {
        const SPLIT: &[&str] = &[
            "of", "from", "at", "on", "in", "inside", "near", "by", "beside", "behind", "for", "with", "to", "off", "out", "outside", "under",
            "over", "past", "that", "which", "where",
        ];
        let lower = name.to_lowercase();
        let words: Vec<&str> = lower.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-')).filter(|w| !w.is_empty()).collect();
        let end = words.iter().position(|w| SPLIT.contains(w)).unwrap_or(words.len());
        words[..end].last().map(|w| w.trim_end_matches("'s").trim_matches('\'').to_string()).unwrap_or_default()
    }

    /// Taking on a place of business or a home rather than buying goods: only when the place is
    /// what's named ("a house", "the empty stall"), never when it only describes goods ("a pint of
    /// house ale", "rope at the shop"). The interpreter's own "acquire" catches the rest. `how` is
    /// read for renting and lodging, and for the thing itself when no name came with it.
    pub fn property_deal(thing: &str, how: &str) -> bool {
        let all = format!("{thing} {how}");
        let head = head_word(if thing.trim().is_empty() { how } else { thing });
        let is = |list: &[&str]| list.iter().any(|w| head == *w || head == format!("{w}s"));
        let renting = crate::npc::words::any(&all, &["rent", "lease", "let", "renting", "leasing"]);
        let lodging = crate::npc::words::any(&all, &["night", "nights", "bed", "bunk", "room", "loft"]);
        let place = is(&["stall", "shop", "storefront", "house", "cottage", "warehouse", "workshop", "plot", "field", "farm", "shed"]);
        let pitch = is(&["pitch"]) && crate::npc::words::any(&all, &["market", "stall", "selling", "trade"]);
        let space = renting && is(&["space", "spot", "corner", "berth"]);
        (place || pitch || space) && !lodging
    }

    /* The scene the interpreter is shown */

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Kind {
        Here,
        Exit,
        Person,
        Item,
        Feature,
        Carried,
        /// Something a vendor here is selling.
        Ware,
        /// One of the player's abilities.
        Ability,
        /// A place the player character knows of elsewhere (not here, not one of the exits): a
        /// destination for "travel" by id, so a known place can't be mistaken for a new one.
        Place,
    }

    impl Kind {
        pub fn as_str(self) -> &'static str {
            match self {
                Kind::Here => "here",
                Kind::Exit => "exit",
                Kind::Person => "person",
                Kind::Item => "item",
                Kind::Feature => "feature",
                Kind::Carried => "carried",
                Kind::Ware => "ware",
                Kind::Ability => "ability",
                Kind::Place => "place",
            }
        }
    }

    #[derive(Clone, Debug)]
    pub struct Thing {
        /// The short id the interpreter sees. Unique across every kind of thing in the scene, so a
        /// place and a person can never be confused.
        pub local: i64,
        pub kind: Kind,
        /// The real id in its own table.
        pub id: i64,
        pub name: String,
        pub attitude: String,
        pub qty: i64,
        pub equipped: bool,
        /// Exits only: the way out is a real route (a road, a trail), not a doorway or passage.
        /// Walking it is a journey with hours and dangers, never a single step.
        pub far: bool,
        /// Who it belongs to, for wares: the vendor selling it.
        pub owner: Option<i64>,
    }

    #[derive(Clone, Debug, Default)]
    pub struct Scene {
        pub player: Option<i64>,
        pub here: Option<(i64, String)>,
        pub things: Vec<Thing>,
        pub in_combat: bool,
        /// This turn is only dialogue (see speech::only_speech): it can only be talking, or, with
        /// someone here who trades, a deal (DEALS).
        pub speech_only: bool,
        /// Someone here sells things: the player's words can be a purchase.
        pub trades: bool,
        /// The player said something aloud this turn.
        pub spoke: bool,
        /// Who the player is talking to, worked out by Rust from the names they used (or the only
        /// person here). A local id.
        pub addressed: Option<i64>,
        /// People here traveling with the player (local ids), who can act when told to.
        pub party: Vec<i64>,
    }

    /// An action pinned to real ids instead of the scene's short ones, so it still means the same
    /// thing in a later scene (a Director choice clicked after the tracker changed things).
    #[derive(Clone, Debug, Default, Deserialize, Serialize)]
    pub struct Pinned {
        pub kind: String,
        pub target: Option<(String, i64)>,
        pub target_name: Option<String>,
        pub with: Option<(String, i64)>,
        pub how: String,
        pub edge: Vec<String>,
        #[serde(default)]
        pub by: Option<(String, i64)>,
    }

    #[derive(Clone, Debug, Default, Deserialize, Serialize)]
    pub struct PinnedIntent {
        pub actions: Vec<Pinned>,
        pub travel: Option<String>,
        pub method: String,
    }

    impl Scene {
        pub fn thing(&self, local: i64) -> Option<&Thing> {
            self.things.iter().find(|t| t.local == local)
        }

        fn local_of(&self, pin: &Option<(String, i64)>) -> Option<i64> {
            let (kind, id) = pin.as_ref()?;
            self.things.iter().find(|t| t.kind.as_str() == kind && t.id == *id).map(|t| t.local)
        }

        fn pin_of(&self, local: Option<i64>) -> Option<(String, i64)> {
            local.and_then(|l| self.thing(l)).map(|t| (t.kind.as_str().to_string(), t.id))
        }

        /// Pins an intent made against this scene to real ids.
        pub fn pin(&self, i: &Intent) -> PinnedIntent {
            PinnedIntent {
                actions: i
                    .actions
                    .iter()
                    .map(|a| Pinned {
                        kind: a.kind.clone(),
                        target: self.pin_of(a.target),
                        target_name: a.target_name.clone(),
                        with: self.pin_of(a.with),
                        how: a.how.clone(),
                        edge: a.edge.clone(),
                        by: self.pin_of(a.by),
                    })
                    .collect(),
                travel: i.travel.as_ref().map(|t| t.to.and_then(|l| self.thing(l)).map(|x| x.name.clone()).unwrap_or_else(|| t.to_name.clone())),
                method: i.travel.as_ref().map(|t| t.method.clone()).unwrap_or_default(),
            }
        }

        /// Brings a pinned intent into this scene. Anything that's no longer here is dropped.
        pub fn unpin(&self, p: &PinnedIntent) -> Intent {
            Intent {
                actions: p
                    .actions
                    .iter()
                    .map(|a| Action {
                        kind: a.kind.clone(),
                        target: self.local_of(&a.target),
                        target_name: if a.target.is_some() && self.local_of(&a.target).is_none() { None } else { a.target_name.clone() },
                        with: self.local_of(&a.with),
                        how: a.how.clone(),
                        edge: a.edge.clone(),
                        by: self.local_of(&a.by),
                        done: false,
                        kills: false,
                    })
                    .collect(),
                travel: p.travel.as_ref().filter(|t| !t.trim().is_empty()).map(|t| Travel {
                    to: None,
                    to_name: t.clone(),
                    method: p.method.clone(),
                    place: None,
                }),
                ..Default::default()
            }
        }

        /// Use the same recipient as the personal evidence ledger. A name in the
        /// middle of a report need not be the one being spoken to.
        pub fn find_addressee(&self, text: &str) -> Option<i64> {
            let people: Vec<_> = self.of(Kind::Person).map(|t| (t.local, t.name.clone())).collect();
            crate::npc::perceptions::listener(&people, text)
        }

        fn of(&self, kind: Kind) -> impl Iterator<Item = &Thing> {
            self.things.iter().filter(move |t| t.kind == kind)
        }

        /// The exit a name points at ("the alley" for Back Alley), if exactly one fits.
        pub fn find_exit(&self, name: &str) -> Option<i64> {
            let n = simplify(name);
            if n.len() < 3 {
                return None;
            }
            let hits: Vec<i64> = self
                .of(Kind::Exit)
                .filter(|t| {
                    let e = simplify(&t.name);
                    e == n || e.contains(&n) || (e.len() >= 4 && n.contains(&e))
                })
                .map(|t| t.local)
                .collect();
            if hits.len() == 1 { Some(hits[0]) } else { None }
        }

        /// What the interpreter gets in <state>, by local id.
        pub fn to_json(&self) -> String {
            let pairs = |k: Kind| -> Vec<Value> { self.of(k).map(|t| json!([t.local, t.name])).collect() };
            json!({
                "here": self.of(Kind::Here).next().map(|t| json!([t.local, t.name])).unwrap_or(Value::Null),
                "exits": pairs(Kind::Exit),
                "people": self.of(Kind::Person).map(|t| json!([t.local, t.name, t.attitude])).collect::<Vec<_>>(),
                "items_here": pairs(Kind::Item),
                "features": pairs(Kind::Feature),
                "carrying": self.of(Kind::Carried).map(|t| json!([t.local, t.name, t.qty, t.equipped])).collect::<Vec<_>>(),
                "for_sale": self.of(Kind::Ware).map(|t| json!([t.local, t.name, t.attitude])).collect::<Vec<_>>(),
                "abilities": pairs(Kind::Ability),
                // Where each known place is: its town, or itself for a town.
                "places": self.of(Kind::Place).map(|t| json!([t.local, t.name, t.attitude])).collect::<Vec<_>>(),
                "companions": self.party,
                "in_combat": self.in_combat,
            })
            .to_string()
        }

        /// The JSON schema for the interpreter's answer, built for this scene: "target" can only be
        /// one of its ids and "with" only something carried, so the grammar makes any other id
        /// impossible to write. A turn of only dialogue can only be a talking kind, with no journey.
        pub fn schema(&self) -> Value {
            json!({
                "type": "object",
                // Actions first: written after a trip, the model dropped the very actions the trip
                // was for (lab, 2026-11-14).
                // "goes" before everything: the one call that costs the most when it's wrong (a trip
                // nobody asked for) is made on its own, up front, as a single word. It's a word, not
                // a list, so it can't crowd out the actions the way "travel" did.
                "properties": {
                    "goes": { "enum": if self.speech_only { vec!["stays"] } else { GOES.to_vec() } },
                    "actions": { "type": "array", "maxItems": 4, "items": self.action_schema() },
                    "travel": self.travel_schema(),
                    "recall": { "type": "array", "maxItems": 4, "items": { "type": "string", "maxLength": 40 } },
                    "mood": { "enum": growth::MOODS.iter().skip(1).copied().chain(["none"]).collect::<Vec<_>>() }
                },
                "required": ["goes", "actions", "travel", "recall", "mood"]
            })
        }

        fn ids(v: Vec<i64>) -> Value {
            if v.is_empty() { json!({ "type": "null" }) } else { json!({ "anyOf": [{ "type": "null" }, { "enum": v }] }) }
        }

        /// One action, with its ids limited to this scene. "by"
        /// only takes a companion here, and only on a kind a companion can do (ACTABLE): the kinds
        /// split into two shapes so the grammar enforces it and no prompt has to list them.
        pub fn action_schema(&self) -> Value {
            self.action_shape(!self.speech_only)
        }

        /// The same for the Director, whose choices are always attempts.
        pub fn choice_schema(&self) -> Value {
            self.action_shape(false)
        }

        fn action_shape(&self, done: bool) -> Value {
            let spoken: Vec<&str> = SOCIAL.iter().chain(if self.trades { &DEALS[..] } else { &[] }).copied().collect();
            let kinds: &[&str] = if self.speech_only { &spoken } else { &KINDS[..] };
            let shape = |mut kinds: Vec<&str>, by: Value| {
                // A companion's blow is never the player's to settle.
                if done && by.get("type").is_some() {
                    kinds.push("kill");
                }
                let mut action = json!({
                    "type": "object",
                    "properties": {
                        "kind": { "enum": kinds },
                        "target": Self::ids(self.things.iter().filter(|t| !matches!(t.kind, Kind::Ability | Kind::Place)).map(|t| t.local).collect()),
                        "target_name": { "anyOf": [{ "type": "null" }, { "type": "string", "maxLength": 60 }] },
                        "with": Self::ids(self.things.iter().filter(|t| matches!(t.kind, Kind::Carried | Kind::Ability)).map(|t| t.local).collect()),
                        "how": { "type": "string", "maxLength": 80 },
                        "edge": { "type": "array", "maxItems": 4, "items": { "enum": EDGES } },
                        "by": by
                    },
                    "required": ["kind", "target", "target_name", "with", "how", "edge", "by"]
                });
                if done {
                    action["properties"]["done"] = json!({ "type": "boolean" });
                    action["required"].as_array_mut().unwrap().push(json!("done"));
                }
                action
            };
            if self.speech_only || self.party.is_empty() {
                return shape(kinds.to_vec(), json!({ "type": "null" }));
            }
            let (able, rest): (Vec<&str>, Vec<&str>) = kinds.iter().copied().partition(|k| ACTABLE.contains(k));
            json!({ "anyOf": [shape(able, Self::ids(self.party.clone())), shape(rest, json!({ "type": "null" }))] })
        }

        pub fn travel_schema(&self) -> Value {
            if self.speech_only {
                return json!({ "type": "null" });
            }
            // A place the player knows is picked by id, so the grammar can't write a known place as
            // a new one under another name (playtest 4 walked two hours to an "inn" that was down
            // the quay). Only somewhere they've never heard of is a name.
            // Two shapes, so it's one or the other: an id and no name, or a name and no id (the lab
            // showed the model writing both when both were allowed).
            let known: Vec<i64> = self.things.iter().filter(|t| matches!(t.kind, Kind::Exit | Kind::Place)).map(|t| t.local).collect();
            let shape = |to: Value, to_name: Value| {
                json!({
                    "type": "object",
                    "properties": { "to": to, "to_name": to_name, "method": { "enum": METHODS } },
                    "required": ["to", "to_name", "method"]
                })
            };
            let by_name = shape(json!({ "type": "null" }), json!({ "type": "string", "minLength": 1, "maxLength": 60 }));
            if known.is_empty() {
                return json!({ "anyOf": [{ "type": "null" }, by_name] });
            }
            json!({ "anyOf": [{ "type": "null" }, shape(json!({ "enum": known }), json!({ "type": "null" })), by_name] })
        }
    }

    /// On a turn that goes somewhere, whether an action happens before leaving: it's aimed at
    /// something here by id. Everything else ("buy a pie at the coach yard", "ask at the counting
    /// house") happens where they're going.
    pub fn stays_here(a: &Action) -> bool {
        a.target.is_some() || a.by.is_some()
    }

    /// Names for a part of the place the player is already in. A trip to one is moving about
    /// inside (the lab, 2026-11-29: "pay for a bed upstairs and sleep" set out on a walk to a
    /// place called "upstairs").
    const WITHIN: [&str; 16] = [
        "upstairs",
        "downstairs",
        "up the stairs",
        "down the stairs",
        "inside",
        "indoors",
        "in",
        "out back",
        "the back",
        "back room",
        "the back room",
        "my room",
        "our room",
        "the room upstairs",
        "a room upstairs",
        "bed",
    ];

    fn within(name: &str) -> bool {
        let n = simplify(name);
        WITHIN.iter().any(|w| simplify(w) == n) || stationary(name)
    }

    pub(crate) fn stationary(name: &str) -> bool {
        let n = crate::npc::words::normalize(name);
        ["stay put", "stay here", "stays put", "remain here", "remain in place", "no travel", "lean in", "nowhere", "same location"]
            .iter()
            .any(|s| n.trim() == *s || n.trim().strip_prefix(s).is_some_and(|tail| tail.starts_with(' ')))
    }

    /* The interpreter's answer */

    #[derive(Clone, Debug, Default, Deserialize, Serialize)]
    pub struct Action {
        pub kind: String,
        #[serde(default)]
        pub target: Option<i64>,
        #[serde(default)]
        pub target_name: Option<String>,
        #[serde(default)]
        pub with: Option<i64>,
        #[serde(default)]
        pub how: String,
        #[serde(default)]
        pub edge: Vec<String>,
        /// A companion here doing it instead of the player (a local id from "companions").
        #[serde(default)]
        pub by: Option<i64>,
        /// The player wrote the deed as already done. Theirs to decide, so it happens without dice (OWN_DEEDS).
        #[serde(default)]
        pub done: bool,
        /// They wrote that it killed the target ("kill", which normalize makes an attack).
        #[serde(default)]
        pub kills: bool,
    }

    #[derive(Clone, Debug, Default, Deserialize, Serialize)]
    pub struct Travel {
        #[serde(default)]
        pub to: Option<i64>,
        /// Null when "to" names the place (the grammar allows either).
        #[serde(default, deserialize_with = "null_as_empty")]
        pub to_name: String,
        #[serde(default)]
        pub method: String,
        /// The real location id, when "to" picked a known place: the journey goes there, not to
        /// whichever place happens to share its name.
        #[serde(skip)]
        pub place: Option<i64>,
    }

    /// A string field the model may write as null.
    fn null_as_empty<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
        Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
    }

    #[derive(Clone, Debug, Default, Deserialize, Serialize)]
    pub struct Intent {
        /// "stays" or "leaves" (GOES), the interpreter's first word. Empty when no interpreter read
        /// the turn (a Director choice, Rust's own intents): then nothing is held back by it.
        #[serde(default)]
        pub goes: String,
        #[serde(default)]
        pub actions: Vec<Action>,
        /// What the player said aloud, filled in by Rust from their dialogue (no AI reads it).
        #[serde(default)]
        pub say: String,
        /// The player's whole message, filled in by Rust: the interpreter's "how" is a few words, and
        /// can leave out how many of something they meant.
        #[serde(skip)]
        pub words: String,
        #[serde(default)]
        pub travel: Option<Travel>,
        #[serde(default)]
        pub ooc: bool,
        #[serde(default)]
        pub recall: Vec<String>,
        /// How the player character feels, only as the player showed it ("none" when they didn't).
        #[serde(default)]
        pub mood: String,
    }

    impl Intent {
        /// A suggestion pins IDs, but only the choice text was agreed to.
        pub(crate) fn check_choice(&mut self, scene: &Scene, text: &str) {
            let deed = crate::npc::speech::without(text);
            let travel = crate::npc::words::affirms(
                &deed,
                &[
                    "go",
                    "head",
                    "leave",
                    "travel",
                    "drive",
                    "ride",
                    "return",
                    "step through",
                    "enter",
                    "get to",
                    "cross",
                    "move to",
                    "walk",
                    "run",
                    "follow",
                    "visit",
                    "climb",
                    "sail",
                    "fly",
                    "depart",
                    "take the road",
                ],
            );
            if !travel {
                self.travel = None;
                self.actions.retain(|a| a.kind != "move");
            }
            // Searching turns up what's hidden for good: a choice about something else entirely
            // once carried a search nobody could read in it, and found what the story was keeping back.
            if !crate::npc::words::affirms(
                &deed,
                &[
                    "search",
                    "look for",
                    "look around",
                    "look over",
                    "look through",
                    "look under",
                    "look behind",
                    "look inside",
                    "look in",
                    "check",
                    "examin*",
                    "inspect",
                    "investigat*",
                    "rummag*",
                    "comb",
                    "scour",
                    "hunt",
                    "feel around",
                    "feel for",
                    "feel along",
                    "dig",
                    "find",
                    "sweep",
                    "scan",
                    "explor*",
                    "probe",
                    "probing",
                    "pat down",
                    "frisk",
                    "sift",
                    "go through",
                    "poke around",
                    "seek",
                ],
            ) {
                self.actions.retain(|a| a.kind != "search");
            }
            for a in self.actions.iter_mut().filter(|a| a.kind == "talk") {
                if let Some(target) = a.target.and_then(|i| scene.thing(i))
                    && !crate::npc::words::any(text, &[&target.name])
                {
                    a.target = scene.addressed;
                    a.target_name = None;
                }
            }
        }

        /// A turn that only asks what something costs (`price_only`): a buy becomes asking the
        /// price, and renting, buying property or hiring on the question is dropped.
        pub fn hold_price_questions(&mut self, text: &str) {
            // Buying a stall, a shop or a house (or renting one) is taking on a holding, not
            // buying goods: playtest 4 "bought" the empty stall from a fishwife for 9 coppers and
            // got nothing at all.
            for a in &mut self.actions {
                if a.kind == "buy" && property_deal(a.target_name.as_deref().unwrap_or_default(), &a.how) {
                    a.kind = "acquire".into();
                }
            }
            if !price_only(text) {
                return;
            }
            // Asked as talk to someone ("what does the loft bunk cost?"): the question is also
            // the price of the thing, from them, so the story and the purse agree on the number.
            if !self.actions.iter().any(|a| matches!(a.kind.as_str(), "buy" | "price"))
                && let (Some(thing), Some(to)) =
                    (price_subject(text).filter(|t| !property_deal(t, "")), self.actions.iter().find(|a| a.kind == "talk").map(|a| a.target))
            {
                self.actions.push(Action { kind: "price".into(), target: to, target_name: Some(thing), ..Default::default() });
            }
            for a in &mut self.actions {
                if a.kind == "buy" {
                    a.kind = "price".into();
                }
            }
            self.actions.retain(|a| !matches!(a.kind.as_str(), "acquire" | "hire"));
        }

        /// Cleans up the interpreter's small habits before anything is resolved:
        /// - a name next to an id is dropped (the id wins);
        /// - "with" must be something carried;
        /// - "move" with no exit ("slip behind the bar", "walk over to Oda") is getting around inside
        ///   this place, not leaving it, so it becomes "approach", which needs no roll;
        /// - a journey to somewhere that's only through a doorway is just a move, but a move (or a
        ///   journey) aimed at a real road out stays a journey: roads have hours and dangers, and
        ///   walking one is never a single step;
        /// - a turn of only dialogue is only talking, whatever the words say they'll do, except a
        ///   deal (buying, selling, paying, hiring) with someone here who trades.
        pub fn normalize(&mut self, scene: &Scene) {
            if scene.speech_only {
                self.travel = None;
            }
            // A road the player set out on by moving at its exit, kept as a journey instead.
            let mut road: Option<(String, String)> = None;
            for a in &mut self.actions {
                a.kind = a.kind.trim().to_lowercase();
                if a.kind == "kill" {
                    a.kind = "attack".into();
                    a.kills = true;
                }
                if !KINDS.contains(&a.kind.as_str()) && a.kind != "price" {
                    a.kind = "other".into();
                }
                if scene.speech_only {
                    let deal = scene.trades && DEALS.contains(&a.kind.as_str());
                    if !SOCIAL.contains(&a.kind.as_str()) && !deal {
                        a.kind = "talk".into();
                        a.with = None;
                    }
                    // Words are said to people, not to doors; a purchase may name what's on sale.
                    let aimed = a.target.and_then(|t| scene.thing(t)).map(|t| t.kind);
                    if aimed != Some(Kind::Person) && !(deal && aimed == Some(Kind::Ware)) {
                        a.target = None;
                    }
                }
                if a.target.is_some_and(|t| scene.thing(t).is_none()) {
                    a.target = None;
                }
                // Buying from someone keeps the name of what's bought: the seller is the id, the thing
                // is the name.
                let seller = a.target.and_then(|t| scene.thing(t)).filter(|t| a.kind == "buy" && t.kind == Kind::Person);
                let from_seller = seller.is_some_and(|s| a.target_name.as_deref().is_some_and(|n| simplify(n) != simplify(&s.name)));
                if (a.target.is_some() && !from_seller) || a.target_name.as_deref().is_some_and(|n| n.trim().is_empty()) {
                    a.target_name = None;
                }
                if a.with.is_some_and(|w| !matches!(scene.thing(w).map(|t| t.kind), Some(Kind::Carried | Kind::Ability))) {
                    a.with = None;
                }
                // Coins are paid, not wielded: the interpreter reaches for them when the thing it
                // means isn't carried yet.
                if a.with.and_then(|w| scene.thing(w)).is_some_and(|t| crate::world::delta::is_money(&t.name))
                    && !matches!(a.kind.as_str(), "give" | "buy" | "bargain" | "hire")
                {
                    a.with = None;
                }
                a.edge.retain(|e| EDGES.contains(&e.as_str()));
                if a.by.is_some_and(|b| !scene.party.contains(&b)) || !ACTABLE.contains(&a.kind.as_str()) {
                    a.by = None;
                }
                a.done &= a.by.is_none();
                a.kills &= a.done && a.kind == "attack";
                // Using something to carve, sew or brew is making a thing: playtest 3's "carve a set
                // of mooring toggles" came back as two uses, resolved nothing, took no time and used
                // up no wood.
                if a.kind == "use" && crate::npc::words::any(&format!("{} {}", a.how, a.target_name.clone().unwrap_or_default()), &MAKING) {
                    a.kind = "craft".into();
                }
                if a.kind == "move" {
                    let exit = match a.target.and_then(|t| scene.thing(t)) {
                        Some(t) if t.kind == Kind::Exit => Some(t.local),
                        Some(_) => None,
                        None => a.target_name.as_deref().and_then(|n| scene.find_exit(n)),
                    }
                    .and_then(|l| scene.thing(l));
                    match exit {
                        Some(t) if t.kind == Kind::Exit && !t.far => {
                            a.target = Some(t.local);
                            a.target_name = None;
                        }
                        Some(t) if t.kind == Kind::Exit => {
                            let how = a.how.trim().to_lowercase();
                            let method = if METHODS.contains(&how.as_str()) { how } else { String::new() };
                            road = Some((t.name.clone(), method));
                            a.kind = "approach".into();
                            a.target = None;
                            a.target_name = None;
                            a.how.clear();
                        }
                        _ => a.kind = "approach".into(),
                    }
                }
            }
            if let Some(t) = self.travel.take().filter(|t| {
                t.to.is_some() || (!stationary(&t.to_name) && !scene.here.as_ref().is_some_and(|(_, name)| simplify(name) == simplify(&t.to_name)))
            }) {
                let chosen = t.to.and_then(|l| scene.thing(l));
                // A known place picked by id is that place, by its own name: it's never an exit (the
                // scene lists those apart), so no exit is looked for by its name.
                let (t, exit) = match chosen {
                    Some(x) if x.kind == Kind::Place => (Travel { to: None, to_name: x.name.clone(), method: t.method, place: Some(x.id) }, None),
                    Some(x) if x.kind == Kind::Exit => (t, Some(x)),
                    _ => {
                        let exit = scene.find_exit(&t.to_name).and_then(|l| scene.thing(l)).filter(|x| x.kind == Kind::Exit);
                        (Travel { to: None, place: None, ..t }, exit)
                    }
                };
                match exit {
                    // A doorway is just a step (once, even when the actions already take it); a real
                    // road stays a journey, named as the exit calls it.
                    Some(x) if !x.far => {
                        if !self.actions.iter().any(|a| a.kind == "move" && a.target == Some(x.local)) {
                            // What's aimed at something here happens here; the rest happens there.
                            let at = self.actions.iter().position(|a| !stays_here(a)).unwrap_or(self.actions.len());
                            self.actions.insert(at, Action { kind: "move".into(), target: Some(x.local), ..Default::default() });
                        }
                    }
                    Some(x) => {
                        let mut t = t;
                        t.to = None;
                        t.to_name = x.name.clone();
                        t.place = Some(x.id);
                        self.travel = Some(t);
                    }
                    // "Upstairs", "my room": a part of where they are, not a trip.
                    None if within(&t.to_name) => {}
                    None if !t.to_name.trim().is_empty() => self.travel = Some(Travel { to: None, ..t }),
                    None => {}
                }
            }
            if let Some((name, method)) = road
                && self.travel.is_none()
            {
                self.travel = Some(Travel { to: None, to_name: name, method, place: None });
            }
            // The smaller reading: a turn the interpreter itself read as staying sets out on no
            // journey, whatever else it wrote. A wrong small reading costs a turn; a wrong big one
            // costs hours of road and whatever waits on it. A step through a doorway stays, since
            // it's a step and costs nothing to take back.
            if self.goes == "stays" {
                self.travel = None;
            }
            // Words said aloud are always someone talking, aimed at whoever Rust found they're for.
            if scene.spoke && !self.actions.iter().any(|a| SOCIAL.contains(&a.kind.as_str())) {
                self.actions.insert(0, Action { kind: "talk".into(), target: scene.addressed, ..Default::default() });
            }
            // Talk aimed at no one is for whoever Rust found they're talking to, but only while
            // they're still here: after a step out, or on a journey, it's for whoever is there.
            let leaving = self.actions.iter().position(|a| a.kind == "move").unwrap_or(self.actions.len());
            let journey = self.travel.is_some();
            for (n, a) in self.actions.iter_mut().enumerate() {
                if SOCIAL.contains(&a.kind.as_str()) && a.target.is_none() && a.target_name.is_none() && n < leaving && !journey {
                    a.target = scene.addressed;
                }
            }
            // One thing made per turn: making takes hours.
            let mut crafting = false;
            self.actions.retain(|a| {
                if a.kind != "craft" {
                    return true;
                }
                !std::mem::replace(&mut crafting, true)
            });
            // One order is one purchase: the same thing bought twice in a turn, or a second buy that
            // names no thing (only the seller, or nothing: the price asked), is the one purchase.
            let names_thing = |a: &Action| a.target_name.is_some() || a.target.and_then(|t| scene.thing(t)).is_some_and(|t| t.kind != Kind::Person);
            let any_named = self.actions.iter().any(|a| a.kind == "buy" && names_thing(a));
            let mut bought: Vec<String> = Vec::new();
            self.actions.retain(|a| {
                if a.kind != "buy" {
                    return true;
                }
                if any_named && !names_thing(a) {
                    return false;
                }
                let key = match (&a.target_name, a.target) {
                    (Some(n), _) => simplify(n),
                    (None, Some(t)) => format!("#{t}"),
                    (None, None) => String::new(),
                };
                if bought.contains(&key) {
                    return false;
                }
                bought.push(key);
                true
            });
            self.actions.truncate(5);
        }
    }

    /* Resolution */

    #[derive(Clone, Debug, Default, Serialize)]
    pub struct Resolution {
        /// One plain fact per line, in order.
        pub lines: Vec<String>,
        /// How the player character is afterwards, when they're not unhurt.
        pub condition: Option<String>,
        pub player_died: bool,
    }

    impl Resolution {
        /// The part of the GM note this turn's resolution contributes.
        pub fn note(&self, player_name: &str) -> String {
            let mut out = String::new();
            if !self.lines.is_empty() {
                out += &format!("<outcome>\n{}\n</outcome>", self.lines.join("\n"));
            }
            if let Some(c) = &self.condition {
                if !out.is_empty() {
                    out.push('\n');
                }
                out += &format!("<condition>{player_name}: {c}</condition>");
            }
            out
        }
    }

    /// What the resolver needs to know about someone.
    #[derive(Clone, Debug)]
    pub(crate) struct Body {
        pub(crate) id: i64,
        pub(crate) name: String,
        pub(crate) kind: String,
        pub(crate) tier: i32,
        pub(crate) health: i32,
        pub(crate) count: i32,
        pub(crate) perception: i32,
        pub(crate) wits: i32,
        pub(crate) hostile: bool,
        pub(crate) aware: bool,
        pub(crate) stamina: i32,
    }

    impl Body {
        pub(crate) fn sharp(&self) -> f64 {
            self.perception.max(self.tier * 3) as f64
        }
        pub(crate) fn shrewd(&self) -> f64 {
            self.wits.max(self.tier * 3) as f64
        }
    }

    /// Words for how a check went, per kind: what they try, then success, partial, failure.
    fn words(kind: &str) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
        Some(match kind {
            "sneak" => {
                ("tries to move unseen", "nobody notices", "it works, but someone senses something is off without knowing what", "someone notices")
            }
            "hide" => ("tries to hide", "stays hidden", "stays hidden, but someone starts looking around", "is spotted"),
            "steal" => ("tries to steal {from}", "nobody notices", "gets away with it, but someone senses something is off", "is caught in the act"),
            "pick" => ("tries to pick {t}", "it gives", "it gives, but slowly and with noise", "it won't give"),
            "persuade" => ("tries to persuade {t}", "{T} is convinced", "{T} agrees, but wants something in return", "{T} isn't convinced"),
            "deceive" => ("tries to deceive {t}", "{T} believes it", "{T} goes along with it, but stays suspicious", "{T} doesn't believe it"),
            "intimidate" => ("tries to intimidate {t}", "{T} gives in", "{T} gives in, but will hold a grudge", "{T} isn't cowed"),
            "bargain" => ("haggles with {t}", "{T} agrees to better terms", "{T} gives a little ground and nothing more", "{T} won't budge"),
            "climb" => ("tries to climb{ t}", "makes it", "makes it, but slowly and scraped up", "can't make it"),
            "jump" => ("tries to jump{ t}", "makes it", "makes it, but lands badly", "falls short"),
            "swim" => ("tries to swim{ t}", "makes it", "makes it, exhausted", "can't make headway"),
            "force" => ("tries to force{ t}", "it gives way", "it gives way, loudly", "it holds"),
            "track" => ("tries to follow the trail {of}", "picks up the trail", "finds a faint trail that's hard to follow", "loses the trail"),
            "flee" => ("tries to get away", "gets away", "gets away, but not cleanly", "can't get away"),
            _ => return None,
        })
    }

    pub(crate) fn verdict(d: Degree, ok: &str, partial: &str, bad: &str) -> String {
        match d {
            Degree::CriticalSuccess => format!("critical success, {ok}, and it goes better than hoped"),
            Degree::Success => format!("success, {ok}"),
            Degree::Partial => format!("partial success, {partial}"),
            Degree::Failure => format!("failure, {bad}"),
            Degree::CriticalFailure => format!("critical failure, {bad}, and it goes badly wrong"),
        }
    }

    /// Fills {t} (the target, or "it"), {T} (capitalized for sentence starts), and the optional
    /// forms "{ t}", {from} and {of}, which vanish when there's no target.
    fn fill(s: &str, target: Option<&str>) -> String {
        let t = target.unwrap_or("it");
        let cap = {
            let mut c = t.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        };
        s.replace("{the}", &the(t))
            .replace("{ t}", &target.map(|t| format!(" {t}")).unwrap_or_default())
            .replace("{from}", &target.map(|t| format!("from {t}")).unwrap_or_default())
            .replace("{of}", &target.map(|t| format!("of {t}")).unwrap_or_default())
            .replace("{T}", &cap)
            .replace("{t}", t)
            .trim_end()
            .to_string()
    }

    /// "the tallow candle" for "tallow candle"; names and phrases that already have one stay as they are.
    pub(crate) fn the(name: &str) -> String {
        let lower = name.to_lowercase();
        let has = ["the ", "a ", "an ", "his ", "her ", "their ", "my ", "some "].iter().any(|a| lower.starts_with(a));
        if has || name.chars().next().is_some_and(char::is_uppercase) { name.to_string() } else { format!("the {name}") }
    }

    /// The word for how someone is after taking a hit. A hit that barely mattered still shows.
    pub(crate) fn after_hit(health: i32) -> &'static str {
        match condition(health, true) {
            "unhurt" => "only grazed",
            c => c,
        }
    }

    /// What a blow did.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Harm {
        None,
        Hurt,
        /// Beaten senseless and out of the fight, but alive (fists, a brawl).
        Out,
        Dead,
    }

    /// Words of a name that can say whose side someone is on ("Kiln" in "Kiln's men"): four letters
    /// or more, never a word for a place or a place of work, so a Dock Master doesn't take up a Dock
    /// Thug's fight for sharing "dock", nor the Mill Keeper the Mill Bandits'.
    fn side_words(name: &str) -> Vec<String> {
        // On top of the kinds of place `place_words` already knows (dock, mill, harbor, market...).
        const PLACES: [&str; 12] = ["town", "city", "village", "port", "district", "quarter", "fort", "castle", "ward", "camp", "farm", "forge"];
        let (_, kinds) = build::place_words(name);
        name.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 4 && !PLACES.contains(w) && !kinds.contains(w.trim_end_matches('s')))
            .map(String::from)
            .collect()
    }

    /// How someone's feelings toward the player change how hard they are to talk around.
    pub(crate) fn attitude_shift(attitude: &str) -> f64 {
        let a = attitude.to_lowercase();
        let has = |w: &[&str]| w.iter().any(|x| a.contains(x));
        if has(&["hostile", "furious", "hate", "angry", "enraged"]) {
            3.0
        } else if has(&["suspicious", "wary", "distrust", "cold", "annoyed"]) {
            1.0
        } else if has(&["friendly", "warm", "fond", "grateful", "loyal", "trust", "love"]) {
            -2.0
        } else {
            0.0
        }
    }

    impl World {
        /// Makes sure the story has a player character standing somewhere, so the interpreter and
        /// tracker have a scene. Story setup, so call it with no turn set (it's never undone).
        pub fn ensure_player(&self, name: &str, place: &str) -> Result<i64> {
            let player = match self.player()? {
                Some(p) => p,
                None => self.add_entity("player", name, None, 2)?,
            };
            if self.entity_location(player)?.is_none() {
                let loc = self.add_location(None, "region", place, 0, "story")?;
                self.move_entity(player, loc)?;
                self.learn("location", loc, "known")?;
            }
            Ok(player)
        }

        pub(crate) fn body(&self, id: i64) -> Result<Body> {
            self.db
                .query_row(
                    "SELECT id, name, kind, tier, health, count, perception, wits, hostile, aware, stamina FROM entities WHERE id = ?1",
                    params![id],
                    |r| {
                        Ok(Body {
                            id: r.get(0)?,
                            name: r.get(1)?,
                            kind: r.get(2)?,
                            tier: r.get(3)?,
                            health: r.get(4)?,
                            count: r.get(5)?,
                            perception: r.get(6)?,
                            wits: r.get(7)?,
                            hostile: r.get(8)?,
                            aware: r.get(9)?,
                            stamina: r.get(10)?,
                        })
                    },
                )
                .map_err(err)
        }

        /// When a fight breaks out here, who joins it against the player: anyone already set against
        /// them, and anyone who stands with someone fighting the player (same faction, or named as
        /// theirs, like "Kiln's men" beside Darya Kiln). Companions never turn. Returns a line per side
        /// that joins.
        fn rally(&self, location: i64, player: i64, struck: Option<i64>) -> Result<Vec<String>> {
            let party: Vec<i64> = self.party_with()?.iter().map(|m| m.id).collect();
            let here: Vec<Body> = self.others_here(location, player)?.into_iter().filter(|b| b.health > 0 && !party.contains(&b.id)).collect();
            let faction = |id: i64| {
                self.db.query_row("SELECT faction_id FROM entities WHERE id = ?1", params![id], |r| r.get::<_, Option<i64>>(0)).map_err(err)
            };
            // Whoever is fighting the player, and whoever the player struck this turn, even if that
            // blow killed them.
            let mut fighting: Vec<Body> = here.iter().filter(|b| b.hostile && b.aware).cloned().collect();
            if let Some(b) = struck.filter(|id| !fighting.iter().any(|f| f.id == *id) && !party.contains(id)) {
                fighting.push(self.body(b)?);
            }
            if fighting.is_empty() {
                return Ok(Vec::new());
            }
            let mut sides: Vec<Option<i64>> = Vec::new();
            let mut names: Vec<String> = Vec::new();
            for b in &fighting {
                sides.push(faction(b.id)?);
                names.extend(side_words(&b.name));
            }
            let mut lines = Vec::new();
            for b in here.iter().filter(|b| !(b.hostile && b.aware)) {
                let theirs = || -> Result<bool> {
                    let f = faction(b.id)?;
                    if f.is_some() && sides.contains(&f) {
                        return Ok(true);
                    }
                    Ok(side_words(&b.name).iter().any(|w| names.iter().any(|n| n == w || w.strip_suffix('s') == Some(n.as_str()))))
                };
                if b.hostile || theirs()? {
                    self.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                    lines.push(format!("{} {} the fight.", b.name, if b.count > 1 || b.kind == "group" { "join" } else { "joins" }));
                }
            }
            Ok(lines)
        }

        /// Everyone alive here besides the player, noticed by the player or not.
        pub(crate) fn others_here(&self, location: i64, player: i64) -> Result<Vec<Body>> {
            let ids: Vec<i64> = {
                let mut stmt = self.db.prepare("SELECT id FROM entities WHERE location_id = ?1 AND alive = 1 AND id != ?2").map_err(err)?;
                let rows = stmt.query_map(params![location, player], |r| r.get(0)).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            ids.into_iter().map(|id| self.body(id)).collect()
        }

        pub(crate) fn gear(&self, id: i64) -> Result<i32> {
            self.db
            .query_row(
                "SELECT COALESCE(SUM(COALESCE(t.tier, i.tier)), 0) FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND i.equipped = 1",
                params![id],
                |r| r.get(0),
            )
            .map_err(err)
        }

        pub(crate) fn fighter(&self, b: &Body, advantage: i32) -> Result<Fighter> {
            // Worn out fights like wounded.
            let worn = (40 - b.stamina).max(0) / 2;
            // Poison, drink, a broken arm, a ward: they all tell in a fight.
            let affected = (self.effect_bonus(b.id)? * 3.0).round() as i32;
            Ok(Fighter {
                tier: b.tier,
                gear: self.gear(b.id)?,
                wounds: 100 - b.health.clamp(0, 100) + worn,
                count: b.count.max(1),
                advantage: advantage + affected,
            })
        }

        /// Who here might take an offer of work or company when the player names nobody: people,
        /// not beasts or enemies, not already with them, those the offer's words describe first
        /// ("a young deckhand"), then those not busy running a stall or a shop.
        pub(crate) fn pick_hand(&self, others: &[Body], words: &str) -> Result<Option<Body>> {
            let party: Vec<i64> = self.party_with()?.iter().map(|m| m.id).collect();
            let cues: Vec<String> = words.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 4).map(String::from).collect();
            let mut best: Option<(i32, Body)> = None;
            for b in others.iter().filter(|b| b.kind == "npc" && !b.hostile && b.health > 20 && !party.contains(&b.id)) {
                let about: String =
                    self.db.query_row("SELECT name || ' ' || detail FROM entities WHERE id = ?1", params![b.id], |r| r.get(0)).map_err(err)?;
                let fits = cues.iter().filter(|c| crate::npc::words::mentions(&about, c)).count() as i32;
                let busy = i32::from(self.trades(b.id)?.is_some());
                let score = fits * 2 - busy;
                if best.as_ref().is_none_or(|(s, _)| score > *s) {
                    best = Some((score, b.clone()));
                }
            }
            Ok(best.map(|b| b.1))
        }

        /// Takes harm. Groups lose members, individuals lose health. A blow that isn't lethal (fists,
        /// a brawl) can beat someone senseless but never kills: they drop out of the fight instead.
        pub(crate) fn harm(&self, b: &Body, amount: i32, lethal: bool) -> Result<Harm> {
            if amount <= 0 {
                return Ok(Harm::None);
            }
            // Fresh wounds need tending again.
            self.db.execute("UPDATE entities SET tended = 0 WHERE id = ?1", params![b.id]).map_err(err)?;
            if b.kind == "group" && b.count > 1 {
                let lost = ((amount as f64 / 50.0).round() as i32).max(if amount >= 20 { 1 } else { 0 });
                let left = (b.count - lost).max(0);
                if left > 0 {
                    self.db.execute("UPDATE entities SET count = ?2 WHERE id = ?1", params![b.id, left]).map_err(err)?;
                    return Ok(Harm::Hurt);
                }
                self.db.execute("UPDATE entities SET count = 1, health = 0, alive = 0 WHERE id = ?1", params![b.id]).map_err(err)?;
                self.drop_belongings(b.id)?;
                return Ok(Harm::Dead);
            }
            if !lethal && b.health - amount <= 5 {
                self.db.execute("UPDATE entities SET health = 5, hostile = 0, aware = 0 WHERE id = ?1", params![b.id]).map_err(err)?;
                return Ok(Harm::Out);
            }
            let health = (b.health - amount).max(0);
            self.db.execute("UPDATE entities SET health = ?2, alive = ?3 WHERE id = ?1", params![b.id, health, health > 0]).map_err(err)?;
            if health == 0 {
                self.drop_belongings(b.id)?;
            }
            Ok(if health == 0 { Harm::Dead } else { Harm::Hurt })
        }

        /// The dead don't carry anything: what they had, coins included, is lying where they fell
        /// for whoever comes along.
        pub(crate) fn drop_belongings(&self, id: i64) -> Result<()> {
            let Some(at) = self.entity_location(id)? else { return Ok(()) };
            let now = self.now()?;
            self.db
                .execute(
                    "UPDATE items SET owner_id = NULL, location_id = ?2, equipped = 0, for_sale = 0, dropped_at = ?3 WHERE owner_id = ?1",
                    params![id, at, now],
                )
                .map_err(err)?;
            // The same account `purse` would give, without opening one for someone who never had it.
            let has_purse: Option<i64> = self
                .db
                .query_row("SELECT id FROM accounts WHERE owner_kind = 'entity' AND owner_id = ?1 ORDER BY id LIMIT 1", params![id], |r| r.get(0))
                .optional()
                .map_err(err)?;
            if let Some(acct) = has_purse {
                let held = self.balance(acct)?;
                // A seller's money is mostly the shop's till, not in their pockets: playtest 4's
                // scavenger, who'd been given an inn's till, dropped 861 coppers.
                let seller: bool =
                    self.db.query_row("SELECT COUNT(*) > 0 FROM vendors WHERE entity_id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                let coins = if seller { held.min(60 + held / 10) } else { held };
                if held > coins {
                    self.transfer(acct, crate::world::economy::WORLD_ACCOUNT, held - coins, "the till, left where it was kept")?;
                }
                if coins > 0 {
                    let name: String = self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
                    self.transfer(acct, crate::world::economy::WORLD_ACCOUNT, coins, "left on the body")?;
                    self.db
                        .execute(
                            "INSERT INTO items (name, location_id, category, value, quantity, dropped_at) VALUES (?1, ?2, 'coins', ?3, 1, ?4)",
                            params![format!("{name}'s coins"), at, coins, now],
                        )
                        .map_err(err)?;
                }
            }
            // Someone who falls in front of the player drops it in plain sight.
            let player_here = match self.player()? {
                Some(p) => self.entity_location(p)? == Some(at),
                None => false,
            };
            // Where someone fell is remembered: coming back there brings it up (observe_turn).
            let fallen: Option<String> = self
                .db
                .query_row("SELECT name FROM entities WHERE id = ?1 AND kind <> 'player'", params![id], |r| r.get(0))
                .optional()
                .map_err(err)?;
            if let Some(name) = fallen {
                self.episode(id, "death", "here", &format!("{name} died here"), player_here, None)?;
            }
            if player_here {
                let dropped: Vec<i64> = {
                    let mut stmt =
                        self.db.prepare("SELECT id FROM items WHERE location_id = ?1 AND owner_id IS NULL AND dropped_at = ?2").map_err(err)?;
                    let rows = stmt.query_map(params![at, now], |r| r.get(0)).map_err(err)?;
                    rows.collect::<std::result::Result<_, _>>().map_err(err)?
                };
                for i in dropped {
                    self.learn("item", i, "noticed")?;
                }
            }
            Ok(())
        }

        /// Whether a foe breaks before striking: only once badly hurt, more likely the more the
        /// player outclasses them and the closer to death they are. People who can't outrun the
        /// player (the player is at least as strong) often surrender instead of running; beasts and
        /// groups run. A foe with nowhere to run surrenders. Rolled once per turn per foe, so a
        /// reroll of the prose keeps it.
        fn morale(&self, referee: &mut Referee, foe: &Body, player: &Body, here: i64) -> Result<Option<String>> {
            // When they'd break is their own: a plan can make them stubborn to the end.
            if foe.health > self.breaking_point(foe.id)? {
                return Ok(None);
            }
            let p = (0.3 + 0.1 * (player.tier - foe.tier).clamp(-3, 4) as f64 + if foe.health < 20 { 0.2 } else { 0.0 }).clamp(0.05, 0.9);
            if !self.happens_once(referee, &format!("morale:{}", foe.id), p)? {
                return Ok(None);
            }
            let away: Option<(i64, String)> = self
            .db
            .query_row(
                "SELECT l.id, l.name FROM routes r JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END WHERE (r.a = ?1 OR r.b = ?1) AND r.blocked = 0 ORDER BY r.id LIMIT 1",
                params![here],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
            let surrender = foe.kind == "npc" && player.tier >= foe.tier && self.happens_once(referee, &format!("surrender:{}", foe.id), 0.6)?;
            match (surrender, away) {
                (false, Some((to, name))) => {
                    self.move_entity(foe.id, to)?;
                    Ok(Some(format!("{} breaks and flees toward {name}.", foe.name)))
                }
                _ => {
                    self.db.execute("UPDATE entities SET hostile = 0 WHERE id = ?1", params![foe.id]).map_err(err)?;
                    self.db.execute("UPDATE npc_minds SET attitude = 'afraid' WHERE entity_id = ?1", params![foe.id]).map_err(err)?;
                    Ok(Some(format!("{} gives up the fight and begs for mercy.", foe.name)))
                }
            }
        }

        /// The skills that bear on a kind of action, the main one first.
        pub(crate) fn skills_for(kind: &str) -> &'static [&'static str] {
            match kind {
                "sneak" | "hide" => &["stealth"],
                "steal" => &["sleight of hand"],
                "pick" => &["lockpicking"],
                "persuade" | "bargain" => &["persuasion"],
                "deceive" | "disguise" => &["deception"],
                "intimidate" => &["intimidation"],
                "climb" | "jump" | "force" => &["athletics"],
                "flee" => &["athletics", "acrobatics"],
                "swim" => &["swimming"],
                "treat" => &["medicine"],
                "track" => &["survival"],
                "study" => &["lore"],
                "craft" => &["crafting"],
                "look" | "search" => &["perception"],
                "attack" => &["melee", "archery"],
                _ => &[],
            }
        }

        /// What someone's skill adds to a kind of action: the best of the skills that bear on it,
        /// by rank (npc.rs).
        pub(crate) fn skill_bonus(&self, id: i64, kind: &str) -> Result<f64> {
            let mut best: Option<f64> = None;
            for sk in Self::skills_for(kind) {
                let b = growth::rank_bonus(self.skill_rank(id, sk)?);
                best = Some(best.map_or(b, |x| x.max(b)));
            }
            Ok(best.unwrap_or(0.0))
        }

        /// A check that mattered teaches the skill behind it: real odds teach, sure things don't,
        /// danger teaches more. A line for the narrator when the skill grew a rank.
        pub(crate) fn learn_from(&self, who: i64, name: &str, kind: &str, odds: f64, danger: bool) -> Result<Option<String>> {
            let Some(skill) = Self::skills_for(kind).first() else { return Ok(None) };
            let gain = growth::lesson(odds) * if danger { 1.5 } else { 1.0 };
            Ok(self.practice(who, skill, gain, false, 5)?.map(|r| format!("{name} has grown {r} at {skill}.")))
        }

        /// Hardship from a fight that was a real fight: the player held their own against someone
        /// as strong or stronger, or came back from the brink. A line when it hardened them a tier.
        fn hardship(&self, pid: i64, name: &str, foe_tier: i32, my_tier: i32, my_health: i32) -> Result<Option<String>> {
            let mut amount = if foe_tier >= my_tier { 1.0 + (foe_tier - my_tier) as f64 } else { 0.0 };
            if my_health > 0 && my_health < 20 {
                amount += 2.0;
            }
            Ok(self
                .harden(pid, amount)?
                .map(|_| format!("{name} has been hardened by fights like this one: stronger, quicker and surer than before.")))
        }

        /// Violence people remember (see npc.rs): whoever started it against someone who
        /// wasn't out for blood committed a crime; killing someone who was is just a deed.
        pub(crate) fn record_violence(
            &self,
            pid: i64,
            pname: &str,
            b: &Body,
            them: &Harm,
            armed: bool,
            here: Option<i64>,
            witnesses: &[i64],
        ) -> Result<()> {
            let started_it = !b.hostile || self.started_fight(pid, b.id)?;
            let place = self.place_name(here)?;
            let fact = match them {
                Harm::Dead if started_it => Some(("killing", format!("{pname} killed {} at {place}.", b.name), 5, true)),
                Harm::Dead => Some(("deed", format!("{pname} killed {}, who was out for blood, at {place}.", b.name), 2, false)),
                _ if !b.hostile && !armed => Some(("brawl", format!("{pname} got into a fistfight with {} at {place}.", b.name), 1, false)),
                _ if !b.hostile => Some(("assault", format!("{pname} attacked {} at {place}.", b.name), 3, true)),
                _ => None,
            };
            if let Some((kind, summary, juice, crime)) = fact {
                let f = FactIn { kind: kind.into(), summary, actor: Some(pid), victim: Some(b.id), location: here, juice, crime };
                self.witnessed(&f, witnesses)?;
            }
            Ok(())
        }

        pub(crate) fn greed(&self, id: i64) -> Result<f64> {
            Ok(self
                .db
                .query_row("SELECT greed FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(err)?
                .unwrap_or(50) as f64)
        }

        /// A haggle with this vendor earlier in the turn (or the turn before) moves the price, once.
        pub(crate) fn haggled(&self, vendor: i64, price: i64, buying: bool) -> Result<i64> {
            self.haggled_price(vendor, price, buying, true)
        }

        /// `haggled`, but `spend` false only looks: a price asked about keeps the haggle for the
        /// purchase that follows.
        fn haggled_price(&self, vendor: i64, price: i64, buying: bool, spend: bool) -> Result<i64> {
            let key = format!("haggle:{vendor}");
            let Some(d) = self.meta(&key)? else { return Ok(price) };
            if spend {
                self.db.execute("DELETE FROM meta WHERE key = ?1", params![key]).map_err(err)?;
            }
            let f = match (Degree::parse(&d), buying) {
                (Degree::CriticalSuccess, true) => 0.8,
                (Degree::Success, true) => 0.9,
                (Degree::Partial, true) => 0.97,
                (Degree::CriticalFailure, true) => 1.1,
                (Degree::CriticalSuccess, false) => 1.25,
                (Degree::Success, false) => 1.12,
                (Degree::Partial, false) => 1.03,
                (Degree::CriticalFailure, false) => 0.9,
                _ => 1.0,
            };
            Ok((price as f64 * f).round().max(1.0) as i64)
        }

        pub(crate) fn has_equipped(&self, id: i64) -> Result<bool> {
            let n: i64 =
                self.db.query_row("SELECT COUNT(*) FROM items WHERE owner_id = ?1 AND equipped = 1", params![id], |r| r.get(0)).map_err(err)?;
            Ok(n > 0)
        }

        /// The interpreter's scene: where the player is and what they know about it, plus what they
        /// carry, all by short local ids.
        pub fn scene(&self) -> Result<Scene> {
            let mut s = Scene::default();
            let Some(p) = self.player()? else { return Ok(s) };
            s.player = Some(p);
            let mut next = 0;
            let mut push = |s: &mut Scene, kind: Kind, id: i64, name: String, attitude: String, qty: i64, equipped: bool| {
                next += 1;
                s.things.push(Thing { local: next, kind, id, name, attitude, qty, equipped, far: false, owner: None });
            };
            if let Some(loc) = self.entity_location(p)? {
                let v = self.view(loc)?;
                s.here = Some((loc, v.name.clone()));
                push(&mut s, Kind::Here, loc, v.name.clone(), String::new(), 0, false);
                let mut seen = std::collections::HashSet::new();
                for e in v.exits.iter().filter(|e| e.state != SENSED) {
                    if seen.insert(e.to) {
                        push(&mut s, Kind::Exit, e.to, e.to_name.clone(), String::new(), 0, false);
                        // Doorways and passages are steps inside, and so is a short walk to another
                        // spot in the same town; anything else is a road.
                        let far =
                            !matches!(e.terrain.as_str(), "door" | "passage") && (self.route_km(e.route)? > STEP_KM || !self.same_town(loc, e.to)?);
                        if let Some(t) = s.things.last_mut() {
                            t.far = far;
                        }
                    }
                }
                for e in v.entities.iter().filter(|e| e.state != SENSED && e.condition != "dead") {
                    let attitude: String = self
                        .db
                        .query_row("SELECT attitude FROM npc_minds WHERE entity_id = ?1", params![e.id], |r| r.get(0))
                        .optional()
                        .map_err(err)?
                        .unwrap_or_else(|| if e.hostile { "hostile".into() } else { "neutral".into() });
                    push(&mut s, Kind::Person, e.id, e.name.clone(), attitude, e.count as i64, false);
                }
                for i in v.items.iter().filter(|i| i.state != SENSED) {
                    push(&mut s, Kind::Item, i.id, i.name.clone(), String::new(), 1, false);
                }
                for f in v.features.iter().filter(|f| f.state != SENSED) {
                    push(&mut s, Kind::Feature, f.id, f.name.clone(), String::new(), 0, false);
                }
                // What the vendors the player can see are selling.
                for e in v.entities.iter().filter(|e| e.state != SENSED && e.condition != "dead" && !e.hostile) {
                    if self.trades(e.id)?.is_some() {
                        s.trades = true;
                    }
                    for (item, name, _) in self.wares_of(e.id)? {
                        push(&mut s, Kind::Ware, item, name, e.name.clone(), 1, false);
                        if let Some(t) = s.things.last_mut() {
                            t.owner = Some(e.id);
                        }
                    }
                }
                s.in_combat = self.danger_lock(loc)?;
                let with: Vec<i64> = self.party_with()?.iter().map(|m| m.id).collect();
                s.party = s.things.iter().filter(|t| t.kind == Kind::Person && with.contains(&t.id)).map(|t| t.local).collect();
            }
            let carried: Vec<(i64, String, i64, bool)> = {
                let mut stmt = self.db.prepare("SELECT id, name, quantity, equipped FROM items WHERE owner_id = ?1 ORDER BY id").map_err(err)?;
                let rows = stmt.query_map(params![p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (id, name, qty, equipped) in carried {
                push(&mut s, Kind::Carried, id, name, String::new(), qty, equipped);
            }
            let abilities: Vec<(i64, String)> = {
                let mut stmt = self.db.prepare("SELECT id, name FROM abilities WHERE entity_id = ?1 ORDER BY id").map_err(err)?;
                let rows = stmt.query_map(params![p], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            for (id, name) in abilities {
                push(&mut s, Kind::Ability, id, name, String::new(), 0, false);
            }
            if let Some((here, _)) = s.here.clone() {
                for (id, name, town) in self.known_places(here, &s)? {
                    push(&mut s, Kind::Place, id, name, town, 0, false);
                }
            }
            Ok(s)
        }

        /// The places elsewhere the player character knows of, for "travel" by id: every town, and
        /// every other place they've been to or learned of. Not here and not the exits (those are
        /// listed already). Each with the town it's in (a town is in itself, the wilds in none).
        /// This town's places first, then the newest, at most PLACES_MAX.
        fn known_places(&self, here: i64, scene: &Scene) -> Result<Vec<(i64, String, String)>> {
            let listed: std::collections::HashSet<i64> =
                scene.things.iter().filter(|t| matches!(t.kind, Kind::Here | Kind::Exit)).map(|t| t.id).collect();
            let rows: Vec<(i64, String)> = {
                let mut stmt = self
                .db
                .prepare(
                    "SELECT l.id, l.name FROM locations l WHERE l.kind != 'waypoint' AND (l.kind = 'settlement' OR l.origin = 'authored' OR l.visited = 1
                     OR EXISTS (SELECT 1 FROM knowledge k WHERE k.subject = 'location' AND k.subject_id = l.id AND k.state = 'known')) ORDER BY l.id DESC",
                )
                .map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            // Which town each is in, worked out from one read of the map instead of a query per place
            // (the same walk up the parents as `town_of`: itself first, at most twelve places up).
            let map: std::collections::HashMap<i64, (Option<i64>, bool, String)> = {
                let mut stmt = self.db.prepare("SELECT id, parent_id, kind = 'settlement', name FROM locations").map_err(err)?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            let town_of = |id: i64| -> Option<i64> {
                let mut cur = id;
                for _ in 0..12 {
                    let (parent, settlement, _) = map.get(&cur)?;
                    if *settlement {
                        return Some(cur);
                    }
                    cur = (*parent)?;
                }
                None
            };
            let my_town = town_of(here);
            let mut out: Vec<(bool, i64, String, String)> = Vec::new();
            for (id, name) in rows.into_iter().filter(|(id, n)| !listed.contains(id) && !n.trim().is_empty()) {
                let town = town_of(id);
                let town_name = town.and_then(|t| map.get(&t)).map(|t| t.2.clone()).unwrap_or_default();
                out.push((town.is_some() && town == my_town, id, name, town_name));
            }
            // Same town first; within each, newest first (the query's order, kept by a stable sort).
            out.sort_by_key(|(same, ..)| !*same);
            Ok(out.into_iter().take(PLACES_MAX).map(|(_, id, name, town)| (id, name, town)).collect())
        }

        /// How often this has failed within the last day. Coming at it another way, in words that share
        /// nothing with the last try, is a fresh attempt. The very same action resolved over (`roll` is
        /// the key of its dice) counts what came before it, never itself.
        fn tries_before(&self, key: &str, roll: &str, how: &str) -> Result<i64> {
            let Some(last) = self.meta(key)? else { return Ok(0) };
            let mut parts = last.splitn(5, '|');
            let mut number = || parts.next().and_then(|p| p.parse::<i64>().ok()).unwrap_or(0);
            let (fails, at, before) = (number(), number(), number());
            if parts.next() == Some(format!("{}:{roll}", self.turn).as_str()) {
                return Ok(before);
            }
            if self.now()? - at > crate::world::clock::DAY {
                return Ok(0);
            }
            let (was, now) = (telling_words(parts.next().unwrap_or("")), telling_words(how));
            Ok(if !was.is_empty() && !now.is_empty() && was.is_disjoint(&now) { 0 } else { fails })
        }

        fn note_try(&self, key: &str, roll: &str, how: &str, before: i64, fails: i64) -> Result<()> {
            if fails == 0 && self.meta(key)?.is_none() {
                return Ok(());
            }
            self.set_meta(key, &format!("{fails}|{}|{before}|{}:{roll}|{how}", self.now()?, self.turn))
        }

        /// Resolves the player's turn against the world. Call with the turn set to the player's
        /// message, so every change and roll is journaled under it.
        pub fn resolve_turn(&self, referee: &mut Referee, scene: &Scene, intent: &Intent) -> Result<Resolution> {
            // All of the turn or none of it: a turn that failed partway would be tried again on top of
            // what it had already done.
            let tx = self.tx()?;
            let out = self.resolve_actions(referee, scene, intent)?;
            tx.commit().map_err(err)?;
            Ok(out)
        }

        fn resolve_actions(&self, referee: &mut Referee, scene: &Scene, intent: &Intent) -> Result<Resolution> {
            let mut out = Resolution::default();
            let Some(pid) = scene.player else { return Ok(out) };
            if intent.ooc {
                return Ok(out);
            }
            // Whatever the player does now, they're up and about unless they rest again, and they
            // feel the way they showed (or as before, if they didn't show it).
            self.set_resting("")?;
            self.set_mood(&intent.mood)?;
            // A turn that travels is resolved in passes: what's done here, then what's done where it
            // arrives. Only the first pass starts the turn over; a later one keeps what the first
            // settled (a rest taken, a cure allowed, a fight fought, when the turn began), and rolls
            // under keys of its own so its checks never reuse the first pass's dice. A turn resolved
            // again from scratch (an edited message) has had all of it undone first, so it starts at
            // the first pass again.
            let turn = self.turn.clone();
            let pass: i64 = if !turn.is_empty() && self.meta("resolved_turn")?.as_deref() == Some(turn.as_str()) {
                self.meta("resolve_pass")?.and_then(|v| v.parse().ok()).unwrap_or(0) + 1
            } else {
                0
            };
            let first = pass == 0;
            self.set_meta("resolve_pass", &pass.to_string())?;
            if first {
                self.set_meta("cured_ok", "0")?;
                self.forget_theft()?;
                // Which turn the narration about to be written answers: the tracker won't add money to
                // the player's purse on top of what this turn already settled (delta::player_paid_this_turn).
                self.set_meta("resolved_turn", &turn)?;
                self.set_meta("turn_began", &self.now()?.to_string())?;
                if self.meta("rested")?.as_deref() == Some("1") {
                    self.set_meta("rested", "0")?;
                }
            }
            let mut held: std::collections::HashSet<i64> = std::collections::HashSet::new();
            let mut me = self.body(pid)?;
            let pname = me.name.clone();
            let mut fought = false;
            let mut fled = false;
            let mut defending = false;
            let mut knocked_out = false;
            // People the player started a fistfight with this turn: they fight back with fists.
            let mut brawlers = std::collections::HashSet::new();
            // Whom the player went for, so companions go for them too.
            let mut focus: Option<i64> = None;
            let player_id = pid;

            // An action's own words, then the player's whole message, for how many of a thing they mean.
            let asked = |a: &Action| format!("{} {} then {}", a.how, a.target_name.clone().unwrap_or_default(), intent.words);

            // Haggling comes before the deal it's about, however the player ordered it.
            let trading = intent.actions.iter().any(|a| matches!(a.kind.as_str(), "buy" | "sell"));
            let mut order: Vec<(usize, &Action)> = intent.actions.iter().enumerate().collect();
            if trading {
                order.sort_by_key(|(_, a)| if a.kind == "bargain" { 0 } else { 1 });
            }
            for (i, a) in order {
                if out.player_died || knocked_out {
                    break;
                }
                referee.certain = a.done && OWN_DEEDS.contains(&a.kind.as_str());
                me = self.body(pid)?;
                // A companion told to do it does it instead, with their own body and skills.
                let actor = a.by.and_then(|l| scene.thing(l)).filter(|t| t.kind == Kind::Person && scene.party.contains(&t.local)).map(|t| t.id);
                let (pid, pname, me) = match actor {
                    Some(id) if self.body(id)?.health > 5 => {
                        let b = self.body(id)?;
                        (id, b.name.clone(), b)
                    }
                    _ => (pid, pname.clone(), me.clone()),
                };
                let here = self.entity_location(pid)?;
                let others = match here {
                    Some(l) => self.others_here(l, pid)?,
                    None => Vec::new(),
                };
                let foes: Vec<&Body> = others.iter().filter(|b| b.hostile && b.aware).collect();
                let target = a.target.and_then(|t| scene.thing(t));
                let tname = target.map(|t| t.name.clone()).or_else(|| a.target_name.clone());
                // Something on sale stands for the person selling it (haggling over the rum is haggling with Oda).
                let person = target
                    .filter(|t| t.kind == Kind::Person)
                    .and_then(|t| others.iter().find(|b| b.id == t.id))
                    .or_else(|| target.filter(|t| t.kind == Kind::Ware).and_then(|t| t.owner).and_then(|o| others.iter().find(|b| b.id == o)));
                let ability = (me.tier * 3) as f64 - ((100 - me.health.clamp(0, 100)) / 25) as f64 + self.skill_bonus(pid, &a.kind)?
                    - body::fatigue_penalty(me.stamina)
                    + self.effect_bonus(pid)?;
                let how = if a.how.trim().is_empty() { String::new() } else { format!(" ({})", a.how.trim()) };
                let dark = match here {
                    Some(l) => clock::is_dark(self.now()?) && matches!(self.location_kind(l)?.as_str(), "wilds" | "waypoint" | "region" | "dungeon"),
                    None => false,
                };
                // Only advantages that are real count.
                let claims = |e: &str| a.edge.iter().any(|x| x == e);
                let surprise = claims("surprise") && person.is_some_and(|b| !b.aware);
                let unseen = claims("hidden") && !others.iter().any(|b| b.aware);
                let stealthy = matches!(a.kind.as_str(), "sneak" | "hide" | "steal");
                // Rain, fog and storms outdoors hide people as well as darkness does.
                let cover = stealthy
                    && here
                        .map(|l| {
                            self.location_kind(l)
                                .map(|k| {
                                    matches!(
                                        k.as_str(),
                                        "wilds"
                                            | "road"
                                            | "waypoint"
                                            | "region"
                                            | "settlement"
                                            | "district"
                                            | "street"
                                            | "square"
                                            | "market"
                                            | "dock"
                                            | "yard"
                                    )
                                })
                                .unwrap_or(false)
                        })
                        .unwrap_or(false)
                    && self.weather_cover()?;
                let bonus = if surprise { 3.0 } else { 0.0 }
                    + if unseen && stealthy { 2.0 } else { 0.0 }
                    + if claims("darkness") && dark && stealthy { 2.0 } else { 0.0 }
                    + if cover { 1.5 } else { 0.0 };
                let key = if first { format!("a{i}") } else { format!("p{pass}a{i}") };

                // Someone held captive goes nowhere until they're out.
                if let Some(b) = person
                    && let Some(line) =
                        self.with_captive(referee, &key, &me, (me.tier * 3) as f64 + self.skill_bonus(pid, "sneak")? + bonus, b, &a.kind, &asked(a))?
                {
                    out.lines.push(line);
                    continue;
                }

                match a.kind.as_str() {
                    "move" => {
                        let Some(t) = target.filter(|t| t.kind == Kind::Exit) else { continue };
                        if !foes.is_empty() && !fled {
                            // Walking away from people trying to kill you is running.
                            let hardest = foes.iter().map(|b| (b.tier * 3) as f64).fold(0.0, f64::max);
                            self.exert(pid, 10)?;
                            let c = self.check_once(referee, &key, ability, hardest + if me.stamina < 10 { 3.0 } else { 0.0 })?;
                            if !c.degree.succeeded() {
                                out.lines.push(format!("{pname} tries to get away to {}: {}", t.name, verdict(c.degree, "", "", "can't get away")));
                                continue;
                            }
                            fled = true;
                        }
                        // Heading for the town they're already in is staying put; heading into a town
                        // or other area from outside is arriving at the spot the way in reaches.
                        let from = self.entity_location(pid)?;
                        if let Some(f) = from
                            && f != t.id
                            && self.town_of(f)? == Some(t.id)
                        {
                            out.lines.push(format!("{pname} is already in {}, at {}.", t.name, self.location_name(f)?));
                            continue;
                        }
                        let via = t.id;
                        let t = match self.entry_spot(t.id)? {
                            Some(spot) => Thing { id: spot, name: self.location_name(spot)?, ..t.clone() },
                            None => t.clone(),
                        };
                        let t = &t;
                        // A walk across town takes its few minutes; a doorway takes none.
                        let walk = match from {
                            Some(f) => self.km_between(f, t.id)?.or(self.km_between(f, via)?).unwrap_or(0.0),
                            None => 0.0,
                        };
                        self.move_entity(pid, t.id)?;
                        let minutes = (walk / 4.5 * 60.0).round() as i64;
                        if minutes >= 1 {
                            self.advance(minutes)?;
                        }
                        let found = self.enter(referee, t.id, me.perception.max(me.tier * 3) as f64, false)?;
                        let mut line = format!("{pname} goes to {}.", t.name);
                        let noticed: Vec<String> =
                            found.iter().filter(|r| r.state != SENSED && r.subject != "location").map(|r| r.name.clone()).collect();
                        if !noticed.is_empty() {
                            line += &format!(" Noticed there: {}.", noticed.join(", "));
                        }
                        if found.iter().any(|r| r.state == SENSED) {
                            line += " Something there feels off.";
                        }
                        out.lines.push(line);
                        for id in self.ambushers(referee, t.id, me.perception.max(me.tier * 3) as f64)? {
                            let b = self.body(id)?;
                            out.lines.push(format!("{} was lying in wait and strikes first.", b.name));
                        }
                    }
                    "take" => {
                        if let Some(t) = target.filter(|t| t.kind == Kind::Item) {
                            // Coins lying about go into the purse; money only lives in the ledger.
                            let (cat, value): (String, i64) = self
                                .db
                                .query_row("SELECT category, value FROM items WHERE id = ?1", params![t.id], |r| Ok((r.get(0)?, r.get(1)?)))
                                .map_err(err)?;
                            if cat == "coins" {
                                self.db.execute("DELETE FROM items WHERE id = ?1", params![t.id]).map_err(err)?;
                                let purse = self.purse(player_id)?;
                                self.transfer(crate::world::economy::WORLD_ACCOUNT, purse, value, "picked up")?;
                                out.lines.push(format!(
                                    "{pname} takes {}: {}. {} now has {}.",
                                    t.name,
                                    self.money(value)?,
                                    self.body_name(player_id)?,
                                    self.money(self.balance(purse)?)?
                                ));
                                continue;
                            }
                            let (n, have) = self.asked_for(t.id, &t.name, &asked(a))?;
                            self.hand_over(t.id, n, To::Person(pid))?;
                            out.lines.push(format!("{pname} takes {}.", some_of(&t.name, n, have)));
                        }
                    }
                    "drop" => {
                        let item = target
                            .filter(|t| t.kind == Kind::Carried)
                            .or_else(|| a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried));
                        if let (Some(t), Some(l)) = (item, here) {
                            let (n, have) = self.asked_for(t.id, &t.name, &asked(a))?;
                            let lying = self.hand_over(t.id, n, To::Ground(l))?;
                            if n < have {
                                self.settle_stack(t.id)?;
                            }
                            // They know where they put it.
                            self.learn("item", lying, KNOWN)?;
                            out.lines.push(format!("{pname} drops {}.", some_of(&t.name, n, have)));
                        }
                    }
                    "give" => {
                        let item = a
                            .with
                            .and_then(|w| scene.thing(w))
                            .filter(|t| t.kind == Kind::Carried)
                            .or_else(|| target.filter(|t| t.kind == Kind::Carried));
                        if let (Some(it), Some(b)) = (item, person) {
                            let (n, have) = self.asked_for(it.id, &it.name, &asked(a))?;
                            self.hand_over(it.id, n, To::Person(b.id))?;
                            if n < have {
                                self.settle_stack(it.id)?;
                            }
                            out.lines.push(format!("{pname} gives {} to {}.", some_of(&it.name, n, have), b.name));
                        } else if item.is_none() {
                            // Money handed over: as much as they said, if they have it. To someone the
                            // world doesn't track (a beggar in passing), it's simply gone from the purse.
                            let stranger = a.target_name.clone().map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
                            let to = match (person, &stranger) {
                                (Some(b), _) => Some((b.name.clone(), Some(b.id))),
                                (None, Some(n)) => Some((n.clone(), None)),
                                _ => None,
                            };
                            let coins: Vec<(String, i64)> = self.coins()?;
                            let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                            if let (Some((name, id)), Some(amount)) = (to, crate::world::holdings::parse_money(&words, &coins)) {
                                let purse = self.purse(pid)?;
                                let have = self.balance(purse)?;
                                if have < amount {
                                    out.lines.push(format!(
                                        "{pname} means to give {name} {}, but only has {}.",
                                        self.money(amount)?,
                                        self.money(have)?
                                    ));
                                } else {
                                    let into = match id {
                                        Some(b) => self.purse(b)?,
                                        None => crate::world::economy::WORLD_ACCOUNT,
                                    };
                                    self.transfer(purse, into, amount, "given")?;
                                    out.lines.push(format!(
                                        "{pname} gives {name} {}; {pname} has {} left.",
                                        self.money(amount)?,
                                        self.money(self.balance(purse)?)?
                                    ));
                                }
                            }
                        }
                    }
                    "equip" | "unequip" => {
                        let on = a.kind == "equip";
                        if let Some(t) = target
                            .filter(|t| t.kind == Kind::Carried)
                            .or_else(|| a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried))
                        {
                            self.db.execute("UPDATE items SET equipped = ?2 WHERE id = ?1", params![t.id, on]).map_err(err)?;
                        }
                    }
                    "search" => {
                        if let Some(l) = here {
                            let found = self.enter(referee, l, me.perception.max(me.tier * 3) as f64, true)?;
                            let names: Vec<String> =
                                found.iter().filter(|r| r.state != SENSED && r.subject != "location").map(|r| r.name.clone()).collect();
                            let mut line = if names.is_empty() {
                                format!("{pname} searches carefully and finds nothing new.")
                            } else {
                                format!("{pname} searches carefully and finds: {}.", names.join(", "))
                            };
                            if found.iter().any(|r| r.state == SENSED) {
                                line += " Something still feels off.";
                            }
                            out.lines.push(line);
                        }
                    }
                    "defend" => defending = true,
                    "use" => {
                        // Eating and drinking what they carry; anything else is the narrator's to play.
                        let Some(t) = a
                            .with
                            .and_then(|w| scene.thing(w))
                            .filter(|t| t.kind == Kind::Carried)
                            .or_else(|| target.filter(|t| t.kind == Kind::Carried))
                        else {
                            continue;
                        };
                        let (category, _, _) = self.item_price_basis(t.id)?;
                        if matches!(category.as_str(), "food" | "drink" | "medicine") {
                            // How good it is, read before the last one is used up and gone.
                            let (qty, quality): (i64, i32) = self
                                .db
                                .query_row("SELECT quantity, quality FROM items WHERE id = ?1", params![t.id], |r| Ok((r.get(0)?, r.get(1)?)))
                                .map_err(err)?;
                            if qty > 1 {
                                self.db.execute("UPDATE items SET quantity = quantity - 1 WHERE id = ?1", params![t.id]).map_err(err)?;
                                self.settle_stack(t.id)?;
                            } else {
                                self.db.execute("DELETE FROM items WHERE id = ?1", params![t.id]).map_err(err)?;
                            }
                            if category == "medicine" {
                                // A remedy works on whoever takes it: poison and sickness ease, wounds close a little.
                                let patient = person.map(|b| b.id).unwrap_or(pid);
                                let cured = self.cure(patient, "", if quality >= 50 { &["poison", "sickness", "infection"] } else { &["poison"] })?;
                                self.tend(patient, 3)?;
                                self.set_meta("cured_ok", "1")?;
                                let who = person.map(|b| b.name.clone()).unwrap_or_else(|| pname.clone());
                                out.lines.push(format!(
                                    "{pname} uses the {} on {who}{}.",
                                    t.name,
                                    if cured > 0 { ", and it takes effect" } else { "" }
                                ));
                            } else {
                                self.consume(pid, &category, &t.name)?;
                                out.lines.push(format!("{pname} {} the {}.", if category == "food" { "eats" } else { "drinks" }, t.name));
                            }
                        }
                    }
                    "craft" => {
                        let Some(l) = here else { continue };
                        let words = format!("{} {}", a.target_name.clone().unwrap_or_default(), a.how).trim().to_string();
                        let with = a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried).map(|t| (t.id, t.name.clone()));
                        out.lines.extend(self.craft(referee, &key, pid, &pname, l, &words, with, ability, !foes.is_empty())?);
                    }
                    "disguise" => {
                        let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default()).to_lowercase();
                        if crate::npc::words::any(
                            &words,
                            &["take off", "take it off", "remove", "drop the", "shed", "stop pretending", "out of the disguise", "out of disguise"],
                        ) {
                            if self.drop_disguise()? {
                                out.lines.push(format!("{pname} drops the disguise."));
                            }
                            continue;
                        }
                        // How good it is: the attempt, against the sharpest eyes here if any are watching.
                        let watchers = others.iter().map(|b| b.sharp()).fold(f64::MIN, f64::max);
                        let skill = growth::rank_bonus(self.skill_rank(pid, "deception")?);
                        let base = ability + bonus;
                        let degree = if watchers > f64::MIN { self.check_once(referee, &key, base, watchers + 1.0)?.degree } else { Degree::Success };
                        let as_what = a.how.trim().trim_start_matches("as ").to_string();
                        let as_what = if as_what.is_empty() { a.target_name.clone().unwrap_or_else(|| "someone else".into()) } else { as_what };
                        match degree {
                            Degree::Failure | Degree::CriticalFailure => {
                                out.lines.push(format!("{pname} tries to pass as {as_what}: someone sees through it at once."));
                                for b in &others {
                                    self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                                }
                            }
                            d => {
                                let score = base
                                    + skill * 0.5
                                    + match d {
                                        Degree::CriticalSuccess => 4.0,
                                        Degree::Success => 2.0,
                                        _ => 0.0,
                                    };
                                self.put_on_disguise(&as_what, score)?;
                                out.lines.push(format!(
                                    "{pname} passes as {as_what}{}.",
                                    if d == Degree::Partial { ", though it wouldn't bear a close look" } else { "" }
                                ));
                            }
                        }
                        out.lines.extend(self.learn_from(pid, &pname, "disguise", 0.5, !foes.is_empty())?);
                    }
                    "attack" => {
                        // At no one in particular ("I finish whatever is still coming at me"): the
                        // nearest enemy still in it, or nobody left to fight. Playtest 4 resolved
                        // nothing, and the story killed a bystander instead.
                        let Some(b) = person.or_else(|| if target.is_none() { foes.first().copied() } else { None }) else {
                            if target.is_none() {
                                out.lines.push(format!("{pname} is ready to fight, but nobody here is fighting them."));
                            }
                            continue;
                        };
                        fought = true;
                        focus = Some(b.id);
                        // Fists are a brawl, not a killing: nobody dies from a punch, and whoever
                        // starts swinging back at fists swings fists too.
                        let armed = a.with.is_some() || self.has_equipped(pid)?;
                        let slain = a.kills && b.tier <= ORDINARY;
                        if !armed && !slain && !b.hostile {
                            brawlers.insert(b.id);
                        }
                        // Someone fighting all out leaves openings; someone fighting defensively doesn't.
                        let (_, open) = self.stance_edges(b.id)?;
                        let attacker =
                            self.fighter(&me, if surprise { 15 } else { 0 } + (2.0 * self.skill_bonus(pid, "attack")?).round() as i32 + open)?;
                        let defender = self.fighter(b, 0)?;
                        let e = referee.exchange(&attacker, &defender);
                        self.exert(pid, 8)?;
                        self.exert(b.id, 5)?;
                        self.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                        // One of a group falls (harm counts them by fifties), or the one person does.
                        let least = if !slain { 0 } else if b.kind == "group" && b.count > 1 { 50 } else { b.health };
                        let them = self.harm(b, e.harm_to_defender.max(least), armed || slain)?;
                        let us = self.harm(&me, e.harm_to_attacker, !brawlers.contains(&b.id))?;
                        let scarred = if armed { self.maybe_injure(referee, &key, pid, e.harm_to_attacker)? } else { None };
                        let after = self.body(b.id)?;
                        let mut line = format!(
                            "{pname} {} {}{how}{}: ",
                            if armed || slain { "attacks" } else { "throws a punch at" },
                            b.name,
                            if surprise { ", catching them off guard" } else { "" }
                        );
                        line += &match e.check.degree {
                            Degree::CriticalSuccess => "a devastating hit".to_string(),
                            Degree::Success => "a clean hit".to_string(),
                            Degree::Partial => "both land blows".to_string(),
                            Degree::Failure => "the attack fails and the opening is punished".to_string(),
                            Degree::CriticalFailure => "it goes badly wrong".to_string(),
                        };
                        line += ".";
                        match them {
                            Harm::Dead => line += &format!(" {} {} dead.", b.name, if b.kind == "group" { "are all" } else { "is" }),
                            Harm::Out => line += &format!(" {} is knocked senseless and out of the fight.", b.name),
                            Harm::Hurt if b.kind == "group" && after.count < b.count => {
                                line += &format!(" {} lose {} of their number, {} left.", b.name, b.count - after.count, after.count)
                            }
                            Harm::Hurt => line += &format!(" {} is now {}.", b.name, after_hit(after.health)),
                            Harm::None => {}
                        }
                        match us {
                            Harm::Dead => {
                                line += &format!(" {pname} is killed.");
                                if pid == player_id {
                                    self.record_death()?;
                                    out.player_died = true;
                                }
                            }
                            Harm::Out => {
                                line += &format!(" {pname} is knocked senseless.");
                                knocked_out |= pid == player_id;
                            }
                            Harm::Hurt => line += &format!(" {pname} is hurt, now {}.", after_hit(self.body(pid)?.health)),
                            Harm::None => {}
                        }
                        // Nothing landed hard enough to matter: said outright, so the story doesn't
                        // play a savage brawl the dice scored as misses (playtest 4).
                        if matches!(them, Harm::None) && matches!(us, Harm::None) {
                            line += " Neither is really hurt.";
                        }
                        out.lines.push(line);
                        out.lines.extend(scarred);
                        self.record_violence(pid, &pname, b, &them, armed, here, &others.iter().map(|x| x.id).collect::<Vec<_>>())?;
                        if !out.player_died {
                            let odds = crate::npc::referee::chance((me.tier * 3) as f64, (b.tier * 3) as f64);
                            out.lines.extend(self.learn_from(pid, &pname, "attack", odds, true)?);
                            out.lines.extend(self.hardship(pid, &pname, b.tier, me.tier, self.body(pid)?.health)?);
                        }
                    }
                    "rest" | "wait" => {
                        let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default()).to_lowercase();
                        // A turn that only lets the story carry on is a wait too: no time passes
                        // unless the player says how long.
                        let now = self.now()?;
                        let waited = body::wait_minutes(&words, now);
                        if a.kind == "wait" && waited.is_none() {
                            continue;
                        }
                        if !foes.is_empty() {
                            out.lines.push(format!("{pname} can't rest with enemies at hand."));
                            continue;
                        }
                        let sleep = a.kind == "rest"
                            && crate::npc::words::any(
                                &words,
                                &["sleep", "asleep", "nap", "bed", "night", "overnight", "till morning", "until morning", "dawn", "doze", "turn in"],
                            );
                        let minutes = waited.filter(|_| !sleep).unwrap_or_else(|| body::rest_minutes(&words, sleep, now));
                        self.set_resting(if sleep {
                            "sleep"
                        } else if a.kind == "rest" {
                            "rest"
                        } else {
                            ""
                        })?;
                        let t = self.advance(minutes)?;
                        self.set_meta("rested", "1")?;
                        let span = match (minutes / 60, minutes % 60) {
                            (0, m) => format!("{m} minutes"),
                            (h, _) if h >= 48 => clock::span(minutes),
                            (h, 0) => clock::span(h * 60),
                            (h, m) => format!("{} and {}", clock::span(h * 60), clock::span(m)),
                        };
                        out.lines.push(match (sleep, a.kind.as_str()) {
                            (true, _) => format!("{pname} sleeps until {}.", clock::describe(t)),
                            (false, "rest") => format!("{pname} rests for {span}, until {}.", clock::describe(t)),
                            _ => format!("{pname} waits for {span}, until {}.", clock::describe(t)),
                        });
                    }
                    "treat" => {
                        // Their own wounds unless they're tending someone here.
                        let patient = person.cloned().unwrap_or_else(|| me.clone());
                        let whose = if patient.id == pid { "their own".to_string() } else { format!("{}'s", patient.name) };
                        let ailing: bool = self
                            .db
                            .query_row(
                                "SELECT COUNT(*) > 0 FROM effects WHERE entity_id = ?1 AND kind IN ('infection', 'poison', 'sickness')",
                                params![patient.id],
                                |r| r.get(0),
                            )
                            .map_err(err)?;
                        if patient.health >= 90 && !ailing {
                            out.lines.push(format!("{pname} looks over {whose} hurts: nothing that needs tending."));
                            continue;
                        }
                        let difficulty = match patient.health {
                            45.. => 4.0,
                            20..=44 => 6.0,
                            5..=19 => 8.0,
                            _ => 10.0,
                        } + if ailing { 1.0 } else { 0.0 };
                        let c = self.check_once(referee, &key, ability, difficulty)?;
                        let result = match c.degree {
                            Degree::CriticalSuccess => {
                                self.tend(patient.id, 12)?;
                                self.cure(patient.id, "", &["infection", "poison", "sickness"])?;
                                self.set_meta("cured_ok", "1")?;
                                "expertly: the wounds are cleaned, closed and bound, and already look better"
                            }
                            Degree::Success => {
                                self.tend(patient.id, 6)?;
                                self.cure(patient.id, "", &["infection", "poison"])?;
                                self.set_meta("cured_ok", "1")?;
                                "the wounds are cleaned and bound"
                            }
                            Degree::Partial => {
                                self.tend(patient.id, 0)?;
                                "roughly, but the bleeding stops and the wounds are bound"
                            }
                            Degree::Failure => "but can't get the wounds properly closed",
                            Degree::CriticalFailure => {
                                self.db.execute("UPDATE entities SET health = MAX(1, health - 4) WHERE id = ?1", params![patient.id]).map_err(err)?;
                                "and makes them worse"
                            }
                        };
                        out.lines.push(format!("{pname} tends {whose} wounds{how}, {result}."));
                        out.lines.extend(self.learn_from(
                            pid,
                            &pname,
                            "treat",
                            crate::npc::referee::chance(ability, difficulty),
                            !foes.is_empty(),
                        )?);
                    }
                    "train" => {
                        let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                        let ability = a
                            .with
                            .and_then(|w| scene.thing(w))
                            .filter(|t| t.kind == Kind::Ability)
                            .map(|t| (growth::ability_skill(t.id), t.name.clone()));
                        let Some((skill, label)) = ability.or_else(|| growth::skill_named(&words).map(|s| (s.to_string(), s.to_string()))) else {
                            out.lines.push(format!("{pname} spends a while practicing, but at nothing in particular."));
                            continue;
                        };
                        if !foes.is_empty() {
                            out.lines.push(format!("{pname} can't train with enemies at hand."));
                            continue;
                        }
                        let minutes = body::rest_minutes(&words.to_lowercase(), false, self.now()?).max(30);
                        let hours = minutes as f64 / 60.0;
                        let mine = self.skill_rank(pid, &skill)?;
                        // A teacher: whoever they train with, as good as their own record says, or
                        // as their strength suggests when it's plainly their trade.
                        let teacher = match person {
                            Some(b) => {
                                let known: Option<i32> = self
                                    .db
                                    .query_row("SELECT rank FROM skills WHERE entity_id = ?1 AND skill = ?2", params![b.id, skill], |r| r.get(0))
                                    .optional()
                                    .map_err(err)?;
                                let detail: String =
                                    self.db.query_row("SELECT detail FROM entities WHERE id = ?1", params![b.id], |r| r.get(0)).map_err(err)?;
                                let trade = growth::skill_named(&detail).is_some_and(|s| s == skill);
                                Some((b.name.clone(), known.unwrap_or(if trade { ((b.tier + 1) / 2).clamp(1, 5) } else { 1 })))
                            }
                            None => None,
                        };
                        let (gain, ceiling, under) = match &teacher {
                            Some((n, r)) if *r > mine => (hours * 2.0, *r, format!(" under {n}")),
                            _ => (hours * 0.7, growth::SELF_TAUGHT_MAX, String::new()),
                        };
                        self.exert(pid, (hours * 6.0).round() as i32)?;
                        let t = self.advance(minutes)?;
                        self.set_meta("rested", "1")?;
                        let grew = self.practice(pid, &skill, gain, true, ceiling)?;
                        let span = if minutes >= 60 {
                            format!("{} hour{}", minutes / 60, if minutes / 60 == 1 { "" } else { "s" })
                        } else {
                            format!("{minutes} minutes")
                        };
                        let mut line = format!("{pname} trains at {label}{under} for {span}, until {}.", clock::describe(t));
                        match grew {
                            Some(r) => line += &format!(" {pname} is now {r} at {label}."),
                            None if mine >= ceiling => line += " There's nothing more to learn this way; only the real thing will take it further.",
                            None => {}
                        }
                        out.lines.push(line);
                    }
                    "ability" => {
                        let Some(ab) = a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Ability) else { continue };
                        let (aname, akind, fuel, power): (String, String, String, String) = self
                            .db
                            .query_row("SELECT name, kind, fuel, power FROM abilities WHERE id = ?1", params![ab.id], |r| {
                                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                            })
                            .map_err(err)?;
                        // No cost, no numbers: how it goes depends on the body (already in ability)
                        // and the mood the player showed.
                        let mood = self.mood()?;
                        let fueled = fuel.split(',').any(|f| f == mood);
                        let intense = growth::INTENSE.contains(&mood.as_str());
                        let emotion = if fueled {
                            3.0
                        } else if matches!(mood.as_str(), "afraid" | "shaken") {
                            -2.0
                        } else if intense {
                            -1.0
                        } else if fuel.is_empty() && matches!(mood.as_str(), "calm" | "focused" | "steady") {
                            1.0
                        } else {
                            0.0
                        };
                        let skill = growth::ability_skill(ab.id);
                        let score = ability
                            + bonus
                            + growth::rank_bonus(self.skill_rank(pid, &skill)?)
                            + 0.5 * growth::rank_bonus(self.skill_rank(pid, "magic")?)
                            + emotion;
                        let strength = match power.as_str() {
                            "minor" => 1,
                            "moderate" => 2,
                            "major" => 4,
                            _ => 6,
                        };
                        let feeling = growth::mood_noun(&mood);
                        let surge = if fueled {
                            format!(", {feeling} feeding it")
                        } else if emotion < 0.0 {
                            format!(", {feeling} getting in the way")
                        } else {
                            String::new()
                        };
                        if akind == "attack" {
                            let Some(b) = person else {
                                out.lines.push(format!("{pname} calls on {aname}, but there's nothing here to turn it on."));
                                continue;
                            };
                            fought = true;
                            let mut caster = self.fighter(&me, if surprise { 15 } else { 0 } + ((score - ability) * 3.0).round() as i32)?;
                            caster.gear = strength * 2;
                            let e = referee.exchange(&caster, &self.fighter(b, 0)?);
                            self.exert(pid, 6)?;
                            self.db.execute("UPDATE entities SET hostile = 1, aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                            let wild = !e.check.degree.succeeded() && intense && self.happens_once(referee, &format!("{key}:wild"), 0.3)?;
                            let mut line = format!("{pname} calls on {aname} against {}{how}{surge}: ", b.name);
                            if wild || e.check.degree == Degree::CriticalFailure {
                                line += "it slips their control and turns on them.";
                                let back = self.harm(&me, strength * 5, strength >= 4)?;
                                line += &match back {
                                    Harm::Dead => {
                                        self.record_death()?;
                                        out.player_died = true;
                                        format!(" {pname} is killed by their own power.")
                                    }
                                    _ => format!(" {pname} is now {}.", after_hit(self.body(pid)?.health)),
                                };
                                self.exert(pid, 20)?;
                                out.lines.push(line);
                                continue;
                            }
                            let them = self.harm(b, e.harm_to_defender, true)?;
                            let after = self.body(b.id)?;
                            line += match e.check.degree {
                                Degree::CriticalSuccess => "it surges beyond what they meant and strikes true",
                                Degree::Success => "it strikes true",
                                Degree::Partial => "it lands, but drains them",
                                _ => "it goes wide",
                            };
                            line += ".";
                            if e.check.degree == Degree::Partial {
                                self.exert(pid, 15)?;
                            }
                            match them {
                                Harm::Dead => line += &format!(" {} {} dead.", b.name, if b.kind == "group" { "are all" } else { "is" }),
                                Harm::Hurt if b.kind == "group" && after.count < b.count => {
                                    line += &format!(" {} lose {} of their number, {} left.", b.name, b.count - after.count, after.count)
                                }
                                Harm::Hurt => line += &format!(" {} is now {}.", b.name, after_hit(after.health)),
                                _ => {}
                            }
                            out.lines.push(line);
                            self.record_violence(pid, &pname, b, &them, true, here, &others.iter().map(|x| x.id).collect::<Vec<_>>())?;
                            let odds = crate::npc::referee::chance(score, (b.tier * 3) as f64);
                            if let Some(r) = self.practice(pid, &skill, growth::lesson(odds) * 1.5, false, 5)? {
                                out.lines.push(format!("{pname} has grown {r} with {aname}."));
                            }
                            self.practice(pid, "magic", growth::lesson(odds) * 0.5, false, 5)?;
                            out.lines.extend(self.hardship(pid, &pname, b.tier, me.tier, self.body(pid)?.health)?);
                            continue;
                        }
                        let patient = person.cloned().unwrap_or_else(|| me.clone());
                        let observers: Vec<&Body> = others.iter().collect();
                        let difficulty = match akind.as_str() {
                            "heal" => match patient.health {
                                45.. => 4.0,
                                20..=44 => 6.0,
                                5..=19 => 8.0,
                                _ => 10.0,
                            },
                            "defend" => 5.0,
                            "control" => person.map(|b| b.shrewd().max(b.sharp())).unwrap_or(6.0),
                            "illusion" => observers.iter().map(|b| b.sharp()).fold(5.0, f64::max),
                            _ => 6.0,
                        };
                        let mut c = self.check_once(referee, &key, score, difficulty)?;
                        if !c.degree.succeeded() && intense && self.happens_once(referee, &format!("{key}:wild"), 0.3)? {
                            c.degree = Degree::CriticalFailure;
                        }
                        let on = match (akind.as_str(), person) {
                            ("heal", None) => " on themselves".to_string(),
                            (_, Some(b)) => format!(" on {}", b.name),
                            _ => String::new(),
                        };
                        let mut line = format!("{pname} calls on {aname}{on}{how}{surge}: ");
                        let works = c.degree.succeeded();
                        line += match c.degree {
                            Degree::CriticalSuccess => "it answers fully, more than they asked of it",
                            Degree::Success => "it works",
                            Degree::Partial => "it works, but leaves them drained",
                            Degree::Failure => "nothing answers",
                            Degree::CriticalFailure => "it slips their control and turns on them",
                        };
                        line += ".";
                        match c.degree {
                            Degree::Partial => self.exert(pid, 15)?,
                            Degree::CriticalFailure => {
                                self.exert(pid, 20)?;
                                if self.harm(&me, strength * 5, strength >= 4)? == Harm::Dead {
                                    line += &format!(" {pname} is killed by their own power.");
                                    self.record_death()?;
                                    out.player_died = true;
                                } else {
                                    line += &format!(" {pname} is now {}.", after_hit(self.body(pid)?.health));
                                }
                            }
                            _ => {}
                        }
                        if works {
                            match akind.as_str() {
                                "heal" => {
                                    let amount = [8, 15, 30, 60][match strength {
                                        1 => 0,
                                        2 => 1,
                                        4 => 2,
                                        _ => 3,
                                    }];
                                    let amount = match c.degree {
                                        Degree::CriticalSuccess => amount * 3 / 2,
                                        Degree::Partial => amount / 2,
                                        _ => amount,
                                    };
                                    self.tend(patient.id, amount)?;
                                    line += &format!(
                                        " {} is now {}.",
                                        if patient.id == pid { pname.clone() } else { patient.name.clone() },
                                        condition(self.body(patient.id)?.health, true)
                                    );
                                }
                                "defend" => defending = true,
                                "control" => {
                                    if let Some(b) = person {
                                        held.insert(b.id);
                                        line += &format!(" {} is held fast.", b.name);
                                    }
                                }
                                "sense" => {
                                    if let Some(l) = here {
                                        let found = self.enter(referee, l, me.sharp() + 4.0 + strength as f64, true)?;
                                        let names: Vec<String> =
                                            found.iter().filter(|r| r.state != SENSED && r.subject != "location").map(|r| r.name.clone()).collect();
                                        if !names.is_empty() {
                                            line += &format!(" It reveals: {}.", names.join(", "));
                                        } else {
                                            line += " Nothing hidden here answers it.";
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        out.lines.push(line);
                        let odds = crate::npc::referee::chance(score, difficulty);
                        if let Some(r) = self.practice(pid, &skill, growth::lesson(odds) * if foes.is_empty() { 1.0 } else { 1.5 }, false, 5)? {
                            out.lines.push(format!("{pname} has grown {r} with {aname}."));
                        }
                        self.practice(pid, "magic", growth::lesson(odds) * 0.5, false, 5)?;
                    }
                    "recruit" => {
                        let picked = if person.is_none() {
                            self.pick_hand(&others, &format!("{} {}", a.how, a.target_name.clone().unwrap_or_default()))?
                        } else {
                            None
                        };
                        let Some(b) = person.or(picked.as_ref()) else {
                            out.lines.push(format!("{pname} wants someone to come along, but there's nobody here to ask."));
                            continue;
                        };
                        let shift = attitude_shift(target.map(|t| t.attitude.as_str()).unwrap_or(""));
                        out.lines.push(self.recruit(referee, &key, &pname, b, ability, shift)?);
                    }
                    "hire" | "send" => {
                        let Some(l) = here else { continue };
                        let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default()).trim().to_string();
                        // Nobody in particular ("I look for a deckhand willing to sign on"): the
                        // likeliest person here hears the offer. Playtest 3's offers at a full inn
                        // and a busy quay found nobody at all, three times out of three.
                        let picked = if person.is_none() && a.kind == "hire" { self.pick_hand(&others, &words)? } else { None };
                        let Some(b) = person.or(picked.as_ref()) else {
                            out.lines.push(format!(
                                "{pname} wants someone for the job, but there's nobody here to {}.",
                                if a.kind == "hire" { "hire" } else { "send" }
                            ));
                            continue;
                        };
                        out.lines.extend(self.hire_or_send(
                            referee,
                            &key,
                            pid,
                            &pname,
                            b,
                            l,
                            &a.kind,
                            &words,
                            a.with.and_then(|w| scene.thing(w)).filter(|t| t.kind == Kind::Carried).map(|t| t.id),
                            ability,
                        )?);
                    }
                    "dismiss" => {
                        let Some(b) = person else { continue };
                        match self.dismiss_member(&pname, b.id)? {
                            Some(line) => out.lines.push(line),
                            None => out.lines.extend(self.fire_staff(&pname, b.id, pid)?),
                        }
                    }
                    "order" => {
                        let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                        let Some(b) = person else {
                            // Someone of theirs who isn't here to hear it (playtest 4 resolved nothing).
                            let party = self.party()?;
                            let named: Vec<&crate::npc::party::Member> =
                                party.iter().filter(|m| crate::npc::minds::mentioned(&words, &m.name)).collect();
                            let away = if named.len() == 1 {
                                Some(named[0])
                            } else if party.len() == 1 {
                                party.first()
                            } else {
                                None
                            };
                            if let Some(m) = away.filter(|m| m.status != "with") {
                                let line = if m.status == "away" {
                                    format!("{} is away on an errand and can't hear {pname}.", m.name)
                                } else {
                                    format!("{} is waiting elsewhere and can't hear {pname}.", m.name)
                                };
                                out.lines.push(line);
                            }
                            continue;
                        };
                        out.lines.extend(self.order_member(&pname, b.id, &words)?);
                    }
                    "acquire" => {
                        let Some(l) = here else { continue };
                        let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                        let place = match target {
                            Some(t) if matches!(t.kind, Kind::Here | Kind::Exit) => Some(t.id),
                            Some(t) if t.kind == Kind::Person => Some(l),
                            _ => None,
                        };
                        out.lines.push(self.acquire(referee, &key, pid, &pname, l, place, person, &words, ability)?);
                    }
                    "manage" => {
                        let Some(l) = here else { continue };
                        let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                        out.lines.extend(self.manage(referee, &key, pid, &pname, l, &words, ability)?);
                    }
                    "work" => {
                        let Some(l) = here else { continue };
                        let words = format!("{} {}", a.how, a.target_name.clone().unwrap_or_default());
                        out.lines.extend(self.work(referee, &key, pid, &pname, l, person, &words, ability, !foes.is_empty())?);
                    }
                    // "price": a buy the player only asked the price of (see `price_only`).
                    "buy" | "price" => {
                        let Some(l) = here else { continue };
                        let ware = target.filter(|t| t.kind == Kind::Ware);
                        let vendors: Vec<&Body> = others.iter().filter(|b| !b.hostile && self.trades(b.id).ok().flatten().is_some()).collect();
                        // What they asked for, by name when they named it. Their wording only helps guess
                        // what kind of thing it is; it never becomes the thing's name.
                        let want = ware.map(|t| t.name.clone()).or_else(|| a.target_name.clone().filter(|n| !n.trim().is_empty()));
                        let said: String = intent
                            .actions
                            .iter()
                            .flat_map(|x| [x.target_name.clone().unwrap_or_default(), x.how.clone()])
                            .collect::<Vec<_>>()
                            .join(" ");
                        let guessed = want
                            .as_deref()
                            .and_then(build::guess_category)
                            .or_else(|| build::guess_category(&a.how))
                            .or_else(|| build::guess_category(&said));
                        // Who's selling: whoever owns the thing, the person the player asked, or the
                        // vendor here who deals in it.
                        let seller: Option<&Body> = match ware.and_then(|t| t.owner) {
                            Some(o) => others.iter().find(|b| b.id == o),
                            // The only seller here sells it only if it's what they deal in, or nobody can
                            // tell what it is.
                            None => person.or_else(|| {
                                let deals =
                                    |b: &Body| guessed.is_none_or(|g| self.trades(b.id).ok().flatten().unwrap_or_default().iter().any(|t| t == g));
                                vendors
                                    .iter()
                                    .copied()
                                    .find(|b| deals(b))
                                    .or_else(|| if vendors.len() == 1 && guessed.is_none() { Some(vendors[0]) } else { None })
                            }),
                        };
                        let Some(seller) = seller else {
                            let name = want.unwrap_or_else(|| build::generic_name(guessed.unwrap_or("other")).into());
                            out.lines.push(format!("{pname} wants to buy {}, but nobody here is selling it.", the(&name)));
                            continue;
                        };
                        // Someone asked by name for something they don't deal in: no sale. Playtest 4
                        // paid a fishwife for a cork float and a pot of pitch and got neither.
                        if ware.is_none() {
                            let trades = self.trades(seller.id)?.unwrap_or_default();
                            // Someone with no stock list of their own (met in the story, not built as
                            // a seller) is taken at their word, as before.
                            let theirs = match guessed {
                                Some(g) => trades.is_empty() || trades.iter().any(|t| t == g),
                                None => true,
                            };
                            if !theirs {
                                let name = want.clone().unwrap_or_else(|| build::generic_name(guessed.unwrap_or("other")).into());
                                out.lines.push(format!(
                                    "{pname} asks {} for {}, but {} doesn't sell that; they deal in {}.",
                                    seller.name,
                                    the(&name),
                                    seller.name,
                                    trades.join(", ")
                                ));
                                continue;
                            }
                        }
                        let (category, base, quality) = match ware {
                            Some(t) => self.item_price_basis(t.id)?,
                            None => {
                                let trades = self.trades(seller.id)?.unwrap_or_default();
                                let cat = guessed.map(String::from).or_else(|| trades.first().cloned()).unwrap_or_else(|| "other".into());
                                let base = build::base_value(&cat, "ordinary");
                                (cat, base, 50)
                            }
                        };
                        let name = want.unwrap_or_else(|| build::generic_name(&category).into());
                        let eye = me.sharp() + self.skill_bonus(pid, "look")?;
                        // A price the Codex states is the price, scams and all.
                        let stated = if ware.is_none() { self.codex_price(&name)? } else { None };
                        let quote = self.quote(referee, l, Some(seller.id), &category, base, quality, eye)?;
                        let honest = (quote.fair as f64 * (1.0 + self.greed(seller.id)? / 400.0)).round().max(1.0) as i64;
                        let caught = stated.is_none() && quote.scam && quote.noticed;
                        let asking = a.kind == "price";
                        let price = self.haggled_price(seller.id, stated.unwrap_or(if caught { honest } else { quote.asked }), true, !asking)?;
                        let base = stated.unwrap_or(base);
                        if a.kind == "price" {
                            let mut line = format!("{} asks {} for {}", seller.name, self.money(price)?, the(&name));
                            if caught {
                                line += &format!(
                                    " ({} first said {}, far more than it's worth here, and {pname} caught it)",
                                    seller.name,
                                    self.money(quote.asked)?
                                );
                            }
                            line += &format!("; nothing is bought yet. {pname} has {}.", self.money(self.balance(self.purse(pid)?)?)?);
                            out.lines.push(line);
                            continue;
                        }
                        // Several of something in stock cost that many times as much.
                        let (count, stock) = match ware {
                            Some(t) => {
                                let stock = self.count_of(t.id)?;
                                match crate::world::amounts::how_many(&asked(a), &t.name, stock) {
                                    Said::Count(n) => (n, stock),
                                    Said::All => (stock, stock),
                                    Said::Nothing => (1, stock),
                                }
                            }
                            None => (1, 1),
                        };
                        let price = price.saturating_mul(count);
                        let what = if stock > 1 { some_of(&name, count, stock) } else { the(&name) };
                        let purse = self.purse(pid)?;
                        let have = self.balance(purse)?;
                        if have < price {
                            out.lines.push(format!(
                                "{pname} wants to buy {what} from {} for {}, but only has {}.",
                                seller.name,
                                self.money(price)?,
                                self.money(have)?
                            ));
                            continue;
                        }
                        let till = self.purse(seller.id)?;
                        self.transfer(purse, till, price, &format!("bought {name}"))?;
                        match ware {
                            Some(t) => {
                                self.hand_over(t.id, count, To::Person(pid))?;
                            }
                            None if matches!(category.as_str(), "food" | "drink") => {
                                // A meal or a drink bought is had on the spot.
                                self.consume(pid, &category, &name)?;
                            }
                            None if !build::consumed(&category) => {
                                self.db
                                    .execute(
                                        "INSERT INTO items (name, owner_id, category, value, quality) VALUES (?1, ?2, ?3, ?4, ?5)",
                                        params![name, pid, category, base, quality],
                                    )
                                    .map_err(err)?;
                            }
                            None => {}
                        }
                        let mut line = format!("{pname} buys {what} from {} for {}", seller.name, self.money(price)?);
                        if caught {
                            line += &format!(
                                " ({} first asked {}, far more than it's worth here, and {pname} caught it)",
                                seller.name,
                                self.money(quote.asked.saturating_mul(count))?
                            );
                        }
                        line += &format!(". {pname} has {} left.", self.money(have - price)?);
                        out.lines.push(line);
                    }
                    "sell" => {
                        let Some(l) = here else { continue };
                        let item = a
                            .with
                            .and_then(|w| scene.thing(w))
                            .filter(|t| t.kind == Kind::Carried)
                            .or_else(|| target.filter(|t| t.kind == Kind::Carried));
                        let Some(item) = item else { continue };
                        let (category, base, quality) = self.item_price_basis(item.id)?;
                        let vendors: Vec<&Body> = others.iter().filter(|b| !b.hostile && self.trades(b.id).ok().flatten().is_some()).collect();
                        let buyer = person.or_else(|| {
                            let deals = |b: &Body| self.trades(b.id).ok().flatten().unwrap_or_default().contains(&category);
                            vendors.iter().copied().find(|b| deals(b)).or_else(|| if vendors.len() == 1 { Some(vendors[0]) } else { None })
                        });
                        let Some(buyer) = buyer else {
                            out.lines.push(format!("{pname} wants to sell {}, but nobody here is buying.", the(&item.name)));
                            continue;
                        };
                        let fair = self.fair_price(l, &category, base, quality)?;
                        let offer = (fair as f64 * (0.65 - self.greed(buyer.id)? / 500.0)).round().max(1.0) as i64;
                        // Priced by the piece.
                        let (count, have) = self.asked_for(item.id, &item.name, &asked(a))?;
                        let what = if have > 1 { some_of(&item.name, count, have) } else { the(&item.name) };
                        let offer = self.haggled(buyer.id, offer, false)?.saturating_mul(count);
                        let till = self.purse(buyer.id)?;
                        let cash = self.balance(till)?;
                        if cash <= 0 {
                            out.lines.push(format!("{pname} offers {what} to {}, who has no money to pay for it.", buyer.name));
                            continue;
                        }
                        let paid = offer.min(cash);
                        let purse = self.purse(pid)?;
                        self.transfer(till, purse, paid, &format!("sold {}", item.name))?;
                        let stock = self.trades(buyer.id)?.is_some();
                        self.hand_over(item.id, count, if stock { To::Stock(buyer.id) } else { To::Person(buyer.id) })?;
                        if count < have {
                            self.settle_stack(item.id)?;
                        }
                        let mut line = format!("{pname} sells {what} to {} for {}", buyer.name, self.money(paid)?);
                        if paid < offer {
                            line += ", all the money they have";
                        }
                        line += &format!(". {pname} now has {}.", self.money(self.balance(purse)?)?);
                        out.lines.push(line);
                    }
                    kind => {
                        let Some((attempt, ok, partial, bad)) = words(kind) else { continue };
                        let observers: Vec<&Body> = others.iter().collect();
                        let sharpest = |list: &[&Body]| list.iter().map(|b| b.sharp()).fold(f64::MIN, f64::max);
                        // A hazard or trap feature this is aimed at: a real drop, current or wall.
                        let hazard: Option<i64> = match target.filter(|t| t.kind == Kind::Feature) {
                            Some(t) => self
                                .db
                                .query_row("SELECT danger FROM features WHERE id = ?1 AND kind IN ('hazard', 'trap')", params![t.id], |r| r.get(0))
                                .optional()
                                .map_err(err)?,
                            None => None,
                        };
                        let difficulty: Option<f64> = match kind {
                            "persuade" | "deceive" | "intimidate" | "bargain" => person.map(|b| {
                                b.shrewd() + attitude_shift(target.map(|t| t.attitude.as_str()).unwrap_or("")) + if b.hostile { 1.0 } else { 0.0 }
                            }),
                            "sneak" | "hide" => (!observers.is_empty()).then(|| sharpest(&observers)),
                            // From someone: against them, and anyone else watching. Anything else: against
                            // whoever is around, tracked item or not. Alone, nobody can catch you.
                            "steal" => match person {
                                Some(b) => Some(b.sharp().max(if observers.len() > 1 { sharpest(&observers) - 2.0 } else { 0.0 })),
                                None => (!observers.is_empty()).then(|| sharpest(&observers)),
                            },
                            "pick" => {
                                let trap = match target.filter(|t| t.kind == Kind::Feature) {
                                    Some(t) => self
                                        .db
                                        .query_row("SELECT kind, danger FROM features WHERE id = ?1", params![t.id], |r| {
                                            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                                        })
                                        .optional()
                                        .map_err(err)?,
                                    None => None,
                                };
                                Some(match trap {
                                    Some((k, d)) if k == "trap" => 4.0 + d as f64,
                                    _ => 7.0,
                                })
                            }
                            "flee" => (!foes.is_empty()).then(|| foes.iter().map(|b| (b.tier * 3) as f64).fold(0.0, f64::max)),
                            // Bodies doing ordinary things don't roll. Only something at stake does: a
                            // real hazard (its danger sets how hard), something aimed at, enemies at
                            // hand, or a dangerous place. Hopping off a wagon in town rolls nothing.
                            "climb" | "jump" | "swim" | "force" => match hazard {
                                Some(d) => Some(4.0 + d as f64),
                                None if target.is_some() || !foes.is_empty() || here.map(|l| self.danger_of(l)).transpose()?.unwrap_or(0) >= 3 => {
                                    Some(6.0)
                                }
                                None => None,
                            },
                            _ => Some(6.0),
                        };
                        let Some(difficulty) = difficulty else { continue };
                        // The same try at the same thing again is harder each time it has failed.
                        let trying = target.filter(|_| RETRIED.contains(&kind)).map(|t| format!("tried:{kind}:{pid}:{}", t.id));
                        let before = match &trying {
                            Some(k) if !referee.certain => self.tries_before(k, &key, &a.how)?,
                            _ => 0,
                        };
                        let difficulty = difficulty + 2.0 * before.min(3) as f64;
                        let c = self.check_once(referee, &key, ability + bonus, difficulty)?;
                        if let Some(k) = &trying {
                            self.note_try(k, &key, &a.how, before, if c.degree.succeeded() { 0 } else { before + 1 })?;
                        }
                        self.exert(
                            pid,
                            match kind {
                                "flee" => 10,
                                "climb" | "jump" | "swim" | "force" => 8,
                                "sneak" | "hide" | "steal" => 2,
                                _ => 0,
                            },
                        )?;
                        let tn = tname.as_deref();
                        let lesson =
                            self.learn_from(pid, &pname, kind, crate::npc::referee::chance(ability + bonus, difficulty), !foes.is_empty())?;
                        // Stealing a thing reads differently from stealing from someone.
                        let attempt = match (kind, person, tn) {
                            ("steal", None, Some(_)) => "tries to steal {the}",
                            ("steal", None, None) => "tries to steal something",
                            _ => attempt,
                        };
                        let again = match (before, person.is_some()) {
                            (0, _) => "",
                            (_, true) => ", after being turned down already",
                            (_, false) => ", the same way that failed before",
                        };
                        out.lines.push(format!(
                            "{pname} {}{how}{again}: {}",
                            fill(attempt, tn),
                            verdict(c.degree, &fill(ok, tn), &fill(partial, tn), &fill(bad, tn))
                        ));
                        // What the people who saw it now know. Getting away with it leaves no witness.
                        let place = self.place_name(here)?;
                        let everyone: Vec<i64> = observers.iter().map(|x| x.id).collect();
                        let fact = match (kind, c.degree.succeeded(), person) {
                            ("steal", false, _) => {
                                let what = match (person, tn) {
                                    (Some(b), _) => format!("from {}", b.name),
                                    (None, Some(t)) => the(t),
                                    (None, None) => "something".into(),
                                };
                                let victim = person.map(|b| b.id).or_else(|| target.and_then(|t| t.owner));
                                Some((
                                    FactIn {
                                        kind: "theft".into(),
                                        summary: format!("{pname} was caught trying to steal {what} at {place}."),
                                        actor: Some(pid),
                                        victim,
                                        location: here,
                                        juice: 2,
                                        crime: true,
                                    },
                                    everyone.clone(),
                                ))
                            }
                            ("deceive", false, Some(b)) => Some((
                                FactIn {
                                    kind: "deceit".into(),
                                    summary: format!("{pname} lied to {} and was caught at it.", b.name),
                                    actor: Some(pid),
                                    victim: Some(b.id),
                                    location: here,
                                    juice: 1,
                                    crime: false,
                                },
                                vec![b.id],
                            )),
                            ("intimidate", ok, Some(b)) => Some((
                                FactIn {
                                    kind: "threat".into(),
                                    summary: format!("{pname} threatened {} at {place}.", b.name),
                                    actor: Some(pid),
                                    victim: Some(b.id),
                                    location: here,
                                    juice: if ok { 2 } else { 1 },
                                    crime: false,
                                },
                                everyone.clone(),
                            )),
                            _ => None,
                        };
                        if let Some((f, seen)) = fact {
                            self.witnessed(&f, &seen)?;
                        }
                        out.lines.extend(lesson);
                        // What follows from it.
                        if let Some(b) = person {
                            if matches!(kind, "persuade" | "deceive" | "intimidate" | "bargain") {
                                self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                            }
                            // A haggle moves the price of the next deal with them, this turn or the next.
                            if kind == "bargain" {
                                self.set_meta(&format!("haggle:{}", b.id), c.degree.as_str())?;
                            }
                            if c.degree.succeeded() && SOCIAL.contains(&kind) {
                                out.lines.extend(self.released_by(b.id, &asked(a), &pname)?);
                            }
                        }
                        if matches!(kind, "sneak" | "hide" | "steal") && !c.degree.succeeded() {
                            for b in &observers {
                                self.db.execute("UPDATE entities SET aware = 1 WHERE id = ?1", params![b.id]).map_err(err)?;
                            }
                        }
                        if kind == "steal"
                            && c.degree.succeeded()
                            && let Some(t) = target.filter(|t| matches!(t.kind, Kind::Item | Kind::Ware))
                        {
                            let (n, _) = self.asked_for(t.id, &t.name, &asked(a))?;
                            self.hand_over(t.id, n, To::Person(pid))?;
                        } else if kind == "steal" && c.degree.succeeded() {
                            out.lines.extend(self.settle_theft(pid, person.map(|b| b.id), &a.how, a.target_name.as_deref())?);
                        }
                        if kind == "pick"
                            && c.degree.succeeded()
                            && let Some(t) = target.filter(|t| t.kind == Kind::Feature)
                        {
                            self.db.execute("UPDATE features SET active = 0 WHERE id = ?1 AND kind = 'trap'", params![t.id]).map_err(err)?;
                        }
                        if kind == "flee" && c.degree.succeeded() {
                            fled = true;
                        }
                        // A fall only hurts where there's somewhere to fall: a hazard the world has, by
                        // how dangerous it is. Anywhere else a botched jump is just a botched jump.
                        if let (true, Some(d)) = (matches!(kind, "climb" | "jump") && c.degree == Degree::CriticalFailure, hazard.filter(|d| *d > 0))
                        {
                            if self.harm(&me, (5 + 3 * d as i32).min(35), true)? == Harm::Dead {
                                out.lines.push(format!("{pname} falls and is killed."));
                                if pid == player_id {
                                    self.record_death()?;
                                    out.player_died = true;
                                }
                            } else {
                                out.lines.push(format!("{pname} falls and is hurt, now {}.", after_hit(self.body(pid)?.health)));
                            }
                        }
                    }
                }
            }

            referee.certain = false;
            // Then everyone who wants the player dead and knows they're there takes their swing.
            // Someone the player just started a fistfight with swings fists back.
            if !out.player_died
                && !fled
                && !knocked_out
                && let Some(l) = self.entity_location(pid)?
            {
                // Blood drawn in front of people pulls in whoever is already against the player and
                // whoever stands with the one attacked.
                if fought {
                    out.lines.extend(self.rally(l, pid, focus)?);
                }
                // Companions here go for the foes first.
                out.lines.extend(self.party_fights(referee, pid, &pname, focus, l)?);
                for foe in self.others_here(l, pid)?.into_iter().filter(|b| b.hostile && b.aware && b.health > 0) {
                    me = self.body(pid)?;
                    fought = true;
                    if held.contains(&foe.id) {
                        out.lines.push(format!("{} strains against {pname}'s hold and can't act.", foe.name));
                        continue;
                    }
                    // Hurt and outmatched, people stop wanting to die here.
                    if let Some(line) = self.morale(referee, &foe, &me, l)? {
                        out.lines.push(line);
                        continue;
                    }
                    // Who they go for: their plan's choice if that one's still standing, else
                    // the player or a companion.
                    let at = match self.planned_target(foe.id, l)? {
                        Some(t) => t,
                        None => self.foe_target(referee, foe.id, pid, l)?,
                    };
                    let (edge, _) = self.stance_edges(foe.id)?;
                    // An ability, when they have one and it fits the moment.
                    if let Some((aname, akind, strength)) = self.foe_ability(referee, &format!("foe{}", foe.id), foe.id, foe.health)? {
                        // An ability with no real name of its own (one was once named after its
                        // holder: "Marl turns Marl on Tansy") reads as their strength.
                        let aname = if aname.trim().is_empty() || aname.trim().eq_ignore_ascii_case(foe.name.trim()) {
                            "everything they have".to_string()
                        } else {
                            aname
                        };
                        match akind.as_str() {
                            "heal" => {
                                self.tend(
                                    foe.id,
                                    [8, 15, 30, 60][match strength {
                                        1 => 0,
                                        2 => 1,
                                        4 => 2,
                                        _ => 3,
                                    }],
                                )?;
                                out.lines.push(format!(
                                    "{} calls on {aname}, and their wounds close; they're now {}.",
                                    foe.name,
                                    condition(self.body(foe.id)?.health, true)
                                ));
                                continue;
                            }
                            "defend" => {
                                self.add_effect(foe.id, &aname, "ward", 1)?;
                                out.lines.push(format!("{} calls on {aname} and is harder to hurt for it.", foe.name));
                                continue;
                            }
                            "attack" => {
                                let victim = self.body(at)?;
                                let mut caster = self.fighter(&foe, edge + 6)?;
                                caster.gear = strength * 2;
                                let e = referee.exchange(&caster, &self.fighter(&victim, if at == pid && defending { 10 } else { 0 })?);
                                self.exert(foe.id, 6)?;
                                let hit = self.harm(&victim, e.harm_to_defender, true)?;
                                let mut line = if e.harm_to_defender > 0 {
                                    format!("{} turns {aname} on {}, and it strikes true.", foe.name, victim.name)
                                } else {
                                    format!("{} turns {aname} on {}, and it goes wide.", foe.name, victim.name)
                                };
                                match hit {
                                    Harm::Dead if at == pid => {
                                        line += &format!(" {pname} is killed.");
                                        out.lines.push(line);
                                        self.record_death()?;
                                        out.player_died = true;
                                        break;
                                    }
                                    Harm::Dead => line += &format!(" {} is killed.", victim.name),
                                    Harm::Hurt | Harm::Out => line += &format!(" {} is now {}.", victim.name, after_hit(self.body(at)?.health)),
                                    Harm::None => {}
                                }
                                out.lines.push(line);
                                if at == pid {
                                    out.lines.extend(self.maybe_injure(referee, &format!("foe{}:ab", foe.id), pid, e.harm_to_defender)?);
                                }
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if at != pid {
                        let mate = self.body(at)?;
                        let e = referee.exchange(&self.fighter(&foe, 0)?, &self.fighter(&mate, 0)?);
                        self.exert(foe.id, 5)?;
                        let hit = self.harm(&mate, e.harm_to_defender, true)?;
                        let back = self.harm(&foe, e.harm_to_attacker, true)?;
                        let mut line = if e.harm_to_defender > 0 {
                            format!("{} turns on {} and lands a blow.", foe.name, mate.name)
                        } else {
                            format!("{} turns on {} and misses.", foe.name, mate.name)
                        };
                        match hit {
                            Harm::Dead => line += &format!(" {} is killed.", mate.name),
                            Harm::Hurt | Harm::Out => line += &format!(" {} is now {}.", mate.name, after_hit(self.body(at)?.health)),
                            Harm::None => {}
                        }
                        if back == Harm::Dead {
                            line += &format!(" {} kills {} in return.", mate.name, foe.name);
                        }
                        out.lines.push(line);
                        continue;
                    }
                    let lethal = !brawlers.contains(&foe.id);
                    let e = referee.exchange(&self.fighter(&foe, edge)?, &self.fighter(&me, if defending { 10 } else { 0 })?);
                    self.exert(foe.id, 5)?;
                    self.exert(pid, if defending { 3 } else { 5 })?;
                    let us = self.harm(&me, e.harm_to_defender, lethal)?;
                    let them = self.harm(&foe, e.harm_to_attacker, lethal)?;
                    let scarred = if lethal { self.maybe_injure(referee, &format!("foe{}", foe.id), pid, e.harm_to_defender)? } else { None };
                    let verb = if lethal { "attacks" } else { "swings at" };
                    let mut line = if e.harm_to_defender > 0 {
                        format!("{} {verb} {pname} and lands a blow.", foe.name)
                    } else {
                        format!("{} {verb} {pname} and misses.", foe.name)
                    };
                    match them {
                        Harm::Dead => line += &format!(" {pname} hurts {} in return, killing them.", foe.name),
                        Harm::Out => line += &format!(" {pname} hits back and knocks {} senseless.", foe.name),
                        Harm::Hurt => {
                            line += &format!(" {pname} hurts {} in return; {} is now {}.", foe.name, foe.name, after_hit(self.body(foe.id)?.health))
                        }
                        Harm::None => {}
                    }
                    match us {
                        Harm::Dead => {
                            line += &format!(" {pname} is killed.");
                            out.lines.push(line);
                            self.record_death()?;
                            out.player_died = true;
                            break;
                        }
                        Harm::Out => {
                            line += &format!(" {pname} is knocked senseless.");
                            out.lines.push(line);
                            break;
                        }
                        Harm::Hurt => line += &format!(" {pname} is now {}.", after_hit(self.body(pid)?.health)),
                        Harm::None => {}
                    }
                    out.lines.push(line);
                    out.lines.extend(scarred);
                    // Holding your own against someone as strong or stronger is how people harden.
                    out.lines.extend(self.hardship(pid, &pname, foe.tier, me.tier, self.body(pid)?.health)?);
                }
            }

            // A fight breaking out is a moment worth coming back to.
            // That includes a fight that found the player (walking in on enemies who know them,
            // enemies walking in): those once started already "in combat" and saved no checkpoint,
            // so Try Again rewound to somewhere the same ambush still killed them (playtest 3).
            // Deaths in a fight the player is in are the referee's to settle (world.rs).
            // A later pass of a travelling turn adds to what the first fought; it never clears it.
            if first || fought {
                self.set_meta("fought", if fought { "1" } else { "0" })?;
            }
            if fought && (!scene.in_combat || self.meta("fight_mark")?.is_none()) {
                self.mark_checkpoint("a fight started")?;
                self.set_meta("fight_mark", "1")?;
            }
            // A fight that's over: everyone's plan for it is forgotten.
            if let Some(l) = self.entity_location(pid)?
                && !self.danger_lock(l)?
            {
                self.clear_fight_plans(l)?;
                if self.meta("fight_mark")?.is_some() {
                    self.db.execute("DELETE FROM meta WHERE key = 'fight_mark'", []).map_err(err)?;
                }
            }
            // The party keeps up, wages fall due, errands come back.
            if !out.player_died {
                self.bring_party(pid)?;
                out.lines.extend(self.party_upkeep(pid, &pname)?);
            }
            self.resolve_errands(referee)?;
            self.refresh_condition(pid, &mut out)?;
            Ok(out)
        }

        /// A time skip or a meal can change this after the initial resolution.
        pub(crate) fn refresh_condition(&self, pid: i64, out: &mut Resolution) -> Result<()> {
            let now = self.body(pid)?;
            let c = condition(now.health, !out.player_died);
            let mut words: Vec<String> = [(c != "unhurt").then_some(c), if out.player_died { None } else { body::fatigue(now.stamina) }]
                .into_iter()
                .flatten()
                .map(String::from)
                .collect();
            if !out.player_died {
                words.extend(self.effect_words(pid)?);
                if let Some(d) = self.disguise()? {
                    words.push(format!("disguised as {}", d.0));
                }
            }
            out.condition = (!words.is_empty()).then(|| words.join(", "));
            Ok(())
        }
    }
}

pub(crate) mod referee {
    //! The referee: a true randomizer that doesn't care about the player.
    //!
    //! The AI never decides whether something works. The interpreter says what the player is
    //! trying, Rust works out the odds from the world state, and the referee rolls. Long odds stay
    //! long: leather armor against a dragon is a fraction of a percent, and only real advantages
    //! (surprise, terrain, things that actually exist in the room) move the numbers.
    //!
    //! Every roll is stored under the turn, so rerolling the narrator's prose never rerolls dice.

    use rand::{Rng, SeedableRng};
    use rand_chacha::ChaCha20Rng;
    use rusqlite::{OptionalExtension, params};
    use serde::{Deserialize, Serialize};

    use crate::world::{Result, World, err};

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Degree {
        CriticalFailure,
        Failure,
        /// Works, at a cost.
        Partial,
        Success,
        CriticalSuccess,
    }

    impl Degree {
        pub fn succeeded(self) -> bool {
            matches!(self, Degree::Partial | Degree::Success | Degree::CriticalSuccess)
        }

        pub fn as_str(self) -> &'static str {
            match self {
                Degree::CriticalFailure => "critical_failure",
                Degree::Failure => "failure",
                Degree::Partial => "partial",
                Degree::Success => "success",
                Degree::CriticalSuccess => "critical_success",
            }
        }

        pub fn parse(s: &str) -> Degree {
            match s {
                "critical_failure" => Degree::CriticalFailure,
                "partial" => Degree::Partial,
                "success" => Degree::Success,
                "critical_success" => Degree::CriticalSuccess,
                _ => Degree::Failure,
            }
        }
    }

    #[derive(Clone, Copy, Debug, Serialize, Deserialize)]
    pub struct Check {
        pub chance: f64,
        pub roll: f64,
        pub degree: Degree,
    }

    /// How rare a random event is.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Rarity {
        Common,
        Uncommon,
        Rare,
        Epic,
        Legendary,
    }

    impl Rarity {
        pub const ALL: [Rarity; 5] = [Rarity::Common, Rarity::Uncommon, Rarity::Rare, Rarity::Epic, Rarity::Legendary];

        /// Relative odds. Legendary is about 1 in 700 events.
        pub fn weight(self) -> f64 {
            match self {
                Rarity::Common => 1.0,
                Rarity::Uncommon => 0.35,
                Rarity::Rare => 0.08,
                Rarity::Epic => 0.015,
                Rarity::Legendary => 0.002,
            }
        }

        /// How much tougher than the area a threat of this rarity can be.
        pub fn threat_bonus(self) -> i32 {
            match self {
                Rarity::Common => 0,
                Rarity::Uncommon => 1,
                Rarity::Rare => 2,
                Rarity::Epic => 3,
                Rarity::Legendary => 5,
            }
        }
    }

    /// Odds that `ability` beats `difficulty`. Even match is 50%, every 3 points is roughly 2.7x
    /// the odds either way. Never fully certain, never fully impossible.
    pub fn chance(ability: f64, difficulty: f64) -> f64 {
        logistic((ability - difficulty) / 3.0).clamp(0.0005, 0.9995)
    }

    fn logistic(x: f64) -> f64 {
        1.0 / (1.0 + (-x).exp())
    }

    /// How much of the failure space counts as "works, at a cost". Shrinks with the odds, so a
    /// hopeless attempt doesn't sneak through as a partial success.
    pub fn partial_band(chance: f64) -> f64 {
        (1.0 - chance) * 0.25 * (2.0 * chance).min(1.0)
    }

    /// Turns a roll against a chance into a degree of success.
    pub fn degree(chance: f64, roll: f64) -> Degree {
        if roll < chance * 0.1 {
            Degree::CriticalSuccess
        } else if roll < chance {
            Degree::Success
        } else if roll < chance + partial_band(chance) {
            Degree::Partial
        } else if roll >= 1.0 - (1.0 - chance) * 0.08 {
            Degree::CriticalFailure
        } else {
            Degree::Failure
        }
    }

    /* Combat */

    /// Everything that decides how dangerous a side of a fight is.
    #[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
    pub struct Fighter {
        /// 1 (village kid) .. 10 (ancient dragon)
        pub tier: i32,
        /// Weapon and armor tiers combined.
        pub gear: i32,
        /// 0 healthy .. 100 near death.
        pub wounds: i32,
        /// Group size. Numbers matter, with diminishing returns.
        pub count: i32,
        /// Real advantages only: surprise, high ground, a trap they walked into. Rust adds these
        /// after checking they exist in the world.
        pub advantage: i32,
    }

    /// The most one blow takes between fighters within half again of each other's power: a heavy
    /// hit, never a fresh fighter's whole life.
    pub const EVEN_BLOW: i32 = 40;

    impl Fighter {
        pub fn power(&self) -> f64 {
            let count = self.count.max(1) as f64;
            (self.tier as f64 * 10.0 + self.gear as f64 * 3.0 + self.advantage as f64 + 10.0 * count.log2() - self.wounds as f64 * 0.2).max(1.0)
        }
    }

    #[derive(Clone, Copy, Debug, Serialize, Deserialize)]
    pub struct Exchange {
        pub check: Check,
        /// Health lost by each side this exchange (hidden numbers).
        pub harm_to_attacker: i32,
        pub harm_to_defender: i32,
    }

    pub struct Referee {
        rng: ChaCha20Rng,
        /// Nothing happens by chance: for a trip the player's word decided (npc.rs).
        untroubled: bool,
        /// The player wrote this deed as done (resolve::OWN_DEEDS): checks and blows come off, unrolled.
        pub(crate) certain: bool,
    }

    /// How a deed the player wrote as done comes out.
    const WRITTEN: Check = Check { chance: 1.0, roll: 0.0, degree: Degree::Success };

    impl Default for Referee {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Referee {
        /// Seeded from the OS, so nobody (including the AI) can predict it.
        pub fn new() -> Self {
            Referee { rng: ChaCha20Rng::from_entropy(), untroubled: false, certain: false }
        }

        /// Repeatable rolls for a stable price quote.
        pub fn seeded(seed: u64) -> Self {
            Referee { rng: ChaCha20Rng::seed_from_u64(seed), untroubled: false, certain: false }
        }

        /// A referee for whom nothing `happens`: the road stays quiet. Rolls of skill aren't its to
        /// make, so only use it where nothing is rolled but chance (a calm journey).
        pub fn untroubled() -> Self {
            Referee { rng: ChaCha20Rng::from_entropy(), untroubled: true, certain: false }
        }

        /// Uniform in [0, 1).
        pub fn unit(&mut self) -> f64 {
            self.rng.r#gen::<f64>()
        }

        pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
            if hi <= lo {
                return lo;
            }
            self.rng.gen_range(lo..=hi)
        }

        /// True with probability `p`.
        pub fn happens(&mut self, p: f64) -> bool {
            !self.untroubled && self.unit() < p.clamp(0.0, 1.0)
        }

        /// A multiplier near 1.0, e.g. spread 0.2 gives 0.8..1.2 (most often near 1.0).
        pub fn variance(&mut self, spread: f64) -> f64 {
            1.0 + (self.unit() - self.unit()) * spread
        }

        pub fn check(&mut self, ability: f64, difficulty: f64) -> Check {
            let p = chance(ability, difficulty);
            let roll = self.unit();
            Check { chance: p, roll, degree: degree(p, roll) }
        }

        /// Picks one entry by weight.
        pub fn pick<'a, T>(&mut self, items: &'a [(f64, T)]) -> Option<&'a T> {
            let total: f64 = items.iter().map(|(w, _)| w.max(0.0)).sum();
            if total <= 0.0 {
                return None;
            }
            let mut r = self.unit() * total;
            for (w, t) in items {
                r -= w.max(0.0);
                if r < 0.0 {
                    return Some(t);
                }
            }
            items.last().map(|(_, t)| t)
        }

        pub fn rarity(&mut self) -> Rarity {
            let table = Rarity::ALL.map(|r| (r.weight(), r));
            *self.pick(&table).unwrap_or(&Rarity::Common)
        }

        /// One exchange of a fight. Huge power gaps are close to hopeless, and a single hit from
        /// something far stronger can kill outright.
        pub fn exchange(&mut self, attacker: &Fighter, defender: &Fighter) -> Exchange {
            let (pa, pd) = (attacker.power(), defender.power());
            let check = if self.certain {
                WRITTEN
            } else {
                let p = logistic((pa - pd) / 6.0).clamp(0.0001, 0.9999);
                let roll = self.unit();
                Check { chance: p, roll, degree: degree(p, roll) }
            };
            let hit = |from: f64, to: f64, mult: f64, v: f64| -> i32 { (25.0 * (from / to).clamp(0.05, 8.0) * mult * v).round() as i32 };
            let v = self.variance(0.3);
            let (to_def, to_att) = match check.degree {
                Degree::CriticalSuccess => (hit(pa, pd, 2.0, v), 0),
                Degree::Success => (hit(pa, pd, 1.0, v), 0),
                Degree::Partial => (hit(pa, pd, 0.5, v), hit(pd, pa, 0.5, v)),
                Degree::Failure => (0, hit(pd, pa, 1.0, v)),
                Degree::CriticalFailure => (0, hit(pd, pa, 2.0, v)),
            };
            // Between near equals no single blow takes more than a hard hit's worth: a dockside
            // brawler's best swing once killed a healthy hero of the same strength outright
            // (playtest 3). Someone far stronger still can: a dragon's hit kills most of the time.
            let cap = |from: f64, to: f64, h: i32| if from <= to * 1.5 { h.min(EVEN_BLOW) } else { h };
            let (to_def, to_att) = (cap(pa, pd, to_def), cap(pd, pa, to_att));
            Exchange { check, harm_to_attacker: to_att, harm_to_defender: to_def }
        }
    }

    /// The word the narrator gets instead of a health number.
    pub fn condition(health: i32, alive: bool) -> &'static str {
        if !alive || health <= 0 {
            return "dead";
        }
        match health {
            90.. => "unhurt",
            70..=89 => "bruised",
            45..=69 => "wounded",
            20..=44 => "badly wounded",
            5..=19 => "barely standing",
            _ => "dying",
        }
    }

    impl World {
        /// A check that happens once per turn per key. Resolving the same turn again (a reroll of the
        /// prose) gets the stored result back instead of new dice.
        pub fn check_once(&self, referee: &mut Referee, key: &str, ability: f64, difficulty: f64) -> Result<Check> {
            if referee.certain {
                return Ok(WRITTEN);
            }
            if let Some(c) = self.stored_roll(key)? {
                return Ok(c);
            }
            let c = referee.check(ability, difficulty);
            self.store_roll(key, &c)?;
            Ok(c)
        }

        /// A yes or no event with a fixed chance, once per turn per key.
        pub fn happens_once(&self, referee: &mut Referee, key: &str, p: f64) -> Result<bool> {
            if let Some(c) = self.stored_roll(key)? {
                return Ok(c.degree.succeeded());
            }
            let roll = referee.unit();
            let c = Check { chance: p, roll, degree: if roll < p { Degree::Success } else { Degree::Failure } };
            self.store_roll(key, &c)?;
            Ok(c.degree.succeeded())
        }

        pub fn stored_roll(&self, key: &str) -> Result<Option<Check>> {
            self.db
                .query_row("SELECT chance, roll, degree FROM rolls WHERE turn = ?1 AND key = ?2", params![self.turn, key], |r| {
                    Ok(Check { chance: r.get(0)?, roll: r.get(1)?, degree: Degree::parse(&r.get::<_, String>(2)?) })
                })
                .optional()
                .map_err(err)
        }

        fn store_roll(&self, key: &str, c: &Check) -> Result<()> {
            self.db
                .execute(
                    "INSERT OR REPLACE INTO rolls (turn, key, at, chance, roll, degree) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![self.turn, key, self.now()?, c.chance, c.roll, c.degree.as_str()],
                )
                .map(|_| ())
                .map_err(err)
        }
    }
}

pub(crate) mod tactics {
    //! How people with a mind fight: the Performer's <fight> plan, played by Rust round by round.
    //! And how anyone with an ability (a hedge witch, a fire-breathing drake) uses it in a fight.
    //!
    //! - **A plan** says how they fight (all out, steady, defensively, hit and run), who they go for
    //!   (the player or one of the player's companions), when they'd break (a little hurt, badly
    //!   hurt, near death, never) and which of their abilities they lean on. It holds for the fight;
    //!   when the fight is over it's forgotten.
    //! - **All out** hits harder and leaves openings; **defensively** is hard to hurt and hurts
    //!   little; **hit and run** strikes and pulls back, harder to pin down.
    //! - **Abilities:** attack abilities strike at range with no blow back, healing mends them when
    //!   they're hurt, defense makes them harder to hit. Without a plan they still use them when it
    //!   makes sense. Rolled once per round, so a reroll of the prose keeps it.

    use rusqlite::{OptionalExtension, params};
    use serde::Deserialize;
    use serde_json::{Value, json};

    use crate::npc::referee::Referee;
    use crate::world::{Result, World, err};

    pub const STANCES: [&str; 4] = ["all_out", "steady", "defensive", "hit_and_run"];
    pub const BREAK_AT: [&str; 4] = ["a little hurt", "badly hurt", "near death", "never"];

    #[derive(Deserialize, Default, Debug, Clone)]
    pub struct Plan {
        pub id: i64,
        #[serde(default)]
        pub stance: String,
        #[serde(default)]
        pub target: Option<i64>,
        #[serde(default)]
        pub break_at: String,
        #[serde(default)]
        pub ability: Option<i64>,
        #[serde(default)]
        pub why: String,
    }

    /// The Performer's <fight> answer, with ids limited to the fighters, their targets and abilities.
    pub fn fight_schema(ids: &[i64], targets: &[i64], abilities: &[i64]) -> Value {
        let ability = if abilities.is_empty() {
            json!({ "type": "null" })
        } else {
            json!({ "anyOf": [{ "type": "null" }, { "type": "integer", "enum": abilities }] })
        };
        let item = json!({
            "type": "object",
            // "why" first: the model writes fields in this order, so the plan follows from the
            // reason instead of the reason being made up for the plan.
            "properties": {
                "id": { "type": "integer", "enum": ids },
                "why": { "type": "string", "maxLength": 160 },
                "stance": { "enum": STANCES },
                "target": { "anyOf": [{ "type": "null" }, { "type": "integer", "enum": targets }] },
                "break_at": { "enum": BREAK_AT },
                "ability": ability
            },
            "required": ["id", "why", "stance", "target", "break_at", "ability"]
        });
        json!({ "type": "object", "properties": { "cast": { "type": "array", "maxItems": ids.len(), "items": item } }, "required": ["cast"] })
    }

    impl World {
        /// Someone's plan for the fight they're in, if they have one.
        pub fn plan_of(&self, id: i64) -> Result<Option<Plan>> {
            let j: Option<String> =
                self.db.query_row("SELECT fight FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get(0)).optional().map_err(err)?;
            Ok(j.filter(|j| !j.is_empty()).and_then(|j| serde_json::from_str(&j).ok()))
        }

        /// Their stance as advantages: (their attack, the player's against them).
        pub fn stance_edges(&self, id: i64) -> Result<(i32, i32)> {
            Ok(match self.plan_of(id)?.map(|p| p.stance).as_deref() {
                Some("all_out") => (6, 3),
                Some("defensive") => (-4, -6),
                Some("hit_and_run") => (0, -3),
                _ => (0, 0),
            })
        }

        /// How hurt they get before they think of running or begging (health).
        pub fn breaking_point(&self, id: i64) -> Result<i32> {
            Ok(match self.plan_of(id)?.map(|p| p.break_at).as_deref() {
                Some("a little hurt") => 70,
                Some("near death") => 20,
                Some("never") => 0,
                _ => 44,
            })
        }

        /// Who they're going for, if their plan names someone still standing here.
        pub fn planned_target(&self, id: i64, here: i64) -> Result<Option<i64>> {
            let Some(t) = self.plan_of(id)?.and_then(|p| p.target) else { return Ok(None) };
            let ok: bool = self
                .db
                .query_row(
                    "SELECT COUNT(*) > 0 FROM entities WHERE id = ?1 AND location_id = ?2 AND alive = 1 AND health > 5",
                    params![t, here],
                    |r| r.get(0),
                )
                .map_err(err)?;
            Ok(ok.then_some(t))
        }

        /// An ability a foe uses this round, if any: their plan's, or one that fits the moment.
        pub fn foe_ability(&self, referee: &mut Referee, key: &str, foe: i64, health: i32) -> Result<Option<(String, String, i32)>> {
            let abilities: Vec<(i64, String, String, String)> = {
                let mut stmt = self.db.prepare("SELECT id, name, kind, power FROM abilities WHERE entity_id = ?1 ORDER BY id").map_err(err)?;
                let rows = stmt.query_map(params![foe], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?;
                rows.collect::<std::result::Result<_, _>>().map_err(err)?
            };
            if abilities.is_empty() {
                return Ok(None);
            }
            let strength = |p: &str| match p {
                "minor" => 1,
                "moderate" => 2,
                "major" => 4,
                _ => 6,
            };
            let planned = self.plan_of(foe)?.and_then(|p| p.ability);
            // Hurt: heal if they can.
            if health < 45
                && let Some(h) = abilities.iter().find(|a| a.2 == "heal")
                && self.happens_once(referee, &format!("{key}:heal"), 0.7)?
            {
                return Ok(Some((h.1.clone(), h.2.clone(), strength(&h.3))));
            }
            if let Some(a) = planned.and_then(|p| abilities.iter().find(|a| a.0 == p))
                && self.happens_once(referee, &format!("{key}:plan"), 0.7)?
            {
                return Ok(Some((a.1.clone(), a.2.clone(), strength(&a.3))));
            }
            if let Some(a) = abilities.iter().find(|a| a.2 == "attack")
                && self.happens_once(referee, &format!("{key}:use"), 0.4)?
            {
                return Ok(Some((a.1.clone(), a.2.clone(), strength(&a.3))));
            }
            Ok(None)
        }

        /// Who needs a plan: people with a mind fighting the player here who don't have one yet.
        pub fn need_plans(&self, here: i64) -> Result<Vec<i64>> {
            let mut stmt = self
            .db
            .prepare(
                "SELECT e.id FROM entities e JOIN npc_minds m ON m.entity_id = e.id
                 WHERE e.location_id = ?1 AND e.alive = 1 AND e.hostile = 1 AND e.aware = 1 AND m.personality <> '' AND m.fight = '' ORDER BY e.id LIMIT 6",
            )
            .map_err(err)?;
            let rows = stmt.query_map(params![here], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)
        }

        /// The fight as the Performer sees it: who's on the other side, and the fighters' abilities.
        /// With the targets and ability ids it may use.
        pub fn fight_block(&self, ids: &[i64], player: &str) -> Result<(String, Vec<i64>, Vec<i64>)> {
            let Some(pid) = self.player()? else { return Ok((String::new(), vec![], vec![])) };
            let here = self.entity_location(pid)?.unwrap_or(0);
            let mut targets = vec![pid];
            let mut side = vec![format!("id {pid}: {player}, {}", self.condition_of(pid)?)];
            for m in self.party_with()? {
                if self.entity_location(m.id)? == Some(here) {
                    targets.push(m.id);
                    side.push(format!("id {}: {}, fighting beside {player}, {}", m.id, m.name, self.condition_of(m.id)?));
                }
            }
            let mut abilities = Vec::new();
            let mut lines = Vec::new();
            for &id in ids {
                let mut stmt = self.db.prepare("SELECT id, name, kind, power FROM abilities WHERE entity_id = ?1").map_err(err)?;
                let rows: Vec<(i64, String, String, String)> =
                    stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
                let name = self.body_name(id)?;
                let can = if rows.is_empty() {
                    "none".to_string()
                } else {
                    rows.iter().map(|r| format!("id {}: {} ({}, {})", r.0, r.1, r.2, r.3)).collect::<Vec<_>>().join("; ")
                };
                abilities.extend(rows.iter().map(|r| r.0));
                lines.push(format!("id {id}: {name}, {}. Abilities: {can}", self.condition_of(id)?));
            }
            let block = format!("<opponents>\n{}\n</opponents>\n<fighters>\n{}\n</fighters>", side.join("\n"), lines.join("\n"));
            Ok((block, targets, abilities))
        }

        /// Stores the Performer's plans. Ids, targets and abilities must be ones it was shown, and
        /// an ability must be the fighter's own. Call with the turn set.
        pub fn apply_fight_plans(&self, plans: &[Plan], ids: &[i64], targets: &[i64]) -> Result<usize> {
            let mut n = 0;
            for p in plans.iter().filter(|p| ids.contains(&p.id)) {
                let mut p = p.clone();
                if !STANCES.contains(&p.stance.as_str()) {
                    p.stance = "steady".into();
                }
                if !BREAK_AT.contains(&p.break_at.as_str()) {
                    p.break_at = "badly hurt".into();
                }
                if p.target.is_some_and(|t| !targets.contains(&t)) {
                    p.target = None;
                }
                if let Some(a) = p.ability {
                    let own: bool = self
                        .db
                        .query_row("SELECT COUNT(*) > 0 FROM abilities WHERE id = ?1 AND entity_id = ?2", params![a, p.id], |r| r.get(0))
                        .map_err(err)?;
                    if !own {
                        p.ability = None;
                    }
                }
                let j = json!({ "id": p.id, "stance": p.stance, "target": p.target, "break_at": p.break_at, "ability": p.ability, "why": p.why.chars().take(120).collect::<String>() });
                self.db.execute("UPDATE npc_minds SET fight = ?2 WHERE entity_id = ?1", params![p.id, j.to_string()]).map_err(err)?;
                n += 1;
            }
            Ok(n)
        }

        /// The fight here is over: everyone's plan is forgotten.
        pub fn clear_fight_plans(&self, here: i64) -> Result<()> {
            self.db
            .execute("UPDATE npc_minds SET fight = '' WHERE fight <> '' AND entity_id IN (SELECT id FROM entities WHERE location_id = ?1 OR alive = 0 OR hostile = 0)", params![here])
            .map_err(err)?;
            Ok(())
        }
    }
}

pub(crate) mod theft {
    //! What a theft came away with. The referee rules whether the hand was quick enough; the thing
    //! itself is often one nobody had listed before ("the keys on her belt"), and it used to depend
    //! on the tracker's wording whether it ever reached the pack: a critical success once left the
    //! player with nothing (playtest, Dec 2026). A theft ruled a success now always leaves with
    //! something: the victim's own listed item at once, or else what the narration shows being taken.
    use crate::npc::{speech, words};
    use crate::world::delta::{Delta, Who};
    use crate::world::items::{To, some_of};
    use crate::world::{Result, World, err};
    use rusqlite::params;
    use serde::{Deserialize, Serialize};

    const META: &str = "stolen";

    /// A theft that succeeded on this turn, waiting for the narration to show what it was.
    #[derive(Clone, Debug, Serialize, Deserialize)]
    pub struct Loot {
        turn: String,
        /// Who has it: the player, or a companion sent to do it.
        by: i64,
        how: String,
        #[serde(default)]
        pub item: String,
    }

    fn bare(s: &str) -> Vec<String> {
        s.to_lowercase()
            .replace('\u{2019}', "'")
            .split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-')
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect()
    }

    /// The words that say what a thing is: "keys" in "small brass keys", both in "ring of keys".
    fn heads(name: &str) -> Vec<String> {
        let all = bare(name);
        all.split(|w| w == "of")
            .filter_map(|part| part.last())
            .map(|w| w.strip_suffix('s').filter(|s| s.len() > 2).unwrap_or(w).to_string())
            .collect()
    }

    fn same(a: &str, b: &str) -> bool {
        let b = heads(b);
        heads(a).iter().any(|w| b.contains(w))
    }

    /// The thing someone means to steal, from their own words: "lift the keys off her belt while she
    /// pours" is after the keys. Nothing when they name nothing, or nothing a pack could hold.
    fn wanted(text: &str) -> Option<String> {
        const TAKE: [&str; 21] = [
            "steal",
            "lift",
            "swipe",
            "snatch",
            "pinch",
            "nick",
            "pocket",
            "filch",
            "palm",
            "grab",
            "slip",
            "ease",
            "pluck",
            "cut",
            "unhook",
            "nab",
            "pilfer",
            "pickpocket",
            "take",
            "pull",
            "get",
        ];
        const SKIP: [&str; 14] = ["the", "a", "an", "some", "his", "her", "their", "its", "my", "that", "those", "these", "one", "both"];
        const STOP: [&str; 32] = [
            "off", "from", "out", "while", "without", "before", "after", "and", "when", "as", "with", "for", "into", "onto", "in", "on", "at",
            "under", "right", "quietly", "then", "to", "by", "away", "hanging", "beside", "behind", "that", "who", "he", "she", "they",
        ];
        const NOTHING: [&str; 44] = [
            "something",
            "anything",
            "whatever",
            "everything",
            "it",
            "them",
            "him",
            "her",
            "me",
            "stuff",
            "thing",
            "things",
            "belongings",
            "valuables",
            "kiss",
            "glance",
            "look",
            "peek",
            "moment",
            "breath",
            "attention",
            "heart",
            "show",
            "secret",
            "secrets",
            "advantage",
            "chance",
            "care",
            "time",
            "idea",
            "hand",
            "hands",
            "horse",
            "horses",
            "ship",
            "boat",
            "cart",
            "wagon",
            "carriage",
            "house",
            "pocket",
            "pockets",
            "close",
            "closer",
        ];
        let plain = speech::without(text);
        for clause in plain.split(['.', ',', ';', '!', '?', '\n', '(', ')']) {
            let w = bare(clause);
            for i in 0..w.len() {
                if !TAKE.contains(&w[i].as_str()) {
                    continue;
                }
                let thing: Vec<&str> = w[i + 1..]
                    .iter()
                    .map(String::as_str)
                    .skip_while(|x| SKIP.contains(x) || x.ends_with("'s") || x.ends_with("s'"))
                    .take_while(|x| !STOP.contains(x) && !x.ends_with("'s"))
                    .take(5)
                    .collect();
                let Some(last) = thing.last() else { continue };
                let name = thing.join(" ");
                if !NOTHING.contains(last) && *last != "of" && !crate::world::delta::is_money(&name) {
                    return Some(name);
                }
            }
        }
        None
    }

    impl World {
        /// A theft just ruled a success. Something the victim is listed with changes hands now, and
        /// the line says so; anything else is kept for `secure` once it's been told.
        pub(in crate::narration) fn settle_theft(&self, by: i64, victim: Option<i64>, how: &str, named: Option<&str>) -> Result<Option<String>> {
            let named = named.map(str::trim).filter(|n| !n.is_empty() && victim.is_none());
            let item = named.map(String::from).or_else(|| wanted(how)).unwrap_or_default();
            if let (Some(victim), false) = (victim, item.is_empty()) {
                let mut q = self.db.prepare_cached("SELECT id, name FROM items WHERE owner_id = ?1 AND category <> 'coins'").map_err(err)?;
                let held: Vec<(i64, String)> =
                    q.query_map([victim], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)?;
                let mut hits = held.iter().filter(|(_, n)| same(n, &item));
                if let (Some((id, name)), None) = (hits.next(), hits.next()) {
                    let (n, have) = self.asked_for(*id, name, how)?;
                    self.hand_over(*id, n, To::Person(by))?;
                    return Ok(Some(format!("{} now has {}.", self.body_name(by)?, some_of(name, n, have))));
                }
            }
            let loot = Loot { turn: self.turn.clone(), by, how: how.to_string(), item };
            self.set_meta(META, &serde_json::to_string(&loot).map_err(|e| e.to_string())?)?;
            Ok(None)
        }

        /// What was stolen on the player's message `turn`, going by what they wrote when the ruling
        /// itself didn't name it.
        pub fn loot(&self, turn: &str, wrote: &str) -> Result<Option<Loot>> {
            let Some(mut loot) = self.meta(META)?.and_then(|j| serde_json::from_str::<Loot>(&j).ok()).filter(|l| !turn.is_empty() && l.turn == turn)
            else {
                return Ok(None);
            };
            if loot.item.is_empty() {
                loot.item = wanted(wrote).unwrap_or_default();
            }
            Ok((!loot.item.is_empty()).then_some(loot))
        }

        /// A new turn: whatever was stolen on an earlier one has been told by now. Kept any longer, it
        /// let something like it turn up in the middle of a later fight.
        pub(in crate::narration) fn forget_theft(&self) -> Result<()> {
            let old = self.meta(META)?.is_some_and(|j| serde_json::from_str::<Loot>(&j).map_or(true, |l| l.turn != self.turn));
            if old {
                self.db.execute("DELETE FROM meta WHERE key = ?1", params![META]).map_err(err)?;
            }
            Ok(())
        }

        /// Whether this is what the thief just got away with, so it may turn up even mid-fight.
        pub(in crate::narration) fn just_stolen(&self, item: &str) -> Result<bool> {
            Ok(self.meta(META)?.and_then(|j| serde_json::from_str::<Loot>(&j).ok()).is_some_and(|l| same(&l.item, item)))
        }
    }

    /// Makes sure what was stolen is among the changes of the reply that tells of it. `proposed` is
    /// what the tracker said before anything was cleared out: its name for the thing is the better
    /// one ("ring of keys"). The narration has the last word: when it says there was nothing to
    /// take, or never mentions it, nothing is made up.
    pub fn secure(
        mut kept: Vec<Delta>,
        proposed: &[Delta],
        loot: Option<&Loot>,
        player: Option<i64>,
        narration: &str,
    ) -> (Vec<Delta>, Option<String>) {
        let Some(loot) = loot else { return (kept, None) };
        let is_it = |d: &&Delta| match d {
            Delta::Gain { item, item_id: None, .. } => same(item, &loot.item) && !crate::world::delta::is_money(item),
            _ => false,
        };
        // Picked up as a listed item, or already told right.
        if kept.iter().any(|d| is_it(&d) || matches!(d, Delta::Gain { item, .. } if same(item, &loot.item))) {
            return (kept, None);
        }
        let heads = heads(&loot.item);
        let cues: Vec<&str> = heads.iter().map(String::as_str).collect();
        let Some(quote) = narration.split_inclusive(['.', '!', '?', '\n']).map(str::trim).find(|s| words::affirms(s, &cues)) else {
            return (kept, None);
        };
        let named = proposed.iter().find(is_it).and_then(|d| match d {
            Delta::Gain { item, qty, .. } if words::any(narration, &[item.as_str()]) => Some((item.clone(), (*qty).max(1))),
            _ => None,
        });
        let (item, qty) = named.unwrap_or_else(|| (loot.item.clone(), 1));
        let who = if Some(loot.by) == player { Who::Name("player".into()) } else { Who::Id(loot.by) };
        let note = format!("the theft succeeded, so the {item} is kept");
        kept.push(Delta::Gain { who, item, item_id: None, qty, quote: quote.to_string() });
        (kept, Some(note))
    }
}

// endregion

// region: Conversation and speakers

pub(crate) mod speech {
    //! Dialogue. Whatever sits between quotation marks is someone talking, and talk is only ever a
    //! claim: a lie, a boast, a plan, a story about last winter. It never changes the world by itself.
    //!
    //! - The tracker and the Cartographer never see dialogue: Rust replaces it before their prompts
    //!   are built, and checks every tracked change's quote against the replaced text, so nothing can
    //!   come from inside the quotes. The interpreter sees it replaced too, except the player's own
    //!   words when someone present trades (<said>), so "a bowl of stew, what do I owe you" can be a
    //!   purchase; even then words alone are only talking or a deal (resolve::DEALS).
    //! - Rust reads the player's own dialogue itself: it records what they said, works out who they're
    //!   talking to from the names in it, and a turn that's only speech skips the interpreter (unless
    //!   someone here trades) and can only be talking.

    /// Stands in for each piece of dialogue that was taken out.
    pub const SAID: &str = "\"...\"";

    /// Splits text into pieces, each marked true when it's dialogue (with its quote marks).
    /// Straight "...", curly \u{201C}...\u{201D} and guillemets. Speech running over several
    /// paragraphs opens every paragraph without closing it, so a quote left open ends at the line break.
    pub fn pieces(text: &str) -> Vec<(bool, &str)> {
        let mut out = Vec::new();
        let mut start = 0;
        let mut close: Option<&[char]> = None;
        for (i, c) in text.char_indices() {
            match close {
                None => {
                    let closer: Option<&[char]> = match c {
                        '"' => Some(&['"', '\u{201D}']),
                        '\u{201C}' => Some(&['\u{201D}', '"']),
                        '\u{201E}' => Some(&['\u{201C}', '\u{201D}', '"']),
                        '\u{AB}' => Some(&['\u{BB}']),
                        _ => None,
                    };
                    if closer.is_some() {
                        if i > start {
                            out.push((false, &text[start..i]));
                        }
                        start = i;
                        close = closer;
                    }
                }
                Some(cl) => {
                    if c == '\n' {
                        out.push((true, &text[start..i]));
                        start = i;
                        close = None;
                    } else if cl.contains(&c) {
                        let end = i + c.len_utf8();
                        out.push((true, &text[start..end]));
                        start = end;
                        close = None;
                    }
                }
            }
        }
        if start < text.len() {
            out.push((close.is_some(), &text[start..]));
        }
        out
    }

    const MARKS: [char; 6] = ['"', '\u{201C}', '\u{201D}', '\u{201E}', '\u{AB}', '\u{BB}'];

    /// What was said, piece by piece, without the quote marks.
    pub fn spoken(text: &str) -> Vec<String> {
        pieces(text)
            .into_iter()
            .filter(|(said, _)| *said)
            .map(|(_, p)| p.trim_matches(|c: char| MARKS.contains(&c) || c.is_whitespace()).to_string())
            .filter(|p| !p.is_empty() && p != "...")
            .collect()
    }

    /// The text with every piece of dialogue replaced by "...".
    pub fn without(text: &str) -> String {
        pieces(text).into_iter().map(|(said, p)| if said { SAID } else { p }).collect()
    }

    /// True when the player is talking to the storyteller about the game, not playing: the message
    /// starts with an OOC mark, or is wrapped in double brackets. Rust reads the mark itself (no AI
    /// guesses it), so a character giving up or changing plans is never mistaken for it.
    pub fn is_ooc(text: &str) -> bool {
        let t = text.trim();
        let lower = t.to_lowercase();
        let opens = lower.trim_start_matches(['(', '[', '{', ' ']);
        let ooc_mark = opens.starts_with("ooc") && !opens[3..].starts_with(|c: char| c.is_alphanumeric());
        ooc_mark || (t.starts_with("((") && t.ends_with("))")) || (t.starts_with("[[") && t.ends_with("]]"))
    }

    /// True when the text has any dialogue in it.
    pub fn has_speech(text: &str) -> bool {
        pieces(text).iter().any(|(said, _)| *said)
    }

    /// Words that say a message is being typed or read on a screen, or kept from someone's eyes. Not a
    /// letter, a sign or a scroll: anyone there can read those, and reading one is no secret.
    static WRITTEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
        r"(?i)\b(?:typ(?:e|es|ed|ing) (?:back|out|(?:out )?an? (?:quick |short )?(?:reply|message|text|answer)|with (?:my|your|her|his|their) thumbs)",
        r"|(?:i|she|he|they|you|we) (?:\p{L}+ly )?(?:text(?:s|ed)?|messag(?:e|es|ed))",
        r"|(?:and|then) (?:\p{L}+ly )?(?:text(?:s|ed)?|messag(?:e|es|ed)) (?:me|you|him|her|them|us|my|your|his|back|(?-i:\p{Lu})\p{L}*)",
        r"|(?-i:\p{Lu})\p{L}+ (?:texted|messaged|texts (?:me|you|him|her|them|us|back))",
        r"|(?:send|sends|sent|sending|shoot|shoots|write|writes|wrote) (?:(?:me|you|him|her|them|(?-i:\p{Lu})\p{L}+) )?(?:an? |the |my |your |her |his |their )?(?:quick |short )?(?:text(?: message)?|dm|(?:private|direct) message)",
        r"|(?:read|reads|reading) (?:the |my |your |her |his |their )?(?:new |latest )?(?:texts?(?: messages?)?|dms?) (?:from|on (?:my|your|her|his|their|the) (?:phone|screen))",
        r"|(?:nobody|no one)(?: else)? (?:here )?(?:can|could) (?:see|read) (?:the |my |your |her |his |their )?(?:screen|phone|message|text)s?",
        r"|(?:hid|hide|hides|hiding|conceal|conceals|cover|covers|shield|shields) (?:the |my |your |her |his |their )?(?:phone(?:['’]s)? )?screen)\b"
    )).unwrap()
    });

    /// A message coming in, as the reply to one tells it.
    static INCOMING: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
        r"(?i)\b(?:(?:phone|screen) (?:\p{L}+ly )?(?:buzz|light|ping|vibrat|flash|chime|show|glow|read|displa)\p{L}*",
        r"|(?:texts?|messages?|repl(?:y|ies)|answer|notification) (?:\p{L}+ly )?(?:arriv|com|appear|pop|flash|read|from|back|on (?:the|your|my) (?:screen|phone))\p{L}*",
        r"|new (?:text|message)|(?:texts?|types?|messages) (?:you |me )?back)\b"
    )).unwrap()
    });

    /// Stands in for the words of a message.
    const MESSAGE: &str = "(private message)";

    /// The text without what its written messages say, and those words, each in quote marks. Only the
    /// message goes: that it was sent, and everything else in the turn, stays. With `sent` (the
    /// messages the player just wrote), the text is the reply to them, so what comes in on a screen
    /// and what repeats their words goes as well.
    fn split_messages(text: &str, sent: Option<&str>) -> (String, String) {
        let written = |s: &str| WRITTEN.is_match(s) || (sent.is_some() && INCOMING.is_match(s));
        let (mut out, mut hidden) = (String::with_capacity(text.len()), String::new());
        for line in text.split_inclusive('\n') {
            let parts = pieces(line);
            // Whether the last quotation was a message: “A.” “B.” is one message in two.
            let mut before = false;
            for (i, (said, part)) in parts.iter().enumerate() {
                if *said {
                    let lead = i.checked_sub(1).map_or("", |j| parts[j].1).trim_end();
                    let tail = parts.get(i + 1).map_or("", |p| p.1);
                    let tail = tail.split(['.', '!', '?', ';', '\n']).next().unwrap_or("");
                    // "I text Mara. “One minute,” I tell Oda." says the line aloud.
                    let ended = lead.is_empty() || lead.ends_with(['.', '!', '?', ';']);
                    let aloud = ended && SAYS.is_match(tail) && !written(tail);
                    let last = lead.trim_end_matches(['.', '!', '?', ';']).rsplit(['.', '!', '?', ';']).next().unwrap_or("");
                    let message = !aloud && (written(last) || written(tail) || (before && lead.is_empty())) || sent.is_some_and(|m| echoes(m, part));
                    before = message;
                    if message {
                        hidden.push_str(part);
                        out.push_str(MESSAGE);
                        // Its full stop was the sentence's too.
                        if part.trim_end_matches(MARKS).ends_with(['.', '!', '?', '…']) {
                            out.push('.');
                        }
                    } else {
                        out.push_str(part);
                    }
                    continue;
                }
                for sentence in part.split_inclusive(['.', '!', '?', ';']) {
                    // "She sends back where the copper is": an answer that gives the message away.
                    if sent.is_some_and(|m| ANSWERING.is_match(sentence) && echoes(m, &format!("“{sentence}”"))) {
                        out.push_str(if sentence.starts_with(' ') { " " } else { "" });
                        out.push_str(MESSAGE);
                        out.push('.');
                        continue;
                    }
                    // What it says, told outside quotation marks: "I text her that I'm late, then sit."
                    let from = WRITTEN.find(sentence).or_else(|| sent.and_then(|_| INCOMING.find(sentence))).map(|m| m.end());
                    let told = from.and_then(|at| TELLING.find(&sentence[at..]).map(|m| (at + m.start(), at + m.end())));
                    let Some((at, start)) = told else {
                        out.push_str(sentence);
                        continue;
                    };
                    let end = NEXT_DEED
                        .find(&sentence[start..])
                        .map_or_else(|| sentence.trim_end().trim_end_matches(['.', '!', '?', ';']).len(), |m| start + m.start());
                    if sentence.get(start..end).is_none_or(|s| s.trim().is_empty() || s.contains(MESSAGE)) {
                        out.push_str(sentence);
                        continue;
                    }
                    hidden.push_str(&format!("“{}”", &sentence[start..end]));
                    out.push_str(&sentence[..at]);
                    out.push(' ');
                    out.push_str(MESSAGE);
                    out.push_str(&sentence[end..]);
                }
            }
        }
        (out, hidden)
    }

    /// Where a sentence starts to say what a message says, and where it goes on to something else.
    static TELLING: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i) (?:that|saying|asking|telling|about) |: ").unwrap());
    static NEXT_DEED: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i),? (?:then|before|while)\b|, and\b").unwrap());
    static ANSWERING: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(?:sends?|sent|writes?|wrote|texts?|texted|types?|typed|repl(?:y|ies|ied)|answers?|answered|messages?|screen|phone)\b",
        )
        .unwrap()
    });
    static SAYS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(?:say|says|said|tell|tells|told|ask|asks|asked|whisper|whispers|call|calls|shout|shouts|mutter|mutters|murmur|murmurs|add|adds|reply|replies|answer|answers)\b").unwrap()
    });

    /// The text as anyone in the room could follow it: what was typed or read on a screen is not said
    /// aloud, whatever marks are around it.
    pub fn without_messages(text: &str) -> std::borrow::Cow<'_, str> {
        if WRITTEN.is_match(text) { split_messages(text, None).0.into() } else { text.into() }
    }

    /// The reply to a turn, without what came in on a screen when the player wrote someone a message.
    pub fn without_message_reply<'a>(player: &str, reply: &'a str) -> std::borrow::Cow<'a, str> {
        let sent = if WRITTEN.is_match(player) { split_messages(player, None).1 } else { String::new() };
        if sent.is_empty() { without_messages(reply) } else { split_messages(reply, Some(&sent)).0.into() }
    }

    /// Whether the text says what a written message says, or that a screen is kept from others.
    pub fn written_exchange(text: &str) -> bool {
        pieces(text).iter().any(|(quoted, part)| !quoted && WRITTEN.is_match(part))
    }

    /// Only attribution outside the quotation can make this a private exchange.
    /// A character saying "never whisper" is not an instruction to the game.
    pub fn confided(text: &str) -> bool {
        static PRIVATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        // "Only to find the door locked" is no confidence, "only to Oda" is.
        regex::Regex::new(r"(?i)\b(?:whisper(?:s|ed|ing)?|confid(?:e|es|ed|ing)|privately|in private|in confidence|only to (?:you|me|him|her|them|us|the|(?-i:\p{Lu})\p{L}*)|out of earshot|into [^.!?\n]{1,60}['’]s ear)\b").unwrap());
        // Rain and silk whisper all the time in prose, and nobody is keeping a secret.
        static SCENERY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?i)\b(?:wind|breeze|rain|snow|sleet|leaves|branches|trees|pines|grass|reeds|waves|water|tide|surf|sea|river|sand|silk|fabric|cloth|curtains?|pages|paper|embers|flames|fire|skirts?|robes?|cloaks?)\s+(?:\p{L}+ly\s+)?whisper(?:s|ed|ing)?\b").unwrap()
        });
        PRIVATE.is_match(text) && pieces(text).iter().any(|(quoted, part)| !quoted && PRIVATE.is_match(&SCENERY.replace_all(part, "")))
    }

    /// Confided or written: not everyone there heard it.
    pub fn private_exchange(text: &str) -> bool {
        confided(text) || written_exchange(text)
    }

    /// Said to someone in particular ("I tell Oda", "she says to Pell") rather than to the player or
    /// to the whole company. Call with the words around a line, never with the line itself.
    pub fn told_someone(around: &str) -> bool {
        static TOLD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?i)\b(?:tell|tells|told|telling|(?:say|says|said|saying|mutters?|muttered|murmurs?|murmured|speaks?|spoke) to)\s+((?:the|an?)\s+)?([\p{L}'’-]+)").unwrap()
        });
        const ALL: [&str; 22] = [
            "you",
            "me",
            "us",
            "myself",
            "everyone",
            "everybody",
            "anyone",
            "all",
            "if",
            "whether",
            "that",
            "by",
            "from",
            "how",
            "what",
            "which",
            "who",
            "where",
            "when",
            "no",
            "more",
            "it",
        ];
        const COMPANY: [&str; 25] = [
            "table",
            "room",
            "group",
            "crowd",
            "company",
            "party",
            "others",
            "house",
            "hall",
            "tavern",
            "bar",
            "crew",
            "whole",
            "entire",
            "assembled",
            "truth",
            "story",
            "tale",
            "time",
            "rest",
            "difference",
            "news",
            "lie",
            "joke",
            "different",
        ];
        TOLD.captures_iter(around).any(|c| {
            let word = c[2].to_lowercase();
            !(if c.get(1).is_some() { &COMPANY[..] } else { &ALL[..] }).contains(&word.as_str())
        })
    }

    /// Happening where the people here can't see or hear it.
    pub fn offscreen(around: &str) -> bool {
        static AWAY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?i)\b(?:offscreen|off-screen|across town|elsewhere|out of sight|unbeknownst|secretly)\b").unwrap()
        });
        AWAY.is_match(around)
    }

    /// True when `line` repeats something from `told`: "Violet, got it" gives away what one person
    /// was just told as surely as the telling did.
    pub fn echoes(told: &str, line: &str) -> bool {
        const PLAIN: [&str; 43] = [
            "that", "this", "with", "have", "what", "your", "will", "know", "there", "here", "from", "they", "them", "then", "than", "when", "where",
            "about", "just", "like", "want", "need", "think", "tell", "come", "going", "good", "well", "been", "were", "some", "would", "could",
            "should", "right", "time", "back", "look", "make", "take", "into", "over", "never",
        ];
        let known: std::collections::HashSet<String> =
            spoken(told).iter().flat_map(|s| words(s)).filter(|w| w.chars().count() >= 4 && !PLAIN.contains(&w.as_str())).collect();
        !known.is_empty() && spoken(line).iter().flat_map(|s| words(s)).any(|w| known.contains(&w))
    }

    /// Only what is outside the quotation marks.
    pub fn around(text: &str) -> String {
        pieces(text).into_iter().map(|(said, p)| if said { "“…”" } else { p }).collect()
    }

    /// A spoken question can mention a bystander without addressing them. When
    /// attribution fails, don't search everyone's memories for a plausible answer.
    pub fn dialogue_question(text: &str) -> bool {
        let t = text.trim_start();
        (t.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("I ask "))
            || (t.contains('?') && pieces(t).iter().any(|(said, part)| *said && part.contains('?'))))
            && !is_ooc(t)
    }

    /// Words that only frame a line of dialogue ("I tell him quietly", "she says") and don't make an
    /// action of their own.
    const FRAMING: &[&str] = &[
        "everyone",
        "everybody",
        "both",
        "all",
        "privately",
        "only",
        "confide",
        "into",
        "ear",
        "i",
        "me",
        "my",
        "myself",
        "m",
        "ll",
        "d",
        "s",
        "re",
        "ve",
        "we",
        "us",
        "our",
        "you",
        "your",
        "he",
        "him",
        "his",
        "she",
        "her",
        "they",
        "them",
        "their",
        "it",
        "its",
        "to",
        "at",
        "toward",
        "towards",
        "the",
        "a",
        "an",
        "and",
        "then",
        "but",
        "so",
        "as",
        "with",
        "in",
        "on",
        "under",
        "out",
        "back",
        "up",
        "over",
        "again",
        "just",
        "simply",
        "also",
        "too",
        "still",
        "once",
        "more",
        "voice",
        "low",
        "tone",
        "breath",
        "quietly",
        "softly",
        "loudly",
        "calmly",
        "coldly",
        "firmly",
        "gently",
        "slowly",
        "finally",
        "sweetly",
        "flatly",
        "dryly",
        "sharply",
        "warmly",
        "say",
        "says",
        "said",
        "saying",
        "ask",
        "asks",
        "asked",
        "tell",
        "tells",
        "told",
        "reply",
        "replies",
        "replied",
        "answer",
        "answers",
        "answered",
        "whisper",
        "whispers",
        "whispered",
        "shout",
        "shouts",
        "shouted",
        "yell",
        "yells",
        "yelled",
        "call",
        "calls",
        "called",
        "mutter",
        "mutters",
        "muttered",
        "murmur",
        "murmurs",
        "murmured",
        "add",
        "adds",
        "added",
        "continue",
        "continues",
        "respond",
        "responds",
        "growl",
        "growls",
        "snap",
        "snaps",
        "sigh",
        "sighs",
        "laugh",
        "laughs",
        "chuckle",
        "chuckles",
        "scoff",
        "scoffs",
        "smile",
        "smiles",
        "grin",
        "grins",
        "nod",
        "nods",
        "shrug",
        "shrugs",
        "speak",
        "speaks",
        "greet",
        "greets",
        "insist",
        "insists",
        "plead",
        "pleads",
        "beg",
        "begs",
        "lie",
        "lies",
        "warn",
        "warns",
        "promise",
        "promises",
        "offer",
        "offers",
        "try",
        "tries",
        "go",
        "goes",
    ];

    /// True when a turn is nothing but dialogue: there's speech, and every word outside the quotes
    /// only frames it or names someone present ("I tell Oda quietly"). Such a turn can only be talk.
    pub fn only_speech(text: &str, names: &[&str]) -> bool {
        if !has_speech(text) {
            return false;
        }
        let names: Vec<String> = names.iter().flat_map(|n| words(n)).collect();
        pieces(text).into_iter().filter(|(said, _)| !*said).flat_map(|(_, p)| words(p)).all(|w| FRAMING.contains(&w.as_str()) || names.contains(&w))
    }

    fn words(s: &str) -> Vec<String> {
        s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
    }
}

pub(crate) mod words {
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
        if let Some(last) = cue.chars().last()
            && let Some(r) = rest.strip_prefix(last)
            && ["ed", "ing", "er", "ers"].contains(&r)
        {
            return true;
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
}

#[path = "compose.rs"]
pub(crate) mod compose;

pub(crate) mod story {
    //! Per story bookkeeping that keeps the narrator prompt append-only:
    //! - the epoch start: the message the current history window begins at. It only moves at an epoch
    //!   boundary (history too long), so between boundaries every prompt extends the last one exactly.
    //! - GM notes: the extra facts that ride along with each player turn (Codex lore for now, referee
    //!   outcomes, state changes and memories later). Stored, so the same turn always renders the same.

    use std::collections::{HashMap, HashSet};
    use std::fs;
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use crate::npc::compose::{self, CodexEntryIn, MessageIn, StoryIn};

    #[derive(Serialize, Deserialize, Clone, Default)]
    pub struct Note {
        pub text: String,
        /// Codex entries this note brought into view.
        pub codex: Vec<String>,
        /// Memory passages this note brought back, as "turn/kind".
        #[serde(default)]
        pub memories: Vec<String>,
        /// Refresh quotations on a retry without rerolling the outcome or nudges.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pub refresh_memory: bool,
        /// The turn was the player's word (a nudge that overrules, npc.rs): nothing was rolled, and
        /// the tracker records its reply with the referee's limits lifted.
        #[serde(default)]
        pub directed: bool,
        /// Replies generated separately are addressed to the player. A vocative
        /// in one line cannot turn another speaker into a witness.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pub isolated: bool,
    }

    /// What the hybrid searches found for a turn, already judged relevant (see narration::recall_for).
    #[derive(Default)]
    pub struct Recalled {
        /// Codex entries that match the moment by meaning, best first.
        pub codex: Vec<String>,
        /// Memory passages from earlier in the story, in story order.
        pub memories: Vec<Memory>,
    }

    pub struct Memory {
        pub key: String,
        pub when: String,
        pub place: Option<String>,
        pub text: String,
        /// Safe to include in shared context. Evidence still determines witnesses.
        pub shared: bool,
    }

    /// Ends the tag of a memory that can stay in the story when company is present.
    pub const SHARED: &str = " scope=\"scene history\"";
    const LEGACY_SHARED: &str = " heard_by=\"everyone there\"";

    /// A Director choice and the actions it carries, so sending it unedited skips the interpreter.
    #[derive(Serialize, Deserialize, Clone, Default)]
    pub struct Choice {
        pub pinned: crate::npc::resolve::PinnedIntent,
        pub seq: u64,
        /// The narrator message it was offered after (`moment`). Empty for one kept before this was
        /// noted, which is never used: nobody can say what it was about.
        #[serde(default)]
        pub after: String,
    }

    #[derive(Serialize, Deserialize, Clone, Default)]
    pub struct StoryState {
        pub epoch_start: Option<String>,
        pub notes: HashMap<String, Note>,
        /// Recent Director choices by the hash of their text.
        #[serde(default)]
        pub choices: HashMap<String, Choice>,
        #[serde(default)]
        pub choice_seq: u64,
        /// The <threads> block in the narrator's system turn, and the epoch it was taken for. It's
        /// only retaken when the epoch moves, so between cuts the prompt stays append-only.
        #[serde(default)]
        pub threads_block: String,
        #[serde(default)]
        pub threads_epoch: Option<String>,
        /// When a narrator message last finished (unix seconds), for the "Previously" recap.
        #[serde(default)]
        pub last_played: u64,
        /// The last recap and the story position it was written for.
        #[serde(default)]
        pub recap_key: String,
        #[serde(default)]
        pub recap_text: String,
        /// The narrator's recent replies, rerolled away or not, for learning which phrases the
        /// player keeps rejecting (narration.rs).
        #[serde(default)]
        pub generated: Vec<crate::narration::phrases::Generated>,
        /// World changes inferred from the player's nudges, by their words (nudge::key), newest last.
        #[serde(default)]
        pub nudges: Vec<(String, crate::npc::nudge::Reading)>,
    }

    impl StoryState {
        /// Older caches claimed a whole room heard a recalled passage. Keep its
        /// chronology without inferring any witness. Rebuild unsafe quotations.
        fn refresh_legacy_notes(&mut self) {
            for note in self.notes.values_mut() {
                if !note.text.contains("<memory ") {
                    continue;
                }
                let unsafe_quote = note.text.split("<memory ").skip(1).any(|block| {
                    let Some((_, body)) = block.split_once('>') else { return true };
                    let Some((body, _)) = body.split_once("</memory>") else { return true };
                    crate::narration::output::planning(body) || crate::npc::speech::without_messages(body) != body
                });
                if unsafe_quote {
                    note.clear_quotations();
                } else if note.text.contains(LEGACY_SHARED) {
                    note.text = note.text.replace(LEGACY_SHARED, SHARED);
                }
            }
        }

        /// Remove derived quotations, keeping the resolved outcome and other facts.
        pub fn invalidate_memories(&mut self, turns: &HashSet<String>) {
            for note in self.notes.values_mut() {
                if !note.memories.iter().any(|key| key.rsplit_once('/').is_some_and(|(turn, _)| turns.contains(turn))) {
                    continue;
                }
                // Older saved notes have no per-block offsets. Discard all memory blocks in
                // the affected note so the next lookup can choose the best current passages.
                note.clear_quotations();
            }
        }

        /// A nudge already read, with these people there (nudge::cast), or with `cast` None the
        /// newest reading of it whoever was there.
        pub fn reading(&self, key: &str, cast: Option<&str>) -> Option<crate::npc::nudge::Reading> {
            let fits = |k: &str| match cast {
                Some(c) => k.split_once('@') == Some((key, c)),
                None => k.split('@').next() == Some(key),
            };
            self.nudges.iter().rev().find(|(k, _)| fits(k)).map(|(_, r)| r.clone())
        }

        /// Keeps a nudge's reading, and only the most recent few dozen.
        pub fn keep_reading(&mut self, key: &str, cast: &str, r: crate::npc::nudge::Reading) {
            let key = format!("{key}@{cast}");
            self.nudges.retain(|(k, _)| *k != key);
            self.nudges.push((key, r));
            let over = self.nudges.len().saturating_sub(crate::npc::nudge::CACHED);
            self.nudges.drain(..over);
        }

        /// The actions a Director choice carries, when these words are one offered after this very
        /// message. The same words from an earlier moment ("I open the door.") mean this door now,
        /// not that one: they're read like any other turn.
        pub fn choice(&self, text: &str, after: Option<&MessageIn>) -> Option<crate::npc::resolve::PinnedIntent> {
            let c = self.choices.get(&choice_key(text))?;
            after.is_some_and(|m| c.after == moment(m)).then(|| c.pinned.clone())
        }

        /// Keeps a choice offered after `after`, and only the most recent few dozen.
        pub fn keep_choice(&mut self, text: &str, after: Option<&MessageIn>, pinned: crate::npc::resolve::PinnedIntent) {
            self.choice_seq += 1;
            self.choices.insert(choice_key(text), Choice { pinned, seq: self.choice_seq, after: after.map(moment).unwrap_or_default() });
            if self.choices.len() > 60 {
                let cutoff = self.choice_seq.saturating_sub(60);
                self.choices.retain(|_, c| c.seq > cutoff);
            }
        }
    }

    /// A point in the story: a message, in the version it stands in.
    pub fn moment(m: &MessageIn) -> String {
        format!("{}:{}", m.id, variant(&m.text))
    }

    /// Choices are matched by their words, not how they're typed: the play screen curls quotes and may trim spaces.
    pub fn choice_key(text: &str) -> String {
        let words: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
        format!("{:x}", crate::stable_hash(&words.split_whitespace().collect::<Vec<_>>().join(" ")))
    }

    /// Identifies one version of a narrator message, for keeping each reroll's world changes.
    pub fn variant(text: &str) -> String {
        format!("{:x}", crate::stable_hash(text.trim()))
    }

    /// Writes a file so a crash mid-write can never leave it half written.
    pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
        crate::paths::write_whole(path, text.as_bytes())
    }

    /// Notes are keyed by message id and text, so editing a player message makes a fresh note.
    pub fn note_key(m: &MessageIn) -> String {
        format!("{}:{:x}", m.id, crate::stable_hash(m.text.trim()))
    }

    /// Every story's notes, read from its folder the first time they're needed: state.json, with the
    /// version before it beside it (state.prev.json) for when that one can't be read.
    pub struct Stories {
        dir: PathBuf,
        map: HashMap<String, StoryState>,
        /// Stories whose files belong to someone else now (deleted, or being replaced from a backup):
        /// a job finishing late mustn't write them back.
        closed: HashSet<String>,
        /// Stories whose notes are there but couldn't be opened. Never saved over.
        locked: HashSet<String>,
        /// What the player should hear about their notes, until it's told.
        warnings: HashMap<String, String>,
    }

    fn safe_id(id: &str) -> String {
        id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
    }

    /// A notes file as it was found.
    enum Found {
        Notes(Box<StoryState>),
        Missing,
        /// It opens, and what's in it isn't notes.
        Damaged(String),
        /// It's there and wouldn't open.
        Locked(String),
    }

    fn read_notes(path: &Path) -> Found {
        let mut why = String::new();
        // Something else reading it (a virus scanner, a copy being made) is done in moments.
        for n in 0..5 {
            if n > 0 {
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
            match fs::read(path) {
                Ok(bytes) => {
                    return match serde_json::from_slice(&bytes) {
                        Ok(s) => Found::Notes(Box::new(s)),
                        Err(e) => Found::Damaged(e.to_string()),
                    };
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Found::Missing,
                Err(e) => why = e.to_string(),
            }
        }
        Found::Locked(why)
    }

    impl Stories {
        pub fn new(dir: PathBuf) -> Self {
            Stories { dir, map: HashMap::new(), closed: HashSet::new(), locked: HashSet::new(), warnings: HashMap::new() }
        }

        fn files(&self, chat: &str) -> (PathBuf, PathBuf) {
            let dir = self.dir.join(safe_id(chat));
            (dir.join("state.json"), dir.join("state.prev.json"))
        }

        pub fn get(&mut self, chat: &str) -> &mut StoryState {
            if !self.map.contains_key(chat) {
                let mut state = self.load(chat);
                state.refresh_legacy_notes();
                self.map.insert(chat.to_string(), state);
            }
            self.map.get_mut(chat).expect("just read")
        }

        fn load(&mut self, chat: &str) -> StoryState {
            let (main, prev) = self.files(chat);
            self.locked.remove(chat);
            let why = match read_notes(&main) {
                Found::Notes(s) => return *s,
                // Never played, or cut off between the two renames in `save`: the version before
                // stands, and nothing is wrong with it.
                Found::Missing => {
                    return match read_notes(&prev) {
                        Found::Notes(s) => *s,
                        _ => StoryState::default(),
                    };
                }
                Found::Damaged(e) => {
                    // Kept beside the new one, never written over.
                    let aside = (1..).map(|n| main.with_file_name(format!("state.damaged{n}.json"))).find(|p| !p.exists()).expect("a free name");
                    match fs::rename(&main, &aside) {
                        Ok(()) => format!("{e}; kept as {}", aside.display()),
                        Err(r) => {
                            self.locked.insert(chat.to_string());
                            format!("{e}; and it couldn't be set aside: {r}")
                        }
                    }
                }
                Found::Locked(e) => {
                    self.locked.insert(chat.to_string());
                    e
                }
            };
            let (state, told) = match read_notes(&prev) {
                Found::Notes(s) => (
                    *s,
                    "The newest notes on this story couldn't be read, so the ones from just before are used. Your messages and world are untouched.",
                ),
                _ => (
                    StoryState::default(),
                    "The storyteller's notes on this story couldn't be read. Your messages and world are untouched, but it may miss details of how earlier turns went.",
                ),
            };
            eprintln!("[story] the notes for {chat} couldn't be read ({why}): {told}");
            self.warnings.insert(chat.to_string(), told.to_string());
            state
        }

        /// What to tell the player about their notes, once.
        pub fn warning(&mut self, chat: &str) -> Option<String> {
            self.get(chat);
            self.warnings.remove(chat)
        }

        /// Gives a story carrying on as a new save (Ai::copy_story) the notes made so far, so its
        /// earlier turns read as they did. The replies kept for learning phrases stay with the first
        /// save: counted for both, each reroll would weigh twice.
        pub fn copy(&mut self, from: &str, to: &str) {
            let state = StoryState { generated: Vec::new(), ..self.get(from).clone() };
            self.map.insert(to.to_string(), state);
            self.save(to);
        }

        /// Lets go of a story without touching its files, and writes none until `reopen`.
        pub fn close(&mut self, chat: &str) {
            self.map.remove(chat);
            self.warnings.remove(chat);
            self.closed.insert(chat.to_string());
        }

        /// The story's files are its own again: they're read afresh.
        pub fn reopen(&mut self, chat: &str) {
            self.map.remove(chat);
            self.warnings.remove(chat);
            self.closed.remove(chat);
        }

        /// Forgets a deleted story and removes its files.
        pub fn remove(&mut self, chat: &str) {
            self.close(chat);
            let (main, prev) = self.files(chat);
            let _ = (fs::remove_file(main), fs::remove_file(prev));
        }

        pub fn save(&mut self, chat: &str) {
            if self.closed.contains(chat) {
                return;
            }
            if self.locked.contains(chat) {
                eprintln!("[story] the notes for {chat} weren't saved: the ones there couldn't be read, and they aren't written over");
                return;
            }
            let (main, prev) = self.files(chat);
            let Some(s) = self.map.get(chat) else { return };
            let result = serde_json::to_string(s).map_err(std::io::Error::other).and_then(|t| {
                // The new one is whole on the disk before the last good one moves aside for it.
                let next = main.with_extension("next");
                crate::paths::write_whole(&next, t.as_bytes())?;
                match fs::rename(&main, &prev) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
                fs::rename(&next, &main)
            });
            if let Err(e) = result {
                eprintln!("[story] could not save GM notes for {chat}: {e}");
            }
        }
    }

    /// True when `kw` appears in `text` as a whole word (both already lowercase).
    fn has_word(text: &str, kw: &str) -> bool {
        if kw.is_empty() {
            return false;
        }
        let mut from = 0;
        while let Some(i) = text[from..].find(kw) {
            let a = from + i;
            let b = a + kw.len();
            let before = text[..a].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
            // Plurals and possessives count: "goblin" fires on "goblins" and "goblin's".
            let rest = &text[b..];
            let ends = |r: &str| r.chars().next().is_none_or(|c| !c.is_alphanumeric());
            let after = ["", "s", "es", "'s", "\u{2019}s", "s'", "s\u{2019}"].iter().any(|suf| rest.starts_with(suf) && ends(&rest[suf.len()..]));
            if before && after {
                return true;
            }
            from = a + kw.len().max(1);
            while !text.is_char_boundary(from) {
                from += 1;
            }
        }
        false
    }

    /// True when a Codex keyword is in the text (lowercase): as a whole word, plural or possessive,
    /// and "city" also as "cities".
    fn keyword_in(text: &str, kw: &str) -> bool {
        let kw = kw.trim().to_lowercase();
        has_word(text, &kw) || kw.strip_suffix('y').filter(|stem| stem.len() >= 2).is_some_and(|stem| has_word(text, &format!("{stem}ies")))
    }

    /// Codex entries whose keywords show up in the given text. Exact keyword hits always fire.
    pub fn codex_hits<'a>(entries: &'a [CodexEntryIn], text: &str) -> Vec<&'a CodexEntryIn> {
        let lower = text.to_lowercase();
        entries.iter().filter(|e| !e.description.trim().is_empty()).filter(|e| e.keywords.iter().any(|k| keyword_in(&lower, k))).collect()
    }

    /// Expand short follow-ups like the embedding query. A new topic should
    /// not bring back lore solely because the previous reply mentioned it.
    pub fn scan_text(s: &StoryIn, last: usize) -> String {
        crate::narration::query_at(s, last)
    }

    /// Codex entries and memory passages already in front of the narrator: brought in by notes of
    /// player turns still inside the window. They aren't sent again.
    pub fn in_view(s: &StoryIn, state: &StoryState, start: usize, last: usize) -> (HashSet<String>, HashSet<String>) {
        let notes: Vec<&Note> = (start.min(last)..last)
            .filter(|&i| s.history[i].role == "player" && !compose::is_commentary(&s.history, i))
            .filter_map(|i| note_for(&s.history[i], state))
            .collect();
        (notes.iter().flat_map(|n| n.codex.iter().cloned()).collect(), notes.iter().flat_map(|n| n.memories.iter().cloned()).collect())
    }

    /// Maximum bytes of lore, including the markup, even for the first matching entry.
    const MAX_LORE_CHARS: usize = 6000;

    fn lore(e: &CodexEntryIn) -> String {
        let kws: Vec<String> = e.keywords.iter().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect();
        let title = compose::attr(crate::world::memory::clip(&kws.join(", "), 256));
        let room = MAX_LORE_CHARS.saturating_sub(title.len() + 32);
        format!("<lore about=\"{title}\">\n{}\n</lore>\n", crate::world::memory::clip(&compose::clean(&e.description), room))
    }

    /// Builds the GM note for the newest player turn: Codex lore that just came up (every exact
    /// keyword hit, then the entries the hybrid search matched by meaning) and memories from earlier
    /// in the story, leaving out whatever is already visible in the current window.
    pub fn make_note(s: &StoryIn, state: &StoryState, start: usize, last: usize, found: &Recalled) -> Note {
        let (codex_seen, memories_seen) = in_view(s, state, start, last);
        let mut note = Note::default();
        let mut added: HashSet<&str> = HashSet::new();
        let by_meaning = found.codex.iter().filter_map(|id| s.codex.iter().find(|e| &e.id == id && !e.description.trim().is_empty()));
        let mut lore_chars = 0;
        for e in codex_hits(&s.codex, &scan_text(s, last)).into_iter().chain(by_meaning) {
            if codex_seen.contains(&e.id) || added.contains(e.id.as_str()) {
                continue;
            }
            let text = lore(e);
            // A big imported lorebook can match a dozen entries at once. Past the budget the rest
            // wait: they aren't marked as sent, so they come in on a later turn that names them.
            if lore_chars + text.len() > MAX_LORE_CHARS {
                continue;
            }
            added.insert(e.id.as_str());
            lore_chars += text.len();
            note.text += &text;
            note.codex.push(e.id.clone());
        }
        note.append_memories(found.memories.iter().filter(|m| !memories_seen.contains(&m.key)));
        note.text = note.text.trim_end().to_string();
        note
    }

    impl Note {
        fn clear_quotations(&mut self) {
            while let Some(start) = self.text.find("<memory ") {
                let end = self.text[start..].find("</memory>").map_or(self.text.len(), |n| start + n + "</memory>".len());
                self.text.replace_range(start..end, "");
            }
            self.memories.clear();
            self.refresh_memory = true;
        }

        pub fn append_memories<'a>(&mut self, memories: impl Iterator<Item = &'a Memory>) {
            self.refresh_memory = false;
            for m in memories {
                let place = m.place.as_deref().map(|p| format!(" where=\"{}\"", compose::attr(p))).unwrap_or_default();
                if !self.text.is_empty() && !self.text.ends_with('\n') {
                    self.text.push('\n');
                }
                let body = compose::untag(&compose::clean(&m.text));
                let shared = if m.shared { SHARED } else { "" };
                self.text += &format!("<memory when=\"{}\"{place}{shared}>\n{body}\n</memory>\n", compose::attr(&m.when));
                self.memories.push(m.key.clone());
            }
        }
    }

    /// The GM note that rides with a player turn. A turn whose words were edited after it was
    /// resolved keeps the note it was resolved with: the world still stands as that note says, and
    /// without it the narrator would lose the outcome and the scene for that turn. (The newest turn
    /// is resolved again under its new words before it's ever rendered, so this only reaches older
    /// ones.) Among several old notes for one message the same one is always picked, so the prompt
    /// stays stable.
    fn note_for<'a>(m: &MessageIn, state: &'a StoryState) -> Option<&'a Note> {
        if let Some(n) = state.notes.get(&note_key(m)) {
            return Some(n);
        }
        let prefix = format!("{}:", m.id);
        state.notes.iter().filter(|(k, _)| k.starts_with(&prefix)).max_by(|a, b| a.0.cmp(b.0)).map(|(_, n)| n)
    }

    /// Old saves mixed generated instructions into GM facts. Filter on read so the
    /// stored note and any user-authored lore remain untouched.
    pub fn facts(note: &str) -> std::borrow::Cow<'_, str> {
        let mut text = std::borrow::Cow::Borrowed(note);
        for (start, end) in [("<craft>", "</craft>"), ("<direction>", "</direction>"), ("<decree>", "</decree>")] {
            let mut cursor = 0;
            while let Some(from) = text[cursor..].find(start).map(|pos| cursor + pos) {
                if text[..from].rfind("<lore ") > text[..from].rfind("</lore>") {
                    let Some(end_lore) = text[from..].find("</lore>") else { break };
                    cursor = from + end_lore + "</lore>".len();
                    continue;
                }
                cursor = from;
                let Some(len) = text[from..].find(end) else { break };
                text.to_mut().replace_range(from..from + len + end.len(), "");
            }
        }
        text
    }

    pub fn note_text<'a>(m: &MessageIn, state: &'a StoryState) -> std::borrow::Cow<'a, str> {
        facts(note_for(m, state).map(|n| n.text.as_str()).unwrap_or(""))
    }

    /// One history message rendered as prompt text.
    pub fn render_scene(history: &[MessageIn], i: usize, state: &StoryState, shared: bool) -> String {
        let m = &history[i];
        if m.role == "narrator" && crate::narration::output::planning(&m.text) {
            return String::new();
        }
        let previous_private = i > 0 && m.role == "narrator" && history[i - 1].role == "player" && crate::npc::speech::confided(&history[i - 1].text);
        if (shared || previous_private || crate::npc::speech::confided(&m.text)) && !m.afterword && !m.epilogue && !m.opening {
            let text = if shared { crate::npc::privacy::group_history(history, i) } else { crate::npc::privacy::shared_text(history, i) };
            return if m.role == "player" {
                compose::cued_turn(&text, &m.cue, &crate::npc::privacy::shared_note(&note_text(m, state)))
            } else {
                compose::model_turn(&text)
            };
        }
        render(m, state)
    }

    /// The same with every word in it, for when the only person the player has ever met is the one
    /// they're with (World::sole_company): what the two of them whispered is theirs to go on from.
    pub fn render_whole(history: &[MessageIn], i: usize, state: &StoryState) -> String {
        let m = &history[i];
        if m.role == "narrator" && crate::narration::output::planning(&m.text) {
            return String::new();
        }
        render(m, state)
    }

    fn render(m: &MessageIn, state: &StoryState) -> String {
        if m.role == "player" && m.afterword {
            compose::afterword_turn(&m.text)
        } else if m.role == "player" {
            compose::cued_turn(&m.text, &m.cue, &note_text(m, state))
        } else if m.opening {
            compose::new_life_request() + &compose::model_turn(&m.text)
        } else if m.epilogue && m.finale {
            compose::finale_request(None) + &compose::model_turn(&m.text)
        } else if m.epilogue {
            compose::epilogue_request(None) + &compose::model_turn(&m.text)
        } else {
            compose::model_turn(crate::narration::output::without_intro(&m.text))
        }
    }
}

pub(crate) mod cast {
    //! A multi-party exchange uses independent requests. Construct every prompt
    //! before generating the first line. Display order is not evidence of hearing.
    use crate::narration::{Ai, Open, Query, Resolved, StoryIn, lock, note_key, sanitize};
    use crate::npc::{compose, speech, story};

    pub(in crate::narration) struct Request {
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
                    // An online model may set the line up first. What follows the speech is dropped.
                    if !quoted && !part.trim().is_empty() && !words.is_empty() {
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
            if !reply.is_empty() {
                return format!("{header}\n\"{reply}\"");
            }
            // Or answer without quotation marks. Shown as written, under their own name.
            let plain = text.split('[').next().unwrap_or_default().trim();
            if plain.is_empty() || speech::has_speech(plain) { format!("{header}\n…") } else { format!("{header}\n{}", sanitize::clean_text(plain)) }
        }
    }

    impl Ai {
        /// Mandatory events and resolved actions still need the world narrator.
        pub(in crate::narration) fn dialogue_note(&self, s: &StoryIn, turn: Option<&Resolved>) -> Option<story::Note> {
            let last = s.history.last()?;
            if !s.systems.world
                || last.cue.iter().any(|name| name.trim() == compose::SCENE_CUE)
                || !s.systems.performer
                || last.role != "player"
                || last.afterword
                || !last.nudge.trim().is_empty()
                || !s.kept.is_empty()
                || turn.is_some_and(|t| t.directed)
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

        fn separate_voices(&self, s: &StoryIn, turn: Option<&Resolved>, query: &Query) -> Result<Vec<Request>, String> {
            let Some(last) = s.history.last() else { return Ok(Vec::new()) };
            if !compose::has_cast(s) || !speech::has_speech(&last.text) {
                return Ok(Vec::new());
            }
            let Some(note) = self.dialogue_note(s, turn) else { return Ok(Vec::new()) };
            let world = self.world(&s.chat_id)?;
            let parts = lock(&world).dialogue_parts(&compose::clean(&s.player.name), &last.text, &last.cue, &last.id, query.personal())?;
            if parts.is_empty() {
                return Ok(Vec::new());
            }
            let mut requests = Vec::with_capacity(parts.len());
            if parts[0].needs_scene || note.text.contains("<outcome>") {
                let action = speech::without(&crate::npc::privacy::shared_text(&s.history, s.history.len() - 1));
                let mut visible = String::new();
                for tag in ["outcome", "condition", "here"] {
                    if let Some((_, tail)) = note.text.split_once(&format!("<{tag}>"))
                        && let Some((body, _)) = tail.split_once(&format!("</{tag}>"))
                    {
                        visible += &format!("<{tag}>{body}</{tag}>\n");
                    }
                }
                let system = compose::system(&s.profile.narration, &compose::style_block(s));
                let input = compose::player_turn(&action, &visible);
                let prompt = format!("{}{}{}{}", compose::BOS, compose::turn("system", &system), input, compose::MODEL_OPEN);
                requests.push(Request { speaker: None, prompt });
            }
            for part in parts {
                let name = compose::untag(&compose::clean(&part.name)).replace(['[', ']', '\r', '\n'], " ");
                let prompt = compose::voice_prompt(s, &part.name, &part.view, &part.heard, part.heard.contains('?'));
                requests.push(Request { speaker: Some(name), prompt });
            }
            let mut st = lock(&self.stories);
            st.get(&s.chat_id).notes.entry(note_key(last)).or_insert(note).isolated = true;
            st.save(&s.chat_id);
            Ok(requests)
        }

        pub(in crate::narration) async fn reply_requests(
            &self,
            s: &StoryIn,
            open: Open,
            turn: Option<&Resolved>,
            query: &Query,
        ) -> Result<Vec<Request>, String> {
            if open == Open::Reply {
                let voices = self.separate_voices(s, turn, query)?;
                if !voices.is_empty() {
                    return Ok(voices);
                }
                if let Some((name, prompt)) = self.personal_answer(s, turn, query) {
                    return Ok(vec![Request { speaker: compose::has_cast(s).then_some(name), prompt }]);
                }
            }
            Ok(vec![Request { speaker: None, prompt: self.narrator_prompt(s, open, turn, query).await }])
        }
    }
}

pub(crate) mod cast_conflicts {
    //! Resolve collisions locally with the existing role description.
    use crate::narration::Ai;
    use crate::world::build::{self, CastIn, EncounterIn, StartIn};
    use regex::{NoExpand, Regex};
    use serde_json::json;

    struct Repair {
        index: usize,
        original: String,
        unique: bool,
    }

    fn mentions(text: &str, name: &str) -> bool {
        text.match_indices(name)
            .any(|(i, _)| !text[..i].ends_with(char::is_alphanumeric) && !text[i + name.len()..].starts_with(char::is_alphanumeric))
    }

    fn repairs(people: &[CastIn], existing: &[String], source: &str) -> Vec<Repair> {
        let clashes = build::clashes(people, existing);
        let mut out = Vec::new();
        for (i, p) in people.iter().enumerate() {
            let name = p.name.trim();
            if name.is_empty() {
                continue;
            }
            // The author's names take precedence over the model's style filter.
            if !clashes.contains(&i) && (build::overused([name]).is_empty() || mentions(source, name)) {
                continue;
            }
            let unique = !existing.iter().any(|n| n.eq_ignore_ascii_case(name))
                && !people.iter().enumerate().any(|(j, other)| i != j && mentions(&other.name, name));
            out.push(Repair { index: i, original: name.to_string(), unique });
        }
        out
    }

    /// The player's entry is removed separately and never renamed.
    fn start_repairs(people: &[CastIn], existing: &[String], source: &str, player: &str) -> Vec<Repair> {
        let key = build::simplify(player);
        let mut jobs = repairs(people, existing, source);
        jobs.retain(|j| key.is_empty() || build::simplify(&j.original) != key);
        jobs
    }

    struct Rename {
        pattern: Regex,
        name: String,
    }

    impl Rename {
        fn update(&self, text: &mut String) {
            if self.pattern.is_match(text) {
                *text = self.pattern.replace_all(text, NoExpand(&self.name)).into_owned();
            }
        }

        fn character(&self, p: &mut CastIn) {
            self.update(&mut p.what);
            self.update(&mut p.doing);
            self.update(&mut p.personality);
            for goal in &mut p.goals {
                self.update(goal);
            }
            for ability in &mut p.abilities {
                self.update(&mut ability.name);
            }
        }

        fn opening(&self, start: &mut StartIn) {
            self.update(&mut start.place.summary);
            self.update(&mut start.area.summary);
            for exit in &mut start.exits {
                self.update(&mut exit.summary);
            }
            for item in &mut start.items {
                self.update(&mut item.name);
                self.update(&mut item.what);
            }
            for feature in &mut start.features {
                self.update(&mut feature.name);
                self.update(&mut feature.what);
            }
        }
    }

    fn apply(people: &mut [CastIn], jobs: &[Repair]) -> Vec<Rename> {
        let mut changes = Vec::new();
        for job in jobs {
            let p = &mut people[job.index];
            p.name = build::plain_name(&p.what);
            let change = Rename { pattern: Regex::new(&format!(r"\b{}\b", regex::escape(&job.original))).unwrap(), name: p.name.clone() };
            if job.unique {
                for person in people.iter_mut() {
                    change.character(person);
                }
                changes.push(change);
            } else {
                // Another person owns this spelling. Don't rewrite their history.
                change.character(p);
            }
        }
        changes
    }

    /// Someone met on the road as a cast of one, or None when it isn't one person.
    fn encounter_cast(met: &EncounterIn) -> Option<Vec<CastIn>> {
        let person = met.kind == "person" && met.count <= 1;
        person.then(|| vec![CastIn { name: met.name.clone(), what: met.what.clone(), doing: met.doing.clone(), ..Default::default() }])
    }

    /// `repairs` for someone met on the road, who is a description as often as a name: "Road Agent"
    /// doesn't clash with the "Road Warden" back in town, only a lone first name or the very same
    /// name does.
    fn road_repairs(cast: &[CastIn], existing: &[String], source: &str) -> Vec<Repair> {
        let mut jobs = repairs(cast, existing, source);
        jobs.retain(|j| {
            let taken = existing.iter().any(|n| n.trim().eq_ignore_ascii_case(&j.original));
            taken || !j.original.contains(char::is_whitespace) || !build::overused([j.original.as_str()]).is_empty()
        });
        jobs
    }

    fn rename_encounter(met: &mut EncounterIn, cast: &[CastIn], changes: &[Rename]) {
        let Some(p) = cast.first() else { return };
        met.name = p.name.clone();
        met.what = p.what.clone();
        met.doing = p.doing.clone();
        for change in changes {
            change.update(&mut met.approach);
        }
    }

    impl Ai {
        pub(in crate::narration) fn fix_start(prompt: &str, player: &str, existing: &[String], start: &mut StartIn) {
            let jobs = start_repairs(&start.people, existing, prompt, player);
            for change in apply(&mut start.people, &jobs) {
                change.opening(start);
            }
            start.exclude_player(player);
        }

        /// Someone met on the road, under a name the story already uses or every story does: a new
        /// name for them, and nothing else about them. Hazards and finds aren't named after people.
        pub(in crate::narration) fn fix_encounter(prompt: &str, existing: &[String], met: &mut EncounterIn) {
            let Some(mut cast) = encounter_cast(met) else {
                // A band or a beast under one of those names is called what it is.
                if !build::overused([met.name.as_str()]).is_empty() && !mentions(prompt, met.name.trim()) {
                    met.name = build::plain_name(&met.what);
                }
                return;
            };
            let jobs = road_repairs(&cast, existing, prompt);
            if jobs.is_empty() {
                return;
            }
            let changes = apply(&mut cast, &jobs);
            rename_encounter(met, &cast, &changes);
        }

        pub(in crate::narration) fn fix_people(prompt: &str, answer: &mut String, existing: &[String], people: &mut [CastIn]) {
            let jobs = repairs(people, existing, prompt.split("<names_taken>").next().unwrap_or(prompt));
            if jobs.is_empty() {
                return;
            }
            apply(people, &jobs);
            *answer = json!({"people":people}).to_string();
        }
    }
}

pub(crate) mod character {
    //! Keep later character fields available without increasing the card budget.
    //! Never write a shortened description back to the library.
    use crate::npc::{compose, privacy};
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

    pub(in crate::narration) fn fit(raw: &str, limit: usize) -> String {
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
    pub(in crate::narration) fn voice(story: &compose::StoryIn, name: &str) -> String {
        let main =
            (story.card.kind == "character" && story.card.cast.as_deref() != Some("group")).then_some((&story.card.name, &story.card.description));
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
                if !cues.contains(&word) && crate::npc::words::affirms(line, &[&word]) {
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
}

pub(crate) mod privacy {
    //! Project the saved conversation into story input once, before any inference,
    //! logging, interpretation, recall, or prompt construction. The library owns
    //! the original player text and never writes this projection back to a save.
    use crate::npc::compose::{MessageIn, PersonIn};
    use crate::npc::speech;
    use regex::Regex;
    use serde::{Deserialize, Deserializer};
    use std::borrow::Cow;
    use std::sync::LazyLock;

    static TAGS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)[\[<]\s*(/?)\s*(private|secret[s]?|thought[s]?|inner[_ ]monologue)\s*[\]>]").unwrap());
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?im)^[\t *>#_-]*(?:my |self[- ])?(?:private(?: (?:notes?|thoughts?))?|secrets?|thoughts?|inner monologue|hidden (?:agenda|identity)|unknown to others)[ \t]*:(?:[ \t*]*\r?\n(?:[ \t]*\S[^\n]*(?:\n|$))+|[^\n]*)").unwrap()
    });
    static INLINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\[(?:private|secrets?|thoughts?|inner monologue)\s*:[^\]]*(?:\]|$)").unwrap());
    static MENTAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)\b(?:
        i\s+(?:(?:silently|privately|secretly|inwardly|quietly)\s+)?
        (?:think(?:\s+to\s+myself)?|wonder|imagine|hope|worry|suspect|realize|fear|wish|know\s+that|remember|decide\s+that|plan\s+to|intend\s+to
        |tell\s+myself|say\s+(?:to\s+myself|in\s+my\s+head)|keep\s+[^.!?;\n]*?to\s+myself
        |(?:don['’]t|do\s+not|never)\s+(?:tell|mention|reveal|say)|hide\s+the\s+fact)
        |in\s+my\s+(?:head|mind|thoughts)|to\s+myself\s+i|my\s+(?:secret\s+(?:is|was|that)|private\s+thought|inner\s+voice|real\s+name\s+is)
        |unbeknownst\s+to\s+(?:them|everyone|anyone|the\s+others)|nobody\s+knows|no\s+one\s+knows
        |i(?:'m|’m|\s+am)\s+(?:thinking|wondering)|thinking\s+to\s+myself|internally|mentally
    )\b",
        )
        .unwrap()
    });
    /// What can follow a thought in the same sentence: "..., so I open the chest", "... and use it".
    static NEXT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?P<link>,\s*(?:(?:and|then|so|but)\s+)*|\s(?:and|then|so|but)\s+(?:then\s+)?)(?P<me>i\s+(?:(?:then|just|simply|quickly|slowly|quietly|carefully|finally)\s+)?)?(?P<verb>[\p{L}'’]+)").unwrap()
    });
    /// "I" and one of these is still the thought, or says nothing anyone could see.
    const INNER: [&str; 45] = [
        "am",
        "was",
        "have",
        "had",
        "know",
        "think",
        "wonder",
        "imagine",
        "hope",
        "worry",
        "suspect",
        "realize",
        "fear",
        "wish",
        "remember",
        "decide",
        "plan",
        "intend",
        "want",
        "need",
        "love",
        "hate",
        "like",
        "feel",
        "believe",
        "doubt",
        "trust",
        "will",
        "would",
        "could",
        "can",
        "might",
        "may",
        "should",
        "must",
        "never",
        "always",
        "still",
        "really",
        "only",
        "secretly",
        "privately",
        "silently",
        "inwardly",
        "mentally",
    ];
    /// Things a player does, in the form "I" takes, for a sentence that doesn't say "I" again.
    const DEEDS: [&str; 62] = [
        "say", "ask", "tell", "call", "reply", "whisper", "shout", "answer", "nod", "smile", "walk", "turn", "wave", "leave", "open", "pick", "hand",
        "step", "reach", "look", "use", "take", "grab", "go", "head", "run", "sit", "stand", "climb", "jump", "kick", "push", "pull", "throw",
        "cast", "draw", "attack", "hit", "strike", "swing", "shoot", "stab", "hide", "sneak", "follow", "enter", "search", "check", "examine",
        "read", "write", "drink", "eat", "buy", "sell", "pay", "give", "put", "close", "lock", "unlock", "wait",
    ];
    /// Words that may give those to someone else: "I think Oda will pick the lock and open the vault".
    const OTHERS: [&str; 20] = [
        "will", "would", "could", "can", "might", "may", "should", "must", "to", "they", "we", "you", "if", "whether", "did", "does", "do", "come",
        "stay", "keep",
    ];

    /// Where what the player does begins again after a thought, and whether its "I" has to be said.
    /// A thought never takes the rest of the turn with it: "I wonder what's inside, so I open the
    /// chest" was once an empty turn, and nothing happened.
    fn deed(rest: &str) -> Option<(usize, bool)> {
        let has = |text: &str, list: &[&str]| text.split(|c: char| !c.is_alphanumeric()).any(|w| list.iter().any(|l| w.eq_ignore_ascii_case(l)));
        NEXT.captures_iter(rest).find_map(|c| {
            let (link, verb) = (&c["link"], c.name("verb").unwrap());
            let before = &rest[..c.get(0).unwrap().start()];
            let joined = link.contains(char::is_alphabetic);
            let word = verb.as_str().split(['\'', '’']).next().unwrap_or("");
            match c.name("me") {
                // "If he moves, I shoot him" is still a plan.
                Some(me) => (!has(word, &INNER)
                    && !verb.as_str().contains(['\'', '’'])
                    && (joined || !has(before, &["if", "when", "once", "unless", "until", "before", "after"])))
                .then_some((me.start(), false)),
                None => (joined && has(word, &DEEDS) && !has(before, &OTHERS) && !has(before, &DEEDS)).then_some((verb.start(), true)),
            }
        })
    }

    /// "I think I'll head to the market", "I wish to buy a sword": what they do, put politely.
    fn meant(mark: &str, after: &str) -> bool {
        static MEANS: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?i)^\s+(?:i|we)(?:['’]ll|['’]d\s+(?:better|like)|\s+(?:will|should|would\s+like)|(?:['’]m|\s+am|['’]re|\s+are)\s+going\s+to)\b",
            )
            .unwrap()
        });
        let mark = mark.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        match mark.as_str() {
            "i think" | "i decide that" => MEANS.is_match(after),
            "i wish" | "i remember" => after.trim_start().get(..3).is_some_and(|w| w.eq_ignore_ascii_case("to ")),
            _ => false,
        }
    }

    static SPOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:say|ask|tell|reply|whisper|shout|call|answer|murmur|announce|speak)\b").unwrap());
    static DISCLOSURE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s*\*?i (?:tell|say to|whisper to) (?:[\p{L}'’-]+ ){1,3}that\s+$").unwrap());

    // Nested or unfinished blocks fail closed. No dependence on a particular
    // language, punctuation, or how the player formats their dialogue.
    pub(in crate::narration) fn explicit(text: &mut String) {
        if text.contains(['[', '<']) {
            let mut stack = Vec::new();
            let mut end = 0;
            let mut out = String::new();
            for caps in TAGS.captures_iter(text) {
                let tag = caps.get(0).unwrap();
                if caps[1].is_empty() {
                    if stack.is_empty() {
                        out.push_str(&text[end..tag.start()]);
                    }
                    stack.push(&text[caps.get(2).unwrap().range()]);
                } else if stack.last().is_some_and(|s| s.eq_ignore_ascii_case(&caps[2])) {
                    stack.pop();
                    if stack.is_empty() {
                        end = tag.end();
                        out.push(' ');
                    }
                }
            }
            if !stack.is_empty() || end != 0 {
                if stack.is_empty() {
                    out.push_str(&text[end..]);
                }
                *text = out;
            }
            if text.contains('[') && text.contains(':') {
                *text = INLINE.replace_all(text, " ").into_owned();
            }
        }
    }

    pub(in crate::narration) fn remove_private_labels(text: &mut String) {
        explicit(text);
        if text.contains(':') && LABEL.is_match(text) {
            *text = LABEL.replace_all(text, "").into_owned();
        }
    }

    fn project(text: &mut String) {
        remove_private_labels(text);
        if !MENTAL.is_match(text) {
            return;
        }
        // Sentence stops in quoted words are not boundaries. An explicit thought
        // attribution on either side of a quotation keeps that quotation private.
        let mut public = String::with_capacity(text.len());
        let mut clause = String::new();
        let mut hidden = false;
        let mut quote = None;
        for (spoken, piece) in speech::pieces(text) {
            if spoken {
                if !hidden {
                    quote = Some(clause.len());
                    clause.push_str(piece);
                } else if piece.trim_end_matches(['"', '”', '»']).ends_with(['.', '?', '!']) {
                    hidden = false;
                    clause.push(' ');
                }
                continue;
            }
            for part in piece.split_inclusive(['.', '!', '?', ';', '\n']) {
                let mut rest = part;
                loop {
                    if hidden {
                        let Some((at, unsaid)) = deed(rest) else { break };
                        rest = &rest[at..];
                        hidden = false;
                        quote = None;
                        clause.push_str(if unsaid { " I " } else { " " });
                    }
                    let Some(mark) = MENTAL.find(rest) else {
                        clause.push_str(rest);
                        break;
                    };
                    let before = &rest[..mark.start()];
                    // "I tell Oda that my real name is ..." deliberately reveals
                    // information. Only accept an explicit reporting clause.
                    if DISCLOSURE.is_match(before) || meant(mark.as_str(), &rest[mark.end()..]) {
                        clause.push_str(&rest[..mark.end()]);
                        rest = &rest[mark.end()..];
                        continue;
                    }
                    if let Some(pos) =
                        quote.take().filter(|&i| before.trim_matches([' ', ',', '*', '—', '-']).is_empty() && !SPOKEN.is_match(&clause[..i]))
                    {
                        clause.truncate(pos);
                    } else {
                        clause.push_str(before.trim_end_matches([' ', ',', '*', '—', '-']));
                    }
                    hidden = true;
                    rest = &rest[mark.end()..];
                }
                if part.ends_with(['.', '!', '?', ';', '\n']) {
                    if hidden && !clause.trim().is_empty() && !clause.ends_with(['.', '!', '?']) {
                        clause.push('.');
                    }
                    if !clause.trim().is_empty() {
                        public.push_str(&clause);
                    }
                    clause.clear();
                    hidden = false;
                    quote = None;
                }
            }
        }
        public.push_str(&clause);
        *text = public.trim().trim_matches('*').trim().to_string();
    }

    pub(in crate::narration) fn public_player(mut player: PersonIn) -> PersonIn {
        project(&mut player.description);
        player
    }

    pub(in crate::narration) fn player<'de, D: Deserializer<'de>>(d: D) -> Result<PersonIn, D::Error> {
        PersonIn::deserialize(d).map(public_player)
    }

    pub(in crate::narration) fn kept<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
        let mut kept = Vec::<String>::deserialize(d)?;
        for nudge in &mut kept {
            explicit(nudge);
        }
        kept.retain(|n| !n.trim().is_empty());
        Ok(kept)
    }

    pub(in crate::narration) fn words<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let mut text = Option::<String>::deserialize(d)?.unwrap_or_default();
        project(&mut text);
        Ok(text)
    }

    /// A confidence and its reply must not become shared history on the next
    /// turn. Keep the full text for personal evidence, undo, editing and saves.
    pub(in crate::narration) fn shared_text(history: &[MessageIn], i: usize) -> Cow<'_, str> {
        let m = &history[i];
        if m.role == "narrator" && crate::narration::output::planning(&m.text) {
            return Cow::Borrowed("");
        }
        let previous = i.checked_sub(1).map(|j| &history[j]).filter(|p| p.role == "player" && m.role == "narrator");
        if speech::confided(&m.text) {
            let answer = previous.is_some_and(|p| speech::confided(&p.text));
            return Cow::Owned(whispered(&speech::without_messages(&m.text), answer, previous.map_or("", |p| &p.text)));
        }
        if previous.is_some_and(|p| speech::confided(&p.text)) {
            return Cow::Borrowed("(private reply)");
        }
        // Only the words of a written message are private, never the turn it was written in.
        let text = if m.role == "narrator" { crate::narration::output::without_intro(&m.text) } else { &m.text };
        match previous {
            Some(p) => speech::without_message_reply(&p.text, text),
            None => speech::without_messages(text),
        }
    }

    /// A sentence of a reply, with the words said in it.
    struct Told {
        text: String,
        line: usize,
        quoted: bool,
        /// It says itself that it was kept from the others.
        confided: bool,
        hidden: bool,
    }

    /// A reply as its sentences. A quotation belongs to the sentence around it, and closes it when it
    /// ends one and something new begins.
    fn sentences(text: &str) -> Vec<Told> {
        fn close(out: &mut Vec<Told>, text: &mut String, quoted: &mut bool, line: usize) {
            if !text.is_empty() {
                let text = std::mem::take(text);
                out.push(Told { confided: speech::confided(&text), text, line, quoted: std::mem::take(quoted), hidden: false });
            }
        }
        let mut out = Vec::new();
        for (line, part) in text.split_inclusive('\n').enumerate() {
            let (mut sentence, mut quoted, mut ended) = (String::new(), false, false);
            for (said, piece) in speech::pieces(part) {
                if said {
                    // “One,” “two.”: a quotation right after a finished one starts afresh.
                    if ended {
                        close(&mut out, &mut sentence, &mut quoted, line);
                    }
                    sentence.push_str(piece);
                    (quoted, ended) = (true, piece.trim_end_matches(['"', '”', '»', ' ']).ends_with(['.', '?', '!', '…']));
                    continue;
                }
                if ended && piece.trim_start().starts_with(char::is_uppercase) && !ATTRIBUTED.is_match(piece) {
                    close(&mut out, &mut sentence, &mut quoted, line);
                }
                ended = ended && piece.trim().is_empty();
                for bit in piece.split_inclusive(['.', '?', '!', ';']) {
                    sentence.push_str(bit);
                    if bit.ends_with(['.', '?', '!', ';']) {
                        close(&mut out, &mut sentence, &mut quoted, line);
                    }
                }
            }
            close(&mut out, &mut sentence, &mut quoted, line);
        }
        out
    }

    /// “Bar the door!” Mira whispers. The name after the line says whose it is.
    static ATTRIBUTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*\p{Lu}[\p{L}'’-]*(?: \p{Lu}[\p{L}'’-]*)? (?:\p{L}+ly )?(?:whisper|confid|say|said|ask|add|repl|answer|murmur|mutter|breath|continu)\p{L}*\b").unwrap()
    });

    /// Signs that a whisper is a secret, and not only somebody's soft voice.
    static SECRET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?i)\b(?:privately|in private|in confidence|confid(?:e|es|ed|ing)|only to|out of earshot|secret\p{L}*|conspir\p{L}*|ears?|overhear\p{L}*|eavesdrop\p{L}*",
        r"|(?:lean|bend|step|draw|pull|mov|shift|press)\p{L}* (?:\p{L}+ ){0,3}?(?:in|close|closer|near|nearer)",
        r"|glanc\p{L}* (?:around|about|at the (?:door|others)|over)|check\p{L}* (?:the door|over)|so (?:that )?(?:no one|nobody|only)|(?:no one|nobody)(?: else)?|only you|just you|(?:the )?others (?:can|could|can['’]t|won['’]t|do not|don['’]t))\b"
    )).unwrap()
    });

    /// It goes on as quietly as it began.
    static QUIET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:adds?|added|continu(?:e|es|ed)|finish(?:es|ed)|goes on|went on|breath(?:e|es|ed)|murmur\p{L}*|mutter\p{L}*|softly|quietly|hush\p{L}*|undertone|under (?:her|his|their|my|your) breath)\b").unwrap()
    });

    /// The text without what was confided in it. The whisper goes, and what plainly goes on from it;
    /// what the same person said aloud before or after it, the storyteller has to remember having
    /// said, or it says it again (friend's logs, Dec 2026). A soft voice in the middle of an open talk
    /// took the whole of it away. `all`: it answers a confidence, so none of it was aloud. `asked` is
    /// what the player had just said for all to hear: words from there are nobody's secret.
    fn whispered(text: &str, all: bool, asked: &str) -> String {
        let mut told = sentences(text);
        let lines = told.last().map_or(0, |t| t.line + 1);
        // How a sentence reads without its quotations, and how many words that is.
        let around: Vec<String> =
            told.iter().map(|t| speech::pieces(&t.text).into_iter().filter(|(said, _)| !said).map(|(_, p)| p).collect()).collect();
        let words = |i: usize| around[i].split_whitespace().filter(|w| w.contains(char::is_alphanumeric)).count();
        let mut strict = vec![all; lines];
        for (i, t) in told.iter().enumerate().filter(|(_, t)| t.confided) {
            // The sentences beside it say what kind of whisper it is.
            let near = (i.saturating_sub(1)..(i + 2).min(told.len())).filter(|&j| told[j].line == t.line);
            strict[t.line] |= near.into_iter().any(|j| SECRET.is_match(&around[j]));
        }
        for t in &mut told {
            t.hidden = t.quoted && (strict[t.line] || t.confided);
        }
        let speaks: Vec<bool> = (0..lines).map(|l| told.iter().any(|t| t.line == l && t.quoted)).collect();
        // Onward from the whisper, then back from it: a line with less than two sentences between is
        // still the whisper. In a paragraph of its own it is when next to nothing stands around it.
        for back in [false, true] {
            let order: Vec<usize> = if back { (0..told.len()).rev().collect() } else { (0..told.len()).collect() };
            // The paragraph of the last whisper, the sentences since, and whether its words are still to come.
            let mut from: Option<(usize, usize, bool)> = None;
            for i in order {
                let (line, quoted) = (told[i].line, told[i].quoted);
                if told[i].confided || told[i].hidden {
                    from = Some((line, 0, !quoted && !speaks[line]));
                    continue;
                }
                let Some((at, between, awaited)) = from else { continue };
                if !quoted {
                    if !told[i].text.trim().is_empty() {
                        from = Some((at, between + 1, awaited));
                    }
                    continue;
                }
                let goes_on = if line == at {
                    between < 2 || QUIET.is_match(&around[i])
                } else {
                    awaited
                        || !back
                            && ((words(i) <= 4 && told.iter().filter(|t| t.line == line && !t.quoted && !t.text.trim().is_empty()).count() == 0)
                                || QUIET.is_match(&around[i]))
                };
                told[i].hidden = goes_on;
                from = goes_on.then_some((line, 0, false));
            }
        }
        // Whatever says the whispered words again gives them away. Those already said for all to hear
        // are no secret.
        let plain = |s: &str| -> Vec<String> {
            s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
        };
        let mut open: std::collections::HashSet<String> =
            if all { Default::default() } else { speech::spoken(asked).iter().flat_map(|s| plain(s)).collect() };
        let mut secret = String::new();
        for t in told.iter().filter(|t| t.quoted) {
            let said = speech::spoken(&t.text);
            if t.hidden {
                let kept: Vec<String> = said.iter().flat_map(|s| plain(s)).filter(|w| !open.contains(w)).collect();
                secret += &format!("“{}”", kept.join(" "));
            } else if secret.is_empty() {
                open.extend(said.iter().flat_map(|s| plain(s)));
            }
        }
        for t in told.iter_mut().filter(|t| t.quoted && !t.hidden) {
            t.hidden = speech::echoes(&secret, &t.text);
        }
        // A sentence goes whole, the words in it with it. No mark stands where they were: the
        // storyteller takes it for speech and writes it back.
        let mut out = String::with_capacity(text.len());
        for t in &told {
            if t.hidden || t.confided {
                out.push_str(" (private exchange) ");
                out.push_str(if t.text.ends_with('\n') { "\n" } else { "" });
            } else {
                out.push_str(&t.text);
            }
        }
        out
    }

    /// A line from a different point of view is still personal even if its
    /// writer did not use the word "whisper". This applies to past turns only.
    /// The actual recipients retain their full evidence in the world journal.
    /// What was said aloud stays word for word: everyone here heard it.
    pub(in crate::narration) fn group_history(history: &[MessageIn], i: usize) -> Cow<'_, str> {
        static SIGHT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:\b(\p{L}+)\s+)?\b(?:sees|saw|witnessed|notices|noticed)\b").unwrap());
        // What the player sees is theirs to act on, and the storyteller's to remember.
        let sighting = |s: &str| {
            SIGHT.captures_iter(s).any(|c| !c.get(1).is_some_and(|w| ["i", "you", "we"].iter().any(|p| w.as_str().eq_ignore_ascii_case(p))))
        };
        let personal = |s: &str| speech::told_someone(s) || speech::offscreen(s);
        let text = shared_text(history, i);
        // The answer to something one person was told can repeat it.
        let told = i
            .checked_sub(1)
            .map(|j| &history[j])
            .filter(|p| history[i].role == "narrator" && p.role == "player" && speech::told_someone(&speech::around(&p.text)));
        let repeats = |line: &str| told.is_some_and(|p| speech::echoes(&p.text, line));
        let outside = speech::around(&text);
        if !personal(&outside) && !sighting(&outside) && !repeats(&text) {
            return text;
        }
        let mut public = String::new();
        for line in text.split_inclusive('\n') {
            // One paragraph, one speaker: a confidence can run on over several quotations.
            let hidden = personal(&speech::around(line)) || repeats(line);
            let (mut said, mut sentence) = (String::new(), String::new());
            let mut close = |said: &mut String, sentence: &mut String| {
                let told = speech::around(sentence);
                // No mark stands in for the words: the storyteller would write it back as speech.
                if personal(&told) || sighting(&told) || hidden && speech::has_speech(sentence) {
                    public.push_str(said);
                    public.push_str(" (personal account) ");
                } else {
                    public.push_str(sentence);
                }
                said.clear();
                sentence.clear();
            };
            let mut ended = false;
            for (quoted, piece) in speech::pieces(line) {
                // `Nia says, "At dawn." A bell chimes.` is two sentences.
                if !quoted && ended && piece.trim_start().starts_with(char::is_uppercase) {
                    close(&mut said, &mut sentence);
                }
                ended = quoted && piece.trim_end_matches(['"', '”', '»', ' ']).ends_with(['.', '?', '!', '…']);
                if quoted {
                    sentence.push_str(if hidden { "“…”" } else { piece });
                    if !hidden {
                        said.push_str(piece);
                    }
                    continue;
                }
                for part in piece.split_inclusive(['.', '?', '!', ';', '\n']) {
                    sentence.push_str(part);
                    if part.ends_with(['.', '?', '!', ';', '\n']) {
                        close(&mut said, &mut sentence);
                    }
                }
            }
            close(&mut said, &mut sentence);
        }
        Cow::Owned(public)
    }

    /// Whether everything in this exchange could be seen and heard by whoever was there, so a memory
    /// of it can be told in company.
    pub(in crate::narration) fn open(history: &[MessageIn], i: usize) -> bool {
        // The words of a written message are already out of `shared_text`, which memories are made of.
        let whole = |k: usize| !speech::confided(&history[k].text) && group_history(history, k) == shared_text(history, k);
        let answers = i > 0 && history[i].role == "narrator" && history[i - 1].role == "player" && speech::confided(&history[i - 1].text);
        if answers {
            return false;
        }
        whole(i) && (i == 0 || history[i - 1].role != "player" || whole(i - 1))
    }

    /// Old notes may predate speaker isolation. Keep mechanical outcomes intact
    /// while removing personal snapshots from a shared scene.
    pub(in crate::narration) fn shared_note(note: &str) -> Cow<'_, str> {
        let mut text = Cow::Borrowed(note);
        for (start, end) in [("<people>", "</people>"), ("<view ", "</view>"), ("<memory ", "</memory>")] {
            let mut from = 0;
            while let Some(i) = text[from..].find(start).map(|i| from + i) {
                let stop = text[i..].find(end).map_or(text.len(), |len| i + len + end.len());
                // A moment everyone there shared (`open`) is no secret.
                if text[i..stop].split('>').next().is_some_and(|tag| tag.ends_with(crate::npc::story::SHARED))
                    && !speech::confided(&text[i..stop])
                    && speech::without_messages(&text[i..stop]) == text[i..stop]
                    && !crate::narration::output::planning(&text[i..stop])
                {
                    from = stop;
                    continue;
                }
                text.to_mut().replace_range(i..stop, "");
            }
        }
        text
    }

    pub(in crate::narration) fn history<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<MessageIn>, D::Error> {
        let mut history = Vec::<MessageIn>::deserialize(d)?;
        for m in &mut history {
            if m.role == "player" {
                if m.afterword || speech::is_ooc(&m.text) {
                    explicit(&mut m.text);
                } else {
                    project(&mut m.text);
                }
                explicit(&mut m.nudge);
            }
        }
        Ok(history)
    }
}

pub(crate) mod nudge {
    //! Player nudges are sent as written. Structured readings affect game state only.

    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};

    /// The most people one nudge sets an aim for.
    const MAX_PEOPLE: usize = 3;
    /// Readings kept per story.
    pub const CACHED: usize = 40;
    /// The most nudges a player keeps at once (the play screen holds the same limit).
    pub const MAX_KEPT: usize = 4;

    /// How a nudge changes how someone feels toward the player character (minds::set_aims).
    pub const FEELINGS: [&str; 7] = ["unchanged", "warmer", "much warmer", "colder", "much colder", "afraid", "at ease"];

    /// Someone the nudge sets an aim for: their id and name (as offered), what they now mean to do,
    /// and how they now feel toward the player character (FEELINGS).
    #[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
    pub struct Aim {
        pub id: i64,
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub intent: String,
        #[serde(default)]
        pub feeling: String,
    }

    /// What the Prompter made of a nudge.
    #[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
    pub struct Reading {
        #[serde(default)]
        pub keep: bool,
        #[serde(default, rename = "override")]
        pub overrides: bool,
        #[serde(default)]
        pub people: Vec<Aim>,
        #[serde(default)]
        pub event: String,
        /// Where the player character ends up, when the nudge takes them somewhere else.
        #[serde(default)]
        pub goes: String,
    }

    /// One line, at most `max` characters, and never a tag: whatever a nudge says reaches the
    /// storyteller as words, never as one of the engine's own tags.
    fn tidy(t: &str, max: usize) -> String {
        let t = crate::npc::compose::untag(&t.split_whitespace().collect::<Vec<_>>().join(" "));
        if t.chars().count() <= max {
            return t;
        }
        let cut: String = t.chars().take(max).collect();
        match cut.rfind(' ') {
            Some(i) if i > max / 2 => cut[..i].to_string(),
            _ => cut,
        }
    }

    impl Reading {
        /// Cleaned: only the people offered (named as offered), each once,
        /// everything trimmed to size.
        pub fn checked(mut self, offered: &[(i64, String)]) -> Reading {
            let mut people: Vec<Aim> = Vec::new();
            for a in self.people {
                let Some((_, name)) = offered.iter().find(|(id, _)| *id == a.id) else { continue };
                let intent = tidy(&a.intent, 200);
                let feeling = if FEELINGS.contains(&a.feeling.as_str()) { a.feeling } else { "unchanged".to_string() };
                if (intent.is_empty() && feeling == "unchanged") || people.iter().any(|p| p.id == a.id) {
                    continue;
                }
                people.push(Aim { id: a.id, name: name.clone(), intent, feeling });
            }
            people.truncate(MAX_PEOPLE);
            self.people = people;
            self.event = tidy(&self.event, 300);
            self.goes = tidy(&self.goes, 80);
            self
        }
    }

    /// A nudge's cache key: its words, whatever the quotes and spacing.
    pub fn key(text: &str) -> String {
        crate::npc::story::choice_key(text)
    }

    /// Who was there when a nudge was read: what it asks of them only holds for them.
    pub fn cast(people: &[(i64, String)]) -> String {
        let mut all: Vec<String> = people.iter().map(|(id, name)| format!("{id} {name}")).collect();
        all.sort();
        format!("{:x}", crate::stable_hash(&all.join("|")))
    }

    /// The Prompter's answer shape, ids limited to the people offered. Written in this order, so
    /// what it decides about keeping and overruling comes before the words it passes on.
    pub fn schema(ids: &[i64]) -> Value {
        let people = if ids.is_empty() {
            json!({ "type": "array", "maxItems": 0 })
        } else {
            json!({ "type": "array", "maxItems": MAX_PEOPLE, "items": { "type": "object",
            "properties": { "id": { "enum": ids }, "intent": { "type": "string", "maxLength": 200 }, "feeling": { "enum": FEELINGS } },
            "required": ["id", "intent", "feeling"] } })
        };
        json!({
            "type": "object",
            "properties": {
                "keep": { "type": "boolean" },
                "override": { "type": "boolean" },
                "people": people,
                "event": { "type": "string", "maxLength": 300 },
                "goes": { "type": "string", "maxLength": 80 }
            },
            "required": ["keep", "override", "people", "event", "goes"]
        })
    }

    /// Whether the player's word decides this turn: its own nudge overrules or takes them somewhere
    /// else, or one they keep overrules. A kept nudge never takes them anywhere again.
    pub fn directed(this: Option<&Reading>, kept: &[Reading]) -> bool {
        this.is_some_and(|r| r.overrides || !r.goes.is_empty()) || kept.iter().any(|r| r.overrides)
    }

    /// Pass each active user note once, even if it was also pinned this turn.
    pub fn active(current: &str, kept: &[String], directed: bool) -> String {
        let mut seen = std::collections::HashSet::new();
        let lines: Vec<_> = kept
            .iter()
            .take(MAX_KEPT)
            .map(String::as_str)
            .chain([current])
            .map(crate::npc::compose::clean)
            .filter(|line| !line.is_empty() && seen.insert(key(line)))
            .map(|line| crate::npc::compose::untag(&line))
            .collect();
        if lines.is_empty() {
            return String::new();
        }
        let tag = if directed { "decree" } else { "nudge" };
        format!("\n<{tag}>\n{}\n</{tag}>", lines.join("\n"))
    }
}

pub(crate) mod systems {
    //! Switches for every system beyond the narrator, so each one can be tested on its own. They
    //! live in Settings > General (src/lib/app/prefs.tsx) and ride along with every story the play
    //! screen sends (StoryIn.systems), so flipping one takes effect on the next turn.
    //!
    //! Always on, whatever the switches say: the narrator, memory and Codex recall, the name guard and
    //! dash filter, rerolls, edits, undo, the Author (highlight rewrite), the WUPI Assistant. The
    //! Director has its own switch already: each story's choices drawer.
    //!

    use serde::{Deserialize, Serialize};

    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Systems {
        /// Crafter and Cartographer: the player sheet, places, the people in them, roads, building
        /// ahead of the player, and the <scene>/<here> notes. Every system below except the recap
        /// needs this on to have anything to work with.
        pub world: bool,
        /// Interpreter and Referee: reading the player's turn into actions, the dice, <outcome>,
        /// <condition>, travel and death. Needs world.
        pub referee: bool,
        /// Prices, buying and selling through the Referee, owned or rented places (<holding>), and the
        /// coin rules for out of character questions. Needs world and referee.
        pub economy: bool,
        /// Fight plans for people with a mind. Needs world, referee and performer.
        pub tactics: bool,
        /// The Tracker reading each narrator message into world changes. Needs world.
        pub tracker: bool,
        /// The Performer (NPC feelings, memories, intentions), minds from the Codex, and the
        /// <people> note. Needs world.
        pub performer: bool,
        /// News spreading, <rumor>, and news on arrival. Needs world.
        pub rumors: bool,
        /// <event>: the law, grudges, wanderers, thieves, weather, people back from errands. Needs world.
        pub events: bool,
        /// <time>: the time of day when it moves into a new part of the day. Needs world.
        pub time: bool,
        /// The Archivist and <threads>. Needs world.
        pub archivist: bool,
        /// The Scenarist (milestones, endings, timeline) and <ending>. Needs world.
        pub scenario: bool,
        /// People out of sight living on, and places catching up when the player walks in. Needs world.
        pub offscreen: bool,
        /// The Developer moving the wider world every few story days. Needs world.
        pub developer: bool,
        /// The "Previously" recap after time away.
        pub recap: bool,
    }

    impl Systems {
        pub fn all_on() -> Systems {
            Systems {
                world: true,
                referee: true,
                economy: true,
                tactics: true,
                tracker: true,
                performer: true,
                rumors: true,
                events: true,
                time: true,
                archivist: true,
                scenario: true,
                offscreen: true,
                developer: true,
                recap: true,
            }
        }

        /// The switches as they really apply: one whose needs are off is off too. Settings keeps a
        /// dimmed switch as it was set (so it comes back when its needs do), so the story it sends
        /// can carry one on whose needs are off. Mirrors LIST in src/components/settings/SystemsForm.tsx.
        pub fn settle(mut self) -> Systems {
            self.referee &= self.world;
            self.economy &= self.world && self.referee;
            self.tracker &= self.world;
            self.performer &= self.world;
            self.tactics &= self.world && self.referee && self.performer;
            self.rumors &= self.world;
            self.events &= self.world;
            self.time &= self.world;
            self.archivist &= self.world;
            self.scenario &= self.world;
            self.offscreen &= self.world;
            self.developer &= self.world;
            self
        }

        /// The names of the systems that are on, for the log.
        pub fn on(&self) -> Vec<String> {
            match serde_json::to_value(self) {
                Ok(serde_json::Value::Object(m)) => m.into_iter().filter(|(_, v)| v.as_bool() == Some(true)).map(|(k, _)| k).collect(),
                _ => Vec::new(),
            }
        }

        pub fn describe(&self) -> String {
            let on = self.on();
            if on.is_empty() { "narrator only".into() } else { format!("narrator + {}", on.join(", ")) }
        }
    }

    /// StoryIn.systems, settled on the way in. Online Only (no local model) has no world: the
    /// systems that read or build it run on the local model, so they're off with it.
    pub fn settled<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Systems, D::Error> {
        Systems::deserialize(d).map(|s| s.local_off(crate::narration::api::online_only()).settle())
    }

    impl Systems {
        pub fn local_off(mut self, online_only: bool) -> Systems {
            if online_only {
                self.world = false;
            }
            self
        }
    }
}

// endregion

// region: Resolving turns and character reactions

mod turns {
    use crate::narration::*;

    /// The answer to the relationship scan (minds::bonds_schema), kept in the world's meta.
    #[derive(Deserialize, Serialize, Default)]
    pub(in crate::narration) struct BondsRead {
        #[serde(default)]
        people: Vec<BondRead>,
    }

    #[derive(Deserialize, Serialize)]
    struct BondRead {
        card: String,
        name: String,
        bond: String,
    }

    impl Ai {
        /// A direct recollection needs one listener's evidence. Never feed this
        /// request the raw transcript, other cast members, biography, threads, or lore.
        pub(in crate::narration) fn personal_answer(&self, s: &StoryIn, turn: Option<&Resolved>, query: &Query) -> Option<(String, String)> {
            let last = s.history.last()?;
            if !speech::dialogue_question(&last.text) {
                return None;
            }
            let key = note_key(last);
            let note = self.dialogue_note(s, turn)?;
            if note.text.contains("<outcome>") {
                return None;
            }
            let world = self.world(&s.chat_id).ok()?;
            let w = lock(&world);
            let name = w.question_speaker(&last.text, &last.cue).ok()??;
            let view = w.viewpoints_for(&compose::clean(&s.player.name), &last.text, &last.cue, &last.id, query.personal()).ok()?;
            drop(w);
            if view.is_empty() {
                return None;
            }
            let mut st = lock(&self.stories);
            st.get(&s.chat_id).notes.entry(key).or_insert(note).isolated = true;
            st.save(&s.chat_id);
            let prompt = compose::personal_answer(s, &name, &last.text, &view);
            Some((compose::untag(&compose::clean(&name)).replace(['[', ']', '\r', '\n'], " "), prompt))
        }

        /// What the player attempts, read as carefully as the turn calls for (narration.rs):
        /// 1. one reading, with how sure the model was of its deciding words;
        /// 2. unsure and risky (a trip, money, a fight, time): two more readings, and the one most
        ///    agree on is kept, or with no majority the one that does the least;
        ///
        /// Most turns are one call. Every step is in the session log.
        pub(in crate::narration) async fn interpret(
            &self,
            s: &StoryIn,
            scene: &crate::npc::resolve::Scene,
            text: &str,
            said: &[String],
        ) -> Result<Intent, String> {
            let state = scene.to_json();
            let prompt = compose::interpreter_prompt(s, &state, text, said);
            let (first, sure) =
                self.ask_scored::<Intent>(queue::TURN, "interpreter", || profiles::interpreter(&prompt, 400, 0.1, scene.schema())).await?;
            let mut reading = first;
            if let Some(c) = sure {
                eprintln!("[ai] interpreter confidence {c:.2}");
            }
            if interpret::risky_in_scene(&reading, scene) && sure.is_some_and(|c| c < interpret::CONFIDENT) {
                let mut readings = vec![reading];
                for _ in 1..interpret::VOTES {
                    match self
                        .ask::<Intent>(queue::TURN, "interpreter vote", || {
                            profiles::interpreter(&prompt, 400, interpret::VOTE_TEMPERATURE, scene.schema())
                        })
                        .await
                    {
                        Ok(r) => readings.push(r),
                        Err(e) => eprintln!("[ai] an interpreter vote failed: {e}"),
                    }
                }
                if readings.len() > 1 {
                    let (kept, why) = interpret::vote(readings, scene);
                    eprintln!("[ai] interpreter was unsure, voted: {why}");
                    reading = kept;
                } else {
                    reading = readings.swap_remove(0);
                }
            }
            Ok(reading)
        }

        /* The player's turn */

        /// Before the narrator answers a new player message: Rust reads what they said aloud, the
        /// interpreter says what they're attempting (or a clicked Director choice already says it),
        /// places they walk into are built if they aren't yet, Rust resolves it all against the world
        /// (journaled under the message), and the result opens that turn's GM note, with the scene
        /// whenever the player arrives somewhere.
        ///
        /// Returns None when the turn was already resolved (its note exists: a narrator reroll keeps
        /// the outcome and the dice). Only call while holding the narrator slot lock.
        pub(in crate::narration) async fn resolve_turn(&self, s: &StoryIn) -> Result<Option<Resolved>, String> {
            // Everything here works on the world: with it off, the narrator writes from memory and lore.
            let sys = &s.systems;
            if !sys.world {
                return Ok(None);
            }
            let Some(last) = s.history.last().filter(|m| m.role == "player" && !m.afterword) else { return Ok(None) };
            if lock(&self.stories).get(&s.chat_id).notes.contains_key(&note_key(last)) {
                return Ok(None);
            }
            if last.text.trim().is_empty() || speech::is_ooc(&last.text) {
                self.catch_up(s).await?;
                let world = self.world(&s.chat_id)?;
                // The previous version of this very message may have been an action.
                let mut w = lock(&world);
                w.undo(std::slice::from_ref(&last.id))?;
                if last.text.trim().is_empty() {
                    return Ok(None);
                }
                let note = if sys.economy { w.currency_note()? } else { String::new() };
                return Ok(Some(Resolved { note, recall: Vec::new(), directed: false }));
            }
            let started = std::time::Instant::now();
            // The player picked another introduction and sent their first turn before the world
            // could be rebuilt for it: rebuild it now, so the turn resolves in the right place.
            self.restart_if_reopened(s)?;
            let world = self.world(&s.chat_id)?;
            let player_name = compose::clean(&s.player.name);
            let needs_setup = {
                let mut w = lock(&world);
                // An edited message was resolved before under different words: put the world back
                // first so nothing is applied twice and the new words get fresh dice.
                w.undo(std::slice::from_ref(&last.id))?;
                w.set_turn("", "")?;
                match w.player()? {
                    Some(p) => w.entity_location(p)?.is_none() || !w.crafted(p)?,
                    None => true,
                }
            };
            if needs_setup {
                self.setup(s, queue::TURN).await?;
                // The first turn is where a story's world is set up (ai_prewarm builds nothing
                // before the player answers the introduction), so the people the cards bond to the
                // player get those feelings now, before the first reply is written about them.
                if sys.performer {
                    match tokio::time::timeout(PREP_LIMIT, self.bond_people(s)).await {
                        Ok(Err(e)) => eprintln!("[ai] bonds failed: {e}"),
                        Err(_) => eprintln!("[ai] reading the bonds took too long, skipped this turn"),
                        Ok(Ok(())) => {}
                    }
                }
            }
            self.catch_up(s).await?;
            // The narration took the player somewhere that isn't built yet: build it and look around.
            let unbuilt_here = {
                let w = lock(&world);
                match w.player()?.map(|p| w.entity_location(p)).transpose()?.flatten() {
                    Some(l) if !w.is_built(l)? => Some(l),
                    _ => None,
                }
            };
            if let Some(l) = unbuilt_here {
                if let Err(e) = self.build_place(s, l, queue::TURN).await {
                    eprintln!("[ai] couldn't build where the player is: {e}");
                }
                self.look_around(&s.chat_id, l)?;
            }
            if sys.scenario {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = w.settle_endings();
                w.set_turn("", "")?;
                r?;
            }
            let story_options = lock(&world).options()?.1;
            let mut scene = lock(&world).scene()?;
            let focus = (s.card.kind == "character" && s.members.is_empty()).then_some(s.card.name.as_str());
            let mut entered = None;
            let mut delivered_until = 0;
            let boundary = crate::world::continuity::crossing(&last.text, &player_name);
            if sys.referee
                && !scene.in_combat
                && let (Some(pid), Some((from, here))) = (scene.player, &scene.here)
            {
                let recent = s.history.iter().rev().skip(1).take(2).map(|m| speech::without(&m.text)).collect::<Vec<_>>().join("\n");
                let place = crate::world::scene_change::interior(&last.text, &recent, here).or_else(|| {
                    // A stretch of the story long enough to say where it has been.
                    let long = s.history.iter().rev().skip(1).take(8).map(|m| speech::without(&m.text)).collect::<Vec<_>>().join("\n");
                    let about = lock(&world)
                        .db
                        .query_row("SELECT name||char(10)||kind||char(10)||coalesce(summary,'') FROM locations WHERE id=?1", [from], |r| {
                            r.get::<_, String>(0)
                        })
                        .unwrap_or_default();
                    crate::world::scene_change::eating_out(&last.text, &long, &about).then_some("Restaurant")
                });
                if let Some(place) = place {
                    let mut companions = scene.accompanying(&last.text, focus);
                    if place == "Restaurant" {
                        companions.extend(
                            scene
                                .things
                                .iter()
                                .filter(|p| {
                                    p.kind == Kind::Person
                                        && (focus.is_some_and(|f| p.name.eq_ignore_ascii_case(f))
                                            || matches!(p.name.to_ascii_lowercase().as_str(), "waiter" | "waitress"))
                                        && crate::npc::words::any(&recent, &[&p.name])
                                })
                                .map(|p| p.id),
                        );
                        companions.sort_unstable();
                        companions.dedup();
                    }
                    let mut w = lock(&world);
                    w.set_turn(&last.id, "")?;
                    let result = (|| {
                        let tx = w.tx()?;
                        if sys.performer
                            && place != "Restaurant"
                            && let Some(offset) = boundary
                        {
                            w.hear_segment(&last.text[..offset], &player_name, focus)?;
                            delivered_until = offset;
                        }
                        w.enter_interior(pid, *from, place, &companions)?;
                        tx.commit().map_err(crate::world::err)
                    })();
                    w.set_turn("", "")?;
                    result?;
                    scene = w.scene()?;
                    entered = Some(place);
                }
            }
            // Rust reads the dialogue; no AI does. Who it's aimed at comes from the names in it.
            let said = speech::spoken(&last.text);
            let names: Vec<&str> = scene.things.iter().filter(|t| t.kind == Kind::Person).map(|t| t.name.as_str()).collect();
            scene.speech_only = speech::only_speech(&last.text, &names);
            scene.spoke = !said.is_empty();
            scene.addressed = scene.find_addressee(&last.text);
            let choice = lock(&self.stories).get(&s.chat_id).choice(&last.text, s.history.len().checked_sub(2).and_then(|i| s.history.get(i)));
            // Without the economy, selling is just talk: the narrator judges any trade by the fiction.
            if !sys.economy {
                scene.trades = false;
            }
            // The player's nudges (npc.rs). One that overrules makes the turn theirs: nothing is
            // read or rolled, nothing comes to them by chance, and what they asked for happens.
            let (nudged, kept) = self.nudges(s, queue::TURN, true).await;
            let directed = nudge::directed(nudged.as_ref(), &kept);
            let (mut intent, source) = if !sys.referee {
                // No Referee: nothing is read or rolled, and the player stays where the world has them.
                (Intent { ooc: speech::is_ooc(&last.text), ..Default::default() }, "referee off")
            } else if directed {
                // Nothing is rolled, but a trip the turn makes is still the engine's to take (the
                // tracker only follows short walks): where the nudge says they end up, or else a trip
                // the player's own words make, read by the interpreter and nothing else kept of it.
                let goes = nudged.as_ref().map(|r| r.goes.clone()).filter(|g| !g.is_empty());
                let travel = match goes {
                    Some(to_name) => Some(crate::npc::resolve::Travel { to: None, to_name, method: "walk".into(), place: None }),
                    None if !scene.speech_only => match self.interpret(s, &scene, &last.text, &[]).await {
                        Ok(i) => i.travel,
                        Err(e) => {
                            eprintln!("[ai] couldn't read a trip from the player's words: {e}");
                            None
                        }
                    },
                    None => None,
                };
                (Intent { travel, ..Default::default() }, "the player's word")
            } else if let Some(p) = choice {
                (scene.unpin(&p), "director choice")
            } else if speech::is_ooc(&last.text) {
                // Talking to the storyteller: nothing to resolve, and no interpreter call.
                (Intent { ooc: true, ..Default::default() }, "out of character")
            } else if scene.speech_only && !scene.trades {
                (Intent::default(), "words only")
            } else {
                // With someone here who trades, the player's own words show what they're buying.
                let words: &[String] = if scene.trades { &said } else { &[] };
                let mut intent = self.interpret(s, &scene, &last.text, words).await?;
                // Words to someone who sells, said around other doings ("I wave her over and say...")
                // read as talk more often than as the order they are. Read the words alone, as a
                // turn of only speech, and keep only a deal from it.
                let deal = |i: &Intent| i.actions.iter().any(|a| crate::npc::resolve::DEALS.contains(&a.kind.as_str()));
                // Only when they could be one: small talk isn't worth the wait.
                if scene.trades && !scene.speech_only && !said.is_empty() && !deal(&intent) && crate::npc::resolve::may_be_deal(&said, &scene) {
                    let mut spoken = scene.clone();
                    spoken.speech_only = true;
                    let only_words = said.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join(" ");
                    let again = compose::interpreter_prompt(s, &spoken.to_json(), &only_words, &said);
                    if let Ok(mut w) =
                        self.ask::<Intent>(queue::TURN, "interpreter words", || profiles::interpreter(&again, 300, 0.1, spoken.schema())).await
                    {
                        w.normalize(&spoken);
                        intent.actions.extend(w.actions.into_iter().filter(|a| crate::npc::resolve::DEALS.contains(&a.kind.as_str())));
                    }
                }
                (intent, "interpreter")
            };
            intent.say = said.join(" ");
            intent.words = last.text.clone();
            if source == "interpreter" && !directed && entered.is_none() {
                crate::world::scene_change::respect_arrival(&mut intent, &scene);
            }
            intent.normalize(&scene);
            intent.hold_price_questions(&last.text);
            if entered.is_some() && !directed {
                intent.travel = None;
                intent.actions.retain(|a| a.kind != "move");
            }
            if source == "director choice" {
                intent.check_choice(&scene, &last.text);
            }
            // The turn jumps the story ahead itself ("Time skip 8 hours later"): the clock goes with
            // it after everything here resolves, so a wait or rest read from the same words isn't
            // counted on top.
            let skip = if sys.time && !intent.ooc { crate::world::clock::skip_ahead(&last.text, lock(&world).now()?) } else { None };
            if skip.is_some() {
                intent.actions.retain(|a| a.kind != "wait" && a.kind != "rest");
            }
            if !sys.economy {
                intent.actions.retain(|a| !crate::npc::resolve::DEALS.contains(&a.kind.as_str()));
            }
            // Read as a step through one exit when the words name a spot in town further on ("walk
            // to the north stair and up to the Pilot Brotherhood Hall"): the walk goes all the way,
            // so the engine and the story agree on where they end up (playtest 3, B01).
            // Not when the interpreter read the turn as staying (the smaller reading, see normalize).
            if intent.travel.is_none() && intent.goes != "stays" && intent.actions.iter().any(|a| a.kind == "move") {
                let further = {
                    let w = lock(&world);
                    match w.player()?.map(|p| w.entity_location(p)).transpose()?.flatten() {
                        Some(here) => w.named_destination(here, &crate::npc::speech::without(&last.text))?,
                        None => None,
                    }
                };
                let stepped: Vec<String> = intent
                    .actions
                    .iter()
                    .filter(|a| a.kind == "move")
                    .filter_map(|a| a.target.and_then(|t| scene.thing(t)).map(|t| t.name.clone()))
                    .collect();
                if let Some(name) = further.filter(|n| !stepped.contains(n)) {
                    intent.actions.retain(|a| a.kind != "move");
                    intent.travel = Some(crate::npc::resolve::Travel { to: None, to_name: name, method: "walk".into(), place: None });
                }
            }
            // A trip to a town whose words name the spot in it they're headed for: that spot.
            if let Some(t) = intent.travel.as_mut() {
                let spot = lock(&world).spot_in_town_named(&t.to_name, &crate::npc::speech::without(&last.text))?;
                if let Some(spot) = spot {
                    t.to_name = spot;
                    t.place = None;
                }
            }
            // A mood only counts when the player's own words show it: an action alone shows none.
            if !crate::npc::growth::mood_shown(&last.text, &intent.mood) {
                intent.mood = "none".into();
            }
            // Heading for somewhere the opening only has a name for yet: what's there comes first.
            if (intent.travel.is_some() || intent.actions.iter().any(|a| a.kind == "move"))
                && let Err(e) = self.finish_opening(s, queue::TURN, &last.id).await
            {
                eprintln!("[ai] couldn't finish the opening before the player left it: {e}");
            }
            // Walking into a place that isn't built yet (prefetch hasn't got to it): build it now.
            for a in intent.actions.iter().filter(|a| a.kind == "move") {
                if let Some(t) = a.target.and_then(|l| scene.thing(l)).filter(|t| t.kind == Kind::Exit) {
                    if !lock(&world).is_built(t.id)?
                        && let Err(e) = self.build_place(s, t.id, queue::TURN).await
                    {
                        eprintln!("[ai] couldn't build {} before the player got there: {e}", t.name);
                    }
                    // Time passed there while nobody was looking: it catches up before the player
                    // walks in (Rust only, milliseconds), journaled under this turn.
                    if !sys.offscreen {
                        continue;
                    }
                    let mut w = lock(&world);
                    w.set_turn(&last.id, "")?;
                    let r = w.catch_up_around(&mut Referee::new(), t.id);
                    w.set_turn("", "")?;
                    match r {
                        Ok(ev) if !ev.is_empty() => eprintln!("[ai] {} caught up: {} event(s) while away", t.name, ev.len()),
                        Ok(_) => {}
                        Err(e) => eprintln!("[ai] couldn't catch up {}: {e}", t.name),
                    }
                }
            }
            // A turn that sets out somewhere does what's aimed at something here first, then goes,
            // then does the rest where it arrives ("I walk to the coach yard and buy a pie").
            let leaving = intent.travel.is_some();
            let moving = leaving || intent.actions.iter().any(|a| a.kind == "move");
            let speaking = sys.performer && !intent.ooc && (!said.is_empty() || last.text.to_ascii_lowercase().contains(" that "));
            let split = if moving { boundary.unwrap_or(0) } else { last.text.len() };
            let mut company = Vec::new();
            if speaking {
                let mut w = lock(&world);
                if let Some((from, _)) = scene.here.as_ref().filter(|_| moving) {
                    company = w.audience(*from)?;
                }
                if split > delivered_until {
                    w.set_turn(&last.id, "")?;
                    let result = w.hear_segment(&last.text[delivered_until..split], &player_name, focus);
                    w.set_turn("", "")?;
                    result?;
                }
            }
            let here_first = Intent {
                actions: intent.actions.iter().filter(|a| !leaving || crate::npc::resolve::stays_here(a)).cloned().collect(),
                ..intent.clone()
            };
            let there: Vec<crate::npc::resolve::Action> =
                if leaving { intent.actions.iter().filter(|a| !crate::npc::resolve::stays_here(a)).cloned().collect() } else { Vec::new() };
            let mut resolution = if !sys.referee || directed {
                crate::npc::resolve::Resolution::default()
            } else {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = w.resolve_turn(&mut Referee::new(), &scene, &here_first);
                w.set_turn("", "")?;
                r?
            };
            if let Some(place) = entered {
                resolution.lines.insert(0, format!("Already at {place}. Continue from here."));
            }
            if let Some(t) = intent.travel.as_ref().filter(|_| !resolution.player_died) {
                match self.journey(s, &last.id, &t.to_name, &t.method, t.place, directed).await {
                    Ok((lines, arrived)) => {
                        resolution.lines.extend(lines);
                        if arrived && !there.is_empty() {
                            let mut w = lock(&world);
                            let mut there_scene = w.scene()?;
                            there_scene.addressed = there_scene.find_addressee(&last.text);
                            let mut then =
                                Intent { actions: there.clone(), mood: intent.mood.clone(), words: intent.words.clone(), ..Default::default() };
                            then.normalize(&there_scene);
                            w.set_turn(&last.id, "")?;
                            let r = w.resolve_turn(&mut Referee::new(), &there_scene, &then);
                            w.set_turn("", "")?;
                            let r = r?;
                            resolution.lines.extend(r.lines);
                            resolution.player_died |= r.player_died;
                            if r.condition.is_some() {
                                resolution.condition = r.condition;
                            }
                        }
                    }
                    Err(e) => eprintln!("[ai] journey failed: {e}"),
                }
            }
            let went = scene.here.as_ref().and_then(|(from, _)| Some((*from, self.player_at(&s.chat_id).filter(|now| now != from)?)));
            let people = if went.is_some() && !resolution.player_died { scene.accompanying(&last.text, focus) } else { Vec::new() };
            if !people.is_empty() || (speaking && moving) {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = match went {
                    Some((from, now)) => w
                        .follow_scene(from, now, &people)
                        .and_then(|_| if speaking && moving { w.hear_crossing(&last.text, boundary, &player_name, focus, &company) } else { Ok(()) }),
                    // They never got away (a locked door, a fight): it was all said right here.
                    None => w.hear_segment(&last.text[split..], &player_name, focus),
                };
                w.set_turn("", "")?;
                r?;
            }
            // Somewhere new (or the story's first turn): the narrator gets the scene.
            let scene_note = {
                let mut w = lock(&world);
                let here = match w.player()? {
                    Some(p) => w.entity_location(p)?,
                    None => None,
                };
                match here {
                    Some(l) if w.meta("scene_shown")?.as_deref() != Some(l.to_string().as_str()) => {
                        w.set_turn(&last.id, "")?;
                        let r =
                            w.set_meta("scene_shown", &l.to_string()).and_then(|_| if sys.rumors { w.news_note(l, &player_name) } else { Ok(None) });
                        w.set_turn("", "")?;
                        let news = r?;
                        // Somewhere the player owns or rents: how it's doing.
                        w.set_turn(&last.id, "")?;
                        let owned = match w.player()? {
                            Some(p) if sys.economy => w.holding_note(&mut Referee::new(), l, p, &player_name),
                            _ => Ok(None),
                        };
                        w.set_turn("", "")?;
                        let owned = owned?;
                        let sc = w.scene_note(l)?;
                        w.set_turn(&last.id, "")?;
                        let told = w.poses_told(l);
                        w.set_turn("", "")?;
                        told?;
                        let extra: Vec<String> = [news, owned].into_iter().flatten().collect();
                        if extra.is_empty() { sc } else { sc.replacen("\n</scene>", &format!("\n{}\n</scene>", extra.join("\n")), 1) }.into()
                    }
                    // Still where they were: the narrator is told where that is, every turn, so the
                    // prose can't walk them somewhere the engine didn't take them.
                    Some(l) => Some(format!("<here>{}</here>", w.location_name(l)?)),
                    None => None,
                }
            };
            // News moves on; then how the people here who matter feel, what they're after and what
            // they know, and what this town is saying, each only when it changed since the narrator
            // was last told. What the nudge says people now mean to do goes into their minds first,
            // so <people> carries it and the Performer plays on from it.
            let aims: Vec<(i64, String, String)> =
                nudged.as_ref().map(|r| r.people.iter().map(|a| (a.id, a.intent.clone(), a.feeling.clone())).collect()).unwrap_or_default();
            let people_note = {
                let mut w = lock(&world);
                let pid = w.player()?;
                let here = match pid {
                    Some(p) => w.entity_location(p)?,
                    None => None,
                };
                match (pid, here) {
                    (Some(p), Some(l)) => {
                        w.set_turn(&last.id, "")?;
                        let r = (|| {
                            if sys.rumors {
                                w.spread_news()?;
                            }
                            if sys.performer && !aims.is_empty() {
                                let n = w.set_aims(&aims)?;
                                eprintln!(
                                    "[ai] the nudge set {n} of {} mind(s): {}",
                                    aims.len(),
                                    aims.iter().map(|(id, intent, feeling)| format!("#{id} {feeling}, {intent:?}")).collect::<Vec<_>>().join("; ")
                                );
                            }
                            let people = if sys.performer && !w.shared_scene()? {
                                match w.focus_listener(&last.text, &last.cue)? {
                                    Some(listener) => w.people_for(l, p, &player_name, Some(listener))?,
                                    None if speech::dialogue_question(&last.text) => None,
                                    None => w.people_note(l, p, &player_name)?,
                                }
                            } else {
                                None
                            };
                            let rumor = if sys.rumors { w.rumor_note(l, p, &player_name)? } else { None };
                            Ok::<_, String>([people, rumor].into_iter().flatten().collect::<Vec<_>>().join("\n"))
                        })();
                        w.set_turn("", "")?;
                        Some(r?).filter(|t| !t.is_empty())
                    }
                    _ => None,
                }
            };
            eprintln!(
                "[ai] {source}: {} ({}ms) -> {}",
                intent.actions.iter().map(|a| a.kind.as_str()).chain(intent.travel.iter().map(|_| "travel")).collect::<Vec<_>>().join(", "),
                started.elapsed().as_millis(),
                if resolution.lines.is_empty() { "nothing to resolve".to_string() } else { resolution.lines.join(" | ") }
            );
            // What changed in the story's threads since the narrator was last told, and deadlines
            // the clock just passed. Journaled under this turn, so deleting it tells them again.
            let threads_note = if !sys.archivist {
                None
            } else {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = w.threads_note();
                w.set_turn("", "")?;
                r?
            };
            if let Some(m) = skip.filter(|_| !resolution.player_died) {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                // The narration's own words for the jump ("eight hours later") aren't more time on
                // top, and the tracker may follow the story to wherever it finds the player then.
                let r = (|| {
                    let t = w.advance(m)?;
                    w.set_meta("rested", "1")?;
                    w.set_meta("skipped_turn", &last.id)?;
                    Ok::<_, String>(t)
                })();
                w.set_turn("", "")?;
                let t = r?;
                let span = crate::world::clock::span(m);
                eprintln!("[ai] time skip: {span}, to {}", crate::world::clock::describe(t));
                resolution.lines.push(format!("Time moves on {span}, to {}.", crate::world::clock::describe(t)));
            }
            let finished = sys.referee && !resolution.player_died && !intent.ooc && crate::world::scene_change::finished_meal(&last.text);
            if finished {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = w.eat(true, false);
                w.set_turn("", "")?;
                r?;
                resolution.lines.push("The meal is already finished. Continue after it.".into());
            }
            if (finished || skip.is_some())
                && !resolution.player_died
                && let Some(pid) = scene.player
            {
                lock(&world).refresh_condition(pid, &mut resolution)?;
            }
            // However the turn passed its time (a night's sleep, a week's wait, a jump ahead), the town
            // around the player lived it too.
            if sys.offscreen && !resolution.player_died {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = w.town_goes_on(&mut if directed { Referee::untroubled() } else { Referee::new() });
                w.set_turn("", "")?;
                match r {
                    Ok(ev) if !ev.is_empty() => eprintln!("[ai] the town around them moved on: {} event(s)", ev.len()),
                    Ok(_) => {}
                    Err(e) => eprintln!("[ai] couldn't bring the town up to today: {e}"),
                }
            }
            // The scenario moves on: milestones reached (each a checkpoint), an ending reached (told
            // by ending_note below), timeline entries come due. Its own switch, Events or not.
            let mut scenario_lines = if !sys.scenario {
                Vec::new()
            } else {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = w.advance_scenario();
                w.set_turn("", "")?;
                r?
            };
            // Something the nudge asks to happen comes as one of the turn's events, first. On a turn
            // the player's word decides, it's part of what they decreed instead.
            if !directed && let Some(e) = nudged.as_ref().map(|r| r.event.clone()).filter(|e| !e.is_empty()) {
                scenario_lines.insert(0, e);
            }
            // What comes to the player this turn: the law, grudges, wanderers, thieves, weather,
            // people back from errands (world.rs). Journaled under the turn like the rest. Nothing
            // comes by chance on a turn the player's word decides.
            let event_note = if !sys.events || directed {
                None
            } else {
                let mut w = lock(&world);
                match w.player()? {
                    Some(p) => {
                        w.set_turn(&last.id, "")?;
                        let r = (|| {
                            // Without the Tracker no reply moves the clock, and chance runs on it.
                            if !sys.tracker && w.meta("events_at")? == Some(w.now()?.to_string()) {
                                w.advance(5)?;
                            }
                            w.turn_events(&mut Referee::new(), p, &player_name)
                        })();
                        w.set_turn("", "")?;
                        r?
                    }
                    None => None,
                }
            };
            // What the hours did to the player and those with them: a poison run out, a companion's
            // death. Not chance, so it's told whatever is switched off.
            if !intent.ooc && !resolution.player_died {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = w.body_news();
                w.set_turn("", "")?;
                scenario_lines.extend(r?);
            }
            let event_note = crate::world::events::with_event_lines(scenario_lines, event_note);
            // The time of day, when it moved on to a new part of the day.
            let time_note = if !sys.time {
                None
            } else {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = w.time_note();
                w.set_turn("", "")?;
                r?
            };
            // An ending reached this turn: the narrator brings the story to it (world.rs).
            let ending_note = if !sys.scenario {
                None
            } else {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let hidden = s.scenario_sections();
                let r = w.ending_note(hidden.as_deref());
                w.set_turn("", "")?;
                r?
            };
            // A Scenario whose story has stalled: something its card set in motion presses in
            // (world.rs). A word to the storyteller isn't a turn in the story, so it doesn't
            // count either way. Without the Referee no outcome is ever written, so nothing can tell a
            // quiet turn from a busy one. A turn the player decided isn't stalling.
            let mut event_note = event_note;
            if sys.scenario && sys.referee && s.is_scenario() && !intent.ooc {
                let arrived = scene_note.as_deref().is_some_and(|n| n.starts_with("<scene"));
                let quiet = !story_options.patient()
                    && !directed
                    && resolution.lines.is_empty()
                    && !arrived
                    && event_note.is_none()
                    && people_note.is_none()
                    && threads_note.is_none()
                    && ending_note.is_none();
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let r = w.stall_step(if !quiet {
                    Lull::None
                } else if speech::has_speech(&last.text) {
                    Lull::Talk
                } else {
                    Lull::Quiet
                });
                w.set_turn("", "")?;
                if let Some(line) = r? {
                    eprintln!("[ai] the story stalled; the scenario presses in: {line}");
                    event_note = crate::world::events::with_event_lines(vec![line], event_note);
                }
            }
            // Settled last: a resource or a posture the player's words change shows from this turn on.
            if !intent.ooc {
                let mut w = lock(&world);
                w.set_turn(&last.id, "")?;
                let result = w.observe_turn(&last.text, &story_options);
                w.set_turn("", "")?;
                result?;
            }
            let mut note = resolution.note(&player_name);
            // A question to the storyteller about the game gets the rules it might ask about that
            // only the engine knows, such as what the coins are worth.
            let ooc_note = if intent.ooc && sys.economy { Some(lock(&world).currency_note()?) } else { None };
            for extra in [scene_note, people_note, event_note, threads_note, time_note, ooc_note, ending_note].into_iter().flatten() {
                note = if note.is_empty() { extra } else { format!("{note}\n{extra}") };
            }
            Ok(Some(Resolved { note, recall: intent.recall.clone(), directed }))
        }

        /* NPC minds */

        /// Where the people on the story's cards stand with the player (minds::BONDS), read from the
        /// cards and the opening once and kept in the world until they change. Given
        /// to each of them in the world (npc.rs apply_bonds), so a lover starts out loving the
        /// player and a sworn enemy hating them, never all neutral. Rust applies it every turn, so
        /// someone met later gets theirs when they appear.
        pub(in crate::narration) async fn bond_people(&self, s: &StoryIn) -> Result<(), String> {
            let Some((cards, whole_group, read)) = self.read_bonds(s, queue::PREP, None).await? else { return Ok(()) };
            let world = self.world(&s.chat_id)?;
            let mut wanted: Vec<(Vec<String>, String)> = Vec::new();
            for p in read.people {
                let Some(card) = cards.iter().find(|c| c.0 == p.card) else { continue };
                let mut names = vec![compose::clean(&p.name)];
                // A Solo card's own name finds them too, whatever the read called them.
                if !card.1.is_empty() && !whole_group {
                    names.push(card.1.clone());
                }
                names.retain(|n| !n.trim().is_empty());
                if !names.is_empty() && minds::bond_feelings(&p.bond).is_some() {
                    wanted.push((names, p.bond));
                }
            }
            if wanted.is_empty() {
                return Ok(());
            }
            let given = retry_busy(|| {
                let mut w = lock(&world);
                w.set_turn("", "")?;
                w.apply_bonds(&wanted)
            })
            .await?;
            if !given.is_empty() {
                eprintln!("[ai] bonds given: {}", given.join(", "));
            }
            Ok(())
        }

        /// The reading behind `bond_people`, made once and kept in the world's meta under the words it
        /// came from: the cards (label, name, description), whether one card stands for a whole
        /// group, and what it says. None when there's nothing to read. With `seq`, it's work done
        /// ahead: one try, and only while the story is still where it was.
        #[allow(clippy::type_complexity)]
        pub(in crate::narration) async fn read_bonds(
            &self,
            s: &StoryIn,
            prio: u8,
            seq: Option<u64>,
        ) -> Result<Option<(Vec<(String, String, String)>, bool, BondsRead)>, String> {
            let world = self.world(&s.chat_id)?;
            let solo = s.card.kind == "character" && s.card.cast.as_deref() != Some("group");
            // (label, name, description): the label names the card in the answer.
            let mut cards: Vec<(String, String, String)> = Vec::new();
            if solo {
                cards.push(("card".into(), compose::clean(&s.card.name), s.card.description.clone()));
            }
            for (i, m) in s.members.iter().enumerate() {
                cards.push((format!("member{}", i + 1), compose::clean(&m.name), m.description.clone()));
            }
            // A Group with no members of its own is read as one card for everyone it names.
            let whole_group = s.card.kind == "character" && !solo && s.members.is_empty();
            if whole_group {
                cards.push(("card".into(), String::new(), s.card.description.clone()));
            }
            cards.retain(|c| !c.2.trim().is_empty());
            if cards.is_empty() {
                return Ok(None);
            }
            let opening = format!("{cards:?}|{}|{}", s.player.description.trim(), compose::opening_text(s).trim());
            let without = story::variant(&opening);
            // A first turn that sets the scene can say who they are to each other too ("my brother
            // and I row out"), when the card's introduction leaves that to the player.
            let key = compose::scene_reply(s).map_or_else(|| without.clone(), |reply| story::variant(&format!("{opening}|{reply}")));
            // Once the story is under way, how everyone began has been settled.
            let begun = s.history.iter().skip_while(|m| m.role != "player").any(|m| m.role == "narrator");
            let cached = lock(&world)
                .meta("bonds")?
                .and_then(|c| serde_json::from_str::<(String, BondsRead)>(&c).ok())
                .filter(|(k, _)| *k == key || (begun && *k == without))
                .map(|(_, r)| r);
            let read = match cached {
                Some(r) => r,
                None => {
                    let labels: Vec<String> = cards.iter().map(|c| c.0.clone()).collect();
                    let prompt = compose::bonds_prompt(s, &cards);
                    let schema = minds::bonds_schema(&labels);
                    let body = || profiles::data(SLOT_MISC, &prompt, 400, 0.2, schema.clone());
                    let answer = match seq {
                        None => self.ask::<BondsRead>(prio, "bonds", body).await,
                        Some(seq) => {
                            let run = || async {
                                if !self.is_current(&s.chat_id, seq) {
                                    return Err("the story moved on".to_string());
                                }
                                llama::complete(&self.http, &self.engine.narrator, body()).await
                            };
                            self.gpu.run(prio, "bonds ahead", run).await.and_then(|t| serde_json::from_str(t.trim()).map_err(|e| e.to_string()))
                        }
                    };
                    match answer {
                        Ok(r) => {
                            lock(&world).set_meta("bonds", &serde_json::to_string(&(key, &r)).unwrap_or_default())?;
                            eprintln!(
                                "[ai] read the cards' bonds: {}",
                                r.people.iter().map(|p| format!("{} {}", p.name, p.bond)).collect::<Vec<_>>().join(", ")
                            );
                            r
                        }
                        Err(e) => {
                            eprintln!("[ai] couldn't read the cards' bonds: {e}");
                            return Ok(None);
                        }
                    }
                }
            };
            Ok(Some((cards, whole_group, read)))
        }
        /// After a narrator message: the Performer says how it landed inside each named person who
        /// is here and came up in it (feelings, a memory of the player, what they mean to do). Rust
        /// caps every shift (npc.rs) and applies it under the message and its version, so deleting
        /// or rerolling it undoes it, like the tracker. Runs in the prewarm while the narrator slot is
        /// held, so the world can't change underneath it. Nobody who matters came up, no call.
        pub(in crate::narration) async fn perform(&self, s: &StoryIn) -> Result<(), String> {
            if compose::ooc_turn(s) {
                return Ok(());
            }
            let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword && !m.opening) else { return Ok(()) };
            let variant = story::variant(&reply.text);
            if output::planning(&reply.text) {
                return Ok(());
            }
            let marker = format!("performed:{}", reply.id);
            let player_name = compose::clean(&s.player.name);
            let player_msg = s.history.iter().rev().nth(1).filter(|m| m.role == "player" && !m.afterword);
            let player_turn = player_msg.map(|m| m.id.as_str()).unwrap_or("");
            let isolated = player_msg.is_some_and(|m| lock(&self.stories).get(&s.chat_id).notes.get(&note_key(m)).is_some_and(|n| n.isolated));
            let world = self.world(&s.chat_id)?;
            let jobs = {
                let mut w = lock(&world);
                if w.meta(&marker)?.as_deref() == Some(variant.as_str()) {
                    return Ok(());
                }
                // Save evidence first. A timeout, failed parse or retry cannot invent or
                // discard a listener. The source_turn index makes repeated prewarms idempotent.
                w.set_turn(&reply.id, &variant)?;
                let visible = if isolated { reply.text.split('[').next().unwrap_or_default() } else { &reply.text };
                let result = w.hear_reply(visible, &reply.text, player_msg.map(|m| m.text.as_str()).unwrap_or(""));
                w.set_turn("", "")?;
                result?;
                w.reaction_jobs(player_turn, &reply.id, &player_name)?
            };
            let started = std::time::Instant::now();
            let mut reactions = Vec::new();
            let asked = jobs.iter().map(|job| (compose::performer_prompt(s, &job.body), minds::personal_schema(job.id, &job.peers))).collect();
            let eligible = jobs.len();
            let lanes = eligible.min(engine::PERFORMERS.len());
            self.reaction_lanes.fetch_or((1usize << lanes) - 1, std::sync::atomic::Ordering::Relaxed);
            let answers: Vec<CastOut<minds::Reaction>> = self.perform_all("performer", 340, asked).await?;
            for (job, out) in jobs.into_iter().zip(answers) {
                if let Some(mut reaction) = out.cast.into_iter().find(|r| r.id == job.id) {
                    job.restrict(&mut reaction);
                    reactions.push((reaction, job.peers));
                }
            }
            let n = retry_busy(|| {
                let mut w = lock(&world);
                w.set_turn(&reply.id, &variant)?;
                let r = w.commit_reactions(&reactions, &marker, &variant);
                w.set_turn("", "")?;
                r
            })
            .await?;
            eprintln!(
                "[ai] performer: {n} reacted from {} eligible job(s) ({}ms): {}",
                eligible,
                started.elapsed().as_millis(),
                reactions
                    .iter()
                    .map(|(c, _)| format!("{} trust {:+} affection {:+} fear {:+}", c.id, c.trust, c.affection, c.fear))
                    .collect::<Vec<_>>()
                    .join("; ")
            );
            Ok(())
        }

        /// One request a person, each with only their own evidence, spread over the Performer's slots
        /// so the next turn waits about as long for three people as for one. Answers come back in the
        /// order they were asked for; one that fails for good fails them all, to be retried together.
        async fn perform_all<T: serde::de::DeserializeOwned>(&self, label: &str, tokens: u32, asked: Vec<(String, Value)>) -> Result<Vec<T>, String> {
            let lanes = engine::PERFORMERS.iter().enumerate().map(|(lane, &slot)| {
                let mine: Vec<_> = asked.iter().enumerate().skip(lane).step_by(engine::PERFORMERS.len()).collect();
                async move {
                    let mut out = Vec::with_capacity(mine.len());
                    for (i, (prompt, schema)) in mine {
                        out.push((i, self.ask::<T>(queue::PREP, label, || profiles::data(slot, prompt, tokens, 0.4, schema.clone())).await?));
                    }
                    Ok::<_, String>(out)
                }
            });
            let mut done: Vec<(usize, T)> = futures_util::future::try_join_all(lanes).await?.into_iter().flatten().collect();
            done.sort_by_key(|(i, _)| *i);
            Ok(done.into_iter().map(|(_, v)| v).collect())
        }

        /* Nudges */

        /// Who a nudge may set an aim for: the people with a mind where the player is, when the
        /// Performer plays them.
        fn nudge_people(&self, s: &StoryIn) -> Vec<(i64, String)> {
            if !(s.systems.world && s.systems.performer) {
                return Vec::new();
            }
            let Ok(world) = self.world(&s.chat_id) else { return Vec::new() };
            let w = lock(&world);
            let here = (|| match w.player()? {
                Some(p) => w.entity_location(p),
                None => Ok(None),
            })();
            match here {
                Ok(Some(l)) => w.minded_at(l).unwrap_or_default(),
                _ => Vec::new(),
            }
        }

        /// What the Prompter makes of a nudge (npc.rs), kept per story by its words.
        /// `as_words_on_failure`: a nudge it couldn't read goes to the storyteller as the player
        /// wrote it, and that's kept too, so a reroll of the turn reads it the same way.
        /// `for_these`: only a reading made with the same people there will do. "She finally tells
        /// him" set the aims of whoever was there when it was first read, and the same words sent
        /// somewhere else gave those people's aims to nobody.
        pub(in crate::narration) async fn read_nudge(
            &self,
            s: &StoryIn,
            text: &str,
            prio: u8,
            as_words_on_failure: bool,
            for_these: bool,
        ) -> Result<nudge::Reading, String> {
            let key = nudge::key(text);
            let people = self.nudge_people(s);
            let cast = nudge::cast(&people);
            if let Some(r) = lock(&self.stories).get(&s.chat_id).reading(&key, for_these.then_some(cast.as_str())) {
                return Ok(r);
            }
            let ids: Vec<i64> = people.iter().map(|(id, _)| *id).collect();
            let prompt = compose::prompter_prompt(s, &people, text);
            let schema = nudge::schema(&ids);
            let reading = match self.ask::<nudge::Reading>(prio, "prompter", || profiles::data(SLOT_MISC, &prompt, 400, 0.2, schema.clone())).await {
                Ok(r) => r.checked(&people),
                Err(e) if as_words_on_failure => {
                    eprintln!("[ai] couldn't read the nudge, it goes to the storyteller as written: {e}");
                    nudge::Reading::default()
                }
                Err(e) => return Err(e),
            };
            crate::logs::line(&format!(
                "[ai] nudge read: keep {}, overrides {}, {} aim(s), event {:?}",
                reading.keep,
                reading.overrides,
                reading.people.len(),
                reading.event
            ));
            let mut st = lock(&self.stories);
            st.get(&s.chat_id).keep_reading(&key, &cast, reading.clone());
            st.save(&s.chat_id);
            Ok(reading)
        }

        /// The newest player turn's nudge and the ones the player keeps, read. Kept ones were
        /// usually read when they were sent, so this is mostly the cache. `resolving`: the turn is
        /// being resolved now, so its own nudge is read for who is here; afterwards (a reroll) it
        /// keeps the reading the turn was resolved with.
        pub(in crate::narration) async fn nudges(&self, s: &StoryIn, prio: u8, resolving: bool) -> (Option<nudge::Reading>, Vec<nudge::Reading>) {
            let own = s.history.last().filter(|m| m.role == "player" && !m.afterword).map(|m| m.nudge.trim().to_string()).filter(|t| !t.is_empty());
            let own_key = own.as_deref().map(nudge::key);
            let this = match own {
                Some(t) => self.read_nudge(s, &t, prio, true, resolving).await.ok(),
                None => None,
            };
            let mut kept = Vec::new();
            // A nudge kept after it already went out with this turn is only said once.
            let texts: Vec<&str> = s
                .kept
                .iter()
                .map(|k| k.trim())
                .filter(|k| !k.is_empty() && own_key.as_deref() != Some(nudge::key(k).as_str()))
                .take(nudge::MAX_KEPT)
                .collect();
            for k in texts {
                if let Ok(r) = self.read_nudge(s, k, prio, true, false).await {
                    kept.push(r);
                }
            }
            (this, kept)
        }

        /// When a fight is on and people with a mind are in it without a plan: the Performer's
        /// <fight> says how each fights (npc.rs). In the prewarm, so the next round plays
        /// it. Applied under the message and its version; deleting or rerolling it undoes it.
        pub(in crate::narration) async fn plan_fights(&self, s: &StoryIn) -> Result<(), String> {
            let Some(reply) = s.history.last().filter(|m| m.role == "narrator" && !m.epilogue && !m.afterword) else { return Ok(()) };
            let variant = story::variant(&reply.text);
            let player_name = compose::clean(&s.player.name);
            let world = self.world(&s.chat_id)?;
            let ids = {
                let w = lock(&world);
                let Some(here) = w.player()?.map(|p| w.entity_location(p)).transpose()?.flatten() else { return Ok(()) };
                if !w.danger_lock(here)? {
                    return Ok(());
                }
                w.need_plans(here)?
            };
            let mut asked = Vec::with_capacity(ids.len());
            let mut facing = Vec::with_capacity(ids.len());
            for id in ids {
                let w = lock(&world);
                let cast = w.cast_block(&[id], &player_name, false)?;
                let (fight, targets, abilities) = w.fight_block(&[id], &player_name)?;
                let job = format!("<fight/>\n<time>{}</time>\n{cast}\n{fight}", crate::world::clock::describe(w.now()?));
                asked.push((compose::performer_prompt(s, &job), crate::npc::tactics::fight_schema(&[id], &targets, &abilities)));
                facing.push((id, targets));
            }
            let answers: Vec<CastOut<crate::npc::tactics::Plan>> = self.perform_all("performer fight", 170, asked).await?;
            for ((id, targets), out) in facing.into_iter().zip(answers) {
                retry_busy(|| {
                    let mut w = lock(&world);
                    w.set_turn(&reply.id, &variant)?;
                    let r = w.apply_fight_plans(&out.cast, &[id], &targets);
                    w.set_turn("", "")?;
                    r
                })
                .await?;
            }
            Ok(())
        }
    }
}

// endregion
