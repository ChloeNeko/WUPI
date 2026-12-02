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

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Mutex;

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
        Gpu { inner: Mutex::new(Inner::default()), tick: watch::channel(0).0 }
    }

    fn change(&self, f: impl FnOnce(&mut Inner)) {
        {
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut i);
        }
        self.tick.send_modify(|t| *t = t.wrapping_add(1));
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
        loop {
            if self.free_for(prio, id) {
                break;
            }
            if rx.changed().await.is_err() {
                break;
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
        loop {
            if self.outranked(prio, id) {
                return;
            }
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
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
                None => eprintln!("[ai] {label} paused for the player's turn, will pick up after"),
            }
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
