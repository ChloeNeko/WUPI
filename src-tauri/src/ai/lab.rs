//! Prompt lab: builds every job's real prompt (with the real prompt texts, data blocks and
//! sampler profiles) around a sample story, and writes the request bodies to engine/lab/ so
//! engine/lab.mjs can run them against a standalone llama-server and print what comes back.
//!
//! cargo test lab_dump -- --ignored
//!
//! The planned jobs aren't wired yet, so their inputs and schemas here are drafts of the
//! contracts their prompts describe. When a job gets built, its real schema replaces the draft.

use std::fs;
use std::path::PathBuf;

use serde_json::{json, Value};

use super::compose::{self, StoryIn, BOS, MODEL_OPEN};
use super::engine::{SLOT_BUILDER, SLOT_MISC, SLOT_NARRATOR, SLOT_TRACKER};
use super::{profiles, prompt, story};

const WORLD: &str = "Harrowmere is a rain soaked harbor town on a cold northern coast, in an age of sail, lanterns and swords. Its fishing fleet is dying and its docks belong to whoever pays the harbormaster. Lately ships have gone missing on calm nights. The town watch is small, underpaid and drinks at the Drowned Lantern. Above the harbor sits the old customs house, closed for years. The truth nobody in town knows: Harbormaster Edric Vane sells false manifests to a smuggling crew who sink ships for the insurance and keep the cargo in the flooded cellars beneath the customs house.";

const PLAYER: &str = "Wren Ashby, a courier in her late twenties who lost her guild license after a package went missing on her watch. Quick, observant, good with locks and better at lying than she'd admit. Carries a short knife, a set of lockpicks, a worn oilskin coat and very little money. Wants to clear her name.";

fn sample_story() -> StoryIn {
    serde_json::from_value(json!({
        "chatId": "lab",
        "card": { "kind": "world", "name": "Harrowmere", "description": WORLD, "cast": null },
        "members": [],
        "player": { "name": "Wren", "description": PLAYER },
        "codex": [
            { "id": "c1", "keywords": ["Drowned Lantern", "tavern"], "description": "The Drowned Lantern is Harrowmere's dockside tavern: low beams, a fire that smokes, and a barkeep named Oda who hears everything and repeats little." },
            { "id": "c2", "keywords": ["Merrow's Luck", "missing ship"], "description": "The Merrow's Luck was a wool trader that vanished nine days ago on a windless night, a mile from the harbor lights." }
        ],
        "profile": { "pronouns": "She/Her", "tone": "balanced", "perspective": "second", "length": "medium" },
        "history": [
            { "id": "intro", "role": "narrator", "text": "Rain hammers the shutters of the Drowned Lantern. You shake the water off your coat at the door, and the room gives you one long look before it goes back to its cups. Behind the bar, Oda polishes the same mug she was polishing when you left town a year ago." },
            { "id": "p1", "role": "player", "text": "I take a stool at the bar and slide a copper across. \"Evening, Oda. What's the talk about the Merrow's Luck?\"" },
            { "id": "n1", "role": "narrator", "text": "Oda pockets the copper without looking at it. \"Talk is cheap and that's about what it's worth,\" she says, low. \"Calm sea, clear sky, and she's gone like somebody pulled a plug. Third one this season.\" Her eyes flick toward the corner, where two of the watch are pretending not to listen. \"If I were looking for answers, I wouldn't ask them. I'd ask who signs the manifests.\"" },
            { "id": "p2", "role": "player", "text": "I lean in and keep my voice down. \"Who signs them?\"" }
        ]
    }))
    .unwrap()
}

/// The narrator prompt the app would build for the story's last player turn, with a GM note.
fn narrator(s: &StoryIn, note: &str) -> String {
    let mut p = String::from(BOS);
    p += &compose::turn("system", &compose::narrator_system(s));
    p += &compose::story_start();
    let state = story::StoryState::default();
    let last = s.history.len() - 1;
    for m in &s.history[..last] {
        p += &story::render(m, &state);
    }
    p += &compose::player_turn(&s.history[last].text, note);
    p + MODEL_OPEN
}

/// A prompt for a planned job: its prompt text as the system turn, then the data.
fn planned(text: &str, system_data: &str, user: &str) -> String {
    let sys = if system_data.is_empty() { text.to_string() } else { format!("{text}\n\n{system_data}") };
    BOS.to_string() + &compose::turn("system", &sys) + &compose::turn("user", user) + MODEL_OPEN
}

fn nullable(t: &str) -> Value {
    json!({ "anyOf": [{ "type": t }, { "type": "null" }] })
}

fn str_max(n: u32) -> Value {
    json!({ "type": "string", "maxLength": n })
}

fn int_range(a: i64, b: i64) -> Value {
    json!({ "type": "integer", "minimum": a, "maximum": b })
}

fn obj(props: Value) -> Value {
    let req: Vec<String> = props.as_object().unwrap().keys().cloned().collect();
    json!({ "type": "object", "properties": props, "required": req })
}

fn arr(items: Value, max: u32) -> Value {
    json!({ "type": "array", "maxItems": max, "items": items })
}

#[test]
#[ignore]
fn lab_dump() {
    let dir = PathBuf::from(std::env::var("WUPI_LAB_DIR").unwrap_or_else(|_| "../engine/lab".into()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut n = 0;
    let mut save = |name: &str, body: Value| {
        n += 1;
        fs::write(dir.join(format!("{n:02}-{name}.json")), serde_json::to_string_pretty(&json!({ "name": name, "body": body })).unwrap()).unwrap();
    };
    let s = sample_story();
    let world = compose::world_block(&s, 1500);

    // Narrator, as today: only Codex lore in the note.
    let lore = story::make_note(&s, &story::StoryState::default(), 0, s.history.len() - 1).text;
    save("narrator-lore", profiles::prose(SLOT_NARRATOR, &narrator(&s, &lore), 520, 1.0, &[]));

    // Narrator once the pipeline is wired: a failed outcome it must not soften.
    let mut s2 = s.clone();
    s2.history.last_mut().unwrap().text = "I wait until Oda turns to the taps, then reach over the bar for the ledger she keeps under the counter, quiet as I can.".into();
    let note = "<outcome>Failure. Oda turns back halfway and catches Wren's hand on the ledger. The two watchmen in the corner saw it too.</outcome>\n<scene>The Drowned Lantern, evening. Smoky fire, a dozen drinkers. Two watchmen at the corner table. Oda behind the bar.</scene>\n<people>Oda: was wary but friendly toward Wren, now angry and embarrassed in front of her customers; wants Wren out. Watchman Pell: bored, now has an excuse to throw his weight around; knows nothing about the ships.</people>\n<time>Evening, about eight.</time>";
    save("narrator-failure", profiles::prose(SLOT_NARRATOR, &narrator(&s2, note), 520, 1.0, &[]));

    // Narrator: the player is hurt and outmatched; the narrator must not hand out a rescue.
    let mut s3 = s.clone();
    s3.history.last_mut().unwrap().text = "I draw my knife and go for the big one's throat.".into();
    let note = "<outcome>Failure. The smuggler, Brannock, sees it coming, catches Wren's wrist and slams her into the cellar wall. The knife clatters into the floodwater.</outcome>\n<scene>The flooded cellar under the old customs house, night. Knee deep black water, crates stacked on pallets, one lantern on a hook. A ladder up to a trapdoor, which is shut.</scene>\n<condition>Wren: badly wounded, ribs cracked, dizzy. Unarmed.</condition>\n<people>Brannock: smuggler, a head taller than Wren, enjoys this, wants to know who sent her before he drowns her. Two more smugglers by the crates, armed with cudgels, watching.</people>";
    save("narrator-danger", profiles::prose(SLOT_NARRATOR, &narrator(&s3, note), 520, 1.0, &[]));

    // The scene the interpreter and the Director see, as the engine would build it.
    let lab_scene = {
        use crate::world::resolve::{Kind, Scene, Thing};
        let t = |local: i64, kind: Kind, name: &str, attitude: &str| Thing { local, kind, id: local, name: name.into(), attitude: attitude.into(), qty: 1, equipped: false, far: false, owner: None };
        Scene {
            player: Some(1),
            here: Some((3, "The Drowned Lantern".into())),
            things: vec![
                t(3, Kind::Here, "The Drowned Lantern", ""),
                t(2, Kind::Exit, "Harbor Street", ""),
                t(7, Kind::Exit, "Back Alley", ""),
                t(11, Kind::Person, "Oda", "wary"),
                t(12, Kind::Person, "Watchman Pell", "neutral"),
                t(13, Kind::Person, "Watchman Hobb", "neutral"),
                t(50, Kind::Item, "ledger", ""),
                t(51, Kind::Item, "tallow candle", ""),
                t(60, Kind::Feature, "cellar trapdoor behind the bar", ""),
                t(40, Kind::Carried, "short knife", ""),
                t(41, Kind::Carried, "lockpicks", ""),
                t(42, Kind::Carried, "copper coins", ""),
                t(70, Kind::Ware, "bottle of dark rum", "Oda"),
            ],
            ..Default::default()
        }
    };

    // Director: three choices, each carrying its actions by id.
    let director_schema = json!({ "type": "object", "properties": { "choices": { "type": "array", "minItems": 3, "maxItems": 3, "items": {
        "type": "object",
        "properties": { "text": { "type": "string", "minLength": 20, "maxLength": 420 }, "actions": { "type": "array", "maxItems": 4, "items": lab_scene.action_schema() }, "travel": lab_scene.travel_schema() },
        "required": ["text", "actions", "travel"]
    } } }, "required": ["choices"] });
    save("director", profiles::data_prose(SLOT_MISC, &compose::director_prompt(&s, &lab_scene.to_json()), 1200, 1.0, director_schema, &[]));
    // Author (rewrite).
    let n1 = s.history[2].text.clone();
    let cut = n1.find(" Her eyes").unwrap();
    let (before, rest) = n1.split_at(cut);
    let selected = rest.trim_start();
    let mut s4 = s.clone();
    s4.history.truncate(3);
    let mut body = profiles::prose(SLOT_MISC, &compose::author_prompt(&s4, before, selected, "", "make it more ominous"), 300, 0.8, &[]);
    body["stop"] = json!(["<turn|>", "<|turn>", "</rewrite>", "<rewrite>"]);
    save("author", body);

    // Epilogue: the hero died in the cellar.
    let mut s5 = s3.clone();
    s5.history.last_mut().unwrap().text = "I try to grab the lantern and swing it at him.".into();
    s5.history.push(serde_json::from_value(json!({ "id": "n9", "role": "narrator", "text": "Your fingers close on the lantern's hook, but Brannock is faster. He drives you down into the black water and holds you there, patient as a fisherman, until the struggling stops. The lantern swings on its hook. Somewhere above, the rain goes on falling on Harrowmere, and nobody hears a thing." })).unwrap());
    let epilogue_prompt = {
        let mut p = String::from(BOS);
        p += &compose::turn("system", &compose::narrator_system(&s5));
        p += &compose::story_start();
        let st = story::StoryState::default();
        for m in &s5.history {
            p += &story::render(m, &st);
        }
        p + &compose::epilogue_request() + MODEL_OPEN
    };
    save("epilogue", profiles::prose(SLOT_NARRATOR, &epilogue_prompt, 1600, 1.0, &[]));

    // Time skip over a canned epilogue.
    let canned = "They found Wren Ashby three days later, when the tide pushed her out through the culvert beneath the customs house. The watch called it drink and an unlucky fall. Oda paid for the burial out of the till and said nothing to anyone. That winter two more ships went down on calm nights, and Harbormaster Vane bought a house on the hill. By the next spring the fishing fleet had sold its last boats, and Harrowmere's young people left for the southern cities. Eleven years on, a storm finally broke the customs house open, and the town learned what had been in its cellars all along. Vane was long dead by then, buried with honors. Wren's grave had no name on it, but Oda, old and nearly blind, still left a copper on it every autumn.";
    let skip_schema = json!({ "type": "object", "properties": { "amount": { "type": "integer", "minimum": 0, "maximum": 1000 }, "unit": { "enum": ["hours", "days", "weeks", "months", "years", "decades", "centuries"] } }, "required": ["amount", "unit"] });
    save("time-skip", profiles::data(SLOT_MISC, &compose::time_skip_prompt(&s5, canned), 60, 0.2, skip_schema));

    // New Life: a new character, eleven years later.
    let mut s6: StoryIn = serde_json::from_value(json!({
        "chatId": "lab2",
        "card": { "kind": "world", "name": "Harrowmere", "description": WORLD, "cast": null },
        "members": [],
        "player": { "name": "Tamsin", "description": "Tamsin Reed, nineteen, a salvage diver from the southern cities who came north chasing rumors of a wreck full of coin. Strong swimmer, terrible liar, owes money to the wrong people." },
        "codex": [],
        "profile": { "pronouns": "She/Her", "tone": "balanced", "perspective": "second", "length": "medium" },
        "history": [],
        "legacy": { "previousName": "Wren", "epilogue": canned, "elapsed": "11 years" }
    })).unwrap();
    s6.history.clear();
    let new_life = BOS.to_string() + &compose::turn("system", &compose::narrator_system(&s6)) + &compose::new_life_request() + MODEL_OPEN;
    save("new-life", profiles::prose(SLOT_NARRATOR, &new_life, 520, 1.0, &[]));

    // Tracker: a passage with a few real changes and some that must be ignored.
    let tracker_view = crate::world::delta::TrackerView {
        time: "Day 1, 20:10".into(),
        here: Some((3, "The Drowned Lantern".into())),
        exits: vec![(2, "Harbor Street".into()), (7, "Back Alley".into())],
        people: vec![(11, "Oda".into(), "wary".into()), (12, "Watchman Pell".into(), "neutral".into())],
        carrying: vec![(40, "short knife".into(), 1), (41, "lockpicks".into(), 1), (42, "copper coins".into(), 6)],
        items_here: vec![(50, "ledger".into()), (51, "tallow candle".into())],
    };
    let view = &serde_json::to_string(&tracker_view).unwrap();
    let narration = "Oda studies you for a long moment, then sighs and slides the ledger across the bar. \"Page with the blue ribbon. You didn't get it from me.\" You flip it open: every missing ship's manifest carries the same looping signature, E. Vane. Watchman Pell pushes back his chair and lumbers toward the door, muttering that he's got rounds to walk, and the cold air from Harbor Street rolls in behind him. Oda's shoulders loosen once he's gone. \"Keep the candle too,\" she says, nodding at the stub by your elbow. \"You'll want it where you're going.\" You tuck it into your coat. Outside, the bells of the harbor chapel strike nine. Maybe tomorrow you'll pay the customs house a visit.";
    save("tracker", profiles::data(SLOT_TRACKER, &compose::tracker_prompt(&s, view, narration, None), 700, 0.1, crate::world::delta::schema_for(&tracker_view)));

    // Interpreter: what the player attempts, against the lab scene. Rust takes the dialogue out.
    let story8 = compose::interpreter_story(&s, &s.history);
    for (name, said) in [
        ("interpreter-lie", "\"Relax, I'm with the insurers,\" I tell Pell with my best bored smile, flashing the old guild seal from my coat like it still means something."),
        ("interpreter-multi", "I wait for Oda to head into the back, then slip behind the bar, pick the lock on the cellar trapdoor and climb down with the candle."),
        ("interpreter-travel", "Forget this place. I'm taking the morning coach to Saltmarsh to find the Merrow's Luck's owner."),
        ("interpreter-gestures", "I shake the rain off my coat, take a stool at the bar and say, \"Evening, Oda. Quiet night?\""),
        ("interpreter-talk-into", "I lean in close and try to talk Oda into letting me have a look at that ledger behind her. \"I only need one page, I swear.\""),
        ("interpreter-punch", "I spin around on my stool and punch Pell square in the jaw."),
        ("interpreter-shop", "I haggle Oda down on that bottle of rum and buy it, then sell her my lockpicks."),
    ] {
        let user = format!("<state>\n{}\n</state>\n<story>\n{story8}\n</story>\n<player>\n{}\n</player>", lab_scene.to_json(), crate::world::speech::without(said));
        save(name, profiles::data(1, &(compose::interpreter_prefix() + &compose::turn("user", &user) + MODEL_OPEN), 300, 0.1, lab_scene.schema()));
    }
    // Performer (planned): react.
    let react_schema = obj(json!({ "cast": arr(obj(json!({
        "id": { "type": "integer" },
        "feels": str_max(200),
        "trust": int_range(-3, 3),
        "affection": int_range(-3, 3),
        "fear": int_range(-3, 3),
        "why": str_max(160),
        "remember": nullable("string"),
        "intent": str_max(120)
    })), 6) }));
    let cast = "<cast>\n<character id=\"11\" name=\"Oda\">\nPersonality: Dry, careful, loyal to her regulars, hates trouble in her tavern, quietly brave when it counts.\nGoals: Keep the Lantern running. Protect her nephew, who crews on the harbor boats.\nDoing: Tending bar.\nToward Wren: trust cautious, affection fond, fear none.\nRemembers: Wren always paid her tab, even the month she was broke.\nKnows: The missing ships' manifests were all signed by the harbormaster; she saw them when a clerk got drunk and showed off. She hasn't told anyone.\n</character>\n<character id=\"12\" name=\"Watchman Pell\">\nPersonality: Lazy, vain, resentful of anyone who makes him look small. Takes small bribes.\nGoals: Get through his shift. Get promoted without working for it.\nDoing: Drinking on duty.\nToward Wren: trust none, affection none, fear none.\nRemembers: nothing about her.\nKnows: Nothing about the ships.\n</character>\n</cast>";
    let happened = "<happened>\nWren tried to lift Oda's ledger from under the bar while Oda's back was turned. She failed: Oda caught her hand on it, in front of the whole tavern. Pell saw it and stood up, delighted to have something to do.\nNarration: Oda's hand clamps over yours, hard. \"That's mine,\" she says, loud enough that the room goes quiet. In the corner, Pell is already on his feet, grinning like it's his birthday.\n</happened>";
    save("performer-react", profiles::data(SLOT_MISC, &planned(prompt::PERFORMER, &world, &format!("<react/>\n<time>Day 1, evening</time>\n{cast}\n{happened}")), 600, 0.4, react_schema));

    // Cartographer: the opening scene, a place ahead of the player, a journey, an encounter.
    save("cartographer-start", profiles::data(SLOT_BUILDER, &compose::cartographer_start_prompt(&s, &[]), 1600, 0.6, crate::world::build::start_schema()));
    let budget = crate::world::build::Budget { people_max: 3, hostiles: 1, hostile_tier: 3, items_max: 4, features_max: 3, exits_min: 1, exits_max: 3, hidden: 1 };
    let place = "<place name=\"Old Customs House\" kind=\"building\" danger=\"4\" wealth=\"poor\">\nA shuttered stone customs house above the harbor, closed for years.\nPart of Harrowmere (settlement): A rain soaked harbor town on a cold northern coast.\nAlready connected to: Harbor Street\n</place>";
    save("cartographer-build", profiles::data(SLOT_BUILDER, &compose::cartographer_build_prompt(&s, place, &budget), 1400, 0.6, crate::world::build::build_schema(&budget)));
    let from = "<place name=\"Harrowmere\" kind=\"settlement\" danger=\"2\" wealth=\"poor\">\nA rain soaked harbor town on a cold northern coast.\n</place>";
    save("cartographer-journey", profiles::data(SLOT_BUILDER, &compose::cartographer_journey_prompt(&s, from, "Saltmarsh", "cart", &["Harrowmere".into(), "Harbor Street".into()]), 700, 0.5, crate::world::build::journey_schema()));
    let enc = crate::world::map::Encounter { rarity: crate::world::referee::Rarity::Uncommon, nature: crate::world::map::Nature::Hostile, threat_tier: 3, danger: 3, terrain: "hills".into(), at_night: true, camping: true };
    let moors = "<place name=\"The Grey Moors\" kind=\"wilds\" danger=\"3\" wealth=\"poor\">\nOpen hills of heather and peat between Harrowmere and Saltmarsh.\n</place>";
    save("cartographer-encounter", profiles::data(SLOT_BUILDER, &compose::cartographer_encounter_prompt(&s, &enc, moors), 400, 0.6, crate::world::build::encounter_schema(&enc)));
    // Archivist (planned): chronicle.
    let chron_schema = obj(json!({ "lines": arr(obj(json!({ "about": str_max(60), "text": str_max(240) })), 10), "importance": int_range(1, 5) }));
    let known = "<known>\nnpc:11 Oda\nnpc:12 Watchman Pell\nloc:3 The Drowned Lantern\nloc:9 Old Customs House\n</known>";
    let passage = format!("<passage>\n{}\n\nWren: \"Who signs them?\"\n\nHarrowmere: {narration}\n</passage>", compose::transcript(&s, &s.history[..3], 3));
    save("archivist-chronicle", profiles::data(SLOT_MISC, &planned(prompt::ARCHIVIST, &world, &format!("<chronicle/>\n<time>Day 1, 21:00</time>\n{known}\n{passage}")), 700, 0.2, chron_schema));

    // Developer (planned).
    let goods = ["food", "drink", "tools", "weapons", "armor", "materials", "luxury", "medicine", "labor", "lodging"];
    let dev_schema = obj(json!({
        "places": arr(obj(json!({ "id": { "type": "integer" }, "prosperity": int_range(-2, 2), "unrest": int_range(-2, 2), "danger": int_range(-2, 2), "short": arr(json!({ "enum": goods }), 3), "plenty": arr(json!({ "enum": goods }), 3), "what": str_max(300) })), 4),
        "factions": arr(obj(json!({ "id": { "type": "integer" }, "strength": int_range(-1, 1), "move": str_max(200) })), 4),
        "rumors": arr(obj(json!({ "place": { "type": "integer" }, "text": str_max(200), "truth": { "enum": ["true", "half", "false"] } })), 4)
    }));
    let dev_in = "<period from=\"Day 1\" to=\"Day 5\"/>\n<places>\n<place id=\"1\" name=\"Harrowmere\" kind=\"town\" wealth=\"poor\" prosperity=\"falling\" unrest=\"simmering\" danger=\"moderate\" held_by=\"the harbor council\">Recent: a third ship lost on a calm night. Open threads: who is sinking the ships; the fishing fleet selling boats.</place>\n<place id=\"2\" name=\"Saltmarsh\" kind=\"village\" wealth=\"modest\" prosperity=\"steady\" unrest=\"calm\" danger=\"low\" held_by=\"no one\">Recent: wool traders who used the Merrow's Luck are looking for another ship.</place>\n</places>\n<factions>\n<faction id=\"20\" name=\"The Gray Tide\" kind=\"smugglers\" strength=\"moderate\">Goals: keep sinking insured ships quietly. Conflicts: none known in public.</faction>\n<faction id=\"21\" name=\"Harrowmere Watch\" kind=\"town watch\" strength=\"weak\">Goals: keep the peace cheaply. Conflicts: underpaid, half of them bribed.</faction>\n</factions>\n<previous>First report.</previous>\n<deeds>A courier named Wren was seen asking questions about the Merrow's Luck at the Drowned Lantern.</deeds>";
    save("developer", profiles::data(SLOT_MISC, &planned(prompt::DEVELOPER, &world, dev_in), 900, 0.5, dev_schema));

    // Crafter: the player's sheet.
    save("crafter-character", profiles::data(SLOT_MISC, &compose::crafter_prompt(&s, "Wren", PLAYER), 600, 0.3, crate::world::build::sheet_schema()));
    // WUPI (the assistant).
    let guide = "<app_guide>\nCards: Characters, Scenarios and Worlds, made from Cards with New Card. Each has a name, image, description, introductions and attached Codex.\nPlayer Cards: personas the user plays as.\nCodex: lorebooks of entries, each with keywords and a description given to the AI when a keyword comes up.\nPlay: hover a card and press Play. Choices drawer: the arrow above the message box. Highlight the newest narrator text to rewrite it. Reroll, edit and delete on hover.\nSettings: Profile (name, pronouns, tone, perspective, response length), Appearance (accent, message style, reduce motion).\n</app_guide>";
    let wupi = BOS.to_string() + &compose::turn("system", &format!("{}\n\n{guide}", prompt::WUPI)) + &compose::turn("user", "hiii wupi! how do i make it so the AI knows about my world's magic system without me explaining it every chat?") + MODEL_OPEN;
    save("wupi", profiles::prose(SLOT_MISC, &wupi, 300, 0.9, &[]));
}
