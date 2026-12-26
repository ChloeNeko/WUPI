use super::*;
use crate::ai::{Paths, SLOT_BUILDER, queue};
use crate::world::{World, build::BuildIn, referee::Referee};
use std::sync::Arc;

fn scene() -> StartIn {
    serde_json::from_value(json!({
        "place":{"name":"West Hall","summary":"Silas serves coffee to Mira."},
        "people":[
            {"name":"Wren","what":"The player character","personality":"Quiet."},
            {"name":"Silas","what":"a coffee seller","doing":"Grinding beans","trade":["drink"],"goals":["Help Mira."],"personality":"Quiet and precise."},
            {"name":"Mira","what":"a courier","doing":"Watching Silas","goals":["Pay Silas before sundown."]}
        ],
        "items":[
            {"name":"Player's jacket","holder":1},
            {"name":"coffee","category":"drink","holder":2,"for_sale":true},
            {"name":"key","what":"Silas's old key","holder":3},
            {"name":"map","holder":null}
        ],
        "features":[{"name":"Silas's counter","what":"A scarred countertop."}],
        "exits":[{"name":"North Road","summary":"Silas uses this road."}]
    }))
    .unwrap()
}

#[test]
fn removing_player_preserves_owners_and_renaming_preserves_every_other_field() {
    let mut start = scene();
    let existing = vec!["Wren".to_owned()];
    // Written by the author or not, the player is never renamed.
    assert_eq!(start_repairs(&start.people, &existing, "Wren", "wren").len(), 1);
    let jobs = start_repairs(&start.people, &existing, "", "Wren");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].index, 1);
    for change in apply(&mut start.people, &existing, &jobs, &["Lucan".to_owned()]) {
        change.opening(&mut start);
    }
    start.exclude_player("wren");
    assert_eq!(start.people.len(), 2);
    assert_eq!(start.people[0].personality, "Quiet and precise.");
    assert_eq!(start.people[1].goals, ["Pay Lucan before sundown."]);
    assert_eq!(start.items[1].what, "Lucan's old key");
    assert_eq!(start.items.iter().map(|i| i.holder).collect::<Vec<_>>(), [Some(1), Some(2), None]);
    assert_eq!(start.features[0].name, "Lucan's counter");
    assert_eq!(start.exits[0].summary, "Lucan uses this road.");
    assert_eq!(start.place.summary, "Lucan serves coffee to Mira.");
    let w = World::in_memory().unwrap();
    let player = w.add_entity("player", "Wren", None, 2).unwrap();
    let loc = w.apply_start(&mut Referee::seeded(7), player, &start).unwrap();
    assert_eq!(w.people_names().unwrap().len(), 3);
    let note = w.scene_note(loc).unwrap();
    assert!(note.contains("coffee for about") && !note.contains("jacket") && !note.contains("Silas"), "{note}");
}

#[test]
fn author_names_are_kept_and_bad_suggestions_do_not_trigger_another_draw() {
    let mut start = scene();
    assert!(repairs(&start.people, &[], "<member name=\"Silas\">").is_empty());
    let jobs = repairs(&start.people, &[], "Silaswood");
    for name in ["Mira", "Elara", "Mira Frost", "<bad>", ""] {
        let mut cast = start.people.clone();
        apply(&mut cast, &[], &jobs, &[name.to_owned()]);
        assert_eq!(cast[1].name, "Coffee seller");
        assert_eq!(cast[2].name, "Mira");
    }
    start.people[1].name = "Mira".into();
    let jobs = repairs(&start.people, &[], "");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].index, 2);
    assert!(!jobs[0].unique);
    apply(&mut start.people, &[], &jobs, &["Rhea".into()]);
    assert_eq!(start.people[1].goals, ["Help Mira."]);
}

#[test]
#[ignore]
fn replay_place_retries() {
    // Inspect the structured output of the supplied session offline. No
    // prompt, personal text or model response is sent to a server.
    let log = std::fs::read_to_string(std::env::var_os("WUPI_PLACE_LOG").unwrap()).unwrap();
    let output = |call: usize| {
        let header = format!("├─ call #{call} output");
        log.lines().skip_while(|l| !l.ends_with(&header)).nth(1).unwrap()
    };
    let mut start: StartIn = serde_json::from_str(output(46)).unwrap();
    let player = start.people.iter().find(|p| p.what.starts_with("The player character")).unwrap().name.clone();
    let existing = vec![player.clone()];
    start.exclude_player(&player);
    assert!(repairs(&start.people, &existing, "").is_empty());
    assert_eq!(start.people.len(), 1);
    assert_eq!(start.items[0].holder, Some(1));
    for (call, n) in [(7, 1), (51, 2)] {
        let mut place: BuildIn = serde_json::from_str(output(call)).unwrap();
        let jobs = repairs(&place.people, &existing, "");
        assert_eq!(jobs.len(), n);
        let before = place.people.clone();
        apply(&mut place.people, &existing, &jobs, &["Hester".to_string(), "Tobin".to_string()]);
        assert!(repairs(&place.people, &existing, "").is_empty());
        assert_eq!(before.len(), place.people.len());
        for (old, new) in before.iter().zip(place.people.iter()) {
            assert!(
                old.tier == new.tier && old.trade == new.trade && old.hostile == new.hostile && old.abilities.len() == new.abilities.len() && old.goals.len() == new.goals.len()
            );
        }
    }
}

#[tokio::test]
#[ignore]
async fn lab_place_names_live() {
    let dir = std::env::temp_dir().join(format!("wupi-place-lab-{}", profiles::seed()));
    let var = |k: &str| std::env::var(k).unwrap().into();
    let paths = Paths::resolve(dir, None, Some((var("WUPI_LAB_EXE"), var("WUPI_LAB_MODEL"), var("WUPI_LAB_EMBED")))).unwrap();
    let ai = Ai::start(paths).unwrap();
    struct Stop(Arc<Ai>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.engine.stop();
        }
    }
    let _stop = Stop(ai.clone());
    ai.engine.narrator.ready().await.unwrap();
    let s: compose::StoryIn = serde_json::from_value(json!({
        "chatId":"place-test","card":{"kind":"world","name":"Westport","description":"A quiet harbor town. The West Hall cafe has a coffee seller and a visiting courier."},
        "player":{"name":"Wren"},"profile":{},"history":[
            {"role":"narrator","id":"intro","text":"You stand in East Square outside the West Hall cafe. A flower vendor smiles."},
            {"role":"player","id":"p1","text":"I walk into the West Hall cafe."}
        ]
    }))
    .unwrap();
    let slot = SLOT_BUILDER;
    let budget = build::roll_budget(&mut Referee::seeded(2), "building", 0, 2).hurried();
    let p = compose::cartographer_build_prompt(&s, "<place>West Hall cafe</place>", &budget, "");
    let prompt = compose::cartographer_next(&p, r#"{"place":{"light":"bright","summary":"A harbor cafe serving coffee."},"exits":[]}"#, "<people/>");
    let mut cast = scene().people;
    cast.remove(0);
    let mut answer = json!({"people":cast}).to_string();
    // Both alternatives start with the same prior conversation in the slot.
    for old in [true, false] {
        let warm = json!({"prompt":format!("{prompt}{answer}"),"id_slot":slot,"n_predict":0,"cache_prompt":true});
        llama::complete(&ai.http, &ai.engine.narrator, warm).await.unwrap();
        let t = std::time::Instant::now();
        if old {
            let again = compose::avoiding(&prompt, &["Silas".to_owned()]);
            let mut body = profiles::data(slot, &again, budget.people_tokens(), 0.6, build::build_people_schema(&budget));
            body["seed"] = json!(7000);
            let output = llama::complete(&ai.http, &ai.engine.narrator, body).await.unwrap();
            let retry: BuildIn = serde_json::from_str(&output).unwrap();
            eprintln!("Full cast retry: {} ms for {} people", t.elapsed().as_millis(), retry.people.len());
        } else {
            ai.fix_people(queue::TURN, slot, &prompt, &mut answer, &["Wren".into()], &mut cast).await;
            eprintln!("Names only: {} ms. Replacement: {}", t.elapsed().as_millis(), cast[0].name);
            let repaired: BuildIn = serde_json::from_str(&answer).unwrap();
            assert_eq!(repaired.people.len(), 2);
            assert!(!answer.contains("Silas"));
            assert_eq!(repaired.people[1].name, "Mira");
            assert_eq!(repaired.people[0].trade, ["drink"]);
        }
    }
    let now = std::time::Instant::now();
    let outcome = ai.resolve_turn(&s).await.unwrap().unwrap();
    eprintln!("Synthetic first turn: {}ms", now.elapsed().as_millis());
    let world = ai.world(&s.chat_id).unwrap();
    let w = super::super::lock(&world);
    let player = w.player().unwrap().unwrap();
    let at = w.entity_location(player).unwrap().unwrap();
    eprintln!("Destination: {}", w.location_name(at).unwrap());
    assert!(w.is_built(at).unwrap());
    assert!(!outcome.note.is_empty());
    assert_eq!(w.people_names().unwrap().iter().filter(|n| n.as_str() == "Wren").count(), 1);
}

#[test]
fn someone_met_on_the_road_keeps_everything_but_a_clashing_name() {
    let met = |name: &str, kind: &str, count: i32| -> EncounterIn {
        serde_json::from_value(json!({"name":name,"kind":kind,"count":count,"what":"A peddler with a mule","doing":"Garrick mends a strap","attitude":"wary","approach":"Garrick lifts a hand."})).unwrap()
    };
    let existing = vec!["Garrick Stone".to_owned(), "Road Warden".to_owned()];
    let mut x = met("Garrick", "person", 1);
    let mut cast = encounter_cast(&x).unwrap();
    let jobs = road_repairs(&cast, &existing, "");
    assert_eq!(jobs.len(), 1);
    let changes = apply(&mut cast, &existing, &jobs, &["Tobin".into()]);
    rename_encounter(&mut x, &cast, &changes);
    assert_eq!((x.name.as_str(), x.what.as_str(), x.doing.as_str(), x.approach.as_str()), ("Tobin", "A peddler with a mule", "Tobin mends a strap", "Tobin lifts a hand."));
    assert_eq!(x.attitude, "wary");
    // A description isn't a name, a fresh name is left alone, and a group has no name to clash.
    for fine in [met("Road Agent", "person", 1), met("Hester", "person", 1)] {
        assert!(road_repairs(&encounter_cast(&fine).unwrap(), &existing, "").is_empty(), "{}", fine.name);
    }
    assert!(encounter_cast(&met("Garrick", "group", 4)).is_none());
}
