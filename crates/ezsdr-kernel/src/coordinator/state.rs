use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, TryLockError};

use crate::binding::{AdmissionCheckRegistry, BindingProfile};
use crate::contract::ContractRegistry;
use crate::event::{ActionId, CounterRow, DeliveryBound, Event, EventCollector, EventKind, EventSource};
use crate::id::{ClockDomainId, IslandId, ResourceId, RunId};
use crate::manifest::{ArtifactRef, BindingSection, RunKind, SpecSection};
use crate::module_api::{ActionReceiver, Authority, Dispatched, Executor, ExecutorDescriptor, ModuleError, ModuleErrorKind, ModuleRef, ModuleRegistry, Provider, Sink};
use crate::plan::ExecutionPlan;
use crate::policy::{EventKindRegistry, Policy};
use crate::run::{CleanupFailure, CleanupMode, HostClock, RunState, RunStateMachine, Stage, Termination};
use crate::spec::{ExperimentSpec, Ident, Key, Namespace, Value};
use crate::stream::DataLinkDecl;
use crate::time::{ClockRegistry, Converted, Duration, Rescaled, ScheduleHandle, TimeAuthority, TimeError, TimePoint};

pub(super) type Slot<T> = Arc<Mutex<Box<T>>>;

/// One instance's inbound Action queue (MA-14, KC-25). It counts what was pushed,
/// taken and finished, so that a device-paced call can wait for an instance that
/// is not stepped to finish with what it was dispatched (MA-14b, KC-21a).
pub(super) struct Queue {
    state: Mutex<QueueState>,
    changed: Condvar,
}

#[derive(Default)]
struct QueueState {
    actions: VecDeque<Dispatched>,
    pushed: u64,
    taken: u64,
    finished: u64,
}

impl Queue {
    pub(super) fn new() -> Queue {
        Queue { state: Mutex::new(QueueState::default()), changed: Condvar::new() }
    }

    /// Queues one Action and returns how many have been pushed, which is what the
    /// instance must have finished for this one to be done (KC-21a).
    pub(super) fn push(&self, dispatched: Dispatched) -> u64 {
        let mut state = lock(&self.state);
        state.actions.push_back(dispatched);
        state.pushed += 1;
        self.changed.notify_all();
        state.pushed
    }

    /// RS-6 step 1: the undelivered Actions leave the queue and the count; their ids
    /// are returned for the termination section (RS-16).
    pub(super) fn clear(&self) -> Vec<ActionId> {
        let mut state = lock(&self.state);
        let undelivered: Vec<ActionId> = state.actions.drain(..).map(|d| d.id).collect();
        state.pushed -= undelivered.len() as u64;
        self.changed.notify_all();
        undelivered
    }

    /// Waits at most `timeout` for `finished` to reach `target` (KC-21a).
    pub(super) fn wait_finished_for(&self, target: u64, timeout: std::time::Duration) -> bool {
        let state = lock(&self.state);
        let (state, _) = self.changed.wait_timeout_while(state, timeout, |state| state.finished < target).unwrap_or_else(|e| e.into_inner());
        state.finished >= target
    }
}

impl ActionReceiver for Queue {
    /// MA-14b: calling `recv` again is what says the Actions taken so far are done.
    fn recv(&self) -> Option<Dispatched> {
        let mut state = lock(&self.state);
        state.finished = state.taken;
        let action = state.actions.pop_front();
        if action.is_some() {
            state.taken += 1;
        }
        self.changed.notify_all();
        action
    }
}

/// Which instance: an index into Shared's slot vectors (KC-13).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Inst {
    Provider(usize),
    Sink(usize),
    Executor(usize),
}

pub(super) struct ProviderSlot {
    pub(super) names: Vec<Ident>,
    pub(super) id: ResourceId,
    pub(super) module: ModuleRef,
    pub(super) stepped: bool,
    pub(super) lead: Option<Duration>,
    pub(super) object: Slot<dyn Provider>,
    pub(super) queue: Arc<Queue>,
}

pub(super) struct SinkSlot {
    pub(super) output: Ident,
    pub(super) object: Slot<dyn Sink>,
    pub(super) queue: Arc<Queue>,
}

pub(super) struct ExecutorSlot {
    pub(super) name: Ident,
    pub(super) descriptor: ExecutorDescriptor,
    pub(super) object: Slot<dyn Executor>,
    pub(super) queue: Arc<Queue>,
}

/// Where an Action or an event comes from (KC-24).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Origin {
    Schedule,
    Session,
    Module,
}

#[derive(Clone, PartialEq, Debug)]
pub(super) struct EndRequest {
    pub(super) termination: Termination,
    pub(super) mode: CleanupMode,
}

/// The two reads a transition records: the Authority's `now()` and the host clock's UTC time. Both are calls into supplied code, so a transition published under `admission` reads them first (KC-24a).
pub(super) struct Transition {
    at: Option<TimePoint>,
    utc: i64,
}

/// What never changes after entry (KC-6).
pub(super) struct Context {
    pub(super) kind: RunKind,
    pub(super) id: RunId,
    pub(super) spec: ExperimentSpec,
    pub(super) spec_section: SpecSection,
    pub(super) profile: BindingProfile,
    pub(super) binding_section: BindingSection,
    pub(super) environment: Arc<BTreeMap<Namespace, serde_json::Value>>,
    pub(super) registry: ModuleRegistry,
    pub(super) checks: AdmissionCheckRegistry,
    pub(super) kinds: EventKindRegistry,
    pub(super) contracts: ContractRegistry,
    pub(super) clocks: Arc<ClockRegistry>,
    pub(super) host_clock: Arc<dyn HostClock>,
    pub(super) outputs: BTreeSet<Ident>,
}

/// Set once, right after `plan()` succeeds (KC-13, KC-23).
pub(super) struct Routing {
    pub(super) plan: ExecutionPlan,
    pub(super) matched: BTreeMap<Ident, ResourceId>,
    pub(super) fragment_of: BTreeMap<Ident, Inst>,
    pub(super) first_fragment: BTreeMap<Inst, Ident>,
    pub(super) order: Vec<Inst>,
    pub(super) island_of: BTreeMap<Ident, Ident>,
    /// An Island fragment's id to its Island, an Executor's event source (KC-8).
    pub(super) islands: BTreeMap<Ident, IslandId>,
    pub(super) reverse: Vec<Ident>,
}

/// A lock of the coordinator's own (KC-24a). The mutex is private to this module, so it is taken only through `lock`, which tolerates poison and counts the guard in the taking thread's record under `which`; `is_held` is the one non-blocking observation a probe may make.
pub(super) struct Locked<T>(Mutex<T>, Which);

impl<T> Locked<T> {
    /// A lock the record counts only as "some coordinator lock" (`Which::State`).
    pub(super) fn new(value: T) -> Locked<T> {
        Locked(Mutex::new(value), Which::State)
    }

    /// One of the serialising locks (admission, machine, freeze gate), which the record names.
    pub(super) fn serial(which: Which, value: T) -> Locked<T> {
        Locked(Mutex::new(value), which)
    }

    /// Poison-tolerant lock (§0.6 rule 7).
    pub(super) fn lock(&self) -> Guard<'_, T> {
        recorded(lock(&self.0), self.1)
    }

    /// The lock, or `None` when another thread holds it; a poisoned lock is taken like `try_slot`.
    pub(super) fn try_lock(&self) -> Option<Guard<'_, T>> {
        try_slot(&self.0).map(|guard| recorded(guard, self.1))
    }

    /// Whether some thread holds the lock, by a `try_lock` that records nothing and never blocks.
    #[cfg(feature = "testing")]
    pub(super) fn is_held(&self) -> bool {
        matches!(self.0.try_lock(), Err(TryLockError::WouldBlock))
    }
}

/// What the `delivered` lock guards (KC-31, RS-34a): the list, the bound that decides what joins
/// it, and the counter table sealed with it. Draining, deciding, appending, reacting and the Run's
/// one cut all happen under this lock, so the three never disagree.
pub(super) struct Delivered {
    pub(super) events: Vec<Event>,
    /// Created with the collector, whose counter table sizes it; `None` before.
    pub(super) bound: Option<DeliveryBound>,
    /// The counter table read at the cut (RS-34a); empty until the bound is sealed.
    pub(super) rows: Vec<CounterRow>,
}

/// A wake whose `schedule` returned its handle: the data thread's wake (KC-46a) or an Executor's or Sink's own (KC-24b, `consumer_time.rs`).
pub(super) struct PendingWake {
    #[cfg(feature = "testing")]
    pub(super) generation: u64,
    pub(super) handle: ScheduleHandle,
    /// Set by the wake's callback. The data thread's entry leaves at its next publish; a consumer's entry leaves when it fires or is cancelled.
    pub(super) fired: Arc<AtomicBool>,
}

/// The wake handles the coordinator holds (KC-46a, RS-6 step 1): a performance of step 1 takes the whole list; the cleanup's performance, the last, also closes it, and a data-thread wake whose `schedule` returns after that holds no handle and leaves its callback scheduled as a no-op (`paced.rs`), while a consumer's booking after that is cancelled at once (`consumer_time.rs`).
#[derive(Default)]
pub(super) struct WakeList {
    pub(super) handles: Vec<PendingWake>,
    pub(super) closed: bool,
}

/// Everything a cleanup step can touch (spec 06 §3).
pub(super) struct Shared {
    pub(super) ctx: Context,
    pub(super) providers: Vec<ProviderSlot>,
    pub(super) sinks: Vec<SinkSlot>,
    pub(super) executors: Vec<ExecutorSlot>,
    pub(super) authority: Arc<dyn Authority>,
    pub(super) time: Arc<dyn TimeAuthority>,
    pub(super) primary: ClockDomainId,
    pub(super) last_now: AtomicI64,
    pub(super) routing: OnceLock<Routing>,
    pub(super) machine: Locked<RunStateMachine>,
    pub(super) collector: OnceLock<Arc<EventCollector>>,
    pub(super) policy: OnceLock<Policy>,
    pub(super) configuration: Locked<BTreeMap<Ident, BTreeMap<Key, Value>>>,
    pub(super) next_action: AtomicU64,
    pub(super) frozen: AtomicBool,
    /// Set when the cleanup's performance of RS-6 step 1 has tried every cancel it holds; a Simulation drain advances virtual time only after it (KC-24b).
    pub(super) wakes_cancelled: AtomicBool,
    pub(super) delivered: Locked<Delivered>,
    pub(super) marks: Locked<Vec<(EventKind, TimePoint)>>,
    pub(super) end: Locked<Option<EndRequest>>,
    pub(super) also: Locked<Vec<Termination>>,
    /// The ids RS-6 step 1 discarded (RS-16).
    pub(super) undelivered: Locked<Vec<ActionId>>,
    /// The ids of the start's batch (KC-17) from its admission until the dispatch empties it; what the freeze finds here an end kept from being dispatched (RS-16).
    pub(super) start_batch: Locked<Vec<ActionId>>,
    /// Each Sink's artifacts, under its output (RS-38).
    pub(super) artifacts: Locked<BTreeMap<Ident, Vec<ArtifactRef>>>,
    pub(super) links: Locked<Vec<(DataLinkDecl, Arc<dyn crate::stream::DataLink>)>>,
    pub(super) link_drops: Locked<Vec<u64>>,
    pub(super) prepared: Locked<BTreeSet<Ident>>,
    pub(super) done: Locked<BTreeSet<(u8, Inst)>>,
    pub(super) drained: AtomicBool,
    pub(super) closing: AtomicBool,
    pub(super) scheduled: Locked<Vec<ScheduleHandle>>,
    pub(super) cleanup_failures: Locked<Vec<CleanupFailure>>,
    /// The Run's input store (KC-9, KC-28), here rather than in the `RunHandle` because
    /// admission reads it for a Module's burst too, from inside a round (KE-2).
    pub(super) store: Arc<Mutex<BTreeMap<crate::hash::ContentHash, Arc<[u8]>>>>,
    /// Serializes admission with dispatch and with the freeze (KC-24a).
    pub(super) admission: Locked<()>,
    /// Serialises the performances of RS-6 step 1, the data thread's Provider stops of its early stop (KC-46b) and the control loop's withdrawal of its horizon (KC-24a). Taken before `admission`, and never by a Module's thread.
    pub(super) freeze_gate: Locked<()>,
    /// The hook a test installs to watch a performance of RS-6 step 1 (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) freeze_hook: Mutex<Option<super::start_probe::FreezeHook>>,
    /// A hook a test installs to watch the Run's cut before it reads the clock (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) cut_hook: Locked<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
    /// A hook a test installs to watch the Run's cut after it returned, on the thread that made it (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) cut_done_hook: Locked<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
    /// A hook a test installs to watch RS-6 step 3 enter its drain, before the data thread is joined, on the thread that performs it (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) drain_cleanup_hook: Locked<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
    /// Drains that returned, and the first two threads that completed one (testing builds only; read by `Probe::read`).
    #[cfg(feature = "testing")]
    pub(super) drains_completed: AtomicU64,
    #[cfg(feature = "testing")]
    pub(super) appended: AtomicU64,
    #[cfg(feature = "testing")]
    pub(super) drainer_first: AtomicU64,
    #[cfg(feature = "testing")]
    pub(super) drainer_second: AtomicU64,
    #[cfg(feature = "testing")]
    pub(super) appender_first: AtomicU64,
    #[cfg(feature = "testing")]
    pub(super) appender_second: AtomicU64,
    /// The device-paced data thread, while it runs (KC-46).
    pub(super) data: Locked<Option<super::paced::DataThread>>,
    /// Whether the data thread may still step an instance: set `Running` when it starts and
    /// `Joined` only after a `join` returned, never inferred from `data` being empty, which
    /// also holds while the worker that took the handle is still inside `join` (RS-6 step 3).
    pub(super) data_state: Locked<super::paced::DataState>,
    /// The generation of the wake not yet fired, 0 for none, and the last one
    /// issued (KC-46a).
    pub(super) wake_pending: Arc<AtomicU64>,
    pub(super) wake_next: AtomicU64,
    /// The handles of the wakes the coordinator holds, apart from `scheduled` (KC-46a).
    pub(super) wake_list: Locked<WakeList>,
    /// A Detached Lease's expiry in the host clock's monotonic milliseconds,
    /// mirrored for the data thread (KC-36).
    pub(super) lease_deadline: Locked<Option<u64>>,
    /// Whether the data thread has performed RS-6 steps 1 and 2 (KC-46b).
    pub(super) stopped_early: AtomicBool,
}

/// Poison-tolerant lock (§0.6 rule 7).
pub(super) fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A Module call under catch_unwind (KC-30).
pub(super) fn contain<T>(f: impl FnOnce() -> Result<T, ModuleError>) -> Result<T, ModuleError> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) => Err(ModuleError { kind: ModuleErrorKind::Internal, message: "a Module panicked".to_owned(), detail: serde_json::Value::Null }),
    }
}

pub(super) fn contain_all<T>(f: impl FnOnce() -> T) -> Result<T, ()> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| ())
}

/// `try_lock` for cleanup and the Manifest (KC-44).
pub(super) fn try_slot<T: ?Sized>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Which lock a recording guard counts (KC-24a); every build counts, only testing builds read it by name.
#[derive(Clone, Copy)]
pub(super) enum Which {
    Admission,
    Machine,
    Freeze,
    /// Any other lock of the coordinator's own.
    State,
}

pub(super) type Guard<'a, T> = super::record::Recorded<'a, T>;

fn recorded<T>(guard: MutexGuard<'_, T>, which: Which) -> Guard<'_, T> {
    super::record::Recorded::new(guard, which)
}

/// `d` rescaled into `to`, rounded up to a whole tick (KC-15, KC-24, RS-19).
pub(super) fn ceil_rescale(clocks: &ClockRegistry, d: Duration, to: ClockDomainId) -> Result<i64, TimeError> {
    Ok(match clocks.rescale(d, to)? {
        Rescaled::Exact { duration } => duration.ticks_in(to)?,
        Rescaled::Inexact { floor, .. } => floor.ticks_in(to)?.checked_add(1).ok_or(TimeError::Overflow)?,
    })
}

/// `t` converted into `to`, rounded up (KC-29).
pub(super) fn ceil_convert(clocks: &ClockRegistry, t: TimePoint, to: ClockDomainId) -> Result<TimePoint, TimeError> {
    if t.domain() == to {
        return Ok(t);
    }
    Ok(match clocks.convert(t, to)? {
        Converted::Exact { point } => point,
        Converted::Inexact { floor, .. } => TimePoint::new(to, floor.ticks_in(to)?.checked_add(1).ok_or(TimeError::Overflow)?),
    })
}

/// A cleanup failure of the Manifest step, which is every failure the coordinator
/// itself records rather than one `run_cleanup` recorded under its own step
/// (KC-44, KC-30).
pub(super) fn manifest_failure(fragment: Option<Ident>, reason: impl Into<String>) -> crate::run::CleanupFailure {
    crate::run::CleanupFailure { step: crate::run::CleanupStep::ReleaseAndWriteManifest, fragment, reason: reason.into(), timed_out: false }
}

impl Shared {
    /// `count` consecutive ids from the Run's counter (KC-24): nothing draws between them.
    pub(super) fn take_action_ids(&self, count: usize) -> Vec<ActionId> {
        let first = self.next_action.fetch_add(count as u64, std::sync::atomic::Ordering::SeqCst);
        (first..first + count as u64).map(ActionId).collect()
    }

    /// The admission lock (KC-24a), through the recording guard.
    pub(super) fn lock_admission(&self) -> Guard<'_, ()> {
        self.admission.lock()
    }

    /// The Run state machine's lock, through the recording guard.
    pub(super) fn lock_machine(&self) -> Guard<'_, RunStateMachine> {
        self.machine.lock()
    }

    /// The freeze gate (KC-24a), through the recording guard.
    pub(super) fn lock_freeze(&self) -> Guard<'_, ()> {
        #[cfg(feature = "testing")]
        super::start_probe::reach_freeze(self, super::start_probe::FreezePoint::Serialise);
        self.freeze_gate.lock()
    }

    /// The freeze gate, or `None` when another performance holds it; a poisoned gate is taken like `try_slot`.
    pub(super) fn try_lock_freeze(&self) -> Option<Guard<'_, ()>> {
        self.freeze_gate.try_lock()
    }

    pub(super) fn now(&self) -> TimePoint {
        TimePoint::new(self.primary, self.now_ticks())
    }

    /// [`now`](Self::now) as a tick count of the primary root, the only domain it reads in.
    pub(super) fn now_ticks(&self) -> i64 {
        match contain_all(|| self.time.now(self.primary)) {
            Ok(Ok(now)) => match now.ticks_in(self.primary) {
                Ok(ticks) => {
                    self.last_now.store(ticks, std::sync::atomic::Ordering::Release);
                    ticks
                }
                Err(_) => self.time_failure("KC-30: the Authority time handle returned a time outside its primary root"),
            },
            Ok(Err(error)) => self.time_failure(&format!("KC-30: the Authority time handle failed during now(): {error}")),
            Err(()) => self.time_failure("KC-30: a Module panicked during now()"),
        }
    }

    fn time_failure(&self, reason: &str) -> i64 {
        let state = self.lock_machine().state().clone();
        match state {
            RunState::Stopping { .. } | RunState::CleanedUp { .. } => {
                self.cleanup_failures.lock().push(manifest_failure(None, reason));
            }
            _ => {
                let stage = match state {
                    RunState::Created {} => Stage::Validate,
                    RunState::Validated {} => Stage::Plan,
                    RunState::Planned {} => Stage::Prepare,
                    RunState::Prepared {} | RunState::Armed {} => Stage::Arm,
                    RunState::Running {} => Stage::Run,
                    RunState::Stopping { .. } | RunState::CleanedUp { .. } => unreachable!(),
                };
                super::ending::request(self, Termination::Failed { stage, reason: reason.to_owned() }, CleanupMode::Abort);
            }
        }
        self.last_now.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(super) fn schedule(&self, at: TimePoint, callback: Box<dyn FnOnce(TimePoint) + Send>) -> Result<ScheduleHandle, TimeScheduleError> {
        match contain_all(|| self.time.schedule(at, callback)) {
            Ok(Ok(handle)) => Ok(handle),
            Ok(Err(error)) => Err(TimeScheduleError::Refused(error)),
            Err(()) => Err(TimeScheduleError::Panicked),
        }
    }

    pub(super) fn cancel(&self, handle: ScheduleHandle) -> Result<bool, ()> {
        contain_all(|| self.time.cancel(handle))
    }

    pub(super) fn routing(&self) -> Option<&Routing> {
        self.routing.get()
    }

    /// The Run's one `Admitter`, built at the point of use: KC-24's steps 12–13
    /// (SB-30, SB-45) read the Run's registered checks, environment, coercion
    /// overrides and registry (pre-freeze item 3).
    pub(super) fn admitter(&self) -> crate::session::Admitter<'_> {
        crate::session::Admitter {
            checks: &self.ctx.checks,
            environment: &self.ctx.profile.environment,
            spec_coercion: &self.ctx.spec.policies.coercion,
            registry: &self.ctx.registry,
            is_session: self.ctx.kind == crate::manifest::RunKind::Session,
        }
    }

    /// The stream's latest registered clock that has not ended: the one a burst
    /// admitted next targets (SC-23, KC-21a, RS-19).
    pub(super) fn running_clock(&self, stream: &ResourceId) -> Option<crate::time::SampleClockRecord> {
        self.ctx.clocks.sample_clock_records().into_iter().rev().find(|record| record.stream() == Some(stream) && record.ended_at.is_none())
    }

    /// HardwareInLoop or Hardware: an Authority whose pacing is `Device` (KC-2).
    pub(super) fn device_paced(&self) -> bool {
        self.routing().is_some_and(|routing| routing.plan.class.device_paced())
    }

    pub(super) fn queue(&self, i: Inst) -> &Arc<Queue> {
        match i {
            Inst::Provider(n) => &self.providers[n].queue,
            Inst::Sink(n) => &self.sinks[n].queue,
            Inst::Executor(n) => &self.executors[n].queue,
        }
    }

    /// The event source root the Kernel hands an instance for `fragment` and files its
    /// Manifest sections under: a Provider's root node, a Sink's output, an
    /// Executor's Island (KC-8, RS-39). An Executor's fragment names an Island the
    /// plan parsed from that same `IslandDecl`, so a miss here is a broken Kernel
    /// invariant, not an `unforeseen` source (pre-freeze item 3).
    pub(super) fn source_root(&self, i: Inst, fragment: &Ident) -> EventSource {
        match i {
            Inst::Provider(n) => EventSource::Node { node: self.providers[n].id.clone() },
            Inst::Sink(n) => EventSource::Output { output: self.sinks[n].output.clone() },
            Inst::Executor(_) => EventSource::Island { island: self.routing().and_then(|routing| routing.islands.get(fragment).copied()).expect("KC-8: an Executor fragment names its parsed Island") },
        }
    }

    pub(super) fn first_fragment(&self, i: Inst) -> Ident {
        if let Some(routing) = self.routing() {
            if let Some(name) = routing.first_fragment.get(&i) {
                return name.clone();
            }
        }
        match i {
            Inst::Provider(n) => self.providers[n].names[0].clone(),
            Inst::Sink(n) => self.sinks[n].output.clone(),
            Inst::Executor(n) => self.executors[n].name.clone(),
        }
    }

    pub(super) fn sample_transition(&self) -> Transition {
        Transition { at: Some(self.now()), utc: self.ctx.host_clock.utc_nanos() }
    }

    /// Records a transition with the reads `sample_transition` took: the machine lock only, no callback.
    pub(super) fn publish(&self, state: RunState, transition: Transition) {
        let result = self.lock_machine().move_to_at(state, transition.at, transition.utc);
        debug_assert!(result.is_ok(), "coordinator attempted an illegal state transition: {result:?}");
    }

    pub(super) fn move_to(&self, state: RunState) {
        let transition = self.sample_transition();
        self.publish(state, transition);
    }
}

pub(super) enum TimeScheduleError {
    Refused(TimeError),
    Panicked,
}

/// A failed `Authority::time()` still needs a time handle to write the failed Run's
/// Manifest. It is used only after KC-30 has made the Run fail at validate.
pub(super) struct FailedTime {
    pub(super) root: ClockDomainId,
}

impl TimeAuthority for FailedTime {
    fn primary_root(&self) -> ClockDomainId {
        self.root
    }
    fn pacing(&self) -> crate::module_api::Pacing {
        crate::module_api::Pacing::FreeRunning
    }
    fn governs(&self, domain: ClockDomainId) -> bool {
        domain == self.root || domain == ClockDomainId::HOST_MONOTONIC
    }
    fn now(&self, domain: ClockDomainId) -> Result<TimePoint, TimeError> {
        if self.governs(domain) { Ok(TimePoint::new(domain, 0)) } else { Err(TimeError::NotGoverned { id: domain }) }
    }
    fn wait_until(&self, time: TimePoint) -> Result<(), TimeError> {
        Err(TimeError::NotGoverned { id: time.domain() })
    }
    fn schedule(&self, time: TimePoint, _f: Box<dyn FnOnce(TimePoint) + Send>) -> Result<ScheduleHandle, TimeError> {
        Err(TimeError::NotGoverned { id: time.domain() })
    }
    fn cancel(&self, _handle: ScheduleHandle) -> bool {
        false
    }
}
