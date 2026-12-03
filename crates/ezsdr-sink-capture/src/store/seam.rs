//! Test-only seams of the store (feature `test-support`, enabled by the crate's own dev-dependency and by the server's):
//! a failing allocator, pauses of the refill thread, a probe of the real mutex, and a probe of the last owner.
//! None exists in a default build.

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, MutexGuard, Weak};
use std::time::Duration;

use super::{CaptureStore, Core, Inner};

/// How long `quiesce` waits for the refill thread before it reports an infra failure.
const QUIESCE_BOUND: Duration = Duration::from_secs(20);
/// Attempts of `is_unlocked` against another thread's hold, which is brief; a hold of `hold_lock` on this thread is answered at once.
const PROBE_TRIES: usize = 1_000;

/// Where `pause_refill` stops the refill thread.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RefillPoint {
    /// Before it allocates a chunk.
    BeforeAlloc,
    /// After it allocated one, before it relocks to publish it.
    BeforePublish,
}

/// The test's end of a pause: `reached` fires when the refill thread stops, `go` lets it continue.
pub struct RefillGate {
    /// Receives one message when the thread has stopped at the point.
    pub reached: Receiver<()>,
    /// Sending lets the thread go on (dropping it does too).
    pub go: Sender<()>,
}

struct Pause {
    reached: Sender<()>,
    go: Receiver<()>,
}

pub(super) struct Seam {
    pub(super) fail_after: AtomicU64,
    pub(super) fail_spawn: AtomicBool,
    yields: AtomicU64,
    pauses: Mutex<[Option<Pause>; 2]>,
}

impl Default for Seam {
    fn default() -> Seam {
        Seam { fail_after: AtomicU64::new(u64::MAX), fail_spawn: AtomicBool::new(false), yields: AtomicU64::new(0), pauses: Mutex::new([None, None]) }
    }
}

impl Seam {
    /// Stops the refill thread at `point` if a pause is installed there, once.
    pub(super) fn pause(&self, point: RefillPoint) {
        let pause = self.pauses.lock().unwrap_or_else(|e| e.into_inner())[point as usize].take();
        if let Some(pause) = pause {
            let _ = pause.reached.send(());
            let _ = pause.go.recv();
        }
    }
}

thread_local! {
    /// The stores (by core address) whose `hold_lock` guards are alive on this thread: the one hold the probe can tell from another thread's.
    static HELD_HERE: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The real mutex, held by the test until it is dropped.
pub struct LockHold<'a>(#[allow(dead_code)] MutexGuard<'a, Inner>, usize);

impl Drop for LockHold<'_> {
    fn drop(&mut self) {
        HELD_HERE.with(|held| {
            let mut held = held.borrow_mut();
            if let Some(at) = held.iter().position(|id| *id == self.1) {
                held.swap_remove(at);
            }
        });
    }
}

/// Observes the store's last owner and its refill thread from outside.
pub struct StoreProbe {
    core: Weak<Core>,
    ended: std::sync::Arc<AtomicBool>,
}

impl StoreProbe {
    /// The store's core is still referenced (a handle or a `Taken`).
    pub fn alive(&self) -> bool {
        self.core.upgrade().is_some()
    }

    /// The refill thread has exited.
    pub fn refill_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }
}

impl CaptureStore {
    /// Every chunk made from now on fails once `after_total_chunks` chunks have been made.
    pub fn inject_alloc_failure(&self, after_total_chunks: u64) {
        self.core().seam.fail_after.store(after_total_chunks, Ordering::SeqCst);
    }

    /// Installs a one-shot pause of the refill thread at `point`; install it before `arm()`.
    pub fn pause_refill(&self, point: RefillPoint) -> RefillGate {
        let (reached_tx, reached) = channel();
        let (go, go_rx) = channel();
        self.core().seam.pauses.lock().unwrap_or_else(|e| e.into_inner())[point as usize] = Some(Pause { reached: reached_tx, go: go_rx });
        RefillGate { reached, go }
    }

    /// Waits until the refill thread is quiet: nothing to do, or parked after a failed allocation.
    /// On expiry it writes the `EZSDR-INFRA:` marker (note 51) and panics.
    pub fn quiesce(&self) {
        let core = self.core();
        let (_inner, timeout) = core.quiet.wait_timeout_while(core.lock(), QUIESCE_BOUND, |inner| !inner.quiet).unwrap_or_else(|e| e.into_inner());
        if timeout.timed_out() {
            let _ = std::io::stderr().write_all(b"EZSDR-INFRA: CaptureStore::quiesce: the refill thread did not become quiet\n");
            panic!("EZSDR-INFRA: the refill thread did not become quiet");
        }
    }

    /// True when the real mutex can be taken without blocking (retried a bounded number of times against another thread's hold); false at once while this thread's `hold_lock` on this store is alive.
    pub fn is_unlocked(&self) -> bool {
        if HELD_HERE.with(|held| held.borrow().contains(&self.id())) {
            return false;
        }
        for _ in 0..PROBE_TRIES {
            match self.core().inner.try_lock() {
                Ok(_) | Err(std::sync::TryLockError::Poisoned(_)) => return true,
                Err(std::sync::TryLockError::WouldBlock) => {
                    self.core().seam.yields.fetch_add(1, Ordering::SeqCst);
                    std::thread::yield_now()
                }
            }
        }
        false
    }

    /// The store's identity for the probe: its core's address.
    fn id(&self) -> usize {
        std::sync::Arc::as_ptr(&self.0.core) as usize
    }

    /// Makes the refill thread's start fail.
    pub fn inject_spawn_failure(&self) {
        self.core().seam.fail_spawn.store(true, Ordering::SeqCst);
    }

    /// How many times `is_unlocked` has yielded so far.
    pub fn probe_yields(&self) -> u64 {
        self.core().seam.yields.load(Ordering::SeqCst)
    }

    /// Holds the real mutex until the returned value is dropped (a self-check of `is_unlocked`).
    pub fn hold_lock(&self) -> LockHold<'_> {
        let guard = self.core().lock();
        HELD_HERE.with(|held| held.borrow_mut().push(self.id()));
        LockHold(guard, self.id())
    }

    /// A probe of the store's last owner and its refill thread.
    pub fn probe(&self) -> StoreProbe {
        StoreProbe { core: std::sync::Arc::downgrade(&self.0.core), ended: self.0.ended.clone() }
    }
}
