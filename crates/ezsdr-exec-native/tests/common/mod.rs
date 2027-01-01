//! The harness of stage C's Executor tests (apply.rs, timers.rs): the Executor driven directly over
//! a manual Time Authority, with a `Reader` component that reads parameters and pushes scripted
//! Actions. native_executor.rs and the new files share it; budget.rs keeps its own copy of the harness
//! (a manual `host.monotonic`), which the Phase 8-end review may merge.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use ezsdr_exec_native::{Component, ComponentContext, Implementation, NativeExecutor, Out, Params};
use ezsdr_kernel::binding::Violation;
use ezsdr_kernel::contract::{DataContractId, Port, PortDirection};
use ezsdr_kernel::event::{Action, ActionId, Event, EventCollector, EventKind, EventSource, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, IslandId, MemoryDomainId};
use ezsdr_kernel::module_api::{
    ActionReceiver, ActionSubmitter, AttachedPort, ComponentDescriptor, ComponentImpl, ComponentPlacement, ComponentRequires, ComponentTiming, Dispatched, Endpoint, ExecutionClass, Executor,
    GeneratedWaveform, IslandDecl, ModuleError, Pacing, ParamDecl, PrepareContext, StepOutcome, StopMode, UpdateClass,
};
use ezsdr_kernel::policy::Policy;
use ezsdr_kernel::spec::{Ident, Key, Namespace, Scalar, Value};
use ezsdr_kernel::stream::{BackPressure, BlockRef, DataLink, DropCarry, PublishOutcome};
use ezsdr_kernel::time::{AbsoluteDeadline, ClockDomain, ClockRegistry, Duration, EpochRef, ManualTimeAuthority, Rational, RelativeBudget, TimePoint};

pub const ROOT: ClockDomainId = ClockDomainId::local(7);
pub const SAMPLES: ClockDomainId = ClockDomainId::local(8);
pub const SHIFTED: ClockDomainId = ClockDomainId::local(9);
pub const THIRDS: ClockDomainId = ClockDomainId::local(10);
pub const ROOT2: ClockDomainId = ClockDomainId::local(11);
pub const READER: &str = "test.reader";

pub fn id(name: &str) -> Ident {
    Ident::parse(name).unwrap()
}

/// `ext.test.<name>`: a Key needs a known prefix (SB-2), and `ext.` is the extension one.
pub fn full(name: &str) -> String {
    format!("ext.test.{name}")
}

pub fn key(name: &str) -> Key {
    Key::parse(&full(name)).unwrap()
}

pub fn at(ticks: i64) -> TimePoint {
    TimePoint::new(ROOT, ticks)
}

pub fn dl(t: TimePoint) -> AbsoluteDeadline {
    AbsoluteDeadline::new(t)
}

fn reader_hash() -> ContentHash {
    ContentHash::of_bytes(b"test.reader 1.0.0")
}

// ------------------------------------------------------------ the reader component

/// One lookup a `Reader` made: the step's `until`, the key, the instant asked and the integer it got
/// (or the error message).
pub type Read = (i64, String, TimePoint, Result<i64, String>);

/// Pushes in order, a generated one with its waveform.
pub type Mixed = Vec<(Action, Option<GeneratedWaveform>)>;

#[derive(Default)]
pub struct Script {
    pub log: Vec<String>,
    /// Per component id: the `(key, t)` pairs every `step` asks.
    pub reads: BTreeMap<String, Vec<(String, TimePoint)>>,
    pub got: Vec<Read>,
    /// Per component id: what each successive `step` pushes, and whether it reports progress.
    pub steps: BTreeMap<String, VecDeque<(Vec<Action>, bool)>>,
    /// Per component id: what each successive `on_timer` call pushes.
    pub timer_pushes: BTreeMap<String, VecDeque<Vec<Action>>>,
    /// Per component id: what each successive `step` / `on_timer` pushes after the plain pushes above, each with the generated waveform it is pushed with (`push_generated`) or `None` (`push`).
    pub mixed_steps: BTreeMap<String, VecDeque<Mixed>>,
    pub mixed_timers: BTreeMap<String, VecDeque<Mixed>>,
    /// Every `on_timer` call: `(component, token, at, until)`.
    pub timers: Vec<(String, u64, TimePoint, TimePoint)>,
    /// Per component id: the component that receives what it derives from the value of `x` it observes (a relay).
    pub relays: BTreeMap<String, String>,
    pub failing_prepare: Vec<String>,
    pub failing_stop: Vec<String>,
    pub made: usize,
}

thread_local! {
    pub static SCRIPT: RefCell<Script> = RefCell::new(Script::default());
}

pub fn log() -> Vec<String> {
    SCRIPT.with(|s| s.borrow().log.clone())
}

pub fn record(line: String) {
    SCRIPT.with(|s| s.borrow_mut().log.push(line));
}

pub fn reads(component: &str, asks: &[(&str, TimePoint)]) {
    SCRIPT.with(|s| s.borrow_mut().reads.insert(component.to_owned(), asks.iter().map(|(k, t)| (full(k), *t)).collect()));
}

pub fn script_step(component: &str, actions: Vec<Action>, progressed: bool) {
    SCRIPT.with(|s| s.borrow_mut().steps.entry(component.to_owned()).or_default().push_back((actions, progressed)));
}

pub fn script_mixed_step(component: &str, pushes: Mixed) {
    SCRIPT.with(|s| s.borrow_mut().mixed_steps.entry(component.to_owned()).or_default().push_back(pushes));
}

pub fn script_mixed_timer(component: &str, pushes: Mixed) {
    SCRIPT.with(|s| s.borrow_mut().mixed_timers.entry(component.to_owned()).or_default().push_back(pushes));
}

fn push_mixed(out: &mut Out, pushes: Mixed) {
    for (action, waveform) in pushes {
        match waveform {
            Some(waveform) => out.push_generated(action, &waveform),
            None => out.push(action),
        }
    }
}

pub fn script_timer(component: &str, actions: Vec<Action>) {
    SCRIPT.with(|s| s.borrow_mut().timer_pushes.entry(component.to_owned()).or_default().push_back(actions));
}

/// The integers the lookups of the steps since the last call returned, in order; panics on an error.
pub fn take_values() -> Vec<i64> {
    SCRIPT.with(|s| std::mem::take(&mut s.borrow_mut().got)).into_iter().map(|(_, k, t, r)| r.unwrap_or_else(|e| panic!("{k} at {t}: {e}"))).collect()
}

pub fn take_reads() -> Vec<Read> {
    SCRIPT.with(|s| std::mem::take(&mut s.borrow_mut().got))
}

pub fn timers() -> Vec<(String, u64, TimePoint, TimePoint)> {
    SCRIPT.with(|s| s.borrow().timers.clone())
}

pub fn int(value: &Value) -> i64 {
    match value {
        Value::Scalar(Scalar::Int(i)) => *i,
        other => panic!("not an integer: {other:?}"),
    }
}

#[derive(Default)]
struct Reader {
    id: String,
    /// The last value of `x` a relay saw.
    last: i64,
}

impl Component for Reader {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.id = ctx.descriptor.id.to_string();
        let ports: Vec<String> = ctx.links.iter().map(|l| format!("{}.{}", l.component, l.port)).collect();
        record(format!("prepare:{}:links={}:source={}", self.id, ports.join(","), ctx.source));
        if SCRIPT.with(|s| s.borrow().failing_prepare.contains(&self.id)) {
            return Err(ModuleError::rejected(format!("test: {} fails its prepare", self.id)));
        }
        Ok(())
    }

    fn step(&mut self, until: TimePoint, params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        record(format!("step:{}@{}", self.id, until.ticks_in(until.domain()).unwrap()));
        let asks = SCRIPT.with(|s| s.borrow().reads.get(&self.id).cloned().unwrap_or_default());
        for (k, t) in asks {
            let got = params.value(&k, t).map(int).map_err(|e| e.message);
            SCRIPT.with(|s| s.borrow_mut().got.push((until.ticks_in(until.domain()).unwrap(), k, t, got)));
        }
        // A relay answers a change of its own `x` with an update of another component's `x`.
        if let Some(other) = SCRIPT.with(|s| s.borrow().relays.get(&self.id).cloned()) {
            let seen = int(params.value(&full("x"), until)?);
            if seen != self.last {
                self.last = seen;
                out.push(update(&other, "x", seen + 1, UpdateClass::AtomicRealtime, None));
            }
        }
        let next = SCRIPT.with(|s| s.borrow_mut().steps.get_mut(&self.id).and_then(VecDeque::pop_front));
        let (actions, progressed) = next.unwrap_or_default();
        out.extend(actions);
        push_mixed(out, SCRIPT.with(|s| s.borrow_mut().mixed_steps.get_mut(&self.id).and_then(VecDeque::pop_front)).unwrap_or_default());
        Ok(StepOutcome { progressed })
    }

    fn on_timer(&mut self, token: u64, at: TimePoint, until: TimePoint, _params: &Params<'_>, out: &mut Out) -> Result<(), ModuleError> {
        record(format!("on_timer:{}:{token}", self.id));
        SCRIPT.with(|s| s.borrow_mut().timers.push((self.id.clone(), token, at, until)));
        let pushes = SCRIPT.with(|s| s.borrow_mut().timer_pushes.get_mut(&self.id).and_then(VecDeque::pop_front));
        out.extend(pushes.unwrap_or_default());
        push_mixed(out, SCRIPT.with(|s| s.borrow_mut().mixed_timers.get_mut(&self.id).and_then(VecDeque::pop_front)).unwrap_or_default());
        Ok(())
    }

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        record(format!("stop:{}:{mode:?}", self.id));
        if SCRIPT.with(|s| s.borrow().failing_stop.contains(&self.id)) {
            return Err(ModuleError::rejected(format!("test: {} fails its stop", self.id)));
        }
        Ok(())
    }

    fn accepts(&self, key: &str, value: &Value) -> bool {
        key != full("even").as_str() || int(value) % 2 == 0
    }

    fn cleanup(&mut self) {
        record(format!("cleanup:{}", self.id));
    }
}

pub fn reader() -> Implementation {
    Implementation {
        id: READER.to_owned(),
        hash: reader_hash(),
        make: || {
            SCRIPT.with(|s| s.borrow_mut().made += 1);
            Box::new(Reader::default())
        },
    }
}

// ------------------------------------------------------------ the harness

/// The Action queue; `checks` run one per `recv` call, before it answers (MA-14b's observation).
#[derive(Default)]
pub struct Queue {
    pub q: Mutex<VecDeque<Action>>,
    pub checks: Mutex<VecDeque<Box<dyn FnOnce() + Send>>>,
}

impl Queue {
    pub fn push(&self, action: Action) {
        self.q.lock().unwrap().push_back(action);
    }
    pub fn len(&self) -> usize {
        self.q.lock().unwrap().len()
    }
}

impl ActionReceiver for Queue {
    fn recv(&self) -> Option<Dispatched> {
        let check = self.checks.lock().unwrap().pop_front();
        if let Some(check) = check {
            check();
        }
        record("recv".to_owned());
        self.q.lock().unwrap().pop_front().map(|action| Dispatched::new(ActionId(1), action, None))
    }
}

#[derive(Default)]
pub struct Submitter {
    pub submitted: Mutex<Vec<Action>>,
    /// The waveform of each `submit_generated`, as received.
    pub generated: Mutex<Vec<GeneratedWaveform>>,
    pub answers: Mutex<VecDeque<Result<ActionId, Vec<Violation>>>>,
}

impl ActionSubmitter for Submitter {
    fn submit(&self, action: Action) -> Result<ActionId, Vec<Violation>> {
        record(format!("submit:{}", action.target().map_or_else(String::new, ToString::to_string)));
        self.submitted.lock().unwrap().push(action);
        self.answers.lock().unwrap().pop_front().unwrap_or(Ok(ActionId(1)))
    }

    fn submit_generated(&self, action: Action, waveform: GeneratedWaveform) -> Result<ActionId, Vec<Violation>> {
        record(format!("submit_generated:{}", action.target().map_or_else(String::new, ToString::to_string)));
        self.generated.lock().unwrap().push(waveform);
        self.submitted.lock().unwrap().push(action);
        self.answers.lock().unwrap().pop_front().unwrap_or(Ok(ActionId(1)))
    }
}

pub struct NullLink;

impl DataLink for NullLink {
    fn publish(&self, _b: BlockRef) -> PublishOutcome {
        PublishOutcome::Accepted
    }
    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        None
    }
    fn drops(&self) -> u64 {
        0
    }
    fn take_drop_carry(&self) -> DropCarry {
        DropCarry::default()
    }
    fn policy(&self) -> BackPressure {
        BackPressure::DropOldest
    }
}

pub struct Harness {
    pub clocks: Arc<ClockRegistry>,
    pub time: Arc<ManualTimeAuthority>,
    pub events: Arc<EventCollector>,
    pub actions: Arc<Queue>,
    pub out: Arc<Submitter>,
}

impl Harness {
    pub fn new() -> Harness {
        SCRIPT.with(|s| *s.borrow_mut() = Script::default());
        let clocks = Arc::new(ClockRegistry::new());
        let epoch = || EpochRef::Arbitrary { set_by: "test".to_owned() };
        let rate = |n: u64, d: u64| Rational::new(n, d).unwrap();
        clocks.register(ClockDomain::root(ROOT, rate(1_000_000_000, 1), epoch())).unwrap();
        clocks.register(ClockDomain::root(ROOT2, rate(1_000_000_000, 1), epoch())).unwrap();
        clocks.register(ClockDomain::derived(SAMPLES, ROOT, rate(1_000, 1), 0)).unwrap();
        clocks.register(ClockDomain::derived(SHIFTED, ROOT, rate(1_000, 1), 5)).unwrap();
        clocks.register(ClockDomain::derived(THIRDS, ROOT, rate(1_000, 3), 0)).unwrap();
        let time = Arc::new(ManualTimeAuthority::new(clocks.clone(), ROOT, &[], Pacing::FreeRunning).unwrap());
        let events = Arc::new(EventCollector::new(&[], &[], 16, &Policy::default()));
        Harness { clocks, time, events, actions: Arc::new(Queue::default()), out: Arc::new(Submitter::default()) }
    }

    /// A harness whose collector plans a `COMPONENT_ACTION_REFUSED` row for each `(island, component)`, the island being the one
    /// `ctx` names (its `local` plus 100), as the Kernel plans one for every placed component (NX-6).
    pub fn with_rows(rows: &[(u32, &str)]) -> Harness {
        let mut h = Harness::new();
        let kind = EventKind::parse(EventKind::COMPONENT_ACTION_REFUSED).unwrap();
        let pairs: Vec<_> = rows.iter().map(|(island, c)| (EventSource::Component { island: IslandId::local(island + 100), component: id(c) }, kind.clone())).collect();
        h.events = Arc::new(EventCollector::new(&pairs, &[], 64, &Policy::default()));
        h
    }

    /// The delivered `COMPONENT_ACTION_REFUSED` events, oldest first.
    pub fn refusals(&self) -> Vec<Event> {
        let kind = EventKind::parse(EventKind::COMPONENT_ACTION_REFUSED).unwrap();
        self.events.drain(at(0)).into_iter().filter(|event| event.kind == kind).collect()
    }

    /// The counted refusals of component `c` of Island `island` (the harness's numbering), if a row is planned.
    pub fn refused_count(&self, island: u32, c: &str) -> Option<u64> {
        let source = EventSource::Component { island: IslandId::local(island + 100), component: id(c) };
        let kind = EventKind::parse(EventKind::COMPONENT_ACTION_REFUSED).unwrap();
        self.events.counters().into_iter().find(|row| row.source == source && row.kind == kind).map(|row| row.count)
    }

    /// The answer the next submitted Action gets.
    pub fn answer(&self, answer: Result<ActionId, Vec<Violation>>) {
        self.out.answers.lock().unwrap().push_back(answer);
    }

    pub fn ctx(&self, island: u32, class: ExecutionClass, components: &[ComponentDescriptor]) -> PrepareContext {
        self.ctx_links(island, class, components.iter().map(|c| link_end(c.id.as_str())).collect(), components)
    }

    pub fn ctx_links(&self, island: u32, class: ExecutionClass, links: Vec<AttachedPort>, components: &[ComponentDescriptor]) -> PrepareContext {
        let source_island = IslandId::local(island + 100);
        // This Island's own view, which admits its placed components only, as the Kernel hands one to each Executor instance (RS-32).
        let events = self.events.view_of_island(source_island, components.iter().map(|c| c.id.clone()).collect());
        let mut ctx = PrepareContext::testing(EventSource::Island { island: source_island }, self.time.clone(), self.clocks.clone(), events, self.actions.clone(), self.out.clone());
        ctx.class = class;
        ctx.links = links;
        ctx.components = components.iter().map(|c| (c.id.clone(), c.clone())).collect();
        ctx.host_budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 5_000_000_000)).unwrap();
        ctx
    }
}

pub fn link_end(component: &str) -> AttachedPort {
    AttachedPort::new(id(component), id("rx"), Endpoint::StreamIn(Arc::new(NullLink)))
}

pub fn param(name: &str, class: Option<UpdateClass>) -> ParamDecl {
    ParamDecl { key: key(name), schema: serde_json::json!({}), update_class: class, default: Value::from(0) }
}

pub fn component(name: &str, params: Vec<ParamDecl>) -> ComponentDescriptor {
    ComponentDescriptor {
        id: id(name),
        ports: vec![Port { name: id("rx"), direction: PortDirection::In, contract: DataContractId::parse("ezsdr.stream.cf32").unwrap() }],
        params,
        timing: ComponentTiming::default(),
        requires: ComponentRequires { executor_kind: Namespace::parse("ezsdr.exec.native").unwrap() },
        implementation: ComponentImpl { kind: Namespace::parse("ezsdr.impl.native").unwrap(), id: READER.to_owned(), hash: Some(reader_hash()) },
    }
}

pub fn island(local: u32, components: &[&str]) -> IslandDecl {
    IslandDecl {
        id: IslandId::local(local),
        executor: id("exec"),
        components: components.iter().map(|c| ComponentPlacement { component: id(c), memory_domain: MemoryDomainId::local(0) }).collect(),
        affinity: None,
        rt_policy: None,
    }
}

/// An Executor prepared over one Island of components that all declare the same parameters.
pub fn prepared(h: &Harness, class: ExecutionClass, names: &[&str], params: &[(&str, Option<UpdateClass>)]) -> NativeExecutor {
    let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
    let descriptors: Vec<_> = names.iter().map(|n| component(n, params.iter().map(|(k, c)| param(k, *c)).collect())).collect();
    executor.prepare(&island(0, names), h.ctx(0, class, &descriptors)).unwrap();
    executor
}

pub const CLASSES: [ExecutionClass; 2] = [ExecutionClass::Simulation, ExecutionClass::Hardware];

pub fn update(component: &str, k: &str, value: i64, class: UpdateClass, at: Option<TimePoint>) -> Action {
    Action::UpdateParameter { target: Target::Component { component: id(component) }, key: key(k), value: Value::from(value), class, at: at.map(dl) }
}

pub fn set_timer(component: &str, when: TimePoint, token: u64) -> Action {
    Action::SetTimer { target: Target::Component { component: id(component) }, at: dl(when), token }
}

pub fn stop_component(component: &str) -> Action {
    Action::Stop { target: Some(Target::Component { component: id(component) }) }
}

pub fn refusal(check: &str, reason: &str) -> Violation {
    Violation { check: Namespace::parse(check).unwrap(), key: None, requested: None, reason: reason.to_owned() }
}
