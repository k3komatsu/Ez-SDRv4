//! The refill thread of the store (HD-17c): its start and loop. It pre-touches memory only, reads no clock, and no record depends on when it runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use super::{Core, REFILL_HIGH, REFILL_LOW};

/// Starts the thread; `None` when the system refuses it. `ended` is set when its loop has ended.
pub(super) fn start(core: &Arc<Core>, ended: &Arc<AtomicBool>) -> Option<JoinHandle<()>> {
    #[cfg(feature = "test-support")]
    if core.seam.fail_spawn.load(Ordering::SeqCst) {
        return None;
    }
    let (core, ended) = (core.clone(), ended.clone());
    std::thread::Builder::new().name("ezsdr-capture-refill".to_owned()).spawn(move || Core::refill_loop(core, ended)).ok()
}

impl Core {
    pub(super) fn refill_loop(core: Arc<Core>, ended: Arc<AtomicBool>) {
        let mut filling = false;
        let mut parked: Option<u64> = None;
        let mut inner = core.lock();
        loop {
            if inner.shutdown {
                break;
            }
            if parked.is_some_and(|seq| seq != inner.wake_seq) {
                parked = None;
            }
            let free = inner.free.len() as u64;
            let room = core.cap_chunks.saturating_sub(inner.held.saturating_add(inner.in_progress).saturating_add(free));
            let want = REFILL_HIGH.saturating_sub(free).min(room);
            if free < REFILL_LOW {
                filling = true;
            }
            if free >= REFILL_HIGH || want == 0 {
                filling = false;
            }
            if !inner.armed || !filling || parked.is_some() {
                inner.quiet = true;
                core.quiet.notify_all();
                inner = core.wake.wait(inner).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            // The wake this pass acts on: a failed allocation parks only until the next one after it.
            let seen = inner.wake_seq;
            drop(inner);
            #[cfg(feature = "test-support")]
            core.seam.pause(super::seam::RefillPoint::BeforeAlloc);
            let chunk = core.alloc_chunk();
            #[cfg(feature = "test-support")]
            core.seam.pause(super::seam::RefillPoint::BeforePublish);
            inner = core.lock();
            match chunk {
                // A failed allocation parks the thread until its next wake: no retry loop.
                None => parked = Some(seen),
                Some(chunk) => {
                    let free = inner.free.len() as u64;
                    if inner.held.saturating_add(inner.in_progress).saturating_add(free) < core.cap_chunks && free < REFILL_HIGH {
                        inner.grow(1);
                        inner.free.push(chunk);
                        core.refill_allocs.fetch_add(1, Ordering::SeqCst);
                    } else {
                        core.refill_discarded.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
        }
        ended.store(true, Ordering::SeqCst);
    }
}
