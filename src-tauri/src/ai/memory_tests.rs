use super::*;

fn story(history: Value) -> StoryIn {
    serde_json::from_value(json!({
        "chatId":"memory","card":{"kind":"world","name":"Forest","description":""},
        "player":{"name":"Wren"},"profile":{},"history":history
    }))
    .unwrap()
}

fn lab(tag: &str) -> (Arc<Ai>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("wupi-{tag}-{}-{}", std::process::id(), profiles::seed()));
    (Ai::start(Paths::online(dir.clone())).unwrap(), dir)
}

#[tokio::test]
async fn long_campaign_survives_reopen_edits_resets_and_deletion() {
    let (ai, dir) = lab("campaign");
    let mut s = story(json!([]));
    for i in 0..2100 {
        for (id, role, text) in [
            (format!("p{i}"), "player", format!("I visit the market on street {i}.")),
            (format!("n{i}"), "narrator", format!("At stall {i} the merchant weighs spices. ").repeat(12)),
        ] {
            s.history.push(serde_json::from_value(json!({"id":id,"role":role,"text":text})).unwrap());
        }
    }
    s.history[0].text = "I hide the sapphire.".into();
    s.history[1].text = "The moonstone is under a floorboard in the mill.".into();
    s.history[4199].text = "The blacksmith locks the emerald in a vault.".into();
    let world = ai.world(&s.chat_id).unwrap();
    {
        let w = lock(&world);
        w.ensure_player("Wren", "Forest").unwrap();
        w.set_now(3081).unwrap();
    }
    let started = std::time::Instant::now();
    ai.sync_memory(&s).unwrap();
    let initial = started.elapsed();
    let started = std::time::Instant::now();
    ai.sync_memory(&s).unwrap();
    eprintln!("4200 messages: initial {:?}, unchanged {:?}", initial, started.elapsed());
    let old_id = {
        let w = lock(&world);
        assert_eq!(w.memory_turns("turn").unwrap().len(), 2100);
        let hits = w.recall("moonstone", None, 1, &Default::default()).unwrap();
        assert_eq!(hits[0].when(), "earlier, time unknown");
        hits[0].id
    };
    drop(world);
    drop(ai);
    let ai = Ai::start(Paths::online(dir.clone())).unwrap();
    let world = ai.world(&s.chat_id).unwrap();
    s.history.push(serde_json::from_value(json!({"id":"p2100","role":"player","text":"Where is the moonstone?"})).unwrap());
    ai.sync_world(&s).unwrap();
    for q in [Query::default(), Query { vec: Some(vec![0.1; 768]), base: Some(0.99) }] {
        let found = ai.recall_for(&s, 4100, &[], &q);
        assert!(found.memories.iter().any(|m| m.text.contains("floorboard")));
    }
    let prompt = ai.narrator_prompt(&s, Open::Reply, None, &Query::default()).await;
    assert!(prompt.contains("<memory when=\"earlier, time unknown\">"));
    assert!(prompt.contains("The moonstone is under a floorboard in the mill."));
    assert!(prompt.contains("The blacksmith locks the emerald"));
    assert!(!prompt.contains("At stall 12 the merchant"));
    assert_eq!(prompt, ai.narrator_prompt(&s, Open::Reply, None, &Query::default()).await);
    s.history[0].text = "I hide a diamond.".into();
    ai.sync_world(&s).unwrap();
    let hits = |word: &str| lock(&world).recall(word, None, 5, &Default::default()).unwrap();
    assert!(hits("sapphire").is_empty());
    assert_eq!(hits("diamond").len(), 1);
    let revised = ai.narrator_prompt(&s, Open::Reply, None, &Query::default()).await;
    assert!(!revised.contains("sapphire"));
    assert!(revised.contains("diamond") && revised.contains("floorboard"));
    assert_eq!(revised, ai.narrator_prompt(&s, Open::Reply, None, &Query::default()).await);
    s.history[1].text = "The ruby is in a reed basket.".into();
    ai.sync_world(&s).unwrap();
    assert!(hits("moonstone").is_empty());
    let ruby = hits("ruby")[0].id;
    assert_ne!(old_id, ruby);
    let newest = hits("emerald")[0].clone();
    assert_eq!(newest.at, 3081);
    assert_eq!(newest.place.as_deref(), Some("Forest"));
    {
        let w = lock(&world);
        w.wupi_edit_memory(newest.id, "The jade is in a vault.", None).unwrap();
        w.wupi_forget_memory(ruby).unwrap();
        w.set_memory_vector(old_id, "stale", &[0.2; 768]).unwrap();
        w.set_memory_vector(newest.id, &newest.text, &[0.2; 768]).unwrap();
        assert_eq!(w.db.query_row("SELECT count(*) FROM memories_vec", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        w.set_now(6000).unwrap();
        w.reset_memory().unwrap();
    }
    ai.sync_world(&s).unwrap();
    assert!(hits("ruby").is_empty());
    assert!(hits("emerald").is_empty());
    let corrected = hits("jade")[0].clone();
    assert_eq!(corrected.at, 3081);
    assert_eq!(corrected.place, newest.place);
    lock(&world).set_memory_vector(corrected.id, &corrected.text, &[0.3; 768]).unwrap();
    assert!(hits("jade")[0].sim.is_none());
    assert_eq!(lock(&world).recall("", Some(&[0.3; 768]), 1, &Default::default()).unwrap()[0].text, corrected.text);
    s.history.truncate(4001);
    ai.sync_world(&s).unwrap();
    assert!(hits("jade").is_empty());
    assert!(lock(&world).recall("", Some(&[0.3; 768]), 1, &Default::default()).unwrap().is_empty());
    drop(world);
    drop(ai);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn replay_and_ooc_keep_time_consistent() {
    let (ai, dir) = lab("replay");
    let mut s = story(json!([{"id":"p","role":"player","text":"Two days later, I leave."}]));
    s.systems = systems::Systems { world: true, engine_narrator: true, scenario: true, time: true, ..Default::default() };
    let db = ai.world(&s.chat_id).unwrap();
    {
        let w = lock(&db);
        let pid = w.ensure_player("Wren", "Forest").unwrap();
        w.set_meta(&format!("crafted:{pid}"), "1").unwrap();
        w.set_scenario("sample", serde_json::from_value(json!({"endings":[{"name":"Too late","kind":"failure","when":[{"kind":"day","value":2}]}]})).unwrap()).unwrap();
    }
    for (text, day) in [("Two days later, I leave.", 3), ("Three days later, I leave.", 4), ("Two days later, I leave.", 3)] {
        s.history[0].text = text.into();
        ai.sync_world(&s).unwrap();
        let outcome = ai.resolve_turn(&s).await.unwrap();
        let prompt = ai.narrator_prompt(&s, Open::Reply, outcome.as_ref(), &Query::default()).await;
        assert!(prompt.contains(&format!("Day {day}, 08:00")));
        assert_eq!(lock(&db).now().unwrap(), (day - 1) * 1440 + 480);
        assert!(lock(&db).meta("ending").unwrap().is_some());
    }
    s.history[0].text = "OOC: Could we skip two days?".into();
    ai.sync_world(&s).unwrap();
    ai.resolve_turn(&s).await.unwrap();
    assert_eq!(lock(&db).now().unwrap(), 480);
    assert!(lock(&db).meta("ending").unwrap().is_none());
    s.history.push(serde_json::from_value(json!({"id":"o","role":"player","text":"OOC: What happens the next day?"})).unwrap());
    s.systems.referee = true;
    ai.sync_world(&s).unwrap();
    let before = lock(&db).journal_end().unwrap();
    ai.resolve_turn(&s).await.unwrap();
    assert_eq!(lock(&db).journal_end().unwrap(), before);
    s.history.push(serde_json::from_value(json!({"id":"r","role":"narrator","text":"An imaginary dragon attacks."})).unwrap());
    ai.sync_memory(&s).unwrap();
    assert!(compose::ooc_turn(&s));
    assert!(lock(&db).recall("dragon", None, 5, &Default::default()).unwrap().is_empty());
    assert!(compose::exchange(&s, 2..3, 200).is_empty());
    s.history.push(serde_json::from_value(json!({"id":"follow","role":"player","text":"What is it?"})).unwrap());
    assert!(!query_text(&s).contains("dragon"));
    assert!(!story::scan_text(&s, 3).contains("dragon"));
    drop(db);
    drop(ai);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn long_notebook_preserves_outcomes_and_pending_corrections_across_reopen() {
    let dir = std::env::temp_dir().join(format!("wupi-notes-{}-{}", std::process::id(), profiles::seed()));
    let mut store = story::Stories::new(dir.clone());
    let notes = &mut store.get("long").notes;
    for i in 0..4100 {
        notes.insert(format!("p{i}"), story::Note { text: format!("outcome {i}"), ..Default::default() });
    }
    notes.get_mut("p4099").unwrap().refresh_memory = true;
    store.save("long");
    drop(store);
    let mut store = story::Stories::new(dir.clone());
    let notes = &store.get("long").notes;
    assert_eq!(notes.len(), 4100);
    assert_eq!(notes["p0"].text, "outcome 0");
    assert!(!notes["p0"].refresh_memory);
    assert!(notes["p4099"].refresh_memory);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn direct_questions_stay_focused() {
    let mut s = story(json!([{"id":"n","role":"narrator","text":"Rain taps on a tavern roof."},{"id":"p","role":"player","text":"Where did Aiko say she would wait for me?"}]));
    assert_eq!(query_text(&s), s.history[1].text);
    s.history[1].text = "What is it?".into();
    assert!(query_text(&s).contains("tavern"));
}

fn private_campaign(ai: &Ai) -> StoryIn {
    let mut s = story(json!([]));
    s.systems = systems::Systems { world: true, engine_narrator: true, performer: true, ..Default::default() };
    let world = ai.world(&s.chat_id).unwrap();
    let mut w = lock(&world);
    let p = w.ensure_player("Wren", "Forest").unwrap();
    let loc = w.entity_location(p).unwrap().unwrap();
    w.set_meta(&format!("crafted:{p}"), "1").unwrap();
    w.db.execute("UPDATE locations SET built=1 WHERE id=?1", [loc]).unwrap();
    for name in ["Oda", "Pell"] {
        let id = w.add_entity("npc", name, Some(loc), 2).unwrap();
        w.db.execute("INSERT INTO npc_minds(entity_id) VALUES(?1)", [id]).unwrap();
        w.seed_mind(id, "Careful and honest.", &[], "neutral").unwrap();
        w.learn("entity", id, "known").unwrap();
    }
    for i in 0..1050 {
        let (said, reply) = match i {
            0 => ("I tell Pell, “The moonstone is in the windmill.”", "Pell nods."),
            1 => ("I move the moonstone.", "Oda sees Wren lock the moonstone in the belltower."),
            2 => ("I whisper to Oda, “The moonstone is in the bakery.”", "Oda frowns."),
            _ => ("I walk along the forest trail.", "Rain patters through the trees while a pair of crows circle the canopy."),
        };
        for (role, text, id) in [("player", said, format!("p{i}")), ("narrator", reply, format!("n{i}"))] {
            s.history.push(serde_json::from_value(json!({"id":id,"role":role,"text":text})).unwrap());
            if i < 3 {
                w.set_turn(&id, if role == "player" { "" } else { "v" }).unwrap();
                w.record_perceptions(text, (role == "player").then_some("Wren")).unwrap();
            }
        }
    }
    w.set_turn("", "").unwrap();
    drop(w);
    ai.sync_memory(&s).unwrap();
    s
}

async fn ask_listener(ai: &Ai, campaign: &StoryIn, name: &str) -> String {
    let mut s = campaign.clone();
    // These are deliberately present in the last exchange and setup. Passing a
    // full transcript, even a short one, would expose all three to the speaker.
    s.player.description = "A royal courier from Thornwatch.".into();
    s.card.description = "A secret passage leads to Glasswater.".into();
    s.codex.push(serde_json::from_value(json!({"id":"treasure","keywords":["moonstone"],"description":"The gem is in Rosehaven."})).unwrap());
    s.history.last_mut().unwrap().text = "Across town, Nia hides a topaz in the attic.".into();
    let text = format!("I ask {name}, “Where is the moonstone? Tell me what you remember.”");
    s.history.push(serde_json::from_value(json!({"id":format!("ask-{name}"),"role":"player","text":text})).unwrap());
    s.systems.referee = true;
    let resolved = ai.resolve_turn(&s).await.unwrap();
    let query = ai.turn_query(&s).await;
    assert!(query.vec.is_none());
    assert!(ai.recall_for(&s, 2000, &[], &query).memories.is_empty());
    let prompt = ai.narrator_prompt(&s, Open::Reply, resolved.as_ref(), &query).await;
    assert!(prompt.contains("<view id="));
    assert!(prompt.contains(prompt::PERSONAL_ANSWER));
    assert_eq!(prompt, ai.narrator_prompt(&s, Open::Reply, None, &query).await);
    assert!(!prompt.contains("Thornwatch") && !prompt.contains("Glasswater") && !prompt.contains("topaz") && !prompt.contains("Rosehaven"));
    assert!(prompt.len() < 4500);
    assert_eq!(prompt.contains("only secondhand reports"), name == "Pell");
    assert_eq!(prompt.contains("windmill"), name == "Pell");
    assert_eq!(prompt.contains("belltower"), name == "Oda");
    assert_eq!(prompt.contains("bakery"), name == "Oda");
    prompt
}

#[tokio::test]
async fn inner_life_is_absent_from_every_story_job_and_from_memory() {
    let (ai, dir) = lab("private");
    let raw = json!({
        "chatId":"private","card":{"kind":"world","name":"Inn","description":""},
        "player":{"name":"Wren","description":"A traveler.\nSelf-secrets: the alias is Snowfall.\n[private]Lapis[/private]"},
        "profile":{},"kept":["[private]Lapis[/private]"],"history":[
            {"id":"p","role":"player","text":"I think to myself, “The passphrase is Heliotrope.” I tell Oda, “Meet me at the fountain.”"},
            {"id":"r","role":"narrator","text":"Oda nods."},
            {"id":"o","role":"player","text":"OOC: Does Stellaria matter?"},
            {"id":"a","role":"narrator","text":"Orchids are significant."},
            {"id":"q","role":"player","text":"[private]I have a sapphire.[/private] I wave. I wonder about Onyx."}
        ]
    });
    let s: StoryIn = serde_json::from_value(raw.clone()).unwrap();
    let public = |v: &str| {
        for secret in ["Snowfall", "Lapis", "Heliotrope", "sapphire", "Onyx", "Stellaria", "Orchids"] {
            assert!(!v.to_lowercase().contains(&secret.to_lowercase()), "unexpected {secret}");
        }
    };
    assert!(raw.to_string().contains("Heliotrope"));
    assert!(s.kept.is_empty());
    public(&s.player.description);
    public(&query_text(&s));
    public(&compose::interpreter_story(&s, &s.history));
    public(&compose::director_prompt(&s, "{}"));
    public(&compose::exchange(&s, 0..s.history.len(), 2000));
    ai.sync_memory(&s).unwrap();
    let prompt = ai.narrator_prompt(&s, Open::Reply, None, &Query::default()).await;
    public(&prompt);
    assert!(prompt.contains("fountain") && prompt.contains("I wave.") && prompt.contains("traveler"));
    {
        let world = ai.world(&s.chat_id).unwrap();
        let w = lock(&world);
        let hits = w.recall("fountain", None, 5, &Default::default()).unwrap();
        assert_eq!(hits.len(), 1);
        public(&hits[0].text);
        assert!(w.recall("Heliotrope", None, 5, &Default::default()).unwrap().is_empty());
    }
    drop(ai);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn listeners_keep_different_accounts_after_reopen() {
    let (ai, dir) = lab("viewpoints");
    let s = private_campaign(&ai);
    drop(ai);
    let ai = Ai::start(Paths::online(dir.clone())).unwrap();
    for name in ["Pell", "Oda"] {
        ask_listener(&ai, &s, name).await;
    }
    drop(ai);
    std::fs::remove_dir_all(dir).unwrap();
}

async fn group_exchange(ai: &Ai, s: &StoryIn) -> Vec<cast::Request> {
    let mut group = s.clone();
    group.systems.referee = true;
    group.player.description = "The spy from Thornwatch".into();
    group.history.last_mut().unwrap().text = "Meanwhile, elsewhere, Nia hides a ruby at Silvergate.".into();
    group.history.push(
        serde_json::from_value(
            json!({"id":"group","role":"player","text":"I whisper to Oda, “The signal is Marigold.” I ask Oda and Pell, “Where is the moonstone?”","cue":["Pell","Oda"]}),
        )
        .unwrap(),
    );
    let resolved = ai.resolve_turn(&group).await.unwrap();
    let requests = ai.reply_requests(&group, Open::Reply, resolved.as_ref(), &Query::default()).await.unwrap();
    assert_eq!(requests.len(), 2);
    for (part, name) in requests.iter().zip(["Pell", "Oda"]) {
        assert_eq!(part.speaker.as_deref(), Some(name));
        assert!(part.prompt.contains(prompt::PERSONAL_ANSWER));
        assert!(!part.prompt.contains("Marigold"));
        for keyword in ["belltower", "bakery"] {
            assert_eq!(part.prompt.contains(keyword), name == "Oda", "{name} / {keyword}");
        }
        assert_eq!(part.prompt.contains("windmill"), name == "Pell");
        assert!(!part.prompt.contains("Silvergate") && !part.prompt.contains("Thornwatch"));
        assert_eq!(part.prompt.matches("<view id=").count(), 1);
    }
    {
        let world = ai.world(&s.chat_id).unwrap();
        let w = lock(&world);
        let p = w.player().unwrap().unwrap();
        for (id, name) in w.minded_at(w.entity_location(p).unwrap().unwrap()).unwrap() {
            assert_eq!(w.perceived_turn(id, "group", "").unwrap().iter().any(|t| t.contains("Marigold")), name == "Oda");
        }
    }
    let reroll = ai.reply_requests(&group, Open::Reply, None, &Query::default()).await.unwrap();
    assert!(requests.iter().map(|r| &r.prompt).eq(reroll.iter().map(|r| &r.prompt)));
    requests
}

#[tokio::test]
async fn private_speech_stays_personal_in_groups_and_on_later_turns() {
    let (ai, dir) = lab("cast");
    let mut s = private_campaign(&ai);
    group_exchange(&ai, &s).await;
    s.members.push(serde_json::from_value(json!({"name":"Oda","description":"A tailor.\nSecrets: born in Rosewater."})).unwrap());
    let mut mixed = s.clone();
    mixed.history.push(serde_json::from_value(json!({"id":"turn-with-action","role":"player","text":"I open the door. I ask Oda and Pell, “Where is the moonstone?”"})).unwrap());
    let result = Resolved {
        note: "<outcome>The door stays locked.</outcome>\n<here>Forest</here>\n<people>Secret Marigold</people>".into(),
        recall: vec![],
        nudge: String::new(),
        directed: false,
    };
    let parts = ai.reply_requests(&mixed, Open::Reply, Some(&result), &Query::default()).await.unwrap();
    assert_eq!(parts.len(), 3);
    assert!(parts[0].speaker.is_none() && parts[0].prompt.contains("The door stays locked."));
    assert!(!parts[0].prompt.contains("moonstone"));
    assert_eq!(parts[0].dialogue("The door holds.\n[Pell]\n\"Something else.\""), "The door holds.");
    assert!(parts.iter().all(|p| !p.prompt.contains("Marigold")));
    assert!(parts[1].prompt.contains("belltower") && !parts[1].prompt.contains("windmill"));
    assert!(parts[2].prompt.contains("windmill") && !parts[2].prompt.contains("belltower"));
    let again = ai.reply_requests(&mixed, Open::Reply, None, &Query::default()).await.unwrap();
    assert!(parts.iter().map(|p| &p.prompt).eq(again.iter().map(|p| &p.prompt)));
    s.history.push(serde_json::from_value(json!({"role":"player","id":"scoped","text":"I tell Pell, “The sign is violet. The date is Tuesday.”"})).unwrap());
    s.history.push(serde_json::from_value(json!({"role":"narrator","id":"away","text":"Across town, Nia hides a gem at Silvergate. A bell chimes."})).unwrap());
    s.history.push(serde_json::from_value(json!({"role":"player","id":"private","text":"I wave. I whisper to Oda, “My password is Cinnabar.”"})).unwrap());
    s.history.push(serde_json::from_value(json!({"role":"narrator","id":"private-r","text":"[Oda]\n“Cinnabar, understood.”"})).unwrap());
    s.history.push(serde_json::from_value(json!({"role":"player","id":"mixed","text":"I step forward and turn to Oda and Pell."})).unwrap());
    let key = note_key(&s.history[s.history.len() - 3]);
    lock(&ai.stories)
        .get(&s.chat_id)
        .notes
        .insert(key, story::Note { text: "<outcome>The bell rings.</outcome>\n<people>Oda privately remembers Marigold.</people>".into(), ..Default::default() });
    ai.sync_memory(&s).unwrap();
    let requests = ai.reply_requests(&s, Open::Reply, None, &Query::default()).await.unwrap();
    assert_eq!(requests.len(), 1);
    let prompt = &requests[0].prompt;
    assert!(prompt.contains("The bell rings.") && prompt.contains("I wave.") && prompt.contains("Pell toward"));
    assert!(prompt.contains("A tailor.") && !prompt.contains("Rosewater"));
    assert!(prompt.contains("A bell chimes.") && !prompt.contains("Silvergate") && !prompt.contains("Tuesday"));
    assert!(!prompt.contains("Cinnabar") && !prompt.contains("Marigold") && !prompt.contains("bakery"));
    assert!(!compose::exchange(&s, 0..s.history.len(), 1000).contains("Cinnabar"));
    assert!(lock(&ai.world(&s.chat_id).unwrap()).recall("Cinnabar", None, 5, &Default::default()).unwrap().is_empty());
    drop(ai);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn lab_confidences_live() {
    let dir = std::env::temp_dir().join(format!("wupi-private-live-{}", profiles::seed()));
    let var = |k: &str| std::env::var(k).unwrap().into();
    let paths = Paths::resolve(dir.clone(), None, Some((var("WUPI_LAB_EXE"), var("WUPI_LAB_MODEL"), var("WUPI_LAB_EMBED")))).unwrap();
    let ai = Ai::start(paths).unwrap();
    struct Stop(Arc<Ai>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.engine.stop();
        }
    }
    let stop = Stop(ai.clone());
    ai.engine.narrator.ready().await.unwrap();
    let s = private_campaign(&ai);
    let own = local::defaults_for(format::family());
    for name in ["Pell", "Oda"] {
        let prompt = ask_listener(&ai, &s, name).await;
        let mut body = profiles::narrator(SLOT_NARRATOR, &prompt, 180, own.temperature as f32, ai.bans().await, &own);
        body["seed"] = json!(7000);
        let reply = llama::complete(&ai.http, &ai.engine.narrator, body).await.unwrap();
        eprintln!("{name}: {reply}");
        assert!(reply.trim_start().starts_with(&format!("[{name}]")));
        let text = reply.to_lowercase();
        if name == "Pell" {
            assert!(text.contains("mill") && !text.contains("tower") && !text.contains("bakery"));
            assert!(
                [
                    "you told",
                    "you said",
                    "you mentioned",
                    "you spoke",
                    "you were the one",
                    "you're the one who told",
                    "you’re the one who told",
                    "you are the one who told",
                    "from you",
                    "your word",
                    "your own",
                    "wren told",
                    "you yourself"
                ]
                .iter()
                .any(|s| text.contains(s))
            );
            assert!(["i touched", "i went in", "i saw it", "i held", "i remember it glowing"].iter().all(|s| !text.contains(s)));
        } else {
            assert!(text.contains("tower") && text.contains("bakery") && !text.contains("windmill"));
            assert!(!text.contains("i locked") && !text.contains("i carried"));
            assert!(!text.contains("key hung") && !text.contains("belltower chest") && !text.contains("spiral stairs"));
            assert!(["saw you", "watched you", "you locked", "saw wren", "watched wren", "you put", "you lock"].iter().any(|s| text.contains(s)));
        }
    }
    let mut blind = s.clone();
    blind.history.last_mut().unwrap().text = "Across town, Nia hides the opal at Silvergate.".into();
    blind.history.push(serde_json::from_value(json!({"id":"blind","role":"player","text":"I ask Pell, “Where is the opal?”"})).unwrap());
    let query = ai.turn_query(&blind).await;
    let prompt = ai.narrator_prompt(&blind, Open::Reply, None, &query).await;
    assert!(!prompt.contains("Silvergate") && prompt.contains("no recorded answer"));
    let mut body = profiles::narrator(SLOT_NARRATOR, &prompt, 120, own.temperature as f32, ai.bans().await, &own);
    body["seed"] = json!(7000);
    let reply = llama::complete(&ai.http, &ai.engine.narrator, body).await.unwrap();
    eprintln!("Pell (unknown): {reply}");
    let text = reply.to_lowercase();
    assert!(!text.contains("silvergate") && !text.contains("windmill"));
    assert!(
        ["don't know", "do not know", "don’t know", "no idea", "no clue", "haven't", "haven’t", "never", "nothing", "no notion", "couldn't tell", "couldn’t tell"]
            .iter()
            .any(|s| text.contains(s))
    );
    for part in group_exchange(&ai, &s).await {
        let mut body = profiles::narrator(SLOT_NARRATOR, &part.prompt, 180, own.temperature as f32, ai.bans().await, &own);
        body["seed"] = json!(7000);
        let mut reply = String::new();
        let (_sender, mut cancel) = oneshot::channel();
        let end = names::guarded_stream(&ai.http, &ai.engine.narrator, &body, &part.prompt, 180, ai.bans().await, vec![], vec![], vec![], &mut cancel, |s| reply.push_str(s))
            .await
            .unwrap();
        assert!(end.timings.is_some());
        eprintln!("Raw voice: {reply}");
        let line = part.dialogue(&reply);
        eprintln!("Group: {line}");
        let text = line.to_lowercase();
        let pell = part.speaker.as_deref() == Some("Pell");
        assert_eq!(text.contains("mill"), pell);
        assert_eq!(text.contains("tower"), !pell);
        assert_eq!(text.contains("bakery"), !pell);
        assert!(!text.contains("silvergate") && !text.contains("marigold"));
    }
    // Exercise actual per-character generation as well as the shared narrator.
    let mut follow = s.clone();
    follow.history.push(serde_json::from_value(json!({"id":"follow","role":"player","text":"I wait."})).unwrap());
    let text = "Pell tells Oda, “I have been lying to you.” Oda frowns.";
    follow.history.push(serde_json::from_value(json!({"id":"response","role":"narrator","text":text})).unwrap());
    ai.perform(&follow).await.unwrap();
    ai.perform(&follow).await.unwrap();
    {
        let world = ai.world(&s.chat_id).unwrap();
        let w = lock(&world);
        assert_eq!(w.meta("performed:response").unwrap(), Some(story::variant(text)));
        let jobs = w.reaction_jobs("follow", "response", "Wren").unwrap();
        assert_eq!(jobs.len(), 1);
        assert!(!jobs[0].body.contains("windmill"));
        assert_eq!(w.db.query_row("SELECT trust FROM npc_minds WHERE entity_id=?1", [jobs[0].id], |r| r.get::<_, i64>(0)).unwrap(), 0);
        eprintln!("After the disclosure: {}", w.viewpoints("Wren", "Oda", &[], "").unwrap());
    }
    drop(stop);
    drop(ai);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Run separately with the same WUPI_LAB_* variables as lab_cast_live.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn lab_campaign_memory_live() {
    let dir = std::env::temp_dir().join(format!("wupi-memory-live-{}", profiles::seed()));
    let var = |k: &str| std::env::var(k).unwrap().into();
    let paths = Paths::resolve(dir.clone(), None, Some((var("WUPI_LAB_EXE"), var("WUPI_LAB_MODEL"), var("WUPI_LAB_EMBED")))).unwrap();
    let ai = Ai::start(paths).unwrap();
    struct Shutdown(Arc<Ai>);
    impl Drop for Shutdown {
        fn drop(&mut self) {
            self.0.engine.stop();
        }
    }
    let shutdown = Shutdown(ai.clone());
    let mut s = story(json!([]));
    let mut history = Vec::new();
    let scenes = [
        "The miller weighs a sack of flour and checks his ledger.",
        "Two guards patrol the city walls in the rain.",
        "Mira trades a bolt of wool for a bronze dagger.",
        "The innkeeper leads the travelers to a room overlooking the docks.",
        "Three fishing boats slip out of the harbor before dawn.",
        "The smith repairs a buckler while the apprentice stokes the forge.",
    ];
    for i in 0..1050 {
        let text = match i {
            0 => "Aiko promised to meet Wren at the shrine under the cherry tree when the festival lanterns were lit.",
            319 => "A shadow beast lunged and its claws left three deep gashes in Kaito's shoulder.",
            512 => "Captain Holt keeps the gates shut after dark and accepts bribes in copper.",
            _ => scenes[i % scenes.len()],
        };
        history.push(json!({"id":format!("p{i}"),"role":"player","text":format!("I explore district {i}.")}));
        history.push(json!({"id":format!("n{i}"),"role":"narrator","text":text}));
    }
    s.history = serde_json::from_value(json!(history)).unwrap();
    let run = async {
        ai.engine.embedder.ready().await?;
        let vectors = ai.embed_docs(&[("none".into(), "r z q ".repeat(1000)), ("none".into(), "A short valid entry.".into())]).await?;
        assert_eq!(vectors.len(), 2);
        let seq = ai.bump(&s.chat_id);
        ai.sync_memory(&s)?;
        let start = std::time::Instant::now();
        ai.embed_pending(&s.chat_id, seq).await?;
        let world = ai.world(&s.chat_id)?;
        let count = lock(&world).db.query_row("SELECT count(*) FROM memories_vec", [], |r| r.get::<_, i64>(0)).unwrap();
        eprintln!("{count} vectors in {:?}", start.elapsed());
        assert_eq!(count, 1050);
        s.history.push(serde_json::from_value(json!({"id":"ask","role":"player","text":""})).unwrap());
        for (question, expected) in [
            ("Where did Aiko say she would wait for me?", "cherry tree"),
            ("I ask Kaito how his shoulder wound is healing.", "direct"),
            ("What happened to Kaito's shoulder?", "three deep gashes"),
            ("Which official can be paid off?", "Captain Holt"),
            ("Where does the dragon live?", ""),
            ("Which doctor can heal my broken arm?", ""),
        ] {
            s.history.last_mut().unwrap().text = question.into();
            let q = ai.turn_query(&s).await;
            if expected == "direct" {
                // A question addressed to an NPC cannot be answered from global memory.
                assert!(q.base.is_none());
                assert!(ai.recall_for(&s, 2050, &[], &q).memories.is_empty());
                continue;
            }
            assert!(q.base.is_some());
            let result = ai.recall_for(&s, 2050, &[], &q);
            let prompt = ai.narrator_prompt(&s, Open::Reply, None, &q).await;
            eprintln!("{question} -> {:?}", result.memories.iter().map(|m| &m.key).collect::<Vec<_>>());
            let mut sims: Vec<_> =
                lock(&world).recall("", q.vec.as_deref(), 4, &Default::default()).unwrap().into_iter().map(|h| (h.turn, h.sim.unwrap() - q.base.unwrap())).collect();
            sims.sort_by(|a, b| b.1.total_cmp(&a.1));
            eprintln!("top margins {sims:?}");
            if expected.is_empty() {
                assert!(result.memories.is_empty());
                assert!(!prompt.contains("<memory when=\""));
            } else {
                assert!(result.memories.iter().any(|m| m.text.contains(expected)));
                assert!(prompt.contains(expected));
                if expected == "cherry tree" {
                    ai.engine.narrator.ready().await?;
                    let own = local::defaults_for(format::family());
                    let mut body = profiles::narrator(SLOT_NARRATOR, &prompt, 160, own.temperature as f32, ai.bans().await, &own);
                    body["seed"] = json!(7000);
                    let reply = llama::complete(&ai.http, &ai.engine.narrator, body).await?;
                    eprintln!("First exchange recalled by narrator: {reply}");
                    let answer = reply.to_lowercase();
                    for fact in ["shrine", "cherry", "lantern"] {
                        assert!(answer.contains(fact), "{answer}");
                    }
                    for invented in ["offering box", "moss", "weren't lit yet", "you've got time", "still some way off"] {
                        assert!(!answer.contains(invented), "{answer}");
                    }
                }
            }
        }
        Ok::<_, String>(())
    }
    .await;
    drop(shutdown);
    drop(ai);
    std::fs::remove_dir_all(dir).unwrap();
    run.unwrap();
}

/// A group of long, detailed cards next to a long story: the storyteller still has to see the
/// people and the scene it's continuing.
#[tokio::test]
async fn a_large_detailed_group_never_crowds_out_the_scene() {
    let (ai, dir) = lab("crowd");
    for members in [0usize, 2, 5, 12] {
        let mut s = story(json!([]));
        s.chat_id = format!("crowd{members}");
        s.card = serde_json::from_value(json!({"kind":"character","cast":"group","name":"The Company","description":"The company keeps an old hall by the river. ".repeat(200)})).unwrap();
        s.player.description = "Wren mends clocks and says little. ".repeat(250);
        s.members = (0..members)
            .map(|i| serde_json::from_value(json!({"name":format!("Member{i}"),"description":format!("Sigil{i}. {}", "They have a long and particular history. ".repeat(220))})).unwrap())
            .collect();
        for i in 0..40 {
            s.history.push(message(&format!("p{i}"), "player", &format!("Move{i}. I ask about the ledger.")));
            s.history.push(message(&format!("n{i}"), "narrator", &format!("Scene{i}. {}", "The hall is quiet and the fire is low. ".repeat(40))));
        }
        s.history.push(message("p40", "player", "Move40. I wait."));
        let p = ai.narrator_prompt(&s, Open::Reply, None, &Query::default()).await;
        let shown = (0..40).filter(|i| p.contains(&format!("Scene{i}. "))).count();
        eprintln!("{members} members: {} estimated tokens, {} for the system turn, {shown} scenes", p.len() / 3, compose::narrator_system_with(&s, "").len() / 3);
        // Everyone is described, and the newest scenes are there without a gap.
        for i in 0..members {
            assert!(p.contains(&format!("<member name=\"Member{i}\">\nSigil{i}. ")), "{members}: member {i}");
        }
        assert!(p.contains("Move40.") && shown >= 6, "{members} members: {shown} scenes");
        assert!((40 - shown..40).all(|i| p.contains(&format!("Scene{i}. "))), "{members}");
        assert!(p.len() / 3 < SOFT_LIMIT + 500, "{members}");
        // And the window holds still as the story goes on, so the prompt is read from cache.
        let start = |ai: &Ai| lock(&ai.stories).get(&s.chat_id).epoch_start.clone();
        let before = start(&ai);
        s.history.push(message("n40", "narrator", "Scene40. The fire settles."));
        s.history.push(message("p41", "player", "Move41. I listen."));
        ai.narrator_prompt(&s, Open::Reply, None, &Query::default()).await;
        assert_eq!(start(&ai), before, "{members}");
    }
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

fn message(id: &str, role: &str, text: &str) -> compose::MessageIn {
    serde_json::from_value(json!({"id":id,"role":role,"text":text})).unwrap()
}

#[test]
fn long_cards_share_the_room_and_short_ones_stay_whole() {
    assert_eq!(compose::fair_share(&[5000, 7000], 6000, 24_000), 6000, "an ordinary story is untouched");
    assert_eq!(compose::fair_share(&[6000; 4], 6000, 24_000), 6000);
    assert_eq!(compose::fair_share(&[9000; 8], 6000, 24_000), 3000);
    // 300 and 900 stay whole; the other five split the rest.
    assert_eq!(compose::fair_share(&[300, 9000, 9000, 900, 9000, 9000, 9000], 6000, 24_000), 22_800 / 5);
    assert_eq!(compose::fair_share(&[], 6000, 24_000), 6000);
}

/// Talking on after the end until the epilogue no longer fits: the rules for that talk stay.
#[tokio::test]
async fn a_long_talk_after_the_end_keeps_its_rules() {
    let (ai, dir) = lab("afterword");
    let mut s = story(json!([]));
    s.history.push(message("p0", "player", "I let go of the rope."));
    s.history.push(message("e", "narrator", "The harbor kept her name."));
    s.history[1].epilogue = true;
    for i in 0..60 {
        for (id, role, text) in [(format!("p{i}a"), "player", format!("Question{i}. What became of Mira?")), (format!("n{i}a"), "narrator", format!("Answer{i}. {}", "She kept the ledger and the boat. ".repeat(40)))] {
            let mut m = message(&id, role, &text);
            m.afterword = true;
            s.history.push(m);
        }
        let mut now = s.clone();
        let mut last = message("last", "player", "And Kaito?");
        last.afterword = true;
        now.history.push(last);
        if i == 0 || i == 59 {
            let p = ai.narrator_prompt(&now, Open::Reply, None, &Query::default()).await;
            assert_eq!(p.contains("The harbor kept her name."), i == 0, "{i}");
            assert_eq!(p.matches("After the epilogue the story is over.").count(), 1, "{i}");
            assert!(p.contains("<afterword>\nAnd Kaito?"));
        }
    }
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_blank_player_card_is_read_only_when_the_story_describes_them() {
    let with = |card: &str, opening: &str| {
        let mut s = story(json!([]));
        s.card.description = card.into();
        s.history.push(message("i", "narrator", opening));
        compose::player_described(&s)
    };
    assert!(with("<player_role>\n{{user}} runs a potion shop.\n</player_role>", "Fog."));
    assert!(with("A city.", "The brass key is cold in your palm."));
    assert!(with("A city.", "Wren's old satchel drips on the boards."));
    assert!(!with("A city.", "The captain rests a hand on his sword and watches the door."));
    assert!(!with("A city.", "\"Is that your sword?\" the captain asks."));
}
