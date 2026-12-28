//! Reconcile an already completed change of scene in the player's own
//! narration. Plans, quoted directions and contested travel still go through
//! the referee. A temporary travel companion does not join the party.
use super::{Result, World, err, fog::KNOWN, resolve::{Scene, Kind}, speech, words};
use rusqlite::{OptionalExtension, params};
use regex::Regex;
use std::sync::LazyLock;

pub(crate) fn finished_meal(text: &str) -> bool {
    static MEAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?im)(?:^|[.!?]\s+)\s*(?:(?:then|finally|afterwards) )?(?:i|we) (?:both )?(?:finish(?:ed)? (?:eating|(?:the|our|my) (?:food|meal|breakfast|lunch|dinner))|ate (?:the|our|my) (?:food|meal|breakfast|lunch|dinner))\s*(?:$|[.!]|as\b|and\b)"
    ).unwrap());
    MEAL.is_match(&speech::without(text))
}

/// The player's words that say something happened. A sentence that plans, denies, wonders or
/// remembers says nothing about where anyone is, but the ones around it still do: "We made it to
/// the car. We couldn't keep our hands to ourselves."
fn done(text: &str) -> String {
    static LONG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bnot (?:(?:too|very|so|that|much) )*(?:long|far|late|later|soon)\b").unwrap());
    let deed = speech::without(text).to_lowercase().replace('’', "'");
    deed.split_inclusive(['.', '!', '?', ';', '\n'])
        .map(|s| {
            // "…, not saying a word" only says how.
            let s = LONG.replace_all(s, "shortly").into_owned();
            s.split(", not ").next().unwrap_or("").to_string()
        })
        .filter(|s| !s.contains('?') && !s.contains("n't") && !words::any(s, &["if", "pretend", "imagine", "wish", "unless", "would", "could", "should", "dream", "never", "not", "remember", "recall",
            "yesterday", "tomorrow", "might", "hope", "before we", "before i", "want", "plan", "try", "tries", "tried", "about to", "going to", "gonna", "almost", "nearly", "wonder", "until", "without", "used to"]))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the player just got into a car, and does nothing with it yet that takes them away: a
/// drive somewhere is a journey, and the engine's to run.
fn into_car(deed: &str) -> bool {
    static CAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!(
        r"\b(?:we|i) (?P<first>[^.!?;\n]{1,60}? (?:and|then) )?(?:(?:both|all|eventually|finally|then|quickly|slowly|just|soon) )*",
        r"(?:ma(?:d|k)e it (?:in)?to|made it back to|g[eo]t (?:back )?in(?:to)?|climb(?:ed)? (?:back )?in(?:to)?|hop(?:ped)? in(?:to)?|slid(?:e)? in(?:to)?|jump(?:ed)? in(?:to)?|settled? in(?:to)?|sit in|sat in|are in|am in|were in|was in|are inside|am inside) ",
        r"(?:my|our|the|her|his|their) (?:car|truck|van|suv|jeep|taxi|cab)\b(?P<after>[^.!?;\n]*)"
    )).unwrap());
    CAR.captures_iter(deed).any(|c| {
        let first = c.name("first").map_or("", |m| m.as_str());
        let after = c.name("after").map_or("", |m| m.as_str());
        let rest = &deed[c.get(0).map_or(0, |m| m.end() - after.len())..];
        // "I watch her stop and get in the car" is about her.
        !words::any(first, &["she", "he", "they", "her", "him", "them", "you", "who"])
            && !["park", "lot", "door", "wash", "key", "keys", "dealer", "dealership", "show", "rental", "trunk", "boot", "window", "factory", "chase", "crash", "accident", "business", "industry", "trade"].contains(&after.trim_start().split(|c: char| !c.is_alphanumeric()).next().unwrap_or(""))
            && !words::any(after, &["beside", "outside", "parked next to", "locked out", "locked"])
            && !words::any(deed, &["door is locked", "car is locked"])
            && !words::any(rest, &["drive to", "drove to", "driving to", "drive home", "drove home", "drive back", "drove back", "drive off", "drove off", "drive away", "drove away", "drive us", "drove us", "head to", "headed to", "head for", "headed for"])
    })
}

pub(crate) fn interior(text: &str, recent: &str, here: &str) -> Option<&'static str> {
    if speech::is_ooc(text) {
        return None;
    }
    let deed = done(text);
    let driving = words::any(here, &["car", "vehicle"]);
    if !driving && into_car(&deed) {
        return Some("Car interior");
    }
    if driving && words::any(&deed, &["drive ends", "drive ended", "drive is over", "we arrive", "we arrived", "we get home", "we got home", "we pull up", "we pulled up", "we pull into", "we pulled into"])
        && (words::any(&deed, &["my house", "my home", "my place", "my apartment", "our house", "our home", "arrive home", "arrived home", "get home", "got home"])
            || (words::any(&deed, &["house", "home", "apartment", "cabin", "cottage"]) && words::affirms(recent, &["drive home", "driving home", "drove home", "coming home", "take her home", "take him home"]))) {
        return Some("Outside home");
    }
    if here == "Outside home" && !words::any(&deed, &["garage", "shed", "car", "vehicle", "barn"]) &&
        words::any(&deed, &["we enter the house", "we enter my home", "we enter the home", "we go inside", "we went inside", "door shut behind us", "door shuts behind us", "door closes behind us", "door closed behind us", "we step inside", "i go inside", "i step inside", "i carry her inside", "i carry him inside"]) {
        return Some("Home interior");
    }
    None
}

/// Whether the story has been in a restaurant while the world still has the player somewhere else
/// (saves from before the engine followed a scene). `recent` is the last stretch of the story,
/// and `place` everything the world says about where they are.
pub(crate) fn eating_out(text: &str, recent: &str, place: &str) -> bool {
    const ROOM: [&str; 6] = ["restaurant", "diner", "bistro", "dining room", "dining area", "steakhouse"];
    const STAFF: [&str; 4] = ["waiter", "waitress", "menu", "booth"];
    if speech::is_ooc(text) || !words::any(recent, &ROOM) || !words::any(recent, &STAFF)
        // Somewhere people eat, or a place the story names as where they are: nothing to repair.
        || words::any(place, &ROOM) || words::any(place, &STAFF)
        || words::any(place, &["tavern", "inn", "pub", "bar", "cafe", "café", "canteen", "cafeteria", "cantina", "kitchen", "home", "house", "hotel", "food", "meal", "eatery", "grill", "table", "car", "vehicle"]) {
        return false;
    }
    let name = place.lines().next().unwrap_or("").trim();
    if !name.is_empty() && words::any(recent, &[name]) {
        return false;
    }
    // Already on the way out.
    let deed = done(text);
    if words::any(&format!("{recent}\n{deed}"), &["leave the restaurant", "left the restaurant", "leaving the restaurant", "leave the diner", "left the diner", "out of the restaurant", "outside the restaurant", "we leave", "we left", "sidewalk"]) {
        return false;
    }
    words::any(&deed, &["we eat", "we ate", "we are eating", "i eat", "our meal", "her meal", "his meal", "my meal", "our food", "her food", "his food", "my food", "my plate", "finish the food", "finished the food", "food is brought", "food arrives", "food comes", "the waiter", "the waitress", "the checkbook", "the menu"])
}

// An explicit, completed indoor arrival can disambiguate a move that the
// interpreter attached to a familiar exit instead. Do not infer a trip from
// a destination mentioned in speech, an intended trip or a room's door.
pub(crate) fn completed_room(text: &str) -> Option<String> {
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?m)(?:^|[.!?;]\s*|\n)\s*(?:then )?(?:i|we) (?:finally |both )?",
        r"(?:(?:enter(?:ed)?|step(?:ped)? into|walk(?:ed)? into) (?:the |a )?(?<room>(?:[\pL-]+ ){0,3}(?:elevator|lift|lab|laboratory|room|chamber|office|hallway|corridor))",
        r"|reach(?:ed)? (?:the )?(?<lift>elevator|lift) (?:as |and )(?:[^.!?;\n]{0,64} )?step(?:ped)? in)",
        r"(?:[.!;,\n]| as | where | and (?:i|we) |$)"
    )).unwrap()
    });
    if speech::is_ooc(text) {
        return None;
    }
    let deed = done(text);
    let cap = ENTRY.captures_iter(&deed).last()?;
    let room = cap.name("room").or_else(|| cap.name("lift"))?.as_str();
    if room.split_whitespace().any(|w| matches!(w, "and" | "or" | "to" | "from" | "a" | "the" | "into" | "past" | "through" | "of")) {
        return None;
    }
    let tail = &deed[cap.get(0)?.end()..];
    if words::any(tail, &["leave", "left", "head to", "go to", "step out", "get out", "walk out", "exit", "turn back"]) {
        return None;
    }
    Some(capitalized(room.split_whitespace()))
}

/// A room as somebody says it: what sets it apart ("mineral"), and what kind of room it is.
/// "Her", "the next" or "the dark" room is only a room.
fn room_words(name: &str) -> (Vec<String>, String) {
    const VAGUE: &[&str] = &[
        "my", "our", "your", "her", "his", "their", "its", "this", "that", "next", "other", "another", "same", "last", "first", "second", "third", "nearest", "opposite", "adjoining", "adjacent", "whole", "entire",
        "small", "little", "tiny", "big", "large", "huge", "vast", "long", "narrow", "wide", "dark", "dim", "darkened", "bright", "lit", "empty", "quiet", "silent", "cold", "warm", "cool", "hot", "old", "new",
        "dusty", "clean", "sterile", "open", "strange", "familiar", "the", "a", "an",
    ];
    let mut words: Vec<String> = super::build::simplify(name).split_whitespace().map(String::from).collect();
    let kind = words.pop().unwrap_or_default();
    words.retain(|w| !VAGUE.contains(&w.as_str()) && !w.ends_with("ly"));
    (words, kind)
}

/// Whether `place` can be the room the player means by `room`: "the hallway" is the Main
/// Corridor when that's where the way leads, "the mineral lab" is Mineral Laboratory B.
pub(crate) fn may_mean(room: &str, place: &str) -> bool {
    let (apart, kind) = room_words(room);
    let place = super::build::simplify(place);
    let has = |list: &[&str]| place.split(' ').any(|w| list.contains(&w));
    let fits = match kind.as_str() {
        "room" => true,
        "chamber" => has(&["chamber", "chambers", "room"]),
        "hallway" | "corridor" => has(&["hallway", "corridor", "hall", "passage", "passageway", "walkway"]),
        "lab" | "laboratory" => has(&["lab", "labs", "laboratory", "laboratories"]),
        "elevator" | "lift" => has(&["elevator", "elevators", "lift", "lifts"]),
        k => has(&[k]),
    };
    fits && apart.iter().all(|w| place.split(' ').any(|p| p == w || p.strip_suffix('s') == Some(w)))
}

pub(crate) fn respect_arrival(intent: &mut super::resolve::Intent, scene: &Scene) {
    if scene.in_combat
        || scene.speech_only
        || intent.ooc
        || intent.goes != "leaves"
        || (!intent.actions.iter().any(|a| a.kind == "move") && intent.travel.is_none())
    {
        return;
    }
    let Some(name) = completed_room(&intent.words) else { return };
    if scene.here.as_ref().is_some_and(|(_, here)| may_mean(&name, here)) {
        return;
    }
    // The interpreter saw the ways out and the places known here. Where it read them to a place
    // the player's words fit, it's that place, by its own name.
    let known = |id: Option<i64>| id.and_then(|t| scene.thing(t)).filter(|x| matches!(x.kind, Kind::Exit | Kind::Place)).is_some_and(|x| may_mean(&name, &x.name));
    if intent.actions.iter().any(|a| a.kind == "move" && known(a.target))
        || intent.travel.as_ref().is_some_and(|t| known(t.to) || t.to.is_none() && may_mean(&name, &t.to_name))
    {
        return;
    }
    let mut fits = scene.things.iter().filter(|x| matches!(x.kind, Kind::Exit | Kind::Place) && may_mean(&name, &x.name));
    let (apart, kind) = room_words(&name);
    let to = match (fits.next(), fits.next()) {
        // Anything is "the room".
        _ if apart.is_empty() && kind == "room" => return,
        (Some(one), None) => Some(one.local),
        // Two could be meant, or it's a bare "the hallway" that nothing here is: the
        // interpreter's reading stands. A lift is the one room a building has without saying.
        (Some(_), Some(_)) => return,
        (None, _) if apart.is_empty() && !matches!(kind.as_str(), "elevator" | "lift") => return,
        (None, _) => None,
    };
    // Only what sets the room apart goes into the name of a new one: "the dark mineral room".
    let name = capitalized(apart.iter().map(String::as_str).chain([kind.as_str()]));
    // Keep real intermediate steps when explicitly named. A guessed exit
    // out of a lift is not a second, unrelated destination.
    let deed = speech::without(&intent.words);
    intent.actions.retain(|a| {
        a.kind != "move" || a.target.and_then(|t| scene.thing(t)).is_some_and(|x| x.kind == Kind::Exit && words::mentions(&deed, &x.name))
    });
    intent.travel = Some(super::resolve::Travel { to, to_name: name, method: "walk".into(), place: None });
}

fn capitalized<'a>(words: impl Iterator<Item = &'a str>) -> String {
    words
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Scene {
    pub(crate) fn accompanying(&self, text: &str, focus: Option<&str>) -> Vec<i64> {
        // Someone who stays is said to, or isn't the one going: "without her", "she doesn't come".
        // "Not too long later" and "we couldn't keep our hands off each other" say neither.
        static STAYS: LazyLock<Regex> = LazyLock::new(|| Regex::new(
            r" (?:(?:not|never|refuses to|[a-z]+n't) (?:\w+ )?(?:come|comes|coming|follow|follows|following|join|joins|joining|leave|leaving|go|going|with)|without (?:her|him|them|\w+ing (?:her|him|them))|(?:leave|leaves|leaving|left) (?:her|him|them)|(?:she|he|they) (?:stays?|stayed|waits?|waited|remains?|remained)) "
        ).unwrap());
        let deed = words::normalize(&speech::without(text));
        if words::any(&deed, &["alone", "stay behind", "stays behind", "wait here", "leave behind", "stayed behind", "left behind", "instead"]) || STAYS.is_match(&deed)
            || self.things.iter().filter(|t| t.kind == Kind::Person).any(|t| [format!("without {}", t.name), format!("leave {}", t.name), format!("left {}", t.name), format!("{} stays", t.name)].iter().any(|s| words::any(&deed, &[s]))) {
            return Vec::new();
        }
        let people: Vec<_> = self.things.iter().filter(|t| t.kind == Kind::Person).collect();
        let mut ids = Vec::new();
        for t in &people {
            let name = words::normalize(&t.name);
            let n = name.trim();
            if people.iter().filter(|p| p.name.eq_ignore_ascii_case(&t.name)).count() != 1 { continue; }
            let traveling_together = deed.contains(&format!(" with {n} ")) &&
                !["talk", "speak", "argue", "dance", "chat", "eat", "stay", "disagree", "meet"].iter().any(|v| deed.contains(&format!(" {v} with {n} ")));
            if traveling_together || [format!(" {n} and i "), format!(" i and {n} "), format!(" {n} follows me "),
                format!(" {n} comes with me "), format!(" {n} joins me ")].iter().any(|s| deed.contains(s)) {
                ids.push(t.id);
            }
        }
        if ids.is_empty() && (deed.contains(" we ") || deed.contains(" behind us ") ||
            (self.here.as_ref().is_some_and(|(_, h)| h == "Car interior") &&
                words::any(&deed, &["help her out", "help him out", "help them out", "helping", "carry her", "carry him"]))) {
            let mut candidates = people.iter().filter(|t| focus.is_some_and(|f| t.name.eq_ignore_ascii_case(f)));
            if let Some(person) = candidates.next() && candidates.next().is_none()
                && !words::any(&deed, &["we discuss", "we talk", "we spoke", "we agree", "we plan"])
                && !people.iter().any(|p| p.id != person.id && words::any(&deed, &[&p.name])) {
                ids.push(person.id);
            }
        }
        ids
    }
}

impl World {
    pub(crate) fn follow_scene(&self, from: i64, to: i64, companions: &[i64]) -> Result<()> {
        for &id in companions {
            // An explicit party order to wait or take an errand takes precedence.
            self.db.execute("UPDATE entities SET location_id=?1 WHERE id=?2 AND location_id=?3
                AND kind='npc' AND alive=1 AND health>5 AND NOT EXISTS
                (SELECT 1 FROM party WHERE entity_id=?2 AND status<>'with')", params![to,id,from]).map_err(err)?;
        }
        Ok(())
    }

    pub(crate) fn enter_interior(&self, player: i64, from: i64, name: &str, companions: &[i64]) -> Result<()> {
        let tx = self.tx()?;
        if self.entity_location(player)? != Some(from) { return Err("The scene changed during travel".into()); }
        // Arrival moves a generated vehicle's parking spot. Do not turn
        // the old and new stops into two ends of a permanent door.
        let arrived = name == "Outside home";
        let parent = (!arrived).then_some(from);
        let known = self.db.query_row("SELECT id FROM locations WHERE parent_id IS ?1 AND origin='scene' AND name=?2 ORDER BY id LIMIT 1",
            params![parent,name], |r| r.get::<_,i64>(0)).optional().map_err(err)?;
        let dest = match known {
            Some(id) => id,
            None => self.add_location(parent, if arrived { "landmark" } else { "room" }, name, 0, "scene")?,
        };
        let car = arrived && self.db.query_row("SELECT origin='scene' AND name='Car interior' FROM locations WHERE id=?1",
            [from], |row| row.get::<_,bool>(0)).map_err(err)?;
        if car {
            self.db.execute("UPDATE routes SET blocked=1 WHERE terrain='door' AND blocked=0 AND
                ((a=?1 AND b<>?2) OR (b=?1 AND a<>?2))", params![from,dest]).map_err(err)?;
            self.db.execute("UPDATE locations SET parent_id=?1 WHERE id=?2", params![dest,from]).map_err(err)?;
        }
        if !arrived || car {
            let path = self.add_route(from, dest, "door", 0.01, 0)?;
            self.learn("route", path, KNOWN)?;
        }
        self.move_entity(player, dest)?;
        self.bring_party(player)?;
        self.follow_scene(from, dest, companions)?;
        self.enter(&mut super::referee::Referee::new(), dest, self.eye(player)?, false)?;
        tx.commit().map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_guessed_exit_cannot_replace_the_room_the_player_entered() {
        let w = World::in_memory().unwrap();
        w.ensure_player("Wren", "Elevator").unwrap();
        let scene = w.scene().unwrap();
        let mut intent: super::super::resolve::Intent = serde_json::from_value(serde_json::json!({
            "goes":"leaves", "actions":[{"kind":"move","target_name":"unrelated lobby"}]
        }))
        .unwrap();
        intent.words = "We enter the mineral room as I put the bag down.".into();
        respect_arrival(&mut intent, &scene);
        intent.normalize(&scene);
        assert!(intent.actions.iter().all(|a| a.kind != "move"));
        assert_eq!(intent.travel.unwrap().to_name, "Mineral Room");
    }

    #[test]
    fn a_place_the_players_words_fit_keeps_its_own_name() {
        use super::super::resolve::{Intent, Thing, Travel};
        let w = World::in_memory().unwrap();
        w.ensure_player("Wren", "Loading Dock").unwrap();
        let mut scene = w.scene().unwrap();
        let next = scene.things.iter().map(|t| t.local).max().unwrap_or(0) + 1;
        let thing = |n: i64, kind, name: &str| Thing { local: next + n, kind, id: 70 + n, name: name.into(), attitude: String::new(), qty: 1, equipped: false, far: false, owner: None };
        scene.things.extend([thing(0, Kind::Exit, "Director's Office"), thing(1, Kind::Exit, "Main Corridor"), thing(2, Kind::Place, "Mineral Laboratory B")]);
        // What was typed, what the interpreter picked, and where it has to lead.
        for (words, pick, to) in [
            ("I step into the hallway.", 1, "Main Corridor"),
            ("I step into the office and shut the door.", 0, "Director's Office"),
            ("We walk into the lab.", 2, "Mineral Laboratory B"),
            ("We enter the mineral room as rain falls.", 2, "Mineral Laboratory B"),
            ("I step into the room.", 0, "Director's Office"),
            ("I walk into her room.", 1, "Main Corridor"),
            // Picked wrongly, while the place the words name is right there.
            ("We enter the mineral room as rain falls.", 1, "Mineral Laboratory B"),
            ("I step into the hallway.", 0, "Main Corridor"),
            // Named apart from everything known: somewhere new.
            ("We enter the cryo lab.", 1, "Cryo Lab"),
            ("I enter the dark cryo chamber.", 0, "Cryo Chamber"),
            ("I step into the elevator.", 1, "Elevator"),
        ] {
            let mut i = Intent { goes: "leaves".into(), words: words.into(), ..Default::default() };
            if pick == 2 {
                i.travel = Some(Travel { to: Some(next + 2), to_name: String::new(), method: "walk".into(), place: None });
            } else {
                i.actions = serde_json::from_value(serde_json::json!([{"kind": "move", "target": next + pick}])).unwrap();
            }
            respect_arrival(&mut i, &scene);
            i.normalize(&scene);
            let mut ends: Vec<String> = i.actions.iter().filter(|a| a.kind == "move").filter_map(|a| a.target.and_then(|t| scene.thing(t))).map(|x| x.name.clone()).collect();
            ends.extend(i.travel.iter().map(|t| t.to_name.clone()));
            assert_eq!(ends, [to], "{words}");
        }
        assert!(!may_mean("Mineral Lab", "Mineral Baths") && !may_mean("Cryo Room", "Mineral Laboratory B") && may_mean("Corridor", "the East Hallway"));
    }

    #[test]
    fn an_arrival_needs_an_actual_destination() {
        assert_eq!(completed_room("We reach the next floor. We enter the mineral room as I put down my bag.").as_deref(), Some("Mineral Room"));
        assert_eq!(completed_room("We reach the elevator as I ring the bell and step in.").as_deref(), Some("Elevator"));
        for s in [
            "I want to enter the lab.",
            "If we enter the room, run.",
            "“We enter the lab.”",
            "I enter the lab code.",
            "We reach the elevator and wait.",
            "I enter the lab. I leave again.",
            "I enter the room number.",
        ] {
            assert_eq!(completed_room(s), None, "{s}");
        }
    }

    #[test]
    fn narration_and_plans_do_not_count_as_completed_actions() {
        assert!(finished_meal("Time skip 10 mins\nWe finish the food as she remembers."));
        for s in ["“We finish the meal.”", "If we finish the food", "We finish the food tomorrow.", "I didn't finish eating."] {
            assert!(!finished_meal(s), "{s}");
        }
        for s in ["“We made it to my car.”", "I wonder if we made it to my car", "We plan to get in the car."] {
            assert_eq!(interior(s, "", "Inn"), None);
        }
        assert_eq!(interior("We eventually made it to the car.", "", "Inn"), Some("Car interior"));
        assert_eq!(interior("The drive ends at a small house.", "We drive home.", "Car interior"), Some("Outside home"));
        assert_eq!(interior("The door shut behind us.", "", "Outside home"), Some("Home interior"));
    }

    /// Whole turns, shaped the way players write them (friend's logs, Dec 2026).
    const CAR: &str = "15 minutes later\n\nAfter paying for the soup we finally made it to the car. While walking there we found it hard to not talk over each other the whole way. Laughing so loud together in the lot before Oda ran out of breath";
    const ARRIVE: &str = "The drive ends not too long later with us going a little off the road by the edge of the hills. A small old looking stone house thats near a mill pond. The night watch only just comes out this far. I get out and open the other door helping the sleepy smith out\n“You have worked so much today do you need a hand”";
    const HOME: &str = "Opening the door she sees a warm tidy hall. The door shut behind us I go to put the kettle on my stove.";

    #[test]
    fn a_whole_turn_moves_the_scene_whatever_else_it_says() {
        assert_eq!(interior(CAR, "", "Checkpoint Desk"), Some("Car interior"));
        assert_eq!(interior("As we drive home she quickly turns the radio to the harbor news.", "", "Car interior"), None);
        assert_eq!(interior(ARRIVE, "She laughs.\nAs we drive home she quickly turns the radio.", "Car interior"), Some("Outside home"));
        assert_eq!(interior(HOME, "", "Outside home"), Some("Home interior"));
        for s in ["I get in the car.", "I grab my coat and get in the car.", "We got into the car and I start the engine, not saying a word.", "I climb into my truck.", "We hop in the taxi."] {
            assert_eq!(interior(s, "", "Inn"), Some("Car interior"), "{s}");
        }
        for s in ["I got in my car and drove to work.", "We get in the car. We drive to the docks.", "I watch her stop and get in the car.", "She gets in the car.", "I want to get in the car.", "We're about to get in the car.",
            "We made it to the car park.", "I got in the car door's way.", "I couldn't get in the car.", "We made it to the car but it's locked.", "I wait until we get in the car.", "I told her we are in the car business."] {
            assert_eq!(interior(s, "", "Office"), None, "{s}");
        }
    }

    #[test]
    fn a_restaurant_is_only_repaired_while_the_player_is_still_eating_in_it() {
        let recent = "The restaurant buzzes around you. The waiter sets down the plates.";
        for s in ["We eat as I watch her finish her food.", "The food is brought out on two wide trays", "The evening ends as I wave and ask the waiter to bring what I owe"] {
            assert!(eating_out(s, recent, "Checkpoint Desk\na guard post"), "{s}");
        }
        assert!(!eating_out("I toss the food to the stray dog.", "We left the restaurant after the waiter took our menu.", "Harbor Street"));
        assert!(!eating_out("I toss the food to the stray dog.", recent, "Harbor Street"));
        assert!(!eating_out("We eat.", recent, "The Gilded Spoon\na busy restaurant by the docks"));
        assert!(!eating_out("We eat.", "The Gilded Spoon is the best restaurant in town. The waiter nods.", "The Gilded Spoon"));
        assert!(!eating_out("We eat.", "The market is loud.", "Market"));
        assert!(!eating_out("I wonder if we eat here.", recent, "Checkpoint Desk"));
    }

    #[test]
    fn whoever_is_with_the_player_comes_along_unless_the_words_say_they_stay() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Checkpoint Desk").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        let oda = w.add_entity("npc", "Oda", Some(here), 2).unwrap();
        let pell = w.add_entity("npc", "Pell", Some(here), 2).unwrap();
        for id in [oda, pell] { w.learn("entity", id, KNOWN).unwrap(); }
        for (turn, text, place) in [("car", CAR, "Car interior"), ("out", ARRIVE, "Outside home"), ("in", HOME, "Home interior")] {
            let s = w.scene().unwrap();
            let (from, _) = s.here.clone().unwrap();
            let along = s.accompanying(text, Some("Oda"));
            assert_eq!(along, [oda], "{text}");
            w.set_turn(turn, "").unwrap();
            w.enter_interior(p, from, place, &along).unwrap();
            w.set_turn("", "").unwrap();
            assert_eq!(w.entity_location(oda).unwrap(), w.entity_location(p).unwrap());
        }
        assert_eq!(w.entity_location(pell).unwrap(), Some(here));
        let s = w.scene().unwrap();
        for text in ["We say goodbye and I leave without her.", "We talk, but she doesn't come with me.", "We hug and I leave Oda there.", "We part and she stays.", "We nod. I go alone."] {
            assert!(s.accompanying(text, Some("Oda")).is_empty(), "{text}");
        }
    }

    #[test]
    fn companions_move_without_bystanders_and_undo_restores_the_room() {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Restaurant").unwrap();
        let start = w.entity_location(p).unwrap().unwrap();
        let a = w.add_entity("npc", "Oda", Some(start), 2).unwrap();
        let b = w.add_entity("npc", "Pell", Some(start), 2).unwrap();
        for id in [a,b] { w.learn("entity", id, KNOWN).unwrap(); }
        let s = w.scene().unwrap();
        assert!(s.accompanying("I leave alone.", Some("Oda")).is_empty());
        assert!(s.accompanying("We leave.", None).is_empty());
        assert!(s.accompanying("I talk with Pell and then I leave.", None).is_empty());
        let follow = s.accompanying("We made it to the car.", Some("Oda"));
        assert_eq!(follow, [a]);
        w.set_turn("car", "").unwrap();
        w.enter_interior(p, start, "Car interior", &follow).unwrap();
        assert_eq!(w.entity_location(p).unwrap(), w.entity_location(a).unwrap());
        assert_ne!(w.entity_location(p).unwrap(), w.entity_location(b).unwrap());
        w.record_aloud("I say, “The key is brass.”", Some("Wren"), "").unwrap();
        assert!(w.aloud_evidence(b, "Pell", "key", "later").unwrap().is_empty());
        let car = w.entity_location(p).unwrap().unwrap();
        w.set_turn("home", "").unwrap();
        w.enter_interior(p, car, "Outside home", &[a]).unwrap();
        let outside = w.entity_location(p).unwrap().unwrap();
        assert_eq!(w.entity_location(a).unwrap(), Some(outside));
        let blocked = || w.db.query_row("SELECT blocked FROM routes WHERE a=?1 AND b=?2", params![start,car], |r| r.get::<_,bool>(0)).unwrap();
        assert!(blocked());
        w.set_turn("", "").unwrap();
        w.undo(&["home".into()]).unwrap();
        assert_eq!(w.entity_location(p).unwrap(), Some(car));
        assert!(!w.db.query_row("SELECT blocked FROM routes WHERE a=?1 AND b=?2", params![start,car], |r| r.get::<_,bool>(0)).unwrap());
        w.undo(&["car".into()]).unwrap();
        assert_eq!(w.entity_location(p).unwrap(), Some(start));
        assert_eq!(w.entity_location(a).unwrap(), Some(start));
    }
}
