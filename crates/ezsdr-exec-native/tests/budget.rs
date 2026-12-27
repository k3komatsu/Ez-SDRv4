//! NX-10's run-time budget check (design/14-native-executor.md): the Executor driven directly in
//! the device-paced classes, with a manual `host.monotonic` that wholly follows the test, so a
//! boundary is exact and no verdict depends on elapsed wall time.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ezsdr_exec_native::{Component, ComponentContext, Implementation, NativeExecutor, Out, Params};
use ezsdr_kernel::binding::Violation;
use ezsdr_kernel::event::ActionId;
use ezsdr_kernel::event::{Action, EventCollector, EventHandle, EventKind, EventSink, EventSource, ProcessorDeadlineMissPayload, Severity, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, IslandId, MemoryDomainId};
use ezsdr_kernel::module_api::{
    ActionReceiver, ActionSubmitter, ComponentDescriptor, ComponentImpl, ComponentKind, ComponentPlacement, ComponentRequires, ComponentTiming, Dispatched, ExecutionClass, Executor, IslandDecl,
    ModuleError, ModuleErrorKind, Pacing, PrepareContext, StepOutcome,
};
use ezsdr_kernel::policy::Policy;
use ezsdr_kernel::run::RunError;
use ezsdr_kernel::spec::{Ident, Namespace};
use ezsdr_kernel::time::{ClockDomain, ClockRegistry, Duration, EpochRef, ManualTimeAuthority, Rational, RelativeBudget, ScheduleHandle, TimeAuthority, TimeError, TimePoint};

const ROOT: ClockDomainId = ClockDomainId::local(7);
const HOST: ClockDomainId = ClockDomainId::HOST_MONOTONIC;
const SLOW: &str = "test.slow";
/// A nonzero start, so that "the end instant" and "the elapsed time" are different numbers.
const SEED_NS: i64 = 5_000_000_000;
const B: i64 = 1_000_000;

fn id(name: &str) -> Ident {
    Ident::parse(name).unwrap()
}

fn miss_kind() -> EventKind {
    EventKind::parse(EventKind::PROCESSOR_DEADLINE_MISS).unwrap()
}

fn slow_hash() -> ContentHash {
    ContentHash::of_bytes(b"test.slow 1.0.0")
}

// ------------------------------------------------------------ the scripted component

/// One scripted `step`: how long it takes on the manual host clock, whether it pushes an Action,
/// whether it fails.
#[derive(Clone, Copy, Default)]
struct Step {
    takes_ns: i64,
    pushes: bool,
    fails: bool,
}

thread_local! {
    static STEPS: RefCell<BTreeMap<String, VecDeque<Step>>> = const { RefCell::new(BTreeMap::new()) };
    static CLOCK: RefCell<Option<Arc<ManualTimeAuthority>>> = const { RefCell::new(None) };
    /// How long each successive `on_timer` call takes on the manual host clock.
    static TIMER_TAKES: RefCell<VecDeque<i64>> = const { RefCell::new(VecDeque::new()) };
}

fn advance_host(ns: i64) {
    CLOCK.with(|c| {
        let clock = c.borrow();
        let clock = clock.as_ref().expect("the harness set the clock");
        let now = clock.now(HOST).unwrap().ticks_in(HOST).unwrap();
        clock.advance_to(TimePoint::new(HOST, now + ns)).unwrap();
    });
}

fn script(component: &str, takes: &[i64]) {
    STEPS.with(|s| s.borrow_mut().entry(component.to_owned()).or_default().extend(takes.iter().map(|&takes_ns| Step { takes_ns, ..Step::default() })));
}

fn script_step(component: &str, step: Step) {
    STEPS.with(|s| s.borrow_mut().entry(component.to_owned()).or_default().push_back(step));
}

#[derive(Default)]
struct Slow {
    id: String,
}

impl Component for Slow {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.id = ctx.descriptor.id.to_string();
        Ok(())
    }

    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let step = STEPS.with(|s| s.borrow_mut().get_mut(&self.id).and_then(VecDeque::pop_front)).unwrap_or_default();
        advance_host(step.takes_ns);
        if step.fails {
            return Err(ModuleError::rejected("test: the step fails"));
        }
        if step.pushes {
            out.push(Action::Stop { target: Some(Target::Resource { resource: id("radio"), path: "tx".to_owned() }) });
        }
        Ok(StepOutcome { progressed: step.pushes })
    }

    fn on_timer(&mut self, _token: u64, _at: TimePoint, _until: TimePoint, _params: &Params<'_>, _out: &mut Out) -> Result<(), ModuleError> {
        advance_host(TIMER_TAKES.with(|t| t.borrow_mut().pop_front()).unwrap_or(0));
        Ok(())
    }
}

fn slow() -> Implementation {
    Implementation { id: SLOW.to_owned(), hash: slow_hash(), make: || Box::new(Slow::default()) }
}

// ------------------------------------------------------------ the harness

/// The manual Authority, counting the `host.monotonic` reads the Executor makes (the component
/// advances the inner clock directly, so it is not counted).
struct Counting {
    inner: Arc<ManualTimeAuthority>,
    host_reads: AtomicUsize,
}

impl TimeAuthority for Counting {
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
        if domain == HOST {
            self.host_reads.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.now(domain)
    }
    fn wait_until(&self, t: TimePoint) -> Result<(), TimeError> {
        self.inner.wait_until(t)
    }
    fn schedule(&self, t: TimePoint, f: Box<dyn FnOnce(TimePoint) + Send>) -> Result<ScheduleHandle, TimeError> {
        self.inner.schedule(t, f)
    }
    fn cancel(&self, h: ScheduleHandle) -> bool {
        self.inner.cancel(h)
    }
}

/// The Actions the harness has queued for the Executor (none unless a test pushes one).
#[derive(Default)]
struct Pending(std::sync::Mutex<VecDeque<Action>>);

impl ActionReceiver for Pending {
    fn recv(&self) -> Option<Dispatched> {
        self.0.lock().unwrap().pop_front().map(|action| Dispatched::new(ActionId(1), action, None))
    }
}

/// Accepts every Action; the clock moves by `takes_ns` inside each `submit`.
struct Submitter {
    clock: Arc<ManualTimeAuthority>,
    takes_ns: i64,
}

impl ActionSubmitter for Submitter {
    fn submit(&self, _action: Action) -> Result<ActionId, Vec<Violation>> {
        let now = self.clock.now(HOST).unwrap().ticks_in(HOST).unwrap();
        self.clock.advance_to(TimePoint::new(HOST, now + self.takes_ns)).unwrap();
        Ok(ActionId(1))
    }
}

/// Counts the hot-path and the control-path emissions that go through it to `inner`.
struct CountingSink {
    inner: Arc<dyn EventSink>,
    hot: AtomicUsize,
    control: AtomicUsize,
}

impl EventSink for CountingSink {
    fn resolve(&self, source: &EventSource, kind: &EventKind) -> Result<EventHandle, RunError> {
        self.inner.resolve(source, kind)
    }
    fn emit(&self, handle: EventHandle, time: TimePoint, severity: Severity, payload: &[u8]) -> Result<(), RunError> {
        self.hot.fetch_add(1, Ordering::SeqCst);
        self.inner.emit(handle, time, severity, payload)
    }
    fn emit_control(&self, event: ezsdr_kernel::event::Event) -> Result<(), RunError> {
        self.control.fetch_add(1, Ordering::SeqCst);
        self.inner.emit_control(event)
    }
    fn emit_answer(&self, action: ActionId, event: ezsdr_kernel::event::Event) -> Result<(), RunError> {
        self.control.fetch_add(1, Ordering::SeqCst);
        self.inner.emit_answer(action, event)
    }

    fn emit_refusal(&self, action: ActionId, event: ezsdr_kernel::event::Event) -> Result<(), RunError> {
        self.inner.emit_refusal(action, event)
    }
}

/// Resolves a handle but refuses every hot-path emission, as a view that lost its collector would.
struct RefusingSink(Arc<dyn EventSink>);

impl EventSink for RefusingSink {
    fn resolve(&self, source: &EventSource, kind: &EventKind) -> Result<EventHandle, RunError> {
        self.0.resolve(source, kind)
    }
    fn emit(&self, _handle: EventHandle, _time: TimePoint, _severity: Severity, _payload: &[u8]) -> Result<(), RunError> {
        Err(RunError::ForeignEventHandle)
    }
    fn emit_control(&self, event: ezsdr_kernel::event::Event) -> Result<(), RunError> {
        self.0.emit_control(event)
    }
    fn emit_answer(&self, action: ActionId, event: ezsdr_kernel::event::Event) -> Result<(), RunError> {
        self.0.emit_answer(action, event)
    }

    fn emit_refusal(&self, action: ActionId, event: ezsdr_kernel::event::Event) -> Result<(), RunError> {
        self.0.emit_refusal(action, event)
    }
}

struct Harness {
    clocks: Arc<ClockRegistry>,
    manual: Arc<ManualTimeAuthority>,
    time: Arc<Counting>,
    events: Arc<EventCollector>,
    actions: Arc<Pending>,
}

impl Harness {
    /// `planned`: the `(Island's source island, component)` rows the Kernel would plan.
    fn new(planned: &[(u32, &str)]) -> Harness {
        STEPS.with(|s| s.borrow_mut().clear());
        TIMER_TAKES.with(|t| t.borrow_mut().clear());
        let clocks = Arc::new(ClockRegistry::new());
        clocks.register(ClockDomain::root(ROOT, Rational::new(1_000_000_000, 1).unwrap(), EpochRef::Arbitrary { set_by: "test".to_owned() })).unwrap();
        let manual = Arc::new(ManualTimeAuthority::new(clocks.clone(), ROOT, &[], Pacing::FreeRunning).unwrap());
        manual.advance_to(TimePoint::new(HOST, SEED_NS)).unwrap();
        CLOCK.with(|c| *c.borrow_mut() = Some(manual.clone()));
        let time = Arc::new(Counting { inner: manual.clone(), host_reads: AtomicUsize::new(0) });
        let pairs: Vec<_> = planned.iter().map(|(island, c)| (EventSource::Component { island: IslandId::local(*island), component: id(c) }, miss_kind())).collect();
        let events = Arc::new(EventCollector::new(&pairs, &[], 64, &Policy::default()));
        Harness { clocks, manual, time, events, actions: Arc::new(Pending::default()) }
    }

    /// A context for Island `island`, whose source is the Island `100 + island`, deliberately not
    /// its own id: an Executor uses the source it is given (KC-8). Its sink is that Island's view,
    /// which admits the components named in `components` only (RS-32).
    fn ctx(&self, island: u32, class: ExecutionClass, components: &[ComponentDescriptor]) -> PrepareContext {
        let source_island = IslandId::local(island + 100);
        let members: BTreeSet<Ident> = components.iter().map(|c| c.id.clone()).collect();
        let events = self.events.view_of_island(source_island, members);
        let mut ctx = PrepareContext::testing(
            EventSource::Island { island: source_island },
            self.time.clone(),
            self.clocks.clone(),
            events,
            self.actions.clone(),
            Arc::new(Submitter { clock: self.manual.clone(), takes_ns: 0 }),
        );
        ctx.class = class;
        ctx.components = components.iter().map(|c| (c.id.clone(), c.clone())).collect();
        ctx
    }

    fn host_reads(&self) -> usize {
        self.time.host_reads.load(Ordering::SeqCst)
    }

    fn host_ns(&self) -> i64 {
        self.manual.now(HOST).unwrap().ticks_in(HOST).unwrap()
    }

    /// The delivered misses: `(source, time, severity, payload)`.
    fn misses(&self) -> Vec<(EventSource, TimePoint, Severity, ProcessorDeadlineMissPayload)> {
        self.events
            .drain(TimePoint::new(ROOT, 0))
            .into_iter()
            .filter(|e| e.kind == miss_kind())
            .map(|e| (e.source, e.time, e.severity, ProcessorDeadlineMissPayload::from_payload(&e.payload).unwrap()))
            .collect()
    }

    /// The count of the `(Component{island, c}, MISS)` row, if planned.
    fn row(&self, island: u32, c: &str) -> Option<u64> {
        let source = EventSource::Component { island: IslandId::local(island), component: id(c) };
        self.events.counters().into_iter().find(|r| r.source == source && r.kind == miss_kind()).map(|r| r.count)
    }
}

fn component(name: &str, budget_ns: Option<i64>) -> ComponentDescriptor {
    ComponentDescriptor {
        id: id(name),
        kind: ComponentKind::Reactor,
        ports: Vec::new(),
        params: Vec::new(),
        timing: ComponentTiming { budget: budget_ns.map(|ns| RelativeBudget::new(Duration::new(HOST, ns)).unwrap()) },
        requires: ComponentRequires { executor_kind: Namespace::parse("ezsdr.exec.native").unwrap() },
        implementation: ComponentImpl { kind: Namespace::parse("ezsdr.impl.native").unwrap(), id: SLOW.to_owned(), hash: Some(slow_hash()) },
    }
}

fn island(local: u32, components: &[&str]) -> IslandDecl {
    IslandDecl {
        id: IslandId::local(local),
        executor: id("exec"),
        components: components.iter().map(|c| ComponentPlacement { component: id(c), memory_domain: MemoryDomainId::local(0) }).collect(),
        affinity: None,
        rt_policy: None,
    }
}

/// An Executor with Island 0 prepared in `class`; `components` are `(name, budget)`.
fn prepared(h: &Harness, class: ExecutionClass, components: &[(&str, Option<i64>)]) -> NativeExecutor {
    let descriptors: Vec<_> = components.iter().map(|(n, b)| component(n, *b)).collect();
    let names: Vec<&str> = components.iter().map(|(n, _)| *n).collect();
    let mut executor = NativeExecutor::new(vec![slow()]).unwrap();
    executor.prepare(&island(0, &names), h.ctx(0, class, &descriptors)).unwrap();
    executor
}

fn until(ticks: i64) -> TimePoint {
    TimePoint::new(ROOT, ticks)
}

const PACED: [ExecutionClass; 2] = [ExecutionClass::HardwareInLoop, ExecutionClass::Hardware];

// ------------------------------------------------------------ NX-4

#[test]
fn nx_04_the_device_paced_classes_are_accepted_and_realtime_emulation_is_not() {
    for class in [ExecutionClass::Simulation, ExecutionClass::HardwareInLoop, ExecutionClass::Hardware] {
        let h = Harness::new(&[(100, "c")]);
        let mut executor = NativeExecutor::new(vec![slow()]).unwrap();
        executor.prepare(&island(0, &["c"]), h.ctx(0, class, &[component("c", Some(B))])).unwrap_or_else(|e| panic!("{class:?}: {e}"));
    }
    let h = Harness::new(&[]);
    let mut executor = NativeExecutor::new(vec![slow()]).unwrap();
    let refused = executor.prepare(&island(0, &["c"]), h.ctx(0, ExecutionClass::RealtimeEmulation, &[component("c", None)])).unwrap_err();
    assert_eq!(refused.kind, ModuleErrorKind::Unsupported);
    assert!(refused.message.starts_with("NX-4:") && refused.message.contains("RealtimeEmulation"), "{}", refused.message);
}

#[test]
fn nx_10_a_budget_with_a_source_that_is_not_an_island_is_refused_at_prepare() {
    let h = Harness::new(&[]);
    let mut executor = NativeExecutor::new(vec![slow()]).unwrap();
    let mut ctx = h.ctx(0, ExecutionClass::HardwareInLoop, &[component("c", Some(B))]);
    ctx.source = EventSource::Kernel {};
    let refused = executor.prepare(&island(0, &["c"]), ctx).unwrap_err();
    assert_eq!(refused.kind, ModuleErrorKind::Rejected);
    assert!(refused.message.starts_with("NX-10:") && refused.message.contains("not an island"), "{}", refused.message);
    // Without a budget the same source is NX-6's concern: every component reports its refusals on its own row (native_executor.rs).
    let mut ctx = h.ctx(0, ExecutionClass::HardwareInLoop, &[component("c", None)]);
    ctx.source = EventSource::Kernel {};
    let refused = NativeExecutor::new(vec![slow()]).unwrap().prepare(&island(0, &["c"]), ctx).unwrap_err();
    assert!(refused.message.starts_with("NX-6:"), "{}", refused.message);
}

#[test]
fn nx_10_a_component_outside_the_islands_members_is_refused_by_its_view() {
    // The Island's view admits the placed components only (RS-32, B-1): an Executor that resolves a source for a component its view does not list fails its prepare, never a step.
    let h = Harness::new(&[]);
    let mut executor = NativeExecutor::new(vec![slow()]).unwrap();
    let mut ctx = h.ctx(0, ExecutionClass::HardwareInLoop, &[component("c", Some(B))]);
    ctx.events = h.events.view_of_island(IslandId::local(100), BTreeSet::new());
    let refused = executor.prepare(&island(0, &["c"]), ctx).unwrap_err();
    assert_eq!(refused.kind, ModuleErrorKind::Rejected);
    assert!(refused.message.starts_with("NX-10:"), "{}", refused.message);
}

#[test]
fn nx_10_two_islands_each_emit_through_their_own_view() {
    let h = Harness::new(&[(100, "a"), (101, "b")]);
    let mut executor = NativeExecutor::new(vec![slow()]).unwrap();
    executor.prepare(&island(0, &["a"]), h.ctx(0, ExecutionClass::HardwareInLoop, &[component("a", Some(B))])).unwrap();
    executor.prepare(&island(1, &["b"]), h.ctx(1, ExecutionClass::HardwareInLoop, &[component("b", Some(B))])).unwrap();
    script("a", &[B + 1]);
    script("b", &[B + 1]);
    // A step error here would be `ForeignEventHandle`: a handle used on a view that did not mint it.
    executor.step(until(0)).unwrap();
    assert_eq!((h.row(100, "a"), h.row(101, "b")), (Some(1), Some(1)));
}

// ------------------------------------------------------------ Simulation (B2)

#[test]
fn nx_09_a_declared_budget_is_not_checked_or_timed_in_simulation() {
    let h = Harness::new(&[(100, "c")]);
    let mut executor = prepared(&h, ExecutionClass::Simulation, &[("c", Some(1))]);
    script("c", &[10_000_000_000; 5]);
    for _ in 0..5 {
        executor.step(until(0)).unwrap();
    }
    assert_eq!(h.row(100, "c"), Some(0), "no miss is emitted in Simulation (NX-9)");
    assert!(h.misses().is_empty());
    assert_eq!(h.host_reads(), 0, "the Executor reads no clock in Simulation");
}

// ------------------------------------------------------------ B3, B3t

#[test]
fn nx_10_a_step_over_its_budget_emits_one_event_stamped_at_until_with_the_budget_and_the_elapsed_time() {
    for class in PACED {
        let h = Harness::new(&[(100, "c")]);
        let mut executor = prepared(&h, class, &[("c", Some(B))]);
        script("c", &[B + 7]);
        let at = until(1_234_567);
        executor.step(at).unwrap();
        let misses = h.misses();
        assert_eq!(misses.len(), 1, "{class:?}");
        let (source, time, severity, payload) = &misses[0];
        assert_eq!(source, &EventSource::Component { island: IslandId::local(100), component: id("c") });
        assert_eq!(*severity, Severity::Warning);
        assert_eq!(*time, at, "stamped at the step's `until`, in its domain, not in host.monotonic");
        assert_eq!(*payload, ProcessorDeadlineMissPayload { budget_ns: B as u64, elapsed_ns: (B + 7) as u64 });
        assert_eq!(h.host_ns(), SEED_NS + B + 7);
    }
}

#[test]
fn nx_10_a_step_is_measured_on_whichever_thread_steps_the_executor() {
    // The one prepared Executor is stepped on the coordinator's data thread, then on another thread, as the orderly cleanup's round is (KC-46); each over-budget step is one miss.
    let h = Harness::new(&[(100, "c")]);
    let mut executor = prepared(&h, ExecutionClass::Hardware, &[("c", Some(B))]);
    for name in ["ezsdr-data", "finishing"] {
        let manual = h.manual.clone();
        executor = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                // The scripted component reads its clock and script from the thread that steps it.
                CLOCK.with(|c| *c.borrow_mut() = Some(manual));
                script("c", &[B + 1]);
                executor.step(until(7)).unwrap();
                executor
            })
            .unwrap()
            .join()
            .unwrap();
    }
    assert_eq!(h.misses().len(), 2);
}

// ------------------------------------------------------------ B4

#[test]
fn nx_10_the_boundary_is_pinned_through_the_executor() {
    let h = Harness::new(&[(100, "c")]);
    let mut executor = prepared(&h, ExecutionClass::HardwareInLoop, &[("c", Some(B))]);
    script("c", &[B, B - 1, B + 1]);
    for _ in 0..3 {
        executor.step(until(0)).unwrap();
    }
    assert_eq!(h.row(100, "c"), Some(1));
    assert_eq!(h.misses().iter().map(|m| m.3.elapsed_ns).collect::<Vec<_>>(), vec![(B + 1) as u64]);
}

// ------------------------------------------------------------ B5

#[test]
fn nx_10_a_component_without_a_budget_is_not_timed() {
    for class in PACED {
        // No row is planned for it, as the Kernel plans none for an unbudgeted component.
        let h = Harness::new(&[]);
        let mut executor = prepared(&h, class, &[("c", None)]);
        script("c", &[3_600_000_000_000]);
        executor.step(until(0)).unwrap();
        assert_eq!(h.host_reads(), 0, "{class:?}: an unbudgeted component costs no clock read");
        assert!(h.misses().is_empty());
        assert_eq!(h.row(100, "c"), None);
    }
}

#[test]
fn nx_10_a_budgeted_step_reads_the_clock_twice_and_only_for_the_budgeted_component() {
    let h = Harness::new(&[(100, "b")]);
    let mut executor = prepared(&h, ExecutionClass::HardwareInLoop, &[("a", None), ("b", Some(B))]);
    executor.step(until(0)).unwrap();
    assert_eq!(h.host_reads(), 2);
}

// ------------------------------------------------------------ B6 (harness level)

#[test]
fn nx_10_the_executor_emits_every_miss_it_sees() {
    // No limiter in the Executor: the Kernel's RS-34a bound is the only one.
    let h = Harness::new(&[(100, "a"), (100, "b")]);
    let mut executor = prepared(&h, ExecutionClass::HardwareInLoop, &[("a", Some(B)), ("b", Some(B))]);
    // Component `a` overruns in eight of nine steps; `b` in the fourth only.
    for step in 0..9 {
        script("a", &[if step == 4 { B - 1 } else { B + 1 }]);
        script("b", &[if step == 3 { B + 1 } else { 0 }]);
        executor.step(until(step)).unwrap();
    }
    assert_eq!((h.row(100, "a"), h.row(100, "b")), (Some(8), Some(1)));
}

// ------------------------------------------------------------ the rest of NX-10

#[test]
fn nx_10_the_miss_is_emitted_on_the_hot_path() {
    let h = Harness::new(&[(100, "c")]);
    let mut ctx = h.ctx(0, ExecutionClass::HardwareInLoop, &[component("c", Some(B))]);
    let sink = Arc::new(CountingSink { inner: ctx.events.clone(), hot: AtomicUsize::new(0), control: AtomicUsize::new(0) });
    ctx.events = sink.clone();
    let mut executor = NativeExecutor::new(vec![slow()]).unwrap();
    executor.prepare(&island(0, &["c"]), ctx).unwrap();
    script("c", &[B + 1]);
    executor.step(until(0)).unwrap();
    assert_eq!((sink.hot.load(Ordering::SeqCst), sink.control.load(Ordering::SeqCst)), (1, 0));
}

#[test]
fn nx_10_a_refused_emit_fails_the_step_with_internal() {
    let h = Harness::new(&[(100, "c")]);
    let mut ctx = h.ctx(0, ExecutionClass::HardwareInLoop, &[component("c", Some(B))]);
    ctx.events = Arc::new(RefusingSink(ctx.events.clone()));
    let mut executor = NativeExecutor::new(vec![slow()]).unwrap();
    executor.prepare(&island(0, &["c"]), ctx).unwrap();
    script("c", &[B + 1]);
    let error = executor.step(until(0)).unwrap_err();
    assert_eq!(error.kind, ModuleErrorKind::Internal);
    assert!(error.message.starts_with("NX-10:"), "{}", error.message);
    // A step within budget emits nothing, so the same sink fails nothing.
    script("c", &[B]);
    executor.step(until(0)).unwrap();
}

#[test]
fn nx_10_the_time_an_action_takes_to_submit_is_not_the_components() {
    let h = Harness::new(&[(100, "c")]);
    let mut ctx = h.ctx(0, ExecutionClass::HardwareInLoop, &[component("c", Some(B))]);
    ctx.actions_out = Arc::new(Submitter { clock: h.manual.clone(), takes_ns: 10_000_000_000 });
    let mut executor = NativeExecutor::new(vec![slow()]).unwrap();
    executor.prepare(&island(0, &["c"]), ctx).unwrap();
    script_step("c", Step { takes_ns: 0, pushes: true, fails: false });
    executor.step(until(0)).unwrap();
    assert!(h.host_ns() >= SEED_NS + 10_000_000_000, "the submit really took the time");
    assert_eq!(h.row(100, "c"), Some(0));
}

#[test]
fn nx_10_a_failing_step_is_not_a_miss_and_propagates() {
    let h = Harness::new(&[(100, "c")]);
    let mut executor = prepared(&h, ExecutionClass::HardwareInLoop, &[("c", Some(B))]);
    script_step("c", Step { takes_ns: 10 * B, pushes: false, fails: true });
    let error = executor.step(until(0)).unwrap_err();
    assert_eq!(error.message, "test: the step fails");
    assert_eq!(h.row(100, "c"), Some(0));
}

#[test]
fn nx_08_cleanup_twice_leaves_no_budget_state() {
    let h = Harness::new(&[(100, "c")]);
    let mut executor = prepared(&h, ExecutionClass::HardwareInLoop, &[("c", Some(B))]);
    assert!(Arc::strong_count(&h.time) > 1, "a budgeted component holds the Run's clock");
    executor.cleanup();
    executor.cleanup();
    assert_eq!(Arc::strong_count(&h.time), 1, "cleanup drops the clock and the view (MA-5a, MA-7)");
    script("c", &[10 * B]);
    executor.step(until(0)).unwrap();
    assert_eq!(h.row(100, "c"), Some(0));
}

#[test]
fn nx_10_a_slow_on_timer_is_a_miss_of_its_component() {
    use ezsdr_kernel::time::AbsoluteDeadline;
    let timer = || Action::SetTimer { target: Target::Component { component: id("c") }, at: AbsoluteDeadline::new(until(5)), token: 1 };
    for class in PACED {
        // The timer's handler alone is over budget: the component's turn is one miss, elapsed = the handler's time.
        let h = Harness::new(&[(100, "c")]);
        let mut executor = prepared(&h, class, &[("c", Some(B))]);
        h.actions.0.lock().unwrap().push_back(timer());
        TIMER_TAKES.with(|t| t.borrow_mut().push_back(B + 7));
        executor.step(until(10)).unwrap();
        let misses = h.misses();
        assert_eq!(misses.len(), 1, "{class:?}");
        assert_eq!(misses[0].3, ProcessorDeadlineMissPayload { budget_ns: B as u64, elapsed_ns: (B + 7) as u64 });
        assert_eq!(h.host_reads(), 2, "two clock reads for the turn, as before");

        // A fast handler and a slow `step`: the interval is the sum of the two.
        let h = Harness::new(&[(100, "c")]);
        let mut executor = prepared(&h, class, &[("c", Some(B))]);
        h.actions.0.lock().unwrap().push_back(timer());
        TIMER_TAKES.with(|t| t.borrow_mut().push_back(B / 2 + 1));
        script("c", &[B / 2 + 1]);
        executor.step(until(10)).unwrap();
        let misses = h.misses();
        assert_eq!(misses.len(), 1, "{class:?}: each part is within the budget, the turn is not");
        assert_eq!(misses[0].3.elapsed_ns, (B + 2) as u64);
        assert_eq!(h.host_reads(), 2);
    }
}
