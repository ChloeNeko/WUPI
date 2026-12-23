//! One GPU, many jobs. Every model call says how urgent it is, and this decides who runs:
//!
//! - TURN: the player is waiting (interpreter, narrator, Author, a place built on arrival). Runs at
//!   once, and the moment the player hits Send, anything in the background gets out of the way.
//! - PREP: the next turn needs it (tracker, story setup, narrator prewarm). Runs at once and is
//!   never interrupted; the next turn waits for it rather than racing it.
//! - IDLE (Director, then the Archivist, then places built ahead, then offscreen lives, then
//!   warming caches): only while nothing more urgent is running or waiting, one at a time, most
//!   urgent first. If something more urgent shows up mid-generation, the call is dropped
//!   (llama-server stops when the request goes away) and started again once the GPU is free. Its
//!   slot keeps the cached prompt, so starting over only costs the tokens it had written. That
//!   cost is why long idle jobs are cut into stages (a place is three calls, see
//!   Ai::build_place): a dropped call loses one stage, never the whole job. Measured on the
//!   2026-11-08 playtest, whole-place calls were dropped twice a turn and took up to 12 minutes
//!   to land, so most arrivals built their place while the player waited.
//!
//! Nothing here knows what the jobs are; they just wrap their requests in `run` or hold a lane
//! open with `hold` for a stretch of work.
//!
//! **When something else needs the GPU** (a game, another model), every answer comes back slow.
//! Each local answer's writing speed is noted (`Pause::note`, from llama.rs) against what's usual
//! for its kind: the narrator, a job alone, or two side by side. Two answers in a row under 40% of
//! usual pause the background work for ten minutes: it waits, and what's running is dropped to
//! start over later, so the other program gets the GPU and nothing piles up. The player's own
//! turns still run. A turn back at 70% of usual ends the pause early; otherwise the background
//! tries again when it's up, and pauses again if it's still slow. Slow answers never become the
//! usual, so a long game can't wear the measure down. If WUPI starts while the GPU is already
//! busy, slow is all it knows and it never pauses: the guard only ever holds work back.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::watch;

pub const TURN: u8 = 0;
pub const PREP: u8 = 1;
pub const DIRECTOR: u8 = 2;
/// The Archivist: a few tokens most turns, and the narrator's threads go stale without it, so it
/// never waits behind a queue of places being built.
pub const THREADS: u8 = 3;
/// Places built ahead of the player, a stage at a time.
pub const PREFETCH: u8 = 4;
/// Offscreen lives and the wider world: worth doing, never worth holding a place up for.
pub const LIVES: u8 = 5;
pub const WARM: u8 = 6;

/// Idle work gets out of the way; urgent work doesn't.
fn yields(prio: u8) -> bool {
    prio >= DIRECTOR
}

/// Background work nobody is watching for. The Director isn't one of them: the player may be
/// looking at its shimmer, so it runs alone.
fn background(prio: u8) -> bool {
    prio >= THREADS
}

/// How many background jobs may write at once. Measured on the dev machine (2026-11-14, Fenrir
/// on a 12 GB card): one job alone writes about 42 tokens a second, two side by side 29 and 28
/// each, a third more work in the same idle time. Each has its own slot, so they never share a
/// cache. Anything the player waits on still gets the GPU to itself.
const LANES: usize = 2;

/// Under this share of the usual speed, an answer is slow...
const SLOW_SHARE: f64 = 0.4;
/// ...and this many slow ones in a row pause the background...
const STRIKES: u32 = 2;
/// ...for this long.
const PAUSE: Duration = Duration::from_secs(10 * 60);
/// A turn at this share of the usual speed ends a pause early.
const RECOVERED_SHARE: f64 = 0.7;
/// Only answers at this share or better count toward the usual speed.
const USUAL_SHARE: f64 = 0.6;
/// Speeds remembered for each kind of answer, and how many make a usual speed.
const KEEP: usize = 12;
const MIN_SAMPLES: usize = 4;
/// A shorter answer's speed says little.
const MIN_TOKENS: u64 = 24;

/// What kind of answer a speed came from: each has its own usual.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Kind {
    Narrator,
    Alone,
    Paired,
}

/// What noting a speed did to the pause.
#[derive(Debug, PartialEq)]
enum Change {
    None,
    Paused { speed: f64, usual: f64 },
    Resumed,
}

#[derive(Default)]
struct Speeds {
    usual: HashMap<Kind, VecDeque<f64>>,
    strikes: u32,
    until: Option<Instant>,
}

impl Speeds {
    fn usual(&self, kind: Kind) -> Option<f64> {
        let v = self.usual.get(&kind).filter(|v| v.len() >= MIN_SAMPLES)?;
        let mut s: Vec<f64> = v.iter().copied().collect();
        s.sort_by(f64::total_cmp);
        Some(s[s.len() / 2])
    }

    /// Ends a pause that has run its time.
    fn expire(&mut self, now: Instant) -> bool {
        if self.until.is_some_and(|u| now >= u) {
            self.until = None;
            self.strikes = 0;
            return true;
        }
        false
    }

    fn note(&mut self, kind: Kind, speed: f64, now: Instant) -> Change {
        let expired = self.expire(now);
        let Some(usual) = self.usual(kind) else {
            let v = self.usual.entry(kind).or_default();
            v.push_back(speed);
            return if expired { Change::Resumed } else { Change::None };
        };
        if speed < usual * SLOW_SHARE {
            self.strikes += 1;
            if self.strikes >= STRIKES && self.until.is_none() {
                self.until = Some(now + PAUSE);
                return Change::Paused { speed, usual };
            }
            return if expired { Change::Resumed } else { Change::None };
        }
        self.strikes = 0;
        if speed >= usual * USUAL_SHARE {
            let v = self.usual.entry(kind).or_default();
            v.push_back(speed);
            while v.len() > KEEP {
                v.pop_front();
            }
        }
        if self.until.is_some() && speed >= usual * RECOVERED_SHARE {
            self.until = None;
            return Change::Resumed;
        }
        if expired { Change::Resumed } else { Change::None }
    }
}

/// Whether background work is paused because the GPU is busy with something else.
pub struct Pause {
    speeds: Mutex<Speeds>,
    /// Background jobs running now, to tell which kind of answer a speed came from.
    background: AtomicUsize,
    /// Bumped when a pause starts or ends, so waiting jobs look again.
    wake: watch::Sender<u64>,
}

impl Default for Pause {
    fn default() -> Self {
        Pause { speeds: Mutex::new(Speeds::default()), background: AtomicUsize::new(0), wake: watch::channel(0).0 }
    }
}

static GLOBAL: OnceLock<Arc<Pause>> = OnceLock::new();

/// The one every engine shares.
pub fn global() -> Arc<Pause> {
    GLOBAL.get_or_init(|| Arc::new(Pause::default())).clone()
}

impl Pause {
    fn bump(&self) {
        self.wake.send_modify(|t| *t = t.wrapping_add(1));
    }

    /// When the pause ends, if background work is paused now.
    fn until(&self) -> Option<Instant> {
        let mut s = self.speeds.lock().unwrap_or_else(|e| e.into_inner());
        if s.expire(Instant::now()) {
            drop(s);
            crate::logs::line("[gpu] background work picks up again");
            self.bump();
            return None;
        }
        s.until
    }

    #[cfg(test)]
    fn paused(&self) -> bool {
        self.until().is_some()
    }

    /// A local answer finished: `slot` it was written in, how many tokens and how fast.
    pub fn note(&self, slot: u64, tokens: u64, speed: f64) {
        // The Performer's answers are written side by side, as many as there are people: slow
        // because they share, not because something else has the GPU.
        if tokens < MIN_TOKENS || !speed.is_finite() || speed <= 0.0 || super::engine::PERFORMERS.iter().any(|s| *s as u64 == slot) {
            return;
        }
        let kind = if slot == super::engine::SLOT_NARRATOR as u64 {
            Kind::Narrator
        } else if self.background.load(Ordering::SeqCst) >= 2 {
            Kind::Paired
        } else {
            Kind::Alone
        };
        let change = self.speeds.lock().unwrap_or_else(|e| e.into_inner()).note(kind, speed, Instant::now());
        match change {
            Change::None => return,
            Change::Paused { speed, usual } => crate::logs::line(&format!(
                "[gpu] background work paused for {} minutes: the GPU seems busy with something else ({speed:.1} tokens/s against a usual {usual:.1})",
                PAUSE.as_secs() / 60
            )),
            Change::Resumed => crate::logs::line("[gpu] background work picks up again"),
        }
        self.bump();
    }
}

/// Waits until `until`, or forever when there's nothing to wait for.
async fn sleep_until(until: Option<Instant>) {
    match until {
        Some(u) => tokio::time::sleep_until(tokio::time::Instant::from_std(u)).await,
        None => std::future::pending::<()>().await,
    }
}

#[derive(Default)]
struct Inner {
    next: u64,
    /// Running, by id.
    active: HashMap<u64, u8>,
    /// Waiting for their turn: (priority, id), so the set is in the order they should run.
    waiting: BTreeSet<(u8, u64)>,
}

pub struct Gpu {
    inner: Mutex<Inner>,
    /// Bumped on every change, so waiters re-check.
    tick: watch::Sender<u64>,
    /// Background work holds back while the GPU is busy with something else.
    pause: Arc<Pause>,
}

/// Keeps a job registered as running until it's dropped, however its future ends.
pub struct Hold<'a> {
    gpu: &'a Gpu,
    id: u64,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.gpu.change(|i| {
            i.active.remove(&self.id);
        });
    }
}

impl Default for Gpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Gpu {
    pub fn new() -> Self {
        Self::with_pause(global())
    }

    fn with_pause(pause: Arc<Pause>) -> Self {
        Gpu { inner: Mutex::new(Inner::default()), tick: watch::channel(0).0, pause }
    }

    fn change(&self, f: impl FnOnce(&mut Inner)) {
        {
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut i);
            self.pause.background.store(i.active.values().filter(|p| background(**p)).count(), Ordering::SeqCst);
        }
        self.tick.send_modify(|t| *t = t.wrapping_add(1));
    }

    /// When background work may go again, while the GPU is busy with something else.
    fn paused_until(&self, prio: u8) -> Option<Instant> {
        if background(prio) { self.pause.until() } else { None }
    }

    fn id(&self) -> u64 {
        let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        i.next += 1;
        i.next
    }

    /// May this waiting job start?
    fn free_for(&self, prio: u8, id: u64) -> bool {
        if !yields(prio) {
            return true;
        }
        if self.paused_until(prio).is_some() {
            return false;
        }
        let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // Nothing more urgent (or the same, but earlier) is waiting.
        let first_in_line = !i.waiting.iter().any(|&(p, other)| (p, other) < (prio, id));
        if background(prio) {
            // Nothing the player waits on is running, and a lane is free.
            let urgent = i.active.iter().any(|(other, p)| *other != id && !background(*p));
            let running = i.active.iter().filter(|(other, p)| **other != id && background(**p)).count();
            return first_in_line && !urgent && running < LANES;
        }
        // Nothing as urgent or more is running.
        first_in_line && !i.active.iter().any(|(other, p)| *other != id && *p <= prio)
    }

    /// Should this running job get out of the way?
    fn outranked(&self, prio: u8, id: u64) -> bool {
        if !yields(prio) {
            return false;
        }
        // The GPU is busy with something else: background work gets out of its way too.
        if self.paused_until(prio).is_some() {
            return true;
        }
        let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if background(prio) {
            // Background jobs share the lanes and never push each other out: a place half
            // written isn't dropped for the Archivist, which takes the other lane or waits a few
            // seconds. Only work the player waits on clears them.
            return i.active.iter().any(|(other, p)| *other != id && !background(*p)) || i.waiting.iter().any(|&(p, _)| !background(p));
        }
        i.active.iter().any(|(other, p)| *other != id && *p < prio) || i.waiting.iter().any(|&(p, _)| p < prio)
    }

    /// Registers urgent work (TURN or PREP) for as long as the guard lives. Idle work yields the
    /// moment this is called.
    pub fn hold(&self, prio: u8) -> Hold<'_> {
        let id = self.id();
        self.change(|i| {
            i.active.insert(id, prio);
        });
        Hold { gpu: self, id }
    }

    /// Waits until a job of this priority may start, then registers it as running.
    async fn admit(&self, prio: u8, id: u64) -> Hold<'_> {
        let mut rx = self.tick.subscribe();
        self.change(|i| {
            i.waiting.insert((prio, id));
        });
        // If the waiting job is dropped while waiting, take it off the list.
        struct Leave<'a>(&'a Gpu, u8, u64, bool);
        impl Drop for Leave<'_> {
            fn drop(&mut self) {
                if !self.3 {
                    let (p, id) = (self.1, self.2);
                    self.0.change(|i| {
                        i.waiting.remove(&(p, id));
                    });
                }
            }
        }
        let mut leave = Leave(self, prio, id, false);
        let mut wake = self.pause.wake.subscribe();
        loop {
            if self.free_for(prio, id) {
                break;
            }
            tokio::select! {
                r = rx.changed() => if r.is_err() { break },
                _ = wake.changed() => {}
                _ = sleep_until(self.paused_until(prio)) => {}
            }
        }
        leave.3 = true;
        drop(leave);
        self.change(|i| {
            i.waiting.remove(&(prio, id));
            i.active.insert(id, prio);
        });
        Hold { gpu: self, id }
    }

    /// Resolves once this running job has been outranked.
    async fn outranked_wait(&self, prio: u8, id: u64) {
        let mut rx = self.tick.subscribe();
        let mut wake = self.pause.wake.subscribe();
        loop {
            if self.outranked(prio, id) {
                return;
            }
            tokio::select! {
                r = rx.changed() => if r.is_err() { std::future::pending::<()>().await },
                _ = wake.changed() => {}
            }
        }
    }

    /// Runs one model call at this priority. Idle calls wait their turn, and if something more
    /// urgent arrives while they run, the call is dropped and made again once it's their turn.
    pub async fn run<T, F, Fut>(&self, prio: u8, label: &str, mut call: F) -> Result<T, String>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, String>>,
    {
        let id = self.id();
        loop {
            let hold = self.admit(prio, id).await;
            if !yields(prio) {
                let r = call().await;
                drop(hold);
                return r;
            }
            let outcome = tokio::select! {
                r = call() => Some(r),
                _ = self.outranked_wait(prio, id) => None,
            };
            drop(hold);
            match outcome {
                Some(r) => return r,
                None if self.paused_until(prio).is_some() => eprintln!("[ai] {label} paused while the GPU is busy with something else, will pick up after"),
                None => eprintln!("[ai] {label} paused for the player's turn, will pick up after"),
            }
        }
    }

    /// Runs one idle call the player's turn may take over. Waits its turn like any idle call. Once
    /// outranked it goes on for `wait`, and is dropped unless it's claimed by then; claimed, it
    /// runs to its end, since whoever claimed it is waiting for it. None when it was dropped, or
    /// claimed before it had started.
    pub async fn run_claimed<T>(&self, prio: u8, claim: &mut watch::Receiver<super::Claim>, wait: Duration, call: impl Future<Output = T>) -> Option<T> {
        use super::Claim;
        let id = self.id();
        let _hold = tokio::select! {
            h = self.admit(prio, id) => h,
            _ = claim.wait_for(|c| *c != Claim::Open) => return None,
        };
        tokio::pin!(call);
        let mut claim = claim.clone();
        let given_up = async {
            let decided = async { claim.wait_for(|c| *c != Claim::Open).await.is_ok_and(|c| *c == Claim::Taken) };
            tokio::pin!(decided);
            let taken = tokio::select! {
                t = &mut decided => t,
                _ = self.outranked_wait(prio, id) => tokio::time::timeout(wait, &mut decided).await.unwrap_or(false),
            };
            if taken {
                std::future::pending::<()>().await
            }
        };
        tokio::select! {
            r = &mut call => Some(r),
            _ = given_up => None,
        }
    }

    /// How many jobs are running or waiting, for tests.
    #[cfg(test)]
    pub fn busy(&self) -> (usize, usize) {
        let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (i.active.len(), i.waiting.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn idle_work_gets_out_of_the_way_and_comes_back() {
        let gpu = Arc::new(Gpu::new());
        let tries = Arc::new(AtomicU32::new(0));
        let g = gpu.clone();
        let t = tries.clone();
        let idle = tokio::spawn(async move {
            g.run(PREFETCH, "test", || {
                let t = t.clone();
                async move {
                    t.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    Ok::<_, String>("built")
                }
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        {
            // The player sends: the idle call is dropped right away.
            let _turn = gpu.hold(TURN);
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(gpu.busy().1, 1, "the idle job is waiting again, not running");
        }
        assert_eq!(idle.await.unwrap().unwrap(), "built");
        assert_eq!(tries.load(Ordering::SeqCst), 2, "started over once the turn was done");
    }

    #[tokio::test]
    async fn urgent_work_is_never_interrupted() {
        let gpu = Arc::new(Gpu::new());
        let g = gpu.clone();
        let prep = tokio::spawn(async move {
            g.run(PREP, "tracker", || async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                Ok::<_, String>(1)
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _turn = gpu.hold(TURN);
        assert_eq!(prep.await.unwrap().unwrap(), 1);
    }

    #[tokio::test]
    async fn two_background_jobs_share_the_gpu_and_the_rest_wait() {
        let gpu = Arc::new(Gpu::new());
        let running = Arc::new(AtomicU32::new(0));
        let most = Arc::new(AtomicU32::new(0));
        let mut tasks = Vec::new();
        for prio in [PREFETCH, LIVES, THREADS, WARM] {
            let (g, r, m) = (gpu.clone(), running.clone(), most.clone());
            tasks.push(tokio::spawn(async move {
                g.run(prio, "background", || {
                    let (r, m) = (r.clone(), m.clone());
                    async move {
                        let now = r.fetch_add(1, Ordering::SeqCst) + 1;
                        m.fetch_max(now, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        r.fetch_sub(1, Ordering::SeqCst);
                        Ok::<_, String>(())
                    }
                })
                .await
            }));
        }
        for t in tasks {
            t.await.unwrap().unwrap();
        }
        assert_eq!(most.load(Ordering::SeqCst), 2, "two lanes, never more");
    }

    #[tokio::test]
    async fn the_director_runs_alone_and_background_work_is_not_dropped_for_its_own_kind() {
        let gpu = Arc::new(Gpu::new());
        // A place being built keeps going when the Archivist shows up: it takes the other lane.
        let tries = Arc::new(AtomicU32::new(0));
        let (g, t) = (gpu.clone(), tries.clone());
        let place = tokio::spawn(async move {
            g.run(PREFETCH, "place", || {
                let t = t.clone();
                async move {
                    t.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    Ok::<_, String>(())
                }
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        gpu.run(THREADS, "threads", || async { Ok::<_, String>(()) }).await.unwrap();
        assert_eq!(tries.load(Ordering::SeqCst), 1, "the place wasn't started over");
        place.await.unwrap().unwrap();
        // While the Director writes, background work waits.
        let g = gpu.clone();
        let director = tokio::spawn(async move {
            g.run(DIRECTOR, "director", || async {
                tokio::time::sleep(Duration::from_millis(60)).await;
                Ok::<_, String>(())
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        let g = gpu.clone();
        let waiting = tokio::spawn(async move { g.run(PREFETCH, "place", || async { Ok::<_, String>(()) }).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(gpu.busy(), (1, 1), "the Director running, the place waiting");
        director.await.unwrap().unwrap();
        waiting.await.unwrap().unwrap();
    }

    #[test]
    fn slow_answers_pause_the_background_and_a_fast_turn_ends_it() {
        let t0 = Instant::now();
        let mut s = Speeds::default();
        for i in 0..MIN_SAMPLES {
            assert_eq!(s.note(Kind::Alone, 40.0 + i as f64, t0), Change::None, "learning what's usual");
        }
        assert_eq!(s.note(Kind::Alone, 12.0, t0), Change::None, "one slow answer is a blip");
        assert_eq!(s.note(Kind::Alone, 39.0, t0), Change::None, "and a normal one starts the count over");
        assert_eq!(s.note(Kind::Alone, 12.0, t0), Change::None);
        assert!(matches!(s.note(Kind::Alone, 11.0, t0), Change::Paused { .. }), "two in a row");
        assert_eq!(s.usual(Kind::Alone), Some(41.0), "slow answers never become the usual");
        assert_eq!(s.note(Kind::Alone, 10.0, t0), Change::None, "already paused");
        // The narrator has its own usual; without one yet it can't end the pause...
        assert_eq!(s.note(Kind::Narrator, 30.0, t0), Change::None);
        assert!(s.until.is_some());
        // ...but a job back at its usual speed can.
        assert_eq!(s.note(Kind::Alone, 38.0, t0), Change::Resumed);
        // A pause also runs out on its own.
        s.note(Kind::Alone, 10.0, t0);
        s.note(Kind::Alone, 10.0, t0);
        assert!(s.until.is_some());
        assert_eq!(s.note(Kind::Alone, 10.0, t0 + PAUSE), Change::Resumed);
        assert!(s.until.is_none() && s.strikes == 1, "still slow: a fresh count, and one more pauses it again");
        assert!(matches!(s.note(Kind::Alone, 10.0, t0 + PAUSE), Change::Paused { .. }));
    }

    #[tokio::test]
    async fn background_work_waits_while_the_gpu_is_busy_but_turns_do_not() {
        let pause = Arc::new(Pause::default());
        let gpu = Arc::new(Gpu::with_pause(pause.clone()));
        // Teach it what's usual, then two slow answers.
        for _ in 0..MIN_SAMPLES {
            pause.note(4, 100, 40.0);
        }
        pause.note(4, 100, 8.0);
        pause.note(4, 100, 8.0);
        assert!(pause.paused());
        let g = gpu.clone();
        let place = tokio::spawn(async move { g.run(PREFETCH, "place", || async { Ok::<_, String>("built") }).await });
        // The Director and the player's turn still go.
        gpu.run(DIRECTOR, "director", || async { Ok::<_, String>(()) }).await.unwrap();
        gpu.run(TURN, "turn", || async { Ok::<_, String>(()) }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!place.is_finished(), "the place waits");
        // A turn back at full speed ends the pause, and the place is built.
        pause.note(4, 100, 39.0);
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), place).await.unwrap().unwrap().unwrap(), "built");
    }

    #[tokio::test]
    async fn idle_jobs_start_most_urgent_first() {
        let gpu = Arc::new(Gpu::new());
        let order = Arc::new(Mutex::new(Vec::new()));
        let blocker = gpu.hold(PREP);
        let mut tasks = Vec::new();
        for (prio, name) in [(WARM, "warm"), (PREFETCH, "place"), (DIRECTOR, "choices")] {
            let g = gpu.clone();
            let o = order.clone();
            tasks.push(tokio::spawn(async move {
                g.run(prio, name, || {
                    let o = o.clone();
                    async move {
                        o.lock().unwrap().push(name);
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok::<_, String>(())
                    }
                })
                .await
            }));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(blocker);
        for t in tasks {
            t.await.unwrap().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec!["choices", "place", "warm"]);
    }
}
