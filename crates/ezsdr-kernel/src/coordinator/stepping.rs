use std::sync::MutexGuard;

use crate::event::{Action, DeliveryBound, Event, EventCollector, EventKind, EventSink, Tagged, Taken, Verdict};
use crate::module_api::{
    CoerceReport, Executor, ExecutorDescriptor, ModuleError, ModuleErrorKind, PrepareContext, Provider, ProviderInstance, Requested, Sink, StepOutcome, SteppedInstance, SteppedRef, StopMode,
    StopOutcome,
};
use crate::plan::{Fragment, PrepareReport};
use crate::policy::{Policy, Reaction};
use crate::run::{CleanupMode, CleanupStep, RunState, Stage, StopCause, Termination};
use crate::time::TimePoint;

use super::omitted_marks::OmittedMarks;
use super::state::{Delivered, Inst, Locked, Shared, Slot, contain, contain_all, lock, try_slot};
use super::{DRAIN_WAKEUP_CAP, RunHandle};

/// Every step failure of one round, in call order — which is stepping order, since
/// `step_until_quiescent` steps in its fixed order and a failed instance is not
/// stepped again that round (KD-1).
struct Fault(Locked<Vec<(Inst, ModuleError)>>);

fn guard_step(inst: Inst, fault: &Fault, call: impl FnOnce() -> Result<StepOutcome, ModuleError>) -> Result<StepOutcome, ModuleError> {
    let result = contain(call);
    if let Err(error) = &result {
        fault.0.lock().push((inst, error.clone()));
    }
    result
}

/// One role's watched instance. The three role traits differ in their signatures but
/// not in their wrapping, so one generic wrapper serves all three: only `step` is
/// contained and attributed, and every other method passes straight through.
struct Watch<'a, T: ?Sized> {
    inner: &'a mut T,
    inst: Inst,
    fault: &'a Fault,
}

impl Provider for Watch<'_, dyn Provider> {
    fn instance(&self) -> &ProviderInstance {
        self.inner.instance()
    }
    fn coerce(&self, request: &Requested) -> Result<CoerceReport, ModuleError> {
        self.inner.coerce(request)
    }
    fn prepare(&mut self, f: &Fragment, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        self.inner.prepare(f, ctx)
    }
    fn arm(&mut self) -> Result<(), ModuleError> {
        self.inner.arm()
    }
    fn start(&mut self, at: Option<TimePoint>) -> Result<(), ModuleError> {
        self.inner.start(at)
    }
    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.inner.stop(mode)
    }
    fn cleanup(&mut self) {
        self.inner.cleanup()
    }
    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        guard_step(self.inst, self.fault, || self.inner.step(until))
    }
}

impl Executor for Watch<'_, dyn Executor> {
    fn descriptor(&self) -> &ExecutorDescriptor {
        self.inner.descriptor()
    }
    fn prepare(&mut self, island: &crate::module_api::IslandDecl, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        self.inner.prepare(island, ctx)
    }
    fn arm(&mut self) -> Result<(), ModuleError> {
        self.inner.arm()
    }
    fn start(&mut self) -> Result<(), ModuleError> {
        self.inner.start()
    }
    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        guard_step(self.inst, self.fault, || self.inner.step(until))
    }
    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.inner.stop(mode)
    }
    fn cleanup(&mut self) {
        self.inner.cleanup()
    }
}

impl Sink for Watch<'_, dyn Sink> {
    fn descriptor(&self) -> &crate::module_api::SinkDescriptor {
        self.inner.descriptor()
    }
    fn prepare(&mut self, f: &Fragment, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        self.inner.prepare(f, ctx)
    }
    fn arm(&mut self) -> Result<(), ModuleError> {
        self.inner.arm()
    }
    fn start(&mut self) -> Result<(), ModuleError> {
        self.inner.start()
    }
    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        guard_step(self.inst, self.fault, || self.inner.step(until))
    }
    fn stop(&mut self, mode: StopMode) -> StopOutcome {
        self.inner.stop(mode)
    }
    fn cleanup(&mut self) {
        self.inner.cleanup()
    }
}

/// The `(Inst, guard)` pairs of one role that `round` may step: every instance whose
/// `done` set does not yet hold its `RestoreBaseline` step. A cleanup step holds the
/// lock while it runs, so a cleaning round skips what it cannot take.
fn steppable<'a, T: ?Sized + 'a>(slots: impl Iterator<Item = (Inst, &'a Slot<T>)>, cleaning: bool, is_done: &impl Fn(Inst) -> bool) -> Vec<(Inst, MutexGuard<'a, Box<T>>)> {
    let mut out = Vec::new();
    for (inst, slot) in slots {
        if is_done(inst) {
            continue;
        }
        let guard = if cleaning { try_slot(slot) } else { Some(lock(slot)) };
        if let Some(guard) = guard {
            // Read twice: a `RestoreBaseline` that took the lock between the two
            // reads recorded `done`, and stepping the instance again would run it
            // after its `cleanup()`.
            if !is_done(inst) {
                out.push((inst, guard));
            }
        }
    }
    out
}

/// Wraps each locked instance so its `step` is contained and attributed. `***guard`
/// is guard → `MutexGuard` → `Box<T>` → `T`.
fn watched<'g, 'f: 'g, T: ?Sized + 'f>(guarded: impl Iterator<Item = &'g mut (Inst, MutexGuard<'f, Box<T>>)>, fault: &'g Fault) -> Vec<Watch<'g, T>> {
    guarded.map(|(inst, guard)| Watch { inner: &mut ***guard, inst: *inst, fault }).collect()
}

/// Runs the deterministic stepping table, contains Module errors and applies events.
pub(super) fn round(shared: &Shared, at: TimePoint, cleaning: bool) {
    let Some(collector) = shared.collector.get() else {
        return;
    };
    // KC-46: in a device-paced class the data thread steps the Executors and Sinks and
    // no Provider is stepped, so a control-path round only drains; step 3's final
    // round is a cleaning one and steps them (KA-12 as KG-3 amends it).
    if shared.device_paced() && !cleaning {
        drain_and_react(shared);
        return;
    }
    let fault = Fault(Locked::new(Vec::new()));
    let restored = CleanupStep::RestoreBaseline as u8;
    let is_done = |inst: Inst| cleaning && shared.done.lock().contains(&(restored, inst));
    // A scope, so the guards and the watches borrowing them are released in reverse
    // declaration order before the fault is read: `step_until_quiescent` borrows the
    // instances, and no Module may still be locked when `drain_and_react` runs.
    let result = {
        let mut providers = steppable(shared.providers.iter().enumerate().filter(|(_, slot)| slot.stepped).map(|(i, slot)| (Inst::Provider(i), &slot.object)), cleaning, &is_done);
        let mut executors = steppable(shared.executors.iter().enumerate().map(|(i, slot)| (Inst::Executor(i), &slot.object)), cleaning, &is_done);
        let mut sinks = steppable(shared.sinks.iter().enumerate().map(|(i, slot)| (Inst::Sink(i), &slot.object)), cleaning, &is_done);
        let mut watched_providers = watched(providers.iter_mut(), &fault);
        let mut watched_executors = watched(executors.iter_mut(), &fault);
        let mut watched_sinks = watched(sinks.iter_mut(), &fault);
        let mut instances = Vec::with_capacity(watched_providers.len() + watched_executors.len() + watched_sinks.len());
        for watch in watched_providers.iter_mut() {
            instances.push(SteppedInstance { id: shared.first_fragment(watch.inst), inner: SteppedRef::Provider(watch) });
        }
        for watch in watched_executors.iter_mut() {
            instances.push(SteppedInstance { id: shared.first_fragment(watch.inst), inner: SteppedRef::Executor(watch) });
        }
        for watch in watched_sinks.iter_mut() {
            instances.push(SteppedInstance { id: shared.first_fragment(watch.inst), inner: SteppedRef::Sink(watch) });
        }
        crate::module_api::step_until_quiescent(&mut instances, at, &**collector)
    };
    if result.is_err() {
        // KC-24a: taken out first, so the fault vector's lock is released before a `DEVICE_LOST` stamp reads the Authority's `now()`.
        let faults = std::mem::take(&mut *fault.0.lock());
        apply_faults(shared, &faults);
    }
    drain_and_react(shared);
}

/// KC-30 over one round's or one pass's step failures, the one copy both drivers call
/// (note 25, #65). Each failure is handled on its own terms, whatever came before it in
/// the list: a `DeviceLost` is emitted for KC-31's Policy, and any other error or a
/// panic requests `Failed { run }` (KC-32 keeps the first end). Returns whether a
/// request set the Run's end (KC-46b).
pub(super) fn apply_faults(shared: &Shared, faults: &[(Inst, ModuleError)]) -> bool {
    let mut ended = false;
    for (inst, error) in faults {
        if error.kind == ModuleErrorKind::DeviceLost {
            super::pipeline::emit_device_lost(shared, *inst, error);
        } else {
            ended |= super::ending::request(shared, Termination::Failed { stage: Stage::Run, reason: format!("KC-30: {}: {}", shared.first_fragment(*inst), error.message) }, CleanupMode::Abort);
        }
    }
    ended
}

/// Drains the collector and applies the Policy under the `delivered` lock, so that two
/// threads draining one Run decide, append and react in one order (KC-31). Returns how many
/// events were appended to the list and whether a reaction set the Run's end (KC-46a, KC-46b).
/// After the Run's cut (RS-34a) it drains nothing.
pub(super) fn drain_and_react(shared: &Shared) -> (usize, bool) {
    let result = drain_inner(shared);
    probe_drained(shared, result.0);
    result
}

/// The testing build counts a returned drain; the production build does nothing.
#[cfg(feature = "testing")]
fn probe_drained(shared: &Shared, appended: usize) {
    super::start_probe::drained(shared, appended);
}

#[cfg(not(feature = "testing"))]
fn probe_drained(_: &Shared, _: usize) {}

fn drain_inner(shared: &Shared) -> (usize, bool) {
    let Some(collector) = shared.collector.get() else {
        return (0, false);
    };
    let Some(policy) = shared.policy.get() else {
        return (0, false);
    };
    // RS-35: the drain's own EVENTS_DROPPED is stamped now, read before the lock
    // because `now()` is a Module call that may request an end.
    let at = shared.now();
    let mut guard = shared.delivered.lock();
    let Delivered { events, bound, omitted, .. } = &mut *guard;
    let Some(bound) = bound.as_mut() else {
        return (0, false);
    };
    // The cut was made: what is still queued is counted nowhere in the Manifest, so it is not drained (RS-34a).
    if bound.is_sealed() {
        return (0, false);
    }
    admit_and_react(shared, collector, policy, events, bound, omitted, collector.drain_tagged(at))
}

/// The Run's one cut (RS-34a, KC-45), made once by step 6 and, if step 6 did not run or was
/// abandoned, by the Manifest's assembly: under the `delivered` lock it drains, admits and
/// reacts through [`admit_and_react`], seals the bound, and reads the counter table at that
/// instant, so the list and the counters are one snapshot. Idempotent: a sealed bound is left as it is.
/// `at` is the instant to stamp the drain's own events with; step 6 passes `None` and reads the clock, the assembly passes the
/// instant the `CleanedUp` transition sampled, because RS-8a gave up on the step that may be blocked in `now()` and a second read
/// of the same Authority would have no deadline.
pub(super) fn seal(shared: &Shared, at: Option<TimePoint>) {
    let appended = seal_inner(shared, at);
    probe_drained(shared, appended);
    #[cfg(feature = "testing")]
    super::start_probe::reach_cut_done(shared);
}

/// The cut; returns how many bodies it appended.
fn seal_inner(shared: &Shared, at: Option<TimePoint>) -> usize {
    let (Some(collector), Some(policy)) = (shared.collector.get(), shared.policy.get()) else {
        return 0;
    };
    // Sealed already: no clock read, no hook.
    if shared.delivered.lock().bound.as_ref().is_none_or(DeliveryBound::is_sealed) {
        return 0;
    }
    #[cfg(feature = "testing")]
    super::start_probe::reach_cut(shared);
    // Read before the lock, as `drain_inner` reads it: `now()` is a Module call.
    let at = at.unwrap_or_else(|| shared.now());
    let mut guard = shared.delivered.lock();
    let Delivered { events, bound, rows, omitted } = &mut *guard;
    let Some(bound) = bound.as_mut() else {
        return 0;
    };
    if bound.is_sealed() {
        return 0;
    }
    let mut appended = 0;
    let tallies = collector.snapshot(at, bound, &mut |bound, taken| {
        appended = admit_and_react(shared, collector, policy, events, bound, omitted, taken).0;
    });
    *rows = collector.rows(&tallies, |row| bound.omitted(row));
    appended
}

/// RS-34a's one decision for the bodies a drain took, called by `drain_inner` and, under the
/// collector's own locks, by the cut. For each body in drain order: a stopping body first tries
/// to set the Run's end (no side effect when it loses), then the bound decides; a delivered body
/// is appended, marked and reacted to; an omitted body is not appended (its mark is kept apart, RS-30), its row's first
/// omission delivers the notice, which reacts like any delivered event before the body's own
/// reaction applies (KC-31, KC-32). Then the escalation the drain took with its bodies applies (RS-36). Returns how many
/// bodies were appended and whether a reaction set the end.
///
/// It runs under the ring's and the control queue's locks in the cut, so it calls no Module,
/// emits nothing, reads no clock and takes neither the collector's counters nor a drain.
fn admit_and_react(shared: &Shared, collector: &EventCollector, policy: &Policy, events: &mut Vec<Event>, bound: &mut DeliveryBound, omitted: &mut OmittedMarks, taken: Taken) -> (usize, bool) {
    let mut admission = Admission { shared, collector, policy, events, bound, omitted, appended: 0, ended: false };
    for body in taken.bodies {
        admission.one(body);
    }
    if let Some((kind, reaction)) = taken.escalation {
        let mode = match reaction {
            Reaction::Abort => CleanupMode::Abort,
            Reaction::Continue | Reaction::MarkArtifact | Reaction::Stop => CleanupMode::Orderly,
        };
        admission.ended |= super::ending::request(shared, Termination::Stopped { cause: StopCause::Policy { event: kind } }, mode);
    }
    (admission.appended, admission.ended)
}

struct Admission<'a> {
    shared: &'a Shared,
    collector: &'a EventCollector,
    policy: &'a Policy,
    events: &'a mut Vec<Event>,
    bound: &'a mut DeliveryBound,
    omitted: &'a mut OmittedMarks,
    appended: usize,
    ended: bool,
}

impl Admission<'_> {
    fn one(&mut self, body: Tagged) {
        let Tagged { event, row, answer } = body;
        // NX-6: a refusal the dispatch freeze caused takes no Policy reaction, decided from its own content like the drop escalation's.
        let reaction = if crate::event::takes_no_reaction(&event) { Reaction::Continue } else { self.policy.reaction_for_event(&event.kind, event.severity) };
        let stop = match reaction {
            Reaction::Continue | Reaction::MarkArtifact => None,
            Reaction::Stop => Some(CleanupMode::Orderly),
            Reaction::Abort => Some(CleanupMode::Abort),
        };
        let cause = Termination::Stopped { cause: StopCause::Policy { event: event.kind.clone() } };
        // The body that sets the end is delivered whatever its row holds, and is the end's cause (RS-34b).
        let ends_run = stop.is_some_and(|mode| super::ending::first_end(&self.shared.end, &self.shared.keep, cause.clone(), mode));
        match self.bound.admit(row, answer, ends_run) {
            Verdict::Deliver => {
                if reaction == Reaction::MarkArtifact {
                    self.shared.marks.lock().push((event.kind.clone(), event.time));
                }
                self.events.push(event);
                self.appended += 1;
                self.ended |= ends_run;
                if let (Some(mode), false) = (stop, ends_run) {
                    self.ended |= super::ending::request(self.shared, cause, mode);
                }
            }
            Verdict::Omit { first } => {
                if first {
                    // Delivered and reacted to first: it may be the Run's cause, and the omitted body's reaction follows it in `also`.
                    let notice = self.collector.omitted_notice(row, event.time);
                    self.one(notice);
                }
                if reaction == Reaction::MarkArtifact {
                    self.omitted.insert(&event.kind, self.policy.table.contains_key(&event.kind), event.time);
                }
                if let Some(mode) = stop {
                    self.ended |= super::ending::request(self.shared, cause, mode);
                }
            }
        }
    }
}

/// KC-22's livelock event at `at`: source `kernel`, severity `fatal`, payload
/// `{ "rounds": … }` through `emit_control` (RS-27, RS-28), the one payload
/// `step_until_quiescent`'s own `STEP_LIVELOCK` carries too (MA-30): each
/// `next_wakeup` result at one instant is a round. The two loops that count them
/// report it here rather than each spelling the Event.
fn emit_livelock(shared: &Shared, at: TimePoint) {
    let Some(collector) = shared.collector.get() else {
        return;
    };
    let _ = collector.emit_control(Event {
        source: crate::event::EventSource::Kernel {},
        time: at,
        severity: crate::event::Severity::Fatal,
        kind: EventKind::parse(EventKind::STEP_LIVELOCK).expect("Kernel event kind"),
        payload: serde_json::json!({ "rounds": crate::module_api::STEP_ROUND_CAP }),
    });
}

pub(super) fn drain_cleanup(shared: &Shared) -> Result<bool, crate::module_api::ModuleError> {
    #[cfg(feature = "testing")]
    super::start_probe::reach_drain_cleanup(shared);
    // KA-12 step 3 as KG-3 amends it: the data thread is joined before any Executor or
    // Sink stops, whatever the mode.
    let device_paced = shared.device_paced();
    if device_paced {
        super::paced::stop_data_thread(shared);
        // An earlier worker that took the handle and was abandoned inside `join` leaves it empty with the thread still stepping: this step then fails with no call on any instance (RS-6 step 3).
        if !super::paced::data_thread_ended(shared) {
            return Err(crate::module_api::ModuleError::rejected("RS-6 step 3: the join of the data thread has not returned"));
        }
        // The abandoned worker whose join returns late finds the cleanup finished (`closing`, with no drain done): it touches no instance, in either mode, once the Manifest has been returned.
        if shared.closing.load(std::sync::atomic::Ordering::Acquire) && !shared.drained.load(std::sync::atomic::Ordering::Acquire) {
            return Err(crate::module_api::ModuleError::rejected("RS-6 step 3: the cleanup finished before the join returned"));
        }
    }
    let mode = shared.end.lock().as_ref().map(|end| end.mode);
    if mode != Some(CleanupMode::Orderly) || shared.drained.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return Ok(false);
    }
    // KC-24b: a Simulation drain moves virtual time to every wake still pending, so it waits for step 1 to have cancelled every one; when RS-8a abandoned step 1 first, or a cancel panicked, it makes the one round of a device-paced drain.
    if device_paced || !shared.wakes_cancelled.load(std::sync::atomic::Ordering::Acquire) {
        // The Providers stopped in step 2, so their tails are in the links and one
        // round at the current instant is finite.
        round(shared, shared.now(), true);
        return Ok(true);
    }
    // Read on both sides of `next_wakeup()`, which is a Module call: a later abort or a
    // `closing` flag must break the drain even if it arrives while the Authority runs.
    let interrupted = || shared.end.lock().as_ref().is_some_and(|end| end.mode == CleanupMode::Abort) || shared.closing.load(std::sync::atomic::Ordering::Acquire);
    let mut last = None;
    let mut count = 0usize;
    for _ in 0..DRAIN_WAKEUP_CAP {
        if interrupted() {
            break;
        }
        // A panic here fails the Run as it does in `run_loop`, rather than reading as
        // "no wakeup" and ending the drain unrecorded (F25).
        let wakeup = match read_wakeup(shared) {
            Ok(wakeup) => wakeup,
            Err(reason) => {
                super::ending::request(shared, Termination::Failed { stage: Stage::Run, reason }, CleanupMode::Abort);
                break;
            }
        };
        if interrupted() {
            break;
        }
        let Some(at) = wakeup else {
            break;
        };
        count = if last == Some(at) { count.saturating_add(1) } else { 1 };
        last = Some(at);
        if count > crate::module_api::STEP_ROUND_CAP {
            emit_livelock(shared, at);
            drain_and_react(shared);
            break;
        }
        round(shared, at, true);
    }
    Ok(true)
}

/// The one place a round's instant is read from the Authority (KC-20, RS-6 step 3). Err is the reason that fails the Run (KC-30): the Authority panicked, or, in the Simulation class, returned an instant that is not on the primary root (MA-29), which the Executor would otherwise meet as an unrelated-domain error.
fn read_wakeup(shared: &Shared) -> Result<Option<TimePoint>, String> {
    let wakeup = contain_all(|| shared.authority.next_wakeup()).map_err(|()| "KC-30: authority panicked during next_wakeup".to_owned())?;
    let root = shared.primary;
    match wakeup {
        Some(at) if !shared.device_paced() && at.domain() != root => {
            Err(format!("KC-30: MA-29: in the Simulation class next_wakeup returns an instant on the primary root {root}, and the Authority returned {at}"))
        }
        wakeup => Ok(wakeup),
    }
}

impl RunHandle {
    /// KC-20's loop until `until`, or until `stop` answers true after a round (KC-29b).
    pub(super) fn run_loop(&mut self, until: Option<TimePoint>, mut stop: Option<&mut dyn FnMut(&Shared) -> bool>) {
        loop {
            if self.shared.end.lock().is_some() || !matches!(self.state(), RunState::Running {}) {
                return;
            }
            let wakeup = match read_wakeup(&self.shared) {
                Ok(wakeup) => wakeup,
                Err(reason) => {
                    super::ending::request(&self.shared, Termination::Failed { stage: Stage::Run, reason }, CleanupMode::Abort);
                    return;
                }
            };
            let Some(at) = wakeup else {
                // KC-33: a device keeps streaming with nothing scheduled (KG-5).
                if self.kind() == crate::manifest::RunKind::Spec && !self.shared.device_paced() {
                    super::ending::request(&self.shared, Termination::Completed {}, CleanupMode::Orderly);
                }
                return;
            };
            self.same_count = if self.last_wakeup == Some(at) { self.same_count.saturating_add(1) } else { 1 };
            self.last_wakeup = Some(at);
            if self.same_count > crate::module_api::STEP_ROUND_CAP {
                self.same_count = 0;
                emit_livelock(&self.shared, at);
                drain_and_react(&self.shared);
                if self.shared.end.lock().is_none()
                    && self.shared.policy.get().is_some_and(|p| {
                        !matches!(p.reaction_for_event(&EventKind::parse(EventKind::STEP_LIVELOCK).expect("Kernel event kind"), crate::event::Severity::Fatal,), Reaction::Stop | Reaction::Abort)
                    })
                {
                    let reason = format!("KC-22: STEP_LIVELOCK at {}; time cannot advance", at);
                    super::ending::request(&self.shared, Termination::Failed { stage: Stage::Run, reason }, CleanupMode::Abort);
                }
                continue;
            }
            self.dispatch_agenda(at);
            round(&self.shared, at, false);
            if stop.as_mut().is_some_and(|stop| stop(&self.shared)) {
                return;
            }
            if let Some(horizon) = until {
                if !at.try_cmp(horizon).is_ok_and(|o| o.is_lt()) {
                    return;
                }
            }
        }
    }

    fn dispatch_agenda(&mut self, at: TimePoint) {
        self.agenda.sort_by_key(|(tick, index, _)| (*tick, *index));
        // The agenda holds primary-root instants; a round in another root reaches none.
        let now = at.ticks_in(self.shared.primary);
        let count = self.agenda.iter().take_while(|(tick, _, _)| now.is_ok_and(|now| *tick <= now)).count();
        let due: Vec<_> = self.agenda.drain(..count).collect();
        let mut dispatched = Vec::new();
        for (_, index, action) in due {
            if matches!(action, Action::Stop { target: None }) {
                super::ending::request(&self.shared, Termination::Completed {}, CleanupMode::Orderly);
                break;
            }
            #[cfg(feature = "testing")]
            super::start_probe::reach(&self.shared, super::start_probe::Point::BeforeAgendaLock { index });
            let _admission = self.shared.lock_admission();
            // KC-20: an item whose turn comes after RS-6 step 1 froze dispatch is not admitted, and that is no failure. `frozen` is set under this lock, so the check and the admission cannot be separated by a freeze.
            if self.shared.frozen.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            match super::admission::admit(&self.shared, action, super::state::Origin::Schedule) {
                Ok(admitted) => {
                    dispatched.push(super::admission::dispatch(&self.shared, admitted).1);
                }
                Err(violations) => {
                    super::ending::request(
                        &self.shared,
                        Termination::Failed { stage: Stage::Run, reason: format!("KC-17: agenda entry {index}: {}", crate::binding::listed(&violations)) },
                        CleanupMode::Abort,
                    );
                    break;
                }
            }
        }
        if self.shared.device_paced() {
            super::paced::wait_finished(&self.shared, &dispatched);
        }
    }

    /// Advances the Run to an instant on the Authority's primary root (KC-29).
    pub fn advance_to(&mut self, target: TimePoint) -> Result<(), super::RunHandleError> {
        self.advance_to_with(target, &mut |_| false)
    }

    /// `advance_to`, returning early after a round at which `stop` answers true.
    fn advance_to_with(&mut self, target: TimePoint, stop: &mut dyn FnMut(&Shared) -> bool) -> Result<(), super::RunHandleError> {
        self.ensure_live()?;
        let t = super::state::ceil_convert(&self.shared.ctx.clocks, target, self.shared.primary).map_err(|_| super::RunHandleError::NotOnPrimaryRoot { t: target })?;
        if t.try_cmp(self.shared.now()).is_ok_and(|o| o.is_le()) {
            return Ok(());
        }
        let handle = match self.shared.schedule(t, Box::new(|_| {})) {
            Ok(handle) => handle,
            Err(super::state::TimeScheduleError::Refused(_)) => {
                return Err(super::RunHandleError::NotOnPrimaryRoot { t: target });
            }
            Err(super::state::TimeScheduleError::Panicked) => {
                super::ending::request(&self.shared, Termination::Failed { stage: Stage::Run, reason: "KC-30: a Module panicked during run: Authority schedule()".to_owned() }, CleanupMode::Abort);
                self.settle();
                return self.ended_result();
            }
        };
        #[cfg(feature = "testing")]
        super::start_probe::reach(&self.shared, super::start_probe::Point::Scheduled);
        self.shared.scheduled.lock().push(handle);
        self.run_loop(Some(t), Some(stop));
        // Returned early at `stop`: the no-op at `t` is withdrawn, so no later round runs
        // at an instant an earlier wait's horizon chose (KC-29b; Phase 6 Review H, P1-3).
        let live = self.shared.end.lock().is_none() && matches!(self.state(), RunState::Running {});
        #[cfg(feature = "testing")]
        super::start_probe::reach(&self.shared, super::start_probe::Point::Withdrawal);
        if live && self.shared.now().try_cmp(t).is_ok_and(|o| o.is_lt()) {
            // KC-24a, KC-29b: removed and cancelled under the freeze gate, so a freeze never takes Provider stop while this cancel is outstanding. A freeze that holds the gate drains and cancels this handle itself, so the withdrawal has nothing to do then, and it does not wait (a wait here would sit outside RS-8a).
            #[cfg(feature = "testing")]
            super::start_probe::reach(&self.shared, super::start_probe::Point::BeforeWithdrawalGate);
            if let Some(_gate) = self.shared.try_lock_freeze() {
                let removed = {
                    let mut scheduled = self.shared.scheduled.lock();
                    let before = scheduled.len();
                    scheduled.retain(|pending| *pending != handle);
                    scheduled.len() < before
                };
                #[cfg(feature = "testing")]
                super::start_probe::reach(&self.shared, super::start_probe::Point::Withdrawn);
                if removed && self.shared.cancel(handle).is_err() {
                    super::ending::request(&self.shared, Termination::Failed { stage: Stage::Run, reason: "KC-30: a Module panicked during run: Authority cancel()".to_owned() }, CleanupMode::Abort);
                }
            }
        }
        self.settle();
        self.ended_result()
    }

    /// The events delivered so far from index `from` on (KC-29a).
    pub fn events(&self, from: usize) -> Vec<Event> {
        self.events_with_end(from).0
    }

    /// The events delivered from index `from` on and the index one past the last of them, read under one lock: a reply that pairs a suffix with its end cannot skip an event appended between two reads. `from` past the end gives no events and the end (KC-29a).
    pub fn events_with_end(&self, from: usize) -> (Vec<Event>, usize) {
        let delivered = self.shared.delivered.lock();
        (delivered.events.iter().skip(from).cloned().collect(), delivered.events.len())
    }

    /// How many events the Run has delivered, which is the index the next delivered event takes. An omitted event takes none (KC-29a, #128).
    pub fn event_count(&self) -> usize {
        self.shared.delivered.lock().events.len()
    }

    /// Advances until a delivered event at or after `from` has one of `kinds`, or to
    /// `horizon` (KC-29b).
    pub fn wait_for(&mut self, kinds: &[EventKind], from: usize, horizon: TimePoint) -> Result<Option<usize>, super::RunHandleError> {
        // KC-29's prologue first: a Run that has ended answers
        // `Ended` even when a match was delivered earlier (Phase 6 Review H, P0-5).
        self.ensure_live()?;
        let first = |shared: &Shared| shared.delivered.lock().events.iter().enumerate().skip(from).find(|(_, event)| kinds.contains(&event.kind)).map(|(index, _)| index);
        if let Some(index) = first(&self.shared) {
            return Ok(Some(index));
        }
        self.advance_to_with(horizon, &mut |shared| first(shared).is_some())?;
        Ok(first(&self.shared))
    }

    /// Runs until the Run ends or reaches the requested horizon (KC-29).
    pub fn run_until_end(&mut self, horizon: TimePoint) -> Result<(), super::RunHandleError> {
        // KC-29 as KG-5 amends it: nothing else would wake a device-paced loop at its
        // horizon, so it is scheduled as `advance_to` schedules it.
        if self.shared.device_paced() {
            return self.advance_to(horizon);
        }
        self.ensure_live()?;
        let horizon = super::state::ceil_convert(&self.shared.ctx.clocks, horizon, self.shared.primary).map_err(|_| super::RunHandleError::NotOnPrimaryRoot { t: horizon })?;
        self.run_loop(Some(horizon), None);
        self.settle();
        self.ended_result()
    }

    fn ended_result(&self) -> Result<(), super::RunHandleError> {
        if let RunState::CleanedUp { termination } = self.state() { Err(super::RunHandleError::Ended { termination }) } else { Ok(()) }
    }
}
