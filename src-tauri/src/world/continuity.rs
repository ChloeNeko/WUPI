//! Turn-local observations and small, reversible changes to the scene.
use super::{Result, World, clock, err, speech, words};
use regex::Regex;
use rusqlite::{OptionalExtension, params};
use std::sync::LazyLock;

/// Where in the player's own words they set off, as a byte offset: what they said before it was
/// heard in the place they left, what came after it wasn't. Ask only about a turn the engine moved
/// them in. Going up to the bar, leaving a coin and thinking about going aren't setting off, and
/// neither is anything in quotation marks. None when the words don't show where it happens.
pub(crate) fn crossing(text: &str, player: &str) -> Option<usize> {
    const ADVERBS: &str = r"(?:(?:both|finally|eventually|now|then|just|quickly|quietly|slowly|silently)\s+)*";
    static MOVE: LazyLock<Regex> = LazyLock::new(|| {
        let set_off = concat!(
            r"walk(?:s|ed|ing)?|go(?:es)?|went|leav(?:e|es|ing)|left|enter(?:s|ed|ing)?|arriv(?:e|es|ed|ing)|hurr(?:y|ies|ied|ying)|jump(?:s|ed|ing)?",
            r"|climb(?:s|ed|ing)?|head(?:s|ed|ing)?|driv(?:e|es|ing)|drove|rid(?:e|es|ing)|rode|step(?:s|ped|ping)?|cross(?:es|ed|ing)?|travel(?:s|l?ed|l?ing)?",
            r"|return(?:s|ed|ing)?|run(?:s|ning)?|ran|slip(?:s|ped|ping)?|sneak(?:s|ed|ing)?|stroll(?:s|ed|ing)?|wander(?:s|ed|ing)?|rush(?:es|ed|ing)?",
            r"|march(?:es|ed|ing)?|storm(?:s|ed|ing)?|exit(?:s|ed|ing)?|depart(?:s|ed|ing)?|follow(?:s|ed|ing)?|set(?:s|ting)? (?:off|out (?:for|to|toward|into|on))",
            r"|mak(?:e|es|ing) (?:my|our|his|her|their) way|made (?:(?:my|our|his|her|their) way|it (?:to|out|back|home|inside|into))|(?:get|gets|got|hop|hops|hopped) in(?:to)?"
        );
        Regex::new(&format!(
            r"(?i)(?:\b(?P<who>i|we|you|i['’]m|we['’]re|then|and)\s+{ADVERBS}|(?P<open>^|[.!?;:,\n*_(—–])\s*{ADVERBS}(?:(?P<name>(?-i:\p{{Lu}})[\p{{L}}'’-]*)\s+{ADVERBS})?)(?P<verb>{set_off})\b|\bthe (?:drive ends|door (?:shuts|closes|shut) behind us)\b"
        ))
        .unwrap()
    });
    // Moving about the room, or not going anywhere at all.
    static STAYS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^\s*(?:(?:over|up|across|back)\s+)*(?:",
            r"(?:to|toward|towards|at|for|behind|around|by|beside|past) (?:the |a |an |my |our |his |her |their )?(?:\p{L}+ )?(?:doors?|doorway|exit|bar|counter|tables?|window|hearth|fire|fireplace|bed|desk|chair|stove|sink|shelf|shelves|him|her|them|you|sleep)\b",
            r"|(?:over|up) to\b|across the (?:room|floor)\b|closer\b|nearer\b|aside\b|forward\b|ahead and\b|quiet\b|silent\b|still\b|pale\b|red\b|cold\b|first\b|on (?:with|about|and)\b|between\b|in front\b",
            r"|(?:my|his|her|their|the) (?:way|arms|legs|fingers|gaze|eyes|advice|lead|instructions|smile|favou?r|nod|look|embrace|kiss|hug|greeting)\b|the (?:\p{L}+ )?\p{L}+ (?:on|behind)\b)"
        ))
        .unwrap()
    });
    // "I leave a coin", "I run my hand along it".
    static OBJECT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(?:a|an|some|my|his|her|their|your|it|him|them|you|enough|two|three|\d+)\b").unwrap());
    let ours = |word: &str| ["i", "we", "you", "i'm", "i’m", "we're", "we’re"].contains(&word.to_lowercase().as_str()) || player.split_whitespace().next().is_some_and(|first| word.eq_ignore_ascii_case(first));
    let mut start = 0;
    for (spoken, part) in speech::pieces(text) {
        for m in MOVE.captures_iter(part).filter(|_| !spoken) {
            let at = m.name("who").or(m.name("name")).or(m.name("verb")).or(m.get(0)).map_or(0, |x| x.start());
            let lead = part[..at].rsplit(['.', '?', '!', ';', '\n']).next().unwrap_or("");
            if let Some(verb) = m.name("verb") {
                let (word, rest) = (verb.as_str().to_lowercase(), &part[verb.end()..]);
                let throws = ["leav", "left", "run", "ran", "go", "slip", "return", "driv", "head"].iter().any(|v| word.starts_with(v));
                // "Oda heads out" and "Oda nods and heads out" are Oda leaving. A verb with nobody
                // in front of it ("*heads out*") is the player's.
                let someone_else = m.name("name").is_some_and(|n| !ours(n.as_str()) && !["then", "and"].contains(&n.as_str().to_lowercase().as_str()))
                    || m.name("who").is_some_and(|w| ["then", "and"].contains(&w.as_str().to_lowercase().as_str()))
                        && word.ends_with('s')
                        && lead.trim_start_matches([' ', '*', '_', ',']).split_whitespace().next().is_some_and(|w| !w.ends_with('s') && !ours(w));
                let clause = m.name("open").is_some_and(|o| o.as_str() == ",") && m.name("name").is_none() && !word.ends_with("ing") && !part[at.saturating_sub(5)..at].ends_with("then ");
                if someone_else || clause || STAYS.is_match(rest) || (throws && OBJECT.is_match(rest)) {
                    continue;
                }
            }
            if !words::any(lead, &["if", "unless", "wish", "wonder", "imagine", "pretend", "suppose", "hope", "would", "could", "might", "before", "plan", "remember"]) {
                return Some(start + at);
            }
        }
        start += part.len();
    }
    None
}

impl World {
    /// Whether someone could have walked there within a day.
    pub(crate) fn can_cross(&self, from: i64, to: i64) -> Result<bool> {
        self.can_reach(from, to, clock::DAY)
    }

    pub(super) fn can_reach(&self, from: i64, to: i64, minutes: i64) -> Result<bool> {
        Ok(self.way_in(from, to, minutes)?.is_some())
    }

    /// Where someone who lives in the world comes from as they reach `to`, having walked there from
    /// `from` in this many minutes. None when there's no way or it's too far. They use ordinary ways
    /// whether or not the player has found them, never a blocked, locked or hidden one. A town's
    /// streets join every place in it but a room with a way in of its own, or one that's shut in.
    pub(super) fn way_in(&self, from: i64, to: i64, minutes: i64) -> Result<Option<i64>> {
        const STREETS: f64 = 0.3;
        let limit = minutes.max(0) as f64 / 12.0;
        let mut ways = self
            .db
            .prepare_cached(
                "SELECT CASE WHEN a=?1 THEN b ELSE a END, distance_km FROM routes
                 WHERE blocked=0 AND requires IS NULL AND concealment=0 AND (a=?1 OR (b=?1 AND one_way=0))
                 UNION ALL
                 SELECT CASE WHEN spot.id=?1 THEN town.id ELSE spot.id END, ?2
                 FROM locations spot JOIN locations town ON town.id=spot.parent_id AND town.kind='settlement' AND spot.kind<>'settlement'
                 WHERE (spot.id=?1 OR spot.parent_id=?1)
                 AND (NOT EXISTS(SELECT 1 FROM routes r WHERE r.a=spot.id OR r.b=spot.id)
                   OR (spot.kind<>'room' AND EXISTS(SELECT 1 FROM routes r WHERE r.blocked=0 AND r.requires IS NULL AND r.concealment=0 AND (r.a=spot.id OR r.b=spot.id))))",
            )
            .map_err(err)?;
        // Few places are ever in reach, so the nearest unvisited one is found by looking.
        let mut open: Vec<(f64, i64, i64)> = vec![(0.0, from, from)];
        let mut seen = std::collections::HashSet::new();
        while let Some(next) = (0..open.len()).min_by(|a, b| open[*a].0.total_cmp(&open[*b].0)) {
            let (km, at, came_from) = open.swap_remove(next);
            if at == to {
                return Ok(Some(came_from));
            }
            if !seen.insert(at) {
                continue;
            }
            for way in ways.query_map(params![at, STREETS], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))).map_err(err)? {
                let (place, more) = way.map_err(err)?;
                if km + more <= limit && !seen.contains(&place) {
                    open.push((km + more, place, at));
                }
            }
        }
        Ok(None)
    }

    pub(crate) fn episode(&self, actor: i64, kind: &str, subject: &str, detail: &str, visible: bool, until: Option<i64>) -> Result<()> {
        if self.turn.is_empty() || detail.trim().is_empty() {
            return Ok(());
        }
        self.db
            .prepare_cached(
                "INSERT INTO episodes(turn,variant,at,place,actor,kind,subject,detail,visible,until_at)
        SELECT turn,variant,?1,(SELECT location_id FROM entities WHERE id=?2),?2,?3,?4,?5,?6,?7 FROM undo_state
        WHERE turn=?8 AND (?5,?7) IS NOT (SELECT detail,until_at FROM episodes WHERE turn=?8 AND actor=?2 AND kind=?3 AND subject=?4 ORDER BY id DESC LIMIT 1)",
            )
            .map_err(err)?
            .execute(params![self.now()?, actor, kind, subject, detail, visible, until, self.turn])
            .map_err(err)?;
        Ok(())
    }
    pub(crate) fn state_detail(&self, actor: i64, kind: &str, subject: &str) -> Result<Option<String>> {
        self.db.prepare_cached("SELECT CASE WHEN until_at IS NULL OR until_at>?4 THEN detail END FROM episodes WHERE actor=?1 AND kind=?2 AND subject=?3 ORDER BY id DESC LIMIT 1")
        .map_err(err)?.query_row(params![actor,kind,subject,self.now()?],|r|r.get(0)).optional().map(|v|v.flatten()).map_err(err)
    }
}

impl World {
    // One idle batch. Never embed public dialogue once per bystander.
    pub(crate) fn pending_personal(&self, n: usize) -> Result<Vec<(i64, String)>> {
        let mut q = self
            .db
            .prepare_cached(
                "SELECT m.id,m.text FROM personal_pending v CROSS JOIN npc_memories m ON m.id=v.memory_id
          WHERE NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text)
          ORDER BY v.memory_id DESC LIMIT ?1",
            )
            .map_err(err)?;
        q.query_map([n as i64], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<rusqlite::Result<_>>().map_err(err)
    }

    pub(crate) fn index_personal(&self, id: i64, text: &str, vec: &[f32]) -> Result<()> {
        if vec.len() != super::memory::DIMS || !vec.iter().all(|x| x.is_finite()) {
            return Err("Invalid personal memory vector".into());
        }
        self.db
            .execute(
                "INSERT OR IGNORE INTO personal_vectors SELECT id,?3 FROM npc_memories WHERE id=?1 AND text=?2",
                params![id, text, super::memory::blob(vec)],
            )
            .map_err(err)?;
        Ok(())
    }

    pub(crate) fn semantic_evidence(&self, id: i64, turn: &str, query: &[f32], threshold: f32) -> Result<Vec<String>> {
        if query.len() != super::memory::DIMS {
            return Ok(vec![]);
        }
        // Join on the listener before ranking. Distances never recruit another witness.
        let mut stmt = self
            .db
            .prepare_cached(
                "SELECT m.at,m.text,vec_distance_cosine(v.embedding,?3) AS d
          FROM npc_memories m JOIN personal_vectors v ON v.memory_id=m.id
          WHERE m.entity_id=?1 AND m.source_turn IS NOT ?2
          AND NOT EXISTS(SELECT 1 FROM evidence_notes x WHERE x.owner=m.entity_id AND x.source=m.source_turn AND x.original=m.text)
          ORDER BY d,m.id DESC LIMIT 2",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map(params![id, turn, super::memory::blob(query)], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<f32>>(2)?))
            })
            .map_err(err)?;
        let mut out = Vec::new();
        for row in rows {
            let (at, text, d) = row.map_err(err)?;
            if d.is_some_and(|d| 1. - d >= threshold) {
                out.push((at, format!("{} — {}", clock::describe(at), super::perceptions::excerpt(&text))));
            }
        }
        out.sort_by_key(|e| e.0);
        Ok(out.into_iter().map(|e| e.1).collect())
    }
}

use super::journal::{Counter, Options, Routine};

/// What the player says they spend or get back of something they keep count of: "I spend 2 mana to
/// light the candle". Only a plain statement in the player's own voice counts. A condition, a
/// question, a plan, or two statements about the same thing change nothing.
fn resource_change(text: &str, c: &Counter) -> Option<i64> {
    static ACTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:|.*(?:,| and| then) )(?:i )?(?:then |now |quickly |carefully )?(spend|use|burn|lose|gain|regain|recover) ",
            r"([1-9][0-9]{0,6}|one|two|three|four|five|six|seven|eight|nine|ten) (?:more )?(?:points? of |units? of |charges? of )?(.+)$"
        ))
        .unwrap()
    });
    const NUMBERS: [&str; 10] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];
    const UNSURE: [&str; 20] = [
        "if", "unless", "when", "until", "would", "could", "might", "maybe", "want", "plan", "hope", "wish", "imagine", "pretend", "remember", "not", "never", "tomorrow", "later", "almost",
    ];
    let label = c.label.to_lowercase();
    let mut amount = None;
    for statement in text.split(['.', '!', '\n', ';']) {
        // A name is kept with a plain apostrophe; what the player writes has a curly one.
        let line = statement.trim().trim_matches('*').trim().to_lowercase().replace('’', "'");
        if !words::any(&line, &[&c.label]) {
            continue;
        }
        let m = ACTION.captures(&line)?;
        let rest = m[3].strip_prefix(label.as_str())?;
        let ends = rest.is_empty() || [",", " to ", " on ", " for ", " from ", " as ", " and ", " in ", " into ", " with ", " by ", " points"].iter().any(|t| format!("{rest} ").starts_with(t));
        if !line.starts_with("i ") || !ends || line.contains('?') || words::any(&line, &UNSURE) || words::any(rest, &[&c.label]) || amount.is_some() {
            return None;
        }
        let n = m[2].parse::<i64>().ok().or_else(|| NUMBERS.iter().position(|w| *w == &m[2]).map(|i| i as i64 + 1))?;
        amount = Some(if matches!(&m[1], "gain" | "regain" | "recover") { n } else { -n });
    }
    amount
}

impl World {
    pub(super) fn adjust(&self, pid: i64, c: &Counter, delta: i64, cause: &str) -> Result<()> {
        let value = self.value_of(pid, c)?;
        let next = value.saturating_add(delta);
        if value != next && (c.min..=c.max).contains(&next) {
            self.episode(pid, "resource", &c.id, &next.to_string(), false, None)?;
            // A graded meter moved by the story or the clock is worth a line at a new level.
            if !c.graded() || cause == "action" {
                self.episode(pid, "change", &c.id, &format!("{} {value} → {next} ({cause})", c.label), true, None)?;
            } else if c.level(value) != c.level(next) {
                self.episode(pid, "change", &c.id, &format!("{}: {} → {}", c.label, c.level(value), c.level(next)), true, None)?;
            }
        }
        Ok(())
    }

    /// Each person's newest scheduled activity that they haven't started, as (when it was due, the
    /// activity, where they are). Someone with the player's party, at work or away on an errand has
    /// other things to do.
    fn routines_due<'a>(&self, opts: &'a Options, now: i64) -> Result<Vec<(i64, &'a Routine, i64)>> {
        let mut newest = std::collections::BTreeMap::new();
        for r in &opts.routines {
            // Half a day late is a day missed.
            let at = now - (now - r.hour * 60).rem_euclid(clock::DAY);
            if now - at <= clock::DAY / 2 && newest.get(&r.actor).is_none_or(|(old, _)| *old < at) {
                newest.insert(r.actor, (at, r));
            }
        }
        let mut due = Vec::new();
        for (id, (at, r)) in newest {
            let origin = self
                .db
                .prepare_cached(
                    "SELECT location_id FROM entities WHERE id=?1 AND name=?2 AND kind='npc' AND alive=1 AND health>5 AND hostile=0 AND location_id IS NOT NULL
                     AND EXISTS(SELECT 1 FROM locations WHERE id=?3 AND name=?4)
                     AND NOT EXISTS(SELECT 1 FROM party WHERE entity_id=?1)
                     AND NOT EXISTS(SELECT 1 FROM jobs WHERE worker_id=?1 AND status='active')
                     AND NOT EXISTS(SELECT 1 FROM errands WHERE agent_id=?1 AND status IN('out','held'))
                     AND NOT EXISTS(SELECT 1 FROM episodes WHERE actor=?1 AND kind='routine' AND subject='activity' AND at>=?5)",
                )
                .map_err(err)?
                .query_row(params![id, r.name, r.place, r.destination, at], |row| row.get(0))
                .optional()
                .map_err(err)?;
            if let Some(origin) = origin {
                due.push((at, r, origin));
            }
        }
        Ok(due)
    }

    /// Someone starts what they do at this hour, if they can get there. They set out in time.
    fn start_routine(&self, at: i64, r: &Routine, origin: i64, now: i64) -> Result<bool> {
        if self.danger_lock(origin)? || self.danger_lock(r.place)? || !self.can_reach(origin, r.place, (now - at).max(3 * clock::HOUR))? {
            return Ok(false);
        }
        if origin != r.place {
            self.move_entity(r.actor, r.place)?;
        }
        self.episode(r.actor, "routine", "activity", &r.task, false, Some(at + clock::HOUR))?;
        Ok(true)
    }

    /// The day's routines as the player sees them: who comes in, and who should be going. Nobody
    /// here vanishes from the scene; the story has them leave.
    pub(super) fn routine_lines(&self, here: i64) -> Result<Vec<String>> {
        let opts = self.options()?.1;
        let now = self.now()?;
        let mut lines = Vec::new();
        if opts.routines.is_empty() {
            return Ok(lines);
        }
        for (at, r, origin) in self.routines_due(&opts, now)? {
            if r.place == here && now - at < clock::HOUR {
                if self.start_routine(at, r, origin, now)? && origin != here {
                    lines.push(format!("{} comes in for the usual at this hour: {}.", r.name, r.task));
                }
            } else if origin == here && r.place != here && self.state_detail(r.actor, "routine", "due")?.is_none() && !self.danger_lock(here)? {
                self.episode(r.actor, "routine", "due", &r.task, false, Some(at + clock::DAY))?;
                lines.push(format!("{} is due at {} now: {}.", r.name, r.destination, r.task));
            }
        }
        Ok(lines)
    }

    // Apply only the last scheduled obligation per person across a time jump.
    // A long skip cannot invent a chain of trips through unexplored rooms.
    pub(super) fn advance_calendar(&self, from: i64, to: i64) -> Result<()> {
        if self.turn.is_empty() || from.div_euclid(60) >= to.div_euclid(60) {
            return Ok(());
        }
        let opts = self.options()?.1;
        if opts.routines.is_empty() && opts.counters.is_empty() {
            return Ok(());
        }
        let Some(pid) = self.player()? else { return Ok(()) };
        for c in &opts.counters {
            let drift = c.drift(from, to);
            if drift != 0 {
                let v = self.value_of(pid, c)?;
                self.adjust(pid, c, v.saturating_add(drift).clamp(c.min, c.max) - v, "daily")?;
            }
        }
        let here = self.entity_location(pid)?;
        for (at, r, origin) in self.routines_due(&opts, to)? {
            // Where the player is, it happens in front of them (routine_lines).
            if Some(origin) != here && Some(r.place) != here {
                self.start_routine(at, r, origin, to)?;
            }
        }
        Ok(())
    }

    pub(crate) fn observe_turn(&self, text: &str, opts: &Options) -> Result<()> {
        let Some(pid) = self.player()? else { return Ok(()) };
        let tx = self.tx()?;
        self.physical(text, true)?;
        let plain = speech::without(text);
        for c in opts.counters.iter().filter(|c| c.enabled) {
            if !speech::written_exchange(text)
                && let Some(delta) = resource_change(&plain, c)
                && !self
                    .db
                    .prepare_cached("SELECT 1 FROM episodes WHERE turn=?1 AND kind='change' AND subject=?2 AND detail LIKE '%(action)'")
                    .map_err(err)?
                    .exists(params![self.turn, c.id])
                    .map_err(err)?
            {
                self.adjust(pid, c, delta, "action")?;
            }
        }
        if let Some(here) = self.entity_location(pid)? {
            let last = self
                .db
                .prepare_cached("SELECT place FROM episodes WHERE actor=?1 AND kind='scene' AND subject='arrival' ORDER BY id DESC LIMIT 1")
                .map_err(err)?
                .query_row([pid], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(err)?;
            if last != Some(here) {
                let place = self.location_name(here)?;
                let prior = self
                    .db
                    .prepare_cached("SELECT at FROM episodes WHERE place=?1 AND visible=1 AND kind='scene' ORDER BY id DESC LIMIT 1")
                    .map_err(err)?
                    .query_row([here], |r| r.get::<_, i64>(0))
                    .optional()
                    .map_err(err)?;
                if let Some(at) = prior {
                    let mut note = format!("Last visit here began {}.", clock::describe(at));
                    let mut deaths = self
                        .db
                        .prepare_cached(
                            "SELECT x.detail,x.at FROM episodes x JOIN entities e ON e.id=x.actor AND e.alive=0
                             WHERE x.place=?1 AND x.visible=1 AND x.kind='death' ORDER BY x.id DESC LIMIT 2",
                        )
                        .map_err(err)?;
                    for row in deaths.query_map([here], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(err)? {
                        let (what, at) = row.map_err(err)?;
                        note += &format!(" {what}, {}.", clock::describe(at));
                    }
                    self.episode(pid, "return", "previous", &note, false, None)?;
                }
                self.episode(pid, "scene", "arrival", &format!("At {place}"), true, None)?;
            }
        }
        tx.commit().map_err(err)
    }

    pub(crate) fn current_continuity(&self, turn: &str, shared: bool) -> Result<String> {
        let Some(pid) = self.player()? else { return Ok(String::new()) };
        let opts = self.options()?.1;
        let mut notes = vec![];
        if !shared {
            notes = self.meter_readings(pid)?;
            if let Some(prior) = self
                .db
                .prepare_cached("SELECT detail FROM episodes WHERE turn=?1 AND kind='return' LIMIT 1")
                .map_err(err)?
                .query_row([turn], |r| r.get::<_, String>(0))
                .optional()
                .map_err(err)?
            {
                notes.push(prior);
            }
        }
        if let Some(here) = self.entity_location(pid)? {
            let mut q=self.db.prepare_cached("SELECT e.name,x.detail FROM episodes x INDEXED BY episode_active JOIN entities e ON e.id=x.actor
             WHERE e.location_id=?1 AND x.kind='physical' AND x.detail<>'clear' AND x.until_at>?2
             AND (x.place=?1 OR x.subject IN ('hearing','sleep','wet'))
             AND (e.id=?3 OR (e.alive=1 AND e.kind='npc' AND EXISTS(SELECT 1 FROM knowledge k WHERE k.subject='entity' AND k.subject_id=e.id AND k.state='known')))
             AND x.id=(SELECT max(id) FROM episodes WHERE actor=x.actor AND kind=x.kind AND subject=x.subject)
             ORDER BY x.id DESC LIMIT 6").map_err(err)?;
            for row in
                q.query_map(params![here, self.now()?, pid], |r| Ok(format!("{} {}", r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?
            {
                notes.push(row.map_err(err)?);
            }
        }
        if !shared {
            let mut q = self
                .db
                .prepare_cached(
                    "SELECT x.detail, x.subject FROM episodes x INDEXED BY episode_active JOIN items i ON i.id=CAST(x.subject AS INTEGER)
                WHERE x.actor=?1 AND x.kind='prop' AND i.owner_id=?1 AND x.until_at>?2 AND x.detail<>'clear'
                AND x.id=(SELECT max(id) FROM episodes WHERE actor=?1 AND kind='prop' AND subject=x.subject)
                ORDER BY x.id DESC LIMIT 3",
                )
                .map_err(err)?;
            for row in q.query_map(params![pid, self.now()?], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)? {
                let (text, key) = row.map_err(err)?;
                if let Some(container) = self.state_detail(pid, "container", &key)?
                    && container != "0"
                    && !self
                        .db
                        .prepare_cached("SELECT 1 FROM items WHERE id=?1 AND owner_id=?2")
                        .map_err(err)?
                        .exists(params![container, pid])
                        .map_err(err)?
                {
                    continue;
                }
                notes.push(text);
            }
        }
        let facts = notes.join(". ").replace(['<', '>', '\n', '\r'], " ");
        let mut cue = if opts.direction().is_empty() { String::new() } else { format!("<pace>{}</pace>", opts.direction()) };
        if !facts.is_empty() {
            cue += &format!("\n<continuity>{facts}</continuity>");
        }
        Ok(cue)
    }

    // Match whole actions. A quotation, hypothetical, negation, unrecognized
    // subject or ambiguous name cannot overwrite established state.
    pub(crate) fn physical(&self, text: &str, player: bool) -> Result<()> {
        if self.turn.is_empty() || speech::is_ooc(text) || speech::written_exchange(text) {
            return Ok(());
        }
        let Some(pid) = self.player()? else { return Ok(()) };
        let Some(here) = self.entity_location(pid)? else { return Ok(()) };
        let now = self.now()?;
        let mut people = vec![];
        if player {
            people.push((pid, "i".to_string()))
        } else {
            people.push((pid, "you".to_string()));
            let mut q = self
                .db
                .prepare_cached(
                    "SELECT e.id,lower(e.name) FROM entities e JOIN knowledge k ON k.subject='entity' AND k.subject_id=e.id AND k.state='known'
             WHERE e.location_id=?1 AND e.kind='npc' AND e.alive=1",
                )
                .map_err(err)?;
            for p in q.query_map([here], |r| Ok((r.get(0)?, r.get::<_, String>(1)?.to_lowercase()))).map_err(err)? {
                people.push(p.map_err(err)?);
            }
        }
        for clause in speech::without(text).split(['.', '!', '\n', ';']).take(80) {
            let line = clause.trim().trim_matches('*').to_lowercase();
            let mut actors = people.iter().filter_map(|(id, name)| line.strip_prefix(name)?.strip_prefix(' ').map(|rest| (*id, rest)));
            let Some((id, verb)) = actors.next() else { continue };
            if actors.next().is_some() {
                continue;
            }
            let (key, value, minutes) = match verb {
                "sit down" | "sits down" | "is seated" | "sat down" => ("posture", "seated", 120),
                "lie down" | "lies down" | "lay down" => ("posture", "lying down", 180),
                "kneel" | "kneels" | "kneel down" => ("posture", "kneeling", 30),
                "stand up" | "stands up" | "stood up" => ("posture", "clear", 0),
                "fall asleep" | "falls asleep" | "fell asleep" | "is asleep" => ("sleep", "asleep", 480),
                "put on headphones" | "puts on headphones" | "is wearing headphones" => ("hearing", "wearing headphones", 180),
                "is out of earshot" => ("distance", "out of earshot", 30),
                "is behind a closed door" => ("distance", "behind a closed door", 30),
                "is across the room" => ("distance", "distant", 15),
                "wake up" | "wakes up" | "woke up" => ("sleep", "clear", 0),
                "returns to earshot" | "comes closer" => ("distance", "clear", 0),
                "remove headphones" | "removes headphones" | "takes off headphones" => ("hearing", "clear", 0),
                "get soaked" | "gets soaked" | "is drenched" => ("wet", "soaked", 90),
                "dry off" | "dries off" => ("wet", "clear", 0),
                _ => {
                    if player {
                        self.prop(pid, verb, now)?;
                    }
                    continue;
                }
            };
            // Older v18 worlds used one slot for all hearing barriers.
            if value == "clear" && matches!(key,"sleep"|"distance") && let Some(old)=self.state_detail(id,"physical","hearing")?
                && matches!((key,old.as_str()),("sleep","asleep")|("distance","distant"|"out of earshot")) {
                self.episode(id,"physical","hearing","clear",false,Some(now))?;
            }
            let prior=self.state_detail(id,"physical",key)?;
            if (value!="clear" || prior.is_some()) && prior.as_deref() != Some(value) {
                self.episode(id, "physical", key, value, false, Some(now + minutes))?;
            }
        }
        Ok(())
    }

    fn prop(&self, pid: i64, verb: &str, now: i64) -> Result<()> {
        static PROP: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(hold|put|wear|take off|let go of) (?:my |the )?([\pL -]{1,48}?)(?: in (?:my |the )?([\pL -]{1,48}))?$").unwrap()
        });
        let Some(m) = PROP.captures(verb) else { return Ok(()) };
        let carried = |name: &str| -> Result<Option<i64>> {
            self.db
                .prepare_cached("SELECT min(id) FROM items WHERE owner_id=?1 AND lower(name)=?2 HAVING count(*)=1 AND max(quantity)=1")
                .map_err(err)?
                .query_row(params![pid, name], |r| r.get(0))
                .optional()
                .map_err(err)
        };
        let name = &m[2];
        let Some(id) = carried(name)? else { return Ok(()) };
        let target = m.get(3).map(|m| m.as_str());
        let (detail, span) = match (&m[1], target) {
            ("hold", Some(hand @ ("left hand" | "right hand"))) => {
                let previous = self.state_detail(pid, "hand", hand)?;
                if let Some(prev) = previous
                    && prev != id.to_string()
                    && self.state_detail(pid, "prop", &prev)?.is_some_and(|v| v.ends_with(hand))
                {
                    self.episode(pid, "prop", &prev, "clear", false, Some(now))?;
                }
                self.episode(pid, "hand", hand, &id.to_string(), false, Some(now + 30))?;
                (format!("{name} in player's {hand}"), 30)
            }
            ("put", Some(container)) if container != name && carried(container)?.is_some() => (format!("{name} in player's {container}"), 1440),
            ("wear", None) => (format!("player wearing {name}"), 720),
            ("take off" | "let go of", None) => ("clear".to_string(), 0),
            _ => return Ok(()),
        };
        let container = if &m[1] == "put" { carried(target.unwrap_or_default())? } else { None };
        self.episode(pid, "container", &id.to_string(), &container.unwrap_or_default().to_string(), false, Some(now + span))?;
        self.episode(pid, "prop", &id.to_string(), &detail, false, Some(now + span))?;
        self.episode(pid, "item", &id.to_string(), &format!("I {verb}"), true, None)
    }

    pub(super) fn note_sighting(&self, id: i64) -> Result<()> {
        if self.turn.is_empty() {
            return Ok(());
        }
        let Some(pid) = self.player()? else { return Ok(()) };
        let Some(here) = self.entity_location(pid)? else { return Ok(()) };
        let name = self
            .db
            .prepare_cached("SELECT name FROM entities WHERE id=?1 AND location_id=?2 AND kind='npc' AND alive=1")
            .map_err(err)?
            .query_row(params![id, here], |r| r.get::<_, String>(0))
            .optional()
            .map_err(err)?;
        if let Some(name) = name {
            let detail = format!("Saw {name} at {}", self.location_name(here)?);
            self.episode(id, "sighting", "seen", &detail, true, None)?;
        }
        Ok(())
    }

    pub(super) fn bond_history(&self, id: i64, other: i64) -> Result<String> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT at,detail FROM episodes WHERE actor=?1 AND kind='bond' AND subject=?2 ORDER BY id DESC LIMIT 2")
            .map_err(err)?;
        let mut entries = stmt
            .query_map(params![id, other.to_string()], |r| Ok(format!("{} — {}", clock::describe(r.get(0)?), r.get::<_, String>(1)?)))
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        entries.reverse();
        Ok(entries.join("\n").replace(['<', '>'], " "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{
        journal::Change,
        memory,
        minds::Reaction,
    };

    fn setup() -> (World, i64, i64, i64, i64) {
        let w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Inn").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        let away = w.add_location(None, "room", "Office", 0, "authored").unwrap();
        let npc = |name: &str, place: i64| {
            let id = w.add_entity("npc", name, Some(place), 1).unwrap();
            w.learn("entity", id, "known").unwrap();
            w.db.execute("INSERT INTO npc_minds(entity_id) VALUES(?1)", [id]).unwrap();
            w.seed_mind(id, "Careful.", &[], "neutral").unwrap();
            id
        };
        let a = npc("Oda", here);
        let b = npc("Pell", away);
        (w, p, a, b, away)
    }
    fn mana() -> Counter {
        serde_json::from_value(serde_json::json!({ "id": "mana-0001", "label": "Mana", "initial": 10, "min": 0, "max": 20, "daily": 1, "enabled": true })).unwrap()
    }
    #[test]
    fn journal_survives_reopen_and_keeps_hidden_people_out() {
        let path = std::env::temp_dir().join(format!("journal-reopen-{}.db", std::process::id()));
        let mut w = World::open(&path).unwrap();
        let p = w.ensure_player("Wren", "Inn").unwrap();
        let here = w.entity_location(p).unwrap();
        let a = w.add_entity("npc", "Oda", here, 1).unwrap();
        let b = w.add_entity("npc", "Unseen", here, 1).unwrap();
        let opts = Options { pace: "agency".into(), counters: vec![mana()], ..Default::default() };
        w.change_journal(Change::Save { revision: 0, options: opts.clone() }).unwrap();
        w.set_turn("saved", "a").unwrap();
        w.learn("entity", a, "known").unwrap();
        w.learn("entity", b, "sensed").unwrap();
        w.observe_turn("I spend 2 mana.", &opts).unwrap();
        w.set_turn("", "").unwrap();
        drop(w);
        let mut w = World::open(&path).unwrap();
        let data = w.journal("", 0, None, None).unwrap();
        assert_eq!(data["values"][0]["at"], 8);
        assert_eq!(data["sightings"][0]["source"], "saved");
        assert!(!data.to_string().contains("Unseen"));
        w.undo(&["saved".into()]).unwrap();
        let data = w.journal("", 0, None, None).unwrap();
        assert_eq!(data["values"][0]["at"], 10);
        assert!(data["sightings"].as_array().unwrap().is_empty());
        w.start_over().unwrap();
        assert_eq!(w.options().unwrap().0, 0);
        drop(w);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn journal_shows_what_the_player_has_and_who_is_with_them() {
        let (mut w, p, a, b, _) = setup();
        let here = w.entity_location(p).unwrap().unwrap();
        w.learn("entity", a, "known").unwrap();
        w.learn("entity", b, "known").unwrap();
        w.db.execute("INSERT INTO items (name, owner_id, equipped) VALUES ('Oilskin', ?1, 1), ('Apple', ?1, 0)", [p]).unwrap();
        w.add_holding("stall", "Fish Stall", Some(here), Some(p), 4_000, 0, 0).unwrap();
        w.transfer(crate::world::economy::WORLD_ACCOUNT, w.purse(p).unwrap(), 300, "savings").unwrap();
        w.db.execute("INSERT INTO party (entity_id, role, status, joined_at) VALUES (?1, 'companion', 'away', 0)", [b]).unwrap();
        w.set_turn("h1", "").unwrap();
        w.episode(p, "thread", "x", "New promise: bring Oda the oil", true, None).unwrap();
        w.episode(p, "thread", "y", "New promise: sweep the yard", true, None).unwrap();
        w.episode(a, "sighting", "hid", "a secret of Oda's", false, None).unwrap();
        let data = w.journal("", 0, Some(a), None).unwrap();
        assert_eq!((data["items"][0]["name"].as_str(), data["items"][0]["worn"].as_bool()), (Some("Oilskin"), Some(true)));
        assert_eq!(data["purse"], w.money(300).unwrap());
        assert!(data["property"][0].as_str().unwrap().contains("Fish Stall"));
        assert_eq!(data["company"][0]["doing"], "Away on an errand");
        assert_eq!(data["now"]["place"], w.location_name(here).unwrap());
        assert_eq!((data["spot"].as_i64(), data["there"].as_array().unwrap().len()), (Some(here), 2), "what was seen here, and no secrets");
        let unknown = w.add_location(None, "cave", "Smugglers' Cove", 0, "").unwrap();
        assert!(w.journal("", 0, None, Some(unknown)).unwrap()["spot"].is_null(), "only places the player knows");
        let history = data["history"].as_array().unwrap();
        assert!(history.len() == 1 && history[0]["text"].as_str().unwrap().contains("Oda"), "{history:?}");
        assert!(w.journal("", 0, None, None).unwrap()["history"].as_array().unwrap().is_empty());
        w.undo(&["h1".into()]).unwrap();
    }

    #[test]
    fn a_name_is_known_by_the_words_that_mean_only_them() {
        let (w, p, _, _, away) = setup();
        let known = |name: &str| {
            let id = w.add_entity("npc", name, Some(away), 1).unwrap();
            w.learn("entity", id, "known").unwrap();
            id
        };
        w.db.execute("UPDATE entities SET name='Wren Ashford' WHERE id=?1", [p]).unwrap();
        let (hale, tom) = (known("Captain Hale"), known("Tom Ashford"));
        let (mira, vale) = (known("Mira Vale"), known("Doctor Joss Vale"));
        known("weary toll collector");
        let stranger = w.add_entity("npc", "Etta Grell", Some(away), 1).unwrap();
        w.learn("entity", stranger, "noticed").unwrap();
        let called = w.called().unwrap();
        let of = |id: i64| called.iter().find(|(i, _)| *i == id).map(|(_, forms)| forms.join("|"));
        assert_eq!(of(hale).as_deref(), Some("Captain Hale|Hale"), "a title alone could be anyone");
        assert_eq!(of(tom).as_deref(), Some("Tom Ashford|Tom"), "the player's own family name isn't only his");
        assert_eq!((of(mira).as_deref(), of(vale).as_deref()), (Some("Mira Vale|Mira"), Some("Doctor Joss Vale|Joss")), "a name two people share");
        assert_eq!((of(stranger), of(p)), (None, None), "nobody whose name isn't known, and never the player");
        assert!(!called.iter().any(|(_, f)| f[0].contains("collector")), "a description isn't a name");
    }

    #[test]
    fn what_the_player_knows_of_someone_holds_no_secrets() {
        let (mut w, p, a, b, _) = setup();
        let here = w.entity_location(p).unwrap().unwrap();
        w.db.execute("UPDATE entities SET detail='Secretly a smuggler' WHERE id IN (?1, ?2)", [a, b]).unwrap();
        w.db.execute("UPDATE npc_minds SET thoughts='They must never find out', intent='flee' WHERE entity_id IN (?1, ?2)", [a, b]).unwrap();
        w.set_turn("met", "").unwrap();
        w.note_sighting(a).unwrap();
        w.set_turn("later", "").unwrap();
        w.advance(120).unwrap();
        w.note_sighting(a).unwrap();
        w.episode(p, "item", "x", "I gave Oda the lamp", true, None).unwrap();
        w.episode(a, "routine", "activity", "Buries a chest", false, None).unwrap();
        w.open_thread(&crate::world::threads::ThreadIn { kind: "promise".into(), text: "Bring Oda the oil".into(), who: "Oda".into(), on_player: true, ..Default::default() }).unwrap().unwrap();
        w.open_thread(&crate::world::threads::ThreadIn { kind: "promise".into(), text: "Sweep the yard".into(), who: "Pell".into(), on_player: true, ..Default::default() }).unwrap().unwrap();
        let k = w.acquaintance(a).unwrap();
        assert_eq!((k["now"].as_str(), k["met"]["turn"].as_str(), k["seen"]["turn"].as_str()), (Some("Here with you"), Some("met"), Some("later")));
        assert_eq!(k["seen"]["place"], w.location_name(here).unwrap());
        assert_eq!((k["threads"].as_array().unwrap().len(), k["threads"][0]["text"].as_str()), (1, Some("Bring Oda the oil")));
        assert!(k["happened"].as_array().unwrap().iter().any(|h| h["text"] == "I gave Oda the lamp"));
        for secret in ["smuggler", "never find", "flee", "chest", "Saw Oda"] {
            assert!(!k.to_string().contains(secret), "{secret}: {k}");
        }
        // Somewhere else, dying out of sight: the player only knows when they last saw them.
        w.db.execute("UPDATE entities SET location_id=NULL, alive=0 WHERE id=?1", [a]).unwrap();
        w.episode(a, "death", "here", "Oda died here", false, None).unwrap();
        let k = w.acquaintance(a).unwrap();
        assert!(k["now"].is_null() && !k.to_string().contains("died"), "{k}");
        w.episode(a, "death", "seen", "Oda died here", true, None).unwrap();
        assert_eq!(w.acquaintance(a).unwrap()["now"], "Dead");
        let hidden = w.add_entity("npc", "Unseen", Some(here), 1).unwrap();
        w.learn("entity", hidden, "sensed").unwrap();
        assert!(w.acquaintance(hidden).is_err() && w.acquaintance(p).is_err());
        assert!(w.acquaintance(b).unwrap()["seen"].is_null(), "known of, never seen");
        w.set_turn("", "").unwrap();
        w.undo(&["met".into(), "later".into()]).unwrap();
        assert!(w.acquaintance(a).unwrap()["met"].is_null());
    }

    #[test]
    fn journal_tells_when_things_are_due_and_how_they_ended() {
        let (mut w, _, _, b, _) = setup();
        let now = w.now().unwrap();
        w.learn("entity", b, "known").unwrap();
        w.db.execute("INSERT INTO party (entity_id, role, status, joined_at) VALUES (?1, 'companion', 'away', 0)", [b]).unwrap();
        w.db.execute("INSERT INTO errands (agent_id, kind, task, sent_at, due_at, status) VALUES (?1, 'fetch', 'fetch rope', ?2, ?2 + 90, 'lost')", [b, now]).unwrap();
        for (text, due) in [("Bring Oda the oil", 5), ("Sweep the yard", 0)] {
            w.open_thread(&crate::world::threads::ThreadIn { kind: "promise".into(), text: text.into(), due_hours: due, on_player: true, ..Default::default() }).unwrap().unwrap();
        }
        w.db.execute("UPDATE threads SET status='failed', note='the oil spilled', closed_at=?1 WHERE text='Sweep the yard'", [now]).unwrap();
        let data = w.journal("", 0, None, None).unwrap();
        assert!(data["company"][0]["doing"].as_str().unwrap().contains("due back"), "a loss nobody heard of stays unknown");
        assert_eq!(data["threads"].as_array().unwrap().len(), 1);
        assert!(data["threads"][0]["due"].as_str().unwrap().ends_with("in about 5 hours"), "{}", data["threads"]);
        assert_eq!((data["settled"][0]["status"].as_str(), data["settled"][0]["note"].as_str()), (Some("failed"), Some("the oil spilled")));
        w.set_turn("later", "").unwrap();
        w.advance(120).unwrap();
        assert!(w.journal("", 0, None, None).unwrap()["company"][0]["doing"].as_str().unwrap().contains("should have been back"));
    }

    #[test]
    fn someone_met_becomes_a_card_without_their_part_in_this_story() {
        let (w, p, a, b, _) = setup();
        w.db.execute("UPDATE entities SET detail='A net mender with <ink> on her cuffs' WHERE id=?1", [a]).unwrap();
        w.seed_mind(a, "Careful and dry.", &["steal the ledger from Wren".into()], "hostile").unwrap();
        w.db.execute("INSERT INTO abilities(entity_id,name,detail) VALUES(?1,'Knotwork','holds any rope')", [a]).unwrap();
        let (name, card) = w.identity(a).unwrap();
        assert_eq!((name.as_str(), card.as_str()), ("Oda", "<identity>\nA net mender with  ink  on her cuffs\n</identity>\n\n<personality>\nCareful and dry.\n</personality>"));
        w.db.execute("INSERT INTO party (entity_id, role, status, joined_at) VALUES (?1, 'companion', 'with', 0)", [a]).unwrap();
        assert!(w.identity(a).unwrap().1.ends_with("<background>\nKnotwork: holds any rope\n</background>"));
        w.db.execute("DELETE FROM knowledge WHERE subject='entity' AND subject_id=?1", [b]).unwrap();
        assert!(w.identity(b).is_err() && w.identity(p).is_err(), "only people the player knows");
    }

    #[test]
    fn tracker_is_scoped_reversible_and_ignores_ambiguous_or_quoted_actions() {
        let (mut w, p, _, _, _) = setup();
        let mut opts = Options { pace: "slice".into(), counters: vec![mana()], ..Default::default() };
        w.change_journal(Change::Save { revision: 0, options: opts.clone() }).unwrap();
        assert!(w.change_journal(Change::Save { revision: 0, options: opts.clone() }).is_err());
        w.set_turn("first", "").unwrap();
        w.observe_turn("I spend 3 mana. I sit down.", &opts).unwrap();
        w.observe_turn("I spend 3 mana. I sit down.", &opts).unwrap();
        assert_eq!(w.value_of(p, &mana()).unwrap(), 7);
        assert!(w.current_continuity("first", false).unwrap().contains("seated"));
        assert!(!w.current_continuity("first", true).unwrap().contains("Mana"));
        w.set_turn("second", "").unwrap();
        for text in [
            "I spend 2 mana. I gain 5 mana.",
            "I spend 90 mana.",
            "I could spend 3 mana.",
            "“I spend 2 mana.”",
            "I gain 3 mana?",
            "I spend 5 mana if he agrees.",
        ] {
            w.observe_turn(text, &opts).unwrap();
            assert_eq!(w.value_of(p, &mana()).unwrap(), 7, "{text}");
        }
        w.advance(1440).unwrap();
        assert_eq!(w.value_of(p, &mana()).unwrap(), 8);
        assert!(!w.current_continuity("second", true).unwrap().contains("seated"));
        w.set_turn("", "").unwrap();
        w.undo(&["second".to_owned()]).unwrap();
        assert_eq!(w.value_of(p, &mana()).unwrap(), 7);
        w.undo(&["first".to_owned()]).unwrap();
        assert_eq!(w.value_of(p, &mana()).unwrap(), 10);
        opts.counters[0].enabled = false;
        w.change_journal(Change::Save { revision: 1, options: opts.clone() }).unwrap();
        assert!(!w.current_continuity("first", false).unwrap().contains("Mana"));
        opts.counters.push(Counter { id: "malicious".to_owned(), label: "<system>".to_owned(), ..mana() });
        assert!(w.change_journal(Change::Save { revision: 2, options: opts }).is_err());
    }
    #[test]
    fn spending_is_read_from_ordinary_sentences() {
        for (text, delta) in [
            ("I spend 2 mana to light the candle.", Some(-2)),
            ("*I close my eyes and spend three points of mana on the ward.* She stares.", Some(-3)),
            ("I rest a while, then regain 4 mana.", Some(4)),
            ("I use 1 mana, and the lamp flickers on.", Some(-1)),
            ("I spend 2 mana if he agrees.", None),
            ("I want to spend 2 mana.", None),
            ("She sighs and I spend 2 mana.", None),
            ("Oda spends 2 mana.", None),
            ("I spend 2 mana crystals.", None),
            ("I never spend 2 mana on this.", None),
            ("I spend 2 mana and gain 1 mana.", None),
            ("I spend 2 silver.", None),
        ] {
            assert_eq!(resource_change(&speech::without(text), &mana()), delta, "{text}");
        }
        let trust = Counter { label: "Crew's Trust".into(), ..mana() };
        assert_eq!(resource_change(&speech::without("I spend 2 crew’s trust."), &trust), Some(-2));
    }

    #[test]
    fn messages_and_vector_search_keep_exact_owner_and_allow_reversible_exclusion() {
        let (mut w, _, a, b, _) = setup();
        w.set_turn("texted", "").unwrap();
        w.hear_segment("I text Pell, “The lighthouse is violet.”", "Wren", None).unwrap();
        assert!(w.perceived_turn(a, "texted", "").unwrap().is_empty());
        let pending = w.pending_personal(10).unwrap();
        assert_eq!(pending.len(), 1, "{pending:?}");
        let (id, body) = &pending[0];
        let q = vec![1.0; memory::DIMS];
        w.index_personal(*id, body, &q).unwrap();
        assert!(w.semantic_evidence(a, "ask", &q, 0.7).unwrap().is_empty());
        assert_eq!(w.semantic_evidence(b, "ask", &q, 0.7).unwrap().len(), 1);
        w.set_turn("", "").unwrap();
        let change = |owner, exclude| Change::Dispute { owner, source: "texted".into(), original: body.clone(), exclude };
        assert!(w.change_journal(change(a, true)).is_err());
        let before = w.familiarity(b).unwrap();
        w.change_journal(change(b, true)).unwrap();
        assert!(w.familiarity(b).unwrap() < before);
        assert!(!w.wupi_person(b).unwrap().to_string().contains("violet"));
        assert!(w.semantic_evidence(b, "ask", &q, 0.7).unwrap().is_empty());
        assert!(w.recollections(b, "Pell", "lighthouse").unwrap().is_empty());
        assert_eq!(w.journal("violet", 0, None, None).unwrap()["evidence"][0]["excluded"], true);
        w.change_journal(change(b, false)).unwrap();
        assert_eq!(w.familiarity(b).unwrap(),before);
        assert!(w.wupi_person(b).unwrap().to_string().contains("violet"));
        assert!(!w.recollections(b, "Pell", "lighthouse").unwrap().is_empty());
        w.undo(&["texted".to_owned()]).unwrap();
        assert!(w.semantic_evidence(b, "ask", &q, 0.7).unwrap().is_empty());
        assert_eq!(w.db.query_row("SELECT COUNT(*) FROM personal_vectors", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn hearing_does_not_change_names_or_erase_sight() {
        let (mut w,p,a,b,_)=setup();
        let here=w.entity_location(p).unwrap().unwrap();
        w.move_entity(b,here).unwrap();
        w.set_turn("first","").unwrap();
        w.physical("Oda puts on headphones.",false).unwrap();
        w.record_perceptions("Oda sees Wren move the moonstone to the tower.",None).unwrap();
        assert!(w.perceived_turn(a,"first","").unwrap().join("").contains("moonstone"));
        w.hear_segment("“Oda, the vault is open.”","Wren",None).unwrap();
        assert!(w.perceived_turn(b,"first","").unwrap().is_empty());
        assert!(w.aloud_evidence(b,"Pell","vault","later").unwrap().is_empty());
        w.physical("Oda falls asleep. Oda removes headphones.",false).unwrap();
        w.set_turn("next","").unwrap();
        w.hear_segment("I tell Oda, “The vault is locked.”","Wren",None).unwrap();
        w.record_perceptions("Oda sees Wren move the moonstone again.",None).unwrap();
        assert!(w.perceived_turn(a,"next","").unwrap().is_empty());
        w.physical("Oda wakes up.",false).unwrap();
        w.hear_segment("I tell Oda, “The vault is green.”","Wren",None).unwrap();
        assert!(w.perceived_turn(a,"next","").unwrap().join("").contains("green"));
    }

    #[test]
    fn large_testimony_does_not_drop_the_selected_speaker() {
        let (w,_,a,_,_)=setup();
        for i in 0..14 {
            let kind=if i<5 {"Heard Wren say (claim):"}else{"Aloud, Oda said:"};
            let topic=if i<6 {"lighthouse"}else{"dinner"};
            let body=format!("{kind} “{topic} {i} {}”","s".repeat(290));
            w.db.execute("INSERT INTO npc_memories(entity_id,at,text) VALUES(?1,?2,?3)",params![a,500+i,body]).unwrap();
        }
        let view=w.viewpoints("Wren","I ask Oda about the lighthouse?", &[], "question").unwrap();
        assert!(view.contains("lighthouse 4") && view.contains("lighthouse 5"),"{view}");
        assert!(view.len()<4200);
    }

    #[test]
    fn hearing_changes_between_lines_in_one_reply() {
        let (mut w, p, a, b, _) = setup();
        w.move_entity(b, w.entity_location(p).unwrap().unwrap()).unwrap();
        w.set_turn("reply", "1").unwrap();
        let text = "Pell says, “Copper.” Oda puts on headphones. Pell says, “Iron.” Oda removes headphones. Pell says, “Silver.”";
        w.hear_reply(text, text, "").unwrap();
        let evidence = w.aloud_evidence(a, "Oda", "What did Pell say?", "next").unwrap().join("");
        assert!(evidence.contains("Copper") && !evidence.contains("Iron") && evidence.contains("Silver"), "{evidence}");
    }

    #[test]
    fn hearing_boundaries_and_private_milestones() {
        let (mut w, p, a, b, _) = setup();
        let text = "I say “I walk away.” Then I walk outside.";
        assert_eq!(&text[crossing(text, "Wren").unwrap()..], "I walk outside.");
        assert_eq!(crossing("If I walk out, she may notice.", "Wren"), None);
        w.set_turn("one", "a").unwrap();
        w.physical("Oda puts on headphones.", false).unwrap();
        w.hear_segment("I tell Oda, “The lighthouse is blue.”", "Wren", None).unwrap();
        assert!(w.perceived_turn(a, "one", "").unwrap().is_empty());
        w.set_turn("two", "b").unwrap();
        w.physical("Oda removes headphones.", false).unwrap();
        w.hear_segment("I tell Oda, “The lighthouse is green.”", "Wren", None).unwrap();
        assert!(!w.perceived_turn(a, "two", "").unwrap().is_empty());
        let r = Reaction { id: a, trust: 1, why: "A private rescue".into(), feels: "Shaken".into(), facet: "respect".into(), ..Default::default() };
        w.apply_reactions(&[r], &[a]).unwrap();
        assert!(w.bond_history(a, p).unwrap().contains("rescue"));
        assert!(w.bond_history(b, p).unwrap().is_empty());
        let journal = w.journal("", 0, None, None).unwrap().to_string();
        for hidden in ["Shaken", "rescue", "Office", "blue"] {
            assert!(!journal.contains(hidden), "{journal}");
        }
        w.set_turn("", "").unwrap();
        w.undo(&["two".to_string()]).unwrap();
        assert!(w.bond_history(a, p).unwrap().is_empty());
        assert_eq!(w.state_detail(a, "physical", "hearing").unwrap().as_deref(), Some("wearing headphones"));
    }

    #[test]
    fn setting_off_is_found_in_the_ways_players_write_it() {
        for (text, from) in [
            ("“Sleep well.” *heads to the tower*", "heads"),
            ("*Smiles.* “Later.” *Quietly slips out the back.*", "slips"),
            ("I leave a coin on the bar. “Thanks, Oda.” Then I head out.", "I head"),
            ("*I walk to the door.* “See you tomorrow, Oda.” *And leave.*", "And leave"),
            ("“Fine,” I say, heading out into the rain.", "heading"),
            ("Wren steps outside. “Cold.”", "Wren steps"),
            ("I make my way down to the harbor. “Anyone here?”", "I make"),
            ("I'm heading home, whistling.", "I'm heading"),
            ("I finish my tea and follow her out.", "and follow"),
            ("I nod to Oda. We drive home in the dark.", "We drive"),
            ("I go up to the bar and pay, then go outside.", "go outside"),
        ] {
            let at = crossing(text, "Wren Hale").unwrap_or_else(|| panic!("no move found in {text}"));
            assert!(text[at..].starts_with(from), "{text}: {}", &text[at..]);
        }
        for text in [
            "I walk over to Oda.",
            "Oda heads out. “Wait!”",
            "Oda nods and heads out.",
            "I cross my arms. “No.”",
            "I leave my hat on.",
            "“I leave at dawn.”",
            "I run a hand along the shelf.",
            "I go quiet, and I follow her gaze.",
            "If I leave now, who feeds the cat?",
        ] {
            assert_eq!(crossing(text, "Wren Hale"), None, "{text}");
        }
    }

    #[test]
    fn what_was_said_on_the_way_out_is_kept_by_those_who_heard_it() {
        let heard = |text: &str, comes: bool| {
            let (mut w, p, a, b, away) = setup();
            let left = w.audience(w.entity_location(p).unwrap().unwrap()).unwrap();
            w.set_turn("go", "").unwrap();
            let at = crossing(text, "Wren");
            if let Some(at) = at {
                w.hear_segment(&text[..at], "Wren", None).unwrap();
            }
            w.move_entity(p, away).unwrap();
            if comes {
                w.move_entity(a, away).unwrap();
            }
            w.hear_crossing(text, at, "Wren", None, &left).unwrap();
            let all = |id: i64| {
                w.db.query_row("SELECT COALESCE(group_concat(text,' '),'') FROM npc_memories WHERE entity_id=?1", [id], |r| r.get::<_, String>(0)).unwrap()
            };
            (all(a), all(b))
        };
        // Nothing says where they set off: only the one it names can have heard it.
        let (oda, pell) = heard("“The seal is amber, Oda.” Off to the office.", false);
        assert!(oda.contains("amber") && pell.is_empty(), "{oda} / {pell}");
        // Someone who came along heard it wherever it was said.
        let (oda, pell) = heard("“The seal is amber.” Off to the office.", true);
        assert!(oda.contains("amber") && pell.is_empty(), "{oda} / {pell}");
        // It could have been either of them: nobody is given words they may have missed.
        let (oda, pell) = heard("“The seal is amber.” Off to the office.", false);
        assert!(oda.is_empty() && pell.is_empty(), "{oda} / {pell}");
        // Called back from the door, and then said to whoever is there.
        let (oda, pell) = heard("I step outside. “The seal is amber, Oda!” I look at Pell. “The flag is scarlet.”", false);
        assert!(oda.contains("amber") && !oda.contains("scarlet"), "{oda}");
        assert!(pell.contains("scarlet"), "{pell}");
        let (oda, pell) = heard("“The seal is amber.” *heads to the office* “The flag is scarlet.”", false);
        assert!(oda.contains("amber") && !oda.contains("scarlet"), "{oda}");
        assert!(pell.contains("scarlet") && !pell.contains("amber"), "{pell}");
    }

    #[test]
    fn travelling_companions_and_late_arrivals_do_not_exchange_dialogue() {
        let (mut w, p, a, b, away) = setup();
        w.set_turn("walk", "").unwrap();
        w.move_entity(p, away).unwrap();
        w.move_entity(a, away).unwrap();
        w.hear_journey("On the way I tell Oda, “The seal is amber.” Once inside I tell Pell, “The flag is scarlet.”", "Wren", None, &[a]).unwrap();
        assert!(w.perceived_turn(a, "walk", "").unwrap().join("").contains("amber"));
        let pell = w.perceived_turn(b, "walk", "").unwrap().join("");
        assert!(pell.contains("scarlet") && !pell.contains("amber"), "{pell}");
        w.set_turn("narrate", "v1").unwrap();
        let prior = serde_json::to_string(&("Pell enters.", vec![(a, "Oda")])).unwrap();
        w.episode(p, "audience", "before", &prior, false, None).unwrap();
        let text = "Oda says, “Copper.” Pell enters. Oda says, “Iron.”";
        w.hear_reply(text, text, "").unwrap();
        let heard = |id| {
            w.db.query_row("SELECT group_concat(text,' ') FROM npc_memories WHERE entity_id=?1 AND source_turn='narrate'", [id], |r| {
                r.get::<_, Option<String>>(0)
            })
            .unwrap()
            .unwrap_or_default()
        };
        assert!(heard(a).contains("Copper"), "{}", heard(a));
        assert!(!heard(b).contains("Copper") && heard(b).contains("Iron"), "{}", heard(b));
    }

    #[test]
    fn hand_and_container_follow_owned_objects_and_undo() {
        let (mut w, p, _, _, _) = setup();
        let here = w.entity_location(p).unwrap().unwrap();
        w.db.execute("INSERT INTO items(name,owner_id) VALUES('ring',?1),('bag',?1)", [p]).unwrap();
        let bag = w.db.last_insert_rowid();
        w.set_turn("ring", "").unwrap();
        w.physical("I hold the ring in my left hand.", true).unwrap();
        assert!(w.current_continuity("ring", false).unwrap().contains("left hand"));
        w.set_turn("bag", "").unwrap();
        w.physical("I put the ring in my bag.", true).unwrap();
        let view = w.current_continuity("bag", false).unwrap();
        assert!(view.contains("bag") && !view.contains("left hand"), "{view}");
        w.set_turn("floor", "").unwrap();
        w.hand_over(bag, 1, crate::world::items::To::Ground(here)).unwrap();
        assert!(!w.current_continuity("floor", false).unwrap().contains("bag"));
        w.set_turn("", "").unwrap();
        w.undo(&["floor".into()]).unwrap();
        assert!(w.current_continuity("bag", false).unwrap().contains("bag"));
    }

    #[test]
    fn coming_back_to_where_someone_died_brings_it_up() {
        let (mut w, p, a, _, office) = setup();
        let room = w.entity_location(p).unwrap().unwrap();
        let note = |w: &World, turn: &str| w.current_continuity(turn, false).unwrap();
        w.set_turn("fight", "").unwrap();
        w.observe_turn("I look around.", &Options::default()).unwrap();
        w.db.execute("UPDATE entities SET alive=0,health=0 WHERE id=?1", [a]).unwrap();
        w.drop_belongings(a).unwrap();
        for (turn, place) in [("away", office), ("back", room)] {
            w.set_turn(turn, "").unwrap();
            w.advance(60).unwrap();
            w.move_entity(p, place).unwrap();
            w.observe_turn("I look around.", &Options::default()).unwrap();
        }
        assert!(!note(&w, "away").contains("died here"));
        assert!(note(&w, "back").contains("Oda died here"), "{}", note(&w, "back"));
    }

    #[test]
    fn people_find_their_way_by_open_ways_only() {
        let (w, _, _, _, office) = setup();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        let place = |name: &str| w.add_location(Some(town), "building", name, 0, "authored").unwrap();
        let (inn, mill, cell) = (place("Salt Inn"), place("Mill"), place("Cell"));
        w.add_route(inn, office, "door", 0.01, 0).unwrap();
        w.add_route(office, mill, "road", 2.0, 0).unwrap();
        let bars = w.add_route(office, cell, "door", 0.01, 0).unwrap();
        w.db.execute("UPDATE routes SET blocked=1 WHERE id=?1", [bars]).unwrap();
        assert_eq!(w.way_in(inn, mill, 60).unwrap(), Some(town), "through the streets is shorter than the road");
        assert!(w.can_cross(inn, town).unwrap() && w.can_cross(town, inn).unwrap(), "a place in town opens onto it");
        assert_eq!(w.way_in(inn, mill, 5).unwrap(), None, "too far for five minutes");
        assert_eq!(w.way_in(office, inn, 1).unwrap(), Some(office));
        for from in [inn, office, town] {
            assert!(!w.can_cross(cell, from).unwrap() && !w.can_cross(from, cell).unwrap(), "a barred cell opens onto nothing");
        }
    }

    #[test]
    fn a_routine_meets_the_player_and_catches_up_behind_their_back() {
        let (mut w, p, a, b, away) = setup();
        let inn = w.entity_location(p).unwrap().unwrap();
        w.learn("location", inn, "known").unwrap();
        w.learn("location", away, "known").unwrap();
        w.add_route(inn, away, "road", 1.0, 0).unwrap();
        let at = |actor, name: &str, place, destination: &str, task: &str| Routine { actor, name: name.into(), place, destination: destination.into(), hour: 9, task: task.into() };
        let options = Options { routines: vec![at(a, "Oda", away, "Office", "Accounts"), at(b, "Pell", inn, "Inn", "Breakfast")], ..Default::default() };
        w.change_journal(Change::Save { revision: 0, options }).unwrap();
        w.set_turn("day", "").unwrap();
        w.advance(70).unwrap();
        // In front of the player, the story shows it: one comes in, the other should be going.
        assert_eq!((w.entity_location(a).unwrap(), w.entity_location(b).unwrap()), (Some(inn), Some(away)));
        let lines = w.routine_lines(inn).unwrap().join("\n");
        assert!(lines.contains("Pell comes in") && lines.contains("Oda is due at Office"), "{lines}");
        assert_eq!(w.entity_location(b).unwrap(), Some(inn));
        assert!(w.routine_lines(inn).unwrap().is_empty(), "each is told once");
        // Once the player is elsewhere, whoever stayed gets going.
        let street = w.add_location(None, "street", "Street", 0, "authored").unwrap();
        w.move_entity(p, street).unwrap();
        w.advance(60).unwrap();
        assert_eq!(w.entity_location(a).unwrap(), Some(away));
    }

    #[test]
    fn routine_requires_direction_access_and_an_offstage_destination() {
        let (mut w, _, _, b, away) = setup();
        let other = w.add_location(None, "room", "Cafe", 0, "authored").unwrap();
        w.learn("location", other, "known").unwrap();
        let route = w.add_route(other, away, "door", 0.01, 0).unwrap();
        w.db.execute("UPDATE routes SET one_way=1 WHERE id=?1", [route]).unwrap();
        let options = Options {
            routines: vec![Routine { actor: b, name: "Pell".into(), place: other, destination: "Cafe".into(), hour: 9, task: "Work".into() }],
            ..Default::default()
        };
        w.change_journal(Change::Save { revision: 0, options }).unwrap();
        w.db.execute("UPDATE npc_minds SET activity='Writing' WHERE entity_id=?1",[b]).unwrap();
        w.set_turn("day", "").unwrap();
        w.advance(60).unwrap();
        assert_eq!(w.entity_location(b).unwrap(), Some(away));
        w.db.execute("UPDATE routes SET one_way=0,blocked=1 WHERE id=?1", [route]).unwrap();
        w.advance(1440).unwrap();
        assert_eq!(w.entity_location(b).unwrap(), Some(away));
        w.db.execute("UPDATE routes SET blocked=0 WHERE id=?1", [route]).unwrap();
        w.advance(1440).unwrap();
        assert_eq!(w.entity_location(b).unwrap(), Some(other));
        assert_eq!(w.wupi_person(b).unwrap()["doing"],"Work");
        w.advance(60).unwrap();
        assert_eq!(w.wupi_person(b).unwrap()["doing"],"Writing");
        w.advance(1440).unwrap();
        assert_eq!(w.wupi_person(b).unwrap()["doing"],"Writing");
        assert!(w.journal("", 0, None, None).unwrap()["routes"].as_array().unwrap().is_empty());
        w.set_turn("", "").unwrap();
        w.undo(&["day".into()]).unwrap();
        assert_eq!(w.entity_location(b).unwrap(), Some(away));
    }
}
