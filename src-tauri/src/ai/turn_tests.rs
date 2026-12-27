//! Whole turns against a stand in for llama-server: it answers at once with whatever the test
//! says and keeps every request, so what is asked, when and how often can be checked without a
//! model.
use super::*;
use std::io::{BufRead, BufReader, Read, Write};

type Answer = dyn Fn(&str) -> Option<String> + Send + Sync;
type Observe = dyn Fn(&Value) + Send + Sync;

/// The stand in. `asked` holds each request's body in the order they came.
struct Fake {
    port: u16,
    asked: Arc<StdMutex<Vec<Value>>>,
}

impl Fake {
    /// `answer` sees each prompt and says what the model writes ("{}" when it says nothing).
    fn new(answer: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Fake {
        Self::observing(answer, |_| {})
    }

    fn observing(answer: impl Fn(&str) -> Option<String> + Send + Sync + 'static, observe: impl Fn(&Value) + Send + Sync + 'static) -> Fake {
        let observe: Arc<Observe> = Arc::new(observe);
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let asked: Arc<StdMutex<Vec<Value>>> = Default::default();
        let (kept, answer): (_, Arc<Answer>) = (asked.clone(), Arc::new(answer));
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let (kept, answer) = (kept.clone(), answer.clone());
                let observe = observe.clone();
                std::thread::spawn(move || serve(c, &kept, &*answer, &*observe));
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

fn serve(c: std::net::TcpStream, kept: &StdMutex<Vec<Value>>, answer: &Answer, observe: &Observe) {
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
        observe(&v);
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

#[tokio::test]
async fn repeated_segments_count_every_position_with_one_lookup_per_distinct_text() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let requests = calls.clone();
    let fake = Fake::observing(model, move |body| {
        if body.get("content").is_some() {
            requests.fetch_add(1, Ordering::SeqCst);
        }
    });
    let (ai, dir) = start("counts", &fake);
    let lines = ["abcdefgh", "", "abcdefgh", "abcd", "abcdefgh", "abcd"].map(String::from);
    for _ in 0..2 {
        assert_eq!(ai.segment_counts(&lines).await, [2, 0, 2, 1, 2, 1]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn slow_narrator_cache_fill_never_holds_up_tracking_or_the_next_slot_owner() {
    let started = Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = StdMutex::new(wait);
    let fake = Fake::observing(model, move |body| {
        if body["id_slot"] == SLOT_NARRATOR && body["n_predict"] == 0 {
            assert!(body["prompt"].as_str().unwrap().contains("The town gives answer 0."));
            signal.notify_one();
            let _ = lock(&wait).recv_timeout(Duration::from_secs(15));
        }
    });
    let (ai, dir) = start("interrupt", &fake);
    let mut s = opened("turns", SQUARE);
    exchanges(&mut s, 0, 1);
    tokio::time::timeout(Duration::from_secs(5), prewarm_story(ai.clone(), s.clone())).await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(5), started.notified()).await.unwrap();
    let world = ai.world("turns").unwrap();
    assert_eq!(lock(&world).meta("tracked:n0").unwrap(), Some(story::variant(&s.history.last().unwrap().text)));
    assert!(lock(&world).told_at("n0").unwrap().is_some());
    // The stand-in still hasn't answered the cache request. Even a slot
    // user without TURN priority (e.g. a story switch) must get through.
    let mut slot = tokio::time::timeout(Duration::from_secs(2), ai.slot0.lock()).await.unwrap();
    assert_eq!(slot.as_deref(), Some("turns"));
    *slot = Some("other".into());
    drop(slot);
    let _ = release.send(());
    drop(world);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn superseded_warmups_never_submit_the_old_story() {
    let fake = Fake::new(model);
    let (ai, dir) = start("stale", &fake);
    let seq = ai.bump("turns");
    ai.warm_narrator("turns", seq, "wrong owner".into(), ai.slot0.interrupt.subscribe()).await;
    *ai.slot0.lock().await = Some("turns".into());
    let ticket = ai.slot0.interrupt.subscribe();
    drop(ai.slot0.lock().await);
    ai.warm_narrator("turns", seq, "obsolete".into(), ticket).await;
    ai.bump("turns");
    ai.warm_narrator("turns", seq, "outdated".into(), ai.slot0.interrupt.subscribe()).await;
    assert!(lock(&fake.asked).is_empty());
    assert_eq!(ai.gpu.busy(), (0, 0));
    let next = ai.bump("turns");
    ai.warm_narrator("turns", next, "current story".into(), ai.slot0.interrupt.subscribe()).await;
    let requests = lock(&fake.asked).clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["prompt"], "current story");
    assert_eq!(requests[0]["n_predict"], 0);
    assert_eq!(requests[0]["id_slot"], SLOT_NARRATOR);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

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
        let mut covered = first.unwrap_or(0);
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
    ai.clone().keep_threads(Arc::new(s.clone()), seq).await;
    // Nine more exchanges before it gets to read again, an hour of story time each.
    for i in 1..10 {
        exchanges(&mut s, i, 1);
        lock(&world).set_now(1000 + 60 * i as i64).unwrap();
        ai.sync_memory(&s).unwrap();
    }
    let seq = ai.bump("turns");
    ai.clone().keep_threads(Arc::new(s.clone()), seq).await;
    let got = read(&fake);
    assert_eq!(got.concat(), (0..10).collect::<Vec<_>>(), "{got:?}");
    assert!(got.iter().all(|r| r.len() <= 3));
    // The promise was made by exchange 5 at the latest, so its five hours count from then.
    let due = lock(&world).open_threads().unwrap()[0].due_at.unwrap();
    assert_eq!(due, 1000 + 60 * 3 + 5 * 60);
    // Nothing new: nothing read, after reopening the story too.
    ai.clone().keep_threads(Arc::new(s.clone()), seq).await;
    drop(world);
    drop(ai);
    let paths = Paths::online(dir.clone());
    let mut engine = Engine::online(&paths).unwrap();
    engine.narrator = engine::Server::at(fake.port);
    let ai = Ai::with_engine(paths, engine).unwrap();
    let seq = ai.bump("turns");
    ai.clone().keep_threads(Arc::new(s.clone()), seq).await;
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
    let first = tokio::spawn(ai.clone().keep_threads(Arc::new(s.clone()), ai.bump("turns")));
    // Two more turns come in while the first is read: the last one's reading counts.
    while read(&fake).is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for i in 1..3 {
        exchanges(&mut s, i, 1);
        ai.clone().keep_threads(Arc::new(s.clone()), ai.bump("turns")).await;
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
    s.history.push(message("p1", "player", "I wait by the fountain."));
    let pending = ai.resolve_turn(&s).await.err().unwrap();
    assert!(pending.contains("world update pending"));
    let world = ai.world("turns").unwrap();
    assert!(lock(&world).meta("tracked:n0").unwrap().is_none());
    assert!(lock(&ai.stories).get("turns").notes.is_empty());
    drop(world);
    let failed = tracked();
    broken.store(false, std::sync::atomic::Ordering::SeqCst);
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_player_can_go_on_when_the_last_reply_never_reads() {
    // The tracker and the Performer never answer in a way anything can read.
    let fake = Fake::new(|p| Some(model(p).unwrap_or_else(|| "not json".into())));
    let (ai, dir) = start("go-on", &fake);
    let mut s = story(json!([{ "id": "intro", "role": "narrator", "text": "You stand in East Square." }]));
    s.history.push(message("p0", "player", "I look around."));
    ai.setup(&s, queue::TURN).await.unwrap();
    s.history.push(message("n0", "narrator", "Rain falls on the square."));
    s.history.push(message("p1", "player", ""));
    let world = ai.world("turns").unwrap();
    let marks = || ["tracked:n0", "performed:n0"].map(|k| lock(&world).meta(k).unwrap());
    // Trying again fails again, and so does a choice made about another reply.
    for skip in [None, None, Some("intro".to_string())] {
        s.skip_update = skip;
        assert!(ai.catch_up(&s).await.unwrap_err().contains("world update pending"));
        assert_eq!(marks()[0], None);
    }
    let before = lock(&world).now().unwrap();
    let asked = lock(&fake.asked).len();
    s.skip_update = Some("n0".into());
    ai.catch_up(&s).await.unwrap();
    assert_eq!(lock(&fake.asked).len(), asked, "nothing is asked again");
    let read = Some(story::variant("Rain falls on the square."));
    assert_eq!(marks(), [read.clone(), read]);
    assert_eq!(lock(&world).now().unwrap(), before, "the world is as it was");
    // Every later turn goes on too, without choosing again.
    s.skip_update = None;
    ai.catch_up(&s).await.unwrap();
    assert_eq!(lock(&fake.asked).len(), asked);
    // Another version of that reply is a new one to read.
    s.history[2].text = "Snow falls on the square.".into();
    assert!(ai.catch_up(&s).await.is_err());
    // Deleting the reply takes the marks back with it.
    lock(&world).undo(&["n0".to_string()]).unwrap();
    assert_eq!(marks(), [None, None]);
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
    let fake = Fake::new(|prompt| {
        model(prompt).map(|answer| if prompt.contains("in my bedroom, alone") {
            answer.replace("East Square", "Bedroom")
        } else { answer })
    });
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
    for chat in ["warm", "cold"] {
        let mut s = opened(chat, SQUARE);
        if chat == "warm" {
            ai.clone().start_ahead(&s);
            assert!(lock(&ai.starts).contains_key(chat));
        }
        s.history.push(message("p1", "player", "I am in my bedroom, alone."));
        ai.resolve_turn(&s).await.unwrap().unwrap();
        assert_eq!(stands_at(&ai, chat), "Bedroom");
        assert_eq!(lock(&ai.world(chat).unwrap()).people_names().unwrap(), ["Wren"]);
    }
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

const DETAILS: &str = "<details/>";

/// `model`, with ways out of the square and words for them when it's asked.
fn model_with_ways(prompt: &str) -> Option<String> {
    let last = prompt.rsplit("<|turn>user").next().unwrap_or(prompt);
    if last.contains(DETAILS) {
        return Some(json!({ "area": "A harbor town that lives off herring.", "exits": { "Harbor Office": "Where every cargo is written down.", "Net Loft": "It smells of tar." } }).to_string());
    }
    if last.contains(START) {
        return Some(
            json!({ "area": { "name": "Westport", "kind": "settlement" }, "place": { "name": "East Square", "kind": "square", "summary": "A wet square." },
                "exits": [{ "name": "Harbor Office", "kind": "building", "way": "door" }, { "name": "Net Loft", "kind": "building", "way": "stairs" }] })
            .to_string(),
        );
    }
    model(prompt)
}

fn summaries(ai: &Ai, chat: &str) -> Vec<(String, String)> {
    let world = ai.world(chat).unwrap();
    let w = lock(&world);
    let mut q = w.db.prepare("SELECT name, summary FROM locations ORDER BY name").unwrap();
    q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

/// How often the opening's place, and then its details, were asked for.
fn openings(fake: &Fake) -> (usize, usize) {
    let of = |mark: &str| fake.slot(SLOT_BUILDER).iter().filter(|p| p.contains(mark)).count();
    (of(START), of(DETAILS))
}

/// The first reply doesn't wait for what it never reads; it's all there before the next turn, and
/// taking that reply back or writing it again leaves it there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_reply_comes_before_the_openings_details() {
    let fake = Fake::new(model_with_ways);
    let (ai, dir) = start("details", &fake);
    let mut s = opened("later", "Fog.");
    s.history.push(message("p1", "player", "I start on the steps of East Square, with rain on my collar."));
    let note = ai.resolve_turn(&s).await.unwrap().unwrap().note;
    assert!(note.contains("Harbor Office") && note.contains("A wet square."), "{note}");
    assert_eq!(openings(&fake), (1, 0), "only what the reply needs");
    assert!(summaries(&ai, "later").iter().all(|(n, said)| said.is_empty() || n == "East Square"));

    s.history.push(message("n1", "narrator", "The rain keeps on."));
    prewarm_story(ai.clone(), s.clone()).await.unwrap();
    let whole = summaries(&ai, "later");
    let said = |n: &str| whole.iter().find(|(name, _)| name == n).unwrap().1.clone();
    assert_eq!((said("Westport"), said("Net Loft")), ("A harbor town that lives off herring.".into(), "It smells of tar.".into()));
    assert_eq!(openings(&fake), (1, 1));
    s.history[2] = message("n1", "narrator", "The rain lets up at last.");
    prewarm_story(ai.clone(), s.clone()).await.unwrap();
    s.history.pop();
    prewarm_story(ai.clone(), s.clone()).await.unwrap();
    assert_eq!((summaries(&ai, "later"), openings(&fake)), (whole, (1, 1)), "nothing is lost or asked for twice");

    // Another first turn is another opening: everything starts over.
    s.history[1] = message("p1", "player", "I start on the steps of East Square, in blazing sun.");
    ai.resolve_turn(&s).await.unwrap().unwrap();
    assert_eq!(openings(&fake), (2, 1));
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

/// A story with no introduction keeps its world when its first turn is edited. What the turn
/// brought in goes with it, and is asked for again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn details_taken_back_with_their_turn_are_asked_for_again() {
    let fake = Fake::new(model_with_ways);
    let (ai, dir) = start("details-back", &fake);
    let mut s = story(json!([{ "id": "p1", "role": "player", "text": "I stand on the steps of East Square, waiting for the boat." }]));
    ai.resolve_turn(&s).await.unwrap().unwrap();
    ai.finish_opening(&s, queue::TURN, "p1").await.unwrap();
    let whole = summaries(&ai, "turns");
    assert!(whole.iter().all(|(_, said)| !said.is_empty()), "{whole:?}");
    ai.finish_opening(&s, queue::TURN, "p1").await.unwrap();
    assert_eq!(openings(&fake).1, 1, "nothing is missing now");
    lock(&ai.world("turns").unwrap()).undo(&["p1".into()]).unwrap();
    assert!(summaries(&ai, "turns").iter().any(|(_, said)| said.is_empty()));
    s.history[0].text = "I stand on the steps of East Square, and the boat is late.".into();
    ai.finish_opening(&s, queue::TURN, "p1").await.unwrap();
    assert_eq!(summaries(&ai, "turns"), whole);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

/// A first turn that heads through one of the ways on needs to know what's there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_first_turn_that_leaves_waits_for_the_details() {
    let fake = Fake::new(|p| {
        // The interpreter: through the door, by the id its scene gives it.
        let state = p.rsplit("<|turn>user").next().and_then(|l| l.split_once("<state>\n")).and_then(|(_, l)| l.split_once("\n</state>"));
        if let Some(state) = state.and_then(|(s, _)| serde_json::from_str::<Value>(s).ok()) {
            let id = state["exits"].as_array().unwrap().iter().find(|e| e[1] == "Harbor Office").map(|e| e[0].clone());
            return Some(json!({ "goes": "leaves", "actions": [{ "kind": "move", "target": id }], "travel": null }).to_string());
        }
        model_with_ways(p)
    });
    let (ai, dir) = start("details-move", &fake);
    let mut s = opened("moves", "Fog.");
    s.history.push(message("p1", "player", "I start in East Square and walk into the Harbor Office."));
    ai.resolve_turn(&s).await.unwrap().unwrap();
    let (_, asked) = openings(&fake);
    let place = stands_at(&ai, "moves");
    assert!((asked, place.as_str()) == (1, "Harbor Office"), "{asked} {place}");
    let built = fake.wrote("<build/>");
    assert!(built.iter().any(|p| p.contains("Where every cargo is written down.") && p.contains("lives off herring")), "{built:?}");
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

/// The place a first turn sets is built while it's typed, and used only for those very words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scene_the_player_types_is_built_before_they_send_it() {
    let fake = Fake::new(model_with_ways);
    let (ai, dir) = start("draft", &fake);
    let typed = |chat: &str, intro: &str, text: &str| {
        let mut s = opened(chat, intro);
        s.history.push(message("draft", "player", text));
        s
    };
    let built = |chat: &str| {
        let ahead = lock(&ai.drafts).get(chat).cloned().unwrap();
        async move {
            tokio::time::timeout(Duration::from_secs(5), async {
                while lock(&ahead.whole).is_none() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap()
        }
    };
    const SCENE: &str = "I start on the steps of East Square, with rain on my collar.";
    let mut s = typed("same", "Fog.", SCENE);
    for _ in 0..2 {
        ai.clone().start_ahead(&s);
    }
    built("same").await;
    assert_eq!(openings(&fake), (1, 1), "once, details and all");
    assert!(lock(&ai.world("same").unwrap()).player().unwrap().is_none(), "nothing is written to the world yet");
    s.history[1] = message("p1", "player", SCENE);
    ai.resolve_turn(&s).await.unwrap().unwrap();
    assert_eq!((openings(&fake), stands_at(&ai, "same").as_str()), ((1, 1), "East Square"));
    assert!(summaries(&ai, "same").iter().all(|(_, said)| !said.is_empty()));
    // Too late to be of any use.
    ai.clone().start_ahead(&typed("same", "Fog.", "I start somewhere else entirely, on a hill."));
    assert_eq!(openings(&fake), (1, 1));

    // Other words were sent: what was built from the first ones is never used.
    let mut s = typed("changed", "Fog.", SCENE);
    ai.clone().start_ahead(&s);
    built("changed").await;
    s.history[1] = message("p1", "player", "I start on the steps of East Square at noon.");
    ai.resolve_turn(&s).await.unwrap().unwrap();
    assert_eq!(openings(&fake), (3, 2));
    assert!(fake.slot(SLOT_BUILDER).last().unwrap().contains("at noon"));

    // Nothing to build from: a few letters, words to the storyteller, spoken words alone, or a
    // turn that acts where the introduction already put them.
    for (intro, text) in [("Fog.", "I st"), ("Fog.", "OOC: how long can my opening be?"), ("Fog.", "\"Is anyone there at all?\""), (SQUARE, "I walk over to the boy on the steps.")] {
        assert!(!compose::draft_sets_start(&typed("none", intro, text)), "{text}");
    }
    assert!(compose::draft_sets_start(&typed("none", SQUARE, "I am in my kitchen in Atlanta.")));
    let mut late = typed("none", "Fog.", SCENE);
    late.history.insert(1, message("p0", "player", "I look up."));
    assert!(!compose::draft_sets_start(&late), "the story is under way");
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

/// A Character's story brought into a World or Scenario: a new save that goes on from where the
/// first one stands, with the setting around it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_story_goes_on_in_the_setting_it_is_brought_into() {
    let fake = Fake::new(model);
    let (ai, dir) = start("setting", &fake);
    let mut s = opened("alone", SQUARE);
    s.card = serde_json::from_value(json!({ "kind": "character", "name": "Mira", "description": "Mira keeps the Lantern House in Fernhollow." })).unwrap();
    s.history.push(message("p1", "player", "I look at the boy."));
    let turn = ai.resolve_turn(&s).await.unwrap().unwrap();
    let kept = story::Note { text: format!("{} The boy waves.", turn.note), ..Default::default() };
    let key = story::note_key(&s.history[1]);
    lock(&ai.stories).get("alone").notes.insert(key.clone(), kept.clone());
    lock(&ai.stories).save("alone");
    s.history.push(message("n1", "narrator", "The boy waves back."));
    ai.sync_world(&s).unwrap();

    ai.copy_story("alone", "brought", true).unwrap();
    let mut t = s.clone();
    t.chat_id = "brought".into();
    t.setting = Some(serde_json::from_value(json!({ "kind": "scenario", "name": "The Flood", "description": "The dam above Westport is failing.\n\n# Goal\nFind the saboteur." })).unwrap());
    t.history.push(message("p2", "player", "I ask him about the dam."));
    assert_eq!(lock(&ai.stories).get("brought").notes[&key].text, kept.text, "the storyteller's notes came along");
    let starts = fake.wrote(START).len();
    ai.sync_world(&t).unwrap();
    ai.compile_scenario(&t).await.unwrap();
    ai.resolve_turn(&t).await.unwrap().unwrap();
    assert_eq!(stands_at(&ai, "brought"), stands_at(&ai, "alone"), "where they stood is where they stand");
    assert_eq!(fake.wrote(START).len(), starts, "nothing already made is made again");
    assert!(fake.wrote("<scenario>").iter().any(|p| p.contains("Find the saboteur")), "the Scenario's goal was read");
    let prompt = ai.narrator_prompt(&t, Open::None, None, &Query::default()).await;
    assert!(prompt.contains("Lantern House") && prompt.contains("The dam above Westport") && prompt.contains("The boy waves back."));
    assert!(!prompt.contains("saboteur"));
    // The first save never hears of any of it.
    assert!(lock(&ai.world("alone").unwrap()).meta("scenario").unwrap().is_none());
    assert!(!ai.narrator_prompt(&s, Open::None, None, &Query::default()).await.contains("dam"));

    // A chat log never opened has nothing to copy, and starts its world when it's played.
    ai.copy_story("log", "log-brought", false).unwrap();
    assert!(!ai.paths.world_db("log").exists() && !ai.paths.world_db("log-brought").exists());
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

/// A branch stands where the story stood at the message it was made at, and the story it came
/// from never notices.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_branch_goes_on_from_an_earlier_moment_and_the_story_stays() {
    let fake = Fake::new(model);
    let (ai, dir) = start("branch", &fake);
    let mut s = opened("trunk", SQUARE);
    s.history.push(message("p1", "player", "I look at the boy."));
    ai.resolve_turn(&s).await.unwrap().unwrap();
    s.history.push(message("n1", "narrator", "The boy waves back."));
    ai.sync_world(&s).unwrap();
    let trunk = ai.world("trunk").unwrap();
    let then = lock(&trunk).now().unwrap();
    // What two later messages did.
    {
        let mut w = lock(&trunk);
        w.set_turn("p2", "").unwrap();
        w.advance(600).unwrap();
        w.set_meta("later", "1").unwrap();
        w.set_turn("n2", "v").unwrap();
        w.record_death().unwrap();
        w.set_turn("", "").unwrap();
    }
    let kept: Vec<String> = s.history.iter().map(|m| m.id.clone()).collect();
    ai.new_save("limb", || {
        ai.copy_story("trunk", "limb", false)?;
        lock(&*ai.world("limb")?).cut_to(&kept).map(|_| ())
    })
    .unwrap();
    let at = glance_at(&ai.paths, "limb").unwrap();
    assert_eq!((at.time, at.fallen), (crate::world::clock::describe(then), false));
    {
        let limb = ai.world("limb").unwrap();
        let w = lock(&limb);
        assert!(w.meta("later").unwrap().is_none() && w.now().unwrap() == then);
    }
    let mut t = s.clone();
    t.chat_id = "limb".into();
    t.history.push(message("p2b", "player", "I look at the boy."));
    let starts = fake.wrote(START).len();
    ai.sync_world(&t).unwrap();
    ai.resolve_turn(&t).await.unwrap().unwrap();
    assert_eq!(fake.wrote(START).len(), starts, "nothing already made is made again");
    assert_eq!(stands_at(&ai, "limb"), stands_at(&ai, "trunk"));
    assert!(glance_at(&ai.paths, "trunk").unwrap().fallen, "the first story keeps its ending");
    assert_eq!(lock(&trunk).now().unwrap(), then + 600);
    // One that fails partway leaves nothing behind.
    assert!(ai.new_save("broken", || ai.copy_story("trunk", "broken", false).and(Err("no".into()))).is_err());
    assert!(!ai.paths.story_dir("broken").exists());
    drop(trunk);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

/// What the hours did to the player's body between turns reaches the narrator, on one turn only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_poison_that_ran_out_between_turns_is_told_on_the_next_one() {
    let fake = Fake::new(model);
    let (ai, dir) = start("bodynews", &fake);
    let mut s = opened("bodynews", SQUARE);
    s.history.push(message("p1", "player", "I look at the boy."));
    ai.resolve_turn(&s).await.unwrap().unwrap();
    s.history.push(message("n1", "narrator", "The boy waves back."));
    ai.sync_world(&s).unwrap();
    {
        let world = ai.world("bodynews").unwrap();
        let mut w = lock(&world);
        w.set_turn("n1", &story::variant("The boy waves back.")).unwrap();
        let p = w.player().unwrap().unwrap();
        w.add_effect(p, "nightshade", "poison", 1).unwrap();
        w.advance(90).unwrap();
        w.set_turn("", "").unwrap();
    }
    s.history.push(message("p2", "player", "I look at the boy."));
    let told = ai.resolve_turn(&s).await.unwrap().unwrap().note;
    let event = told.split_once("<event>").and_then(|(_, t)| t.split_once("</event>")).map(|(e, _)| e).unwrap_or_default();
    assert!(event.contains("The poison has left"), "{told}");
    s.history.push(message("n2", "narrator", "The boy laughs."));
    ai.sync_world(&s).unwrap();
    s.history.push(message("p3", "player", "I look at the boy."));
    let next = ai.resolve_turn(&s).await.unwrap().unwrap().note;
    assert!(!next.contains("The poison has left"), "{next}");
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

#[tokio::test]
async fn plans_are_not_indexed_or_tracked_and_edits_clear_old_vectors() {
    let fake = Fake::new(model);
    let (ai, dir) = start("private-plans", &fake);
    let mut s = story(json!([
        {"id":"p","role":"player","text":"I ask about the bell."},
        {"id":"n","role":"narrator","text":"She answers. The sapphire bell is missing."}
    ]));
    let world = ai.world("turns").unwrap();
    lock(&world).ensure_player("Wren","Westport").unwrap();
    ai.sync_memory(&s).unwrap();
    assert!(!lock(&world).pending_passages(8).unwrap().is_empty());
    s.history[1].text = "She answers.\nThe user wants me to rewrite the specified passage.".into();
    ai.sync_memory(&s).unwrap();
    assert!(lock(&world).pending_passages(8).unwrap().is_empty());
    assert!(ai.track(&s).await.unwrap().is_none());
    ai.perform(&s).await.unwrap();
    assert!(compose::exchange(&s, 0..2, 2500).is_empty());
    drop(world);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn long_history_preserves_valid_recall_and_drops_superseded_private_and_planning_text() {
    let fake = Fake::new(model);
    let (ai, dir) = start("legacy-history", &fake);
    let mut s = story(json!([
        {"id":"p","role":"player","text":"I ask about the sign."},
        {"id":"n","role":"narrator","text":"The player is Rowan Grey. The violet star marks the trail to Amberwick."},
        {"id":"p1","role":"player","text":"I text Oda, “Find the hidden quartzstone.”"},
        {"id":"n1","role":"narrator","text":"She sends back the location of the quartzstone."},
        {"id":"p2","role":"player","text":"I wait."},
        {"id":"n2","role":"narrator","text":"The user wants me to rewrite the alabaster passage."}
    ]));
    let world = ai.world("turns").unwrap();
    lock(&world).ensure_player("Wren","Westport").unwrap();
    let indexed = || lock(&world).pending_passages(10000).unwrap().into_iter().map(|(_,t)| t).collect::<Vec<_>>().join("\n");
    for count in [2000, 5000, 10000] {
        for i in s.history.len()/2..count/2 {
            s.history.push(message(&format!("p{i}"), "player", "I walk down the street."));
            s.history.push(message(&format!("n{i}"), "narrator", "Another house comes into view."));
        }
        assert_eq!(s.history.len(), count);
        ai.sync_memory(&s).unwrap();
        let text = indexed();
        assert!(text.contains("Amberwick"));
        for private in ["Rowan Grey", "quartzstone", "alabaster"] { assert!(!text.contains(private)); }
        s.history.push(message("ask", "player", "Where is Amberwick?"));
        let recalled = ai.recall_for(&s, count - 30, &[], &Query::default());
        assert!(recalled.memories.iter().any(|m| m.text.contains("violet star")));
        let original = std::mem::replace(&mut s.history[1].text, "A copper arrow marks the trail to Amberwick.".into());
        ai.sync_memory(&s).unwrap();
        let recalled = ai.recall_for(&s, count - 30, &[], &Query::default());
        assert!(recalled.memories.iter().any(|m| m.text.contains("copper arrow")));
        assert!(!indexed().contains("violet star"));
        s.history[1].text = original;
        s.history.pop();
    }
    drop(world);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_first_turn_that_sets_the_scene_is_read_for_bonds_and_the_hour() {
    let after = |answer: &str| {
        let mut s = opened("o", SQUARE);
        s.history.push(message("p", "player", answer));
        (compose::scene_reply(&s), compose::bonds_prompt(&s, &[]))
    };
    let (reply, prompt) = after("“Rough water?” We are aboard our barge, married ten years, as the eveing bells ring.");
    let reply = reply.unwrap();
    assert!(reply.contains("married ten years") && !reply.contains("Rough water"), "{reply}");
    assert!(prompt.contains("<reply>\n") && prompt.contains("married ten years"), "{prompt}");
    assert_eq!(crate::world::clock::opening_time(&reply), crate::world::clock::opening_time("evening"));
    // Acting in the introduction's scene sets nothing, so the reading made ahead of it still holds.
    let (reply, prompt) = after("I walk to the cafe.");
    assert!(reply.is_none() && !prompt.contains("<reply>\n"));

    // An introduction that leaves the scene to the player: whatever they answer sets it.
    let mut s = opened("o", "Write your own opening here.");
    s.history.push(message("p", "player", "I dry the plates while my wife hums at the sink."));
    assert!(compose::scene_reply(&s).is_some_and(|r| r.contains("my wife")));
    assert!(compose::bonds_prompt(&s, &[]).contains("<reply>\nI dry the plates while my wife"));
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
    for yes in ["“Hello?” I look around at the scene before us", "I walk to the cafe.", "I walk over to the boy.", "\"Who are you?\"", "Wren pulls her hood up and heads for the customs house.", "I check my satchel for the letter, then cross East Square.", "*I wave at him.* \"Atlanta? Never heard of it.\"", ""] {
        assert!(keeps(yes), "{yes}");
    }
    for no in [
        "Atlanta, Georgia.", "I'm in my kitchen in Atlanta.", "I wake up in a hospital bed.", "I am a blacksmith with a shop on the hill.", "It is 1923 and I am on a train.", "Two hours later, I reach the inn.",
        "I am in my bedroom, alone.", "I am at home, not in the square.", "I am on a ship at sea.", "I'm aboard a ship.", "We are inside a cave.", "I am alone.",
        "Wren is in a tiny room.", "I am not here.", "I sit inside a cabin.",
        "A small farm outside the walls.", "Let's start on the ship instead.",
    ] {
        assert!(!keeps(no), "{no}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_objective_scan_and_long_backlog_do_not_skip_promises() {
    let fake = Fake::new(|p| {
        let first = p.rsplit("<|turn>user").next().unwrap().contains("answer 0.");
        first.then(|| json!({"update":[],"open":[{"kind":"promise","text":"Bring Mira the herbs","who":"Mira","due_hours":5,"on_player":true}]}).to_string())
    });
    let (ai, dir) = start("first-reading", &fake);
    let mut s = opened("turns", SQUARE);
    let world = ai.world("turns").unwrap();
    lock(&world).ensure_player("Wren", "Westport").unwrap();
    for (start, count) in [(0, 10), (10, 35)] {
        exchanges(&mut s, start, count);
        ai.sync_memory(&s).unwrap();
        ai.clone().keep_threads(Arc::new(s.clone()), ai.bump("turns")).await;
        assert_eq!(read(&fake).concat(), (0..start + count).collect::<Vec<_>>());
        assert_eq!(lock(&world).open_threads().unwrap().len(), 1);
    }
    // A deliberate pause has its own boundary. Do not charge the GPU for the paused turns.
    s.systems.archivist = false;
    exchanges(&mut s, 45, 4);
    ai.sync_world(&s).unwrap();
    s.systems.archivist = true;
    exchanges(&mut s, 49, 1);
    ai.clone().keep_threads(Arc::new(s), ai.bump("turns")).await;
    assert_eq!(read(&fake).last().unwrap(), &[49]);
    drop(world);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn taking_over_a_paused_place_never_restarts_its_finished_cast() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let first = Arc::new(AtomicBool::new(true));
    let flag = first.clone();
    let fake = Fake::new(move |p| {
        if p.rsplit("<|turn>user").next().unwrap().contains("<people/>") && flag.swap(false, Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(900));
        }
        Some("{}".into())
    });
    let (ai, dir) = start("prefetch", &fake);
    let s = opened("turns", SQUARE);
    let world = ai.world("turns").unwrap();
    let loc = {
        let w = lock(&world);
        let player = w.add_entity("player", "Wren", None, 2).unwrap();
        let st: build::StartIn = serde_json::from_value(json!({
            "area":{"name":"Westport"},"place":{"name":"Square"},"exits":[{"name":"Tea Shop","kind":"building","way":"door"}]
        })).unwrap();
        let at = w.apply_start(&mut Referee::seeded(42), player, &st).unwrap();
        w.unbuilt_exits(at).unwrap()[0]
    };
    let bg = tokio::spawn(ai.clone().prefetch(Arc::new(s.clone()), ai.bump("turns")));
    tokio::time::timeout(Duration::from_secs(5), async {
        while first.load(Ordering::SeqCst) { tokio::time::sleep(Duration::from_millis(5)).await; }
    }).await.unwrap();
    let hold = ai.gpu.hold(queue::TURN);
    ai.build_place(&s, loc, queue::TURN).await.unwrap();
    assert!(lock(&world).is_built(loc).unwrap());
    drop(hold);
    bg.await.unwrap();
    let calls = fake.slot(if loc % 2 == 0 { SLOT_BUILDER } else { engine::SLOT_BUILDER_B });
    assert_eq!(calls.iter().filter(|p| p.contains("<people/>")).count(), 2, "{calls:?}");
    assert_eq!(calls.iter().filter(|p| p.contains("<build/>")).count(), 1);
    assert!(lock(&ai.queued).is_empty());
    drop(world);
    drop(ai);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_blank_card_keeps_named_possessions_without_inventing_work_clothes() {
    let mut s = opened("blank", "The brass key is in your hand.");
    s.card.description = "<player_role>Wren runs a potion shop and wears a silver rapier.</player_role>".into();
    s.player.description.clear();
    let mut sheet: SheetIn = serde_json::from_value(json!({"gear":[
        {"name":"potion shop apron"}, {"name":"silver rapier"}, {"name":"brass key"}
    ]})).unwrap();
    compose::prepare_sheet(&s, "", &mut sheet);
    assert_eq!(sheet.gear.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["silver rapier", "brass key"]);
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
        let w = World::in_memory().unwrap();
        let player = w.add_entity("player", "Wren", None, 2).unwrap();
        let mut parsed: SheetIn = serde_json::from_value(sheet.clone()).unwrap();
        compose::prepare_sheet(&s, "", &mut parsed);
        w.apply_sheet(&mut Referee::seeded(42), player, &parsed).unwrap();
        let items: String = w.db.query_row("SELECT coalesce(group_concat(name), '') FROM items WHERE owner_id=?1", [player], |r| r.get(0)).unwrap();
        let items = items.to_lowercase();
        if card.contains("<player_role>") {
            assert!(items.contains("rapier") && !items.contains("shop"), "{items}");
        } else {
            assert!(items.contains("key") && items.contains("crossbow"), "{items}");
        }
        out.push(sheet.to_string().to_lowercase());
    }
    ai.engine.stop();
    std::thread::sleep(Duration::from_millis(500));
    let _ = std::fs::remove_dir_all(&data);
    assert!(out[0].contains("key") && out[0].contains("crossbow"), "{}", out[0]);
    assert!(out[1].contains("rapier") && !out[1].contains("destitute"), "{}", out[1]);
    assert!(!out[0].contains("destitute"), "{}", out[0]);
}

/// Narration switched to the local model (Settings > Online) while the online storyteller keeps
/// failing: the local model takes the call at once, nobody is asked, and a connection check still
/// under way doesn't light the status again. Alone, since the API settings are the whole
/// process's: cargo test switching_to_local -- --ignored
#[test]
#[ignore = "changes the API settings every other test shares"]
fn switching_to_local_mid_turn_hands_it_over_without_a_question() {
    // An online provider that takes a moment, then is always out of order.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = hits.clone();
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            let counted = counted.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 65536];
                let _ = c.read(&mut buf);
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(300));
                let _ = c.write_all(b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 4\r\n\r\nbusy");
            });
        }
    });
    let hits = || hits.load(std::sync::atomic::Ordering::SeqCst);
    let fake = Fake::new(|_| Some("The harbor bell rings.".into()));
    let (ai, dir) = start("switch", &fake);
    let profile = json!({ "id": "p1", "name": "Mine", "provider": "custom", "baseUrl": url, "key": "k", "model": "m", "narration": false });
    fs::create_dir_all(dir.join("Settings")).unwrap();
    fs::write(
        dir.join("Settings").join("api.json"),
        json!({ "config": profile, "profiles": [profile], "caps": { "target": format!("{url}|m"), "params": [], "thinking": [], "json": "none", "maxKey": "max_tokens" } }).to_string(),
    )
    .unwrap();
    api::init(&dir);
    assert_eq!((api::narrating(), api::active_profile()), (false, None), "it opens on the local model, its profile kept");
    let body = json!({ "prompt": compose::turn("user", "What do I hear?"), "id_slot": SLOT_NARRATOR, "n_predict": 50 });

    // On Local, nothing at all goes to the provider.
    tauri::async_runtime::block_on(async {
        assert_eq!(llama::complete(&ai.http, &ai.engine.narrator, body.clone()).await.unwrap(), "The harbor bell rings.");
        assert_eq!(hits(), 0);

        for streamed in [false, true] {
            api::use_profile(Some("p1")).unwrap();
            assert!(api::narrating(), "back online at once, with what the model takes already known");
            let before = (hits(), fake.slot(SLOT_NARRATOR).len());
            let (http, server, asked) = (ai.http.clone(), ai.clone(), body.clone());
            let turn = tauri::async_runtime::spawn(async move {
                if !streamed {
                    return llama::complete(&http, &server.engine.narrator, asked).await;
                }
                let (_keep, mut cancel) = tokio::sync::oneshot::channel();
                let mut told = String::new();
                llama::stream(&http, &server.engine.narrator, asked, &mut cancel, |t| {
                    told.push_str(t);
                    true
                })
                .await
                .map(|_| told)
            });
            tokio::time::sleep(Duration::from_millis(150)).await;
            assert!(hits() > before.0, "it was asking the provider");
            api::use_profile(None).unwrap();
            let r = tokio::time::timeout(Duration::from_secs(5), turn).await.expect("it didn't stop asking the provider").unwrap();
            assert!(r.is_ok(), "{r:?}");
            assert_eq!(fake.slot(SLOT_NARRATOR).len(), before.1 + 1, "the local model wrote it");
            assert!(api::last_notice().is_none(), "the player was asked what they had just answered");
            let after = hits();
            tokio::time::sleep(Duration::from_millis(1500)).await;
            assert_eq!((hits(), api::status().state.as_str()), (after, "off"), "nothing more goes to the provider");
            assert_eq!((api::active_profile(), api::profiles().len()), (None, 1), "the profile stays for later");
        }
    });
    let _ = fs::remove_dir_all(dir);
}
