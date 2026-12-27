//! Test doubles for the Phase 2 coordinator (spec 06 §12). Never compiled into `src/`.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use ezsdr_kernel::binding::AdmissionCheckRegistry;
use ezsdr_kernel::event::{Action, ActionId, Event, EventHandle, EventKind, EventSink, EventSource, Severity, WaveformRef};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, IslandId, MemoryDomainId, ModuleId, ResourceId};
use ezsdr_kernel::manifest::ArtifactRef;
use ezsdr_kernel::module_api::{
    ActionReceiver, ActionSubmitter, Authority, AuthorityDescriptor, CoerceReport, Dispatched, Endpoint, Executor, ExecutorDescriptor, Factories, IslandDecl, Link, LinkDescriptor, ModuleError,
    ModuleErrorKind, ModuleRef, ModuleRegistry, Pacing, PrepareContext, Provider, ProviderInstance, Sink, SinkDescriptor, StepOutcome, StopMode, StopOutcome, UpdateClass, VocabularyDescriptor,
};
use ezsdr_kernel::plan::{Fragment, PrepareReport};
use ezsdr_kernel::policy::EventKindRegistry;
use ezsdr_kernel::run::StopCause;
use ezsdr_kernel::spec::{Coercion, Ident, Key, Value};
use ezsdr_kernel::stream::{BackPressure, BlockRef, ContinuityMap, DataLink, DataLinkDecl, DropCarry, PublishOutcome};
use ezsdr_kernel::time::{ClockDomain, ClockEstimate, EpochRef, ManualTimeAuthority, Rational, SampleClockHandle, ScheduleHandle, TimeAuthority, TimeError, TimePoint};

use super::doubles::{
    FailAt, TestExecutor, TestLimitsCheck, TestProvider, id, mref, ns, test_executor_descriptor, test_link_descriptor, test_link_module_descriptor, test_provider_descriptor, test_sink_descriptor,
    test_vocabulary,
};
use super::start_window::{self, Gate, ProbeSlot, SubmitterSlot};
use super::{MemLink, block, header};

/// Shared, ordered observations from coordinator test doubles.
#[derive(Clone, Default)]
pub struct Probe(Arc<(Mutex<Vec<String>>, Condvar)>);

impl Probe {
    /// Creates an empty probe.
    pub fn new() -> Probe {
        Probe::default()
    }

    /// Appends one observation.
    pub fn record(&self, line: impl Into<String>) {
        let (lines, changed) = &*self.0;
        lines.lock().unwrap_or_else(|e| e.into_inner()).push(line.into());
        changed.notify_all();
    }

    /// How many clones of this probe exist: a dropped Run's doubles hold none.
    pub fn holders(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    /// Copies every observation in order.
    pub fn lines(&self) -> Vec<String> {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Copies observations with the given prefix in order.
    pub fn with_prefix(&self, prefix: &str) -> Vec<String> {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|line| line.starts_with(prefix)).cloned().collect()
    }

    /// Waits for an exact observation without polling.
    pub fn wait_for(&self, line: &str, timeout: std::time::Duration) -> bool {
        self.wait_for_count(line, 1, timeout)
    }

    /// Waits until an observation reaches a count, without polling.
    pub fn wait_for_count(&self, line: &str, count: usize, timeout: std::time::Duration) -> bool {
        self.wait_until(|lines| lines.iter().filter(|observed| observed.as_str() == line).count() >= count, timeout)
    }

    /// Waits until `pred` holds over the observations, without polling; false after `timeout`, which is an expiry that fails a test, never an oracle.
    pub fn wait_until(&self, pred: impl Fn(&[String]) -> bool, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let (lines, changed) = &*self.0;
        let mut lines = lines.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if pred(&lines) {
                return true;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            lines = changed.wait_timeout(lines, remaining).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

/// An Authority backed by the Kernel's deterministic manual clock.
pub struct SimAuthority {
    inner: Arc<ManualTimeAuthority>,
    descriptor: AuthorityDescriptor,
    panic_now: bool,
    panic_now_at: Option<usize>,
    panic_schedule: bool,
    panic_cancel: bool,
    now_calls: Arc<AtomicUsize>,
    next_wakeup_gate: Option<Arc<(Mutex<bool>, Condvar)>>,
    next_wakeup_after_gate: Option<TimePoint>,
    next_wakeup_probe: Option<Probe>,
    next_wakeup_calls: Arc<AtomicUsize>,
    next_wakeup_after_gate_returned: AtomicBool,
    panic_next_wakeup: bool,
    wakeup_domain: Option<ClockDomainId>,
}

impl SimAuthority {
    /// Allocates and registers a 1 GHz test root, then builds its manual clock.
    pub fn new(clocks: &Arc<ezsdr_kernel::time::ClockRegistry>, module: ModuleRef, pacing: Pacing) -> (SimAuthority, ClockDomainId) {
        let tick_rate = Rational::new(1_000_000_000, 1).expect("the test root rate is valid");
        let root = clocks.allocate_id().unwrap();
        clocks.register(ClockDomain::root(root, tick_rate, EpochRef::Arbitrary { set_by: "test.sim".to_owned() })).expect("the allocated test root is fresh");
        let inner = Arc::new(ManualTimeAuthority::new(clocks.clone(), root, &[], pacing).expect("the registered test root is valid"));
        let descriptor = AuthorityDescriptor { module, governs: vec![root, ClockDomainId::HOST_MONOTONIC], pacing };
        (
            SimAuthority {
                inner,
                descriptor,
                panic_now: false,
                panic_now_at: None,
                panic_schedule: false,
                panic_cancel: false,
                now_calls: Arc::new(AtomicUsize::new(0)),
                next_wakeup_gate: None,
                next_wakeup_after_gate: None,
                next_wakeup_probe: None,
                next_wakeup_calls: Arc::new(AtomicUsize::new(0)),
                next_wakeup_after_gate_returned: AtomicBool::new(false),
                panic_next_wakeup: false,
                wakeup_domain: None,
            },
            root,
        )
    }

    /// Returns another handle to the manual clock, for inspecting its current time.
    pub fn manual(&self) -> Arc<ManualTimeAuthority> {
        self.inner.clone()
    }

    /// Makes its `TimeAuthority::now` implementation panic (KC-30).
    pub fn panicking_now(mut self) -> SimAuthority {
        self.panic_now = true;
        self
    }

    /// Panics once on the selected `now` call (KC-30).
    pub fn panicking_now_on_call(mut self, call: usize) -> SimAuthority {
        self.panic_now_at = Some(call);
        self
    }

    /// Blocks cleanup's next-wakeup query until the test releases the gate.
    pub fn blocking_next_wakeup(mut self, gate: Arc<(Mutex<bool>, Condvar)>, after_release: TimePoint, probe: &Probe) -> SimAuthority {
        self.next_wakeup_gate = Some(gate);
        self.next_wakeup_after_gate = Some(after_release);
        self.next_wakeup_probe = Some(probe.clone());
        self
    }

    /// Makes its `next_wakeup` return its instants as ticks of `domain` instead of the primary root (MA-29).
    pub fn waking_on(mut self, domain: ClockDomainId) -> SimAuthority {
        self.wakeup_domain = Some(domain);
        self
    }

    /// Makes its `next_wakeup` panic (KC-30).
    pub fn panicking_next_wakeup(mut self) -> SimAuthority {
        self.panic_next_wakeup = true;
        self
    }

    /// Makes its `TimeAuthority::schedule` implementation panic (KC-30).
    pub fn panicking_schedule(mut self) -> SimAuthority {
        self.panic_schedule = true;
        self
    }

    /// Makes its `TimeAuthority::cancel` implementation panic on every call but the
    /// first (KC-30).
    pub fn panicking_cancel(mut self) -> SimAuthority {
        self.panic_cancel = true;
        self
    }
}

impl Authority for SimAuthority {
    fn descriptor(&self) -> &AuthorityDescriptor {
        &self.descriptor
    }

    fn time(&self) -> Arc<dyn TimeAuthority> {
        if self.panic_now || self.panic_now_at.is_some() || self.panic_schedule || self.panic_cancel {
            Arc::new(FaultingTime {
                inner: self.inner.clone(),
                panic_now: self.panic_now,
                panic_now_at: self.panic_now_at,
                panic_schedule: self.panic_schedule,
                panic_cancel: self.panic_cancel,
                now_calls: self.now_calls.clone(),
                cancel_calls: AtomicUsize::new(0),
            })
        } else {
            self.inner.clone()
        }
    }

    fn next_wakeup(&self) -> Option<TimePoint> {
        if self.panic_next_wakeup {
            panic!("test: panic in Authority::next_wakeup");
        }
        if let Some(gate) = &self.next_wakeup_gate {
            let (released, changed) = &**gate;
            let mut released = released.lock().unwrap_or_else(|e| e.into_inner());
            while !*released {
                released = changed.wait(released).unwrap_or_else(|e| e.into_inner());
            }
            if !self.next_wakeup_after_gate_returned.swap(true, Ordering::AcqRel) {
                if let Some(probe) = &self.next_wakeup_probe {
                    let call = self.next_wakeup_calls.fetch_add(1, Ordering::SeqCst) + 1;
                    probe.record(format!("a:next_wakeup_returned:{call}"));
                }
                return self.next_wakeup_after_gate;
            }
        }
        let wakeup = self.inner.next_due().inspect(|t| {
            let _ = self.inner.advance_to(*t);
        });
        let wakeup = match self.wakeup_domain {
            Some(domain) => wakeup.map(|t| TimePoint::new(domain, t.ticks_in(t.domain()).unwrap_or(0))),
            None => wakeup,
        };
        if let Some(probe) = &self.next_wakeup_probe {
            let call = self.next_wakeup_calls.fetch_add(1, Ordering::SeqCst) + 1;
            probe.record(format!("a:next_wakeup_returned:{call}"));
        }
        wakeup
    }
}

struct FaultingTime {
    inner: Arc<ManualTimeAuthority>,
    panic_now: bool,
    panic_now_at: Option<usize>,
    panic_schedule: bool,
    panic_cancel: bool,
    now_calls: Arc<AtomicUsize>,
    cancel_calls: AtomicUsize,
}

impl TimeAuthority for FaultingTime {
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
        let call = self.now_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.panic_now || self.panic_now_at == Some(call) {
            panic!("test: panic in TimeAuthority::now");
        }
        self.inner.now(domain)
    }
    fn wait_until(&self, t: TimePoint) -> Result<(), TimeError> {
        self.inner.wait_until(t)
    }
    fn schedule(&self, t: TimePoint, f: Box<dyn FnOnce(TimePoint) + Send>) -> Result<ScheduleHandle, TimeError> {
        if self.panic_schedule {
            panic!("test: panic in TimeAuthority::schedule");
        }
        self.inner.schedule(t, f)
    }
    fn cancel(&self, handle: ScheduleHandle) -> bool {
        // The first cancel succeeds, every later one panics: a freeze that stops at
        // its first handle, or reports only several panics, then reports none.
        if self.panic_cancel && self.cancel_calls.fetch_add(1, Ordering::SeqCst) > 0 {
            panic!("test: panic in TimeAuthority::cancel");
        }
        self.inner.cancel(handle)
    }
}

/// What every role's `ctx.events` must do when the coordinator's own wiring hands it
/// (KC-8, MA-5; item 3): the view is bound to `ctx.source`, so that root resolves,
/// while another instance's source, `kernel` and `unforeseen` are refused, and a
/// handle for the instance's own root is minted. Records one line under the
/// instance's name and returns that handle. Opt-in, so no other test's exact line
/// sequences change; a double that opts in calls this from `prepare`.
pub fn check_event_view(probe: &Probe, name: &str, ctx: &PrepareContext) -> Option<EventHandle> {
    let kind = EventKind::parse("test.custom").expect("a test kind");
    let own = ctx.events.resolve(&ctx.source, &kind);
    let other = other_source(&ctx.source).is_none_or(|source| ctx.events.resolve(&source, &kind).is_err());
    let kernel = ctx.events.resolve(&EventSource::Kernel {}, &kind).is_err();
    let unforeseen = ctx.events.resolve(&EventSource::Unforeseen {}, &kind).is_err();
    probe.record(format!("events:{name}:own={}:other={other}:kernel={kernel}:unforeseen={unforeseen}", own.is_ok()));
    own.ok()
}

/// A source outside any root that [`check_event_view`] may be handed: a node's
/// sibling, another output, another Island.
fn other_source(root: &EventSource) -> Option<EventSource> {
    match root {
        EventSource::Node { node } => ResourceId::parse(&format!("{}-other", node.path())).ok().map(|node| EventSource::Node { node }),
        EventSource::Output { output } => Ident::parse(&format!("{output}other")).ok().map(|output| EventSource::Output { output }),
        EventSource::Island { island } => island.local.checked_add(100).map(|local| EventSource::Island { island: IslandId::local(local) }),
        _ => None,
    }
}

/// A stepped Provider with injectable time, events, links and failures.
pub struct SteppedProvider {
    pub name: String,
    pub inner: TestProvider,
    pub probe: Probe,
    pub wakeups: Vec<i64>,
    pub declare: Vec<(String, u64, u64)>,
    pub register_at_arm: Vec<String>,
    /// The streams registered at `arm` by estimate (TM-13d), with their estimate.
    pub register_estimated_at_arm: Vec<(String, ClockEstimate)>,
    /// The streams registered at `start(T0)`, at origin `T0 + delta`, by estimate or plainly.
    pub register_at_start: Vec<(String, i64, Option<ClockEstimate>)>,
    pub emit: Option<(EventKind, Severity, i64)>,
    /// The node below the instance's root the `emit` event comes from; `None` is the root
    /// itself (RS-32's "any node below the root", RM-38's stream node).
    pub emit_node: Option<String>,
    /// The domain the `emit` event's time is in; `None` is the round's primary-root
    /// instant (KC-42).
    pub emit_domain: Option<ClockDomainId>,
    /// One control-path event emitted from `stop`, at the stop instant (#66).
    pub stop_emit: Option<(EventKind, Severity)>,
    pub panic_in_step: bool,
    pub device_lost_at: Option<i64>,
    pub step_error_at: Option<i64>,
    pub reschedule_forever: bool,
    pub wedge_in_stop: bool,
    pub tail_blocks: u32,
    pub publish_every: Option<i64>,
    pub time: Option<Arc<dyn TimeAuthority>>,
    pub clocks: Option<Arc<ezsdr_kernel::time::ClockRegistry>>,
    pub events: Option<Arc<dyn EventSink>>,
    /// The event source root `prepare`'s context named (KC-8).
    pub source: Option<EventSource>,
    pub actions: Option<Arc<dyn ActionReceiver>>,
    pub outs: Vec<Arc<dyn DataLink>>,
    pub handles: Vec<SampleClockHandle>,
    pub stopped_at: Option<i64>,
    pub emitted: bool,
    /// Bodies of `test.custom` at `info` emitted on the hot path just before `emit`,
    /// which then also goes through the hot path (RS-36).
    pub flood: Option<usize>,
    pub lost_reported: bool,
    pub declare_roots: BTreeMap<String, ClockDomainId>,
    pub next_publish: Option<i64>,
    pub next_tail: Option<i64>,
    pub prepare_abort: Option<String>,
    pub block_step_at: Option<i64>,
    pub step_gate: Option<Arc<(Mutex<bool>, Condvar)>>,
    pub inputs: Option<Arc<dyn ezsdr_kernel::module_api::InputStore>>,
    pub settle_fidelity: Option<ezsdr_kernel::module_api::Fidelity>,
    /// How far after `arm`'s instant the clocks registered there begin.
    pub arm_origin_after: i64,
    /// Opt-in: `prepare` also records what the Kernel's `ctx.events` view does with
    /// this instance's root and with sources outside it (item 3; [`check_event_view`]).
    pub view_checks: bool,
    /// Control events emitted in order, one batch in one step each, from the first step at or after the batch's tick (RS-34a's tests).
    pub batches: Vec<(i64, Vec<Emission>)>,
    /// What each Action the Provider takes is answered with, through `emit_answer` (RS-34b), in this order, under the Action's own id or `answer_as`.
    pub answers: Vec<(EventKind, Severity)>,
    pub answer_as: Option<ActionId>,
    /// The node below its root its answers come from; `None` is the root.
    pub answer_suffix: Option<String>,
    /// Where `prepare` leaves the instance's own event view and root, so a test hook can emit through it.
    pub exposed: Option<SinkSlot>,
    /// `n` control events of this kind emitted right after a `blocking_step_at` step is released.
    pub after_release: Option<(EventKind, Severity, usize)>,
    /// Emitted from `stop` in order: an event through `emit_control`, or, with an id, an answer to that Action through `emit_answer`.
    pub stop_sequence: Vec<(Option<ActionId>, Emission)>,
    /// After taking a generated burst with `recv`, tells the test and holds it, un-booked, until the gate opens (RS-44b: the count falls at the pop).
    pub hold_pop: Option<(Mutex<std::sync::mpsc::Sender<()>>, Gate)>,
    /// An `UpdateParameter` of one of these values is refused as it is taken, with `emit_refusal` under its id (MA-14).
    pub refuses: Vec<Value>,
    /// An `UpdateParameter` of this value is held unfinished, with no further `recv()`, until the gate opens (MA-14b).
    pub holds: Option<(Value, Gate)>,
    held: Mutex<Option<Dispatched>>,
}

/// An instance's event view and root, left by [`SteppedProvider::exposing_sink`].
pub type SinkSlot = Arc<Mutex<Option<(Arc<dyn EventSink>, EventSource)>>>;

/// One control event of [`SteppedProvider::emitting_sequence`].
#[derive(Clone)]
pub struct Emission {
    /// The node below the instance's root it comes from; `None` is the root.
    pub suffix: Option<String>,
    pub kind: String,
    pub severity: Severity,
    /// Its time in primary-root ticks; `None` is the step's instant.
    pub time: Option<i64>,
    pub payload: serde_json::Value,
    /// Emitted on the hot path (a resolved handle and no payload) rather than through `emit_control`.
    pub hot: bool,
}

impl Emission {
    pub fn new(kind: &str, severity: Severity) -> Emission {
        Emission { suffix: None, kind: kind.to_owned(), severity, time: None, payload: serde_json::json!({}), hot: false }
    }

    pub fn hot(mut self) -> Emission {
        self.hot = true;
        self
    }

    pub fn at_node(mut self, suffix: &str) -> Emission {
        self.suffix = Some(suffix.to_owned());
        self
    }

    pub fn at_time(mut self, ticks: i64) -> Emission {
        self.time = Some(ticks);
        self
    }

    pub fn with_payload(mut self, payload: serde_json::Value) -> Emission {
        self.payload = payload;
        self
    }
}

impl SteppedProvider {
    /// Wraps a Phase 1 Provider and marks its instance as stepped.
    pub fn new(name: &str, inner: TestProvider, probe: &Probe) -> SteppedProvider {
        SteppedProvider {
            name: name.to_owned(),
            inner: inner.stepped(),
            probe: probe.clone(),
            wakeups: Vec::new(),
            declare: Vec::new(),
            register_at_arm: Vec::new(),
            register_estimated_at_arm: Vec::new(),
            register_at_start: Vec::new(),
            emit: None,
            emit_node: None,
            emit_domain: None,
            stop_emit: None,
            panic_in_step: false,
            device_lost_at: None,
            step_error_at: None,
            reschedule_forever: false,
            wedge_in_stop: false,
            tail_blocks: 0,
            publish_every: None,
            time: None,
            clocks: None,
            events: None,
            source: None,
            actions: None,
            outs: Vec::new(),
            handles: Vec::new(),
            stopped_at: None,
            emitted: false,
            flood: None,
            lost_reported: false,
            declare_roots: BTreeMap::new(),
            next_publish: None,
            next_tail: None,
            prepare_abort: None,
            block_step_at: None,
            step_gate: None,
            inputs: None,
            settle_fidelity: None,
            arm_origin_after: 0,
            view_checks: false,
            batches: Vec::new(),
            answers: Vec::new(),
            answer_as: None,
            answer_suffix: None,
            exposed: None,
            after_release: None,
            stop_sequence: Vec::new(),
            hold_pop: None,
            refuses: Vec::new(),
            holds: None,
            held: Mutex::new(None),
        }
    }

    pub fn refusing(mut self, values: &[Value]) -> SteppedProvider {
        self.refuses = values.to_vec();
        self
    }

    pub fn holding(mut self, value: Value, gate: Gate) -> SteppedProvider {
        self.holds = Some((value, gate));
        self
    }

    /// After it takes a generated burst with `recv`, sends `()` on `popped` and holds the burst, un-booked, until `gate` opens (RS-44b).
    pub fn holding_after_pop(mut self, popped: std::sync::mpsc::Sender<()>, gate: Gate) -> SteppedProvider {
        self.hold_pop = Some((Mutex::new(popped), gate));
        self
    }

    /// Emits these from `stop`, in order: with an id, as the answer to that Action.
    pub fn emitting_in_stop_sequence(mut self, sequence: Vec<(Option<ActionId>, Emission)>) -> SteppedProvider {
        self.stop_sequence = sequence;
        self
    }

    /// Emits `emissions` through `emit_control`, in order, in the first step at or after `at`.
    pub fn emitting_sequence(mut self, at: i64, emissions: Vec<Emission>) -> SteppedProvider {
        self.batches.push((at, emissions));
        self
    }

    /// Answers every Action it takes with one event of each of these kinds, through `emit_answer` (RS-34b).
    pub fn answering(mut self, answers: &[(&str, Severity)]) -> SteppedProvider {
        self.answers = answers.iter().map(|(kind, severity)| (EventKind::parse(kind).expect("the test event kind is valid"), *severity)).collect();
        self
    }

    /// Names `id` in its answers instead of the Action's own id.
    pub fn answering_as(mut self, id: ActionId) -> SteppedProvider {
        self.answer_as = Some(id);
        self
    }

    /// Answers from the node `suffix` below its root.
    pub fn answering_from(mut self, suffix: &str) -> SteppedProvider {
        self.answer_suffix = Some(suffix.to_owned());
        self
    }

    /// Leaves its event view and root in `slot` at `prepare`.
    pub fn exposing_sink(mut self, slot: SinkSlot) -> SteppedProvider {
        self.exposed = Some(slot);
        self
    }

    /// Emits `n` control events of `kind` right after its `blocking_step_at` step is released.
    pub fn emitting_after_release(mut self, kind: &str, severity: Severity, n: usize) -> SteppedProvider {
        self.after_release = Some((EventKind::parse(kind).expect("the test event kind is valid"), severity, n));
        self
    }

    fn emission_event(&self, emission: &Emission, until: TimePoint) -> Result<Event, ModuleError> {
        let root = self.source.clone().expect("prepared");
        let source = match (&emission.suffix, root) {
            (None, root) => root,
            (Some(suffix), EventSource::Node { node }) => EventSource::Node { node: node.child(suffix).map_err(|error| ModuleError::rejected(format!("test: {error}")))? },
            (Some(_), other) => panic!("test: a node suffix needs a node root: {other}"),
        };
        let time = match emission.time {
            Some(ticks) => TimePoint::new(self.time.as_ref().ok_or_else(|| ModuleError::rejected("test: no time handle"))?.primary_root(), ticks),
            None => until,
        };
        Ok(Event { source, time, severity: emission.severity, kind: EventKind::parse(&emission.kind).expect("the test event kind is valid"), payload: emission.payload.clone() })
    }

    /// Sets its instance's fidelity to `fidelity` inside `prepare` (MA-10 as KB-2 amends it).
    pub fn settling_fidelity(mut self, fidelity: ezsdr_kernel::module_api::Fidelity) -> SteppedProvider {
        self.settle_fidelity = Some(fidelity);
        self
    }

    /// Schedules these primary-root instants at `start`.
    pub fn with_wakeups(mut self, ticks: &[i64]) -> SteppedProvider {
        self.wakeups = ticks.to_vec();
        self
    }

    /// Declares a SampleClock on the Authority's primary root at `prepare`.
    pub fn declaring(mut self, stream: &str, num: u64, den: u64) -> SteppedProvider {
        self.declare.push((stream.to_owned(), num, den));
        self
    }

    /// Declares a SampleClock on the supplied root at `prepare`.
    pub fn declaring_on(mut self, stream: &str, root: ClockDomainId, num: u64, den: u64) -> SteppedProvider {
        self.declare.push((stream.to_owned(), num, den));
        self.declare_roots.insert(stream.to_owned(), root);
        self
    }

    /// Registers the named declared clock at `arm`.
    pub fn registering_at_arm(mut self, stream: &str) -> SteppedProvider {
        self.register_at_arm.push(stream.to_owned());
        self
    }

    /// Registers the named declared clock at `arm` as an estimate (TM-13d), as `registering_at_arm` registers a plain one.
    pub fn registering_estimated_at_arm(mut self, stream: &str, estimate: ClockEstimate) -> SteppedProvider {
        self.register_estimated_at_arm.push((stream.to_owned(), estimate));
        self
    }

    /// Registers the named declared clock at `start(T0)`, by estimate, with its origin `delta` primary-root ticks after T0.
    pub fn registering_estimated_at_start(mut self, stream: &str, delta: i64, estimate: ClockEstimate) -> SteppedProvider {
        self.register_at_start.push((stream.to_owned(), delta, Some(estimate)));
        self
    }

    /// `registering_estimated_at_start`, plainly: the twin of an estimated clock.
    pub fn registering_at_start(mut self, stream: &str, delta: i64) -> SteppedProvider {
        self.register_at_start.push((stream.to_owned(), delta, None));
        self
    }

    /// Makes the clocks registered at `arm` begin `ticks` primary-root ticks later.
    pub fn with_arm_origin_after(mut self, ticks: i64) -> SteppedProvider {
        self.arm_origin_after = ticks;
        self
    }

    /// Emits one control-path event at or after the given primary-root tick.
    pub fn emitting(mut self, kind: &str, severity: Severity, at: i64) -> SteppedProvider {
        self.emit = Some((EventKind::parse(kind).expect("the test event kind is valid"), severity, at));
        self
    }

    /// Emits one control-path event from the node `suffix` below the instance's root, at or
    /// after the given primary-root tick (RS-32; RM-38's event names the stream's node).
    pub fn emitting_at(mut self, suffix: &str, kind: &str, severity: Severity, at: i64) -> SteppedProvider {
        self.emit = Some((EventKind::parse(kind).expect("the test event kind is valid"), severity, at));
        self.emit_node = Some(suffix.to_owned());
        self
    }

    /// Emits one event whose time is a point of `domain` rather than the round's
    /// primary-root instant (KC-42): a domain the primary root cannot be converted to
    /// makes the mark's own conversion fail.
    pub fn emitting_in_domain(mut self, kind: &str, severity: Severity, at: i64, domain: ClockDomainId) -> SteppedProvider {
        self.emit = Some((EventKind::parse(kind).expect("the test event kind is valid"), severity, at));
        self.emit_domain = Some(domain);
        self
    }

    /// Emits one control-path event from `stop`, at the stop instant (#66).
    pub fn emitting_in_stop(mut self, kind: &str, severity: Severity) -> SteppedProvider {
        self.stop_emit = Some((EventKind::parse(kind).expect("the test event kind is valid"), severity));
        self
    }

    /// Emits `n` hot-path bodies of `test.custom` at `info`, then the `emitting`
    /// event on the hot path too, in the same step: with `n` the ring's depth its body
    /// is dropped (RS-36).
    pub fn flooding(mut self, n: usize) -> SteppedProvider {
        self.flood = Some(n);
        self
    }

    /// Panics on the next step.
    pub fn panicking_in_step(mut self) -> SteppedProvider {
        self.panic_in_step = true;
        self
    }

    /// Reports DeviceLost on the first step at or after `t`.
    pub fn device_lost_at(mut self, t: i64) -> SteppedProvider {
        self.device_lost_at = Some(t);
        self
    }

    /// Reports a rejected step error on the first step at or after `t`.
    pub fn step_error_at(mut self, t: i64) -> SteppedProvider {
        self.step_error_at = Some(t);
        self
    }

    /// Reschedules a no-op callback at every step instant.
    pub fn rescheduling_forever(mut self) -> SteppedProvider {
        self.reschedule_forever = true;
        self
    }

    /// Blocks forever in `stop`, for the cleanup timeout test.
    pub fn wedged_in_stop(mut self) -> SteppedProvider {
        self.wedge_in_stop = true;
        self
    }

    /// Requests an Abort through the prepare-time ActionSubmitter (KC-24).
    pub fn aborting_in_prepare(mut self, cause: &str) -> SteppedProvider {
        self.prepare_abort = Some(cause.to_owned());
        self
    }

    /// Blocks one step until the test releases its gate (KA-12).
    pub fn blocking_step_at(mut self, tick: i64, gate: Arc<(Mutex<bool>, Condvar)>) -> SteppedProvider {
        self.block_step_at = Some(tick);
        self.step_gate = Some(gate);
        self
    }

    /// Publishes this many tail blocks after an orderly stop.
    pub fn with_tail(mut self, n: u32) -> SteppedProvider {
        self.tail_blocks = n;
        self
    }

    /// Publishes once per interval until `stop`.
    pub fn publishing_every(mut self, n: i64) -> SteppedProvider {
        self.publish_every = Some(n);
        self
    }

    /// Also checks, in `prepare`, that the Kernel handed this instance a root-bound
    /// `ctx.events` view (item 3; [`check_event_view`]).
    pub fn checking_event_view(mut self) -> SteppedProvider {
        self.view_checks = true;
        self
    }

    fn record(&self, event: impl AsRef<str>) {
        self.probe.record(format!("{}:{}", self.name, event.as_ref()));
    }

    /// The declared clocks of `stream`; an error when it declared none.
    fn handles_of(&self, stream: &str) -> Result<Vec<&SampleClockHandle>, ModuleError> {
        let stream_id = ResourceId::parse(stream).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
        let handles: Vec<_> = self.handles.iter().filter(|h| h.stream() == Some(&stream_id)).collect();
        if handles.is_empty() {
            return Err(ModuleError::rejected(format!("test: no declared clock for {stream}")));
        }
        Ok(handles)
    }

    fn schedule_noop(&self, ticks: i64) -> Result<(), ModuleError> {
        let time = self.time.as_ref().ok_or_else(|| ModuleError::rejected("test: no time handle"))?;
        time.schedule(TimePoint::new(time.primary_root(), ticks), Box::new(|_| {})).map(|_| ()).map_err(|e| ModuleError::rejected(format!("test: {e}")))
    }

    fn publish(&self, until: TimePoint) -> Result<(), ModuleError> {
        let clocks = self.clocks.as_ref().ok_or_else(|| ModuleError::rejected("test: no clock registry"))?;
        let primary = self.time.as_ref().ok_or_else(|| ModuleError::rejected("test: no time handle"))?.primary_root();
        let domain = self.handles.first().filter(|handle| clocks.is_registered(handle.id())).map(|handle| handle.id()).unwrap_or(primary);
        let u = until.ticks_in(primary).expect("a primary-root instant");
        let sample = block(header(TimePoint::new(domain, u), 10, 1));
        for link in &self.outs {
            let _ = link.publish(sample.clone());
        }
        self.record(format!("published:{u}"));
        Ok(())
    }

    fn drain_actions(&self, until: TimePoint) -> bool {
        let mut pending = Vec::new();
        if let Some(actions) = &self.actions {
            let held = self.held.lock().unwrap_or_else(|e| e.into_inner()).take();
            let mut next = held.or_else(|| actions.recv());
            while let Some(received) = next.take() {
                if let Action::UpdateParameter { value, .. } = &received.action {
                    if self.holds.as_ref().is_some_and(|(held, gate)| held == value && !*gate.0.lock().unwrap_or_else(|e| e.into_inner())) {
                        *self.held.lock().unwrap_or_else(|e| e.into_inner()) = Some(received);
                        break;
                    }
                    if self.refuses.contains(value) {
                        let answer =
                            Emission { suffix: None, kind: "test.custom".to_owned(), severity: Severity::Info, time: None, payload: serde_json::json!({ "action": received.id.0 }), hot: false };
                        let event = self.emission_event(&answer, until).expect("test: a refusal's source is a node of the instance");
                        self.events.as_ref().expect("prepared").emit_refusal(received.id, event).expect("test: a refusal is emitted");
                    }
                }
                if let (Some((popped, gate)), Some(_)) = (&self.hold_pop, &received.waveform) {
                    let _ = popped.lock().unwrap_or_else(|e| e.into_inner()).send(());
                    start_window::wait(gate);
                }
                pending.push(received);
                next = actions.recv();
            }
        }
        let progressed = !pending.is_empty();
        for Dispatched { id, action, node, untimed, waveform: carried, .. } in pending {
            // A Provider's resolved node, else the authored target (KC-23).
            let target = match (&node, action.target()) {
                (Some(node), _) => node.path().to_owned(),
                (None, Some(target)) => target.to_string(),
                (None, None) => "-".to_owned(),
            };
            let variant = match &action {
                Action::TxBurst { .. } => "TxBurst",
                Action::SetTimer { .. } => "SetTimer",
                Action::UpdateParameter { .. } => "UpdateParameter",
                Action::Command { .. } => "Command",
                Action::Emit { .. } => "Emit",
                Action::Stop { .. } => "Stop",
                Action::Abort { .. } => "Abort",
            };
            self.record(format!("action:{variant}:{target}@{}", until.ticks_in(until.domain()).unwrap()));
            // `id:<name>:<n>:...`, outside the `<name>:` lines exact sequences read.
            if !matches!(&action, Action::UpdateParameter { .. }) {
                self.probe.record(format!("id:{}:{}:{variant}", self.name, id.0));
            }
            // The waveform the Kernel handed over, by its reference id (RS-44a).
            if let Action::TxBurst { waveform: WaveformRef::Input { artifact }, .. } = &action {
                self.probe.record(format!("waveform:{}:{}", self.name, artifact.id));
                let channels = artifact.channels.map_or_else(|| "none".to_owned(), |n| n.to_string());
                let contract = artifact.contract.as_ref().map_or("none", |c| c.as_str());
                self.probe.record(format!("stated:{}:{channels}:{contract}", self.name));
            }
            match action {
                Action::UpdateParameter { key, value, .. } => {
                    let value = serde_json::to_string(&value).unwrap_or_else(|_| "null".to_owned());
                    self.record(format!("update:{key}={value}"));
                    self.probe.record(format!("id:{}:{}:update:{key}={value}", self.name, id.0));
                }
                Action::TxBurst { at, waveform, requested_at, .. } => {
                    let t = at.time_point;
                    self.record(format!("burst_at:{}", t.ticks_in(t.domain()).unwrap()));
                    self.record(format!("burst_untimed:{untimed}"));
                    // `burst_domain:<name>:<domain>`, outside the `<name>:` lines exact sequences read (as `id:` and `waveform:` are).
                    self.probe.record(format!("burst_domain:{}:{}", self.name, t.domain()));
                    self.record(format!("burst_requested:{}", requested_at.is_some()));
                    let found = self.inputs.as_ref().and_then(|inputs| waveform.bytes(carried.as_ref(), &**inputs)).map_or_else(|| "missing".to_owned(), |bytes| bytes.len().to_string());
                    self.record(format!("burst_input:{found}"));
                    // RS-44b: what the Kernel wrote into a generated waveform's reference, and the first bytes the Provider received.
                    if let (WaveformRef::Generated { size_bytes, hash }, Some(carried)) = (&waveform, &carried) {
                        let head: String = carried.bytes().iter().take(8).map(|b| format!("{b:02x}")).collect();
                        self.probe.record(format!("{}:burst_generated:{size_bytes}:{}:{head}", self.name, hash.as_ref().map_or("none", |hash| hash.as_str())));
                    }
                }
                _ => {}
            }
            for (kind, severity) in &self.answers {
                let answer =
                    Emission { suffix: self.answer_suffix.clone(), kind: kind.as_str().to_owned(), severity: *severity, time: None, payload: serde_json::json!({ "action": id.0 }), hot: false };
                let event = self.emission_event(&answer, until).expect("test: an answer's source is a node of the instance");
                self.events.as_ref().expect("prepared").emit_answer(self.answer_as.unwrap_or(id), event).expect("test: an answer is emitted");
            }
        }
        progressed
    }
}

impl Provider for SteppedProvider {
    fn instance(&self) -> &ProviderInstance {
        self.inner.instance()
    }

    fn coerce(&self, request: &ezsdr_kernel::module_api::Requested) -> Result<CoerceReport, ModuleError> {
        self.inner.coerce(request)
    }

    fn prepare(&mut self, f: &Fragment, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        self.record(format!("prepare:{}", f.id));
        if let Some(cause) = self.prepare_abort.take() {
            ctx.actions_out.submit(Action::Abort { cause: StopCause::Abort { message: cause } }).map_err(|violations| ModuleError::rejected(format!("test: Abort refused: {violations:?}")))?;
        }
        self.time = Some(ctx.time.clone());
        self.clocks = Some(ctx.clocks.clone());
        self.events = Some(ctx.events.clone());
        if let Some(slot) = &self.exposed {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((ctx.events.clone(), ctx.source.clone()));
        }
        // `source:<name>:<source>`, outside the `<name>:` lines exact sequences read.
        self.probe.record(format!("source:{}:{}", self.name, ctx.source));
        self.source = Some(ctx.source.clone());
        if self.view_checks {
            check_event_view(&self.probe, &self.name, &ctx);
        }
        self.actions = Some(ctx.actions.clone());
        self.inputs = Some(ctx.inputs.clone());
        if let Some(fidelity) = self.settle_fidelity {
            self.inner.set_fidelity(fidelity);
        }
        self.outs.clear();
        self.handles.clear();
        for attached in &ctx.links {
            let (direction, link) = match &attached.endpoint {
                Endpoint::StreamIn(_) => ("in", None),
                Endpoint::StreamOut(link) => ("out", Some(link.clone())),
                _ => unreachable!("only stream ends exist"),
            };
            if let Some(link) = link {
                self.outs.push(link);
            }
            self.record(format!("links:{}.{}:{direction}", attached.component, attached.port));
        }
        for (stream, num, den) in &self.declare {
            let stream_id = ResourceId::parse(stream).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
            let root = self.declare_roots.get(stream).copied().unwrap_or_else(|| ctx.time.primary_root());
            let ratio = Rational::new(*num, *den).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
            let handle = ctx.clocks.declare_sample_clock(stream_id, root, ratio).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
            self.handles.push(handle);
        }
        self.inner.prepare(f, ctx)
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        self.record("arm");
        self.inner.fail_if(FailAt::Arm)?;
        let Some(time) = &self.time else {
            return Err(ModuleError::rejected("test: no time handle"));
        };
        let Some(clocks) = &self.clocks else {
            return Err(ModuleError::rejected("test: no clock registry"));
        };
        let origin = time.now(time.primary_root()).and_then(|t| t.ticks_in(time.primary_root())).map_err(|e| ModuleError::rejected(format!("test: {e}")))? + self.arm_origin_after;
        let plain = self.register_at_arm.iter().map(|stream| (stream, None));
        let estimated = self.register_estimated_at_arm.iter().map(|(stream, estimate)| (stream, Some(*estimate)));
        for (stream, estimate) in plain.chain(estimated) {
            let handles = self.handles_of(stream)?;
            for handle in handles {
                match estimate {
                    None => clocks.register_sample_clock(handle, origin),
                    Some(estimate) => clocks.register_estimated_sample_clock(handle, origin, estimate),
                }
                .map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
            }
        }
        Ok(())
    }

    fn start(&mut self, at: Option<TimePoint>) -> Result<(), ModuleError> {
        self.record(format!("start:{}", at.map(|t| t.ticks_in(t.domain()).unwrap().to_string()).unwrap_or_else(|| "none".to_owned())));
        self.inner.fail_if(FailAt::Start)?;
        if let (Some(t0), Some(clocks), Some(time)) = (at, &self.clocks, &self.time) {
            let t0 = t0.ticks_in(time.primary_root()).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
            for (stream, delta, estimate) in &self.register_at_start {
                for handle in self.handles_of(stream)? {
                    match estimate {
                        None => clocks.register_sample_clock(handle, t0 + delta),
                        Some(estimate) => clocks.register_estimated_sample_clock(handle, t0 + delta, *estimate),
                    }
                    .map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
                }
            }
        }
        for ticks in self.wakeups.clone() {
            self.schedule_noop(ticks)?;
        }
        if let Some(interval) = self.publish_every {
            let time = self.time.as_ref().ok_or_else(|| ModuleError::rejected("test: no time handle"))?;
            let now = time.now(time.primary_root()).and_then(|t| t.ticks_in(time.primary_root())).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
            let next = now.checked_add(interval).ok_or_else(|| ModuleError::rejected("test: publish time overflow"))?;
            self.next_publish = Some(next);
            self.schedule_noop(next)?;
        }
        Ok(())
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        let primary = self.time.as_ref().map(|time| time.primary_root());
        let u = primary.and_then(|p| until.ticks_in(p).ok()).expect("a primary-root step");
        self.record(format!("step:{u}"));
        if self.block_step_at == Some(u) {
            if let Some(gate) = &self.step_gate {
                let (released, changed) = &**gate;
                let mut released = released.lock().unwrap_or_else(|e| e.into_inner());
                while !*released {
                    released = changed.wait(released).unwrap_or_else(|e| e.into_inner());
                }
            }
            self.block_step_at = None;
            self.record(format!("released_step:{u}"));
            if let Some((kind, severity, n)) = self.after_release.take() {
                let sink = self.events.as_ref().ok_or_else(|| ModuleError::rejected("test: no event sink"))?;
                for i in 0..n {
                    let event = self.emission_event(&Emission::new(kind.as_str(), severity).with_payload(serde_json::json!({ "late": i })), until)?;
                    sink.emit_control(event).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
                }
            }
        }
        let now = self
            .time
            .as_ref()
            .ok_or_else(|| ModuleError::rejected("test: no time handle"))?
            .now(self.time.as_ref().expect("checked above").primary_root())
            .map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
        self.record(format!("now:{}", now.ticks_in(primary.expect("checked above")).unwrap()));
        if self.lost_reported {
            return Ok(StepOutcome { progressed: false });
        }
        // Before the Actions are taken, so an answer queues after what a test fills its row with.
        while self.batches.first().is_some_and(|(at, _)| u >= *at) {
            let (_, batch) = self.batches.remove(0);
            let sink = self.events.as_ref().ok_or_else(|| ModuleError::rejected("test: no event sink"))?;
            for emission in &batch {
                let event = self.emission_event(emission, until)?;
                let sent = if emission.hot { sink.resolve(&event.source, &event.kind).and_then(|handle| sink.emit(handle, event.time, event.severity, &[])) } else { sink.emit_control(event) };
                sent.map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
            }
            self.record("emitted_sequence");
        }
        let mut progressed = self.drain_actions(until);
        if self.panic_in_step {
            panic!("test: panic in step");
        }
        if !self.lost_reported && self.device_lost_at.is_some_and(|t| u >= t) {
            self.lost_reported = true;
            return Err(ModuleError { kind: ModuleErrorKind::DeviceLost, message: "test: device lost".to_owned(), detail: serde_json::Value::Null });
        }
        if self.step_error_at.is_some_and(|t| u >= t) {
            self.step_error_at = None;
            return Err(ModuleError::rejected("test: step error"));
        }
        if !self.emitted {
            if let Some((kind, severity, at)) = &self.emit {
                if u >= *at {
                    let source = self.source.clone().expect("prepared");
                    let source = match &self.emit_node {
                        None => source,
                        Some(suffix) => match source {
                            EventSource::Node { node } => EventSource::Node { node: node.child(suffix).map_err(|error| ModuleError::rejected(format!("test: {error}")))? },
                            other => panic!("test: a node suffix needs a node root: {other}"),
                        },
                    };
                    let event = Event { source, time: self.emit_domain.map_or(until, |domain| TimePoint::new(domain, *at)), severity: *severity, kind: kind.clone(), payload: serde_json::json!({}) };
                    let sink = self.events.as_ref().ok_or_else(|| ModuleError::rejected("test: no event sink"))?;
                    if let Some(n) = self.flood {
                        let noise = sink.resolve(&event.source, &EventKind::parse("test.custom").expect("a valid kind")).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
                        for _ in 0..n {
                            sink.emit(noise, until, Severity::Info, &[]).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
                        }
                        let handle = sink.resolve(&event.source, &event.kind).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
                        sink.emit(handle, until, event.severity, &[]).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
                    } else {
                        sink.emit_control(event).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
                    }
                    self.emitted = true;
                }
            }
        }
        if self.stopped_at.is_none() && self.next_publish == Some(u) {
            self.publish(until)?;
            progressed = true;
            if let Some(interval) = self.publish_every {
                let next = u.checked_add(interval).ok_or_else(|| ModuleError::rejected("test: publish time overflow"))?;
                self.next_publish = Some(next);
                self.schedule_noop(next)?;
            }
        }
        if self.stopped_at.is_some() && self.tail_blocks > 0 && self.next_tail == Some(u) {
            self.publish(until)?;
            progressed = true;
            self.tail_blocks -= 1;
            if self.tail_blocks > 0 {
                let next = u.checked_add(10).ok_or_else(|| ModuleError::rejected("test: tail time overflow"))?;
                self.next_tail = Some(next);
                self.schedule_noop(next)?;
            } else {
                self.next_tail = None;
            }
        }
        if self.reschedule_forever {
            self.schedule_noop(u)?;
        }
        Ok(StepOutcome { progressed })
    }

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.record(format!("stop:{mode:?}"));
        if self.wedge_in_stop {
            loop {
                std::thread::park();
            }
        }
        self.inner.fail_if(FailAt::Stop)?;
        let time = self.time.as_ref().ok_or_else(|| ModuleError::rejected("test: no time handle"))?;
        self.stopped_at = Some(time.now(time.primary_root()).and_then(|t| t.ticks_in(time.primary_root())).map_err(|e| ModuleError::rejected(format!("test: {e}")))?);
        self.next_publish = None;
        if let Some((kind, severity)) = self.stop_emit.take() {
            let event =
                Event { source: self.source.clone().expect("prepared"), time: TimePoint::new(time.primary_root(), self.stopped_at.expect("just set")), severity, kind, payload: serde_json::json!({}) };
            self.events.as_ref().ok_or_else(|| ModuleError::rejected("test: no event sink"))?.emit_control(event).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
        }
        for (answer, emission) in std::mem::take(&mut self.stop_sequence) {
            let event = self.emission_event(&emission, TimePoint::new(time.primary_root(), self.stopped_at.expect("just set")))?;
            let sink = self.events.as_ref().ok_or_else(|| ModuleError::rejected("test: no event sink"))?;
            match answer {
                Some(id) => sink.emit_answer(id, event),
                None => sink.emit_control(event),
            }
            .map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
        }
        if mode == StopMode::Orderly && self.tail_blocks > 0 {
            let next = self.stopped_at.expect("just set").checked_add(10).ok_or_else(|| ModuleError::rejected("test: tail time overflow"))?;
            self.next_tail = Some(next);
            self.schedule_noop(next)?;
        }
        Ok(())
    }

    fn cleanup(&mut self) {
        self.record("cleanup");
        self.time = None;
        self.clocks = None;
        self.events = None;
        self.actions = None;
        self.outs.clear();
        self.handles.clear();
    }
}

/// `stop`'s artifacts when [`RecordingSink::returning_clock_spans`] sets them: each
/// names the `index`-th declared SampleClock of the Run's registry and carries that
/// artifact's spans (KC-42).
pub type ClockSpans = Vec<(usize, Vec<(i64, i64)>)>;

/// A Sink that records received blocks and returns declared artifact spans.
pub struct RecordingSink {
    pub name: String,
    pub descriptor: SinkDescriptor,
    pub probe: Probe,
    pub ins: Vec<Arc<dyn DataLink>>,
    pub received: Vec<ezsdr_kernel::stream::BlockHeader>,
    pub spans: Vec<(i64, i64)>,
    pub fail_stop: bool,
    pub primary: Option<ClockDomainId>,
    /// Records `<name>:step_on:<thread>` for every step (spec 19 §0).
    pub record_threads: bool,
    /// Every step reports `progressed` (KC-46's livelock test).
    pub always_progress: bool,
    /// The first step at or after this primary-root tick fails with this kind.
    pub fail_step: Option<(i64, ModuleErrorKind)>,
    /// The first step at or after this primary-root tick panics (#65).
    pub panic_step: Option<i64>,
    /// Never calls `recv()` (RS-16's discarded Sink Action).
    pub deaf: bool,
    /// Opt-in: `prepare` also checks what `ctx.events` does with this Sink's root
    /// (item 3; [`check_event_view`]).
    pub view_checks: bool,
    /// The artifacts `stop` returns when set, instead of `spans`: one per entry,
    /// each dated by the `index`-th declared SampleClock of the Run's registry and
    /// carrying one `ContinuityMap` per span (KC-42). A clock the registry never
    /// registered makes the span's conversion fail, as an artifact with no span
    /// does.
    pub clock_spans: Option<ClockSpans>,
    /// The artifacts `stop` returns when set (and `clock_spans` is not): one per entry, each with one `ContinuityMap` per `(declared index, first, end)`, in that clock's domain.
    pub clock_maps: Option<Vec<Vec<(usize, i64, i64)>>>,
    /// The registry `prepare` saw, for `clock_spans`' SampleClock lookup.
    pub clocks: Option<Arc<ezsdr_kernel::time::ClockRegistry>>,
    actions: Option<Arc<dyn ActionReceiver>>,
    /// Every step waits on this gate first, so a test holds the thread that steps the Sink (the data thread, device-paced) before its drain.
    pub step_gate: Option<Gate>,
    /// `stop` waits on this gate first, so a test holds its artifacts back past the cleanup deadline.
    pub stop_gate: Option<Gate>,
    /// Where `prepare` leaves this Sink's `ctx.events` and source, for a test to emit through.
    pub exposed: Option<SinkSlot>,
    /// Books wakes through `ctx.time` (#135).
    pub booker: Option<WakeBooker>,
}

impl RecordingSink {
    /// Creates a recorder for the standard cf32 contract.
    pub fn new(name: &str, probe: &Probe) -> RecordingSink {
        RecordingSink {
            name: name.to_owned(),
            descriptor: SinkDescriptor {
                module: mref("ezsdr.test.sink"),
                kind: ns("test.recorder"),
                memory_domains: vec![MemoryDomainId::local(0)],
                contracts: vec![ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("SC-4 id")],
                artifact_kinds: vec![ns("test.capture")],
            },
            probe: probe.clone(),
            ins: Vec::new(),
            received: Vec::new(),
            spans: Vec::new(),
            fail_stop: false,
            primary: None,
            record_threads: false,
            always_progress: false,
            fail_step: None,
            panic_step: None,
            deaf: false,
            view_checks: false,
            step_gate: None,
            stop_gate: None,
            exposed: None,
            clock_spans: None,
            clock_maps: None,
            clocks: None,
            actions: None,
            booker: None,
        }
    }

    /// Books wakes through `ctx.time` (#135, KC-46a).
    pub fn booking(mut self, booker: WakeBooker) -> RecordingSink {
        self.booker = Some(booker);
        self
    }

    /// Every step waits on `gate` first.
    pub fn blocking_steps_on(mut self, gate: Gate) -> RecordingSink {
        self.step_gate = Some(gate);
        self
    }

    /// Never calls `recv()`, so whatever is dispatched to it stays queued.
    pub fn deaf(mut self) -> RecordingSink {
        self.deaf = true;
        self
    }

    /// Also checks, in `prepare`, that the Kernel handed this Sink a root-bound
    /// `ctx.events` view (item 3; [`check_event_view`]).
    pub fn checking_event_view(mut self) -> RecordingSink {
        self.view_checks = true;
        self
    }

    /// Records the thread each step runs on (spec 19 §0).
    pub fn recording_threads(mut self) -> RecordingSink {
        self.record_threads = true;
        self
    }

    /// Makes every step report `progressed` (spec 19 §0).
    pub fn always_progressing(mut self) -> RecordingSink {
        self.always_progress = true;
        self
    }

    /// Fails the first step at or after `tick` with an error of `kind` (spec 19 §0).
    pub fn failing_step_at(mut self, tick: i64, kind: ModuleErrorKind) -> RecordingSink {
        self.fail_step = Some((tick, kind));
        self
    }

    /// Panics in the first step at or after `tick`, once (#65).
    pub fn panicking_step_at(mut self, tick: i64) -> RecordingSink {
        self.panic_step = Some(tick);
        self
    }

    /// Holds `stop` until `gate` opens.
    pub fn wedging_stop(mut self, gate: Gate) -> RecordingSink {
        self.stop_gate = Some(gate);
        self
    }

    /// Sets the primary-root continuity spans returned by `stop`.
    pub fn returning_spans(mut self, spans: &[(i64, i64)]) -> RecordingSink {
        self.spans = spans.to_vec();
        self
    }

    /// Sets the artifacts `stop` returns, each dated by the `index`-th declared
    /// SampleClock of the Run's registry and carrying one `ContinuityMap` per span
    /// (KC-42). An index with no clock, or one the registry has not registered, makes
    /// the span's conversion fail, as an artifact with no span does.
    pub fn returning_clock_spans(mut self, artifacts: &[(usize, &[(i64, i64)])]) -> RecordingSink {
        self.clock_spans = Some(artifacts.iter().map(|(clock, spans)| (*clock, spans.to_vec())).collect());
        self
    }

    /// Sets the artifacts `stop` returns: per artifact, its maps as `(index of the declared SampleClock, first, end)`; one artifact may span several clocks (KC-42, TM-13b).
    pub fn returning_clock_maps(mut self, artifacts: &[&[(usize, i64, i64)]]) -> RecordingSink {
        self.clock_maps = Some(artifacts.iter().map(|maps| maps.to_vec()).collect());
        self
    }

    /// Makes `stop` report a failure beside the artifacts it returns (MA-26).
    pub fn failing_stop(mut self) -> RecordingSink {
        self.fail_stop = true;
        self
    }

    fn record(&self, event: impl AsRef<str>) {
        self.probe.record(format!("{}:{}", self.name, event.as_ref()));
    }
}

impl Sink for RecordingSink {
    fn descriptor(&self) -> &SinkDescriptor {
        &self.descriptor
    }

    fn prepare(&mut self, f: &Fragment, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        self.record(format!("prepare:{}", f.id));
        self.primary = Some(ctx.time.primary_root());
        if let Some(booker) = &mut self.booker {
            booker.prepare(&ctx.time);
        }
        self.clocks = Some(ctx.clocks.clone());
        self.probe.record(format!("source:{}:{}", self.name, ctx.source));
        if let Some(slot) = &self.exposed {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((ctx.events.clone(), ctx.source.clone()));
        }
        if self.view_checks {
            check_event_view(&self.probe, &self.name, &ctx);
        }
        self.actions = (!self.deaf).then(|| ctx.actions.clone());
        self.ins.clear();
        for attached in &ctx.links {
            let (direction, link) = match &attached.endpoint {
                Endpoint::StreamIn(link) => ("in", Some(link.clone())),
                Endpoint::StreamOut(_) => ("out", None),
                _ => unreachable!("only stream ends exist"),
            };
            if let Some(link) = link {
                self.ins.push(link);
            }
            self.record(format!("links:{}.{}:{direction}", attached.component, attached.port));
        }
        Ok(PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() })
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        self.record("arm");
        Ok(())
    }

    fn start(&mut self) -> Result<(), ModuleError> {
        self.record("start");
        Ok(())
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        let u = self.primary.and_then(|p| until.ticks_in(p).ok()).expect("a primary-root step");
        self.record(format!("step:{u}"));
        if let Some(gate) = &self.step_gate {
            start_window::wait(gate);
        }
        if self.record_threads {
            let thread = std::thread::current();
            self.record(format!("step_on:{:?}:{}", thread.id(), thread.name().unwrap_or("-")));
        }
        if let Some((tick, kind)) = self.fail_step {
            if u >= tick {
                self.fail_step = None;
                return Err(ModuleError { kind, message: "test: sink step failed".to_owned(), detail: serde_json::Value::Null });
            }
        }
        if self.panic_step.is_some_and(|tick| u >= tick) {
            self.panic_step = None;
            panic!("test: panic in sink step");
        }
        let mut progressed = self.always_progress | record_actions(&self.probe, &self.name, &self.actions);
        let mut received_block = false;
        for link in &self.ins {
            while let Some((block, _)) = link.receive() {
                let header = block.header().clone();
                let t = header.first_sample_time;
                self.record(format!("block:{}", t.ticks_in(t.domain()).unwrap()));
                self.received.push(header);
                progressed = true;
                received_block = true;
            }
        }
        if let Some(booker) = &mut self.booker {
            booker.step(until, received_block);
        }
        Ok(StepOutcome { progressed })
    }

    fn stop(&mut self, mode: StopMode) -> StopOutcome {
        self.record(format!("stop:{mode:?}"));
        if let Some(gate) = &self.stop_gate {
            super::start_window::wait(gate);
        }
        let mut failure = None;
        if self.fail_stop {
            failure = Some(ModuleError::rejected("test: sink stop failed"));
        }
        let Some(primary) = self.primary else {
            return StopOutcome { artifacts: Vec::new(), failure: Some(ModuleError::rejected("test: no primary root")) };
        };
        // KC-42: one artifact per group, each with one `ContinuityMap` per span in
        // its own domain; a group with no span is an artifact with no map.
        let declared = self.clocks.as_ref().map(|clocks| clocks.declared_sample_clocks()).unwrap_or_default();
        let domain_of = |clock: usize| declared.get(clock).map_or(primary, |handle| handle.id());
        let groups: Vec<Vec<(ClockDomainId, i64, i64)>> = match (&self.clock_spans, &self.clock_maps) {
            (Some(groups), _) => groups.iter().map(|(clock, spans)| spans.iter().map(|(first, end)| (domain_of(*clock), *first, *end)).collect()).collect(),
            (None, Some(artifacts)) => artifacts.iter().map(|maps| maps.iter().map(|(clock, first, end)| (domain_of(*clock), *first, *end)).collect()).collect(),
            (None, None) if self.spans.is_empty() => vec![Vec::new()],
            (None, None) => self.spans.iter().map(|(first, end)| vec![(primary, *first, *end)]).collect(),
        };
        let artifacts = groups
            .into_iter()
            .enumerate()
            .map(|(index, maps)| {
                let artifact_id = format!("{}_{}", self.name, index);
                ArtifactRef {
                    id: id(&artifact_id),
                    kind: ns("test.capture"),
                    uri: format!("memory://{artifact_id}"),
                    hash: Some(ContentHash::of_bytes(artifact_id.as_bytes())),
                    size_bytes: 0,
                    partial: mode == StopMode::Abort,
                    marks: Vec::new(),
                    continuity: maps
                        .into_iter()
                        .map(|(domain, first, end)| ContinuityMap {
                            domain,
                            channels: 1,
                            valid: vec![vec![]],
                            gaps: vec![],
                            channel_gaps: vec![],
                            first: TimePoint::new(domain, first),
                            end: TimePoint::new(domain, end),
                        })
                        .collect(),
                    contract: None,
                }
            })
            .collect();
        StopOutcome { artifacts, failure }
    }

    fn cleanup(&mut self) {
        self.record("cleanup");
        self.ins.clear();
    }
}

/// When a consumer double books its wakes (#135, KC-46a).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BookOn {
    /// In its first step.
    FirstStep,
    /// In the first step that received a block (a tail block, in a drain).
    FirstBlock,
}

/// What a consumer double does with the `ctx.time` it was given: books wakes `deltas` primary-root ticks ahead of its step's `until` on its trigger, each with a callback that records
/// `<name>:wake_fired:<tick>`; may cancel the n-th booking at once; and, with `reentrant`, its first callback books one more wake and cancels the last booking from inside the callback (MA-29).
pub struct WakeBooker {
    name: String,
    probe: Probe,
    on: BookOn,
    deltas: Vec<i64>,
    cancel: Option<usize>,
    reentrant: bool,
    time: Option<Arc<dyn TimeAuthority>>,
    done: bool,
    handles: Arc<Mutex<Vec<ScheduleHandle>>>,
}

impl WakeBooker {
    /// A booker that books `deltas` on `on`.
    pub fn new(name: &str, probe: &Probe, on: BookOn, deltas: &[i64]) -> WakeBooker {
        WakeBooker { name: name.to_owned(), probe: probe.clone(), on, deltas: deltas.to_vec(), cancel: None, reentrant: false, time: None, done: false, handles: Arc::default() }
    }

    /// Cancels the `index`-th booking right after the last one.
    pub fn cancelling(mut self, index: usize) -> WakeBooker {
        self.cancel = Some(index);
        self
    }

    /// The first wake's callback books one more wake 5 ticks later and cancels the last booking, from inside the callback.
    pub fn reentrant(mut self) -> WakeBooker {
        self.reentrant = true;
        self
    }

    /// Keeps the Run's time handle (from `prepare`).
    pub fn prepare(&mut self, time: &Arc<dyn TimeAuthority>) {
        self.time = Some(time.clone());
    }

    /// The cell the booked handles go into, kept by a test before the double moves into the Run.
    pub fn handle_cell(&self) -> Arc<Mutex<Vec<ScheduleHandle>>> {
        self.handles.clone()
    }

    /// The handles booked so far.
    pub fn handles(&self) -> Vec<ScheduleHandle> {
        self.handles.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Called from `step`; books once, when the trigger holds.
    pub fn step(&mut self, until: TimePoint, received_block: bool) {
        let triggered = match self.on {
            BookOn::FirstStep => true,
            BookOn::FirstBlock => received_block,
        };
        if self.done || !triggered {
            return;
        }
        self.done = true;
        let time = self.time.clone().expect("prepared");
        let root = time.primary_root();
        let now = until.ticks_in(root).expect("a primary-root step");
        for (index, delta) in self.deltas.iter().enumerate() {
            let (name, probe, handles, inner_time) = (self.name.clone(), self.probe.clone(), self.handles.clone(), time.clone());
            let reentrant = self.reentrant && index == 0;
            let at = now + delta;
            let callback = move |_| {
                probe.record(format!("{name}:wake_fired:{at}"));
                if reentrant {
                    let again = inner_time.schedule(TimePoint::new(root, at + 5), Box::new(|_| {})).expect("a booking from inside a callback");
                    let last = *handles.lock().unwrap_or_else(|e| e.into_inner()).last().expect("booked");
                    inner_time.cancel(last);
                    probe.record(format!("{name}:rebooked:{}", again.ticks));
                }
            };
            match time.schedule(TimePoint::new(root, at), Box::new(callback)) {
                Ok(handle) => {
                    self.handles.lock().unwrap_or_else(|e| e.into_inner()).push(handle);
                    self.probe.record(format!("{}:booked:{at}", self.name));
                }
                Err(error) => self.probe.record(format!("{}:book_err:{at}:{error}", self.name)),
            }
        }
        if let Some(index) = self.cancel {
            let handle = self.handles()[index];
            let cancelled = time.cancel(handle);
            self.probe.record(format!("{}:cancelled:{index}:{cancelled}", self.name));
        }
    }
}

/// One submission of `ProbeExecutor::submitting_pushes`: a plain Action, or a burst with the bytes it generated (RS-44b).
pub enum Push {
    Plain(Action),
    Generated(Action, ezsdr_kernel::module_api::GeneratedWaveform),
}

/// An Executor that can submit one Action, or a script of pushes, through the supplied Run interface.
pub struct ProbeExecutor {
    pub name: String,
    pub descriptor: ExecutorDescriptor,
    pub probe: Probe,
    pub submit: Option<Action>,
    then: Option<Action>,
    pub out: Option<Arc<dyn ActionSubmitter>>,
    pub submitted: bool,
    submit_at: Option<i64>,
    /// `submitting_after`: the gate its step waits on before the submit.
    submit_gate: Option<Gate>,
    /// `submitting_from_worker`: the gate and Action its `start` spawns a thread for.
    worker: Option<(Gate, Action)>,
    /// `submitting_from_start`: the Action to submit from `start`, and the cell holding the start's probe.
    from_start: Option<(Action, ProbeSlot)>,
    /// `sharing_submitter`: where `prepare` stores the Run's ActionSubmitter.
    submitter_slot: Option<SubmitterSlot>,
    /// `submitting_pushes`: submitted in order, in the first step, each recorded as `<name>:push:ok:<id>` or `<name>:push:err:<check>`.
    pushes: Vec<Push>,
    /// The first step whose instant is at least this many ticks submits the pushes (0: the first step).
    push_from: i64,
    abort_in_stop: Option<String>,
    pub event: Option<(EventSource, EventKind, Severity)>,
    events: Option<Arc<dyn EventSink>>,
    actions: Option<Arc<dyn ActionReceiver>>,
    event_emitted: bool,
    coercion_counter_snapshot: Option<(Arc<AtomicU64>, Arc<AtomicU64>)>,
    /// Never calls `recv()` (RS-16's discarded Executor Action).
    deaf: bool,
    /// Opt-in: `prepare` also checks `ctx.events` and, for a second fragment, that this
    /// fragment's view and the previous one refuse each other's handle (item 3).
    view_checks: bool,
    /// The handle the previous fragment's view minted, for the cross-view check.
    prev_handle: Option<EventHandle>,
    /// The effective configuration and coercions its report carries (SB-6, SB-41).
    effective: BTreeMap<Key, Value>,
    coercions: Vec<Coercion>,
    /// Books wakes through `ctx.time` (#135).
    booker: Option<WakeBooker>,
}

impl ProbeExecutor {
    /// Creates a recorder with the same descriptor as the Phase 1 test Executor.
    pub fn new(name: &str, probe: &Probe) -> ProbeExecutor {
        ProbeExecutor {
            name: name.to_owned(),
            descriptor: TestExecutor::new(MemoryDomainId::local(0)).descriptor().clone(),
            probe: probe.clone(),
            submit: None,
            then: None,
            out: None,
            submitted: false,
            submit_at: None,
            submit_gate: None,
            worker: None,
            from_start: None,
            submitter_slot: None,
            pushes: Vec::new(),
            push_from: 0,
            abort_in_stop: None,
            event: None,
            events: None,
            actions: None,
            event_emitted: false,
            coercion_counter_snapshot: None,
            deaf: false,
            view_checks: false,
            prev_handle: None,
            effective: BTreeMap::new(),
            coercions: Vec::new(),
            booker: None,
        }
    }

    /// Books wakes through `ctx.time` (#135, KC-46a).
    pub fn booking(mut self, booker: WakeBooker) -> ProbeExecutor {
        self.booker = Some(booker);
        self
    }

    /// Adds a value to the effective configuration its report carries (SB-6, SB-41).
    pub fn with_effective(mut self, key_name: &str, value: Value) -> ProbeExecutor {
        self.effective.insert(Key::parse(key_name).expect("a well-formed Key literal"), value);
        self
    }

    /// Adds a coercion to its report, so a wrong-kind `applied` reaches `prepare` (SB-6).
    pub fn with_coercion(mut self, key_name: &str, requested: Value, applied: Value) -> ProbeExecutor {
        self.coercions.push(Coercion { key: Key::parse(key_name).expect("a well-formed Key literal"), requested, applied, reason: "test: reported at prepare".to_owned() });
        self
    }

    /// Never calls `recv()`, so whatever is dispatched to it stays queued.
    pub fn deaf(mut self) -> ProbeExecutor {
        self.deaf = true;
        self
    }

    /// Also checks, in `prepare`, that the Kernel handed this Executor a root-bound
    /// `ctx.events` view, and that two fragments' views refuse each other's handle
    /// (item 3; [`check_event_view`]).
    pub fn checking_event_views(mut self) -> ProbeExecutor {
        self.view_checks = true;
        self
    }

    /// Submits the Action on its first step.
    pub fn submitting(mut self, action: Action) -> ProbeExecutor {
        self.submit = Some(action);
        self.submit_at = None;
        self
    }

    /// Submits a second Action right after the first, in the same step.
    pub fn then_submitting(mut self, action: Action) -> ProbeExecutor {
        self.then = Some(action);
        self
    }

    /// Captures a Provider's coercion count immediately before this Executor submits.
    pub fn snapshot_coercions_before_submit(mut self, counter: Arc<AtomicU64>, snapshot: Arc<AtomicU64>) -> ProbeExecutor {
        self.coercion_counter_snapshot = Some((counter, snapshot));
        self
    }

    /// Submits the Action on the first step at or after `tick`.
    pub fn submitting_at(mut self, tick: i64, action: Action) -> ProbeExecutor {
        self.submit = Some(action);
        self.submit_at = Some(tick);
        self
    }

    /// Like [`submitting`](Self::submitting), but its step waits on `gate` before the submit.
    pub fn submitting_after(mut self, gate: Gate, action: Action) -> ProbeExecutor {
        self.submit = Some(action);
        self.submit_at = None;
        self.submit_gate = Some(gate);
        self
    }

    /// Its `start` spawns a thread that waits on `gate`, then submits `action`.
    pub fn submitting_from_worker(mut self, gate: Gate, action: Action) -> ProbeExecutor {
        self.worker = Some((gate, action));
        self
    }

    /// Submits from `start` only when the start's probe says the admission lock is free.
    pub fn submitting_from_start(mut self, action: Action, slot: ProbeSlot) -> ProbeExecutor {
        self.from_start = Some((action, slot));
        self
    }

    /// Holds the event and the pushes back to the first step at or after tick 100, which no start takes.
    pub fn after_start(mut self) -> ProbeExecutor {
        self.push_from = 100;
        self
    }

    /// Submits these in order from the first step at or after tick 100 (so never during a start), on the thread that steps it, through `submit` or `submit_generated` (RS-44b, MA-14a).
    pub fn submitting_pushes(mut self, pushes: Vec<Push>) -> ProbeExecutor {
        self.pushes = pushes;
        self.push_from = 100;
        self
    }

    /// Lets the pushes (and the event) go in the first step, which the Run's start round takes at tick 0, before the Run has a handle (RS-44d).
    pub fn pushing_in_the_start_round(mut self) -> ProbeExecutor {
        self.push_from = 0;
        self
    }

    /// Stores the Run's ActionSubmitter in `slot` from `prepare`.
    pub fn sharing_submitter(mut self, slot: SubmitterSlot) -> ProbeExecutor {
        self.submitter_slot = Some(slot);
        self
    }

    /// Submits `Abort` from an orderly `stop`, escalating the cleanup (KC-32).
    pub fn aborting_in_orderly_stop(mut self, message: &str) -> ProbeExecutor {
        self.abort_in_stop = Some(message.to_owned());
        self
    }

    /// Emits once from a caller-selected source during its first step (KC-8).
    pub fn emitting_from(mut self, source: EventSource, kind: &str, severity: Severity) -> ProbeExecutor {
        self.event = Some((source, EventKind::parse(kind).expect("test event kind is valid"), severity));
        self
    }

    fn record(&self, event: impl AsRef<str>) {
        self.probe.record(format!("{}:{}", self.name, event.as_ref()));
    }
}

impl Executor for ProbeExecutor {
    fn descriptor(&self) -> &ExecutorDescriptor {
        &self.descriptor
    }

    fn prepare(&mut self, island: &IslandDecl, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        let names = ctx.components.keys().map(ToString::to_string).collect::<Vec<_>>().join(",");
        self.record(format!("prepare:island_{}:{names}", island.id.local));
        if let Some(booker) = &mut self.booker {
            booker.prepare(&ctx.time);
        }
        self.out = Some(ctx.actions_out.clone());
        if let Some(slot) = &self.submitter_slot {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(ctx.actions_out.clone());
        }
        self.actions = Some(ctx.actions.clone());
        self.probe.record(format!("source:{}:{}", self.name, ctx.source));
        if self.view_checks {
            let handle = check_event_view(&self.probe, &self.name, &ctx);
            if let (Some(previous), Some(previous_handle)) = (self.events.as_ref(), self.prev_handle) {
                let at = TimePoint::new(ctx.time.primary_root(), 0);
                let own = previous.emit(previous_handle, at, Severity::Info, &[]).is_ok();
                let current_refuses_previous = ctx.events.emit(previous_handle, at, Severity::Info, &[]).is_err();
                let previous_refuses_current = handle.is_some_and(|current| previous.emit(current, at, Severity::Info, &[]).is_err());
                self.probe.record(format!("events_cross:{}:own={own}:previous_refuses_current={previous_refuses_current}:current_refuses_previous={current_refuses_previous}", self.name));
            }
            self.prev_handle = handle;
        }
        self.events = Some(ctx.events.clone());
        Ok(PrepareReport { effective: self.effective.clone(), coercions: self.coercions.clone(), warnings: Vec::new(), components: super::doubles::built(&ctx) })
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        self.record("arm");
        Ok(())
    }

    fn start(&mut self) -> Result<(), ModuleError> {
        self.record("start");
        if let Some((gate, action)) = self.worker.take() {
            let out = self.out.clone();
            let probe = self.probe.clone();
            let name = self.name.clone();
            std::thread::spawn(move || {
                start_window::wait(&gate);
                probe.record(format!("{name}:worker:begin"));
                let Some(out) = out else {
                    probe.record(format!("{name}:worker:err:test:no Action submitter"));
                    return;
                };
                match out.submit(action) {
                    Ok(id) => probe.record(format!("{name}:worker:ok:{}", id.0)),
                    Err(violations) => match violations.first() {
                        Some(first) => probe.record(format!("{name}:worker:err:{}:{}", first.check, first.reason)),
                        None => probe.record(format!("{name}:worker:err:unknown:no violation detail")),
                    },
                }
            });
        }
        if let Some((action, slot)) = self.from_start.take() {
            let reading = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().and_then(|probe| probe.read());
            match reading {
                Some(reading) => {
                    self.record(format!("start:held={}", reading.admission_held));
                    if !reading.admission_held {
                        let out = self.out.as_ref().ok_or_else(|| ModuleError::rejected("test: no Action submitter"))?;
                        match out.submit(action) {
                            Ok(id) => self.record(format!("start:ok:{}", id.0)),
                            Err(violations) => match violations.first() {
                                Some(first) => self.record(format!("start:err:{}:{}", first.check, first.reason)),
                                None => self.record("start:err:unknown:no violation detail"),
                            },
                        }
                    }
                }
                None => self.record("start:held=unknown"),
            }
        }
        Ok(())
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        // The probe records the instant it was handed, in that instant's own domain.
        let u = until.ticks_in(until.domain()).unwrap();
        self.record(format!("step:{u}"));
        if !self.event_emitted && u >= self.push_from {
            if let Some((source, kind, severity)) = &self.event {
                self.events
                    .as_ref()
                    .ok_or_else(|| ModuleError::rejected("test: no event sink"))?
                    .emit_control(Event { source: source.clone(), time: until, severity: *severity, kind: kind.clone(), payload: serde_json::json!({}) })
                    .map_err(|error| ModuleError::rejected(format!("test: {error}")))?;
                self.event_emitted = true;
            }
        }
        let pushed = !self.pushes.is_empty() && u >= self.push_from;
        for push in if pushed { std::mem::take(&mut self.pushes) } else { Vec::new() } {
            let out = self.out.as_ref().ok_or_else(|| ModuleError::rejected("test: no Action submitter"))?;
            let result = match push {
                Push::Plain(action) => out.submit(action),
                Push::Generated(action, waveform) => out.submit_generated(action, waveform),
            };
            match result {
                Ok(id) => self.record(format!("push:ok:{}", id.0)),
                Err(violations) => self.record(format!("push:err:{}", violations.first().map_or("none".to_owned(), |first| first.check.to_string()))),
            }
        }
        let due = !self.submitted && self.submit.is_some() && self.submit_at.is_none_or(|tick| u >= tick);
        if due {
            let action = self.submit.take().expect("checked above");
            let out = self.out.as_ref().ok_or_else(|| ModuleError::rejected("test: no Action submitter"))?;
            if let Some(gate) = &self.submit_gate {
                start_window::wait(gate);
            }
            if let Some((counter, snapshot)) = &self.coercion_counter_snapshot {
                snapshot.store(counter.load(Ordering::SeqCst), Ordering::SeqCst);
            }
            for action in std::iter::once(action).chain(self.then.take()) {
                match out.submit(action) {
                    Ok(id) => self.record(format!("submit:ok:{}", id.0)),
                    Err(violations) => {
                        if let Some(first) = violations.first() {
                            self.record(format!("submit:err:{}:{}", first.check, first.reason));
                        } else {
                            self.record("submit:err:unknown:no violation detail");
                        }
                    }
                }
            }
            self.submitted = true;
        }
        let received = !self.deaf && record_actions(&self.probe, &self.name, &self.actions);
        if let Some(booker) = &mut self.booker {
            booker.step(until, false);
        }
        Ok(StepOutcome { progressed: due || received || pushed })
    }

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.record(format!("stop:{mode:?}"));
        if mode == StopMode::Orderly {
            if let (Some(message), Some(out)) = (self.abort_in_stop.take(), &self.out) {
                let _ = out.submit(Action::Abort { cause: StopCause::Abort { message } });
            }
        }
        Ok(())
    }

    fn cleanup(&mut self) {
        self.record("cleanup");
        self.out = None;
    }
}

/// Records `<name>:action:<target>` for every Action a Sink or Executor received, by
/// its authored target (KC-23 hands those no node).
fn record_actions(probe: &Probe, name: &str, actions: &Option<Arc<dyn ActionReceiver>>) -> bool {
    let mut received = false;
    while let Some(Dispatched { action, .. }) = actions.as_ref().and_then(|actions| actions.recv()) {
        let target = action.target().map_or_else(|| "-".to_owned(), ToString::to_string);
        probe.record(format!("{name}:action:{target}"));
        received = true;
    }
    received
}

/// A Link Module backed by the Phase 1 in-memory DataLink.
pub struct TestLinkModule {
    pub descriptor: LinkDescriptor,
    pub probe: Probe,
    pub panic_descriptor: bool,
    pub panic_drops: bool,
    /// Every created link's `policy()` panics (KC-8, KC-30).
    pub panic_policy: bool,
    pub seed_drop: bool,
    /// Narrow `seed_drop` to the link whose consumer is this component (SC-20).
    pub seed_drop_into: Option<Ident>,
    /// Log every `drops()` call with the locks its thread holds (KC-24a).
    pub drops_log: Option<start_window::ClockLog>,
    /// The `n`th created link's `drops()` records `link:drops:entered:<n>`, waits on the gate, then records `link:drops:returned:<n>` (RS-8a, KC-44).
    pub wedge_drops: Option<(usize, Gate)>,
    created: AtomicUsize,
}

impl TestLinkModule {
    /// Uses the fixture descriptor.
    pub fn new(probe: &Probe) -> TestLinkModule {
        TestLinkModule {
            descriptor: test_link_descriptor(),
            probe: probe.clone(),
            panic_descriptor: false,
            panic_drops: false,
            panic_policy: false,
            seed_drop: false,
            seed_drop_into: None,
            drops_log: None,
            wedge_drops: None,
            created: AtomicUsize::new(0),
        }
    }

    /// Replaces the descriptor, for refusal tests.
    pub fn with_descriptor(mut self, descriptor: LinkDescriptor) -> TestLinkModule {
        self.descriptor = descriptor;
        self
    }

    /// Panics when the coordinator reads the descriptor (KC-30).
    pub fn panicking_descriptor(mut self) -> TestLinkModule {
        self.panic_descriptor = true;
        self
    }

    /// Returns a DataLink whose `drops()` panics during cleanup (KA-18).
    pub fn panicking_drops(mut self) -> TestLinkModule {
        self.panic_drops = true;
        self
    }

    /// Returns DataLinks whose `policy()` panics: the Kernel's registration must read the
    /// validated declaration, not the Link (KC-8, KC-30).
    pub fn panicking_policy(mut self) -> TestLinkModule {
        self.panic_policy = true;
        self
    }

    /// Logs each `drops()` call into `log` with the locks held (KC-24a).
    pub fn logging_drops(mut self, log: &start_window::ClockLog) -> TestLinkModule {
        self.drops_log = Some(log.clone());
        self
    }

    /// Wedges the `drops()` of the `index`th created link on `gate`, and logs every `drops()` into `log`.
    pub fn wedging_drops_of(mut self, index: usize, gate: &Gate, log: &start_window::ClockLog) -> TestLinkModule {
        self.wedge_drops = Some((index, gate.clone()));
        self.logging_drops(log)
    }

    /// Seeds one DropOldest eviction so the coordinator's Manifest path is exercised (KA-18).
    pub fn seeding_one_drop(mut self) -> TestLinkModule {
        self.seed_drop = true;
        self
    }

    /// Seeds that eviction for the link whose consumer is `component` only, leaving the
    /// Run's other links at zero drops (SC-20).
    pub fn seeding_one_drop_into(mut self, component: &str) -> TestLinkModule {
        self.seed_drop = true;
        self.seed_drop_into = Some(Ident::parse(component).expect("a valid component name"));
        self
    }
}

impl Link for TestLinkModule {
    fn descriptor(&self) -> &LinkDescriptor {
        if self.panic_descriptor {
            panic!("test: panic in Link descriptor");
        }
        &self.descriptor
    }

    fn create(&self, decl: &DataLinkDecl) -> Result<Arc<dyn DataLink>, ModuleError> {
        self.probe.record(format!("link:create:{}.{}->{}.{}", decl.from.component, decl.from.port, decl.to.component, decl.to.port));
        let link = MemLink::new(decl.policy, decl.capacity);
        if self.seed_drop && self.seed_drop_into.as_ref().is_none_or(|only| *only == decl.to.component) {
            let root = ClockDomainId::local(0);
            assert_eq!(link.publish(block(header(TimePoint::new(root, 0), 10, 1))), PublishOutcome::Accepted);
            assert_eq!(link.publish(block(header(TimePoint::new(root, 10), 10, 1))), PublishOutcome::DroppedOldest);
        }
        let index = self.created.fetch_add(1, Ordering::SeqCst);
        let link: Arc<dyn DataLink> = if self.panic_drops { Arc::new(PanickingDropsLink(link)) } else { Arc::new(link) };
        let link: Arc<dyn DataLink> = if self.panic_policy { Arc::new(PanickingPolicyLink { inner: link, probe: self.probe.clone() }) } else { link };
        match &self.drops_log {
            None => Ok(link),
            Some(log) => {
                let wedge = self.wedge_drops.as_ref().filter(|(wedged, _)| *wedged == index).map(|(_, gate)| gate.clone());
                Ok(Arc::new(WatchedDrops { inner: link, log: log.clone(), probe: self.probe.clone(), index, wedge }))
            }
        }
    }
}

/// A DataLink that logs each `drops()` call at entry with the locks held, and may wait on a gate inside it.
struct WatchedDrops {
    inner: Arc<dyn DataLink>,
    log: start_window::ClockLog,
    probe: Probe,
    index: usize,
    wedge: Option<Gate>,
}

impl DataLink for WatchedDrops {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        self.inner.publish(block)
    }
    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        self.inner.receive()
    }
    fn drops(&self) -> u64 {
        self.log.push_call(start_window::Call { kind: start_window::CallKind::Drops, held: start_window::held(), thread: std::thread::current().id(), sample: None, handle: None, returned: None });
        if let Some(gate) = &self.wedge {
            self.probe.record(format!("link:drops:entered:{}", self.index));
            start_window::wait(gate);
            self.probe.record(format!("link:drops:returned:{}", self.index));
        }
        self.inner.drops()
    }
    fn take_drop_carry(&self) -> DropCarry {
        self.inner.take_drop_carry()
    }
    fn policy(&self) -> BackPressure {
        self.inner.policy()
    }
}

struct PanickingDropsLink(MemLink);

impl DataLink for PanickingDropsLink {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        self.0.publish(block)
    }
    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        self.0.receive()
    }
    fn drops(&self) -> u64 {
        panic!("test: panic in DataLink drops")
    }
    fn take_drop_carry(&self) -> DropCarry {
        self.0.take_drop_carry()
    }
    fn policy(&self) -> BackPressure {
        self.0.policy()
    }
}

/// A DataLink whose `policy()` panics, so a test can tell whether the Kernel asked the
/// Link instead of reading the validated declaration (KC-8, KC-30).
struct PanickingPolicyLink {
    inner: Arc<dyn DataLink>,
    probe: Probe,
}

impl DataLink for PanickingPolicyLink {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        self.inner.publish(block)
    }
    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        self.inner.receive()
    }
    fn drops(&self) -> u64 {
        self.inner.drops()
    }
    fn take_drop_carry(&self) -> DropCarry {
        self.inner.take_drop_carry()
    }
    fn policy(&self) -> BackPressure {
        self.probe.record("link:policy");
        panic!("test: panic in DataLink policy")
    }
}

/// The Phase 1 fixture Module registry shared by coordinator tests.
pub fn run_registry() -> ezsdr_kernel::module_api::ModuleRegistry {
    fixture_registry(test_vocabulary())
}

/// Registry with a valid ModuleId that is not a valid Manifest Namespace (KA-13).
pub fn run_registry_non_namespace_provider() -> ModuleRegistry {
    let mut registry = ModuleRegistry::new();
    registry.register_vocabulary(test_vocabulary()).expect("fresh fixture Vocabulary");
    let mut descriptor = test_provider_descriptor();
    descriptor.id = ModuleId::parse("TestProvider").expect("valid ModuleId");
    registry.register(descriptor, Factories { provider: true, authority: true, ..Factories::default() }).expect("register Provider and Authority");
    registry
}

/// Kernel and `test` Vocabulary event kinds for coordinator fixtures.
pub fn run_kinds() -> EventKindRegistry {
    let mut kinds = EventKindRegistry::with_kernel_kinds();
    for decl in test_vocabulary().event_kinds {
        kinds.register(Some(ns("test")), decl).expect("fixture event kind is unique");
    }
    kinds
}

/// The fixture `test.limits` check, optionally registered.
pub fn run_checks(with_limits: bool) -> AdmissionCheckRegistry {
    let mut checks = AdmissionCheckRegistry::new();
    if with_limits {
        checks.register(Arc::new(TestLimitsCheck::new()));
    }
    checks
}

/// The fixture registry with `test.grid` and `test.flag` classed as Cold, and a
/// `test.capture` key of the BlockBoundary class (RS-52).
pub fn run_registry_classed() -> ezsdr_kernel::module_api::ModuleRegistry {
    let mut vocabulary = test_vocabulary();
    for declaration in &mut vocabulary.keys {
        if matches!(declaration.key.as_str(), "test.grid" | "test.flag") {
            declaration.update_class = Some(UpdateClass::Cold);
        }
    }
    vocabulary.keys.push(ezsdr_kernel::spec::KeyDecl {
        key: ezsdr_kernel::spec::Key::parse("test.capture").expect("a valid key"),
        indexed: None,
        kind: ezsdr_kernel::spec::ValueKind::Bool,
        coercible: false,
        coercion_default: ezsdr_kernel::spec::CoercionPolicy::Reject,
        update_class: Some(UpdateClass::BlockBoundary),
    });
    fixture_registry(vocabulary)
}

fn fixture_registry(vocabulary: VocabularyDescriptor) -> ezsdr_kernel::module_api::ModuleRegistry {
    let mut registry = ezsdr_kernel::module_api::ModuleRegistry::new();
    registry.register_vocabulary(vocabulary).expect("fresh fixture vocabulary");
    registry.register(test_provider_descriptor(), Factories { provider: true, authority: true, ..Factories::default() }).expect("register fixture Provider and Authority");
    registry.register(test_sink_descriptor(), Factories { sink: true, ..Factories::default() }).expect("register fixture Sink");
    registry.register(test_executor_descriptor(), Factories { executor: true, ..Factories::default() }).expect("register fixture Executor");
    registry.register(test_link_module_descriptor(), Factories { link: true, ..Factories::default() }).expect("register fixture Link");
    registry.register_link_descriptor(test_link_descriptor()).expect("fixture Link descriptor");
    registry
}
