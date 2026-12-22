//! Whole turns against a stand in for llama-server: it answers at once with whatever the test
//! says and keeps every request, so what is asked, when and how often can be checked without a
//! model.
use super::*;
use std::io::{BufRead, BufReader, Read, Write};

type Answer = dyn Fn(&str) -> Option<String> + Send + Sync;

/// The stand in. `asked` holds each request's body in the order they came.
struct Fake {
    port: u16,
    asked: Arc<StdMutex<Vec<Value>>>,
}

impl Fake {
    /// `answer` sees each prompt and says what the model writes ("{}" when it says nothing).
    fn new(answer: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Fake {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let asked: Arc<StdMutex<Vec<Value>>> = Default::default();
        let (kept, answer): (_, Arc<Answer>) = (asked.clone(), Arc::new(answer));
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let (kept, answer) = (kept.clone(), answer.clone());
                std::thread::spawn(move || serve(c, &kept, &*answer));
            }
        });
        Fake { port, asked }
    }

    /// The prompts of requests that write something and hold this text.
    fn wrote(&self, mark: &str) -> Vec<String> {
        self.prompts(mark, true)
    }

    /// The last user turn of every request that wrote something in this slot.
    fn slot(&self, slot: u32) -> Vec<String> {
        lock(&self.asked)
            .iter()
            .filter(|b| b["id_slot"] == slot && b["n_predict"].as_i64().unwrap_or(0) > 0)
            .filter_map(|b| b["prompt"].as_str().and_then(|p| p.rsplit("<|turn>user").next()).map(String::from))
            .collect()
    }

    /// The slots whose unchanging start was read ahead.
    fn warmed(&self) -> std::collections::BTreeSet<u64> {
        lock(&self.asked).iter().filter(|b| b["n_predict"] == 0).filter_map(|b| b["id_slot"].as_u64()).collect()
    }

    fn prompts(&self, mark: &str, writes: bool) -> Vec<String> {
        lock(&self.asked).iter().filter(|b| (b["n_predict"].as_i64().unwrap_or(0) > 0) == writes).filter_map(|b| b["prompt"].as_str()).filter(|p| p.contains(mark)).map(String::from).collect()
    }
}

fn serve(c: std::net::TcpStream, kept: &StdMutex<Vec<Value>>, answer: &Answer) {
    let mut r = BufReader::new(c.try_clone().unwrap());
    let mut c = c;
    loop {
        let mut head = String::new();
        let mut len = 0;
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                len = n.trim().parse().unwrap();
            }
            if line.trim().is_empty() {
                break;
            }
            head.push_str(&line);
        }
        let mut body = vec![0; len];
        if r.read_exact(&mut body).is_err() {
            return;
        }
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let out = if head.starts_with("POST /completion") || head.starts_with("POST /v1/completions") {
            lock(kept).push(v.clone());
            let text = if v["n_predict"] == 0 { String::new() } else { answer(v["prompt"].as_str().unwrap_or("")).unwrap_or_else(|| "{}".into()) };
            json!({ "content": text, "stop": true, "stop_type": "eos", "timings": {}, "choices": [{ "text": text, "finish_reason": "stop" }] })
        } else {
            let n = v["content"].as_str().map_or(0, |t| t.len() / 4);
            json!({ "tokens": vec![0; n] })
        };
        let out = out.to_string();
        if write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{out}", out.len()).is_err() {
            return;
        }
    }
}

fn start(tag: &str, fake: &Fake) -> (Arc<Ai>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("wupi-{tag}-{}-{}", std::process::id(), profiles::seed()));
    let paths = Paths::online(dir.clone());
    let mut engine = Engine::online(&paths).unwrap();
    engine.narrator = engine::Server::at(fake.port);
    (Ai::with_engine(paths, engine).unwrap(), dir)
}

fn story(history: Value) -> StoryIn {
    serde_json::from_value(json!({
        "chatId": "turns", "card": { "kind": "world", "name": "Westport", "description": "A quiet harbor town." },
        "player": { "name": "Wren", "description": "A courier with a sealed letter." }, "profile": {}, "history": history
    }))
    .unwrap()
}

fn message(id: &str, role: &str, text: &str) -> compose::MessageIn {
    serde_json::from_value(json!({ "id": id, "role": role, "text": text })).unwrap()
}

const SHEET: &str = "<character name=";
const START: &str = "<start/>";

fn model(prompt: &str) -> Option<String> {
    // The newest thing asked: what follows the last user turn.
    let last = prompt.rsplit("<|turn>user").next().unwrap_or(prompt);
    if last.contains(START) {
        return Some(json!({ "place": { "name": "East Square", "kind": "street", "summary": "A wet square." }, "area": { "name": "Westport", "kind": "settlement" }, "exits": [] }).to_string());
    }
    last.contains(SHEET).then(|| json!({ "tier": 2, "wealth": "modest" }).to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_turn_is_made_ready_only_for_the_introduction_that_stays() {
    let fake = Fake::new(model);
    let (ai, dir) = start("ahead", &fake);
    // Flipping through introductions starts nothing for the ones passed by.
    for text in ["You wake on a ship.", "You wake in a cell.", "You stand in East Square."] {
        prewarm_story(ai.clone(), story(json!([{ "id": "intro", "role": "narrator", "text": text }]))).await.unwrap();
    }
    tokio::time::sleep(SETTLED * 5).await;
    let sheets = fake.wrote(SHEET);
    assert_eq!(sheets.len(), 1, "one sheet, for the introduction on screen");
    assert!(sheets[0].contains("East Square"));
    assert!(fake.wrote(START).is_empty(), "the opening place waits for the player's answer");
    let ready = fake.warmed();
    for slot in [SLOT_BUILDER, engine::SLOT_BUILDER_B, engine::SLOT_TRACKER, engine::SLOT_PERFORMER] {
        assert!(ready.contains(&(slot as u64)), "slot {slot} is ready: {ready:?}");
    }
    assert!(lock(&ai.world("turns").unwrap()).player().unwrap().is_none(), "nothing is written to the world yet");

    // The first turn builds the place from the answer and uses the sheet already written.
    let mut s = story(json!([{ "id": "intro", "role": "narrator", "text": "You stand in East Square." }]));
    s.history.push(message("p1", "player", "I look for the harbor office."));
    ai.resolve_turn(&s).await.unwrap().unwrap();
    assert_eq!(fake.wrote(SHEET).len(), 1, "not written twice");
    let start = fake.wrote(START);
    assert!(start.len() == 1 && start[0].contains("harbor office"));
    {
        let world = ai.world("turns").unwrap();
        let w = lock(&world);
        let p = w.player().unwrap().unwrap();
        assert!(w.crafted(p).unwrap());
        assert_eq!(w.location_name(w.entity_location(p).unwrap().unwrap()).unwrap(), "East Square");
    }

    // Another character is another sheet.
    let mut other = s.clone();
    other.chat_id = "other".into();
    other.player.description = "A retired soldier.".into();
    ai.resolve_turn(&other).await.unwrap().unwrap();
    assert_eq!(fake.wrote(SHEET).len(), 2);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quick_first_turn_never_waits_for_work_done_ahead() {
    let fake = Fake::new(|p| {
        if p.contains(SHEET) {
            std::thread::sleep(Duration::from_millis(700));
        }
        model(p)
    });
    let (ai, dir) = start("quick", &fake);
    let mut s = story(json!([{ "id": "intro", "role": "narrator", "text": "You stand in East Square." }]));
    prewarm_story(ai.clone(), s.clone()).await.unwrap();
    // The sheet is being written when the player sends.
    tokio::time::sleep(SETTLED + Duration::from_millis(250)).await;
    assert_eq!(fake.wrote(SHEET).len(), 1);
    s.history.push(message("p1", "player", "I look around."));
    let hold = ai.gpu.hold(queue::TURN);
    ai.bump(&s.chat_id);
    ai.resolve_turn(&s).await.unwrap().unwrap();
    drop(hold);
    let before = lock(&fake.asked).len();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(fake.wrote(SHEET).len(), 2, "the turn wrote its own, and the dropped one isn't picked up again");
    assert_eq!(lock(&fake.asked).len(), before, "nothing done ahead carries on once the story has moved");
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

/// `n` exchanges, numbered from `from`: "deed 3." answered by "answer 3.".
fn exchanges(s: &mut StoryIn, from: usize, n: usize) {
    for i in from..from + n {
        s.history.push(message(&format!("p{i}"), "player", &format!("I do deed {i}.")));
        s.history.push(message(&format!("n{i}"), "narrator", &format!("The town gives answer {i}.")));
    }
}

/// Which exchanges the Archivist was shown, reading by reading.
fn read(fake: &Fake) -> Vec<Vec<usize>> {
    fake.slot(engine::SLOT_ARCHIVIST).iter().map(|p| (0..100).filter(|i| p.contains(&format!("answer {i}."))).collect()).collect()
}

#[test]
fn readings_cover_every_message_once_and_always_end() {
    let h = |roles: &str| -> Vec<compose::MessageIn> { roles.chars().enumerate().map(|(i, c)| message(&i.to_string(), if c == 'p' { "player" } else { "narrator" }, "x")).collect() };
    for (roles, first) in [("pn".repeat(20), Some(0)), ("npn".to_string(), None), ("pnnnnnnnnnnnn".to_string(), Some(1)), ("pppppppppppn".to_string(), Some(0)), ("pn".repeat(3), Some(6))] {
        let h = h(&roles);
        let mut after = first;
        let mut covered = first.unwrap_or(h.len().saturating_sub(6));
        for step in 0.. {
            assert!(step < 30, "{roles} never ends");
            let r = Ai::next_reading(&h, after);
            assert!(!r.is_empty() && r.start <= covered && r.end >= covered, "{roles}: {r:?} after {covered}");
            covered = r.end;
            after = Some(r.end);
            if r.end == h.len() {
                break;
            }
        }
        assert_eq!(covered, h.len());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn objectives_from_a_fast_stretch_are_all_read_once_and_in_order() {
    let fake = Fake::new(|p| {
        let last = p.rsplit("<|turn>user").next().unwrap();
        last.contains("answer 3.").then(|| json!({ "update": [], "open": [{ "kind": "promise", "text": "Bring Mira the herbs", "who": "Mira", "due_hours": 5, "on_player": true }] }).to_string())
    });
    let (ai, dir) = start("fast", &fake);
    let mut s = story(json!([{ "id": "intro", "role": "narrator", "text": "You stand in East Square." }]));
    exchanges(&mut s, 0, 1);
    let world = ai.world("turns").unwrap();
    {
        let w = lock(&world);
        w.ensure_player("Wren", "Westport").unwrap();
        w.set_now(1000).unwrap();
    }
    ai.sync_memory(&s).unwrap();
    let seq = ai.bump("turns");
    ai.clone().keep_threads(s.clone(), seq).await;
    // Nine more exchanges before it gets to read again, an hour of story time each.
    for i in 1..10 {
        exchanges(&mut s, i, 1);
        lock(&world).set_now(1000 + 60 * i as i64).unwrap();
        ai.sync_memory(&s).unwrap();
    }
    let seq = ai.bump("turns");
    ai.clone().keep_threads(s.clone(), seq).await;
    let got = read(&fake);
    assert_eq!(got.concat(), (0..10).collect::<Vec<_>>(), "{got:?}");
    assert!(got.iter().all(|r| r.len() <= 3));
    // The promise was made by exchange 5 at the latest, so its five hours count from then.
    let due = lock(&world).open_threads().unwrap()[0].due_at.unwrap();
    assert_eq!(due, 1000 + 60 * 3 + 5 * 60);
    // Nothing new: nothing read, after reopening the story too.
    ai.clone().keep_threads(s.clone(), seq).await;
    drop(world);
    drop(ai);
    let paths = Paths::online(dir.clone());
    let mut engine = Engine::online(&paths).unwrap();
    engine.narrator = engine::Server::at(fake.port);
    let ai = Ai::with_engine(paths, engine).unwrap();
    let seq = ai.bump("turns");
    ai.clone().keep_threads(s.clone(), seq).await;
    assert_eq!(read(&fake).len(), got.len());
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reading_overtaken_by_the_story_is_done_again_for_the_newest() {
    let fake = Fake::new(|_| {
        std::thread::sleep(Duration::from_millis(250));
        Some(json!({ "update": [], "open": [] }).to_string())
    });
    let (ai, dir) = start("overtaken", &fake);
    lock(&ai.world("turns").unwrap()).ensure_player("Wren", "Westport").unwrap();
    let mut s = story(json!([{ "id": "intro", "role": "narrator", "text": "You stand in East Square." }]));
    exchanges(&mut s, 0, 1);
    let first = tokio::spawn(ai.clone().keep_threads(s.clone(), ai.bump("turns")));
    // Two more turns come in while the first is read: the last one's reading counts.
    for i in 1..3 {
        tokio::time::sleep(Duration::from_millis(60)).await;
        exchanges(&mut s, i, 1);
        ai.clone().keep_threads(s.clone(), ai.bump("turns")).await;
    }
    first.await.unwrap();
    let upto = lock(&ai.world("turns").unwrap()).meta("threads_upto").unwrap().unwrap();
    assert!(upto.starts_with("n2:"), "{upto}");
    let got = read(&fake);
    assert_eq!(got.last().unwrap(), &vec![0, 1, 2], "{got:?}");
    assert_eq!(got.len(), 2, "the one in between isn't read at all");
    assert!(lock(&ai.reading).is_empty());
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_the_tracker_missed_is_tracked_before_the_next_turn_and_only_once() {
    let broken = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let b = broken.clone();
    let fake = Fake::new(move |p| {
        if model(p).is_some() {
            return model(p);
        }
        // The tracker's own prompts are the only ones that ask for changes.
        if b.load(std::sync::atomic::Ordering::SeqCst) { Some("not json".into()) } else { Some(json!({ "changes": [], "actions": [], "cast": [], "people": [] }).to_string()) }
    });
    let (ai, dir) = start("missed", &fake);
    let mut s = story(json!([{ "id": "intro", "role": "narrator", "text": "You stand in East Square." }]));
    s.history.push(message("p0", "player", "I look around."));
    ai.setup(&s, queue::TURN).await.unwrap();
    s.history.push(message("n0", "narrator", "Rain falls on the square."));
    let tracked = || fake.slot(engine::SLOT_TRACKER).len();
    assert!(ai.track(&s).await.is_err());
    let failed = tracked();
    assert!(failed >= 2);
    broken.store(false, std::sync::atomic::Ordering::SeqCst);
    s.history.push(message("p1", "player", "I wait by the fountain."));
    ai.resolve_turn(&s).await.unwrap().unwrap();
    assert_eq!(tracked(), failed + 1, "read before the turn");
    let world = ai.world("turns").unwrap();
    assert_eq!(lock(&world).meta("tracked:n0").unwrap(), Some(story::variant("Rain falls on the square.")));
    // The same turn resolved again (its words edited), then the turn after: not read again.
    s.history.last_mut().unwrap().text = "I sit by the fountain.".into();
    ai.resolve_turn(&s).await.unwrap().unwrap();
    assert_eq!(tracked(), failed + 1);
    drop(world);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn time_between_lives_reads_as_far_as_it_goes() {
    const YEAR: i64 = 525_600;
    for (amount, unit, minutes, words) in [
        (1, "centuries", 100 * YEAR, "1 century"),
        (1, "days", 1440, "1 day"),
        (3, "decades", 30 * YEAR, "3 decades"),
        (10, "centuries", 1000 * YEAR, "10 centuries"),
        (900, "centuries", 1000 * YEAR, "1000 years"),
        (1000, "decades", 1000 * YEAR, "1000 years"),
    ] {
        assert_eq!(time_passed(amount, unit), (minutes, words.to_string()));
    }
}

const SQUARE: &str = "Rain runs off the awnings of East Square. The fish stalls are closing, and a boy in a wet cap is watching you from the steps of the customs house.";

fn opened(chat: &str, text: &str) -> StoryIn {
    let mut s = story(json!([{ "id": "intro", "role": "narrator", "text": text }]));
    s.chat_id = chat.into();
    s
}

fn stands_at(ai: &Ai, chat: &str) -> String {
    let world = ai.world(chat).unwrap();
    let w = lock(&world);
    let p = w.player().unwrap().unwrap();
    w.location_name(w.entity_location(p).unwrap().unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_opening_place_is_built_while_the_introduction_is_read() {
    let fake = Fake::new(model);
    let (ai, dir) = start("opening", &fake);
    let starts = || fake.wrote(START).into_iter().map(|p| p.rsplit("<|turn>user").next().unwrap().to_string()).filter(|p| p.contains(START)).collect::<Vec<_>>();
    for (chat, answer, rebuilt) in [("stays", "I walk over to the boy on the steps. \"Who sent you?\"", false), ("moves", "I start in Atlanta instead, in my kitchen.", true)] {
        let before = starts().len();
        let mut s = opened(chat, SQUARE);
        prewarm_story(ai.clone(), s.clone()).await.unwrap();
        tokio::time::sleep(SETTLED * 3).await;
        let ahead = starts();
        assert!(ahead.len() == before + 1 && !ahead[before].contains("<reply>"), "{chat}: built ahead, once");
        assert!(lock(&ai.world(chat).unwrap()).player().unwrap().is_none(), "{chat}: nothing written to the world yet");
        s.history.push(message("p1", "player", answer));
        ai.resolve_turn(&s).await.unwrap().unwrap();
        let all = starts();
        assert_eq!(all.len(), before + 1 + rebuilt as usize, "{chat}");
        if rebuilt {
            assert!(all.last().unwrap().contains("Atlanta"), "{chat}: the answer is read");
        }
        assert_eq!(stands_at(&ai, chat), "East Square");
    }
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_half_built_opening_is_finished_for_the_turn_or_dropped() {
    let fake = Fake::new(|p| {
        if p.rsplit("<|turn>user").next().unwrap().contains(START) {
            std::thread::sleep(Duration::from_millis(2500));
        }
        model(p)
    });
    let (ai, dir) = start("half", &fake);
    let mut s = opened("half", SQUARE);
    prewarm_story(ai.clone(), s.clone()).await.unwrap();
    tokio::time::sleep(SETTLED + Duration::from_millis(500)).await;
    assert_eq!(fake.wrote(START).len(), 1, "being built when the player sends");
    s.history.push(message("p1", "player", "I look at the boy."));
    let began = std::time::Instant::now();
    let hold = ai.gpu.hold(queue::TURN);
    ai.bump(&s.chat_id);
    // Longer than it goes on unclaimed, and the turn is waiting for it all that time.
    ai.resolve_turn(&s).await.unwrap().unwrap();
    drop(hold);
    assert_eq!(fake.wrote(START).len(), 1, "carried on, not begun again");
    assert!(began.elapsed() > CLAIM_WAIT, "{:?}", began.elapsed());
    assert_eq!(stands_at(&ai, "half"), "East Square");

    // Left for something else: it stops, and the turn that comes back builds its own.
    let mut s = opened("left", SQUARE);
    prewarm_story(ai.clone(), s.clone()).await.unwrap();
    tokio::time::sleep(SETTLED + Duration::from_millis(500)).await;
    let hold = ai.gpu.hold(queue::TURN);
    tokio::time::sleep(CLAIM_WAIT + Duration::from_millis(300)).await;
    drop(hold);
    assert!(matches!(&*lock(&ai.starts)["left"].done.borrow(), Some(None)), "dropped");
    s.history.push(message("p1", "player", "I look at the boy."));
    ai.resolve_turn(&s).await.unwrap().unwrap();
    assert_eq!(stands_at(&ai, "left"), "East Square");
    assert_eq!(fake.wrote(START).len(), 3);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_a_set_scene_is_built_before_the_answer() {
    assert!(compose::opening_sets_scene(&opened("o", SQUARE)));
    assert!(compose::opening_sets_scene(&opened("o", &format!("{SQUARE} What do you do?"))));
    for asks in [
        "Fog.",
        "Welcome, traveler. Where are you, and when does your story begin? Leave blank for a random scenario and one will be made up for you.",
        "Before the story opens, choose who you are: a knight of the northern order, a thief from the docks, or a scholar of the drowned library.",
        "[Name], a wanderer of no particular fame, arrives in [Town] on the last day of autumn with nothing in hand but a letter and a grudge.",
    ] {
        assert!(!compose::opening_sets_scene(&opened("o", asks)), "{asks}");
    }
    let keeps = |answer: &str| {
        let mut s = opened("o", SQUARE);
        s.history.push(message("p", "player", answer));
        compose::answer_keeps_start(&s)
    };
    for yes in ["I walk over to the boy.", "\"Who are you?\"", "Wren pulls her hood up and heads for the customs house.", "I check my satchel for the letter, then cross East Square.", "*I wave at him.* \"Atlanta? Never heard of it.\"", ""] {
        assert!(keeps(yes), "{yes}");
    }
    for no in [
        "Atlanta, Georgia.", "I'm in my kitchen in Atlanta.", "I wake up in a hospital bed.", "I am a blacksmith with a shop on the hill.", "It is 1923 and I am on a train.", "Two hours later, I reach the inn.",
        "A small farm outside the walls.", "Let's start on the ship instead.",
    ] {
        assert!(!keeps(no), "{no}");
    }
}

/// On a real model: a blank Player Card still gets what the story says they are and carry.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn lab_blank_player_live() {
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let data = std::env::temp_dir().join(format!("wupi-lab-blank-{}", unix_now()));
    let paths = Paths::resolve(data.clone(), None, Some((var("WUPI_LAB_EXE").into(), var("WUPI_LAB_MODEL").into(), var("WUPI_LAB_EMBED").into()))).unwrap();
    let ai = Ai::start(paths).unwrap();
    ai.engine.narrator.ready().await.unwrap();
    let mut out = Vec::new();
    for (card, opening) in [
        ("A rain-soaked harbor city.", "The brass key is cold in your palm. Across the square, the locked chandlery waits, and your old crossbow drags at your shoulder."),
        ("<setting>\nA foggy fishing town.\n</setting>\n<player_role>\nWren is a retired duelist who runs a tiny potion shop and still wears a silver rapier.\n</player_role>", "Fog curls under the shop door."),
    ] {
        let mut s = opened("blank", opening);
        s.card.description = card.into();
        s.player.description = String::new();
        assert!(compose::player_described(&s));
        let sheet = ai.ask::<Value>(queue::TURN, "crafter", || Ai::crafter(&compose::crafter_prompt(&s, "Wren", ""))).await.unwrap();
        println!("=== SHEET {sheet}");
        out.push(sheet.to_string().to_lowercase());
    }
    ai.engine.stop();
    std::thread::sleep(Duration::from_millis(500));
    let _ = std::fs::remove_dir_all(&data);
    assert!(out[0].contains("key") && out[0].contains("crossbow"), "{}", out[0]);
    assert!(out[1].contains("rapier") && !out[1].contains("destitute"), "{}", out[1]);
    assert!(!out[0].contains("destitute"), "{}", out[0]);
}
