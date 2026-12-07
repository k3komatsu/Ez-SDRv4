//! What only the device-paced classes run: the data thread (KC-46…KC-46b), its wake
//! (KC-46a), the wait for threaded instances (KC-21a) and the bounded call (KC-12a).
//! A Simulation Run never reaches this module, which is why PO-11 exempts it by name:
//! it spawns threads and reads the host clock (GZ-4).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::module_api::{ModuleError, ModuleErrorKind, Role, StepOutcome};
use crate::run::{CleanupFailure, CleanupMode, CleanupOps, CleanupStep, StopCause, Termination};
use crate::time::TimePoint;

use super::DEFAULT_HOST_BUDGET_NS;
use super::state::{Inst, PendingWake, Shared, contain, lock};

/// How long the data thread parks after a pass in which nothing progressed (KC-46).
const DATA_IDLE_PARK: Duration = Duration::from_micros(200);
/// How often KC-21a's wait looks again at an end or a freeze.
const RECHECK: Duration = Duration::from_millis(10);

fn host_budget() -> Duration {
    Duration::from_nanos(DEFAULT_HOST_BUDGET_NS as u64)
}

/// Where the data thread is (RS-6 step 3, KC-46): `Running` until a `join` has returned.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DataState {
    Idle,
    Running,
    Joined,
}

/// Whether the data thread has stopped stepping: it never ran, or a `join` returned. A cleanup step that calls or stops an instance the data thread steps requires it (RS-6 steps 3 and 4).
pub(super) fn data_thread_ended(shared: &Shared) -> bool {
    *shared.data_state.lock() != DataState::Running
}

pub(super) struct DataThread {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

/// Starts the data thread as the Run enters `Running` (KC-46).
pub(super) fn start_data_thread(shared: &Arc<Shared>) {
    let stop = Arc::new(AtomicBool::new(false));
    let (thread_shared, thread_stop) = (shared.clone(), stop.clone());
    match std::thread::Builder::new().name("ezsdr-data".to_owned()).spawn(move || run(thread_shared, thread_stop)) {
        Ok(handle) => {
            *shared.data_state.lock() = DataState::Running;
            *shared.data.lock() = Some(DataThread { stop, handle });
        }
        Err(error) => {
            super::ending::request(shared, Termination::Failed { stage: crate::run::Stage::Run, reason: format!("KC-46: the data thread could not start: {error}") }, CleanupMode::Abort);
        }
    }
}

/// Stops and joins the data thread; it never joins itself (KA-12 step 3, KC-46c).
pub(super) fn stop_data_thread(shared: &Shared) {
    let Some(data) = shared.data.lock().take() else {
        return;
    };
    if data.handle.thread().id() == std::thread::current().id() {
        return;
    }
    data.stop.store(true, Ordering::Release);
    data.handle.thread().unpark();
    let _ = data.handle.join();
    *shared.data_state.lock() = DataState::Joined;
}

fn run(shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    let mut failed = BTreeSet::new();
    loop {
        // The last holder: a handle dropped without cleanup (KC-46c's backstop).
        if stop.load(Ordering::Acquire) || Arc::strong_count(&shared) == 1 {
            return;
        }
        if shared.stopped_early.load(Ordering::Acquire) && end_mode(&shared) == Some(CleanupMode::Abort) {
            return;
        }
        let (progressed, mut requested, delivered) = pass(&shared, &mut failed);
        let deadline = *shared.lease_deadline.lock();
        if deadline.is_some_and(|at| shared.ctx.host_clock.monotonic_millis() >= at) {
            requested |= super::ending::request(&shared, Termination::Stopped { cause: StopCause::LeaseExpiry {} }, CleanupMode::Orderly);
        }
        if requested && !shared.stopped_early.swap(true, Ordering::AcqRel) {
            stop_early(&shared);
        } else if delivered > 0 {
            wake(&shared, false);
        }
        if !progressed {
            std::thread::park_timeout(DATA_IDLE_PARK);
        }
    }
}

fn end_mode(shared: &Shared) -> Option<CleanupMode> {
    shared.end.lock().as_ref().map(|end| end.mode)
}

/// One pass: every Executor and Sink stepped once at one instant, in MA-30's order,
/// then the drain (KC-46). Returns whether any instance progressed, whether this
/// thread requested an end, and how many events the drain delivered.
fn pass(shared: &Shared, failed: &mut BTreeSet<Inst>) -> (bool, bool, usize) {
    let t = shared.now();
    let mut order: Vec<(u8, crate::spec::Ident, Inst)> = (0..shared.executors.len())
        .map(|i| (Role::Executor.step_rank(), Inst::Executor(i)))
        .chain((0..shared.sinks.len()).map(|i| (Role::Sink.step_rank(), Inst::Sink(i))))
        .map(|(rank, inst)| (rank, shared.first_fragment(inst), inst))
        .collect();
    order.sort();
    let restored = CleanupStep::RestoreBaseline as u8;
    let mut progressed = false;
    let mut faults = Vec::new();
    for (_, _, inst) in order {
        if failed.contains(&inst) || shared.done.lock().contains(&(restored, inst)) {
            continue;
        }
        match step(shared, inst, t) {
            Ok(outcome) => progressed |= outcome.progressed,
            Err(error) => {
                failed.insert(inst);
                faults.push((inst, error));
            }
        }
    }
    let requested = super::stepping::apply_faults(shared, &faults);
    let (delivered, reacted) = super::stepping::drain_and_react(shared);
    (progressed, requested || reacted, delivered)
}

fn step(shared: &Shared, inst: Inst, t: TimePoint) -> Result<StepOutcome, ModuleError> {
    match inst {
        Inst::Executor(i) => {
            let mut guard = lock(&shared.executors[i].object);
            contain(|| guard.step(t))
        }
        Inst::Sink(i) => {
            let mut guard = lock(&shared.sinks[i].object);
            contain(|| guard.step(t))
        }
        Inst::Provider(_) => Ok(StepOutcome { progressed: false }),
    }
}

/// RS-6 steps 1 and 2 on the data thread, once, after it requested an end (KC-46b), under one hold of the freeze gate.
fn stop_early(shared: &Arc<Shared>) {
    let ops = super::ending::Ops::new(shared.clone());
    let mode = end_mode(shared).unwrap_or(CleanupMode::Orderly);
    let record = |step: CleanupStep, fragment: Option<&crate::spec::Ident>, result: Result<(), crate::module_api::ModuleError>| {
        if let Err(error) = result {
            shared.cleanup_failures.lock().push(CleanupFailure { step, fragment: fragment.cloned(), reason: error.message, timed_out: false });
        }
    };
    // RS-6, KC-24a: the gate is held from the freeze through the last Provider stop, so no cancel another performance makes (the cleanup's freeze of a handle published after this freeze's drain, a withdrawal) is outstanding when a stop starts. A cleanup's freeze that already ran left nothing to drain, and this performance then only stops.
    let gate = shared.lock_freeze();
    if !shared.frozen.load(Ordering::Acquire) {
        record(CleanupStep::FreezeDispatch, None, ops.freeze_held(false));
    }
    if let Some(routing) = shared.routing() {
        for fragment in &routing.reverse {
            #[cfg(feature = "testing")]
            super::start_probe::reach_freeze(shared, super::start_probe::FreezePoint::BeforeStop);
            record(CleanupStep::StopProviders, Some(fragment), ops.perform(CleanupStep::StopProviders, Some(fragment), mode));
        }
    }
    drop(gate);
    wake(shared, true);
}

/// Wakes a control loop waiting in `next_wakeup` with a no-op at the current instant,
/// unless a wake is still pending; pending wakes are counted by generation (KC-46a).
/// No lock is held across `schedule` (KC-24a): the handle it returns goes into the wake
/// list afterwards. A wake whose handle arrives after the cleanup's performance of RS-6
/// step 1 took the list is not held by the coordinator: it drops the handle and the wake
/// stays scheduled as a no-op (KC-46a), so no cancel is made outside the freeze gate.
/// A thread that holds a coordinator lock schedules nothing (KC-24a): it reached this
/// through `disconnect_signal` from inside a supplied call; the end request it set is
/// seen at the control loop's next end check, and a loop already waiting sees it only
/// when something else wakes it (KC-24a, KC-46a).
pub(super) fn wake(shared: &Shared, unconditional: bool) {
    if super::record::any_held() {
        return;
    }
    if shared.wake_list.lock().closed || (!unconditional && shared.wake_pending.load(Ordering::Acquire) != 0) {
        return;
    }
    let generation = shared.wake_next.fetch_add(1, Ordering::AcqRel) + 1;
    shared.wake_pending.store(generation, Ordering::Release);
    let pending = shared.wake_pending.clone();
    let fired = Arc::new(AtomicBool::new(false));
    let fired_flag = fired.clone();
    let clear = move |_| {
        fired_flag.store(true, Ordering::Release);
        let _ = pending.compare_exchange(generation, 0, Ordering::AcqRel, Ordering::Acquire);
    };
    let at = shared.now();
    match shared.schedule(at, Box::new(clear)) {
        Ok(handle) => {
            let mut list = shared.wake_list.lock();
            if list.closed {
                drop(list);
            } else {
                list.handles.retain(|wake| !wake.fired.load(Ordering::Acquire));
                list.handles.push(PendingWake {
                    #[cfg(feature = "testing")]
                    generation,
                    handle,
                    fired,
                });
            }
        }
        Err(_) => {
            let _ = shared.wake_pending.compare_exchange(generation, 0, Ordering::AcqRel, Ordering::Acquire);
        }
    }
}

/// KC-21a: waits until every instance dispatched to has finished with its Actions,
/// for at most the host budget, and fails the Run if one has not.
pub(super) fn wait_finished(shared: &Shared, dispatched: &[(Inst, u64)]) {
    let mut targets: BTreeMap<Inst, u64> = BTreeMap::new();
    for (inst, pushed) in dispatched {
        let target = targets.entry(*inst).or_default();
        *target = (*target).max(*pushed);
    }
    let deadline = Instant::now() + host_budget();
    for (inst, target) in targets {
        loop {
            if shared.end.lock().is_some() || shared.frozen.load(Ordering::Acquire) {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                super::ending::request(
                    shared,
                    Termination::Failed {
                        stage: crate::run::Stage::Run,
                        reason: format!("KC-21a: {} did not finish its Actions within {} ms", shared.first_fragment(inst), DEFAULT_HOST_BUDGET_NS / 1_000_000),
                    },
                    CleanupMode::Abort,
                );
                return;
            }
            if shared.queue(inst).wait_finished_for(target, remaining.min(RECHECK)) {
                break;
            }
        }
    }
}

/// MA-8 enforced (KC-12a): `f` on a worker thread, waited for at most the host
/// budget. `None` means it did not return in time and was abandoned.
pub(super) fn bounded<T: Send + 'static>(f: impl FnOnce() -> Result<T, ModuleError> + Send + 'static) -> Option<Result<T, ModuleError>> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("ezsdr-bounded".to_owned()).spawn(move || {
        let _ = tx.send(contain(f));
    });
    if let Err(error) = spawned {
        return Some(Err(ModuleError { kind: ModuleErrorKind::Internal, message: format!("KC-12a: no worker thread: {error}"), detail: serde_json::Value::Null }));
    }
    match rx.recv_timeout(host_budget()) {
        Ok(result) => Some(result),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
        Err(mpsc::RecvTimeoutError::Disconnected) => Some(Err(ModuleError { kind: ModuleErrorKind::Internal, message: "a Module panicked".to_owned(), detail: serde_json::Value::Null })),
    }
}
