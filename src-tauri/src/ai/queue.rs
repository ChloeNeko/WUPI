//! One GPU, many jobs. Every model call says how urgent it is, and this decides who runs:
//!
//! - TURN: the player is waiting (interpreter, narrator, Author, a place built on arrival). Runs at
//!   once, and the moment the player hits Send, anything in the background gets out of the way.
//! - PREP: the next turn needs it (tracker, story setup, narrator prewarm). Runs at once and is
//!   never interrupted; the next turn waits for it rather than racing it.
//! - IDLE (Director, then prefetching places, then warming caches): only while nothing more
//!   urgent is running or waiting, one at a time, most urgent first. If something more urgent
//!   shows up mid-generation, the call is dropped (llama-server stops when the request goes away)
//!   and started again once the GPU is free. Its slot keeps the cached prompt, so starting over
//!   only costs the tokens it had written.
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
pub const PREFETCH: u8 = 3;
pub const WARM: u8 = 4;

/// Idle work gets out of the way; urgent work doesn't.
fn yields(prio: u8) -> bool {
    prio >= DIRECTOR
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
        // Nothing as urgent or more is running, and nothing more urgent (or the same, but
        // earlier) is waiting.
        !i.active.iter().any(|(other, p)| *other != id && *p <= prio) && !i.waiting.iter().any(|&(p, other)| (p, other) < (prio, id))
    }

    /// Should this running job get out of the way?
    fn outranked(&self, prio: u8, id: u64) -> bool {
        if !yields(prio) {
            return false;
        }
        let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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
    async fn idle_jobs_run_one_at_a_time_most_urgent_first() {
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
