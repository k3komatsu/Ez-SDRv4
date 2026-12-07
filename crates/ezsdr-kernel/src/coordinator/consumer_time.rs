//! The time handle of an Executor or a Sink in a Simulation Run (#135, KC-24b, RS-6 step 1): a Kernel wrapper over the Authority's time handle that keeps the coordinator's hold on every wake the
//! consumer books, so that step 1 cancels it with the coordinator's own and RS-6 step 3's drain, which advances Run time to every pending wake so that each Provider delivers its tail (MA-13), is
//! never moved by a consumer (KC-24b). A Provider keeps the raw handle: its wakes are the tails. A device-paced Run keeps the raw handle for every Module: its step-3 drain is one round at the current instant.
//!
//! No coordinator lock is held across a call into the Authority, and none while the consumer's callback runs (KC-24a): the list's lock covers a push or a remove and nothing else, so the order of the
//! two is Authority -> list (the callback) and never list -> Authority.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use super::state::{PendingWake, Shared};
use crate::id::ClockDomainId;
use crate::module_api::Pacing;
use crate::time::{ScheduleHandle, TimeAuthority, TimeError, TimePoint};

pub(super) struct ConsumerTime {
    inner: Arc<dyn TimeAuthority>,
    shared: Weak<Shared>,
}

impl ConsumerTime {
    pub(super) fn new(inner: Arc<dyn TimeAuthority>, shared: Weak<Shared>) -> ConsumerTime {
        ConsumerTime { inner, shared }
    }
}

impl TimeAuthority for ConsumerTime {
    fn primary_root(&self) -> ClockDomainId {
        self.inner.primary_root()
    }

    fn pacing(&self) -> Pacing {
        self.inner.pacing()
    }

    fn governs(&self, domain: ClockDomainId) -> bool {
        self.inner.governs(domain)
    }

    fn now(&self, domain: ClockDomainId) -> Result<TimePoint, TimeError> {
        self.inner.now(domain)
    }

    fn wait_until(&self, t: TimePoint) -> Result<(), TimeError> {
        self.inner.wait_until(t)
    }

    fn schedule(&self, t: TimePoint, f: Box<dyn FnOnce(TimePoint) + Send>) -> Result<ScheduleHandle, TimeError> {
        let Some(shared) = self.shared.upgrade() else {
            return self.inner.schedule(t, f);
        };
        let fired = Arc::new(AtomicBool::new(false));
        let weak = self.shared.clone();
        let flag = fired.clone();
        // A fired wake leaves the list before the consumer's callback runs, with no lock held while it does: the callback may book or cancel (MA-29).
        let on_fire = move |at: TimePoint| {
            flag.store(true, Ordering::Release);
            // Dispatch is frozen (step 1 has begun): a wake that fires now is one step 1 has not cancelled yet, or a booking in flight, and its consumer's callback does not run after the stop (KC-24b).
            let frozen = weak.upgrade().is_some_and(|shared| {
                shared.wake_list.lock().handles.retain(|wake| !Arc::ptr_eq(&wake.fired, &flag));
                shared.frozen.load(Ordering::Acquire)
            });
            if !frozen {
                f(at);
            }
        };
        let handle = self.inner.schedule(t, Box::new(on_fire))?;
        let closed = {
            let mut list = shared.wake_list.lock();
            // A wake the Authority fired before `schedule` returned has run its callback and left nothing to hold.
            if !list.closed && !fired.load(Ordering::Acquire) {
                list.handles.push(PendingWake {
                    #[cfg(feature = "testing")]
                    generation: 0,
                    handle,
                    fired,
                });
            }
            list.closed
        };
        // Step 1 has run: a booking now would move RS-6 step 3's drain to its instant, so it is cancelled at once, after the guard, with no lock held.
        if closed {
            self.inner.cancel(handle);
        }
        Ok(handle)
    }

    fn cancel(&self, h: ScheduleHandle) -> bool {
        if let Some(shared) = self.shared.upgrade() {
            shared.wake_list.lock().handles.retain(|wake| wake.handle != h);
        }
        self.inner.cancel(h)
    }
}
