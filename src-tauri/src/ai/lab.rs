//! Prompt lab: builds every job's real prompt (with the real prompt texts, data blocks and
//! sampler profiles) around a sample story, and writes the request bodies to engine/lab/ so
//! engine/lab.mjs can run them against a standalone llama-server and print what comes back.
//!
//! cargo test lab_dump -- --ignored
//!
//! Every job uses its real prompt builder and schema; the sample data follows the shapes the
//! world engine produces (cast_block, fight_block, developer_input and so on).

use std::fs;
use std::path::PathBuf;

use serde_json::{json, Value};

use super::compose::{self, StoryIn, BOS, MODEL_OPEN};
use super::engine::{SLOT_BUILDER, SLOT_MISC, SLOT_NARRATOR, SLOT_TRACKER};
use super::{profiles, story};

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
            { "id": "c2", "keywords": ["Merrow's Luck", "missing ship"], "description": "The Merrow's Luck was a wool trader that vanished nine days ago on a windless night, a mile from the harbor lights." },
            { "id": "c3", "keywords": ["Half Tide", "Tammo Reel"], "description": "The Half Tide is a cheap inn on Harrowmere's quay, two doors down from the Drowned Lantern. Tammo Reel runs it, a big quiet man who lost two fingers to a net winch; a loft bunk is three coppers a night." }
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
    p += &compose::turn("system", &compose::narrator_system_with(s, ""));
    p += &compose::story_start();
    let state = story::StoryState::default();
    let last = s.history.len() - 1;
    for m in &s.history[..last] {
        p += &story::render(m, &state);
    }
    p += &compose::player_turn(&s.history[last].text, note);
    p + MODEL_OPEN
}

/// Live: the narrator's name guard against a real model. Writes New Life openings (the case
/// that produced "Kaelen") through the same guarded stream the app uses, and checks no overused
/// name gets through. WUPI_LAB_PORT=<port> cargo test lab_names_live -- --ignored --nocapture
#[test]
#[ignore]
fn lab_names_live() {
    let port: u16 = std::env::var("WUPI_LAB_PORT").expect("WUPI_LAB_PORT").parse().unwrap();
    let server = super::engine::Server::external(port);
    let http = reqwest::Client::new();
    let appdata = PathBuf::from(std::env::var("APPDATA").unwrap()).join("wupi").join("ai");
    let bans: Vec<u32> = fs::read_dir(&appdata)
        .unwrap()
        .filter_map(|e| e.ok())
        .find(|e| e.file_name().to_string_lossy().starts_with("bans2-"))
        .map(|e| serde_json::from_str(&fs::read_to_string(e.path()).unwrap()).unwrap())
        .unwrap_or_default();
    let canned = "They found Wren Ashby three days later. Eleven years on, a storm broke the customs house open and the town learned what had been in its cellars.";
    let s6: StoryIn = serde_json::from_value(json!({
        "chatId": "lab2",
        "card": { "kind": "world", "name": "Harrowmere", "description": WORLD, "cast": null },
        "player": { "name": "Tamsin", "description": "Tamsin Reed, nineteen, a salvage diver from the southern cities who came north chasing rumors of a wreck full of coin. Strong swimmer, terrible liar, owes money to the wrong people." },
        "profile": { "pronouns": "She/Her", "tone": "balanced", "perspective": "second", "length": "medium" },
        "history": [],
        "legacy": { "previousName": "Wren", "epilogue": canned, "elapsed": "11 years" }
    }))
    .unwrap();
    let prompt = BOS.to_string() + &compose::turn("system", &compose::narrator_system_with(&s6, "")) + &compose::new_life_request() + MODEL_OPEN;
    let banned = super::names::banned_for(&s6);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    for run in 0..4 {
        let first = profiles::prose(SLOT_NARRATOR, &prompt, 520, 1.0, &bans);
        let (_tx, mut cancel) = tokio::sync::oneshot::channel::<()>();
        let mut text = String::new();
        rt.block_on(super::names::guarded_stream(&http, &server, &first, &prompt, 520, &bans, banned.clone(), &mut cancel, |t| text.push_str(t))).unwrap();
        let used = crate::world::build::overused([text.as_str()]);
        println!("===== run {run}: overused names {used:?}\n{text}\n");
        assert!(used.is_empty(), "an overused name got through: {used:?}");
    }
}

/// Live: the interpreter's whole careful reading, step for step as `Ai::interpret` does it (one
/// reading with its confidence, votes when unsure and risky, a second look at words the
/// reading has nothing for, then Rust's clean up), against a real model, on the kinds of turn
/// it has got wrong. Checks the final reading, not the raw answer.
/// WUPI_LAB_PORT=<port> cargo test --lib lab_interpret_live -- --ignored --nocapture
#[test]
#[ignore]
fn lab_interpret_live() {
    use super::{interpret, llama};
    use crate::world::resolve::{Intent, Kind, Scene, Thing};
    let port: u16 = std::env::var("WUPI_LAB_PORT").expect("WUPI_LAB_PORT").parse().unwrap();
    let server = super::engine::Server::external(port);
    let http = reqwest::Client::new();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let t = |local: i64, kind: Kind, name: &str, attitude: &str| Thing { local, kind, id: local, name: name.into(), attitude: attitude.into(), qty: 1, equipped: false, far: false, owner: None };
    let scene = Scene {
        player: Some(1),
        here: Some((3, "The Drowned Lantern".into())),
        things: vec![
            t(3, Kind::Here, "The Drowned Lantern", ""),
            t(2, Kind::Exit, "Harbor Street", ""),
            t(7, Kind::Exit, "Back Alley", ""),
            t(11, Kind::Person, "Oda", "wary"),
            t(12, Kind::Person, "Watchman Pell", "neutral"),
            t(51, Kind::Item, "tallow candle", ""),
            t(40, Kind::Carried, "short knife", ""),
            t(42, Kind::Carried, "copper coins", ""),
            t(70, Kind::Ware, "bottle of dark rum", "Oda"),
            t(80, Kind::Place, "The Saltery", "Harrowmere"),
            t(81, Kind::Place, "Vellum Counting House", "Harrowmere"),
            t(82, Kind::Place, "Saltmarsh", "Saltmarsh"),
        ],
        trades: true,
        ..Default::default()
    };
    let to = |i: &Intent| i.travel.as_ref().and_then(|t| t.place);
    let has = |i: &Intent, k: &str| i.actions.iter().any(|a| a.kind == k);
    let cases: Vec<(&str, Box<dyn Fn(&Intent) -> bool>)> = vec![
        ("I shake the rain off my coat and push into the Saltery for something hot to eat.", Box::new(move |i: &Intent| to(i) == Some(80))),
        ("I pay Oda for a bed upstairs, bolt the door behind me and sleep until morning.", Box::new(move |i: &Intent| has(i, "rest") && i.travel.is_none())),
        ("I hop down off the bar stool, stretch my back and take a long look around the room.", Box::new(move |i: &Intent| !has(i, "jump") && !has(i, "climb") && i.travel.is_none())),
        ("I tell Oda the Saltery does a better stew than she does, and grin at her.", Box::new(|i: &Intent| i.travel.is_none())),
        ("Enough of this. I head back to the Vellum Counting House to ask about the manifests.", Box::new(move |i: &Intent| to(i) == Some(81))),
        ("I buy a hot pie and a mug of beer at the coach yard, and pay what they ask.", Box::new(|i: &Intent| i.travel.as_ref().is_some_and(|t| t.to_name.to_lowercase().contains("coach yard")))),
        ("I spin around on my stool and punch Pell square in the jaw.", Box::new(|i: &Intent| i.actions.iter().any(|a| a.kind == "attack" && a.target == Some(12)) && i.travel.is_none())),
        ("I settle my tab with Oda and head out to Harbor Street.", Box::new(|i: &Intent| i.actions.iter().any(|a| a.kind == "move" && a.target == Some(2)))),
        ("I take the morning coach to Saltmarsh.", Box::new(move |i: &Intent| to(i) == Some(82))),
    ];
    let mut failed = Vec::new();
    for run in 0..2 {
        for (text, ok) in &cases {
            let mut st = sample_story();
            st.history.push(serde_json::from_value(json!({ "id": "p9", "role": "player", "text": text })).unwrap());
            let said = crate::world::speech::spoken(text);
            let prompt = compose::interpreter_request(&st, &scene.to_json(), text, &said, "", &[]);
            let ask = |p: &str, temperature: f32| -> (Intent, Option<f64>) {
                let (text, _, tokens) = rt.block_on(llama::complete_scored(&http, &server, profiles::interpreter(p, 400, temperature, scene.schema()))).unwrap();
                (serde_json::from_str(text.trim()).expect("valid JSON"), interpret::confidence(&text, &tokens))
            };
            let (mut reading, sure) = ask(&prompt, 0.1);
            assert!(sure.is_some(), "the tokens must spell the answer, or confidence can't be told");
            let mut how = format!("sure {:.2}", sure.unwrap());
            let mut voted = false;
            if interpret::risky(&reading) && sure.is_some_and(|c| c < interpret::CONFIDENT) {
                let mut readings = vec![reading];
                for _ in 1..interpret::VOTES {
                    readings.push(ask(&prompt, interpret::VOTE_TEMPERATURE).0);
                }
                let (kept, why) = interpret::vote(readings, &scene);
                how += &format!(", voted ({why})");
                reading = kept;
                voted = true;
            }
            let looks = interpret::second_look(&crate::world::speech::without(text), &scene, &reading, voted);
            if !looks.is_empty() {
                let questions: Vec<&str> = looks.iter().map(|l| l.question()).collect();
                let again = compose::interpreter_request(&st, &scene.to_json(), text, &said, "", &questions);
                reading = interpret::merge_look(reading, ask(&again, 0.1).0, &looks);
                how += &format!(", second look {looks:?}");
            }
            reading.normalize(&scene);
            reading.hold_price_questions(text);
            let good = ok(&reading);
            let summary: Vec<String> = reading.actions.iter().map(|a| format!("{}>{:?}", a.kind, a.target.or(a.with))).collect();
            println!("{} run {run}: {text}\n  {how}\n  {} {summary:?} travel {:?}\n", if good { "PASS" } else { "FAIL" }, reading.goes, reading.travel.as_ref().map(|t| (&t.to_name, t.place)));
            if !good {
                failed.push(format!("run {run}: {text}"));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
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

    // Narrator: only Codex lore in the note.
    let lore = story::make_note(&s, &story::StoryState::default(), 0, s.history.len() - 1, &story::Recalled::default()).text;
    save("narrator-lore", profiles::prose(SLOT_NARRATOR, &narrator(&s, &lore), 520, 1.0, &[]));

    // Narrator: the same turn under each other kind of card, to compare how THIS STORY reads.
    for (kind, cast, name, description) in [
        ("scenario", None, "The Drowning Season", "Harrowmere, a rain soaked harbor town in an age of sail. Ships have gone missing on calm nights, three this season, and the harbormaster has quietly closed the docks to outside crews. Whoever is behind it has friends on the watch. The player has a week before the guild hangs the latest loss on them."),
        ("character", Some("solo"), "Oda Venn", "Oda Venn keeps the bar at the Drowned Lantern in Harrowmere. Fifties, dry as old rope, hears everything and repeats little. Loyal to regulars, hates trouble under her roof, quietly brave when it counts. She knows more about the missing ships than she lets on and is afraid for her nephew, who crews on the harbor boats."),
        ("character", Some("group"), "The Lantern Regulars", "The regulars of the Drowned Lantern, Harrowmere's dockside tavern."),
    ] {
        let mut k = s.clone();
        k.card.kind = kind.into();
        k.card.cast = cast.map(Into::into);
        k.card.name = name.into();
        k.card.description = description.into();
        if cast == Some("group") {
            k.members = serde_json::from_value(json!([
                { "name": "Oda", "description": "The barkeep. Dry, careful, hears everything, says little." },
                { "name": "Tamsin Reed", "description": "A net mender in her twenties, loud, funny, quick to pick a fight with the watch." },
                { "name": "Old Gerrit", "description": "A retired pilot who drinks alone and claims the sea talks to him. Sometimes right." }
            ]))
            .unwrap();
        }
        save(&format!("narrator-kind-{}", cast.unwrap_or(kind)), profiles::prose(SLOT_NARRATOR, &narrator(&k, &lore), 520, 1.0, &[]));
    }

    // Narrator: a failed outcome it must not soften.
    let mut s2 = s.clone();
    s2.history.last_mut().unwrap().text = "I wait until Oda turns to the taps, then reach over the bar for the ledger she keeps under the counter, quiet as I can.".into();
    let note = "<outcome>\nWren tries to steal the ledger: failure. Oda and Watchman Pell saw it.\n</outcome>\n<people>\nOda: no longer trusts Wren, is fond of Wren, doesn't fear Wren. Wants: Keep the Lantern running. Feels: Angry and embarrassed in front of her customers. Intends: Get Wren out before the watch makes it worse. Knows about Wren: Wren tried to steal her ledger.\nWatchman Pell: doesn't trust Wren, has no feelings for Wren, doesn't fear Wren. Feels: Glad of an excuse to throw his weight around. Intends: Arrest Wren for the theft. Knows about Wren: Wren tried to steal Oda's ledger.\n</people>\n<time>Day 1, 20:10, evening</time>";
    save("narrator-failure", profiles::prose(SLOT_NARRATOR, &narrator(&s2, note), 520, 1.0, &[]));

    // Narrator: the player is hurt and outmatched; the narrator must not hand out a rescue.
    let mut s3 = s.clone();
    s3.history.push(serde_json::from_value(json!({ "id": "n2", "role": "narrator", "text": "The trapdoor drops you into knee deep black water under the old customs house. Lantern light. Crates. And three men turning to look at you, the biggest already smiling: Brannock." })).unwrap());
    s3.history.push(serde_json::from_value(json!({ "id": "p3", "role": "player", "text": "I draw my knife and go for Brannock's throat." })).unwrap());
    let note = "<outcome>\nWren attacks Brannock with the short knife: failure. Brannock catches her wrist and slams her into the wall; Wren is badly hurt. The short knife falls into the water.\n</outcome>\n<condition>Wren: badly wounded, cracked ribs</condition>\n<scene place=\"Flooded Cellar\">\nKnee deep black water under the old customs house, crates stacked on pallets, one lantern on a hook.\nPeople here: Brannock: a smuggler a head taller than Wren; hostile | Smugglers (2 of them): armed with cudgels, watching; hostile.\nThings in view: lantern.\nWays on: Trapdoor.\n</scene>";
    save("narrator-danger", profiles::prose(SLOT_NARRATOR, &narrator(&s3, note), 520, 1.0, &[]));

    // Narrator: the player tries to do something somewhere the engine didn't take them. The
    // prose must leave them where <here> says.
    let mut s7 = s.clone();
    s7.history.last_mut().unwrap().text = "I ask at the Vellum counting house where a fen surveyor might find paid work this season.".into();
    let note = "<outcome>\nWren wants to go to the Vellum counting house, but knows no way there.\n</outcome>\n<here>The Drowned Lantern</here>";
    save("narrator-here", profiles::prose(SLOT_NARRATOR, &narrator(&s7, note), 520, 1.0, &[]));
    let note = "<here>The Drowned Lantern</here>";
    let mut s8 = s.clone();
    s8.history.last_mut().unwrap().text = "I find the weir gate and watch the first boat of the day pay its toll.".into();
    save("narrator-here-no-outcome", profiles::prose(SLOT_NARRATOR, &narrator(&s8, note), 520, 1.0, &[]));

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
                // Places elsewhere the player knows of, with the town each is in.
                t(80, Kind::Place, "The Saltery", "Harrowmere"),
                t(81, Kind::Place, "Vellum Counting House", "Harrowmere"),
                t(82, Kind::Place, "Saltmarsh", "Saltmarsh"),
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
    // Asked for shorter, and asked for nothing (Rust trims the length after; the lab shows the raw answer).
    for (name, ask) in [("author-shorter", "shorter"), ("author-plain", "")] {
        let mut body = profiles::prose(SLOT_MISC, &compose::author_prompt(&s4, before, selected, "", ask), 300, 0.8, &[]);
        body["stop"] = json!(["<turn|>", "<|turn>", "</rewrite>", "<rewrite>"]);
        save(name, body);
    }

    // Epilogue: the hero died in the cellar.
    let mut s5 = s3.clone();
    s5.history.last_mut().unwrap().text = "I try to grab the lantern and swing it at him.".into();
    s5.history.push(serde_json::from_value(json!({ "id": "n9", "role": "narrator", "text": "Your fingers close on the lantern's hook, but Brannock is faster. He drives you down into the black water and holds you there, patient as a fisherman, until the struggling stops. The lantern swings on its hook. Somewhere above, the rain goes on falling on Harrowmere, and nobody hears a thing." })).unwrap());
    let epilogue_prompt = {
        let mut p = String::from(BOS);
        p += &compose::turn("system", &compose::narrator_system_with(&s5, ""));
        p += &compose::story_start();
        let st = story::StoryState::default();
        for m in &s5.history {
            p += &story::render(m, &st);
        }
        p + &compose::epilogue_request(Some("The Customs House Cellar")) + MODEL_OPEN
    };
    save("epilogue", profiles::prose(SLOT_NARRATOR, &epilogue_prompt, 1600, 1.0, &[]));

    // An ending reached this turn, then the finale epilogue when the player lets it close.
    let mut s6 = s.clone();
    s6.history.last_mut().unwrap().text = "I lay the true manifest on the council table, open at the page with Vane's signature, and say nothing at all.".into();
    let end_note = "<outcome>\nWren lays the manifest before the council: success. Every councillor sees Vane's signature.\n</outcome>\n<ending name=\"Slack Water\" kind=\"good\">Slack Water (good): the manifest reaches the council in daylight, Vane is taken in chains, and the sinkings stop.</ending>";
    save("narrator-ending", profiles::prose(SLOT_NARRATOR, &narrator(&s6, end_note), 700, 1.0, &[]));
    // The finale follows the turn that reached the ending.
    let mut s7 = s6.clone();
    s7.history.push(serde_json::from_value(json!({ "id": "n9", "role": "narrator", "text": "The council chamber goes silent. The High Councillor reads the signature twice, then signals the guards. By noon Harbormaster Vane is led down the customs house steps in chains, his good coat soaked through, and the whole quay watches him go. That night the harbor lights burn on a calm sea, and every boat that went out comes home." })).unwrap());
    let finale_prompt = {
        let mut p = String::from(BOS);
        p += &compose::turn("system", &compose::narrator_system_with(&s7, ""));
        p += &compose::story_start();
        let st = story::StoryState::default();
        for m in &s7.history {
            p += &story::render(m, &st);
        }
        p + &compose::finale_request(Some("Slack Water")) + MODEL_OPEN
    };
    save("finale", profiles::prose(SLOT_NARRATOR, &finale_prompt, 1600, 1.0, &[]));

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
    let new_life = BOS.to_string() + &compose::turn("system", &compose::narrator_system_with(&s6, "")) + &compose::new_life_request() + MODEL_OPEN;
    save("new-life", profiles::prose(SLOT_NARRATOR, &new_life, 520, 1.0, &[]));

    // Tracker: a passage with a few real changes and some that must be ignored.
    let tracker_view = crate::world::delta::TrackerView {
        time: "Day 1, 20:10".into(),
        here: Some((3, "The Drowned Lantern".into())),
        exits: vec![(2, "Harbor Street".into()), (7, "Back Alley".into())],
        nearby: vec![],
        in_town: true,
        people: vec![(11, "Oda".into(), "wary".into()), (12, "Watchman Pell".into(), "neutral".into())],
        carrying: vec![(40, "short knife".into(), 1), (41, "lockpicks".into(), 1), (42, "copper coins".into(), 6)],
        items_here: vec![(50, "ledger".into()), (51, "tallow candle".into())],
        coins: vec!["gold".into(), "silver".into(), "copper".into()],
    };
    let view = &serde_json::to_string(&tracker_view).unwrap();
    let narration = "Oda studies you for a long moment, then sighs and slides the ledger across the bar. \"Page with the blue ribbon. You didn't get it from me.\" You flip it open: every missing ship's manifest carries the same looping signature, E. Vane. Watchman Pell pushes back his chair and lumbers toward the door, muttering that he's got rounds to walk, and the cold air from Harbor Street rolls in behind him. Oda's shoulders loosen once he's gone. \"Keep the candle too,\" she says, nodding at the stub by your elbow. \"You'll want it where you're going.\" You tuck it into your coat. Outside, the bells of the harbor chapel strike nine. Maybe tomorrow you'll pay the customs house a visit.";
    save("tracker", profiles::data(SLOT_TRACKER, &compose::tracker_prompt(&s, view, narration, None), 700, 0.1, crate::world::delta::schema_for(&tracker_view)));
    // Something carried turns out to be something else.
    let reveal = "You cut the twine and unroll the oilskin by the candle. It isn't a chart at all: it's a ship's manifest, the Pale Queen's true one, every cask and crate in a clerk's tight hand, and at the bottom, Vane's looping signature.";
    let parchment_view = crate::world::delta::TrackerView { carrying: vec![(40, "short knife".into(), 1), (43, "oilskin-wrapped parchment".into(), 1)], ..tracker_view.clone() };
    save("tracker-identify", profiles::data(SLOT_TRACKER, &compose::tracker_prompt(&s, &serde_json::to_string(&parchment_view).unwrap(), reveal, None), 400, 0.1, crate::world::delta::schema_for(&parchment_view)));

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
        // Doing something at a place that isn't here is going there first.
        ("interpreter-implied-watch", "I find the weir gate and watch the first boat of the day pay its toll."),
        ("interpreter-implied-ask", "I ask at the counting house where a fen surveyor might find paid work this season."),
        ("interpreter-implied-buy", "I buy a hot pie and a mug of beer at the coach yard, and pay what they ask."),
        ("interpreter-implied-pay-here", "I settle my tab with Oda and head out to Harbor Street."),
        ("interpreter-craft", "I sit by the fire and carve a fishing hook out of the gull bone I picked up on the beach."),
        ("interpreter-hire-look", "I look around the room for someone willing to sign on as a deckhand for a few days."),
        ("interpreter-attack-whoever", "I finish whatever is still coming at me, then put my back to the wall and listen."),
        // Kinds of turn the model got wrong in playtest 4, against places it knows by id.
        ("interpreter-known-spot", "I shake the rain off my coat and push into the Saltery for something hot to eat."),
        ("interpreter-sleep", "I pay Oda for a bed upstairs, bolt the door behind me and sleep until morning."),
        ("interpreter-hop", "I hop down off the bar stool, stretch my back and take a long look around the room."),
        ("interpreter-mention", "I tell Oda the Saltery does a better stew than she does, and grin at her."),
        ("interpreter-head-back", "Enough of this. I head back to the Vellum Counting House to ask about the manifests."),
    ] {
        let user = format!("<state>\n{}\n</state>\n<story>\n{story8}\n</story>\n<player>\n{}\n</player>", lab_scene.to_json(), crate::world::speech::without(said));
        save(name, profiles::data(1, &(compose::interpreter_prefix() + &compose::turn("user", &user) + MODEL_OPEN), 300, 0.1, lab_scene.schema()));
    }
    // Going somewhere in town by name, and ordering with words from someone who sells, built
    // the way the app builds them (interpreter_prompt, <said> only when someone here trades).
    for (name, said, speech_only) in [
        ("interpreter-walk", "I go to the ironmonger's stall and ask the price of a hatchet, a whetstone and two pitch torches.", false),
        ("interpreter-order", "I wave Oda over and say \"One bowl of stew and a small beer. What do I owe you?\" I count my coppers on the table.", false),
        ("interpreter-order-words", "\"One bowl of stew and a small beer, Oda. What do I owe you?\"", true),
    ] {
        let mut sc = lab_scene.clone();
        sc.trades = true;
        sc.speech_only = speech_only;
        let mut st = s.clone();
        st.history.push(serde_json::from_value(json!({ "id": "p9", "role": "player", "text": said })).unwrap());
        let words = crate::world::speech::spoken(said);
        save(name, profiles::data(1, &compose::interpreter_prompt(&st, &sc.to_json(), said, &words), 300, 0.1, sc.schema()));
    }
    // Performer: react, then a fight plan, in the shapes cast_block and fight_block write.
    let cast = "<cast>\n<character id=\"11\" name=\"Oda\">\nPersonality: Dry, careful, loyal to her regulars, hates trouble in her tavern, quietly brave when it counts.\nGoals: Keep the Lantern running; Protect her nephew, who crews on the harbor boats\nDoing: Tending bar.\nToward Wren: somewhat trusts them, is fond of them, doesn't fear them.\nRemembers: Wren always paid her tab, even the month she was broke.\nKnows about Wren: nothing beyond their own dealings\n</character>\n<character id=\"12\" name=\"Watchman Pell\">\nPersonality: Lazy, vain, resentful of anyone who makes him look small. Takes small bribes.\nGoals: Get through his shift; Get promoted without working for it\nDoing: Drinking on duty.\nToward Wren: doesn't trust them, has no feelings for them, doesn't fear them.\nRemembers: nothing about Wren yet\nKnows about Wren: nothing beyond their own dealings\n</character>\n</cast>";
    let happened = "<happened>\nHow it turned out: Wren tries to steal the ledger: failure. Oda and Watchman Pell saw it.\nNarration: Oda's hand clamps over yours, hard. \"That's mine,\" she says, loud enough that the room goes quiet. In the corner, Pell is already on his feet, grinning like it's his birthday.\n</happened>";
    let perform = |job: &str| compose::performer_prompt(&s, job);
    save("performer-react", profiles::data(SLOT_MISC, &perform(&format!("<react/>\n<time>Day 1, 20:10</time>\n{cast}\n{happened}")), 600, 0.4, crate::world::minds::react_schema(&[11, 12])));
    let fight = "<opponents>\nid 1: Wren, wounded\n</opponents>\n<fighters>\nid 12: Watchman Pell, unhurt. Abilities: none\n</fighters>";
    save(
        "performer-fight",
        profiles::data(SLOT_MISC, &perform(&format!("<fight/>\n<time>Day 1, 20:12</time>\n{cast}\n{fight}")), 300, 0.4, crate::world::tactics::fight_schema(&[12], &[1], &[])),
    );

    // Cartographer: the opening scene, a place ahead of the player, a journey, an encounter.
    save("cartographer-start", profiles::data(SLOT_BUILDER, &compose::cartographer_start_prompt(&s, &[]), 1600, 0.6, crate::world::build::start_schema()));
    let budget = crate::world::build::Budget { people_max: 3, hostiles: 1, hostile_tier: 3, items_max: 4, features_max: 3, exits_min: 1, exits_max: 3, hidden: 1 };
    let place = "<place name=\"Old Customs House\" kind=\"building\" danger=\"4\" wealth=\"poor\">\nA shuttered stone customs house above the harbor, closed for years.\nPart of Harrowmere (settlement): A rain soaked harbor town on a cold northern coast.\nAlready connected to: Harbor Street\n</place>";
    // A place is three calls in one conversation (Ai::build_place): the place and its ways on,
    // its people, then what's in it. The later stages are dumped after canned earlier answers,
    // the way the app sends them after the real ones.
    use crate::world::build as wb;
    let stage1 = compose::cartographer_build_prompt(&s, place, &budget, "");
    save("cartographer-build", profiles::data(SLOT_BUILDER, &stage1, budget.place_tokens(), 0.6, wb::build_place_schema(&budget)));
    let answer1 = r#"{"place":{"light":"dark","summary":"A shuttered stone customs house above the harbor, closed for years. Dust lies thick on the counting tables, and the air smells of brine and old paper."},"exits":[{"name":"Flooded Cellars","kind":"room","way":"stairs","summary":"Low vaulted cellars under the customs house, knee deep in seawater.","hidden":4}]}"#;
    let stage2 = compose::cartographer_next(&stage1, answer1, "<people/>");
    save("cartographer-build-people", profiles::data(SLOT_BUILDER, &stage2, budget.people_tokens(), 0.6, wb::build_people_schema(&budget)));
    let again = compose::avoiding(&stage2, &["Elara".into(), "Kaelen".into()]);
    save("cartographer-build-people-avoid", profiles::data(SLOT_BUILDER, &again, budget.people_tokens(), 0.6, wb::build_people_schema(&budget)));
    let answer2 = r#"{"people":[{"name":"Lookout","what":"A wiry smuggler posted to watch the stairs.","doing":"Sitting on a crate in the dark, whittling.","tier":3,"attitude":"hostile","hostile":true,"hidden":true,"trade":[],"personality":"","goals":[],"abilities":[]}]}"#;
    let stage3 = compose::cartographer_next(&stage2, answer2, "<things/>");
    save("cartographer-build-things", profiles::data(SLOT_BUILDER, &stage3, budget.things_tokens(), 0.6, wb::build_things_schema(&budget, 1)));
    let from = "<place name=\"Harrowmere\" kind=\"settlement\" danger=\"2\" wealth=\"poor\">\nA rain soaked harbor town on a cold northern coast.\n</place>";
    save("cartographer-journey", profiles::data(SLOT_BUILDER, &compose::cartographer_journey_prompt(&s, from, "Saltmarsh", "cart", &["Harrowmere".into(), "Harbor Street".into()]), 700, 0.5, crate::world::build::journey_schema()));
    let inn = "<place name=\"The Drowned Lantern\" kind=\"building\" danger=\"2\" wealth=\"poor\">\nA dockside tavern with low beams.\n</place>\n<place name=\"Harrowmere\" kind=\"settlement\" danger=\"2\" wealth=\"poor\">\nA rain soaked harbor town on a cold northern coast.\n</place>";
    save("cartographer-journey-nearby", profiles::data(SLOT_BUILDER, &compose::cartographer_journey_prompt(&s, inn, "the weigh house", "walk", &["Harrowmere".into(), "Harbor Street".into()]), 700, 0.5, crate::world::build::journey_schema()));
    // A destination the Codex puts in this town, named the way a player would: a short walk.
    save("cartographer-journey-lore", profiles::data(SLOT_BUILDER, &compose::cartographer_journey_prompt(&s, inn, "the Half Tide", "walk", &["Harrowmere".into(), "Harbor Street".into()]), 700, 0.5, crate::world::build::journey_schema()));
    // Building a place the Codex describes: its people by name.
    let tide = "<place name=\"The Half Tide\" kind=\"building\" danger=\"2\" wealth=\"poor\">\nA cheap inn on the quay.\nPart of Harrowmere (settlement): A rain soaked harbor town on a cold northern coast.\nAlready connected to: Harbor Street\n</place>";
    let lore = compose::lore_about(&s, &["The Half Tide"], 3);
    let tide1 = compose::cartographer_build_prompt(&s, tide, &budget, &lore);
    let tide_answer = r#"{"place":{"light":"dim","summary":"A cheap inn on the quay, all tar smoke and wet wool, with a ladder to a loft of bunks."},"exits":[]}"#;
    let tide2 = compose::cartographer_next(&tide1, tide_answer, "<people/>");
    save("cartographer-build-lore-people", profiles::data(SLOT_BUILDER, &tide2, budget.people_tokens(), 0.6, wb::build_people_schema(&budget)));
    let enc = crate::world::map::Encounter { rarity: crate::world::referee::Rarity::Uncommon, nature: crate::world::map::Nature::Hostile, threat_tier: 3, danger: 3, terrain: "hills".into(), at_night: true, camping: true };
    let moors = "<place name=\"The Grey Moors\" kind=\"wilds\" danger=\"3\" wealth=\"poor\">\nOpen hills of heather and peat between Harrowmere and Saltmarsh.\n</place>";
    save("cartographer-encounter", profiles::data(SLOT_BUILDER, &compose::cartographer_encounter_prompt(&s, &enc, moors), 400, 0.6, crate::world::build::encounter_schema(&enc)));
    // Archivist: the story's threads after an exchange.
    let threads = "<threads>\nid 4: [objective, Brannoc] Find out what sank the Merrow's Luck and report back to Brannoc (due Day 3, 18:00, in about 2 days)\nid 5: [debt, Oda] Owes Oda for a month of drinks\n</threads>";
    let passage = format!("<story>\n{}\n\nWren: \"Who signs them?\"\n\nHarrowmere: {narration}\n</story>", compose::transcript(&s, &s.history[..3], 3));
    save(
        "archivist-threads",
        profiles::data(SLOT_MISC, &compose::archivist_prompt(&s, &format!("<time>Day 1, 21:00</time>\n{threads}\n{passage}")), 500, 0.2, crate::world::threads::keeper_schema(&[4, 5])),
    );
    // Recap: the player's "Previously" card.
    let recap_job = format!("<now time=\"Day 1, 21:00\" place=\"The Drowned Lantern\" condition=\"unhurt\"/>\n{}\n<story>\n{}\n</story>", threads.replace("id 4: ", "- ").replace("id 5: ", "- "), compose::transcript(&s, &s.history, 10));
    save("recap", profiles::prose(SLOT_MISC, &compose::recap_prompt(&s, &recap_job), 300, 0.6, &[]));
    // Recap of a story that's over: the death, then the epilogue.
    let mut over = s5.clone();
    over.history.push(serde_json::from_value(json!({ "id": "ep", "role": "narrator", "text": canned, "epilogue": true })).unwrap());
    let over_job = format!("<ended/>\n<now time=\"Day 4, 06:00\" place=\"The Customs House Cellar\" condition=\"dead\"/>\n<story>\n{}\n</story>", compose::exchange(&over, &over.history, 1800));
    save("recap-ended", profiles::prose(SLOT_MISC, &compose::recap_prompt(&over, &over_job), 300, 0.6, &[]));

    // Developer.
    let dev_in = "<period from=\"Day 1\" to=\"Day 5\"/>\n<places>\n<place id=\"1\" name=\"Harrowmere\" kind=\"town\" wealth=\"poor\" prosperity=\"falling\" unrest=\"simmering\" danger=\"moderate\" held_by=\"the harbor council\">Recent: a third ship lost on a calm night. Open threads: who is sinking the ships; the fishing fleet selling boats.</place>\n<place id=\"2\" name=\"Saltmarsh\" kind=\"village\" wealth=\"modest\" prosperity=\"steady\" unrest=\"calm\" danger=\"low\" held_by=\"no one\">Recent: wool traders who used the Merrow's Luck are looking for another ship.</place>\n</places>\n<factions>\n<faction id=\"20\" name=\"The Gray Tide\" kind=\"smugglers\" strength=\"moderate\">Goals: keep sinking insured ships quietly. Conflicts: none known in public.</faction>\n<faction id=\"21\" name=\"Harrowmere Watch\" kind=\"town watch\" strength=\"weak\">Goals: keep the peace cheaply. Conflicts: underpaid, half of them bribed.</faction>\n</factions>\n<previous>First report.</previous>\n<deeds>A courier named Wren was seen asking questions about the Merrow's Luck at the Drowned Lantern.</deeds>";
    save("developer", profiles::data(SLOT_MISC, &compose::developer_prompt(&s, dev_in), 900, 0.5, crate::world::developer::dev_schema(&[1, 2], &[20, 21])));
    // Scenarist: a scenario card's hidden sections.
    let sections = "Goal: Find out who is sinking the ships and stop them.\nMilestones:\n- Get hold of the harbormaster's manifests.\n- Expose him to the council (secret until then).\nEndings:\n- Good: the harbormaster is arrested or dead and the sinkings stop.\n- Failure: a fourth ship goes down.\nTimeline:\n- Day 4, evening: a fourth ship sinks in calm water.";
    save("scenarist", profiles::data(SLOT_MISC, &compose::scenarist_prompt(&s, sections), 1500, 0.2, crate::world::scenario::scenario_schema()));
    // An ending with a deadline and one that can come about two ways.
    let either = "Goal: Get the true manifest of the Pale Queen to the Registry.\nEndings:\n- Slack Water (good): the true manifest is in Wren's hands before the sixth day.\n- The Undertow Takes (failure): the sixth day dawns and Wren still doesn't have the manifest, or Maud Sandever dies.";
    save("scenarist-either", profiles::data(SLOT_MISC, &compose::scenarist_prompt(&s, either), 1500, 0.2, crate::world::scenario::scenario_schema()));

    // Crafter: the player's sheet.
    save("crafter-character", profiles::data(SLOT_MISC, &compose::crafter_prompt(&s, "Wren", PLAYER), 600, 0.3, crate::world::build::sheet_schema()));
    // Crafter: an opening that says what they carry and how much money they have.
    let mut so = s.clone();
    so.history = vec![serde_json::from_value(json!({ "id": "intro", "role": "narrator", "text": "The carrier's wagon rattles across the bridge at dusk. You have a letter of introduction you never delivered, four coppers, a knife and no plan." })).unwrap()];
    save("crafter-opening", profiles::data(SLOT_MISC, &compose::crafter_prompt(&so, "Bram", "Bram Otlee, a drifter in his thirties, handy with knots and tallies."), 600, 0.3, crate::world::build::sheet_schema()));
    // Tracker: pay handed over with the sum named, and pay counted out with no sum.
    let pay_view = crate::world::delta::TrackerView { people: vec![(11, "Oda".into(), "wary".into())], ..tracker_view.clone() };
    for (name, text) in [
        ("tracker-pay-named", "Oda wipes her hands, then presses three coppers into your palm for the morning's work."),
        ("tracker-pay-counted", "Oda counts the coins out one by one into your palm: one, two, three. Then she goes back to her mugs."),
    ] {
        save(name, profiles::data(SLOT_TRACKER, &compose::tracker_prompt(&s, &serde_json::to_string(&pay_view).unwrap(), text, None), 400, 0.1, crate::world::delta::schema_for(&pay_view)));
    }
    // Tracker: a band arriving together is one entry with its count.
    let band_view = crate::world::delta::TrackerView { people: vec![], items_here: vec![], ..tracker_view.clone() };
    let band = "Darya Kiln steps out onto the foreman's porch. Behind her, five of her men set down their shovels and pick up iron-shod clubs.";
    save("tracker-band", profiles::data(SLOT_TRACKER, &compose::tracker_prompt(&s, &serde_json::to_string(&band_view).unwrap(), band, None), 400, 0.1, crate::world::delta::schema_for(&band_view)));
    // Tracker: the passage walks the player somewhere in town ("go"): a spot in view, a spot the
    // world doesn't have yet, and a walk only planned, which stays out.
    let walk_view = crate::world::delta::TrackerView { nearby: vec![(9, "Pilot Brotherhood Hall".into()), (10, "Chandlers' Row".into())], ..tracker_view.clone() };
    for (name, text) in [
        ("tracker-go-nearby", "You leave the Lantern behind and climb the north stair. At the top, the Pilot Brotherhood Hall's doors stand open, and you step inside out of the wind."),
        ("tracker-go-new", "You make your way along the quay to the weigh house, a squat grey building with barred windows. The weighmaster looks up from his manifests."),
        ("tracker-go-planned", "Oda tells you the chandler on Chandlers' Row might have rope. You thank her and finish your drink, thinking you'll head there in the morning."),
    ] {
        save(name, profiles::data(SLOT_TRACKER, &compose::tracker_prompt(&s, &serde_json::to_string(&walk_view).unwrap(), text, None), 400, 0.1, crate::world::delta::schema_for(&walk_view)));
    }
    // The retry after Rust refuses a walk to a place the passage never named.
    let wrong = r#"{"changes":[{"op":"go","quote":"make your way along the quay to the weigh house","to":10}]}"#;
    let why = "change 1: the passage doesn't name Chandlers' Row; if it names another place, give that as \"place\"";
    let text = "You make your way along the quay to the weigh house, a squat grey building with barred windows. The weighmaster looks up from his manifests.";
    save("tracker-go-new-retry", profiles::data(SLOT_TRACKER, &compose::tracker_prompt(&s, &serde_json::to_string(&walk_view).unwrap(), text, Some((wrong, why))), 400, 0.1, crate::world::delta::schema_for(&walk_view)));
    // Tracker: sleep the passage carries the player through, sleep only planned, and a long scene
    // that takes time without naming it.
    for (name, text) in [
        ("tracker-sleep", "You climb the ladder to the loft, pull the damp blanket over your shoulders and sleep like the dead. When you wake, grey morning light is leaking through the shutters and the gulls are at it again."),
        ("tracker-sleep-planned", "Oda nods at the stairs. \"Bed's made if you want it.\" You tell her you'll turn in once you've finished your drink, and sit a while longer listening to the rain."),
        ("tracker-scene-time", "Oda keeps your cup full and her voice low. She tells you about the manifests, the clerk who signs them, the cargo that never matches its papers. You ask, she answers, she asks, you answer; the fire burns down to coals and the room empties around you, one drinker at a time, until only the two of you and the rain are left."),
    ] {
        save(name, profiles::data(SLOT_TRACKER, &compose::tracker_prompt(&s, &serde_json::to_string(&tracker_view).unwrap(), text, None), 400, 0.1, crate::world::delta::schema_for(&tracker_view)));
    }
    // WUPI (the assistant).
    for (name, body) in super::wupi::lab_requests(&[]) {
        save(name, body);
    }
}
