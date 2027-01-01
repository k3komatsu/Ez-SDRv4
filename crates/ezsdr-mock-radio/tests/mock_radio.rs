use ezsdr_kernel::spec::Scalar;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ezsdr_kernel::binding::{AdmissionCheckRegistry, Binding, Violation};
use ezsdr_kernel::event::{Action, ActionId, Event, EventCollector, EventKind, EventSource, Severity, Target, WaveformRef};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, ModuleId, ResourceId, RunId};
use ezsdr_kernel::manifest::InputRef;
use ezsdr_kernel::module_api::{
    ActionReceiver, ActionSubmitter, AttachedPort, Endpoint, ExecutionClass, Factories, KERNEL_API, ModuleError, ModuleRef, Pacing, PrepareContext, ProfileRef, Provider, Role, StopMode, UpdateClass,
    Version,
};
use ezsdr_kernel::module_api::{GeneratedWaveform, Requested};
use ezsdr_kernel::plan::Fragment;
use ezsdr_kernel::policy::{EventKindRegistry, Policy};
use ezsdr_kernel::spec::{Constraint, Ident, Key, Namespace, Value};
use ezsdr_kernel::stream::{BackPressure, BlockFlags, BlockHeader, BlockRef, BurstEnd, BurstOpen, BurstStep, BurstTracker, DataLink, Direction, DropCarry, LatePolicy, PublishOutcome};
use ezsdr_kernel::time::{AbsoluteDeadline, ClockDomain, ClockRegistry, Duration, EpochRef, ManualTimeAuthority, Rational, RelativeBudget, TimePoint};

use ezsdr_mock_radio::{MockRadio, descriptor};
use ezsdr_radio::payloads::{RxOverflowCause, RxOverflowPayload};

#[path = "../../ezsdr-acceptance/src/experiments.rs"]
mod experiment_support;
#[path = "../../ezsdr-acceptance/src/layout.rs"]
mod layout_support;

const ROOT: ClockDomainId = ClockDomainId::local(7);

fn module_ref() -> ModuleRef {
    ModuleRef { id: ModuleId::parse("ezsdr.radio.mock").unwrap(), version: Version::new(2, 0, 0) }
}

/// The all-zero waveforms the helpers below hand out, readable by hash: RM-13 refuses a burst whose bytes are not an input of the Run, in every mode.
static ZEROS: Mutex<BTreeMap<ContentHash, Arc<[u8]>>> = Mutex::new(BTreeMap::new());

struct Inputs;

impl ezsdr_kernel::module_api::InputStore for Inputs {
    fn get(&self, hash: &ContentHash) -> Option<Arc<[u8]>> {
        ZEROS.lock().unwrap().get(hash).cloned()
    }
}

fn waveform(samples: usize) -> InputRef {
    let bytes = vec![0; samples * 8];
    let hash = ContentHash::of_bytes(&bytes);
    ZEROS.lock().unwrap().insert(hash.clone(), bytes.clone().into());
    InputRef { id: Ident::parse("waveform").unwrap(), kind: Namespace::parse("ezsdr.input").unwrap(), uri: format!("mem:{hash}"), hash, size_bytes: bytes.len() as u64, channels: None, contract: None }
}

fn tx_action(domain: ClockDomainId, target: i64, samples: usize, repeat: bool, late_policy: LatePolicy) -> Action {
    Action::TxBurst {
        target: tgt("mock/tx/s0"),
        waveform: waveform(samples).into(),
        repeat,
        at: AbsoluteDeadline::new(TimePoint::new(domain, target)),
        requested_at: None,
        late_policy,
        metadata: BTreeMap::new(),
    }
}

fn start_rx(target: &str, at: Option<i64>) -> Action {
    Action::Command {
        target: tgt(target),
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params: BTreeMap::new(),
        at: at.map(|tick| AbsoluteDeadline::new(TimePoint::new(ROOT, tick))),
    }
}

fn update_action(name: &str, value: Value, class: UpdateClass, at: Option<TimePoint>) -> Action {
    Action::UpdateParameter { target: tgt("mock"), key: key(name), value, class, at: at.map(ezsdr_kernel::time::AbsoluteDeadline::new) }
}

fn tx_harness(profile: &str) -> Harness {
    Harness::new(profile, &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[], &[], None)
}

fn tx_domain(harness: &Harness) -> ClockDomainId {
    harness.clocks.sample_clock_records().iter().rev().find(|record| record.stream() == Some(&rid("mock/tx/s0"))).unwrap().domain
}

/// The `x3xx` selector both Mock bindings carry: a UBX in slot A and slot B, both
/// directions (design 33 D5).
fn layout(id: &str) -> BTreeMap<Ident, Value> {
    layout_support::mock_x3xx_selector(id, &["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"])
}

fn binding(profile: &str) -> Binding {
    let (version, selector) = if profile == "x3xx" { (Version::new(0, 1, 0), layout("mock")) } else { (Version::new(2, 0, 0), layout_support::ideal_selector("mock", 2, 2)) };
    Binding { module: module_ref().into(), selector, profile: Some(ProfileRef { name: profile.to_owned(), version }.into()), feed: None }
}

fn key(name: &str) -> Key {
    Key::parse(name).unwrap()
}
fn rid(name: &str) -> ResourceId {
    ResourceId::parse(name).unwrap()
}

/// MR-17's overflow restart gap from the x3xx profile, in root ticks (the tests' root is 1 GHz).
fn gap_ns() -> i64 {
    ezsdr_radio::x3xx::timing().overflow_restart_gap_ns
}

/// RM-17's bound G + w at the tests' 1 MS/s (1 000 root ticks a sample), 140 000 + 4 996 samples: a literal, pinned by `rm_17_the_restart_bound_is_the_gap_plus_the_receive_wait`.
fn gap_samples() -> i64 {
    144_996
}

/// A resource target written as the node path the test resolves it to: the double plays
/// KC-23 with `matched` the identity, `<resource>[/<path>]` (spec 27).
fn tgt(path: &str) -> Target {
    let (resource, rest) = path.split_once('/').unwrap_or((path, ""));
    Target::Resource { resource: Ident::parse(resource).unwrap(), path: rest.to_owned() }
}

/// The node KC-23 resolves a test target to: the same path.
fn node_of(action: &Action) -> Option<ResourceId> {
    match action.target()? {
        Target::Resource { resource, path } if path.is_empty() => Some(ResourceId::parse(resource.as_str()).unwrap()),
        Target::Resource { resource, path } => Some(ResourceId::parse(&format!("{resource}/{path}")).unwrap()),
        _ => None,
    }
}

fn node_src(path: &str) -> EventSource {
    EventSource::Node { node: ResourceId::parse(path).unwrap() }
}

fn request(constraints: &[(&str, Constraint)]) -> Requested {
    Requested { resource: rid("mock"), constraints: constraints.iter().map(|(name, constraint)| (key(name), constraint.clone())).collect() }
}

fn eq(value: Scalar) -> Constraint {
    Constraint::Eq { value }
}

#[derive(Default)]
struct Queue {
    actions: Mutex<VecDeque<(Action, bool, Option<GeneratedWaveform>)>>,
    /// The ids handed out so far, as the Kernel's counter does (KC-24).
    given: std::sync::atomic::AtomicU64,
}

impl Queue {
    fn push(&self, action: Action) {
        self.actions.lock().unwrap().push_back((action, false, None));
    }

    /// A burst the Kernel dispatches with the bytes of its generated waveform (MA-14, RS-44b).
    fn push_generated(&self, action: Action, waveform: Option<GeneratedWaveform>) {
        self.actions.lock().unwrap().push_back((action, false, waveform));
    }

    /// An Action the Kernel dispatches untimed (RS-19): its `at` is the Kernel's choice.
    fn push_untimed(&self, action: Action) {
        self.actions.lock().unwrap().push_back((action, true, None));
    }
}

impl ActionReceiver for Queue {
    fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
        self.actions.lock().unwrap().pop_front().map(|(action, untimed, waveform)| {
            let node = node_of(&action);
            let id = ActionId(self.given.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1);
            if untimed {
                return ezsdr_kernel::module_api::Dispatched::new_untimed(id, action, node);
            }
            let dispatched = ezsdr_kernel::module_api::Dispatched::new(id, action, node);
            match waveform {
                Some(waveform) => dispatched.with_waveform(waveform),
                None => dispatched,
            }
        })
    }
}

struct RefusingSubmitter;
impl ActionSubmitter for RefusingSubmitter {
    fn submit(&self, _action: Action) -> Result<ActionId, Vec<Violation>> {
        Ok(ActionId(1))
    }
}

struct MemLink {
    policy: BackPressure,
    capacity: usize,
    queue: Mutex<VecDeque<BlockRef>>,
    drops: AtomicU64,
    /// When set, every `publish` appends `(first sample, outcome, the hook's reading)` to
    /// `observed` (MR-37's event order).
    observe: Mutex<Option<Box<dyn Fn() -> u64 + Send + Sync>>>,
    observed: Mutex<Vec<(i64, PublishOutcome, u64)>>,
}

impl MemLink {
    fn new(policy: BackPressure, capacity: usize) -> Self {
        Self { policy, capacity, queue: Mutex::new(VecDeque::new()), drops: AtomicU64::new(0), observe: Mutex::new(None), observed: Mutex::new(Vec::new()) }
    }
    fn queued(&self) -> usize {
        self.queue.lock().unwrap().len()
    }
    /// Reads `hook` inside every `publish`, recording what it says of the collector then.
    fn on_publish(&self, hook: Box<dyn Fn() -> u64 + Send + Sync>) {
        *self.observe.lock().unwrap() = Some(hook);
    }
    fn observed(&self) -> Vec<(i64, PublishOutcome, u64)> {
        self.observed.lock().unwrap().clone()
    }
    /// A block put in the queue before the Run, so a segment's first block finds the one-slot
    /// link full (MR-38, MK6).
    fn prefill(&self) {
        let header = BlockHeader {
            first_sample_time: TimePoint::new(ROOT, 0),
            len: 1,
            channels: 1,
            direction: Direction::Rx,
            valid: ezsdr_kernel::stream::ChannelMask::full(1),
            flags: BlockFlags::NONE,
            lost: None,
            contract: ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("cf32 contract"),
        };
        let block = Arc::new(ezsdr_kernel::stream::SampleBlock::new_host(header, ezsdr_hostmem::HOST_MEMORY, Arc::from(vec![0u8; 8]), 8).expect("a well-formed prefill block"));
        self.queue.lock().unwrap().push_back(block);
    }
}

impl DataLink for MemLink {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        let first = block.header().first_sample_time.ticks_in(block.header().first_sample_time.domain()).unwrap();
        let outcome = {
            let mut queue = self.queue.lock().unwrap();
            if queue.len() < self.capacity {
                queue.push_back(block);
                PublishOutcome::Accepted
            } else {
                match self.policy {
                    BackPressure::Block => PublishOutcome::Full,
                    BackPressure::DropOldest => {
                        queue.pop_front();
                        self.drops.fetch_add(1, Ordering::Relaxed);
                        queue.push_back(block);
                        PublishOutcome::DroppedOldest
                    }
                    BackPressure::DropNewest => {
                        self.drops.fetch_add(1, Ordering::Relaxed);
                        PublishOutcome::DroppedNewest
                    }
                }
            }
        };
        let held = self.observe.lock().unwrap().as_ref().map(|hook| hook());
        if let Some(held) = held {
            self.observed.lock().unwrap().push((first, outcome, held));
        }
        outcome
    }
    // No test here reads a carry, so none is kept (SC-20b is HostLink's).
    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        self.queue.lock().unwrap().pop_front().map(|b| (b, DropCarry::default()))
    }
    fn drops(&self) -> u64 {
        self.drops.load(Ordering::Relaxed)
    }
    fn take_drop_carry(&self) -> DropCarry {
        DropCarry::default()
    }
    fn policy(&self) -> BackPressure {
        self.policy
    }
}

thread_local! {
    /// The event ring each harness on this thread gets: MR-37's test needs a one-slot
    /// ring to tell the hot path, which drops, from the control path, which never does.
    static RING_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(4096) };
    /// The source root each harness's context gives the Mock (KC-8).
    static SOURCE_ROOT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("mock") };
}

struct Harness {
    mock: MockRadio,
    clocks: Arc<ClockRegistry>,
    auth: Arc<ManualTimeAuthority>,
    events: Arc<EventCollector>,
    actions: Arc<Queue>,
    link: Option<Arc<MemLink>>,
    effective: BTreeMap<Key, Value>,
    prepare_coercions: Vec<ezsdr_kernel::spec::Coercion>,
}

impl Harness {
    fn new(profile: &str, constraints: &[(&str, Constraint)], selector_overrides: &[(&str, Value)], env: &[(&str, serde_json::Value)], link: Option<(BackPressure, usize)>) -> Self {
        match Self::new_with_class(profile, constraints, selector_overrides, env, link, ExecutionClass::Simulation) {
            Ok(harness) => harness,
            Err(error) => panic!("prepare MockRadio: {error}"),
        }
    }

    fn new_with_class(
        profile: &str,
        constraints: &[(&str, Constraint)],
        selector_overrides: &[(&str, Value)],
        env: &[(&str, serde_json::Value)],
        link: Option<(BackPressure, usize)>,
        class: ExecutionClass,
    ) -> Result<Self, ModuleError> {
        Self::new_with_options(profile, constraints, selector_overrides, env, link, class, Rational::new(1_000_000_000, 1).unwrap(), 0, "rx0")
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_options(
        profile: &str,
        constraints: &[(&str, Constraint)],
        selector_overrides: &[(&str, Value)],
        env: &[(&str, serde_json::Value)],
        link: Option<(BackPressure, usize)>,
        class: ExecutionClass,
        root_rate: Rational,
        extra_links: usize,
        attached_port: &str,
    ) -> Result<Self, ModuleError> {
        let mut b = binding(profile);
        for (name, value) in selector_overrides {
            b.selector.insert(Ident::parse(name).unwrap(), value.clone());
        }
        let mut mock = MockRadio::from_binding(&b).unwrap();
        let clocks = Arc::new(ClockRegistry::new());
        clocks.register(ClockDomain::root(ROOT, root_rate, EpochRef::Arbitrary { set_by: "test".to_owned() })).unwrap();
        let auth = Arc::new(ManualTimeAuthority::new(clocks.clone(), ROOT, &[], Pacing::FreeRunning).unwrap());
        let actions = Arc::new(Queue::default());
        let mut registry = ezsdr_kernel::module_api::ModuleRegistry::new();
        let mut checks = AdmissionCheckRegistry::new();
        let mut kinds = EventKindRegistry::new();
        ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();
        ezsdr_sim::register(&mut registry, &mut checks, &mut kinds).unwrap();
        let event_kinds = kinds.kinds();
        let pairs: Vec<_> = [node_src("mock"), node_src("mock/rx/s0"), node_src("mock/rx/s1"), node_src("mock/tx/s0"), node_src("mock/tx/s1")]
            .into_iter()
            .flat_map(|source| event_kinds.iter().cloned().map(move |kind| (source.clone(), kind)))
            .collect();
        let events = Arc::new(EventCollector::new(&pairs, &event_kinds, RING_DEPTH.with(|depth| depth.get()), &Policy::default()).decoding(&kinds));
        let link = link.map(|(policy, capacity)| Arc::new(MemLink::new(policy, capacity)));
        let mut attached: Vec<_> =
            link.as_ref().map(|link| AttachedPort::new(Ident::parse("radio").unwrap(), Ident::parse(attached_port).unwrap(), Endpoint::StreamOut(link.clone()))).into_iter().collect();
        if let Some((policy, capacity)) = link.as_ref().map(|link| (link.policy(), link.capacity)) {
            attached.extend((0..extra_links).map(|_| AttachedPort::new(Ident::parse("radio").unwrap(), Ident::parse("rx0").unwrap(), Endpoint::StreamOut(Arc::new(MemLink::new(policy, capacity))))));
        }
        let environment = Arc::new(env.iter().map(|(name, value)| (Namespace::parse(name).unwrap(), value.clone())).collect());
        let ctx = {
            let mut ctx = PrepareContext::testing(
                EventSource::Node { node: rid(SOURCE_ROOT.with(std::cell::Cell::get)) },
                auth.clone(),
                clocks.clone(),
                events.clone(),
                actions.clone(),
                Arc::new(RefusingSubmitter),
            );
            ctx.run = RunId::from_string("test-run".to_owned());
            ctx.class = class;
            ctx.environment = environment;
            ctx.inputs = Arc::new(Inputs);
            ctx.links = attached;
            ctx.host_budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 5_000_000_000)).unwrap();
            ctx
        };
        // RM-30: no channel is in a stream unless a request puts it there; these runs receive on c0.
        let mut constraints = constraints.to_vec();
        if mock.instance().tree.capabilities.contains_key(&key("radio.rx.c0.stream")) && !constraints.iter().any(|(name, _)| *name == "radio.rx.c0.stream") {
            constraints.push(("radio.rx.c0.stream", eq(Scalar::from(0))));
        }
        let fragment =
            Fragment { id: Ident::parse("radio").unwrap(), instance: module_ref(), role: Role::Provider, content: serde_json::json!({ "selector": {}, "requested": request(&constraints) }) };
        let prepared = mock.prepare(&fragment, ctx)?;
        Ok(Self { mock, clocks, auth, events, actions, link, effective: prepared.effective, prepare_coercions: prepared.coercions })
    }

    fn arm_start(&mut self, start: i64) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        self.mock.arm()?;
        self.mock.start(Some(TimePoint::new(ROOT, start)))
    }

    fn step(&mut self, tick: i64) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        self.auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
        self.mock.step(TimePoint::new(ROOT, tick)).map(|_| ())
    }
}

#[test]
fn mr_01_descriptor_registers() {
    let mut registry = ezsdr_kernel::module_api::ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    let mut kinds = EventKindRegistry::new();
    ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();
    ezsdr_sim::register(&mut registry, &mut checks, &mut kinds).unwrap();
    let mut missing = ezsdr_kernel::module_api::ModuleRegistry::new();
    assert!(missing.register(descriptor(), Factories { provider: true, ..Factories::default() }).is_err());
    registry.register(descriptor(), Factories { provider: true, ..Factories::default() }).unwrap();
    let d = descriptor();
    assert_eq!(d.id.as_str(), "ezsdr.radio.mock");
    assert_eq!(d.version, Version::new(2, 0, 0));
    assert_eq!(d.kernel_api, KERNEL_API);
    assert_eq!(d.roles, [Role::Provider]);
    let requirements: Vec<_> = d.vocabularies.iter().map(|v| (v.id.as_str().to_owned(), v.req.0)).collect();
    assert_eq!(requirements, [("radio".to_owned(), Version::new(2, 0, 0)), ("sim".to_owned(), Version::new(1, 1, 0))]);
    assert_eq!(d.impl_hash, Some(ezsdr_kernel::hash::ContentHash::of_bytes(b"ezsdr.radio.mock 2.0.0")));
}

#[test]
fn mr_02_from_binding_refusals() {
    let mut b = binding("x3xx");
    b.module.id = ModuleId::parse("other.mock").unwrap();
    let err = MockRadio::from_binding(&b).err().unwrap();
    assert!(err.message.starts_with("MR-2: "));
    b.profile = None;
    assert!(MockRadio::from_binding(&b).err().unwrap().message.starts_with("MR-2: "));
    b = binding("not-a-profile");
    assert!(MockRadio::from_binding(&b).err().unwrap().message.starts_with("MR-2: "));
    b = binding("ideal");
    b.selector.insert(Ident::parse("id").unwrap(), Value::from("a/b".to_owned()));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.starts_with("MR-2: "));
    // What an X3xx author does instead is not said to another profile's.
    for key in ["master_clock_hz", "image", "links"] {
        b = binding("ideal");
        b.selector.insert(Ident::parse(key).unwrap(), Value::from(1));
        assert_eq!(
            MockRadio::from_binding(&b).err().unwrap().message,
            format!("MR-2: unsupported selector key `{key}`; the keys are block_len_jitter, id, record_rows_per_kind, rx, rx_test_pattern, tx, tx_booked_bytes")
        );
    }
    // MR-2: the id is one resource path segment and nothing more; it names no section
    // (MR-27), so any legal segment is accepted, and an empty one is refused.
    for id in ["Dev", "dev-rx", "dev.rx", "9dev"] {
        b = binding("ideal");
        b.selector.insert(Ident::parse("id").unwrap(), Value::from(id.to_owned()));
        assert!(MockRadio::from_binding(&b).is_ok(), "{id:?} must be accepted");
    }
    b = binding("x3xx");
    b.selector.insert(Ident::parse("id").unwrap(), Value::from(String::new()));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.starts_with("MR-2: "));
    // The layout's own refusals: an element that is not four fields, a timekeeper other
    // than 0, an unknown board, a slot other than A or B, a front end other than 0, a
    // repeated `(slot, front end)` pair, and two board kinds (design 33 D5). Any slot
    // order is the channel order (RM-28): a non-prefix layout is accepted.
    for (name, element) in [("rx", "0:A:ubx"), ("rx", "1:A:ubx:0"), ("rx", "0:A:sbx:0"), ("rx", "0:C:ubx:0"), ("rx", "0:A:ubx:1")] {
        b = binding("x3xx");
        b.selector.insert(Ident::parse(name).unwrap(), Value::List(vec![Scalar::from(element)]));
        assert!(MockRadio::from_binding(&b).err().unwrap().message.starts_with("MR-2: "), "{name} {element}");
    }
    b = binding("x3xx");
    b.selector.insert(Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:A:ubx:0")]));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.contains("position 1 repeats"), "the repeated pair is refused");
    // The Mock has one timekeeper by default (RM-28; `devices` raises it): timekeeper 1 is refused with the count the parser was given.
    b = binding("x3xx");
    b.selector.insert(Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("1:A:ubx:0")]));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.contains("names device 1; this binding has 1 device(s), numbered 0 to 0"), "timekeeper 1 is refused");
    // A name after `#` (RM-28): a bad one, an empty one and a repeated one are refused with the entry, and no Run is needed.
    for (rx, tx) in [(&["0:A:ubx:0#"][..], &[][..]), (&["0:A:ubx:0#7"], &[]), (&["0:A:ubx:0#a b"], &[]), (&["0:A:ubx:0#a", "0:B:ubx:0#a"], &[]), (&["0:A:ubx:0#a"], &["0:A:ubx:0#a"])] {
        b = binding("x3xx");
        b.selector.insert(Ident::parse("rx").unwrap(), Value::List(rx.iter().map(|e| Scalar::from(*e)).collect()));
        b.selector.insert(Ident::parse("tx").unwrap(), Value::List(tx.iter().map(|e| Scalar::from(*e)).collect()));
        let message = MockRadio::from_binding(&b).err().unwrap().message;
        assert!(message.starts_with("MR-2: ") && message.contains(rx.last().unwrap()), "{rx:?} {tx:?}: {message}");
    }
    b = binding("x3xx");
    b.selector.insert(Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:B:ubx:0")]));
    assert!(MockRadio::from_binding(&b).is_ok(), "slot B at position 0 is the channel order");
    b = binding("x3xx");
    b.selector.insert(Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:B:ubx:0")]));
    assert!(MockRadio::from_binding(&b).is_ok(), "slot B at position 0 is the channel order");
    b = binding("x3xx");
    b.selector.insert(Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:B:ubx:0"), Scalar::from("0:A:ubx:0")]));
    assert!(MockRadio::from_binding(&b).is_ok(), "a non-prefix layout is the channel order");
    b = binding("x3xx");
    b.selector.insert(Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:obx:0")]));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.contains("sits in a slot that also carries `obx`; a duplex board"));
    b = binding("x3xx");
    b.selector.insert(Ident::parse("rx").unwrap(), Value::List(vec![]));
    b.selector.insert(Ident::parse("tx").unwrap(), Value::List(vec![]));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.contains("names no front end"));
    // RM-28: the keys an earlier build accepted are refused with what to do instead.
    for (name, message) in [
        ("links", "unsupported selector key `links`: the use of two 10 GbE links is not supported yet (issue #170); remove it, and name the speed of the link with `link_gbps`"),
        ("image", "unsupported selector key `image`: UHD reads the FPGA image from the device; remove it, and name the speed of the link with `link_gbps`"),
        ("master_clock_hz", "unsupported selector key `master_clock_hz`: the radio runs at 200 MHz; remove it"),
    ] {
        b = binding("x3xx");
        b.selector.insert(Ident::parse(name).unwrap(), Value::List(vec![Scalar::from(1)]));
        assert_eq!(refusal(&b), format!("MR-2: {message}"));
    }
    // X3xx-only layout selectors are unsupported by `ideal`.
    for name in ["link_gbps", "rx_replay"] {
        b = binding("ideal");
        b.selector.insert(Ident::parse(name).unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")]));
        assert!(MockRadio::from_binding(&b).err().unwrap().message.contains("unsupported selector key"), "{name}");
    }
    // The Mock's own selector keys.
    b = binding("ideal");
    b.selector.insert(Ident::parse("instances").unwrap(), Value::from(0));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.starts_with("MR-2: "));
    b = binding("ideal");
    b.selector.insert(Ident::parse("block_len_jitter").unwrap(), Value::from("yes".to_owned()));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.starts_with("MR-2: "));
    b = binding("ideal");
    b.selector.insert(Ident::parse("rx_test_pattern").unwrap(), Value::from("noise".to_owned()));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.starts_with("MR-2: "));
    b = binding("ideal");
    b.selector.insert(Ident::parse("unknown").unwrap(), Value::from(false));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.starts_with("MR-2: "));
    // `instances` is gone (the layout is the channel count now): an `ideal` binding that
    // sets it, and an `x3xx` one, are both refused as unknown keys.
    b = binding("x3xx");
    b.selector.insert(Ident::parse("instances").unwrap(), Value::from(2));
    assert!(MockRadio::from_binding(&b).err().unwrap().message.contains("unsupported selector key `instances`"));
    b = binding("ideal");
    b.feed = Some(ezsdr_kernel::spec::SinkFeed {
        port: ezsdr_kernel::contract::PortRef { component: Ident::parse("radio").unwrap(), port: Ident::parse("rx0").unwrap() },
        policy: BackPressure::DropOldest,
        capacity: 1,
    });
    assert!(MockRadio::from_binding(&b).err().unwrap().message.starts_with("MR-2: "));
    b = binding("ideal");
    b.selector.insert(Ident::parse("arm_after").unwrap(), Value::List(vec![Scalar::from("pps")]));
    assert_eq!(
        MockRadio::from_binding(&b).err().unwrap().message,
        "MR-2: unsupported selector key `arm_after`; the keys are block_len_jitter, id, record_rows_per_kind, rx, rx_test_pattern, tx, tx_booked_bytes"
    );
    // `ideal` uses layout counts from the selector; absent counts default to one RX and no TX.
    b = binding("ideal");
    let defaults = MockRadio::from_binding(&b).unwrap();
    assert_eq!(defaults.instance().id, rid("mock"));
    assert_eq!(defaults.instance().tree.capabilities[&key("radio.rx.c0.stream")], ezsdr_kernel::spec::CapabilityValue::Range { min: Scalar::from(-1), max: Scalar::from(1) });
    b.selector.remove(&Ident::parse("rx").unwrap());
    b.selector.remove(&Ident::parse("tx").unwrap());
    assert_eq!(MockRadio::from_binding(&b).unwrap().instance().tree.children.iter().map(|child| child.id.path()).collect::<Vec<_>>(), ["mock/rx/s0"]);
    // An x3xx layout requires `rx` and `tx`.
    b = binding("x3xx");
    b.selector.clear();
    assert!(MockRadio::from_binding(&b).err().unwrap().message.contains("needs `rx`"));
}

/// An `x3xx` Mock binding over the layout `rx`/`tx` with the extra selector keys `extra` (`devices` among them).
fn devices_binding(rx: &[&str], tx: &[&str], extra: &[(&str, Value)]) -> Binding {
    let mut b = binding("x3xx");
    b.selector = layout_support::mock_x3xx_selector("mock", rx, tx);
    for (name, value) in extra {
        b.selector.insert(Ident::parse(name).unwrap(), value.clone());
    }
    b
}

fn texts(list: &[&str]) -> Value {
    Value::List(list.iter().map(|text| Scalar::from(*text)).collect())
}

fn ints(list: &[i64]) -> Value {
    Value::List(list.iter().map(|n| Scalar::from(*n)).collect())
}

fn refusal(b: &Binding) -> String {
    MockRadio::from_binding(b).err().expect("the binding is refused").message
}

const TWO: [&str; 2] = ["0:A:ubx:0", "1:A:ubx:0"];

#[test]
fn mr_02_devices_2_admits_a_layout_over_two_devices() {
    // MR-2, RM-28: `devices: 2` is the count the layout parser is given, so device 1 is named and the channels run across the devices in layout order.
    let radio = MockRadio::from_binding(&devices_binding(&TWO, &TWO, &[("devices", Value::from(2))])).unwrap();
    let capabilities = &radio.instance().tree.capabilities;
    let stream = ezsdr_kernel::spec::CapabilityValue::Range { min: Scalar::from(-1), max: Scalar::from(1) };
    for name in ["radio.rx.c0.stream", "radio.rx.c1.stream", "radio.tx.c0.stream", "radio.tx.c1.stream"] {
        assert_eq!(capabilities[&key(name)], stream, "{name}");
    }
    assert!(!capabilities.contains_key(&key("radio.rx.c2.stream")) && !capabilities.contains_key(&key("radio.tx.c2.stream")));
    // An element naming device 2 is refused with the count (the boundary is `>=`).
    let message = refusal(&devices_binding(&["2:A:ubx:0"], &[], &[("devices", Value::from(2))]));
    assert!(message.starts_with("MR-2: ") && message.contains("names device 2; this binding has 2 device(s), numbered 0 to 1"), "{message}");
}

#[test]
fn mr_02_a_device_no_element_names_is_admitted() {
    // RM-28: a device that no element names (a reference-only device) is admitted, as the UHD Module admits it.
    let radio = MockRadio::from_binding(&devices_binding(&["1:A:ubx:0"], &[], &[("devices", Value::from(2))])).unwrap();
    let capabilities = &radio.instance().tree.capabilities;
    assert!(capabilities.contains_key(&key("radio.rx.c0.stream")) && !capabilities.contains_key(&key("radio.rx.c1.stream")));
    let report = radio.coerce(&request(&[("radio.rx.c0.stream", eq(Scalar::from(0)))])).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    assert_eq!(report.applied[&key("radio.rx.c0.stream")], Value::from(0));
    // Three devices, one front end on device 0 and a valid three-entry list: only the count the key gives admits the list (a count inferred from the elements is one).
    let b = devices_binding(&["0:A:ubx:0"], &[], &[("devices", Value::from(3)), ("link_gbps", ints(&[1, 1, 10]))]);
    assert!(MockRadio::from_binding(&b).is_ok(), "{:?}", MockRadio::from_binding(&b).err());
}

#[test]
fn mr_02_devices_2_shared_lists_have_one_entry_per_device() {
    // RM-28: each shared list is absent or has one entry per device; the reason is the shared parser's.
    let with = |extra: &[(&str, Value)]| devices_binding(&TWO, &TWO, extra);
    let devices = ("devices", Value::from(2));
    let message = refusal(&with(&[devices.clone(), ("link_gbps", ints(&[10]))]));
    assert_eq!(message, "MR-2: the layout's `link_gbps` has 1 entries; this binding has 2 device(s), one entry each");
    let b = with(&[devices.clone(), ("link_gbps", ints(&[10, 10]))]);
    assert!(MockRadio::from_binding(&b).is_ok(), "{:?}", MockRadio::from_binding(&b).err());
    // Without `devices` the same two-entry list is refused: the count is one.
    let message = refusal(&with(&[("link_gbps", ints(&[10, 10]))]));
    assert!(message.contains("`link_gbps` has 2 entries; this binding has 1 device(s)"), "{message}");
}

#[test]
fn mr_02_devices_2_still_refuses_the_uhd_keys() {
    // MR-2, P4: the Mock models no source or `args`; `devices` does not admit them.
    for (name, value) in [("args", texts(&["a", "b"])), ("clock_source", texts(&["internal", "external"])), ("time_source", texts(&["internal", "external"]))] {
        let message = refusal(&devices_binding(&TWO, &TWO, &[("devices", Value::from(2)), (name, value)]));
        assert_eq!(
            message,
            format!(
                "MR-2: unsupported selector key `{name}`; the keys are block_len_jitter, devices, id, link_gbps, record_rows_per_kind, rx, rx_replay, rx_test_pattern, tx, tx_booked_bytes, tx_replay"
            )
        );
    }
}

#[test]
fn mr_02_devices_is_an_int_1_to_64_on_x3xx_only() {
    // MR-2: one Int in 1..=64, checked as an i64 before any cast. Every case carries the same valid front end, so only the key can be what is refused.
    let layout = ["63:A:ubx:0"];
    let build = |value: Value| devices_binding(&layout, &[], &[("devices", value)]);
    assert!(MockRadio::from_binding(&build(Value::from(64))).is_ok());
    for (what, value) in [
        ("65", Value::from(65)),
        ("0", Value::from(0)),
        ("-1", Value::from(-1)),
        ("i64::MAX", Value::from(i64::MAX)),
        ("2^32 + 1", Value::from(4_294_967_297)),
        ("\"2\"", Value::from("2")),
        ("2.0", Value::num(2.0).unwrap()),
        ("true", Value::from(true)),
        ("[2]", ints(&[2])),
    ] {
        assert_eq!(refusal(&build(value)), "MR-2: selector `devices` must be an Int in 1..=64", "{what}");
    }
    // `devices: 1` is the default.
    let one = ("link_gbps", ints(&[1]));
    let (explicit, implicit) = (devices_binding(&["0:A:ubx:0"], &[], &[("devices", Value::from(1)), one.clone()]), devices_binding(&["0:A:ubx:0"], &[], &[one]));
    assert_eq!(MockRadio::from_binding(&explicit).unwrap().instance(), MockRadio::from_binding(&implicit).unwrap().instance());
    // `ideal` has no devices.
    let mut ideal = binding("ideal");
    ideal.selector.insert(Ident::parse("devices").unwrap(), Value::from(2));
    assert!(refusal(&ideal).contains("unsupported selector key `devices`"));
}

#[test]
fn rm_39_a_mock_with_two_devices_refuses_a_stream_across_them() {
    // RM-39 through the Mock's own `coerce`: the refusal is on the key of the channel on the other device, with the shared text, and nothing of that stream is applied.
    let radio = MockRadio::from_binding(&devices_binding(&TWO, &TWO, &[("devices", Value::from(2))])).unwrap();
    let report = radio.coerce(&request(&[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0)))])).unwrap();
    assert_eq!(report.rejected.len(), 1, "{:?}", report.rejected);
    assert_eq!(report.rejected[0].key, key("radio.rx.c1.stream"));
    assert_eq!(report.rejected[0].reason, "RM-39: rx stream s0 holds channel c0 of device 0 and channel c1 of device 1; a stream lives on one device");
    assert!(report.applied.contains_key(&key("radio.rx.c0.stream")) && !report.applied.contains_key(&key("radio.rx.c1.stream")));
    // The same two channels in two streams are admitted.
    let report = radio.coerce(&request(&[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(1)))])).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    // Two channels of device 0 in one stream, device 1's in another: admitted (RM-39 is per device, not per channel pair).
    let radio = MockRadio::from_binding(&devices_binding(&["0:A:ubx:0", "0:B:ubx:0", "1:A:ubx:0"], &[], &[("devices", Value::from(2))])).unwrap();
    let report = radio.coerce(&request(&[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0))), ("radio.rx.c2.stream", eq(Scalar::from(1)))])).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    assert_eq!(report.applied[&key("radio.rx.c1.stream")], Value::from(0));
}

#[test]
fn mr_02_a_named_selector_builds_the_unnamed_radio() {
    // RM-28: a name after `#` is the selector's own and reaches nothing the Provider builds.
    let build = |rx: &[&str], tx: &[&str]| {
        let mut b = binding("x3xx");
        b.selector.insert(Ident::parse("rx").unwrap(), Value::List(rx.iter().map(|e| Scalar::from(*e)).collect()));
        b.selector.insert(Ident::parse("tx").unwrap(), Value::List(tx.iter().map(|e| Scalar::from(*e)).collect()));
        MockRadio::from_binding(&b).unwrap()
    };
    let plain = build(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let named = build(&["0:A:ubx:0#loop-rx", "0:B:ubx:0#mon"], &["0:A:ubx:0#loop-tx", "0:B:ubx:0"]);
    assert_eq!(plain.instance(), named.instance(), "the instance: id, tree, fidelity, sections");
    assert_eq!(serde_json::to_string(&plain.instance().tree).unwrap(), serde_json::to_string(&named.instance().tree).unwrap());
}

#[test]
fn mr_02_the_tree_has_the_radio_model_shape() {
    let mut b = binding("x3xx");
    // The layout's length is the channel count, per direction (design 33 D5).
    b.selector.insert(Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")]));
    b.selector.insert(Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")]));
    let radio = MockRadio::from_binding(&b).unwrap();
    let instance = radio.instance();
    assert_eq!(instance.id, rid("mock"));
    assert_eq!(instance.tree.kind.as_str(), "radio.device");
    assert_eq!(instance.tree.children.iter().map(|child| child.id.path()).collect::<Vec<_>>(), ["mock/rx/s0", "mock/rx/s1", "mock/tx/s0"]);
    assert_eq!(instance.tree.children.iter().map(|child| child.kind.as_str()).collect::<Vec<_>>(), ["radio.rx_stream", "radio.rx_stream", "radio.tx_stream"]);
    assert!(instance.tree.children.iter().all(|child| child.capabilities.is_empty() && child.ports.is_empty() && child.children.is_empty() && !child.shareable));
    assert_eq!(instance.tree.ports.iter().map(|port| port.name.as_str()).collect::<Vec<_>>(), ["rx0", "rx0_sc16", "rx1", "rx1_sc16"]);
    assert!(instance.tree.ports.iter().all(|port| port.direction == ezsdr_kernel::contract::PortDirection::Out));
    assert_eq!(instance.tree.ports.iter().map(|port| port.contract.as_str()).collect::<Vec<_>>(), ["ezsdr.stream.cf32", "ezsdr.stream.sc16", "ezsdr.stream.cf32", "ezsdr.stream.sc16"]);
    assert_eq!(instance.tree.memory_domains, [ezsdr_hostmem::HOST_MEMORY]);
    assert!(!instance.tree.shareable);
    assert_eq!(instance.tree.capabilities[&key("radio.rx.c0.stream")], ezsdr_kernel::spec::CapabilityValue::Range { min: Scalar::from(-1), max: Scalar::from(1) });
    assert_eq!(instance.tree.capabilities[&key("radio.tx.c0.stream")], ezsdr_kernel::spec::CapabilityValue::Range { min: Scalar::from(-1), max: Scalar::from(0) });
    assert_eq!(instance.tree.capabilities[&key("radio.perf.rx_bytes_per_s")], ezsdr_kernel::spec::CapabilityValue::One { value: Scalar::from(100_000_000) });
}

#[test]
fn mr_03_profile_values_reach_the_capabilities_and_the_envelope_section() {
    for (name, expected) in [("x3xx", "random"), ("ideal", "deterministic")] {
        let radio = MockRadio::from_binding(&binding(name)).unwrap();
        let capabilities = &radio.instance().tree.capabilities;
        let one = |value| ezsdr_kernel::spec::CapabilityValue::One { value };
        let range = |min, max| ezsdr_kernel::spec::CapabilityValue::Range { min, max };
        let x3xx = name == "x3xx";
        let frequency = if x3xx { (10_000_000.0, 6_000_000_000.0, 1.0) } else { (0.0, 1.0e12, 0.0) };
        let gain = if x3xx { (0.0, 31.5, 0.5) } else { (-200.0, 200.0, 0.0) };
        for direction in ["rx", "tx"] {
            let rates = &capabilities[&key(&format!("radio.{direction}.s0.sample_rate_hz"))];
            if x3xx {
                // Transmit starts at 1 MS/s (KL-40): its grid is the first 200 decimations; receive keeps all 639.
                let count = if direction == "tx" { 200 } else { 639 };
                let expected: Vec<_> = ezsdr_radio::x3xx::decimations().iter().take(count).map(|n| Scalar::try_from(200_000_000.0 / *n as f64).unwrap()).collect();
                assert_eq!(*rates, ezsdr_kernel::spec::CapabilityValue::AnyOf { values: expected });
            } else {
                assert_eq!(*rates, range(Scalar::try_from(1.0).unwrap(), Scalar::try_from(1_000_000_000.0).unwrap()));
            }
            assert_eq!(capabilities[&key(&format!("radio.{direction}.c0.frequency_hz"))], range(Scalar::try_from(frequency.0).unwrap(), Scalar::try_from(frequency.1).unwrap()));
            assert_eq!(capabilities[&key(&format!("radio.{direction}.c0.frequency_step_hz"))], one(Scalar::try_from(frequency.2).unwrap()));
            assert_eq!(capabilities[&key(&format!("radio.{direction}.c0.gain_db"))], range(Scalar::try_from(gain.0).unwrap(), Scalar::try_from(gain.1).unwrap()));
            assert_eq!(capabilities[&key(&format!("radio.{direction}.c0.gain_step_db"))], one(Scalar::try_from(gain.2).unwrap()));
        }
        assert_eq!(capabilities[&key("radio.rx.c0.antenna")], ezsdr_kernel::spec::CapabilityValue::AnyOf { values: ["RX2", "TX/RX"].into_iter().map(Scalar::from).collect() });
        assert_eq!(capabilities[&key("radio.tx.c0.antenna")], ezsdr_kernel::spec::CapabilityValue::AnyOf { values: vec![Scalar::from("TX/RX".to_owned())] });
        for name in ["radio.full_duplex", "radio.hardware_time"] {
            assert_eq!(capabilities[&key(name)], one(Scalar::from(true)));
        }
        assert_eq!(capabilities[&key("radio.rx.c0.phase_behavior_on_retune")], one(Scalar::from(expected.to_owned())));
        // A host radio on both profiles (RM-29): 2^32 - 1 and 1, and none of the five Replay keys.
        assert_eq!(capabilities[&key("radio.tx.repeat_max_samples")], one(Scalar::from(i64::from(u32::MAX))));
        assert_eq!(capabilities[&key("radio.tx.repeat_align_samples")], one(Scalar::from(1)));
        for name in ["radio.perf.tx_upload_bytes_per_s", "radio.perf.tx_upload_fixed_ns", "radio.perf.tx_prepare_ns", "radio.timing.tx_stop_held_samples", "radio.timing.tx_issue_lead_ns"] {
            assert!(!capabilities.contains_key(&key(name)), "{name}");
        }
        assert_eq!(capabilities[&key("radio.rx.block_len")], one(Scalar::from(2_000)));
        let envelope = &radio.instance().sections[&Namespace::parse("ezsdr.radio.mock.envelope").unwrap()];
        let (lead, startup, gap, bytes_per_s, wire, in_flight) = if x3xx { (5_000_000, 2_000_000_000, gap_ns(), 100_000_000, 4, 10_000_000) } else { (0, 0, 0, 1_i64 << 62, 8, 0) };
        // Each direction's own start lead (RM-25; design 33 D5).
        let start_lead = if x3xx { 10_000_000 } else { 0 };
        assert_eq!(capabilities[&key("radio.timing.min_timed_command_lead_ns")], one(Scalar::from(lead)));
        assert_eq!(capabilities[&key("radio.timing.startup_latency_ns")], one(Scalar::from(startup)));
        assert_eq!(capabilities[&key("radio.timing.overflow_restart_gap_ns")], one(Scalar::from(gap)));
        assert!(!capabilities.contains_key(&key("radio.timing.stop_tail_ns")) && !capabilities.contains_key(&key("radio.timing.restart_lead_ns")));
        assert_eq!(capabilities[&key("radio.timing.rx_start_lead_ns")], one(Scalar::from(start_lead)));
        assert_eq!(capabilities[&key("radio.timing.tx_in_flight_ns")], one(Scalar::from(in_flight)));
        assert!(!capabilities.contains_key(&key("radio.timing.start_lead_ns")));
        assert_eq!(capabilities[&key("radio.perf.rx_bytes_per_s")], one(Scalar::from(bytes_per_s)));
        assert_eq!(capabilities[&key("radio.perf.tx_bytes_per_s")], one(Scalar::from(bytes_per_s)));
        assert_eq!(capabilities[&key("radio.perf.wire_bytes_per_sample")], one(Scalar::from(wire)));
        // The common sections and layout segment table are filed under the instance source.
        let names: Vec<String> = radio.instance().sections.keys().map(|name| name.as_str().to_owned()).collect();
        assert_eq!(
            names,
            ["bursts", "delays", "envelope", "faults", "limits", "record_bound", "rejected", "segments", "stats", "switches", "windows"].map(|suffix| format!("ezsdr.radio.mock.{suffix}"))
        );
        assert_eq!(envelope["profile"]["name"], name);
        let version = if name == "x3xx" { serde_json::json!({ "major": 0, "minor": 1, "patch": 0 }) } else { serde_json::json!({ "major": 2, "minor": 0, "patch": 0 }) };
        assert_eq!(envelope["profile"]["version"], version);
        assert_eq!(envelope["timing"]["min_timed_command_lead_ns"], lead);
        assert_eq!(envelope["timing"]["startup_latency_ns"], startup);
        assert_eq!(envelope["timing"]["overflow_restart_gap_ns"], gap);
        assert!(envelope["timing"].get("stop_tail_ns").is_none() && envelope["timing"].get("restart_lead_ns").is_none());
        assert_eq!(envelope["timing"]["rx_start_lead_ns"], start_lead);
        assert_eq!(envelope["timing"]["tx_in_flight_ns"], in_flight);
        assert_eq!(envelope["performance"]["rx_bytes_per_s"], bytes_per_s);
        assert_eq!(envelope["performance"]["tx_bytes_per_s"], bytes_per_s);
        assert_eq!(envelope["performance"]["wire_bytes_per_sample"], wire);
        assert_eq!(
            radio.instance().fidelity,
            if name == "x3xx" {
                ezsdr_kernel::module_api::Fidelity {
                    timing: ezsdr_kernel::module_api::EnvelopeFidelity::Envelope,
                    continuity: ezsdr_kernel::module_api::EnvelopeFidelity::Envelope,
                    coercion: ezsdr_kernel::module_api::CoercionFidelity::Grid,
                    rf: ezsdr_kernel::module_api::RfFidelity::None,
                    transport: ezsdr_kernel::module_api::TransportFidelity::None,
                }
            } else {
                ezsdr_kernel::module_api::Fidelity::NONE
            }
        );
    }
}

#[test]
fn mr_03_a_cbx_layer_starts_at_its_board_s_default_frequency() {
    // The Mock's configuration starts from its layout description's defaults (RM-5, RM-29, design
    // 33 D5), so a CBX layer starts on the CBX's own 2.45 GHz, not on a fixed 1 GHz that
    // its own range excludes (design 33 D12).
    let cbx = Value::List(vec![Scalar::from("0:A:cbx:0")]);
    let harness = Harness::new("x3xx", &[], &[("rx", cbx.clone()), ("tx", cbx)], &[], None);
    assert_eq!(harness.effective[&key("radio.rx.c0.frequency_hz")], Value::num(2_450_000_000.0).unwrap());
    assert_eq!(harness.effective[&key("radio.tx.c0.frequency_hz")], Value::num(2_450_000_000.0).unwrap());
}

#[test]
fn mr_04_instance() {
    let radio = MockRadio::from_binding(&binding("x3xx")).unwrap();
    assert!(radio.instance().driving.stepped);
    assert_eq!(radio.instance().min_command_lead.unwrap().ticks_in(ClockDomainId::HOST_MONOTONIC).unwrap(), 5_000_000);
    let ideal = MockRadio::from_binding(&binding("ideal")).unwrap();
    assert!(ideal.instance().min_command_lead.is_none());
}

#[test]
fn mr_06_coerce_cases() {
    let radio = MockRadio::from_binding(&binding("x3xx")).unwrap();
    let report = radio
        .coerce(&request(&[
            ("radio.rx.s0.sample_rate_hz", Constraint::Nearest { value: Scalar::try_from(1_100_000.0).unwrap(), min: Some(Scalar::try_from(1_100_000.0).unwrap()), max: None }),
            ("radio.rx.c0.gain_db", eq(Scalar::try_from(1.1).unwrap())),
            ("radio.rx.c0.antenna", Constraint::Set { values: vec![Scalar::from("TX/RX".to_owned()), Scalar::from("RX2".to_owned())] }),
        ]))
        .unwrap();
    assert_eq!(report.applied[&key("radio.rx.s0.sample_rate_hz")], Value::num(200_000_000.0 / 181.0).unwrap());
    assert_eq!(report.applied[&key("radio.rx.c0.gain_db")], Value::num(1.0).unwrap());
    assert_eq!(report.applied[&key("radio.rx.c0.antenna")], Value::from("TX/RX".to_owned()));
    assert_eq!(report.coercions.len(), 1);
    let rejected = radio
        .coerce(&request(&[("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(200_000_000.0).unwrap()))]))
        .unwrap();
    assert_eq!(rejected.rejected.len(), 1);
    assert_eq!(rejected.rejected[0].key, key("radio.tx.s0.sample_rate_hz"));
    assert!(rejected.rejected[0].reason.starts_with("RM-32:"));

    let out_of_range = radio.coerce(&request(&[("radio.rx.c0.frequency_hz", eq(Scalar::try_from(7.0e9).unwrap()))])).unwrap();
    assert!(!out_of_range.applied.contains_key(&key("radio.rx.c0.frequency_hz")));
    assert_eq!(out_of_range.rejected.len(), 1);
    assert!(out_of_range.rejected[0].reason.starts_with("RM-8: 7000000000"));
    let absent_channel = radio.coerce(&request(&[("radio.rx.c2.gain_db", eq(Scalar::from(0)))])).unwrap();
    assert_eq!(absent_channel.rejected.len(), 1);
    assert_eq!(absent_channel.rejected[0].reason, "RM-4: no such channel c2; the radio's rx channels are c0 to c1");

    let tie = radio.coerce(&request(&[("radio.rx.c0.gain_db", eq(Scalar::try_from(20.25).unwrap()))])).unwrap();
    assert_eq!(tie.applied[&key("radio.rx.c0.gain_db")], Value::num(20.0).unwrap());

    let ideal = MockRadio::from_binding(&binding("ideal")).unwrap();
    let integer_rate = ideal.coerce(&request(&[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(19_500_000.0).unwrap()))])).unwrap();
    assert_eq!(integer_rate.applied[&key("radio.rx.s0.sample_rate_hz")], Value::num(19_500_000.0).unwrap());
    let fractional_rate = ideal.coerce(&request(&[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0 / 3.0).unwrap()))])).unwrap();
    assert_eq!(fractional_rate.rejected.len(), 1);
    let bad_antenna = radio.coerce(&request(&[("radio.rx.c0.antenna", eq(Scalar::from("J1".to_owned())))])).unwrap();
    assert_eq!(bad_antenna.rejected.len(), 1);

    let rx_over_budget = radio.coerce(&request(&[("radio.rx.c1.stream", eq(Scalar::from(0))), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(200_000_000.0).unwrap()))])).unwrap();
    assert_eq!(rx_over_budget.rejected.len(), 1);
    assert_eq!(rx_over_budget.rejected[0].key, key("radio.rx.s0.sample_rate_hz"));
}

#[test]
fn mr_06_a_value_within_a_relative_1e_12_of_a_grid_value_is_that_value() {
    // RM-8: the grid value is applied exactly and nothing is recorded; 1e-9 off is still coerced. The `x3xx` rate and frequency grids and `ideal`'s whole hertz.
    let radio = MockRadio::from_binding(&binding("x3xx")).unwrap();
    let ask = |radio: &MockRadio, name: &str, value: f64| radio.coerce(&request(&[(name, eq(Scalar::try_from(value).unwrap()))])).unwrap();
    let (rate_key, grid_rate) = (key("radio.rx.s0.sample_rate_hz"), 200e6 / 11.0);
    let computed = 1.0 / (11.0 / 200e6);
    assert_ne!(computed, grid_rate, "the request is 1 ulp off the grid value");
    let report = ask(&radio, "radio.rx.s0.sample_rate_hz", computed);
    assert_eq!(report.applied[&rate_key], Value::num(grid_rate).unwrap());
    assert!(report.coercions.is_empty() && report.rejected.is_empty(), "{report:?}");
    let report = ask(&radio, "radio.rx.s0.sample_rate_hz", grid_rate * (1.0 + 1e-9));
    assert_eq!(report.applied[&rate_key], Value::num(grid_rate).unwrap());
    assert_eq!(report.coercions.len(), 1, "{report:?}");
    assert_eq!(report.coercions[0].requested, Value::num(grid_rate * (1.0 + 1e-9)).unwrap());
    let (frequency_key, frequency) = (key("radio.rx.c0.frequency_hz"), 1.0e9 * (1.0 + 1e-13));
    let report = ask(&radio, "radio.rx.c0.frequency_hz", frequency);
    assert_ne!(frequency, 1.0e9);
    assert_eq!(report.applied[&frequency_key], Value::num(1.0e9).unwrap());
    assert!(report.coercions.is_empty(), "{report:?}");
    assert_eq!(ask(&radio, "radio.rx.c0.frequency_hz", 1.0e9 + 0.25).coercions.len(), 1, "a quarter hertz is 2.5e-10 off");
    // `ideal` takes whole hertz: a rate a hair off one is that hertz, half a hertz is refused.
    let ideal = MockRadio::from_binding(&binding("ideal")).unwrap();
    let report = ask(&ideal, "radio.rx.s0.sample_rate_hz", 1_000_000.0 * (1.0 + 1e-13));
    assert_eq!(report.applied[&rate_key], Value::num(1_000_000.0).unwrap());
    assert!(report.coercions.is_empty() && report.rejected.is_empty(), "{report:?}");
    assert_eq!(ask(&ideal, "radio.rx.s0.sample_rate_hz", 1_000_000.5).rejected.len(), 1);
}

#[test]
fn mr_06_coerce_is_pure() {
    let radio = MockRadio::from_binding(&binding("ideal")).unwrap();
    let req = request(&[("radio.rx.c0.frequency_hz", eq(Scalar::try_from(2_400_000_000.0).unwrap()))]);
    let first = radio.coerce(&req).unwrap();
    let second = radio.coerce(&req).unwrap();
    assert_eq!(first, second);
    assert_eq!(radio.instance().sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()]["rx_blocks"], 0);
}

#[test]
fn mr_07_prepare_cases() {
    let harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[], &[], None);
    let handles = harness.clocks.declared_sample_clocks();
    assert_eq!(handles.len(), 2);
    assert_eq!(handles[0].root_ticks_per_tick(), Rational::new(1000, 1).unwrap());
    assert_eq!(handles[1].root_ticks_per_tick(), Rational::new(1000, 1).unwrap());

    let mut second = Harness::new("ideal", &[], &[], &[], None);
    let context = {
        let mut ctx = PrepareContext::testing(
            EventSource::Node { node: rid(SOURCE_ROOT.with(std::cell::Cell::get)) },
            second.auth.clone(),
            second.clocks.clone(),
            second.events.clone(),
            second.actions.clone(),
            Arc::new(RefusingSubmitter),
        );
        ctx.run = RunId::from_string("second-prepare-test".to_owned());
        ctx.environment = Arc::new(BTreeMap::new());
        ctx.inputs = Arc::new(Inputs);
        ctx.host_budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 5_000_000_000)).unwrap();
        ctx
    };
    let fragment = Fragment {
        id: Ident::parse("radio").unwrap(),
        instance: module_ref(),
        role: Role::Provider,
        content: serde_json::json!({ "selector": {}, "requested": request(&[("radio.rx.c0.stream", eq(Scalar::from(-1))), ("radio.tx.c0.stream", eq(Scalar::from(-1)))]) }),
    };
    let result = second.mock.prepare(&fragment, context);
    let Err(error) = result else { panic!("a second prepare was accepted") };
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::Rejected);
    assert!(error.message.starts_with("MR-7: "));
    second.mock.cleanup();
    let context = {
        let mut ctx = PrepareContext::testing(
            EventSource::Node { node: rid(SOURCE_ROOT.with(std::cell::Cell::get)) },
            second.auth.clone(),
            second.clocks.clone(),
            second.events.clone(),
            second.actions.clone(),
            Arc::new(RefusingSubmitter),
        );
        ctx.run = RunId::from_string("prepare-after-cleanup-test".to_owned());
        ctx.environment = Arc::new(BTreeMap::new());
        ctx.inputs = Arc::new(Inputs);
        ctx.host_budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 5_000_000_000)).unwrap();
        ctx
    };
    let Err(error) = second.mock.prepare(&fragment, context) else { panic!("cleanup allowed a second prepare") };
    assert!(error.message.starts_with("MR-7: prepare was already called"));

    let Err(error) = Harness::new_with_options(
        "x3xx",
        &[("radio.rx.c1.stream", eq(Scalar::from(0))), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(200_000_000.0).unwrap()))],
        &[],
        &[],
        None,
        ExecutionClass::Simulation,
        Rational::new(1_000_000_000, 1).unwrap(),
        0,
        "rx0",
    ) else {
        panic!("a rejected Requested was prepared")
    };
    assert!(error.message.starts_with("MR-7: rejected requests:"));

    let Err(error) = Harness::new_with_options("ideal", &[("radio.rx.c0.stream", eq(Scalar::from(0)))], &[], &[], None, ExecutionClass::Simulation, Rational::new(3, 2).unwrap(), 0, "rx0") else {
        panic!("a non-integer root was accepted")
    };
    assert!(error.message.contains("primary root rate is not an integer"));

    let Err(error) = Harness::new_with_options(
        "ideal",
        &[("radio.rx.c0.stream", eq(Scalar::from(0)))],
        &[],
        &[],
        Some((BackPressure::DropOldest, 1)),
        ExecutionClass::Simulation,
        Rational::new(1_000_000_000, 1).unwrap(),
        0,
        "tx",
    ) else {
        panic!("a non-rx endpoint was accepted")
    };
    assert!(error.message.contains("only this fragment's rx port"));

    let Err(error) = Harness::new_with_options(
        "ideal",
        &[("radio.rx.c0.stream", eq(Scalar::from(0)))],
        &[],
        &[],
        Some((BackPressure::Block, 1)),
        ExecutionClass::Simulation,
        Rational::new(1_000_000_000, 1).unwrap(),
        1,
        "rx0",
    ) else {
        panic!("a Block link beside another on one port was accepted")
    };
    assert_eq!(error.message, "RM-38: a Block link must be its receive stream's only link");
    // RM-38: a sole `Block` link on the port is admitted.
    assert!(
        Harness::new_with_options(
            "ideal",
            &[("radio.rx.c0.stream", eq(Scalar::from(0)))],
            &[],
            &[],
            Some((BackPressure::Block, 1)),
            ExecutionClass::Simulation,
            Rational::new(1_000_000_000, 1).unwrap(),
            0,
            "rx0",
        )
        .is_ok(),
        "a sole Block link is admitted"
    );

    let result = Harness::new_with_class("ideal", &[], &[], &[], None, ExecutionClass::RealtimeEmulation);
    let Err(error) = result else { panic!("a non-Simulation execution class was accepted") };
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::Unsupported);
}

#[test]
fn mr_07_prepare_reports_the_coercions_coerce_reported() {
    let h = Harness::new("x3xx", &[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(19_500_000.0).unwrap()))], &[], &[], None);
    let radio = MockRadio::from_binding(&binding("x3xx")).unwrap();
    let report = radio.coerce(&request(&[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(19_500_000.0).unwrap()))])).unwrap();
    assert_eq!(report.applied[&key("radio.rx.s0.sample_rate_hz")], Value::num(20_000_000.0).unwrap());
    assert_eq!(h.prepare_coercions, report.coercions);
}

#[test]
fn mr_08_effective_holds_one_channel_and_its_stream_rate() {
    let selector = [("rx", Value::from(1)), ("tx", Value::from(0))];
    let harness = Harness::new("ideal", &[], &selector, &[], None);
    let expected: BTreeSet<Key> = ["radio.rx.c0.frequency_hz", "radio.rx.c0.gain_db", "radio.rx.c0.antenna", "radio.rx.c0.stream", "radio.rx.s0.sample_rate_hz"].into_iter().map(key).collect();
    assert_eq!(harness.effective.keys().cloned().collect::<BTreeSet<_>>(), expected);
    assert_eq!(layout_support::effective(&harness.effective, "radio.rx.c0.frequency_hz"), &Value::num(1.0e9).unwrap());
    assert_eq!(layout_support::effective(&harness.effective, "radio.rx.c0.stream"), &Value::from(0));
}

#[test]
fn mr_11_start_cases() {
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut harness = Harness::new("x3xx", &constraints, &[], &[], Some((BackPressure::DropOldest, 8)));
    harness.mock.arm().unwrap();
    assert!(harness.mock.start(Some(TimePoint::new(ROOT, 1_999_999_999))).unwrap_err().message.contains("ezsdr.time.start_lead_ns"));
    let early = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!(early.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::LATE_COMMAND).count(), 1);
    let late = early.iter().find(|event| event.kind.as_str() == ezsdr_radio::kinds::LATE_COMMAND).unwrap();
    assert_eq!(late.source, node_src("mock"));
    assert_eq!(late.time, TimePoint::new(ROOT, 0));
    assert_eq!(late.payload, serde_json::json!({ "requested": TimePoint::new(ROOT, 1_999_999_999) }), "nothing starts, so no instant is told");
    harness.mock.start(Some(TimePoint::new(ROOT, 2_000_000_000))).unwrap();
    // RM-25: the receive segment begins at T0, its SampleClock registered at its first block,
    // published once its last sample, at 2 ms, has passed.
    assert!(harness.clocks.sample_clock_records().iter().all(|record| record.stream() != Some(&rid("mock/rx/s0"))));
    harness.step(2_001_999_000).unwrap();
    assert!(harness.clocks.sample_clock_records().iter().all(|record| record.stream() != Some(&rid("mock/rx/s0"))));
    harness.step(2_002_000_001).unwrap();
    let clocks = harness.clocks.sample_clock_records();
    assert_eq!(clocks.iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).unwrap().origin, TimePoint::new(ROOT, 2_000_000_000));
    assert_eq!(clocks.iter().find(|record| record.stream() == Some(&rid("mock/tx/s0"))).unwrap().origin, TimePoint::new(ROOT, 0));
    let mut no_link = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[], &[], None);
    no_link.mock.arm().unwrap();
    assert_eq!(no_link.clocks.sample_clock_records().iter().filter_map(|record| Some(record.stream()?.path())).collect::<Vec<_>>(), ["mock/tx/s0"]);
    no_link.mock.start(Some(TimePoint::new(ROOT, 2_000_000_000))).unwrap();
    assert_eq!(no_link.clocks.sample_clock_records().iter().filter_map(|record| Some(record.stream()?.path())).collect::<Vec<_>>(), ["mock/tx/s0"]);
}

#[test]
fn mr_05_a_layout_without_receive_channels_opens_no_receive_stream() {
    // A `tx`-only layout has no receive key, port or SampleClock (RM-29, RM-30).
    let mut harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[("rx", Value::List(Vec::new())), ("tx", Value::List(vec![Scalar::from("0:A:ubx:0")]))], &[], None);
    assert!(!harness.effective.contains_key(&key("radio.rx.c0.stream")));
    assert_eq!(layout_support::effective(&harness.effective, "radio.tx.c0.stream"), &Value::from(0));
    assert!(harness.mock.instance().tree.ports.is_empty());
    harness.mock.arm().unwrap();
    harness.mock.start(Some(TimePoint::new(ROOT, 2_000_000_000))).unwrap();
    harness.step(2_002_000_001).unwrap();
    assert!(harness.clocks.sample_clock_records().iter().all(|record| record.stream() != Some(&rid("mock/rx/s0"))));
}

#[test]
fn mr_12_block_lengths() {
    let mut harness = Harness::new("ideal", &[], &[("block_len_jitter", Value::from(true))], &[], Some((BackPressure::DropOldest, 64)));
    harness.arm_start(0).unwrap();
    harness.step(25_000_000).unwrap();
    let mut sizes = Vec::new();
    let mut starts = Vec::new();
    while let Some((block, _)) = harness.link.as_ref().unwrap().receive() {
        sizes.push(block.header().len);
        starts.push(block.header().first_sample_time.ticks_in(block.header().first_sample_time.domain()).unwrap());
    }
    assert!(!sizes.is_empty());
    assert!(sizes.iter().all(|size| (1..=4000).contains(size)));
    let mut sample = 0;
    for (start, len) in starts.iter().zip(&sizes) {
        assert_eq!(*start, sample);
        sample += i64::from(*len);
    }

    let mut plain = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    plain.arm_start(0).unwrap();
    plain.step(25_000_000).unwrap();
    let plain_sizes: Vec<_> = std::iter::from_fn(|| plain.link.as_ref().unwrap().receive().map(|(b, _)| b)).map(|block| block.header().len).collect();
    assert!(!plain_sizes.is_empty());
    assert!(plain_sizes.iter().all(|size| *size == 2000));

    let mut other_seed = Harness::new("ideal", &[], &[("block_len_jitter", Value::from(true))], &[("sim.seed", serde_json::json!(8))], Some((BackPressure::DropOldest, 64)));
    other_seed.arm_start(0).unwrap();
    other_seed.step(25_000_000).unwrap();
    let other_sizes: Vec<_> = std::iter::from_fn(|| other_seed.link.as_ref().unwrap().receive().map(|(b, _)| b)).map(|block| block.header().len).collect();
    assert_ne!(sizes, other_sizes);
}

#[test]
fn mr_12_jitter_draws_belong_to_blocks_after_a_receive_cut() {
    let env = [("sim.seed", serde_json::json!(7)), ("sim.faults", serde_json::json!([{ "at_ns": 3_100_000, "fault": "rx_overflow", "target": "radio" }]))];
    let selector = [("block_len_jitter", Value::from(true))];
    let mut harness = Harness::new("x3xx", &[], &selector, &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_003_100_000).unwrap();
    let mut rng = ezsdr_sim::SimRng::new(7, "mock/rx/s0");
    let first_len = 1 + rng.below(4_000) as i64;
    let second_len = 1 + rng.below(4_000) as i64;
    let third_len = 1 + rng.below(4_000) as i64;
    let fault_sample = 3_100;
    // To the end of the third block, the one at the restart sample (RM-17: G + w after the fault), and not into the fourth.
    harness.step(2_000_000_000 + (fault_sample + gap_samples() + third_len) * 1_000).unwrap();
    let blocks: Vec<_> = std::iter::from_fn(|| harness.link.as_ref().unwrap().receive().map(|(b, _)| b)).collect();
    assert!(first_len < fault_sample && first_len + second_len > fault_sample);
    assert_eq!(blocks.len(), 3);
    assert_eq!(i64::from(blocks[0].header().len), first_len);
    assert_eq!(i64::from(blocks[1].header().len), fault_sample - first_len);
    assert_eq!(blocks[2].header().first_sample_time.ticks_in(blocks[2].header().first_sample_time.domain()).unwrap(), fault_sample + gap_samples());
    assert_eq!(i64::from(blocks[2].header().len), third_len);
}

#[test]
fn mr_13_ramp_values() {
    let mut harness = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &[("rx_test_pattern", Value::from("ramp".to_owned()))], &[], Some((BackPressure::DropOldest, 4)));
    harness.arm_start(0).unwrap();
    harness.step(1_999_001).unwrap();
    let block = harness.link.as_ref().unwrap().receive().unwrap().0;
    assert_eq!(block.buffer().memory_domain, ezsdr_hostmem::HOST_MEMORY);
    let bytes = block.host_bytes().unwrap();
    let bits_at = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    // The device's lattice (MR-13): re = D(k) = k * fl32(1/32767), im = D(512 c) with c the block position; D(1) = 0x38000100, D(2) = 0x38800100, D(512) = 0x3c800100 (literals).
    assert_eq!(bits_at(0), 0);
    assert_eq!(bits_at(4), 0);
    assert_eq!(bits_at(8), 0x3800_0100);
    assert_eq!(bits_at(12), 0);
    assert_eq!(bits_at(16), 0x3880_0100);
    assert_eq!(bits_at(20), 0);
    assert_eq!(bits_at(16_000), 0);
    assert_eq!(bits_at(16_004), 0x3c80_0100);
    assert_eq!(bits_at(16_008), 0x3800_0100);
    assert_eq!(bits_at(16_012), 0x3c80_0100);

    let mut zero = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], &[], Some((BackPressure::DropOldest, 4)));
    zero.arm_start(0).unwrap();
    zero.step(1_999_001).unwrap();
    let block = zero.link.as_ref().unwrap().receive().unwrap().0;
    assert_eq!(block.buffer().memory_domain, ezsdr_hostmem::HOST_MEMORY);
    assert!(block.host_bytes().unwrap().iter().all(|byte| *byte == 0));
}

#[test]
fn mr_14_blocks_appear_when_their_last_sample_has_occurred() {
    let pending_faults = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 5_000_000, "fault": "rx_overflow", "target": "radio" }
        ]),
    )];
    let mut before_start = Harness::new("ideal", &[], &[], &pending_faults, None);
    before_start.step(0).unwrap();
    assert_eq!(before_start.auth.next_due(), None);

    let mut harness = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 4)));
    harness.arm_start(0).unwrap();
    assert_eq!(harness.auth.next_due(), Some(TimePoint::new(ROOT, 1_999_001)));
    harness.step(1_999_000).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().queued(), 0);
    assert_eq!(harness.auth.advance_to(TimePoint::new(ROOT, 1_999_001)).unwrap(), 1);
    harness.mock.step(TimePoint::new(ROOT, 1_999_001)).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().receive().unwrap().0.header().len, 2000);
    assert_eq!(harness.auth.next_due(), Some(TimePoint::new(ROOT, 3_999_001)));
}

/// RM-13 outside channel mode (the case that was accepted before RM-13's shared check): bytes absent, of another length and non-finite are each refused at receipt.
#[test]
fn rm_13_waveform_bytes_are_refused_at_receipt_outside_channel_mode() {
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    let stored = |bytes: Vec<u8>| {
        let mut reference = waveform(2);
        reference.hash = ContentHash::of_bytes(&bytes);
        ZEROS.lock().unwrap().insert(reference.hash.clone(), bytes.into());
        reference
    };
    let mut absent = waveform(2);
    absent.hash = ContentHash::of_bytes(b"never stored");
    let mut short = stored(vec![0; 8]);
    short.size_bytes = 16;
    let mut nan = f32::NAN.to_le_bytes().to_vec();
    nan.extend_from_slice(&0f32.to_le_bytes());
    nan.extend_from_slice(&[0; 8]);
    let not_finite = stored(nan);
    for waveform in [absent, short, not_finite] {
        let mut action = tx_action(domain, 2_010_000, 2, false, LatePolicy::SendAsapAndFlag);
        if let Action::TxBurst { waveform: slot, .. } = &mut action {
            *slot = waveform.into();
        }
        harness.actions.push(action);
    }
    harness.step(0).unwrap();
    let rows = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()];
    let reasons: Vec<_> = rows.as_array().unwrap().iter().map(|row| row["reason"].as_str().unwrap()).collect();
    assert_eq!(reasons, ["RM-13: the burst's waveform has no bytes", "RM-13: the waveform's bytes do not have its size_bytes", "RM-13: a waveform sample is not finite"]);
}

/// MR-32, RM-13: a generated burst's bytes come in the Dispatched, not from the Run's inputs; the same checks run on them.
#[test]
fn mr_32_a_burst_reads_a_generated_waveform_from_the_dispatched() {
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    let generated = |bytes: Vec<u8>| GeneratedWaveform::new(bytes);
    let burst = |w: &GeneratedWaveform| {
        let mut action = tx_action(domain, 2_010_000, 2, false, LatePolicy::SendAsapAndFlag);
        if let Action::TxBurst { waveform, .. } = &mut action {
            *waveform = w.reference();
        }
        action
    };
    let rejected = |harness: &Harness| harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()].as_array().cloned().unwrap_or_default();
    let good = generated(vec![0; 16]);
    harness.actions.push_generated(burst(&good), Some(good.clone()));
    harness.step(0).unwrap();
    assert!(rejected(&harness).is_empty(), "{:?}", rejected(&harness));
    let mut nan = f32::NAN.to_le_bytes().to_vec();
    nan.extend_from_slice(&[0; 12]);
    let not_finite = generated(nan);
    harness.actions.push_generated(burst(&not_finite), Some(not_finite.clone()));
    let missing = generated(vec![0; 16]);
    harness.actions.push_generated(burst(&missing), None);
    // An empty waveform reaches the Provider (the Kernel never judges a length): the Provider refuses it at receipt.
    let empty = generated(Vec::new());
    harness.actions.push_generated(burst(&empty), Some(empty.clone()));
    harness.step(0).unwrap();
    let reasons: Vec<String> = rejected(&harness).iter().map(|row| row["reason"].as_str().unwrap().to_owned()).collect();
    assert_eq!(reasons.len(), 3, "{reasons:?}");
    assert_eq!(&reasons[..2], ["RM-13: a waveform sample is not finite", "RM-13: the burst's waveform has no bytes"]);
    assert_eq!(reasons[2], "MR-16: target, clock, waveform size, channel count or metadata is invalid", "an empty waveform is refused at receipt");
}

/// MR-32, SC-29a, RS-44c: a burst's record carries the waveform's length in samples per channel and the hash of its bytes: an input's in every mode, a generated waveform's when the Kernel wrote it.
#[test]
fn mr_32_a_burst_records_its_waveform_length_and_hash() {
    // Two channels on one stream: `size_bytes / 8` or samples x channels would read 200, not the 100 samples per channel.
    let mut harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(0)))], &[], &[], None);
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    let input = waveform(200);
    let input_hash = input.hash.clone();
    let mut action = tx_action(domain, 2_010_000, 200, false, LatePolicy::SendAsapAndFlag);
    if let Action::TxBurst { waveform, .. } = &mut action {
        *waveform = input.into();
    }
    harness.actions.push(action);
    let bytes: Vec<u8> = (0..1_600_u32).map(|i| (i % 251) as u8).collect();
    let with_hash = GeneratedWaveform::new(bytes.clone());
    let without_hash = GeneratedWaveform::new(bytes.clone());
    let burst = |at: i64, reference: WaveformRef| {
        let mut action = tx_action(domain, at, 1, false, LatePolicy::SendAsapAndFlag);
        if let Action::TxBurst { waveform, .. } = &mut action {
            *waveform = reference;
        }
        action
    };
    let hashed = WaveformRef::Generated { size_bytes: 1_600, hash: Some(ContentHash::of_bytes(&bytes)) };
    harness.actions.push_generated(burst(2_010_400, hashed), Some(with_hash));
    harness.actions.push_generated(burst(2_010_800, without_hash.reference()), Some(without_hash));
    harness.step(0).unwrap();
    harness.step(2_100_000_000).unwrap();
    let records = bursts(&harness);
    assert_eq!(records.len(), 3, "{records:?}");
    assert_eq!(records.iter().map(|r| (r.samples, r.waveform_len)).collect::<Vec<_>>(), [(100, Some(100)), (100, Some(100)), (100, Some(100))], "samples per channel");
    assert_eq!(records[0].waveform_hash, Some(input_hash), "an input's hash, in every mode (Q4)");
    assert_eq!(records[1].waveform_hash, Some(ContentHash::of_bytes(&bytes)), "the hash the Kernel wrote");
    assert_eq!(records[2].waveform_hash, None, "count: the Kernel wrote none");
}

/// The input a test's burst names, to change what it declares.
fn input_mut(waveform: &mut WaveformRef) -> &mut InputRef {
    match waveform {
        WaveformRef::Input { artifact } => artifact,
        _ => panic!("this burst names an input"),
    }
}

/// RM-13: invalid metadata and an absent waveform get the metadata refusal, as the UHD Module's: the same first refusal on both Providers.
#[test]
fn rm_13_the_metadata_refusal_comes_before_the_waveform_bytes() {
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    let mut action = tx_action(domain, 2_010_000, 2, false, LatePolicy::SendAsapAndFlag);
    if let Action::TxBurst { waveform, metadata, .. } = &mut action {
        input_mut(waveform).hash = ContentHash::of_bytes(b"never stored");
        metadata.insert(key("test.tag"), Value::from(true));
    }
    harness.actions.push(action);
    harness.step(0).unwrap();
    let rows = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()];
    let reasons: Vec<_> = rows.as_array().unwrap().iter().map(|row| row["reason"].as_str().unwrap()).collect();
    assert_eq!(reasons, ["MR-16: target, clock, waveform size, channel count or metadata is invalid"]);
}

#[test]
fn mr_16_burst_refusals() {
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    let mut wrong_target = tx_action(domain, 2_010_000, 2, false, LatePolicy::SendAsapAndFlag);
    if let Action::TxBurst { target, .. } = &mut wrong_target {
        *target = tgt("mock/rx/s0");
    }
    harness.actions.push(wrong_target);
    harness.actions.push(tx_action(ROOT, 2_010_000, 2, false, LatePolicy::SendAsapAndFlag));
    let mut bad_size = tx_action(domain, 2_010_000, 2, false, LatePolicy::SendAsapAndFlag);
    if let Action::TxBurst { waveform, .. } = &mut bad_size {
        input_mut(waveform).size_bytes = 7;
    }
    harness.actions.push(bad_size);
    let mut metadata = tx_action(domain, 2_010_000, 2, false, LatePolicy::SendAsapAndFlag);
    if let Action::TxBurst { metadata, .. } = &mut metadata {
        metadata.insert(key("test.tag"), Value::from(true));
    }
    harness.actions.push(metadata);
    let mut too_long = tx_action(domain, 2_010_000, 1, false, LatePolicy::SendAsapAndFlag);
    if let Action::TxBurst { waveform, repeat, .. } = &mut too_long {
        input_mut(waveform).size_bytes = 4_294_967_296 * 8; // one over a host radio's 2^32 - 1 (RM-29)
        *repeat = true;
    }
    harness.actions.push(too_long);
    harness.actions.push(tx_action(domain, 2_010_000, 2, false, LatePolicy::SendAsapAndFlag));
    harness.actions.push(tx_action(domain, 2_010_000, 2, false, LatePolicy::SendAsapAndFlag));
    harness.step(0).unwrap();
    let rows = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()];
    assert_eq!(rows.as_array().unwrap().len(), 6);
    let reasons: Vec<_> = rows.as_array().unwrap().iter().map(|row| row["reason"].as_str().unwrap()).collect();
    assert!(reasons.iter().all(|reason| reason.starts_with("MR-16:")));
    // An odd repeat is no refusal on a host radio (alignment 1, RM-29); a waveform over a burst's 2^32 - 1 samples is, by the burst gate that precedes the repeat limits.
    assert!(reasons[4].contains("more samples than a burst can hold"));
    assert!(reasons[3].contains("metadata"));
    // MR-29: each refusal at receipt names the Action it answers (ids 1.. in push order).
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    let answered: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.payload["action"].clone()).collect();
    assert_eq!(answered[..3], [1, 2, 3], "{answered:?}");

    let mut no_tx = Harness::new("ideal", &[], &[], &[], None);
    no_tx.arm_start(0).unwrap();
    no_tx.actions.push(tx_action(ROOT, 0, 2, false, LatePolicy::SendAsapAndFlag));
    no_tx.step(0).unwrap();
    assert!(no_tx.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()][0]["reason"].as_str().unwrap().starts_with("MR-16:"));

    let mut before_sync = tx_harness("x3xx");
    before_sync.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&before_sync);
    before_sync.actions.push(tx_action(domain, 0, 2, false, LatePolicy::SendAsapAndFlag));
    before_sync.step(0).unwrap();
    assert!(before_sync.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()][0]["reason"].as_str().unwrap().starts_with("MR-16:"));

    let mut overlap = tx_harness("ideal");
    overlap.arm_start(0).unwrap();
    let domain = tx_domain(&overlap);
    overlap.actions.push(tx_action(domain, 0, 4_000, false, LatePolicy::SendAsapAndFlag));
    overlap.step(0).unwrap();
    overlap.actions.push(tx_action(domain, 1_999, 2, false, LatePolicy::SendAsapAndFlag));
    overlap.step(0).unwrap();
    let rejected = &overlap.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()];
    assert_eq!(rejected.as_array().unwrap().len(), 1);
    assert!(rejected[0]["reason"].as_str().unwrap().contains("overlaps an accepted booking"));

    let mut moved_duplicate = tx_harness("ideal");
    moved_duplicate.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&moved_duplicate);
    moved_duplicate.actions.push(tx_action(domain, 2_001_000, 2, false, LatePolicy::SendAsapAndFlag));
    moved_duplicate.actions.push(tx_action(domain, 2_000_000, 2, false, LatePolicy::SendAsapAndFlag));
    moved_duplicate.step(2_001_000_000).unwrap();
    // The late burst (B) moves to the first free sample, past the on-time A that holds its ordinary start (S6): it is not refused.
    assert!(moved_duplicate.mock.instance().sections.get(&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()).is_none_or(|rows| rows.as_array().unwrap().is_empty()));
    let events = moved_duplicate.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    let moves: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
    assert_eq!(moves.len(), 1);
    assert!(moves.iter().all(|event| event.payload["outcome"] == "send_asap" && event.source == node_src("mock/tx/s0") && event.time.domain() == domain));
    assert_eq!(events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count(), 0);

    let mut x3xx_move = tx_harness("x3xx");
    x3xx_move.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&x3xx_move);
    x3xx_move.actions.push(tx_action(domain, 2_003_000, 2, false, LatePolicy::SendAsapAndFlag));
    x3xx_move.actions.push(tx_action(domain, 2_000_000, 2, false, LatePolicy::SendAsapAndFlag));
    x3xx_move.step(2_001_000_000).unwrap();
    x3xx_move.step(2_004_001_000).unwrap();
    let records: Vec<ezsdr_kernel::stream::BurstRecord> =
        x3xx_move.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap().iter().cloned().map(serde_json::from_value).collect::<Result<_, _>>().unwrap();
    assert_eq!(records.len(), 2, "the x3xx front moves B after A instead of refusing it");
    assert_eq!(records[1].target, TimePoint::new(domain, 2_003_019));
    assert_eq!(records[1].requested_target, Some(TimePoint::new(domain, 2_000_000)));
    let events = x3xx_move.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    let moved = events.iter().find(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).unwrap();
    assert_eq!(moved.payload["outcome"], "send_asap");
    // The late-by is the policy's own (RM-17), with no handed front to measure against (5b-2a removed it).
    assert_eq!(moved.payload["late_by_ns"], 3_000_000);
    assert_eq!(moved.payload["target"], serde_json::to_value(TimePoint::new(domain, 2_000_000)).unwrap());
    assert_eq!(events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count(), 0);
}

#[test]
fn mr_17_x3xx_moved_start_overlap_still_refuses() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.step(t0).unwrap();
    // C is received after its target, so its move lands in the open repeat's span: it is refused, not placed.
    harness.actions.push(tx_action(domain, 2_003_000, 2, false, LatePolicy::SendAsapAndFlag));
    harness.step(2_004_500_000).unwrap();

    let rejected = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()];
    assert_eq!(rejected.as_array().unwrap().len(), 1, "the x3xx move still reaches the overlap refusal");
    assert!(rejected[0]["reason"].as_str().unwrap().contains("overlaps an accepted booking"));
    assert!(harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap().is_empty());
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let moved = events.iter().find(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).unwrap();
    assert_eq!(moved.payload["outcome"], "refused");
    assert_eq!(moved.payload["late_by_ns"], 3_500_000);
    assert_eq!(moved.payload["target"], serde_json::to_value(TimePoint::new(domain, 2_003_000)).unwrap());
}

/// D2'' counts earlier receipt order, even at the same instant; Vision §59 permits Mock to be stricter than UHD.
/// S1 (Mock): a booking whose region meets an accepted repeat's is refused at receipt, whether it is received in the same step or a later one, and nothing is moved.
#[test]
fn mr_16_s1_a_booking_meeting_an_accepted_repeat_is_refused_at_receipt() {
    let t0 = 2_000_000_000;
    for (case, same_step) in [("same step", true), ("separate step", false)] {
        let mut harness = tx_harness("x3xx");
        harness.arm_start(t0).unwrap();
        let domain = tx_domain(&harness);
        harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::SendAsapAndFlag));
        if same_step {
            harness.actions.push(tx_action(domain, 2_003_000, 2_000, false, LatePolicy::SendAsapAndFlag));
            harness.step(t0).unwrap();
        } else {
            harness.step(t0).unwrap();
            harness.actions.push(tx_action(domain, 2_003_000, 2_000, false, LatePolicy::SendAsapAndFlag));
            harness.step(t0).unwrap();
        }
        let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let refused: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.payload["action"].clone()).collect();
        assert_eq!(refused, [serde_json::json!(2)], "{case}: the second receipt is refused by id");
        assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{case}: a refusal moves nothing: {events:?}");
    }
}

/// RM-14 (stage 4a): the Mock declares the 5 ms lead a Session admits with, and places and judges lateness with its device lead, the declared
/// lead less the 3 ms delivery allowance (2 ms), as the UHD Module does. A burst received at T0 + 1 ms (transmit sample 2 001 000 at 1 MS/s) is on
/// time from sample 2 003 000, 3 ms ahead: the declared lead as a device lead would make 2 003 000 and 2 004 000 late, and a lead of 0 would not
/// make 2 002 999 late.
#[test]
fn s4a_the_mock_places_at_the_device_lead_and_admits_at_the_declared_lead() {
    let radio = MockRadio::from_binding(&binding("x3xx")).unwrap();
    assert_eq!(radio.instance().min_command_lead.unwrap().ticks_in(ClockDomainId::HOST_MONOTONIC).unwrap(), 5_000_000);
    for policy in [LatePolicy::SendAsapAndFlag, LatePolicy::DropAndFlag] {
        for (target, late) in [(2_004_000, false), (2_003_000, false), (2_002_999, true), (2_002_000, true)] {
            let mut harness = tx_harness("x3xx");
            harness.arm_start(2_000_000_000).unwrap();
            let domain = tx_domain(&harness);
            harness.actions.push(tx_action(domain, target, 2, false, policy));
            harness.step(2_001_000_000).unwrap();
            harness.step(2_010_000_000).unwrap();
            let records: Vec<ezsdr_kernel::stream::BurstRecord> = harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()]
                .as_array()
                .unwrap()
                .iter()
                .cloned()
                .map(serde_json::from_value)
                .collect::<Result<_, _>>()
                .unwrap();
            let events = harness.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            let errors: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
            let case = format!("{policy:?} at {target}");
            assert_eq!(errors.len(), usize::from(late), "{case}: {events:?}");
            match (late, policy) {
                (false, _) => assert_eq!(records.iter().map(|record| record.target).collect::<Vec<_>>(), [TimePoint::new(domain, target)], "{case}"),
                (true, LatePolicy::SendAsapAndFlag) => {
                    assert_eq!(errors[0].payload["outcome"], "send_asap", "{case}");
                    assert_eq!(errors[0].payload["late_by_ns"], (2_003_000 - target) * 1_000, "{case}");
                    assert_eq!(records.iter().map(|record| record.target).collect::<Vec<_>>(), [TimePoint::new(domain, 2_003_000)], "{case}: the first free sample at the device lead");
                }
                (true, _) => {
                    assert_eq!(errors[0].payload["outcome"], "drop", "{case}");
                    assert!(records.is_empty(), "{case}");
                }
            }
        }
    }
}

/// S2 (Mock): a booking at a finite burst's end, or one sample after, is refused at receipt, as is one up to three after; its end + 4 is the first sample it may start at.
#[test]
fn mr_16_s2_a_booking_at_or_one_after_a_finite_burst_s_end_is_refused() {
    let t0 = 2_000_000_000;
    for (target, refused) in [(2_004_000, true), (2_004_003, true), (2_004_004, false)] {
        let mut harness = tx_harness("x3xx");
        harness.arm_start(t0).unwrap();
        let domain = tx_domain(&harness);
        harness.actions.push(tx_action(domain, 2_002_000, 2_000, false, LatePolicy::SendAsapAndFlag));
        harness.step(t0).unwrap();
        harness.actions.push(tx_action(domain, target, 2_000, false, LatePolicy::SendAsapAndFlag));
        harness.step(t0).unwrap();
        let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let rejected = events.iter().any(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED);
        assert_eq!(rejected, refused, "target {target}: {events:?}");
        assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "target {target}: on time");
    }
}

/// RM-22, MR-16 (#95): a burst whose time does not fit the transmit clock is refused at receipt with its id, never a failed Run; the
/// booking received next is served. `harness.step` unwraps the Run's result, so a failed Run fails the test.
#[test]
fn mr_16_a_burst_time_that_does_not_fit_the_clock_is_refused_with_its_id_and_the_run_goes_on() {
    let mut harness = tx_harness("ideal");
    harness.arm_start(0).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().rev().find(|record| record.stream() == Some(&rid("mock/tx/s0"))).unwrap();
    let (domain, origin, ratio) = (record.domain, record.origin.ticks_in(record.root).unwrap(), record.root_ticks_per_tick);
    // The last sample whose instant fits an i64: a burst of 4 starts there and its end does not.
    let last = i64::try_from((i128::from(i64::MAX) - i128::from(origin)) * i128::from(ratio.den()) / i128::from(ratio.num())).unwrap();
    assert!(last < 1 << 62, "the clock's samples are at least two root ticks apart, so 2^62 is past the end: {last}");
    let mut too_many = tx_action(domain, 1_000, 2, false, LatePolicy::SendAsapAndFlag);
    if let Action::TxBurst { waveform, .. } = &mut too_many {
        input_mut(waveform).size_bytes = (u64::from(u32::MAX) + 1) * 8;
    }
    let refused = [
        ("a start that does not fit", tx_action(domain, 1 << 62, 2, false, LatePolicy::SendAsapAndFlag), "MR-16: the burst time overflows the transmit clock"),
        ("a repeat that does not fit", tx_action(domain, 1 << 62, 2, true, LatePolicy::SendAsapAndFlag), "MR-16: the burst time overflows the transmit clock"),
        ("an end that does not fit", tx_action(domain, last, 4, false, LatePolicy::SendAsapAndFlag), "MR-16: the burst time overflows the transmit clock"),
        ("a target whose lead overflows", tx_action(domain, i64::MIN, 2, false, LatePolicy::DropAndFlag), "MR-17: "),
        ("more samples than a burst holds", too_many, "MR-16: the waveform has more samples than a burst can hold"),
    ];
    for (case, action, reason) in &refused {
        harness.actions.push(action.clone());
        harness.step(0).unwrap();
        let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
        assert_eq!(rejected.len(), 1, "{case}: {events:?}");
        assert_eq!(rejected[0].payload["kind"], "tx_burst", "{case}");
        assert!(rejected[0].payload["action"].is_u64(), "{case}: the refusal names its Action: {:?}", rejected[0].payload);
        assert!(rejected[0].payload["reason"].as_str().unwrap().starts_with(reason), "{case}: {:?}", rejected[0].payload);
        // The next booking is judged and served: it overlaps nothing the refusals left behind.
        harness.actions.push(tx_action(domain, 1_000 + 10_000 * rejected[0].payload["action"].as_i64().unwrap(), 2, false, LatePolicy::SendAsapAndFlag));
        harness.step(0).unwrap();
    }
    harness.step(1_000_000_000).unwrap();
    let rows = harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap();
    assert_eq!(rows.len(), refused.len(), "every ordinary booking after a refusal is served: {rows:?}");
    let rejected = harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()].as_array().unwrap();
    assert_eq!(rejected.len(), refused.len(), "only the refusals are recorded: {rejected:?}");
}

/// S7 (Mock): after a Stop at `t`, a booking is refused before `stop_k(t)` and accepted from it (the Stop tail, RM-16).
#[test]
fn mr_25_s7_stop_tail_refuses_until_bound() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(t0).unwrap();
    let record: ezsdr_kernel::stream::BurstRecord = serde_json::from_value(harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()][0].clone()).unwrap();
    assert_eq!((record.samples, record.end), (6_000, BurstEnd::Stop));

    for (target, refused) in [(2_010_000, true), (2_010_001, true), (2_010_002, true), (2_010_003, true), (2_010_004, true), (2_010_005, false)] {
        harness.actions.push(tx_action(domain, target, 2, false, LatePolicy::DropAndFlag));
        harness.step(t0).unwrap();
        let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let rejected = events.iter().any(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED);
        assert_eq!(rejected, refused, "target {target}");
        assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "target {target}: on time or refused");
    }
    harness.step(2_012_004_001).unwrap();
    let records = harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap();
    assert_eq!(records.len(), 2, "the bound's burst is admitted: {records:?}");
    let b: ezsdr_kernel::stream::BurstRecord = serde_json::from_value(records[1].clone()).unwrap();
    assert_eq!(b.target, TimePoint::new(domain, 2_010_005));
}

/// S6 (Mock): a booking late by receipt moves to `first_free(ordinary)`, the first sample past the accepted span it would start in, with one `TIME_ERROR{send_asap}`.
#[test]
fn mr_16_s6_send_asap_moves_past_an_accepted_span() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_002_000, 2_000, false, LatePolicy::DropAndFlag));
    harness.actions.push(tx_action(domain, 2_001_000, 40, false, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "{events:?}");
    let moved: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
    assert_eq!(moved.len(), 1, "{events:?}");
    assert_eq!(moved[0].payload["outcome"], "send_asap");
    assert_eq!(moved[0].payload["target"]["ticks"], 2_001_000, "the requested target is reported, not the moved start");
    assert_eq!(moved[0].payload["starts_at"], serde_json::json!(TimePoint::new(domain, 2_004_004)), "and the start past the other booking");
    harness.step(2_030_000_000).unwrap();
    let records = harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap().clone();
    let moved_burst: ezsdr_kernel::stream::BurstRecord = serde_json::from_value(records.iter().find(|record| record["samples"] == 40).unwrap().clone()).unwrap();
    assert_eq!(moved_burst.target, TimePoint::new(domain, 2_004_004), "the move starts past the accepted span's front");
    assert_eq!(moved_burst.requested_target, Some(TimePoint::new(domain, 2_001_000)), "the record keeps the requested target");
}

/// RM-14, RM-15 (Mock): lateness is decided before overlap, so a late `DropAndFlag` booking whose requested start meets an accepted span
/// is dropped with `TIME_ERROR { drop }`, not refused for overlap.
#[test]
fn mr_16_s6_a_late_drop_and_flag_booking_is_dropped_before_the_overlap_is_judged() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_002_000, 2_000, false, LatePolicy::DropAndFlag));
    harness.actions.push(tx_action(domain, 2_001_990, 40, false, LatePolicy::DropAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let drops: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
    assert_eq!(drops.len(), 1, "{events:?}");
    assert_eq!(drops[0].payload["outcome"], "drop");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "no overlap refusal: {events:?}");
}

/// S6 (Mock, note 47 stage 5 §2 M1): a late `SendAsap` burst whose moved region meets a later booking is placed after that booking,
/// not refused: the chain at 2_009_960 has its front at 2_010_002, which the booking at 2_010_010 meets, so the move jumps to the
/// booking's front, 2_010_010 + 42 = 2_010_052. One `TIME_ERROR{send_asap}`; the booking itself is unchanged.
#[test]
fn mr_16_s6_send_asap_past_a_later_booking_is_placed_after_it() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_009_960, 40, false, LatePolicy::DropAndFlag));
    harness.actions.push(tx_action(domain, 2_010_010, 40, false, LatePolicy::DropAndFlag));
    harness.actions.push(tx_action(domain, 2_001_000, 40, false, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "{events:?}");
    let outcomes: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).map(|event| event.payload["outcome"].clone()).collect();
    assert_eq!(outcomes, [serde_json::json!("send_asap")], "{events:?}");
    harness.step(2_030_000_000).unwrap();
    let moved_burst = bursts(&harness).into_iter().find(|record| record.requested_target.is_some()).unwrap();
    assert_eq!(moved_burst.target, TimePoint::new(domain, 2_010_054), "the move starts past the later booking's front");
    assert_eq!(moved_burst.requested_target, Some(TimePoint::new(domain, 2_001_000)), "the record keeps the requested target");
}

/// RM-16 (F36, timed): a SendAsap booking at 2_010_001 whose start falls only in the Stop's region moves to its end, 2_010_003, with one
/// `TIME_ERROR{send_asap}` whose target is the requested instant. The record keeps the requested target.
#[test]
fn mr_16_timed_send_asap_in_the_stop_region_moves_with_time_error() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(t0).unwrap();
    harness.actions.push(tx_action(domain, 2_010_001, 2, false, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "{events:?}");
    let outcomes: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).map(|event| event.payload["outcome"].clone()).collect();
    assert_eq!(outcomes, [serde_json::json!("send_asap")], "{events:?}");
    harness.step(2_012_004_001).unwrap();
    let moved = bursts(&harness).into_iter().find(|record| record.samples == 2 && record.requested_target.is_some()).unwrap();
    assert_eq!(moved.target, TimePoint::new(domain, 2_010_005), "the move starts at the Stop region's end");
    assert_eq!(moved.requested_target, Some(TimePoint::new(domain, 2_010_001)));
}

fn marked(domain: ClockDomainId, target: i64, repeat: bool, late_policy: LatePolicy, extra: bool) -> Action {
    let mut action = tx_action(domain, target, 2_000, repeat, late_policy);
    let Action::TxBurst { metadata, .. } = &mut action else { unreachable!() };
    metadata.insert(key("radio.tx.start"), Value::Scalar(Scalar::from("on_time")));
    if extra {
        metadata.insert(key("radio.other"), Value::Scalar(Scalar::from("x")));
    }
    action
}

/// The `COMMAND_REJECTED` reasons and the `TIME_ERROR` count since the last call.
fn verdicts(harness: &mut Harness) -> (Vec<String>, usize) {
    let events = harness.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let reasons = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.payload["reason"].as_str().unwrap().to_owned()).collect();
    (reasons, events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).count())
}

/// RM-13, RM-14: the on-time mark is the sole metadata of a timed repeat under `send_asap_and_flag` or a timed finite burst under `drop_and_flag`; anywhere else the burst is refused.
#[test]
fn mr_16_the_on_time_mark_is_for_a_timed_send_asap_repeat_only() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    for (what, action) in [
        ("another key", marked(domain, 2_010_000, true, LatePolicy::SendAsapAndFlag, true)),
        ("a finite burst", marked(domain, 2_010_000, false, LatePolicy::SendAsapAndFlag, false)),
        ("another policy", marked(domain, 2_010_000, true, LatePolicy::DropAndFlag, false)),
    ] {
        harness.actions.push(action);
        harness.step(t0).unwrap();
        let (reasons, _) = verdicts(&mut harness);
        assert!(reasons.len() == 1 && reasons[0].starts_with("MR-16: target, clock"), "{what}: {reasons:?}");
    }
    harness.actions.push_untimed(marked(domain, 2_010_000, true, LatePolicy::SendAsapAndFlag, false));
    harness.step(t0).unwrap();
    let (reasons, _) = verdicts(&mut harness);
    assert!(reasons.len() == 1 && reasons[0].starts_with("MR-16: target, clock"), "untimed: {reasons:?}");
    harness.actions.push(marked(domain, 2_010_000, false, LatePolicy::DropAndFlag, false));
    harness.step(t0).unwrap();
    assert_eq!(verdicts(&mut harness), (Vec::new(), 0), "a finite burst under `send`'s policy takes the mark");
}

/// RM-14: a timed repeat with the mark is taken when it can start at its instant; one sample late it is refused with no `TIME_ERROR`, and nothing is booked.
#[test]
fn rm_14_an_on_time_repeat_that_cannot_start_at_its_instant_is_refused() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    let now = 2_010_000;
    harness.step(t0 + 10_000_000).unwrap();
    verdicts(&mut harness);
    // The first sample on time is the decision instant plus the device lead, 2 ms at 1 MS/s.
    harness.actions.push(marked(domain, now + 1_999, true, LatePolicy::SendAsapAndFlag, false));
    harness.step(t0 + 10_000_000).unwrap();
    assert_eq!(
        verdicts(&mut harness),
        (vec!["RM-14: the transmission cannot start at its instant: the radio is 0.001 ms too late for it; give a later at, or none to start as soon as possible".to_owned()], 0)
    );
    harness.actions.push(marked(domain, now + 2_000, true, LatePolicy::SendAsapAndFlag, false));
    harness.step(t0 + 10_000_000).unwrap();
    assert_eq!(verdicts(&mut harness), (Vec::new(), 0), "on time, and the refused one booked nothing");
}

/// RM-14, RM-16: in the Stop's region an on-time repeat that would be moved past it is refused; one after it is taken.
#[test]
fn rm_16_an_on_time_repeat_in_the_stop_region_is_refused_not_moved() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(t0).unwrap();
    verdicts(&mut harness);
    harness.actions.push(marked(domain, 2_010_001, true, LatePolicy::SendAsapAndFlag, false));
    harness.step(t0).unwrap();
    let (reasons, errors) = verdicts(&mut harness);
    assert!(reasons.len() == 1 && reasons[0].starts_with("RM-14:") && errors == 0, "{reasons:?}, {errors}");
    harness.actions.push(marked(domain, 2_012_000, true, LatePolicy::SendAsapAndFlag, false));
    harness.step(t0).unwrap();
    assert_eq!(verdicts(&mut harness), (Vec::new(), 0), "past the region, at its instant");
}

/// RM-16 (F36, timed): a DropAndFlag booking at 2_010_001 whose start falls in the Stop's region is refused, with no `TIME_ERROR`.
#[test]
fn mr_16_timed_drop_in_the_stop_region_is_refused() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(t0).unwrap();
    harness.actions.push(tx_action(domain, 2_010_001, 2, false, LatePolicy::DropAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!(events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count(), 1, "{events:?}");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{events:?}");
}

/// RM-15 (sequence 1, Mock): an untimed repeat after a Stop starts at the Stop region's end, 2_010_003, with no `TIME_ERROR`.
#[test]
fn mr_16_untimed_repeat_after_stop_starts_at_the_stop_region_end() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(t0).unwrap();
    harness.actions.push_untimed(tx_action(domain, 2_010_000, 2_000, true, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "{events:?}");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{events:?}");
    harness.step(2_030_000_000).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(2_030_000_000).unwrap();
    let repeat = bursts(&harness).into_iter().find(|record| record.target == TimePoint::new(domain, 2_010_005)).unwrap_or_else(|| panic!("{:?}", bursts(&harness)));
    assert_eq!(repeat.target, TimePoint::new(domain, 2_010_005));
    assert_eq!(repeat.requested_target, None);
}

/// RM-15 (sequence 2, Mock): an untimed repeat on a playing repeat is refused with the overlap reason, and no `TIME_ERROR`.
#[test]
fn mr_16_untimed_repeat_on_a_playing_stream_is_refused_without_time_error() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.step(t0).unwrap();
    harness.actions.push_untimed(tx_action(domain, 2_010_000, 2_000, true, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert!(rejected[0].payload["reason"].as_str().unwrap().contains("overlaps an accepted booking"), "{events:?}");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{events:?}");
}

/// RM-15 (sequence 3, Mock): an untimed finite burst whose earliest start lies in an accepted burst of 10 samples at 2_010_000 starts at
/// that burst's front, 2_010_020, with no `TIME_ERROR`.
#[test]
fn mr_16_untimed_finite_burst_queues_behind_the_booking() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_010_000, 10, false, LatePolicy::DropAndFlag));
    harness.actions.push_untimed(tx_action(domain, 2_010_003, 10, false, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "{events:?}");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{events:?}");
    harness.step(2_030_000_000).unwrap();
    let queued = bursts(&harness).into_iter().find(|record| record.target == TimePoint::new(domain, 2_010_025)).unwrap();
    assert_eq!(queued.samples, 10);
}

/// RM-15 (sequence 9, Mock): an untimed DropAndFlag burst that starts in a Stop's region is placed at the region's end, 2_010_003, with no
/// `TIME_ERROR` and no refusal: the late policy is not consulted.
#[test]
fn mr_16_untimed_drop_and_flag_is_placed_at_the_stop_region_end() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(t0).unwrap();
    harness.actions.push_untimed(tx_action(domain, 2_010_001, 2, false, LatePolicy::DropAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{events:?}");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "{events:?}");
    harness.step(2_030_000_000).unwrap();
    let placed: Vec<_> = bursts(&harness).into_iter().filter(|record| record.samples == 2).collect();
    assert_eq!(placed.len(), 1, "the late untimed burst is placed, not dropped: {:?}", bursts(&harness));
    assert_eq!(placed[0].target, TimePoint::new(domain, 2_010_005));
}

/// RM-15: an untimed burst is placed, never judged late, so its DropAndFlag policy is not consulted even when its instant has passed.
#[test]
fn mr_16_an_untimed_burst_is_not_judged_late() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push_untimed(tx_action(domain, 2_000_000, 2, false, LatePolicy::DropAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{events:?}");
    harness.step(2_030_000_000).unwrap();
    let placed: Vec<_> = bursts(&harness).into_iter().filter(|record| record.samples == 2).collect();
    assert_eq!(placed.len(), 1, "the late-looking untimed burst is placed, not dropped: {:?}", bursts(&harness));
}

/// RM-15 (sequence 8, Mock): an untimed burst carries no requested instant, so its record has no `requested_target`.
#[test]
fn mr_16_untimed_off_grid_earliest_has_no_requested_target() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push_untimed(tx_action(domain, 2_010_001, 10, false, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "{events:?}");
    harness.step(2_030_000_000).unwrap();
    let record = bursts(&harness).into_iter().find(|record| record.samples == 10).unwrap();
    assert_eq!(record.target, TimePoint::new(domain, 2_010_001));
    assert_eq!(record.requested_target, None);
}

/// RM-16 (sequence 6, Mock): an aligned `repeat` is timed with SendAsapAndFlag; one whose instant lies in a Stop's region moves to the
/// region's end, 2_010_003, with `TIME_ERROR{send_asap}` naming it.
#[test]
fn mr_16_aligned_send_asap_inside_the_stop_region_moves() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(t0).unwrap();
    harness.actions.push(tx_action(domain, 2_010_001, 2, true, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "{events:?}");
    let errors: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
    assert_eq!(errors.len(), 1, "{events:?}");
    assert_eq!(errors[0].payload["outcome"], "send_asap", "{events:?}");
    harness.step(2_030_000_000).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(2_030_000_000).unwrap();
    let moved = bursts(&harness).into_iter().find(|record| record.requested_target == Some(TimePoint::new(domain, 2_010_001))).unwrap_or_else(|| panic!("{:?}", bursts(&harness)));
    assert_eq!(moved.target, TimePoint::new(domain, 2_010_005), "the repeat starts at the Stop region's end");
}

/// A booking the late policy drops occupies nothing: a later booking inside its span is on time (RM-15).
#[test]
fn mr_16_dropped_booking_occupies_nothing() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_001_000, 2_000, false, LatePolicy::DropAndFlag));
    harness.actions.push(tx_action(domain, 2_002_500, 40, false, LatePolicy::DropAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "the dropped booking refused the next one: {events:?}");
    assert_eq!(events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).count(), 1, "only the drop is reported: {events:?}");
}

#[test]
fn mr_17_tx_front_is_per_stream() {
    let t0 = 2_000_000_000;
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(1)))];
    let mut harness = Harness::new("x3xx", &constraints, &[], &[], None);
    harness.arm_start(t0).unwrap();
    let domain0 = tx_domain(&harness);
    let domain1 = harness.clocks.sample_clock_records().iter().find(|record| record.stream() == Some(&rid("mock/tx/s1"))).unwrap().domain;
    harness.actions.push(tx_action(domain0, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.step(t0).unwrap();
    let mut b = tx_action(domain1, 2_003_000, 2_000, false, LatePolicy::DropAndFlag);
    if let Action::TxBurst { target, .. } = &mut b {
        *target = tgt("mock/tx/s1");
    }
    harness.actions.push(b);
    harness.step(t0).unwrap();
    assert!(
        harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR),
        "stream 0's front affected stream 1"
    );
    harness.step(t0 + 5_000_001).unwrap();
    let records: Vec<ezsdr_kernel::stream::BurstRecord> =
        harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap().iter().cloned().map(serde_json::from_value).collect::<Result<_, _>>().unwrap();
    assert!(records.iter().any(|record| record.target == TimePoint::new(domain1, 2_003_000) && record.samples == 2_000), "stream 1's on-time B was not sent: {records:?}");
}

#[test]
fn mr_17_a_target_after_a_stopped_burst_is_on_time() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(t0).unwrap();
    let now = t0 + 20_000_000;
    harness.step(now).unwrap();
    harness.actions.push(tx_action(domain, 2_023_000, 2, false, LatePolicy::DropAndFlag));
    harness.step(now).unwrap();
    assert!(harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR));
    harness.step(t0 + 25_003_001).unwrap();
    let records: Vec<ezsdr_kernel::stream::BurstRecord> =
        harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap().iter().cloned().map(serde_json::from_value).collect::<Result<_, _>>().unwrap();
    assert!(records.iter().any(|record| record.target == TimePoint::new(domain, 2_023_000)));
}

#[test]
fn mr_17_ideal_closed_finite_burst_has_no_extra_gap() {
    let mut harness = tx_harness("ideal");
    harness.arm_start(0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_000, 2_000, false, LatePolicy::SendAsapAndFlag));
    harness.step(0).unwrap();
    harness.step(4_000_000).unwrap();
    harness.actions.push(tx_action(domain, 4_000, 2, false, LatePolicy::SendAsapAndFlag));
    harness.step(4_000_000).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "W=0 preserves the ideal profile's gap-free start");
    harness.step(4_003_001).unwrap();
    let records: Vec<ezsdr_kernel::stream::BurstRecord> =
        harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap().iter().cloned().map(serde_json::from_value).collect::<Result<_, _>>().unwrap();
    assert_eq!(records[0].end, BurstEnd::Eob);
    assert_eq!(records[1].target, TimePoint::new(domain, 4_000));
    assert_eq!(records[1].requested_target, None);
}

/// RM-16 (Mock, ideal): the Stop tail ends at `stop_k`, the instant's first sample plus the five-sample margin: a booking before it is refused, one at it is on time.
/// RM-16 (Mock, ideal): the Stop tail ends at `stop_k`, the instant's sample plus the five-sample margin (the window is 0): a booking before it is refused, one at it is on time.
#[test]
fn mr_17_ideal_stop_has_no_in_flight_gap() {
    for (target, refused) in [(2_004, true), (2_005, false)] {
        let mut harness = tx_harness("ideal");
        harness.arm_start(0).unwrap();
        let domain = tx_domain(&harness);
        harness.actions.push(tx_action(domain, 0, 2_000, true, LatePolicy::SendAsapAndFlag));
        harness.step(0).unwrap();
        harness.step(2_000_000).unwrap();
        harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        harness.step(2_000_000).unwrap();
        harness.actions.push(tx_action(domain, target, 2, false, LatePolicy::SendAsapAndFlag));
        harness.step(2_000_000).unwrap();
        let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(events.iter().any(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED), refused, "target {target}");
        assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "target {target}: on time");
    }
}

/// S2 (Mock): a finite burst's front is its end + 4: a booking inside it is refused, and one at the front is on time.
/// A booking at exactly the end of a burst longer than 32 samples continues it (S4), so the refused one is inside the front.
#[test]
fn mr_17_a_finite_burst_front_stops_at_its_end() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_002_000, 6_000, false, LatePolicy::DropAndFlag));
    harness.actions.push(tx_action(domain, 2_008_003, 2, false, LatePolicy::SendAsapAndFlag));
    harness.actions.push(tx_action(domain, 2_008_004, 2, false, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let refused: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.payload["action"].clone()).collect();
    assert_eq!(refused, [serde_json::json!(2)], "the booking inside the front is refused; the one at the front is accepted");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR));
    harness.step(t0 + 10_001_000).unwrap();
    let records: Vec<ezsdr_kernel::stream::BurstRecord> =
        harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap().iter().cloned().map(serde_json::from_value).collect::<Result<_, _>>().unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!((records[0].samples, records[0].end), (6_000, BurstEnd::Eob));
    assert_eq!(records[1].target, TimePoint::new(domain, 2_008_004));
    assert_eq!(records[1].requested_target, None);
}

#[test]
fn mr_16_repeat_is_contiguous_across_wraps() {
    let mut harness = tx_harness("ideal");
    harness.arm_start(0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 0, 1_000, true, LatePolicy::SendAsapAndFlag));
    harness.step(0).unwrap();
    harness.step(4_999_001).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    let record: ezsdr_kernel::stream::BurstRecord = serde_json::from_value(harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()][0].clone()).unwrap();
    assert_eq!((record.blocks, record.samples, record.wraps, record.end), (5, 5_000, 5, BurstEnd::Stop));

    let mut tracker = BurstTracker::new(ROOT);
    let mut at = 0;
    for (index, len) in [300, 300, 300, 100, 300].into_iter().enumerate() {
        let header = BlockHeader {
            first_sample_time: TimePoint::new(ROOT, at),
            len,
            channels: 1,
            direction: Direction::Tx,
            valid: ezsdr_kernel::stream::ChannelMask::full(1),
            flags: if index == 0 { BlockFlags::START_OF_BURST } else { BlockFlags::NONE },
            lost: None,
            contract: ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").unwrap(),
        };
        let open = (index == 0).then_some(BurstOpen { waveform_len: Some(1_000), ..BurstOpen::default() });
        let result = tracker.on_block(&header, open).unwrap();
        assert_eq!(result, if index == 0 { BurstStep::Started } else { BurstStep::Continued });
        at += i64::from(len);
    }
}

fn switch_action(domain: ClockDomainId, target: i64, samples: usize) -> Action {
    let mut action = tx_action(domain, target, samples, true, LatePolicy::SendAsapAndFlag);
    if let Action::TxBurst { metadata, .. } = &mut action {
        metadata.insert(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")));
    }
    action
}

fn bursts(harness: &Harness) -> Vec<ezsdr_kernel::stream::BurstRecord> {
    serde_json::from_value(harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].clone()).unwrap()
}

fn switch_rows(harness: &Harness) -> Vec<serde_json::Value> {
    harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.switches").unwrap()].as_array().unwrap().clone()
}

/// An x3xx transmit stream playing a 2 000-sample repeat from `2_004_000` (action 1), received at `2_005_000_000` ns.
fn playing_x3xx() -> (Harness, ClockDomainId) {
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::SendAsapAndFlag));
    harness.step(2_000_000_000).unwrap();
    harness.step(2_005_000_000).unwrap();
    (harness, domain)
}

/// An `ideal` transmit stream playing a 2 000-sample repeat from sample 4 000 (action 1), received at 5 000 ns.
fn playing_ideal(harness: &mut Harness) -> ClockDomainId {
    harness.arm_start(0).unwrap();
    let domain = tx_domain(harness);
    harness.actions.push(tx_action(domain, 4_000, 2_000, true, LatePolicy::SendAsapAndFlag));
    harness.step(0).unwrap();
    harness.step(5_000_000).unwrap();
    domain
}

#[test]
fn mr_16_s8_switch_same_length_starts_on_the_boundary() {
    // RM-13, MR-16 (note 47 S8): a switch received at 2_005 000 samples is pending until its boundary, the first
    // period boundary of the old repeat at or after the receipt plus the 10 ms window and the 2 ms lead: 2_018 000.
    // The old repeat's 14 000 samples end there whole, and the new repeat starts there with the old period.
    let (mut harness, domain) = playing_x3xx();
    harness.actions.push(switch_action(domain, 2_005_000, 2_000));
    harness.step(2_005_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    let records = bursts(&harness);
    assert_eq!(records.len(), 2);
    let (old, new) = (&records[0], &records[1]);
    assert_eq!((old.target.ticks_in(domain).unwrap(), old.samples, old.wraps), (2_004_000, 14_000, 7));
    assert_eq!(new.target.ticks_in(domain).unwrap(), 2_018_000);
    assert_eq!(switch_rows(&harness)[0]["new_period"], serde_json::json!(2_000));
    assert_eq!(new.samples / 2_000, new.wraps);
    assert!(new.samples > 2_000);
}

#[test]
fn mr_16_s8_applied_switch_settles_at_device_time_without_a_stop() {
    // RM-37, MR-42 (note 47 F30): the row reads `applied` once device time passes the boundary, with no later receipt or Stop.
    let (mut harness, domain) = playing_x3xx();
    harness.actions.push(switch_action(domain, 2_005_000, 2_000));
    harness.step(2_005_000_000).unwrap();
    assert_eq!(switch_rows(&harness)[0]["outcome"], "pending");
    harness.step(2_030_000_000).unwrap();
    assert_eq!(switch_rows(&harness)[0]["outcome"], "applied");
}

#[test]
fn mr_16_s9_switch_different_length_starts_on_the_boundary() {
    // RM-13, MR-16 (note 47 S9): a 1 000-sample waveform starts at the same boundary; the new period is its length.
    let (mut harness, domain) = playing_x3xx();
    harness.actions.push(switch_action(domain, 2_005_000, 1_000));
    harness.step(2_005_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    let records = bursts(&harness);
    let (old, new) = (&records[0], &records[1]);
    assert_eq!((old.target.ticks_in(domain).unwrap(), old.samples), (2_004_000, 14_000));
    assert_eq!(new.target.ticks_in(domain).unwrap(), 2_018_000);
    assert_eq!(new.samples / 1_000, new.wraps);
    assert_eq!(switch_rows(&harness)[0]["new_period"], serde_json::json!(1_000));
    // The switch's record is the new waveform's own: its length and its hash, not the old repeat's (RM-37, SC-29a).
    assert_eq!((old.waveform_len, new.waveform_len), (Some(2_000), Some(1_000)));
    assert!(new.waveform_hash.is_some() && new.waveform_hash != old.waveform_hash, "{:?} {:?}", old.waveform_hash, new.waveform_hash);
}

/// RM-37 (#94): a switch at the end of the `i64` range is refused at receipt with its id (`repeat_boundary` has no such boundary); the repeat
/// plays on and the switch received next is taken at its boundary.
#[test]
fn mr_16_a_switch_at_the_end_of_the_range_is_refused_with_its_id_and_the_next_one_is_taken() {
    let (mut harness, domain) = playing_x3xx();
    harness.actions.push(switch_action(domain, i64::MAX, 1_000));
    harness.step(2_005_000_000).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert!(rejected[0].payload["action"].is_u64(), "{:?}", rejected[0].payload);
    assert_eq!(rejected[0].payload["reason"], "MR-16: the burst time overflows the transmit clock");
    assert!(switch_rows(&harness).is_empty(), "a refused switch leaves no row");
    harness.actions.push(switch_action(domain, 2_005_000, 1_000));
    harness.step(2_005_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    assert_eq!(switch_rows(&harness).iter().map(|row| (row["new_period"].clone(), row["outcome"].clone())).collect::<Vec<_>>(), [(serde_json::json!(1_000), serde_json::json!("applied"))]);
}

/// 2b-4c fix round (Neon m3): the Stop's fit check counts the issued repeat's start. At 1 MS/s `W = 84 752 000` ticks; the repeat starts at `MAX - 81 752 000` (a sample) and is issued at
/// `at - 4 ms`, where `s + W` fits the clock and `at + W` does not: the Stop is refused with its id.
#[test]
fn mr_25_a_replay_stop_whose_bound_from_the_issued_start_does_not_fit_is_refused() {
    let overrides: Vec<(&str, Value)> = vec![("tx_replay", Value::Scalar(Scalar::Bool(true)))];
    let mut harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &overrides, &[], None);
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    let at = (i64::MAX - 81_752_000) / 1_000;
    harness.actions.push(tx_action(domain, at, 1_000, true, LatePolicy::DropAndFlag));
    harness.step(2_000_000_000).unwrap();
    let issued = at * 1_000 - 4_000_000;
    assert!(issued.checked_add(84_752_000).is_some() && (at * 1_000).checked_add(84_752_000).is_none(), "s + W fits, at + W does not");
    harness.step(issued).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(issued).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert_eq!(rejected[0].payload["reason"], "MR-25: the Stop's bound overflows the transmit clock");
}

/// RM-16, RM-40, #95: a Stop whose bound `s + W` does not fit the transmit clock is refused with its Action id and the Run goes on. At 1 MS/s with `s = i64::MAX - 20 ms`
/// the host window (10 ms) fits and a Replay stream's `W = 84.752 ms` does not.
#[test]
fn mr_25_a_replay_stop_whose_bound_does_not_fit_the_clock_is_refused() {
    for (replay, refused) in [(true, 1usize), (false, 0)] {
        let overrides: Vec<(&str, Value)> = if replay { vec![("tx_replay", Value::Scalar(Scalar::Bool(true)))] } else { Vec::new() };
        let mut harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &overrides, &[], None);
        harness.arm_start(2_000_000_000).unwrap();
        harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        harness.step(i64::MAX - 20_000_000).unwrap();
        let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
        assert_eq!(rejected.len(), refused, "replay {replay}: {events:?}");
        if replay {
            assert_eq!((rejected[0].payload["kind"].as_str(), rejected[0].payload["action"].as_u64()), (Some("stop"), Some(1)), "{:?}", rejected[0].payload);
            assert_eq!(rejected[0].payload["reason"], "MR-25: the Stop's bound overflows the transmit clock");
            // The Run goes on: the instant is taken again and the Provider's own stop ends it, not refused for the same reason.
            harness.step(i64::MAX - 20_000_000).unwrap();
            harness.mock.stop(StopMode::Orderly).unwrap();
            assert!(harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED));
        }
    }
}

/// RM-16, MR-25 (#95): a Stop received where its bound does not fit the transmit clock (the in-flight window past it passes i64::MAX) is
/// refused with its id and changes nothing, never a failed Run; the Run goes on and its own stop is not refused for the same reason.
#[test]
fn mr_25_a_stop_whose_bound_does_not_fit_the_clock_is_refused_with_its_id_and_the_run_goes_on() {
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(i64::MAX - 1).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert_eq!((rejected[0].payload["kind"].as_str(), rejected[0].payload["action"].as_u64()), (Some("stop"), Some(1)), "{:?}", rejected[0].payload);
    assert_eq!(rejected[0].payload["reason"], "MR-25: the Stop's bound overflows the transmit clock");
    // Nothing changed and the Run goes on: the next step takes the instant again, and the Provider's own stop ends the Run.
    harness.step(i64::MAX - 1).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    assert!(harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED));
}

/// RM-37, MR-16 (#94): at 200 MS/s on a 200 MHz root one sample is one root tick, so a switch at i64::MAX passes the instant checks (its
/// instant fits). The repeat from `T0 + 800 000` with period 2 000 has no grid point at or after i64::MAX that fits, so the book refuses
/// the switch (`SwitchRefusal::TimeOverflow`) with its id, no row, and the repeat plays on.
#[test]
fn mr_16_a_switch_whose_boundary_does_not_fit_a_clock_of_one_tick_a_sample_is_refused_by_the_book() {
    let mut harness = Harness::new_with_options(
        "x3xx",
        &[("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(200_000_000.0).unwrap()))],
        // 200 MS/s of one channel needs a 10 GbE link (RM-32).
        &[("link_gbps", Value::List(vec![Scalar::from(10)]))],
        &[],
        None,
        ExecutionClass::Simulation,
        Rational::new(200_000_000, 1).unwrap(),
        0,
        "rx0",
    )
    .unwrap();
    let t0 = 400_000_000;
    harness.arm_start(t0).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().rev().find(|record| record.stream() == Some(&rid("mock/tx/s0"))).unwrap();
    assert_eq!((record.root_ticks_per_tick.num(), record.root_ticks_per_tick.den()), (1, 1), "one root tick a sample");
    let domain = record.domain;
    let start = t0 + 800_000;
    assert_ne!((i64::MAX - start) % 2_000, 0, "i64::MAX is not on the repeat's grid, and the next grid point does not fit");
    harness.actions.push(tx_action(domain, start, 2_000, true, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    harness.step(t0 + 1_000).unwrap();
    harness.actions.push(switch_action(domain, i64::MAX, 1_000));
    harness.step(t0 + 1_000).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert_eq!(rejected[0].payload["action"], 2);
    assert_eq!(rejected[0].payload["reason"], "MR-16: the burst time overflows the transmit clock");
    assert!(switch_rows(&harness).is_empty(), "a refused switch leaves no row");
}

/// RM-37 (note 47 stage 5, sequence 7, Mock): an untimed switch takes the same boundary as its timed twin, 2_018 000 (the switch is not placed).
/// The timed twin's `at` (2 005 000) was pushed to that boundary, so its new repeat's record carries the `at` as its requested target; the
/// untimed switch has no requested instant and carries none (#86).
#[test]
fn mr_16_an_untimed_switch_takes_its_timed_twin_boundary() {
    fn boundary(untimed: bool) -> (serde_json::Value, Option<TimePoint>) {
        let (mut harness, domain) = playing_x3xx();
        if untimed {
            harness.actions.push_untimed(switch_action(domain, 2_005_000, 2_000));
        } else {
            harness.actions.push(switch_action(domain, 2_005_000, 2_000));
        }
        harness.step(2_005_000_000).unwrap();
        harness.step(2_030_000_000).unwrap();
        harness.mock.stop(StopMode::Orderly).unwrap();
        (switch_rows(&harness)[0]["boundary"].clone(), bursts(&harness)[1].requested_target)
    }
    let (untimed, timed) = (boundary(true), boundary(false));
    assert_eq!(untimed.0, serde_json::json!(2_018_000));
    assert_eq!(untimed.0, timed.0);
    assert_eq!(untimed.1, None, "an untimed switch records no requested target");
    assert!(timed.1.is_some(), "its timed twin was pushed");
}

/// RM-15: an untimed burst asked for before synchronization is placed at its end, 2 s after the arm at 0.
#[test]
fn mr_16_an_untimed_burst_before_synchronization_is_placed_at_its_end() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push_untimed(tx_action(domain, 1_000_000, 10, false, LatePolicy::DropAndFlag));
    harness.step(1_000_000_000).unwrap();
    harness.step(t0 + 30_000_000).unwrap();
    assert!(rejected_rows(&harness).is_empty(), "{:?}", rejected_rows(&harness));
    let record = bursts(&harness).into_iter().find(|record| record.samples == 10).expect("the burst played");
    assert_eq!(record.target, TimePoint::new(domain, 2_000_000));
}

#[test]
fn mr_16_an_untimed_switch_before_synchronization_is_refused_as_its_timed_twin() {
    // RM-13, RM-16: a switch is not placed (its boundary comes from the repeat), so an untimed switch before synchronization is refused for
    // the same reason as its timed twin, not for want of a playing repeat.
    fn reason(untimed: bool) -> String {
        let mut harness = tx_harness("x3xx");
        harness.arm_start(2_000_000_000).unwrap();
        let domain = tx_domain(&harness);
        if untimed {
            harness.actions.push_untimed(switch_action(domain, 1_000_000, 2_000));
        } else {
            harness.actions.push(switch_action(domain, 1_000_000, 2_000));
        }
        harness.step(2_005_000_000).unwrap();
        let rejected = rejected_rows(&harness);
        assert_eq!(rejected.len(), 1, "{rejected:?}");
        rejected[0].1.clone()
    }
    assert_eq!(reason(false), "MR-16: burst begins before synchronization");
    assert_eq!(reason(true), reason(false));
}

#[test]
fn mr_16_s8_record_fields() {
    // RM-13 (note 47 S8): the switch row names the Action that asked, its predecessor, when it was selected, both
    // periods, and how it was settled.
    let (mut harness, domain) = playing_x3xx();
    harness.actions.push(switch_action(domain, 2_005_000, 2_000));
    harness.step(2_005_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    let row = &switch_rows(&harness)[0];
    let expected = serde_json::json!({
        "action_id": serde_json::to_value(ActionId(2)).unwrap(),
        "predecessor": serde_json::to_value(ActionId(1)).unwrap(),
        "selected_at": serde_json::to_value(TimePoint::new(ROOT, 2_005_000_000)).unwrap(),
        "old_period": 2_000,
        "new_period": 2_000,
        "boundary": 2_018_000,
        "outcome": "applied",
    });
    assert_eq!(row, &expected);
}

#[test]
fn mr_16_s10_second_pending_switch_refused() {
    // RM-13 (note 47 S10): a second switch received while the first is pending is refused with its id; the first applies.
    let (mut harness, domain) = playing_x3xx();
    harness.actions.push(switch_action(domain, 2_005_000, 2_000));
    harness.step(2_005_000_000).unwrap();
    harness.actions.push(switch_action(domain, 2_006_000, 2_000));
    harness.step(2_006_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    let rejected = rejected_rows(&harness);
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].0, "tx_burst");
    assert!(rejected[0].1.starts_with("MR-16: a repeat switch"), "{}", rejected[0].1);
    let rows = switch_rows(&harness);
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0]["action_id"].clone(), rows[0]["outcome"].clone()), (serde_json::to_value(ActionId(2)).unwrap(), serde_json::json!("applied")));
}

#[test]
fn mr_42_a_switch_in_a_step_that_jumped_over_the_repeat_s_start_is_accepted() {
    // MR-42, RM-37 (M2; UHD's twin `e2a_b1_a_switch_behind_an_unstarted_finite_burst_is_refused`): F (500 samples at 2 004 000) and R (a
    // repeat at 2 006 000) are booked; the next step comes after R's start. MockRadio's repeats start at acceptance, so R plays by the
    // record and the switch is accepted, and applied at its boundary (KL-41: only the UHD Module refuses it).
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_004_000, 500, false, LatePolicy::DropAndFlag));
    harness.actions.push(tx_action(domain, 2_006_000, 2_000, true, LatePolicy::SendAsapAndFlag));
    harness.step(2_000_000_000).unwrap();
    harness.actions.push(switch_action(domain, 2_007_000, 2_000));
    harness.step(2_007_000_000).unwrap();
    harness.step(2_040_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    assert!(rejected_rows(&harness).is_empty(), "{:?}", rejected_rows(&harness));
    let rows = switch_rows(&harness);
    assert_eq!((rows.len(), rows[0]["outcome"].as_str()), (1, Some("applied")), "{rows:?}");
}

#[test]
fn mr_16_s10_switch_on_stopped_or_finite_or_not_started_refused() {
    // RM-13 (note 47 S10): a switch needs a repeat that is playing: a finite burst, a repeat not yet started and a
    // stopped repeat each refuse it.
    let mut finite = tx_harness("x3xx");
    finite.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&finite);
    finite.actions.push(tx_action(domain, 2_004_000, 2_000, false, LatePolicy::SendAsapAndFlag));
    finite.step(2_000_000_000).unwrap();
    finite.step(2_005_000_000).unwrap();
    finite.actions.push(switch_action(domain, 2_005_000, 2_000));
    finite.step(2_005_000_000).unwrap();

    let mut booked = tx_harness("x3xx");
    booked.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&booked);
    booked.actions.push(tx_action(domain, 2_004_000, 2_000, true, LatePolicy::SendAsapAndFlag));
    booked.step(2_000_000_000).unwrap();
    booked.actions.push(switch_action(domain, 2_003_000, 2_000));
    booked.step(2_003_000_000).unwrap();

    let (mut stopped, domain) = playing_x3xx();
    stopped.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    stopped.step(2_005_000_000).unwrap();
    stopped.actions.push(switch_action(domain, 2_006_000, 2_000));
    stopped.step(2_006_000_000).unwrap();

    for (name, harness) in [("finite", &finite), ("booked", &booked), ("stopped", &stopped)] {
        let rejected = rejected_rows(harness);
        assert_eq!(rejected.len(), 1, "{name}");
        assert_eq!(rejected[0].0, "tx_burst", "{name}");
        assert!(switch_rows(harness).is_empty(), "{name}");
    }
}

#[test]
fn mr_16_pending_switch_ends_at_its_boundary() {
    // RM-13 (note 47 S8): a switch received at its boundary is not refused: the first has applied by then.
    let (mut harness, domain) = playing_x3xx();
    harness.actions.push(switch_action(domain, 2_005_000, 2_000));
    harness.step(2_005_000_000).unwrap();
    harness.step(2_018_000_000).unwrap();
    harness.actions.push(switch_action(domain, 2_018_000, 2_000));
    harness.step(2_018_000_000).unwrap();
    harness.step(2_040_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    assert!(rejected_rows(&harness).is_empty());
    let rows = switch_rows(&harness);
    assert_eq!(rows.iter().map(|row| row["outcome"].clone()).collect::<Vec<_>>(), [serde_json::json!("applied"), serde_json::json!("applied")]);
}

#[test]
fn mr_25_s11_stop_cancels_pending_switch() {
    // RM-16, MR-25 (note 47 S11): a Stop whose bound `2_016 003` is at or before the boundary `2_018 000` cancels
    // the pending switch: nothing of the new waveform is sent, and its row says so.
    let (mut harness, domain) = playing_x3xx();
    harness.actions.push(switch_action(domain, 2_005_000, 2_000));
    harness.step(2_005_000_000).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(2_006_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    assert_eq!(switch_rows(&harness)[0]["outcome"], "cancelled");
    assert!(bursts(&harness).iter().all(|record| record.target.ticks_in(domain).unwrap() != 2_018_000));
}

#[test]
fn mr_25_s11_stop_before_the_boundary_applies_then_cuts_the_switch() {
    // RM-16, MR-25 (note 47 S11): a Stop whose bound `2_020 003` is after the boundary `2_018 000` has applied the
    // switch by then; the new repeat is handed up to the horizon `now + window` = 2_020 000 (2 000 samples), as a
    // held burst is.
    let (mut harness, domain) = playing_x3xx();
    harness.actions.push(switch_action(domain, 2_005_000, 2_000));
    harness.step(2_005_000_000).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(2_010_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    assert_eq!(switch_rows(&harness)[0]["outcome"], "applied");
    let records = bursts(&harness);
    assert_eq!((records[1].target.ticks_in(domain).unwrap(), records[1].samples), (2_018_000, 2_000));
}

#[test]
fn mr_25_s11_loss_and_provider_stop_cancel_pending_switch() {
    // RM-16, MR-20, MR-25 (note 47 S11): a loss or `Provider::stop` between the switch and its boundary cancels it.
    // On `ideal` (the boundary is 6 000 for a switch received at 5 000; a Stop at 5 500 bounds at 5 503).
    let env = [("sim.faults", serde_json::json!([device_lost_at(5_500_000)]))];
    let mut lost = Harness::new("ideal", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[], &env, Some((BackPressure::DropOldest, 64)));
    let domain = playing_ideal(&mut lost);
    lost.actions.push(switch_action(domain, 5_000, 2_000));
    lost.step(5_000_000).unwrap();
    assert_eq!(lost.step(5_500_000).unwrap_err().kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    assert_eq!(switch_rows(&lost)[0]["outcome"], "cancelled");

    for mode in [StopMode::Orderly, StopMode::Abort] {
        let mut stopped = tx_harness("ideal");
        let domain = playing_ideal(&mut stopped);
        stopped.actions.push(switch_action(domain, 5_000, 2_000));
        stopped.step(5_000_000).unwrap();
        stopped.auth.advance_to(TimePoint::new(ROOT, 5_500_000)).unwrap();
        stopped.mock.stop(mode).unwrap();
        assert_eq!(switch_rows(&stopped)[0]["outcome"], "cancelled", "{mode:?}");
        assert!(bursts(&stopped).iter().all(|record| record.target.ticks_in(domain).unwrap() != 6_000), "{mode:?}: the new waveform is never sent");
    }
}

#[test]
fn mr_25_s11_loss_before_the_boundary_in_one_step_cancels_the_switch() {
    // RM-16, RM-37, MR-20 (note 47 stage 5, S3): a step that runs past both a loss at 5 500 and the boundary 6 000 replays the
    // loss first, so the switch is cancelled as it is when the step stops at the loss, and no new waveform is sent.
    let env = [("sim.faults", serde_json::json!([device_lost_at(5_500_000)]))];
    let mut lost = Harness::new("ideal", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[], &env, Some((BackPressure::DropOldest, 64)));
    let domain = playing_ideal(&mut lost);
    lost.actions.push(switch_action(domain, 5_000, 2_000));
    lost.step(5_000_000).unwrap();
    assert_eq!(lost.step(6_000_000).unwrap_err().kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    assert_eq!(switch_rows(&lost)[0]["outcome"], "cancelled");
    assert!(bursts(&lost).iter().all(|record| record.target.ticks_in(domain).unwrap() != 6_000));
}

#[test]
fn c2_mr_25_a_loss_settles_a_switch_by_the_loss_sample() {
    // RM-37, MR-42 (note 49 stage C2, Q1): a loss at the sample `t_k` radiates up to it, so the switch (boundary 6 000 on `ideal`) is applied only
    // when `b < t_k`: a loss before or at `b` cancels it, whatever the Stop bound `t_k + 3` says; a loss one sample after `b` applies it, and
    // one sample of the new waveform was radiated. The step runs past both the loss and `b` in one go (the loss is replayed first, MR-20).
    for (loss_ns, outcome, radiated) in [(5_999_000, "cancelled", false), (6_000_000, "cancelled", false), (6_001_000, "applied", true)] {
        let env = [("sim.faults", serde_json::json!([device_lost_at(loss_ns)]))];
        let mut lost = Harness::new("ideal", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[], &env, Some((BackPressure::DropOldest, 64)));
        let domain = playing_ideal(&mut lost);
        lost.actions.push(switch_action(domain, 5_000, 2_000));
        lost.step(5_000_000).unwrap();
        assert_eq!(lost.step(7_000_000).unwrap_err().kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
        assert_eq!(switch_rows(&lost)[0]["outcome"], outcome, "loss at {loss_ns}");
        assert_eq!(bursts(&lost).iter().any(|record| record.target.ticks_in(domain).unwrap() == 6_000), radiated, "loss at {loss_ns}: the new waveform's sample");
    }
}

#[test]
fn mr_16_metadata_is_empty_or_the_mark_only() {
    // RM-13, MR-16 (note 47): a repeat on a busy stream is a switch only with the mark alone; empty metadata is
    // refused by the overlap rule, and any other metadata is refused as invalid.
    let other_key = BTreeMap::from([(key("radio.note"), Value::Scalar(Scalar::from("x")))]);
    let mark_and_other = BTreeMap::from([(key("radio.tx.start"), Value::Scalar(Scalar::from("switch"))), (key("radio.note"), Value::Scalar(Scalar::from("x")))]);
    let other_value = BTreeMap::from([(key("radio.tx.start"), Value::Scalar(Scalar::from("stop")))]);
    let mark = BTreeMap::from([(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")))]);
    for (metadata, accepted) in [(BTreeMap::new(), false), (other_key, false), (mark_and_other, false), (other_value, false), (mark, true)] {
        let (mut harness, domain) = playing_x3xx();
        let mut action = tx_action(domain, 2_005_000, 2_000, true, LatePolicy::SendAsapAndFlag);
        if let Action::TxBurst { metadata: slot, .. } = &mut action {
            *slot = metadata;
        }
        harness.actions.push(action);
        harness.step(2_005_000_000).unwrap();
        assert_eq!(switch_rows(&harness).len(), usize::from(accepted));
        assert_eq!(rejected_rows(&harness).len(), usize::from(!accepted));
    }
    // RM-13: the mark on a repeat under another late policy is refused as invalid, with no `TIME_ERROR` and no switch.
    for policy in [LatePolicy::DropAndFlag, LatePolicy::RejectAtPlan] {
        let (mut harness, domain) = playing_x3xx();
        let mut action = tx_action(domain, 2_005_000, 2_000, true, policy);
        if let Action::TxBurst { metadata: slot, .. } = &mut action {
            *slot = BTreeMap::from([(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")))]);
        }
        harness.actions.push(action);
        harness.step(2_005_000_000).unwrap();
        assert_eq!(switch_rows(&harness).len(), 0, "{policy:?}");
        assert_eq!(rejected_rows(&harness).len(), 1, "{policy:?}");
        assert_eq!(rejected_rows(&harness)[0].1, "MR-16: target, clock, waveform size, channel count or metadata is invalid", "{policy:?}");
        assert!(harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{policy:?}");
    }
    // On an idle stream only the metadata rule refuses: empty metadata is a burst, anything else is invalid, and the mark on a finite burst is
    // not a switch.
    for (metadata, refused) in [
        (BTreeMap::new(), false),
        (BTreeMap::from([(key("radio.note"), Value::Scalar(Scalar::from("x")))]), true),
        (BTreeMap::from([(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")))]), true),
    ] {
        let mut harness = tx_harness("x3xx");
        harness.arm_start(2_000_000_000).unwrap();
        let domain = tx_domain(&harness);
        let mut action = tx_action(domain, 2_004_000, 2_000, false, LatePolicy::SendAsapAndFlag);
        if let Action::TxBurst { metadata: slot, .. } = &mut action {
            *slot = metadata;
        }
        harness.actions.push(action);
        harness.step(2_000_000_000).unwrap();
        assert_eq!(rejected_rows(&harness).len(), usize::from(refused));
        if refused {
            assert_eq!(rejected_rows(&harness)[0].1, "MR-16: target, clock, waveform size, channel count or metadata is invalid", "the metadata rule refuses it, not a switch");
        }
    }
}

#[test]
fn mr_16_switch_boundary_uses_the_profile_device_lead() {
    // RM-13 (note 47 S8): the boundary's earliest instant is the receipt plus the profile's window and device lead:
    // 2 ms and 10 ms on x3xx (boundary 2_018 000), nothing on `ideal` (boundary 6 000 after a receipt at 5 000).
    let (mut x3xx, domain) = playing_x3xx();
    x3xx.actions.push(switch_action(domain, 2_005_000, 2_000));
    x3xx.step(2_005_000_000).unwrap();
    x3xx.step(2_030_000_000).unwrap();
    x3xx.mock.stop(StopMode::Orderly).unwrap();
    assert_eq!(bursts(&x3xx)[1].target.ticks_in(domain).unwrap(), 2_018_000);

    let mut ideal = tx_harness("ideal");
    ideal.arm_start(0).unwrap();
    let domain = tx_domain(&ideal);
    ideal.actions.push(tx_action(domain, 4_000, 2_000, true, LatePolicy::SendAsapAndFlag));
    ideal.step(0).unwrap();
    ideal.step(5_000_000).unwrap();
    ideal.actions.push(switch_action(domain, 5_000, 2_000));
    ideal.step(5_000_000).unwrap();
    ideal.step(20_000_000).unwrap();
    ideal.mock.stop(StopMode::Orderly).unwrap();
    assert_eq!(bursts(&ideal)[1].target.ticks_in(domain).unwrap(), 6_000);
}

#[test]
fn mr_17_late_policy_outcomes() {
    for (policy, outcome, transmitted) in [(LatePolicy::SendAsapAndFlag, "send_asap", true), (LatePolicy::DropAndFlag, "drop", false), (LatePolicy::RejectAtPlan, "plan_violation", false)] {
        let mut harness = tx_harness("x3xx");
        harness.arm_start(2_000_000_000).unwrap();
        let domain = tx_domain(&harness);
        harness.step(2_010_000_000).unwrap();
        harness.actions.push(tx_action(domain, 2_011_000, 1_000, false, policy));
        harness.step(2_010_000_000).unwrap();
        let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
        let late = events.iter().find(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).unwrap();
        assert_eq!(late.payload["outcome"], outcome);
        assert_eq!(late.payload["late_by_ns"], 1_000_000);
        assert_eq!(late.source, node_src("mock/tx/s0"));
        assert_eq!(late.time, TimePoint::new(domain, 2_010_000));
        assert_eq!(events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).count(), 1);
        assert_eq!(events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count(), 0);
        if transmitted {
            harness.step(2_012_999_001).unwrap();
            let record: ezsdr_kernel::stream::BurstRecord = serde_json::from_value(harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()][0].clone()).unwrap();
            assert_eq!(record.late_by.unwrap().ticks_in(ClockDomainId::HOST_MONOTONIC).unwrap(), 1_000_000);
            assert_eq!(record.samples, 1_000);
        } else {
            assert!(harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap().is_empty());
            let rejected = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()];
            assert_eq!(rejected.as_array().unwrap().len(), 1);
            assert!(rejected[0]["reason"].as_str().unwrap().starts_with("MR-17:"));
        }
    }
}

#[test]
fn rm_14_the_recorded_requested_target_is_the_requested_at() {
    // RM-14 (SC-23a): `requested_target` is what the caller asked for — SC-23a's
    // `requested_at` when admission already advanced the target — and not the `at` the burst
    // starts at: an on-time burst at its `at`, and one `SendAsap` moves onto the device lead.
    for (at, target) in [(2_030_000, 2_030_000), (2_000_000, 2_012_000)] {
        let mut harness = tx_harness("x3xx");
        harness.arm_start(2_000_000_000).unwrap();
        let domain = tx_domain(&harness);
        harness.step(2_010_000_000).unwrap();
        let requested = TimePoint::new(domain, at - 10_000);
        let mut action = tx_action(domain, at, 1_000, false, LatePolicy::SendAsapAndFlag);
        let Action::TxBurst { requested_at, .. } = &mut action else { unreachable!("tx_action's action") };
        *requested_at = Some(AbsoluteDeadline::new(requested));
        harness.actions.push(action);
        harness.step(2_010_000_000).unwrap();
        harness.step(2_031_000_000).unwrap();
        let record: ezsdr_kernel::stream::BurstRecord = serde_json::from_value(harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()][0].clone()).unwrap();
        assert_eq!(record.target, TimePoint::new(domain, target), "at {at}: the start the burst took");
        assert_eq!(record.requested_target, Some(requested), "at {at}: the requested target is the `requested_at`");
    }
}

#[test]
fn mr_09_the_transmit_clock_starts_on_its_lattice() {
    // RM-25: 1 Msps on a 1 GHz root is a ratio of 1 000; armed at 7, the origin is 1 000.
    let mut harness = tx_harness("ideal");
    harness.auth.advance_to(TimePoint::new(ROOT, 7)).unwrap();
    harness.mock.arm().unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|r| r.stream() == Some(&rid("mock/tx/s0"))).unwrap();
    assert_eq!(record.origin, TimePoint::new(ROOT, 1_000));
}

#[test]
fn mr_19_a_full_link_discards_and_the_next_block_carries_the_gap() {
    // RM-38: while the one-slot `Block` link is full the Mock reads on and discards; the block the
    // link accepts next carries `GAP_BEFORE` alone and `lost` the whole discarded span, and the
    // segment raises one `ezsdr.LINK_BACKPRESSURE` at its first discarded block.
    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    // Block 0 [0, 2000) fills the link; [2000, 4000) and [4000, 6000) find it full.
    harness.step(2_003_999_001).unwrap();
    harness.step(2_005_999_001).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().queued(), 1, "the link holds block 0");
    let first = harness.link.as_ref().unwrap().receive().unwrap().0.header().clone();
    harness.step(2_007_999_001).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().queued(), 1, "the block at 6000 is accepted and stays in the link");
    let domain = first.first_sample_time.domain();
    assert_eq!(stat(&harness, "rx_blocks"), 2, "a discarded block is no block");
    assert_eq!(stat(&harness, "rx_samples"), 4_000);
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 4_000, "MR-27: the key is there from construction and counts the discards");
    let events = drain_ring(&harness);
    assert!(overflows(&events).is_empty(), "a discard is no report: no RX_OVERFLOW");
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(domain, 2_000));

    // A second stretch in the same segment: the accepted block stays in the link, [8000, 12000) is
    // discarded, and the next accepted block carries that gap too; the segment keeps one event.
    harness.step(2_009_999_001).unwrap();
    harness.step(2_011_999_001).unwrap();
    let carried = harness.link.as_ref().unwrap().receive().unwrap().0.header().clone();
    harness.step(2_013_999_001).unwrap();
    let accepted = received(&harness);
    assert_eq!(
        (carried.first_sample_time.ticks_in(carried.first_sample_time.domain()).unwrap(), carried.len, carried.flags, carried.lost),
        (6_000, 2_000, BlockFlags::GAP_BEFORE, Some(4_000)),
        "the first accepted block after the first stretch"
    );
    assert_eq!(
        (accepted[0].first_sample_time.ticks_in(accepted[0].first_sample_time.domain()).unwrap(), accepted[0].len, accepted[0].flags, accepted[0].lost),
        (12_000, 2_000, BlockFlags::GAP_BEFORE, Some(4_000))
    );
    assert_gap_law(&[first, carried, accepted[0].clone()]);
    assert_eq!(stat(&harness, "rx_blocks"), 3);
    assert_eq!(stat(&harness, "rx_samples"), 6_000);
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 8_000);
    let events = drain_ring(&harness);
    assert!(overflows(&events).is_empty());
    assert!(link_backpressures(&events).is_empty(), "the segment's one event was raised at 2000: a second stretch adds none");
}

#[test]
fn mr_19_a_discard_ignores_the_restart_gap_and_the_head() {
    // RM-38, MR-19: the restart gap and the head belong to an overrun; a discard adds neither, on
    // `x3xx` (the profile has a gap and a head) and on `ideal` (a gap of 0).
    for profile in ["x3xx", "ideal"] {
        // `x3xx` needs its 2 s synchronisation before T0; `ideal` has none.
        let t0 = if profile == "x3xx" { 2_000_000_000 } else { 0 };
        let mut harness = Harness::new(profile, &[], &[], &[], Some((BackPressure::Block, 1)));
        harness.arm_start(t0).unwrap();
        harness.step(t0 + 1_999_001).unwrap();
        // Block 1 [2000, 4000) finds the link full; block 2 begins at the discarded block's end.
        harness.step(t0 + 3_999_001).unwrap();
        let first = harness.link.as_ref().unwrap().receive().unwrap().0.header().clone();
        harness.step(t0 + 5_999_001).unwrap();
        let accepted = received(&harness);
        assert_eq!(accepted.len(), 1, "{profile}: the first block after the discard is accepted in this step");
        assert_eq!(
            (accepted[0].first_sample_time.ticks_in(accepted[0].first_sample_time.domain()).unwrap(), accepted[0].len, accepted[0].flags, accepted[0].lost),
            (4_000, 2_000, BlockFlags::GAP_BEFORE, Some(2_000)),
            "{profile}: the discarded block's length, no restart gap and no head"
        );
        assert_gap_law(&[first, accepted[0].clone()]);
        assert_eq!(stat(&harness, "rx_link_discarded_samples"), 2_000, "{profile}");
        let events = drain_ring(&harness);
        assert!(overflows(&events).is_empty(), "{profile}");
        assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(accepted[0].first_sample_time.domain(), 2_000));
    }
}

#[test]
fn mr_19_a_discard_on_a_fractional_root_adds_no_gap_sample() {
    // MR-12, RM-38: a root of 1 000 000 001 Hz makes a sample a fractional number of ticks; the
    // restart arithmetic's extra sample (the old `k_g = a + ceil(gap)`) is gone with it.
    let mut harness = Harness::new_with_options("x3xx", &[], &[], &[], Some((BackPressure::Block, 1)), ExecutionClass::Simulation, Rational::new(1_000_000_001, 1).unwrap(), 0, "rx0").unwrap();
    let start = 2_000_000_002;
    harness.arm_start(start).unwrap();
    harness.step(start + 4_000_000).unwrap();
    let first = harness.link.as_ref().unwrap().receive().unwrap().0.header().clone();
    assert_eq!((first.first_sample_time.ticks_in(first.first_sample_time.domain()).unwrap(), first.len), (0, 2_000));
    harness.step(start + 6_000_000).unwrap();
    let accepted = received(&harness);
    assert_eq!(
        (accepted[0].first_sample_time.ticks_in(accepted[0].first_sample_time.domain()).unwrap(), accepted[0].len, accepted[0].flags, accepted[0].lost),
        (4_000, 2_000, BlockFlags::GAP_BEFORE, Some(2_000)),
        "no fractional-gap sample"
    );
    assert_gap_law(&[first, accepted[0].clone()]);
    let events = drain_ring(&harness);
    assert!(overflows(&events).is_empty());
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(accepted[0].first_sample_time.domain(), 2_000));
}

#[test]
fn mr_19_each_receive_segment_raises_its_own_event() {
    // RM-38: the once-per-segment memory lives with the receive segment, so a `Stop` and a
    // `start_rx` whose first block finds the link still full raise a second event, in the new clock.
    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    harness.step(2_003_999_001).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(2_010_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    let records: Vec<_> = harness.clocks.sample_clock_records().into_iter().filter(|record| record.stream() == Some(&rid("mock/rx/s0"))).collect();
    assert_eq!(records.len(), 2, "the stopped clock and its successor's");
    assert_ne!(records[0].domain, records[1].domain);
    let events = drain_ring(&harness);
    let links = link_backpressures(&events);
    assert_eq!(links.len(), 2, "each segment raises its own event");
    assert_eq!((links[0].source.clone(), links[0].time), (node_src("mock/rx/s0"), TimePoint::new(records[0].domain, 2_000)));
    assert_eq!((links[1].source.clone(), links[1].time), (node_src("mock/rx/s0"), TimePoint::new(records[1].domain, 0)), "the successor's first refused block is its sample 0");
    // The first segment discards [2000, 10000) (8000); the successor's first two blocks, at 0 and
    // 2000, find the link full before the step at 30 ms ends (4000).
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 12_000, "the stat adds both segments");
    assert_eq!(stat(&harness, "rx_blocks"), 1);
    assert!(overflows(&events).is_empty());
}

#[test]
fn mr_19_a_stop_inside_a_stretch_makes_no_event_and_counts_to_the_cut() {
    // RM-38, MR-19: an orderly `Stop` inside a stretch ends the segment with no report; the stat
    // counts every discarded sample to the cut, the block it cuts clipped at the cut.
    for (cut, discarded) in [(30_000i64, 28_000u64), (29_500, 27_500)] {
        let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 1)));
        harness.arm_start(2_000_000_000).unwrap();
        harness.step(2_001_999_001).unwrap();
        harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
        harness.step(2_000_000_000 + cut * 1_000).unwrap();
        harness.step(2_200_000_000).unwrap();
        let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
        assert_eq!(record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()), Some(2_000_000_000 + cut * 1_000), "the clock ends at the cut");
        assert_eq!(stat(&harness, "rx_link_discarded_samples"), discarded, "the discarded span to the cut");
        assert_eq!(stat(&harness, "rx_blocks"), 1);
        let headers = received(&harness);
        assert_eq!(
            headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(),
            [(0, 2_000)],
            "only block 0 was delivered"
        );
        assert_gap_law(&headers);
        let events = drain_ring(&harness);
        assert!(overflows(&events).is_empty(), "no report from a stretch, at the cut or after it");
        assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(record.domain, 2_000));
    }
}

#[test]
fn mr_19_a_fault_before_the_discards_reports_its_loss_with_the_accepted_block() {
    let gap = gap_samples();
    // (a) MK5a, RM-17: an overrun at 1 ms cuts block 0 at sample 1000 and restarts the segment at
    // 1000 + G. The restart block is discarded; the next accepted block carries the whole jump,
    // and the event states the device's loss only, at its first lost sample.
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))]);
    assert_eq!(harness.link.as_ref().unwrap().queued(), 1, "block 0 [0, 1000) holds the link");
    harness.step(2_000_000_000 + (1_000 + gap + 2_999) * 1_000 + 1).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().queued(), 1, "the restart block was discarded, not queued");
    let first = harness.link.as_ref().unwrap().receive().unwrap().0.header().clone();
    assert_eq!((first.first_sample_time.ticks_in(first.first_sample_time.domain()).unwrap(), first.len, first.lost), (0, 1_000, None), "block 0 was cut at the fault");
    let domain = first.first_sample_time.domain();
    // MR-19, RM-38: a refused publish consumes no pending report; the discard raises its own event.
    let mut events = drain_ring(&harness);
    assert!(overflows(&events).is_empty(), "the fault's event waits for the block a link accepts");
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(domain, 1_000 + gap));
    harness.step(2_000_000_000 + (3_000 + gap + 1_999) * 1_000 + 1).unwrap();
    let accepted = received(&harness);
    assert_eq!(
        (accepted[0].first_sample_time.ticks_in(accepted[0].first_sample_time.domain()).unwrap(), accepted[0].len, accepted[0].flags, accepted[0].lost),
        (3_000 + gap, 2_000, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(gap as u64 + 2_000)),
        "the whole jump: the fault's G and the discarded 2000"
    );
    assert_gap_law(&[first, accepted[0].clone()]);
    assert_eq!(stat(&harness, "rx_blocks"), 2);
    assert_eq!(stat(&harness, "rx_samples"), 3_000);
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 2_000);
    events.extend(drain_ring(&harness));
    assert_eq!(
        overflows(&events),
        [(TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: gap as u64 })],
        "one event, the device's loss only, at its first lost sample, carried by the accepted block"
    );
    assert_eq!(link_backpressures(&events).len(), 1);
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "the row keeps what the fault injected");

    // (b) MK5b: the same with a sequence error at 1 ms, which loses `block_len` and does not restart:
    // the discarded block is [3000, 5000) and the accepted one begins at 5000.
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_sequence_error", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    assert_eq!(fault_rows(&harness, "rx_sequence_error"), [(serde_json::json!(true), serde_json::json!(2_000))]);
    harness.step(2_000_000_000 + (5_000 - 1) * 1_000 + 1).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().queued(), 1, "the block at 3000 was discarded");
    let first = harness.link.as_ref().unwrap().receive().unwrap().0.header().clone();
    let domain = first.first_sample_time.domain();
    let mut events = drain_ring(&harness);
    assert!(overflows(&events).is_empty(), "the refused publish consumes no pending report");
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(domain, 3_000));
    harness.step(2_000_000_000 + (7_000 - 1) * 1_000 + 1).unwrap();
    let accepted = received(&harness);
    assert_eq!(
        (accepted[0].first_sample_time.ticks_in(accepted[0].first_sample_time.domain()).unwrap(), accepted[0].len, accepted[0].flags, accepted[0].lost),
        (5_000, 2_000, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, Some(4_000))
    );
    assert_gap_law(&[first, accepted[0].clone()]);
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 2_000);
    events.extend(drain_ring(&harness));
    assert_eq!(overflows(&events), [(TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Sequence, lost: 2_000 })], "the sequence report's own loss, not the jump");
    assert_eq!(link_backpressures(&events).len(), 1);
}

#[test]
fn mr_19_an_abort_in_a_stretch_cuts_at_its_first_sample() {
    // RM-16, RM-38: a discard does not move the first sample no accepted block carries, so an
    // abort inside the stretch cuts at `a`; the discards before it are not retracted (Q3).
    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    harness.step(2_003_999_001).unwrap();
    harness.step(2_005_999_001).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().queued(), 1, "the link holds block 0");
    harness.mock.stop(StopMode::Abort).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!(record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()), Some(2_002_000_000), "the abort cuts at a = 2 000, not after the stretch");
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 4_000, "Q3: the two discarded blocks before the cut are not retracted");
    assert_eq!(stat(&harness, "rx_blocks"), 1);
    let headers = received(&harness);
    assert_eq!(
        headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(),
        [(0, 2_000)],
        "only block 0 was delivered"
    );
    assert_gap_law(&headers);
    let events = drain_ring(&harness);
    assert!(overflows(&events).is_empty(), "no tail: a stretch is no report");
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(record.domain, 2_000));
}

#[test]
fn mr_19_a_fault_after_discards_reports_the_device_loss_only() {
    // Q1, RM-17, RM-38: a fault after a stretch makes a report of its own loss, stamped at its
    // first lost sample; the carrying block's `lost` is still the whole jump.
    let gap = gap_samples();
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 10_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    for stop in [3_999_001i64, 5_999_001, 7_999_001, 9_999_001] {
        harness.step(2_000_000_000 + stop).unwrap();
    }
    harness.step(2_010_000_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "k_f = 10 000, k_g = 10 000 + G");
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 8_000, "[2000, 10000) discarded before the fault");
    let first = harness.link.as_ref().unwrap().receive().unwrap().0.header().clone();
    harness.step(2_000_000_000 + (10_000 + gap + 1_999) * 1_000 + 1).unwrap();
    let accepted = received(&harness);
    assert_eq!(
        (accepted[0].first_sample_time.ticks_in(accepted[0].first_sample_time.domain()).unwrap(), accepted[0].len, accepted[0].flags, accepted[0].lost),
        (10_000 + gap, 2_000, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(gap as u64 + 8_000)),
        "the header's `lost` is the whole jump"
    );
    assert_gap_law(&[first, accepted[0].clone()]);
    let domain = accepted[0].first_sample_time.domain();
    assert_eq!(stat(&harness, "rx_blocks"), 2);
    assert_eq!(stat(&harness, "rx_samples"), 4_000);
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 8_000, "the stat is the discards, not the device loss");
    let events = drain_ring(&harness);
    assert_eq!(
        overflows(&events),
        [(TimePoint::new(domain, 10_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: gap as u64 })],
        "the device's own loss, at 10 000, not the jump's 8 000 + G"
    );
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(domain, 2_000));

    // The variant: the link stays full across the restart block too, so it is discarded as well.
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    for stop in [3_999_001i64, 5_999_001, 7_999_001, 9_999_001] {
        harness.step(2_000_000_000 + stop).unwrap();
    }
    harness.step(2_010_000_000).unwrap();
    harness.step(2_000_000_000 + (12_000 + gap - 1) * 1_000 + 1).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().queued(), 1, "the restart block [10000 + G, 12000 + G) was discarded too");
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 10_000);
    let first = harness.link.as_ref().unwrap().receive().unwrap().0.header().clone();
    harness.step(2_000_000_000 + (14_000 + gap - 1) * 1_000 + 1).unwrap();
    let accepted = received(&harness);
    assert_eq!(
        (accepted[0].first_sample_time.ticks_in(accepted[0].first_sample_time.domain()).unwrap(), accepted[0].len, accepted[0].flags, accepted[0].lost),
        (12_000 + gap, 2_000, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(gap as u64 + 10_000))
    );
    assert_gap_law(&[first, accepted[0].clone()]);
    let domain = accepted[0].first_sample_time.domain();
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 10_000);
    let events = drain_ring(&harness);
    assert_eq!(
        overflows(&events),
        [(TimePoint::new(domain, 10_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: gap as u64 })],
        "one report, the device's loss, whether one block or two were discarded"
    );
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(domain, 2_000));
}

#[test]
fn mr_19_an_abort_after_a_fault_and_a_discard_counts_the_device_loss_to_its_cut() {
    // RM-17, RM-38, MR-19 (#126, Sol M1): block 0 [0, 1000) is cut by an overrun and accepted, the
    // restart block is discarded, and an abort cuts at 1000, the first sample no accepted block
    // carries: the fault's loss [1000, 1000 + G) lies past the cut, so no tail is emitted.
    let gap = gap_samples();
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    harness.step(2_000_000_000 + (1_000 + gap + 2_999) * 1_000 + 1).unwrap();
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 2_000, "the restart block was discarded");
    harness.mock.stop(StopMode::Abort).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!(record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()), Some(2_001_000_000), "the abort cuts at the first sample no accepted block carries");
    let events = drain_ring(&harness);
    assert!(overflows(&events).is_empty(), "the loss lies past the cut: {events:?}");
}

#[test]
fn mr_19_a_fault_inside_a_stretch_then_a_stop_reports_the_device_loss_to_the_cut() {
    // Q1, MR-19, MR-27: the fault inside the stretch reports the device's loss up to the cut,
    // from its first lost sample; the discarded samples are not in it.
    let gap = gap_samples();
    assert!(10_000 + gap > 30_000, "the Stop's cut is inside the fault's gap");
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 10_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    for stop in [3_999_001i64, 5_999_001, 7_999_001, 9_999_001] {
        harness.step(2_000_000_000 + stop).unwrap();
    }
    harness.step(2_010_000_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))]);
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_030_000_000).unwrap();
    let headers = received(&harness);
    assert_eq!(
        headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(),
        [(0, 2_000)],
        "only block 0 was delivered"
    );
    let domain = headers[0].first_sample_time.domain();
    assert_eq!(
        rx_tails(&harness),
        [(TimePoint::new(domain, 10_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 20_000 })],
        "the device loss to the cut: 30 000 - 10 000, the 8 000 discards excluded"
    );
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 8_000);
    assert_eq!(stat(&harness, "rx_blocks"), 1);
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!(record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()), Some(2_030_000_000));
}

#[test]
fn mr_19_a_refused_first_block_registers_the_clock_and_the_first_accepted_block_counts_from_the_origin() {
    // RM-25, RM-38, SC-13: `publish_rx` registers the receive clock before it knows the link
    // refused, so a segment whose first block was discarded has a clock and the event is stamped
    // in it; the first accepted block's `lost` is its index, and no restart arithmetic applies.
    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 1)));
    harness.link.as_ref().unwrap().prefill();
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the refused first block registered the receive clock");
    assert_eq!(harness.link.as_ref().unwrap().queued(), 1, "the pre-filled link held it, and stays full");
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 2_000);
    assert!(harness.link.as_ref().unwrap().receive().is_some(), "the pre-fill, not a block");
    harness.step(2_003_999_001).unwrap();
    let headers = received(&harness);
    assert_eq!(
        (headers[0].first_sample_time.ticks_in(headers[0].first_sample_time.domain()).unwrap(), headers[0].len, headers[0].flags, headers[0].lost),
        (2_000, 2_000, BlockFlags::GAP_BEFORE, Some(2_000)),
        "the first accepted block carries its index as `lost`"
    );
    assert_gap_law(&headers);
    assert_eq!(headers[0].first_sample_time.domain(), record.domain);
    assert_eq!(stat(&harness, "rx_blocks"), 1);
    assert_eq!(stat(&harness, "rx_samples"), 2_000);
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 2_000);
    let events = drain_ring(&harness);
    assert!(overflows(&events).is_empty());
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(record.domain, 0));

    // A capacity-0 link and a `Stop` at 20 000: every block up to the cut is discarded, and the
    // segment ends empty with no report and its clock at the cut (was a tail of 20 000).
    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 0)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    assert!(received(&harness).is_empty(), "a capacity-0 link accepts no block");
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_020_000_000).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!(record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()), Some(2_020_000_000), "the clock ends at the cut");
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 20_000);
    assert_eq!(stat(&harness, "rx_blocks"), 0);
    let events = drain_ring(&harness);
    assert!(overflows(&events).is_empty(), "no report from a stretch");
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(record.domain, 0));
}

#[test]
fn mr_19_a_tail_after_a_refused_first_block_is_timed_in_the_registered_clock() {
    // MR-19, MR-27: a segment whose first block was discarded registered its clock; a fault inside
    // the stretch and a `Stop` inside the fault's gap make one tail stamped in that clock, at the
    // fault's first lost sample, its `lost` the device loss to the cut.
    let gap = gap_samples();
    assert!(20_000 < 5_000 + gap, "the Stop's cut is inside the fault's gap");
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 5_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 0)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the refused first block registered the receive clock");
    harness.step(2_005_000_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "k_f = 5 000");
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 5_000, "[0, 5000) discarded before the fault");
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_020_000_000).unwrap();
    assert_eq!(
        rx_tails(&harness),
        [(TimePoint::new(record.domain, 5_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 15_000 })],
        "the device loss to the cut (20 000 - 5 000), in the registered clock"
    );
    let ended = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!(ended.ended_at.map(|end| end.ticks_in(ROOT).unwrap()), Some(2_020_000_000));
}

#[test]
fn mr_37_pending_reports_keep_the_first_sample_the_causes_and_the_gaps() {
    // MR-37, RM-17, RM-38: the fault reports of one carry merge into one small record — the
    // smallest first lost sample, the summed device loss and `overrun` over `sequence` — and the
    // intervals they lost, which a cut clips (N108-153/154/155, N108-31's family).
    //
    // (1) A capacity-0 `Block` link discards every block: with RM-38 there is no restart, so
    // [0, 2000), [2000, 4000), … are discarded up to the `Stop` at 300 ms. No report is pending,
    // so the segment ends with no `RX_OVERFLOW`; one event is raised at the first block, sample 0.
    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 0)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    harness.step(2_141_999_001).unwrap();
    harness.step(2_281_999_001).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_300_000_000).unwrap();
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 300_000, "every block to the cut, 2000 at a time");
    assert_eq!(stat(&harness, "rx_blocks"), 0);
    let events = drain_ring(&harness);
    assert!(overflows(&events).is_empty(), "a discard is no report");
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(record.domain, 0));

    // (2) A sequence report and an overrun report, in the two orders the fault generator can list
    // them, around one discarded block. The event is an overrun at the smallest first sample and
    // states the device loss only (Q1): the discarded block is not in it, but it is in the header.
    // With `gap` = G + w = 144 996 (RM-17). Sequence first: the sequence error loses [1 000, 3 000) (2 000), the overrun restarts at
    // 2 000 + gap (losing gap - 1 000 = 143 996), so the device loss is 145 996; the block at 2 000 + gap = 146 996
    // is discarded and the next is accepted at 148 996, carrying 2 000 + 145 996 = 147 996.
    // Overrun first: [1 000, 1 000 + gap) (144 996), then the sequence error's [1 000 + gap, 3 000 + gap)
    // (2 000), so the device loss is 146 996; the block at 1 000 + gap + 2 000 = 147 996 is discarded
    // and the next is accepted at 149 996, carrying 146 996 + 2 000 = 148 996.
    let gap = gap_samples();
    for (early, late, restart, device_loss, overflow_lost, sequence_lost) in
        [("rx_sequence_error", "rx_overflow", 2_000 + gap, 2_000 + gap - 1_000, gap - 1_000, 2_000), ("rx_overflow", "rx_sequence_error", 1_000 + gap + 2_000, gap + 2_000, gap, 2_000)]
    {
        let env = [(
            "sim.faults",
            serde_json::json!([
                { "at_ns": 1_000_000, "fault": early, "target": "radio" },
                { "at_ns": 2_000_000, "fault": late, "target": "radio" }
            ]),
        )];
        let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 1)));
        harness.arm_start(2_000_000_000).unwrap();
        // The block at `restart` finds the link full and is discarded.
        harness.step(2_000_000_000 + (restart + 1_999) * 1_000 + 1).unwrap();
        assert_eq!(harness.link.as_ref().unwrap().queued(), 1, "{early} first: block 0 holds the link");
        assert_eq!(stat(&harness, "rx_link_discarded_samples"), 2_000);
        let first = harness.link.as_ref().unwrap().receive().unwrap().0.header().clone();
        assert_eq!((first.first_sample_time.ticks_in(first.first_sample_time.domain()).unwrap(), first.len), (0, 1_000), "{early} first: the fault's block filled the link");
        assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(overflow_lost))], "{early} first: the overrun's row");
        assert_eq!(fault_rows(&harness, "rx_sequence_error"), [(serde_json::json!(true), serde_json::json!(sequence_lost))], "{early} first: the sequence error's row");
        let mut events = drain_ring(&harness);
        assert!(overflows(&events).is_empty(), "{early} first: a refused publish consumes no report");
        assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(first.first_sample_time.domain(), restart));
        // The next block is accepted and carries the whole jump.
        harness.step(2_000_000_000 + (restart + 2_000 + 1_999) * 1_000 + 1).unwrap();
        let accepted = received(&harness);
        assert_eq!(
            (accepted[0].first_sample_time.ticks_in(accepted[0].first_sample_time.domain()).unwrap(), accepted[0].len, accepted[0].flags, accepted[0].lost),
            (restart + 2_000, 2_000, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED | BlockFlags::SEQ_DISCONTINUITY, Some((device_loss + 2_000) as u64)),
            "{early} first: the whole jump, both faults' flags"
        );
        assert_gap_law(&[first, accepted[0].clone()]);
        let domain = accepted[0].first_sample_time.domain();
        events.extend(drain_ring(&harness));
        assert_eq!(
            overflows(&events),
            [(TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: device_loss as u64 })],
            "{early} first: overrun wins, the device loss only, at the smallest first sample"
        );
        assert_eq!(link_backpressures(&events).len(), 1);
    }
}

#[test]
fn mr_19_an_abort_at_a_refused_first_block_ends_its_clock_at_the_origin() {
    // MR-19, MR-25, RM-17, RM-43: `publish_rx` registers the segment's clock before the link answers,
    // so a segment whose first block was refused has a clock and no delivered block; an abort
    // cutting it at its origin ends that clock there, and the segment cut at sample 0 has no row.
    // Catches: the `None` arm does not end the registered clock (ended_at stays None).
    let check = |harness: &Harness, rx_blocks: i64| {
        let record = harness.clocks.sample_clock_records().into_iter().rfind(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
        assert_eq!(record.ended_at, Some(record.origin), "the clock ends at the segment's origin");
        let rows = harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.segments").unwrap()].as_array().unwrap().clone();
        let origin = serde_json::to_value(record.origin).unwrap();
        assert!(rows.iter().all(|row| !(row["direction"] == "rx" && row["stream"] == 0 && row["origin"] == origin)), "a segment cut at sample 0 has no row at its origin {origin}: {rows:?}");
        assert!(rx_tails(harness).is_empty(), "a loss of 0 before the cut produces no event");
        assert!(
            harness.clocks.sample_clock_records().iter().filter(|record| record.stream() == Some(&rid("mock/rx/s0"))).all(|record| record.ended_at.is_some()),
            "every clock of the stream is ended"
        );
        assert_eq!(harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()]["rx_blocks"], serde_json::json!(rx_blocks));
    };
    // Case "capacity 0": block 0 [0, 2 000) is refused and registers the clock; `undelivered`
    // stays 0, so the abort cuts at the origin.
    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 0)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().queued(), 0, "a capacity-0 link refuses every block");
    let records: Vec<_> = harness.clocks.sample_clock_records().into_iter().filter(|record| record.stream() == Some(&rid("mock/rx/s0"))).collect();
    assert_eq!(records.len(), 1, "the refused first block registered the receive clock");
    assert!(records[0].ended_at.is_none(), "the clock is not ended before the abort");
    harness.mock.stop(StopMode::Abort).unwrap();
    check(&harness, 0);

    // Case "second segment on a capacity-1 link": block 0 is accepted and holds the link; a
    // Stop at 2.010 s cuts sample 10 000, and `start_rx` begins the successor at
    // 2.010 s + 2 000 samples (one receive call) + 3 ms + 10 ms = 2.025 s; its blocks [0, 2000)
    // and [2000, 4000) are discarded inside the step at 2.030 s, which raises the successor's event.
    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().queued(), 1, "block 0 is accepted and never drained");
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(2_010_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    let records: Vec<_> = harness.clocks.sample_clock_records().into_iter().filter(|record| record.stream() == Some(&rid("mock/rx/s0"))).collect();
    assert_eq!(records.len(), 2, "the stopped clock and the successor's");
    assert!(records[1].ended_at.is_none(), "the refused first block of the successor registered its clock");
    let first_end = records[0].ended_at.expect("the stopped clock ended").ticks_in(records[0].root).unwrap();
    assert!(records[1].origin.ticks_in(records[1].root).unwrap() > first_end, "the successor begins after the stopped clock ended");
    assert_eq!(stat(&harness, "rx_blocks"), 1, "only block 0 was accepted");
    // RM-38: no report comes from either stretch. The first segment discarded [2000, 10000)
    // (8000); the successor's two blocks [0, 2000) and [2000, 4000) add 4000.
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 12_000);
    let events = drain_ring(&harness);
    assert!(overflows(&events).is_empty(), "no tail from the Stop's stretch");
    let links = link_backpressures(&events);
    assert_eq!(links.len(), 2, "one event per receive segment");
    assert_eq!((links[0].source.clone(), links[0].time), (node_src("mock/rx/s0"), TimePoint::new(records[0].domain, 2_000)));
    assert_eq!((links[1].source.clone(), links[1].time), (node_src("mock/rx/s0"), TimePoint::new(records[1].domain, 0)));
    harness.mock.stop(StopMode::Abort).unwrap();
    check(&harness, 1);
}

#[test]
fn mr_20_a_loss_inside_a_stretch_keeps_the_count_and_makes_no_tail() {
    // MR-20, RM-38: a device loss inside a stretch ends the segment at the loss's instant; the
    // discards up to it stay counted and the stretch invents no report (a loss is no fault report).
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 6_000_000, "fault": "device_lost", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 1)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    harness.step(2_003_999_001).unwrap();
    let error = harness.step(2_006_000_000).unwrap_err();
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost, "the loss ends the device");
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!(record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()), Some(2_006_000_000), "the clock ends at the loss");
    assert_eq!(stat(&harness, "rx_link_discarded_samples"), 4_000, "the discards up to the loss");
    assert_eq!(stat(&harness, "rx_blocks"), 1);
    let headers = received(&harness);
    assert_eq!(headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(), [(0, 2_000)]);
    let events = drain_ring(&harness);
    assert!(overflows(&events).is_empty(), "a loss with no report makes no tail");
    assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(record.domain, 2_000));
}

#[test]
fn mr_37_the_overflow_follows_the_publish_of_the_block_that_carries_it() {
    // RM-17, MR-37: a report's `RX_OVERFLOW` is emitted with the first block a link accepts, after
    // that block's publish. A link that reads the collector inside its own `publish` sees no
    // report for the block it is being handed.
    let gap = gap_samples();
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 1)));
    let events = harness.events.clone();
    harness.link.as_ref().unwrap().on_publish(Box::new(move || events.counters().iter().filter(|row| row.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).map(|row| row.count).sum()));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_999_001).unwrap();
    harness.step(2_000_000_000 + (1_000 + gap + 2_999) * 1_000 + 1).unwrap();
    let observed = harness.link.as_ref().unwrap().observed();
    assert_eq!(observed.len(), 2, "block 0's and the discarded restart block's publishes");
    assert!(observed.iter().all(|(_, _, held)| *held == 0), "no `RX_OVERFLOW` exists before the carrying block's publish: {observed:?}");
    assert_eq!(harness.link.as_ref().unwrap().receive().map(|(block, _)| block.header().len), Some(1_000), "block 0");
    harness.step(2_000_000_000 + (3_000 + gap + 1_999) * 1_000 + 1).unwrap();
    let observed = harness.link.as_ref().unwrap().observed();
    assert_eq!(observed.last().copied(), Some((3_000 + gap, PublishOutcome::Accepted, 0)), "the carrying block's own publish held none");
    // The next publish happens after the carrying block's publish returned, so the event is there.
    harness.step(2_000_000_000 + (5_000 + gap + 1_999) * 1_000 + 1).unwrap();
    assert_eq!(harness.link.as_ref().unwrap().observed().last().map(|entry| entry.2), Some(1), "the event follows the carrying block's publish");
    assert_eq!(overflows(&drain_ring(&harness)).len(), 1);
}

#[test]
fn mr_20_faults_fire_at_their_instants() {
    // The second fault for `radio` comes after the overrun's restart gap (the profile's `overflow_restart_gap_ns`),
    // at gap + 10 ms: inside the gap the two losses would add up on the block at 1 ms + gap + 2 ms (MR-21).
    let env = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" },
            { "at_ns": 2_000_000, "fault": "rx_sequence_error", "target": "other" },
            { "at_ns": gap_ns() + 10_000_000, "fault": "rx_sequence_error", "target": "radio" }
        ]),
    )];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_000_000).unwrap();
    harness.step(2_002_000_000).unwrap();
    // RM-17: the overrun's event comes with the block at 1 ms + the gap, which carries its loss, and
    // its row was written when it fired (MR-20; spec 22, VH-5).
    harness.step(2_000_000_000 + (1_000 + gap_samples() + 1_999) * 1_000 + 1).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!(events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).count(), 1);
    let overflow = events.iter().find(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).unwrap();
    let rx_domain = harness.clocks.sample_clock_records().iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).unwrap().domain;
    assert_eq!(overflow.source, node_src("mock/rx/s0"));
    assert_eq!(overflow.time, TimePoint::new(rx_domain, 1_000));
    let faults = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    assert_eq!(faults.as_array().unwrap().len(), 1);
    assert_eq!(faults[0]["fault"], "rx_overflow");
    assert_eq!(faults[0]["applied"], true);
    harness.mock.stop(StopMode::Orderly).unwrap();
    let faults = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    assert_eq!(faults.as_array().unwrap().len(), 2);
    assert_eq!(faults[1]["fault"], "rx_sequence_error");
    assert_eq!(faults[1]["applied"], false);
    assert_eq!(faults[1]["lost"], 0);

    let no_stream_env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut no_stream = Harness::new("x3xx", &[("radio.rx.c0.stream", eq(Scalar::from(-1)))], &[], &no_stream_env, None);
    no_stream.arm_start(2_000_000_000).unwrap();
    no_stream.step(2_001_000_000).unwrap();
    let faults = &no_stream.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    assert_eq!(faults.as_array().unwrap().len(), 1);
    assert_eq!(faults[0]["applied"], false);
    assert_eq!(faults[0]["lost"], 0);

    let lost_env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "device_lost", "target": "radio" }]))];
    let mut lost = Harness::new("ideal", &[], &[], &lost_env, None);
    lost.arm_start(0).unwrap();
    let error = lost.step(1_000_000).unwrap_err();
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    lost.auth.advance_to(TimePoint::new(ROOT, 1_000_001)).unwrap();
    assert!(!lost.mock.step(TimePoint::new(ROOT, 1_000_001)).unwrap().progressed);
    lost.mock.stop(StopMode::Abort).unwrap();
    let faults = &lost.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    assert_eq!(faults.as_array().unwrap().len(), 1);
    assert_eq!(faults[0]["fault"], "device_lost");
    assert_eq!(faults[0]["applied"], true);

    let pre_start_env = [("sim.faults", serde_json::json!([{ "at_ns": 5_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut pre_start = Harness::new_with_options("x3xx", &[], &[], &pre_start_env, None, ExecutionClass::Simulation, Rational::new(2_000_000_000, 1).unwrap(), 0, "rx0").unwrap();
    pre_start.mock.stop(StopMode::Abort).unwrap();
    let faults = &pre_start.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    assert_eq!(faults[0]["at"], serde_json::to_value(TimePoint::new(ROOT, 10_000_000)).unwrap());
    assert_eq!(faults[0]["applied"], false);
    assert_eq!(faults[0]["lost"], 0);

    let mut failed_start =
        Harness::new_with_options("x3xx", &[], &[], &pre_start_env, Some((BackPressure::DropOldest, 8)), ExecutionClass::Simulation, Rational::new(2_000_000_000, 1).unwrap(), 0, "rx0").unwrap();
    let rx_handle = failed_start.clocks.declared_sample_clocks().into_iter().find(|handle| handle.stream() == Some(&rid("mock/rx/s0"))).unwrap();
    failed_start.clocks.register_sample_clock(&rx_handle, 0).unwrap();
    failed_start.mock.arm().unwrap();
    // RM-25: the receive clock is registered at its first block, so the clash is found then.
    failed_start.mock.start(Some(TimePoint::new(ROOT, 5_000_000_000))).unwrap();
    let error = failed_start.step(5_004_000_001).unwrap_err();
    assert!(error.message.contains("already registered"));
    failed_start.mock.cleanup();
    let faults = &failed_start.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    assert_eq!(faults[0]["at"], serde_json::to_value(TimePoint::new(ROOT, 5_010_000_000)).unwrap());

    let stopped_rx_env = [("sim.faults", serde_json::json!([{ "at_ns": 3_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut stopped_rx = Harness::new("x3xx", &[], &[], &stopped_rx_env, Some((BackPressure::DropOldest, 8)));
    stopped_rx.arm_start(2_000_000_000).unwrap();
    stopped_rx.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    stopped_rx.step(2_001_000_000).unwrap();
    stopped_rx.step(2_002_000_000).unwrap();
    stopped_rx.step(2_003_000_000).unwrap();
    let faults = &stopped_rx.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    assert_eq!(faults.as_array().unwrap().len(), 1);
    assert_eq!(faults[0]["applied"], false);
    assert_eq!(faults[0]["lost"], 0);
    assert_eq!(
        stopped_rx
            .events
            .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
            .iter()
            .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW)
            .count(),
        0
    );

    let tail_fault_env = [("sim.faults", serde_json::json!([{ "at_ns": 1_500_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut tail_fault = Harness::new("x3xx", &[], &[], &tail_fault_env, Some((BackPressure::DropOldest, 8)));
    tail_fault.arm_start(2_000_000_000).unwrap();
    tail_fault.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    tail_fault.step(2_001_000_000).unwrap();
    tail_fault.step(2_001_500_000).unwrap();
    // RM-16: the `Stop` cuts at its instant, with no tail, so the overrun after it finds no
    // stream running and is recorded unapplied (MR-20; spec 22, VH-3, VH-5).
    let faults = &tail_fault.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    assert_eq!(faults[0]["applied"], false);
    assert_eq!(faults[0]["lost"], 0);
    let stats = &tail_fault.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()];
    assert_eq!(stats["rx_samples"], 1_000);
    assert_eq!(
        tail_fault
            .events
            .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
            .iter()
            .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW)
            .count(),
        0
    );
}

/// Every event the harness's ring holds now, drained (RS-34).
fn drain_ring(harness: &Harness) -> Vec<Event> {
    harness.events.drain(TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
}

/// The `RX_OVERFLOW` events of one drained ring in RM-24's decoded form (RM-22, MR-37).
fn overflows(events: &[Event]) -> Vec<(TimePoint, RxOverflowPayload)> {
    events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).map(|event| (event.time, RxOverflowPayload::from_payload(&event.payload).unwrap())).collect()
}

/// RM-38's events of one drained ring, in delivery order.
fn link_backpressures(events: &[Event]) -> Vec<&Event> {
    events.iter().filter(|event| event.kind.as_str() == EventKind::LINK_BACKPRESSURE).collect()
}

/// RM-38: the segment raised exactly one `ezsdr.LINK_BACKPRESSURE`, from the stream's node, at
/// `at`, warning, payload `{}`.
fn assert_one_backpressure(events: &[Event], source: &str, at: TimePoint) {
    let links = link_backpressures(events);
    assert_eq!(links.len(), 1, "one event for the segment: {:?}", links.iter().map(|event| (event.source.clone(), event.time)).collect::<Vec<_>>());
    assert_eq!(links[0].source, node_src(source));
    assert_eq!(links[0].time, at);
    assert_eq!(links[0].severity, Severity::Warning);
    assert_eq!(links[0].payload, serde_json::json!({}), "MR-28: the payload is `{{}}`; the node names the port");
}

/// One `ezsdr.radio.mock.stats` counter (MR-27, MR-36).
fn stat(harness: &Harness, name: &str) -> serde_json::Value {
    harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()][name].clone()
}

/// SC-13 for one receive segment's accepted blocks: `GAP_BEFORE` iff the block lost samples, each
/// block's `first` the previous one's end plus its own `lost`, and a segment's first block's `lost`
/// its index (MR-19, RM-38).
fn assert_gap_law(blocks: &[BlockHeader]) {
    for (index, block) in blocks.iter().enumerate() {
        let first = block.first_sample_time.ticks_in(block.first_sample_time.domain()).unwrap();
        let lost = block.lost.unwrap_or(0) as i64;
        assert_eq!(block.flags.contains(BlockFlags::GAP_BEFORE), lost > 0, "SC-13: GAP_BEFORE iff samples were lost, at {first}");
        if index == 0 {
            assert_eq!(first, lost, "SC-13: a segment's first block carries its index as its `lost`");
        } else {
            let previous = &blocks[index - 1];
            let end = previous.first_sample_time.ticks_in(previous.first_sample_time.domain()).unwrap() + i64::from(previous.len);
            assert_eq!(first, end + lost, "SC-13: the next block begins where the previous one ended plus its `lost`");
        }
    }
}

fn rx_overflows(harness: &Harness) -> Vec<(TimePoint, RxOverflowPayload)> {
    harness
        .events
        .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
        .into_iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW)
        .map(|event| (event.time, RxOverflowPayload::from_payload(&event.payload).unwrap()))
        .collect()
}

/// The `RX_OVERFLOW` events a drained ring holds, each checked for the node it came from and
/// the object RM-24 gives it before it is read (RM-22, RM-24, MR-37).
fn rx_tails(harness: &Harness) -> Vec<(TimePoint, RxOverflowPayload)> {
    harness
        .events
        .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
        .into_iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW)
        .map(|event| {
            assert_eq!(event.source, EventSource::Node { node: rid("mock/rx/s0") });
            assert_eq!(event.payload.as_object().map(serde_json::Map::len), Some(2), "RS-32d: the named object");
            (event.time, RxOverflowPayload::from_payload(&event.payload).unwrap())
        })
        .collect()
}

/// The `faults` rows of one fault kind, as `(applied, lost)`, in the order written (MR-27).
fn fault_rows(harness: &Harness, kind: &str) -> Vec<(serde_json::Value, serde_json::Value)> {
    let faults = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    faults.as_array().unwrap().iter().filter(|row| row["fault"] == kind).map(|row| (row["applied"].clone(), row["lost"].clone())).collect()
}

fn received(harness: &Harness) -> Vec<BlockHeader> {
    let mut headers = Vec::new();
    while let Some((block, _)) = harness.link.as_ref().unwrap().receive() {
        headers.push(block.header().clone());
    }
    headers
}

#[test]
fn mr_20a_the_overflow_comes_with_the_block_that_carries_it() {
    // RM-17: an overrun at 1 ms on x3xx at 1 MS/s loses the profile's restart gap in samples
    // (a block at 1 ms + the gap): its RX_OVERFLOW waits for that block, which carries the loss, as a USRP
    // reports an overflow with the next packet (UR-18, MR-37); its row is written when it
    // fires (MR-20; spec 22, VH-5).
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 16)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_002_000_000).unwrap();
    let headers = received(&harness);
    assert_eq!(headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(), [(0, 1_000)]);
    assert!(rx_overflows(&harness).is_empty());
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap_samples()))]);

    harness.step(2_000_000_000 + gap_ns() + 10_000_000).unwrap();
    let rx_domain = harness.clocks.sample_clock_records().iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).unwrap().domain;
    assert_eq!(rx_overflows(&harness), [(TimePoint::new(rx_domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: gap_samples() as u64 })]);
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap_samples()))]);
    let headers = received(&harness);
    assert_eq!((headers[0].first_sample_time.ticks_in(headers[0].first_sample_time.domain()).unwrap(), headers[0].lost), (1_000 + gap_samples(), Some(gap_samples() as u64)));
    assert_eq!(headers[0].flags, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED);
    assert!(headers[1..].iter().all(|header| header.lost.is_none()));
}

/// The `rejected` rows, as `(kind, reason, at)`, in the order written (MR-27).
fn rejected_rows(harness: &Harness) -> Vec<(String, String, i64)> {
    let rows = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()];
    rows.as_array().unwrap().iter().map(|row| (row["kind"].as_str().unwrap().to_owned(), row["reason"].as_str().unwrap().to_owned(), row["at"]["ticks"].as_i64().unwrap())).collect()
}

fn device_lost_at(at_ns: i64) -> serde_json::Value {
    serde_json::json!({ "at_ns": at_ns, "fault": "device_lost", "target": "radio" })
}

const LOST: &str = "MR-20: device lost";

/// Exactly one event: the refusal of the update lost with the device.
fn assert_one_update_refusal(harness: &Harness) {
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    let [event] = &events[..] else { panic!("one refusal: {events:?}") };
    assert_eq!(event.kind.as_str(), ezsdr_radio::kinds::COMMAND_REJECTED);
    assert_eq!((&event.payload["kind"], &event.payload["reason"], event.payload["action"].is_u64()), (&serde_json::json!("update_parameter"), &serde_json::json!(LOST), true));
}

#[test]
fn mr_20_a_lost_device_delivers_every_sample_before_the_loss() {
    // MR-20 (spec 20, VF-3): the loss is a receive cut applied in the step's ordered loop,
    // so the block in progress is delivered up to the first sample at or after it, and a
    // block whose last sample comes before it is delivered in the losing step.
    for (at, last) in [(1_000_000, 1_000), (1_500_000, 1_500), (1_999_001, 2_000)] {
        let env = [("sim.faults", serde_json::json!([device_lost_at(at)]))];
        let mut harness = Harness::new("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
        harness.arm_start(0).unwrap();
        let error = harness.step(at).unwrap_err();
        assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
        let headers = received(&harness);
        assert_eq!(headers.last().map(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() + i64::from(header.len)), Some(last), "{at}");
    }
}

#[test]
fn mr_20_a_lost_device_transmits_nothing_after_the_loss() {
    // MR-20, SE-4 (spec 20, VF-3): a lost device stops at its loss. A repeated burst open
    // at the loss transmits up to it and no further, and nothing the Run does afterwards —
    // Actions a continuing Policy dispatches, a later step, either `stop` mode — makes the
    // device transmit or receive again.
    for mode in [StopMode::Orderly, StopMode::Abort] {
        let env = [("sim.faults", serde_json::json!([device_lost_at(1_000_000)]))];
        let mut harness = Harness::new("ideal", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[], &env, Some((BackPressure::DropOldest, 64)));
        harness.arm_start(0).unwrap();
        let tx = tx_domain(&harness);
        harness.actions.push(tx_action(tx, 500, 1_000, true, LatePolicy::SendAsapAndFlag));
        harness.step(500_000).unwrap();
        let error = harness.step(1_000_000).unwrap_err();
        assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
        harness.actions.push(tx_action(tx, 3_000, 1_000, true, LatePolicy::SendAsapAndFlag));
        harness.actions.push(update_action("radio.rx.s0.sample_rate_hz", Value::num(2_000_000.0).unwrap(), UpdateClass::Cold, None));
        harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
        harness.step(2_000_000).unwrap();
        harness.auth.advance_to(TimePoint::new(ROOT, 5_000_000)).unwrap();
        harness.mock.stop(mode).unwrap();
        harness.step(10_000_000).unwrap();
        let bursts = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()];
        let records: Vec<ezsdr_kernel::stream::BurstRecord> = serde_json::from_value(bursts.clone()).unwrap();
        assert_eq!(records.iter().map(|record| record.samples).collect::<Vec<_>>(), [500], "{mode:?}");
        let headers = received(&harness);
        assert_eq!(headers.last().map(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() + i64::from(header.len)), Some(1_000), "{mode:?}");
        let actions: Vec<_> = rejected_rows(&harness).into_iter().map(|(action, reason, _)| (action, reason)).collect();
        assert_eq!(actions, [("tx_burst", LOST), ("update_parameter", LOST), ("stop", LOST)].map(|(a, r)| (a.to_owned(), r.to_owned())), "{mode:?}");
    }
}

#[test]
fn mr_20_a_stop_received_in_the_losing_step_does_not_cancel_the_loss() {
    // MR-20, SE-4 (spec 20, VF-3): the Actions of the step that applies a loss reach the
    // device at or after it, so none is carried out — not even a device `Stop`, which
    // would otherwise record the loss as unapplied before the loop reached it.
    let env = [("sim.faults", serde_json::json!([device_lost_at(1_999_001)]))];
    let mut harness = Harness::new("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
    harness.arm_start(0).unwrap();
    harness.step(1_000_000).unwrap();
    harness.actions.push(update_action("radio.rx.c0.gain_db", Value::num(3.0).unwrap(), UpdateClass::HardwareTimed, None));
    harness.actions.push(Action::Stop { target: Some(tgt("mock")) });
    let error = harness.step(1_999_001).unwrap_err();
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    assert!(harness.actions.actions.lock().unwrap().is_empty());
    assert_eq!(fault_rows(&harness, "device_lost"), [(serde_json::json!(true), serde_json::json!(0))]);
    let actions: Vec<_> = rejected_rows(&harness).into_iter().map(|(action, reason, _)| (action, reason)).collect();
    assert_eq!(actions, [("update_parameter", LOST), ("stop", LOST)].map(|(a, r)| (a.to_owned(), r.to_owned())));
    // The step's error reports the loss; the one event refuses the update by name, so it leaves the Kernel's configuration (MA-14). The `Stop` has none.
    assert_one_update_refusal(&harness);
}

#[test]
fn mr_20_an_action_after_the_losing_step_is_refused() {
    // MR-20, MR-27, MA-30 (spec 20, VF-3): after the loss every Action that reaches the
    // device is refused and recorded — one a continuing Policy dispatches in a later round,
    // and one left queued for `stop`, as after a failure in the losing round.
    let env = [("sim.faults", serde_json::json!([device_lost_at(1_000_000)]))];
    let mut harness = Harness::new("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
    harness.arm_start(0).unwrap();
    harness.step(1_000_000).unwrap_err();
    harness.actions.push(update_action("radio.rx.c0.gain_db", Value::num(3.0).unwrap(), UpdateClass::HardwareTimed, None));
    harness.step(2_000_000).unwrap();
    assert!(harness.actions.actions.lock().unwrap().is_empty());
    harness.actions.push(Action::Stop { target: Some(tgt("mock")) });
    harness.auth.advance_to(TimePoint::new(ROOT, 3_000_000)).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    assert_eq!(rejected_rows(&harness), [("update_parameter".to_owned(), LOST.to_owned(), 2_000_000), ("stop".to_owned(), LOST.to_owned(), 3_000_000)]);
    assert_one_update_refusal(&harness);
}

#[test]
fn mr_20_a_fault_at_a_loss_s_instant_removes_nothing() {
    // MR-20, SE-4 (spec 20, VF-3): the stream ends at the loss's instant, so a sequence
    // error due there removes no delivered sample, whichever side of the loss it is listed;
    // listed first it fires and records what it injected, listed after the loss it does not
    // fire (spec 22, VH-5).
    let sequence_error = serde_json::json!({ "at_ns": 1_000_000, "fault": "rx_sequence_error", "target": "radio" });
    for loss_first in [false, true] {
        let faults = if loss_first { [device_lost_at(1_000_000), sequence_error.clone()] } else { [sequence_error.clone(), device_lost_at(1_000_000)] };
        let env = [("sim.faults", serde_json::Value::Array(faults.to_vec()))];
        let mut harness = Harness::new("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
        harness.arm_start(0).unwrap();
        let error = harness.step(1_000_000).unwrap_err();
        assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
        harness.mock.stop(StopMode::Abort).unwrap();
        let headers = received(&harness);
        assert_eq!(headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(), [(0, 1_000)], "{loss_first}");
        let row = if loss_first { (serde_json::json!(false), serde_json::json!(0)) } else { (serde_json::json!(true), serde_json::json!(2_000)) };
        assert_eq!(fault_rows(&harness, "rx_sequence_error"), [row], "{loss_first}");
        assert!(rx_overflows(&harness).is_empty(), "{loss_first}");
        assert_eq!(fault_rows(&harness, "device_lost"), [(serde_json::json!(true), serde_json::json!(0))], "{loss_first}");
    }
}

#[test]
fn mr_20_a_loss_ends_its_receive_stream_at_its_instant() {
    // MR-20 (spec 20, VF-3; spec 22, VH-1): the device lost at 1.1 ms ends the receive
    // stream and its SampleClock there, after a sequence error at 1 ms whose row, written
    // when it fired, keeps the block it injected (VH-5); the `stop` at 2 ms changes neither.
    let env = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 1_000_000, "fault": "rx_sequence_error", "target": "radio" },
            device_lost_at(1_100_000)
        ]),
    )];
    let mut harness = Harness::new("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
    harness.arm_start(0).unwrap();
    harness.step(1_000_000).unwrap();
    harness.step(1_100_000).unwrap_err();
    harness.auth.advance_to(TimePoint::new(ROOT, 2_000_000)).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    assert_eq!(fault_rows(&harness, "rx_sequence_error"), [(serde_json::json!(true), serde_json::json!(2_000))]);
    let clocks: Vec<_> = harness.clocks.sample_clock_records().into_iter().map(|record| (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()))).collect();
    assert_eq!(clocks, [(0, Some(1_100_000))]);
    assert_eq!(received(&harness).iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(), [(0, 1_000)]);
}

/// Every row of `ezsdr.radio.mock.faults`, in the order written: `(fault, applied, at ticks)`.
fn all_fault_rows(harness: &Harness) -> Vec<(String, bool, i64)> {
    let faults = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    faults.as_array().unwrap().iter().map(|row| (row["fault"].as_str().unwrap().to_owned(), row["applied"].as_bool().unwrap(), row["at"]["ticks"].as_i64().unwrap())).collect()
}

#[test]
fn mr_20_the_faults_a_loss_leaves_are_recorded_in_instant_order() {
    // MR-20, SE-4, MR-27 (#77): the faults a loss leaves unfired, and those a `stop` or `cleanup` leaves, are recorded by instant, document order breaking ties,
    // not in the order they were booked.
    let at = |at_ns: i64, fault: &str| serde_json::json!({ "at_ns": at_ns, "fault": fault, "target": "radio" });
    let ms = 1_000_000;
    for (profile, t0) in [("ideal", 0), ("x3xx", 2_000_000_000)] {
        let run = |faults: &[serde_json::Value], lose: bool| {
            let env = [("sim.faults", serde_json::Value::Array(faults.to_vec()))];
            let mut harness = Harness::new(profile, &[], &[], &env, Some((BackPressure::DropOldest, 64)));
            harness.arm_start(t0).unwrap();
            if lose {
                assert_eq!(harness.step(t0 + ms).unwrap_err().kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
                harness.mock.stop(StopMode::Abort).unwrap();
            } else {
                harness.mock.cleanup();
            }
            all_fault_rows(&harness)
        };
        let row = |fault: &str, applied: bool, at_ms: i64| (fault.to_owned(), applied, t0 + at_ms * ms);
        // The minimal sequence: booked overrun 3 ms, sequence error 2 ms, loss 1 ms.
        let rows = run(&[at(3 * ms, "rx_overflow"), at(2 * ms, "rx_sequence_error"), at(ms, "device_lost")], true);
        assert_eq!(rows, [row("device_lost", true, 1), row("rx_sequence_error", false, 2), row("rx_overflow", false, 3)], "{profile}");
        // Two of one kind, booked later first; and a tie, which keeps document order.
        let rows = run(&[at(3 * ms, "rx_overflow"), at(2 * ms, "rx_overflow"), at(2 * ms, "rx_sequence_error"), at(ms, "device_lost")], true);
        assert_eq!(rows, [row("device_lost", true, 1), row("rx_overflow", false, 2), row("rx_sequence_error", false, 2), row("rx_overflow", false, 3)], "{profile}");
        // No loss: `cleanup` records what never fired, by instant.
        let rows = run(&[at(3 * ms, "rx_overflow"), at(2 * ms, "rx_sequence_error")], false);
        assert_eq!(rows, [row("rx_sequence_error", false, 2), row("rx_overflow", false, 3)], "{profile}");
    }
}

#[test]
fn mr_21_overrun_shape() {
    let gap = gap_samples();
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_000_000_000 + (1_000 + gap + 1_999) * 1_000 + 1).unwrap();
    let mut headers = Vec::new();
    while let Some((block, _)) = harness.link.as_ref().unwrap().receive() {
        headers.push(block.header().clone());
    }
    let restarted = headers.iter().find(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() == 1_000 + gap).expect("the restarted block");
    assert_eq!(restarted.lost, Some(gap as u64));
    assert!(restarted.flags.contains(BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED));
    assert!(!restarted.flags.contains(BlockFlags::SEQ_DISCONTINUITY));
    let domain = restarted.first_sample_time.domain();
    assert_eq!(rx_overflows(&harness), [(TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: gap as u64 })]);
    let previous = headers.iter().find(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() == 0).unwrap();
    assert_eq!(
        restarted.first_sample_time.ticks_in(restarted.first_sample_time.domain()).unwrap()
            - (previous.first_sample_time.ticks_in(previous.first_sample_time.domain()).unwrap() + i64::from(previous.len)),
        gap
    );

    let env = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" },
            { "at_ns": 10_000_000, "fault": "rx_overflow", "target": "radio" }
        ]),
    )];
    let mut overlap = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    overlap.arm_start(2_000_000_000).unwrap();
    let overlapped = 10_000 + gap;
    overlap.step(2_000_000_000 + (overlapped + 2_999) * 1_000 + 1).unwrap();
    let mut headers = Vec::new();
    while let Some((block, _)) = overlap.link.as_ref().unwrap().receive() {
        headers.push(block.header().clone());
    }
    let restarted = headers.iter().find(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() == overlapped).expect("the restarted block");
    assert_eq!(restarted.lost, Some((gap + 9_000) as u64));
    assert!(restarted.flags.contains(BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED));
    // One block carries both reports and their whole time jump (MR-20a).
    let overflows: Vec<_> = overlap
        .events
        .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
        .into_iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW)
        .map(|event| {
            let payload = RxOverflowPayload::from_payload(&event.payload).unwrap();
            (event.time.ticks_in(event.time.domain()).unwrap(), payload.cause, payload.lost)
        })
        .collect();
    assert_eq!(overflows, [(1_000, RxOverflowCause::Overrun, (gap + 9_000) as u64)]);
    let faults = overlap.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()].clone();
    let rows: Vec<_> = faults.as_array().unwrap().iter().map(|row| (row["applied"].clone(), row["lost"].clone())).collect();
    assert_eq!(rows, [(serde_json::json!(true), serde_json::json!(gap)), (serde_json::json!(true), serde_json::json!(9_000))]);

    let env = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" },
            { "at_ns": (gap_samples() + 10_000) * 1_000, "fault": "rx_sequence_error", "target": "radio" }
        ]),
    )];
    let mut later = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    later.arm_start(2_000_000_000).unwrap();
    later.step(2_000_000_000 + (gap_samples() + 17_000) * 1_000).unwrap();
    let events = rx_overflows(&later);
    assert_eq!(
        events.iter().map(|(at, payload)| (at.ticks_in(at.domain()).unwrap(), payload.cause, payload.lost)).collect::<Vec<_>>(),
        [(1_000, RxOverflowCause::Overrun, gap as u64), (gap + 10_000, RxOverflowCause::Sequence, 2_000),]
    );

    // MK5c: a fault after a stretch of discards reports the device's loss only; the block that
    // carries it states the whole jump (RM-38, Q1).
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 10_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut blocked = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::Block, 1)));
    blocked.arm_start(2_000_000_000).unwrap();
    blocked.step(2_001_999_001).unwrap();
    for stop in [3_999_001i64, 5_999_001, 7_999_001, 9_999_001] {
        blocked.step(2_000_000_000 + stop).unwrap();
    }
    blocked.step(2_010_000_000).unwrap();
    // Block 0 [0, 2000) holds the link; [2000, 10000) was discarded; the overrun at 10 ms loses
    // [10000, 10000 + G), so the block at 10 000 + G is the one a link accepts.
    assert_eq!(fault_rows(&blocked, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))]);
    assert!(rx_overflows(&blocked).is_empty(), "no event while no block carried the report");
    received(&blocked);
    blocked.step(2_000_000_000 + (10_000 + gap + 1_999) * 1_000 + 1).unwrap();
    let headers = received(&blocked);
    assert_eq!(
        (headers.len(), headers[0].first_sample_time.ticks_in(headers[0].first_sample_time.domain()).unwrap(), headers[0].flags, headers[0].lost),
        (1, 10_000 + gap, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(gap as u64 + 8_000))
    );
    let domain = headers[0].first_sample_time.domain();
    assert_eq!(rx_tails(&blocked), [(TimePoint::new(domain, 10_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: gap as u64 })], "the device's own loss, not the whole jump");

    // The row is what the overrun injected, `k_g - k_f`, written when it fires and never
    // revised: a `Stop` handled at 20 ms, before `k_g` and in the step that applies the fault, leaves
    // it the gap (VH-5).
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut cut = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    cut.arm_start(2_000_000_000).unwrap();
    cut.step(2_000_000_000).unwrap();
    cut.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    cut.step(2_020_000_000).unwrap();
    cut.step(2_100_000_000).unwrap();
    assert_eq!(fault_rows(&cut, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))]);
    // RM-17: no block carries the report, so the Stop's cut makes it one tail: 20 000 - 1 000 = 19 000 samples lost, stamped at the first sample no block was accepted for, in the segment's clock.
    let domain = received(&cut).first().expect("the block before the fault").first_sample_time.domain();
    assert_eq!(rx_overflows(&cut), [(TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 19_000 })]);
}

/// T9b (OVR A2): a second overrun inside the first one's gap restarts at its own target, G + w after its own instant, and the loss is incremental: the first restart sample is
/// 144 996, the second target 100 000 + 144 996, so the one restart block loses 244 996 in all and the one event names it. A `w` added twice would give 249 992, none added 240 000.
#[test]
fn mr_21_a_second_overrun_inside_the_gap_restarts_at_its_own_target() {
    let env = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 0, "fault": "rx_overflow", "target": "radio" },
            { "at_ns": 100_000_000, "fault": "rx_overflow", "target": "radio" }
        ]),
    )];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_000_000_000 + (244_996 + 1_999) * 1_000 + 1).unwrap();
    let headers = received(&harness);
    let restarted: Vec<_> = headers.iter().filter(|header| header.flags.contains(BlockFlags::GAP_BEFORE)).collect();
    assert_eq!(restarted.len(), 1, "one restart block: {headers:?}");
    assert_eq!((restarted[0].first_sample_time.ticks_in(restarted[0].first_sample_time.domain()).unwrap(), restarted[0].lost), (244_996, Some(244_996)));
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(144_996)), (serde_json::json!(true), serde_json::json!(100_000))]);
    let domain = restarted[0].first_sample_time.domain();
    assert_eq!(rx_overflows(&harness), [(TimePoint::new(domain, 0), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 244_996 })]);
}

/// T5i (OVR A2; guards OVR-08): `ideal` has no receive wait and no gap, so an overrun loses nothing and sets no flag; the hook's zero is not the x3xx wait.
#[test]
fn mr_21_an_ideal_overrun_loses_nothing_and_has_no_wait() {
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("ideal", &[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap()))], &[], &env, Some((BackPressure::DropOldest, 64)));
    harness.arm_start(0).unwrap();
    harness.step(20_000_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(0))]);
    assert!(rx_overflows(&harness).is_empty(), "nothing was lost, so no RX_OVERFLOW");
    let headers = received(&harness);
    assert!(!headers.is_empty() && headers.iter().all(|header| header.flags == BlockFlags::NONE && header.lost.is_none()), "no flag after the overrun: {headers:?}");
}

#[test]
fn mr_20_a_fault_between_receive_clocks_is_not_applied() {
    // A `Stop` at 1 ms ends the clock, `start_rx` at 1.01 ms begins the next; both faults fall in the
    // gap, where no receive stream runs, so neither touches the new clock.
    for fault in ["rx_sequence_error", "rx_overflow"] {
        let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_005_000, "fault": fault, "target": "radio" }]))];
        let mut harness = Harness::new("ideal", &[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(3_000_000.0).unwrap()))], &[], &env, Some((BackPressure::DropOldest, 64)));
        harness.arm_start(0).unwrap();
        harness.step(0).unwrap();
        harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
        harness.step(1_000_000).unwrap();
        harness.step(1_005_000).unwrap();
        let faults = harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()].clone();
        assert_eq!(faults.as_array().unwrap().len(), 1, "{fault}");
        assert_eq!(faults[0]["applied"], false, "{fault}");
        assert_eq!(faults[0]["lost"], 0, "{fault}");
        harness.actions.push(start_rx("mock/rx/s0", None));
        harness.step(1_010_000).unwrap();
        harness.step(20_000_000).unwrap();
        let records = harness.clocks.sample_clock_records();
        assert_eq!(records.len(), 2, "{fault}: the old clock and the new one");
        let domain = records.last().unwrap().domain;
        assert_eq!(
            harness
                .events
                .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
                .iter()
                .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW)
                .count(),
            0,
            "{fault}"
        );
        let mut first = None;
        while let Some((block, _)) = harness.link.as_ref().unwrap().receive() {
            if block.header().first_sample_time.domain() == domain && first.is_none() {
                first = Some(block.header().clone());
            }
        }
        let first = first.expect("a block of the new clock");
        assert_eq!(first.first_sample_time.ticks_in(domain).unwrap(), 0, "{fault}");
        assert_eq!(first.lost, None, "{fault}");
        assert_eq!(first.flags, BlockFlags::NONE, "{fault}");
    }
}

#[test]
fn mr_21_a_restart_booked_after_an_overrun_starts_at_its_origin() {
    // MR-21, MR-25, #108: the Mock already starts a successor on time (the fix of #108 was in uhd-rx); this pins the rule
    // from the other Provider. The Stop and start_rx are booked 9 ms after the overrun, inside its restart gap (the profile's).
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 4096)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(2_010_000_000).unwrap();
    harness.step(2_300_000_000).unwrap();
    let faults = fault_rows(&harness, "rx_overflow");
    assert_eq!(faults.len(), 1, "the overrun fired: {faults:?}");
    assert_eq!(faults[0], (serde_json::json!(true), serde_json::json!(gap_samples())));
    let records: Vec<_> = harness.clocks.sample_clock_records().into_iter().filter(|record| record.stream() == Some(&rid("mock/rx/s0"))).collect();
    assert_eq!(records.len(), 2, "the old clock and the new one: {records:?}");
    let cut = records[0].ended_at.expect("the stopped clock ended").ticks_in(records[0].root).unwrap();
    assert_eq!(cut, 2_010_000_000, "the Stop is handled in the step that ends at 2.010 s");
    assert!(cut < 2_001_000_000 + gap_ns(), "the cut is inside the gap: {cut} < {}", 2_001_000_000 + gap_ns());
    // RM-25: one 2 000-sample receive call at 1 MS/s (2 ms), the 3 ms delivery allowance and the 10 ms start lead.
    let origin = records[1].origin.ticks_in(records[1].root).unwrap();
    assert_eq!(origin, cut + 2_000_000 + 3_000_000 + 10_000_000, "cut {cut}");
    let headers = received(&harness);
    let first = headers.iter().find(|header| header.first_sample_time.domain() == records[1].domain).expect("a block on the new clock");
    assert_eq!(first.first_sample_time.ticks_in(records[1].domain).unwrap(), 0, "the first block is the successor's sample 0");
    assert_eq!(first.lost, None);
    assert_eq!(first.flags, BlockFlags::NONE);
    let overflows: Vec<_> = rx_overflows(&harness).into_iter().filter(|(at, _)| at.domain() == records[1].domain).collect();
    assert!(overflows.is_empty(), "the new clock carries no overflow: {overflows:?}");
}

#[test]
fn mr_25_a_stop_cuts_at_its_instant() {
    // RM-16, MR-25 (spec 22, VH-3): a `Stop` of the stream or of the device, and `stop`,
    // end the receive stream at the first sample at or after the instant MockRadio handles
    // them: every sample before it is delivered, none at or after it, and the SampleClock
    // ends there — on `ideal` at 1 MS/s, and on `x3xx` at 390.625 kS/s, whose 2 000-sample
    // blocks last 5.12 ms (2 560 root ticks a sample).
    for (profile, rate, period, t0) in [("ideal", 1_000_000.0, 1_000, 0), ("x3xx", 390_625.0, 2_560, 2_000_000_000)] {
        for how in ["mock/rx/s0", "mock", "stop"] {
            let mut h = Harness::new(profile, &[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(rate).unwrap()))], &[], &[], Some((BackPressure::DropOldest, 64)));
            h.arm_start(t0).unwrap();
            let at = t0 + 7_777_777;
            h.step(at).unwrap();
            if how == "stop" {
                h.mock.stop(StopMode::Orderly).unwrap();
            } else {
                h.actions.push(Action::Stop { target: Some(tgt(how)) });
                h.step(at).unwrap();
            }
            h.step(at + 50_000_000).unwrap();
            let cut = (7_777_777 + period - 1) / period;
            let blocks = received(&h);
            let end = blocks.last().map(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() + i64::from(header.len));
            assert_eq!(end, Some(cut), "{profile}, {how}");
            let clocks: Vec<_> = h
                .clocks
                .sample_clock_records()
                .into_iter()
                .filter(|record| record.stream() == Some(&rid("mock/rx/s0")))
                .map(|record| (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())))
                .collect();
            assert_eq!(clocks, [(t0, Some(t0 + cut * period))], "{profile}, {how}");
        }
    }
}

#[test]
fn mr_29_start_rx_and_stop_rx_are_the_commands() {
    // MR-29, RM-12: after a `Stop` of `mock/rx`, `start_rx` on `mock/tx`, on `mock` or with a
    // param is refused; on `mock/rx` it starts the stream again on a new clock, at its instant
    // on `ideal`, and a second one on a streaming stream is refused and changes nothing (RM-21, RM-25).
    let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    h.arm_start(0).unwrap();
    h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    h.step(1_000_000).unwrap();
    let start = |target: &str, params: BTreeMap<Key, Value>| Action::Command {
        target: tgt(target),
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params,
        at: None,
    };
    h.actions.push(start("mock/tx/s0", BTreeMap::new()));
    h.actions.push(start("mock", BTreeMap::new()));
    h.actions.push(start("mock/rx/s0", BTreeMap::from([(key("radio.now"), Value::from(true))])));
    h.step(2_000_000).unwrap();
    let rejected = rejected_rows(&h);
    assert_eq!(rejected.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["command"; 3]);
    assert_eq!(rejected[2].1, "MR-29: RM-12: start_rx takes no param radio.now", "{rejected:?}");
    assert_eq!(
        h.events
            .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
            .iter()
            .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED)
            .count(),
        3
    );
    h.actions.push(start("mock/rx/s0", BTreeMap::new()));
    h.step(3_000_000).unwrap();
    h.actions.push(start("mock/rx/s0", BTreeMap::new()));
    h.step(4_000_000).unwrap();
    let rejected = rejected_rows(&h);
    assert_eq!(rejected.len(), 4, "the second start is refused: {rejected:?}");
    assert!(rejected[3].0 == "command" && rejected[3].1.starts_with("MR-29: RM-21:") && rejected[3].1.contains("without radio.rx.samples"), "{rejected:?}");
    h.step(10_000_000).unwrap();
    let clocks: Vec<_> = h.clocks.sample_clock_records().into_iter().map(|record| (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()))).collect();
    assert_eq!(clocks, [(0, Some(1_000_000)), (3_000_000, None)]);
    let first_new = received(&h).into_iter().find(|header| header.first_sample_time.domain() != h.clocks.sample_clock_records()[0].domain).unwrap();
    assert_eq!((first_new.first_sample_time.ticks_in(first_new.first_sample_time.domain()).unwrap(), first_new.flags), (0, BlockFlags::NONE));
}

#[test]
fn rm_46_a_planning_error_refuses_the_stop_and_the_run_goes_on() {
    // At the end of the time range the cut's sample lands past it, at 1 000 ticks a sample. A fault at the range's last tick ends the segment after its first sample, so no block needs a time beyond it.
    let t0 = i64::MAX / 1_000 * 1_000;
    let env = [("sim.faults", serde_json::json!([{ "at_ns": i64::MAX - t0, "fault": "rx_sequence_error", "target": "radio" }]))];
    let mut h = Harness::new("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    h.arm_start(t0).unwrap();
    h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    h.actions.push(start_rx("mock/rx/s0", None));
    h.step(0).unwrap();
    let stop_rx = |start: i64| Action::Command {
        target: tgt("mock/rx/s0"),
        ns: Namespace::parse("radio").unwrap(),
        verb: Ident::parse(ezsdr_radio::STOP_RX).unwrap(),
        params: BTreeMap::from([(key(ezsdr_radio::RX_START_ACTION), Value::from(start))]),
        at: None,
    };
    h.actions.push(stop_rx(2));
    h.step(i64::MAX - 1).unwrap();
    // The Run goes on: a further stop that names no start is taken in silence.
    h.actions.push(stop_rx(99));
    h.step(i64::MAX - 1).unwrap();
    let refused: Vec<_> = h.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].payload["action"], 3);
    assert!(refused[0].payload["reason"].as_str().unwrap().starts_with("MR-29: RM-25: "), "{refused:?}");
}

#[test]
fn mr_29_start_rx_takes_effect_at_its_at() {
    // MR-29: a `start_rx` whose `at` is after its receipt restarts the stream there, not at
    // the receipt: the new clock's origin is `at`'s lattice instant, and it is never late.
    let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    h.arm_start(0).unwrap();
    h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    h.step(1_000_000).unwrap();
    // Handled at 2 ms, asking for 12 ms.
    h.actions.push(start_rx("mock/rx/s0", Some(12_000_000)));
    h.step(2_000_000).unwrap();
    h.step(13_999_001).unwrap();
    let clocks: Vec<_> = h.clocks.sample_clock_records().into_iter().map(|record| (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()))).collect();
    assert_eq!(clocks, [(0, Some(1_000_000)), (12_000_000, None)]);
    let late =
        h.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::LATE_COMMAND).count();
    assert_eq!(late, 0);
}

#[test]
fn mr_29_a_receive_link_never_begins_before_t0() {
    // MR-29: `start_rx` never begins a stream with a receive link before T0, whatever its `at`
    // or its receipt: the new segment, and so its clock, begins at T0.
    let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    h.arm_start(10_000_000).unwrap();
    // A `Stop` and a `start_rx` asking for T0 − 1 ms both reach the Mock before T0.
    h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    h.step(8_000_000).unwrap();
    h.actions.push(start_rx("mock/rx/s0", Some(9_000_000)));
    h.step(8_500_000).unwrap();
    h.step(14_000_000).unwrap();
    let clocks: Vec<_> = h.clocks.sample_clock_records().into_iter().map(|record| (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()))).collect();
    assert_eq!(clocks, [(10_000_000, None)], "the restarted stream's clock begins at T0");
    let blocks = received(&h);
    let first = blocks.first().expect("the restarted stream published no block");
    assert_eq!(first.first_sample_time.ticks_in(first.first_sample_time.domain()).unwrap(), 0);
}

#[test]
fn mr_29_a_past_start_rx_begins_at_its_receipt_and_is_told() {
    // MR-29: a `start_rx` whose `at` has passed is not refused as late: the
    // stream restarts at the receipt, not at the past `at` nor a lead after it, and `LATE_COMMAND` tells it (RM-25).
    let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    h.arm_start(0).unwrap();
    h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    h.step(1_000_000).unwrap();
    h.actions.push(start_rx("mock/rx/s0", Some(1_000_000)));
    h.step(3_000_000).unwrap();
    h.step(9_000_000).unwrap();
    let clocks: Vec<_> = h.clocks.sample_clock_records().into_iter().map(|record| (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()))).collect();
    assert_eq!(clocks, [(0, Some(1_000_000)), (3_000_000, None)], "the restart is at the receipt, not at the past `at`");
    let late =
        h.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::LATE_COMMAND).count();
    assert_eq!(late, 1, "the start began later than asked");
}

#[test]
fn mr_22_sequence_error_shape() {
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_sequence_error", "target": "radio" }]))];
    let mut harness = Harness::new("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(0).unwrap();
    harness.step(4_999_001).unwrap();
    let mut headers = Vec::new();
    while let Some((block, _)) = harness.link.as_ref().unwrap().receive() {
        headers.push(block.header().clone());
    }
    let restarted = headers.iter().find(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() == 3000).unwrap();
    assert_eq!(restarted.lost, Some(2_000));
    assert!(restarted.flags.contains(BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY));
    assert!(!restarted.flags.contains(BlockFlags::RESTARTED));
    let domain = restarted.first_sample_time.domain();
    assert_eq!(rx_overflows(&harness), [(TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Sequence, lost: 2_000 })]);
}

#[test]
fn mr_21_a_stop_after_the_restart_block_began_emits_one_event_with_the_block_and_no_tail() {
    // S5m, RM-17: an overrun at 1 ms loses [1 000, 1 000 + g), so the restart block begins at
    // k_g = 1 000 + g. A Stop cutting 500 samples after k_g (c = k_g + 500) falls after the
    // block began: the block carries the event and the cut adds none.
    let gap = gap_samples();
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_000_000_000).unwrap();
    let kg = 1_000 + gap;
    let cut = kg + 500;
    assert!(cut > 1_000, "the cut falls after the restart block began");
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_000_000_000 + cut * 1_000).unwrap();
    harness.step(2_000_000_000 + (cut + 1_000) * 1_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "the overflow fired");
    let headers = received(&harness);
    let shape: Vec<_> = headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len, header.lost, header.flags)).collect();
    assert_eq!(shape, [(0, 1_000, None, BlockFlags::NONE), (kg, 500, Some(gap as u64), BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED)]);
    assert!(headers.iter().all(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() < cut), "nothing after the cut");
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!((record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())), (2_000_000_000, Some(2_000_000_000 + cut * 1_000)));
    assert_eq!(rx_tails(&harness), [(TimePoint::new(record.domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: gap as u64 })]);
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))]);
}

#[test]
fn mr_25_an_abort_in_a_gap_cuts_at_the_first_undelivered_sample() {
    // S6m, RM-16: under `abort` a receive cut is the first sample not delivered (k_f), never
    // the restart point a pending report names. The gap is [k_f, k_g) = [1 000, 141 000);
    // the abort at 20 ms is inside it.
    let gap = gap_samples();
    let kg = 1_000 + gap;
    assert!(20_000 < kg, "the abort instant is inside the gap");
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_000_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "the fault fired");
    let headers = received(&harness);
    assert_eq!(headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(), [(0, 1_000)]);
    harness.step(2_020_000_000).unwrap();
    assert!(received(&harness).is_empty(), "no block after the first was received");
    harness.mock.stop(StopMode::Abort).unwrap();
    harness.step(2_030_000_000).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!((record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())), (2_000_000_000, Some(2_001_000_000)), "the abort cuts at k_f = 1 000, not at k_g");
    assert!(rx_tails(&harness).is_empty(), "a loss of 0 produces none");
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "the row keeps what the fault injected");
    assert!(received(&harness).is_empty());

    // A second overrun at 10 ms falls inside the first's gap: its k_f is the first's k_g
    // (141 000) and its k_g is 10 000 + g = 150 000, so it loses 9 000. The abort at 20 ms
    // still cuts at the FIRST fault's k_f = 1 000.
    assert_eq!(10_000 + gap - (1_000 + gap), 9_000);
    let env = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" },
            { "at_ns": 10_000_000, "fault": "rx_overflow", "target": "radio" }
        ]),
    )];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_000_000).unwrap();
    harness.step(2_010_000_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap)), (serde_json::json!(true), serde_json::json!(9_000))]);
    let headers = received(&harness);
    assert_eq!(headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(), [(0, 1_000)]);
    harness.step(2_020_000_000).unwrap();
    assert!(received(&harness).is_empty(), "no block after the first was received");
    harness.mock.stop(StopMode::Abort).unwrap();
    harness.step(2_030_000_000).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!(
        (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())),
        (2_000_000_000, Some(2_001_000_000)),
        "the abort cuts at the first fault's k_f, not at either k_g"
    );
    assert!(rx_tails(&harness).is_empty(), "a loss of 0 produces none");
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap)), (serde_json::json!(true), serde_json::json!(9_000))]);
}

#[test]
fn mr_20_a_loss_in_a_gap_emits_the_tail_to_the_loss() {
    // S7, RM-17: a device loss at c cuts the receive stream there. A report pending at the
    // cut makes one tail `{cause, c - k_f}` at k_f, in the segment's clock; the loss ends the
    // clock at c. The Mock itself publishes no DEVICE_LOST (the coordinator does, from the
    // step's error), so the Run-level tests count it (`v58_05_a_loss_after_an_overrun_*`).
    // (i) `ideal`: a sequence error at 1 ms skips [1 000, 3 000); the loss at 1.1 ms cuts at
    // c = 1 100, so the tail is 1 100 - 1 000 = 100.
    {
        let env = [(
            "sim.faults",
            serde_json::json!([
                { "at_ns": 1_000_000, "fault": "rx_sequence_error", "target": "radio" },
                device_lost_at(1_100_000)
            ]),
        )];
        let mut harness = Harness::new("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
        harness.arm_start(0).unwrap();
        harness.step(1_000_000).unwrap();
        assert_eq!(fault_rows(&harness, "rx_sequence_error"), [(serde_json::json!(true), serde_json::json!(2_000))], "the sequence error fired");
        let headers = received(&harness);
        let shape: Vec<_> = headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect();
        assert_eq!(shape, [(0, 1_000)], "the delivered prefix");
        let domain = headers[0].first_sample_time.domain();
        let error = harness.step(1_100_000).unwrap_err();
        assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
        harness.auth.advance_to(TimePoint::new(ROOT, 2_000_000)).unwrap();
        harness.mock.stop(StopMode::Orderly).unwrap();
        assert!(received(&harness).is_empty(), "no block after the prefix");
        let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
        assert_eq!((record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())), (0, Some(1_100_000)), "the clock ends at the loss");
        let events = harness.events.drain(TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
        let tails: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
        assert_eq!(tails.len(), 1, "one tail");
        assert_eq!(tails[0].source, EventSource::Node { node: rid("mock/rx/s0") });
        assert_eq!(tails[0].payload.as_object().map(serde_json::Map::len), Some(2), "RS-32d: the named object");
        assert_eq!((tails[0].time, RxOverflowPayload::from_payload(&tails[0].payload).unwrap()), (TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Sequence, lost: 100 }));
        assert_eq!(fault_rows(&harness, "rx_sequence_error"), [(serde_json::json!(true), serde_json::json!(2_000))], "the row keeps the injection");
    }
    // (ii) `x3xx`: the same with an overrun at 1 ms (k_f = 1 000, k_g = 141 000) and the loss
    // at 6 ms: c = 6 000, so the tail is 6 000 - 1 000 = 5 000.
    {
        let env = [(
            "sim.faults",
            serde_json::json!([
                { "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" },
                device_lost_at(6_000_000)
            ]),
        )];
        let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
        harness.arm_start(2_000_000_000).unwrap();
        harness.step(2_001_000_000).unwrap();
        assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap_samples()))], "the overrun fired");
        let headers = received(&harness);
        let shape: Vec<_> = headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect();
        assert_eq!(shape, [(0, 1_000)], "the delivered prefix");
        let domain = headers[0].first_sample_time.domain();
        let error = harness.step(2_006_000_000).unwrap_err();
        assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
        assert!(received(&harness).is_empty(), "no block after the prefix");
        let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
        assert_eq!((record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())), (2_000_000_000, Some(2_006_000_000)), "the clock ends at the loss");
        let events = harness.events.drain(TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
        let tails: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
        assert_eq!(tails.len(), 1, "one tail");
        assert_eq!(tails[0].source, EventSource::Node { node: rid("mock/rx/s0") });
        assert_eq!(tails[0].payload.as_object().map(serde_json::Map::len), Some(2), "RS-32d: the named object");
        assert_eq!((tails[0].time, RxOverflowPayload::from_payload(&tails[0].payload).unwrap()), (TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 5_000 }));
        assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap_samples()))], "the row keeps the injection");
    }
}

#[test]
fn mr_20_a_loss_then_a_stop_in_the_gap_keeps_the_tail() {
    // S7c, RM-17: the loss at 6 ms cuts at c = 6 000 and emits its tail; the Run's abort
    // booked afterwards finds the segment ended, so the clock stays at the loss and no
    // second tail appears.
    let gap = gap_samples();
    let env = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" },
            device_lost_at(6_000_000)
        ]),
    )];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_000_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "the overrun fired");
    let headers = received(&harness);
    let shape: Vec<_> = headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect();
    assert_eq!(shape, [(0, 1_000)], "the delivered prefix");
    let domain = headers[0].first_sample_time.domain();
    let error = harness.step(2_006_000_000).unwrap_err();
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!((record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())), (2_000_000_000, Some(2_006_000_000)), "the clock ends at the loss");
    harness.mock.stop(StopMode::Abort).unwrap();
    harness.step(2_020_000_000).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!((record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())), (2_000_000_000, Some(2_006_000_000)), "the abort does not move the loss's end");
    assert!(received(&harness).is_empty(), "no block after the prefix");
    let events = harness.events.drain(TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    let tails: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
    assert_eq!(tails.len(), 1, "one tail");
    assert_eq!(tails[0].source, EventSource::Node { node: rid("mock/rx/s0") });
    assert_eq!(tails[0].payload.as_object().map(serde_json::Map::len), Some(2), "RS-32d: the named object");
    assert_eq!((tails[0].time, RxOverflowPayload::from_payload(&tails[0].payload).unwrap()), (TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 5_000 }));
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "the row keeps the injection");
}

#[test]
fn mr_22_a_cut_inside_a_sequence_error_s_skip_emits_the_tail() {
    // S8a, RM-18: a sequence error at 1 ms skips `block_len` = 2 000 samples from k_f = 1 000,
    // so the skip is [1 000, 3 000). A Stop at 2 ms cuts at c = 2 000, inside it and less
    // than a block after k_f: the tail is 2 000 - 1 000 = 1 000, not the whole skip.
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_sequence_error", "target": "radio" }]))];
    let mut harness = Harness::new("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(0).unwrap();
    harness.step(1_000_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_sequence_error"), [(serde_json::json!(true), serde_json::json!(2_000))], "the sequence error fired");
    let headers = received(&harness);
    let shape: Vec<_> = headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect();
    assert_eq!(shape, [(0, 1_000)], "the delivered prefix");
    let domain = headers[0].first_sample_time.domain();
    let cut = 2_000;
    assert!(cut > 1_000 && cut < 1_000 + 2_000, "the cut is inside the skip and greater than k_f");
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_000_000).unwrap();
    harness.step(3_000_000).unwrap();
    assert!(received(&harness).is_empty(), "no block after the prefix");
    assert_eq!(rx_tails(&harness), [(TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Sequence, lost: 1_000 })]);
    assert_eq!(fault_rows(&harness, "rx_sequence_error"), [(serde_json::json!(true), serde_json::json!(2_000))], "the row keeps the injection");
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!((record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())), (0, Some(cut * 1_000)));
}

/// S8b: a sequence error and an overrun, each at its own instant before one cut, in the order
/// `first` then `second` (Mock fault kinds), make one tail. The cause is `overrun` in either
/// order; `lost` is the distance from the first report's k_f to the cut, not the reports' sum.
fn two_reports_then_a_cut(first: &str, second: &str) {
    let gap = gap_samples();
    let env = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 1_000_000, "fault": first, "target": "radio" },
            { "at_ns": 2_000_000, "fault": second, "target": "radio" }
        ]),
    )];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_000_000).unwrap();
    // The first fault fires at 1 ms: block_len = 2 000 for a sequence error, the gap for an
    // overrun.
    let first_lost = if first == "rx_sequence_error" { 2_000 } else { gap };
    assert_eq!(fault_rows(&harness, first), [(serde_json::json!(true), serde_json::json!(first_lost))], "{first}, then {second}: the first fault fired");
    let headers = received(&harness);
    let shape: Vec<_> = headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect();
    assert_eq!(shape, [(0, 1_000)], "{first}, then {second}: the delivered prefix");
    let domain = headers[0].first_sample_time.domain();
    harness.step(2_002_000_000).unwrap();
    // The second fault lands before any block: a sequence error inside the overrun's gap loses
    // block_len = 2 000 from the first k_g; an overrun inside the sequence error's skip
    // [1 000, 3 000) loses (2 ms + g) - 3 000 = g - 1 000.
    let second_lost = if second == "rx_overflow" { gap - 1_000 } else { 2_000 };
    assert_eq!(fault_rows(&harness, second), [(serde_json::json!(true), serde_json::json!(second_lost))], "{first}, then {second}: the second fault fired");
    // Both reports are pending: no block was published between the first fault and the cut.
    harness.step(2_010_000_000).unwrap();
    assert!(received(&harness).is_empty(), "{first}, then {second}: no block between the first fault and the cut");
    // The Stop at 20 ms: c = 20 000, so the tail is 20 000 - 1 000 = 19 000.
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_020_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    assert!(received(&harness).is_empty(), "{first}, then {second}: no block after the prefix");
    assert_eq!(rx_tails(&harness), [(TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 19_000 })], "{first}, then {second}");
    assert_eq!(fault_rows(&harness, first), [(serde_json::json!(true), serde_json::json!(first_lost))], "{first}, then {second}: the first row is unchanged");
    assert_eq!(fault_rows(&harness, second), [(serde_json::json!(true), serde_json::json!(second_lost))], "{first}, then {second}: the second row is unchanged");
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!(
        (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())),
        (2_000_000_000, Some(2_020_000_000)),
        "{first}, then {second}: the clock ends at the cut"
    );
}

#[test]
fn mr_21_a_sequence_error_then_an_overrun_before_one_cut_make_one_tail() {
    two_reports_then_a_cut("rx_sequence_error", "rx_overflow");
}

#[test]
fn mr_21_an_overrun_then_a_sequence_error_before_one_cut_make_one_tail() {
    two_reports_then_a_cut("rx_overflow", "rx_sequence_error");
}

#[test]
fn mr_21_a_second_overrun_in_a_gap_then_a_cut_reports_the_cut_not_the_sum() {
    // S8c, RM-17: an overrun at 1 ms loses [1 000, 141 000); a second at 10 ms starts from the
    // first's k_g = 141 000 and loses 10 000 + g - 141 000 = 9 000. A Stop at 20 ms cuts at
    // c = 20 000: the tail is 20 000 - 1 000 = 19 000, not the rows' sum g + 9 000 = 149 000.
    let gap = gap_samples();
    let env = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" },
            { "at_ns": 10_000_000, "fault": "rx_overflow", "target": "radio" }
        ]),
    )];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_000_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "the first overrun fired");
    let headers = received(&harness);
    let shape: Vec<_> = headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect();
    assert_eq!(shape, [(0, 1_000)], "the delivered prefix");
    let domain = headers[0].first_sample_time.domain();
    harness.step(2_010_000_000).unwrap();
    assert_eq!(
        fault_rows(&harness, "rx_overflow"),
        [(serde_json::json!(true), serde_json::json!(gap)), (serde_json::json!(true), serde_json::json!(9_000))],
        "the second overrun fired inside the gap"
    );
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_020_000_000).unwrap();
    harness.step(2_030_000_000).unwrap();
    assert!(received(&harness).is_empty(), "no block after the prefix");
    assert_eq!(rx_tails(&harness), [(TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 19_000 })]);
    assert_ne!(19_000, gap + 9_000, "the tail is the cut's distance, not the reports' sum");
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap)), (serde_json::json!(true), serde_json::json!(9_000))], "the rows keep the injections");
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!((record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())), (2_000_000_000, Some(2_020_000_000)));
}

#[test]
fn mr_25_an_abort_after_a_stop_in_the_gap_keeps_the_stop_s_cut_and_its_tail() {
    // S15e, RM-17: a Stop of the stream at 6 ms cuts at c = 6 000 while the overrun's report
    // is pending: the segment settles with the tail 6 000 - 1 000 = 5 000 and the clock ends
    // there. The abort the Run books afterwards finds no running segment and changes neither.
    let gap = gap_samples();
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_000_000_000).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_006_000_000).unwrap();
    harness.step(2_010_000_000).unwrap();
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "the overrun fired");
    let headers = received(&harness);
    let shape: Vec<_> = headers.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect();
    assert_eq!(shape, [(0, 1_000)], "the delivered prefix");
    let domain = headers[0].first_sample_time.domain();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!(
        (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())),
        (2_000_000_000, Some(2_006_000_000)),
        "the Stop already settled the segment at its cut"
    );
    harness.mock.stop(StopMode::Abort).unwrap();
    harness.step(2_020_000_000).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock");
    assert_eq!((record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())), (2_000_000_000, Some(2_006_000_000)), "the abort keeps the Stop's end, not k_f");
    assert!(received(&harness).is_empty(), "no block after the prefix");
    assert_eq!(rx_tails(&harness), [(TimePoint::new(domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 5_000 })]);
    assert_eq!(fault_rows(&harness, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "the row keeps the injection");
}

#[test]
fn mr_24_a_bypassing_provider_gets_time_error() {
    let mut model = ezsdr_mock_radio::DeviceModel::new();
    let header = |flags| BlockHeader {
        first_sample_time: TimePoint::new(ROOT, 0),
        len: 1,
        channels: 1,
        direction: Direction::Tx,
        valid: ezsdr_kernel::stream::ChannelMask::full(1),
        flags,
        lost: None,
        contract: ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").unwrap(),
    };
    assert!(model.on_tx_block(&header(BlockFlags::START_OF_BURST)).is_ok());
    assert!(model.on_tx_block(&header(BlockFlags::START_OF_BURST)).is_err());
    model.close();
    assert!(model.on_tx_block(&header(BlockFlags::START_OF_BURST | BlockFlags::END_OF_BURST)).is_ok());
}

#[test]
fn mr_25_orderly_stop_ends_at_its_instant_abort_at_once() {
    // RM-16, MR-25: an orderly stop delivers every sample before its instant and none at or
    // after it, with no tail (spec 22, VH-3); an abort delivers nothing more.
    let mut orderly = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::DropOldest, 16)));
    orderly.arm_start(2_000_000_000).unwrap();
    orderly.step(2_001_999_000).unwrap();
    let stop = 2_001_999_000;
    orderly.mock.stop(StopMode::Orderly).unwrap();
    orderly.step(stop + 999_001).unwrap();
    let mut blocks = Vec::new();
    while let Some((block, _)) = orderly.link.as_ref().unwrap().receive() {
        blocks.push(block);
    }
    let last = blocks.last().unwrap().header();
    assert_eq!(2_000_000_000 + (last.first_sample_time.ticks_in(last.first_sample_time.domain()).unwrap() + i64::from(last.len) - 1) * 1_000, stop - 1_000);
    let ended = orderly.clocks.sample_clock_records()[0].ended_at;
    assert_eq!(ended, Some(TimePoint::new(ROOT, stop)));

    let mut abort = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::DropOldest, 16)));
    abort.arm_start(2_000_000_000).unwrap();
    abort.step(2_001_999_001).unwrap();
    abort.mock.stop(StopMode::Abort).unwrap();
    abort.step(2_010_000_000).unwrap();
    let mut after_abort = Vec::new();
    while let Some((block, _)) = abort.link.as_ref().unwrap().receive() {
        after_abort.push(block);
    }
    assert_eq!(after_abort.len(), 1);
    assert_eq!(after_abort[0].header().first_sample_time.ticks_in(after_abort[0].header().first_sample_time.domain()).unwrap(), 0);
}

#[test]
fn mr_25_a_stopped_stream_keeps_its_end() {
    // A receive stream's end moves only earlier (RM-16, MR-25; spec 21, VG-1; issue #46).
    // A `Stop` of `mock/rx` at T0 + 1 ms ends the stream and its clock at sample 1 000; a
    // later stop at T0 + 5 ms keeps that end (spec 22, VH-1).
    for (profile, t0, end) in [("ideal", 0, 1_000), ("x3xx", 2_000_000_000, 1_000)] {
        for later in ["stop(Orderly)", "mock/rx/s0", "mock"] {
            let mut harness = Harness::new(profile, &[], &[], &[], Some((BackPressure::DropOldest, 64)));
            harness.arm_start(t0).unwrap();
            harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
            harness.step(t0 + 1_000_000).unwrap();
            harness.step(t0 + 5_000_000).unwrap();
            if later == "stop(Orderly)" {
                harness.mock.stop(StopMode::Orderly).unwrap();
            } else {
                harness.actions.push(Action::Stop { target: Some(tgt(later)) });
                harness.step(t0 + 5_000_000).unwrap();
            }
            harness.step(t0 + 10_000_000).unwrap();
            let last = received(&harness).pop().unwrap();
            assert_eq!(last.first_sample_time.ticks_in(last.first_sample_time.domain()).unwrap() + i64::from(last.len), end, "{profile}, then {later}");
            let clocks: Vec<_> = harness
                .clocks
                .sample_clock_records()
                .into_iter()
                .filter(|record| record.stream() == Some(&rid("mock/rx/s0")))
                .map(|record| (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())))
                .collect();
            assert_eq!(clocks, [(t0, Some(t0 + 1_000_000))], "{profile}, then {later}");
        }
    }

    // An abort after the `Stop` keeps its end too.
    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_001_000_000).unwrap();
    harness.step(2_001_500_000).unwrap();
    harness.mock.stop(StopMode::Abort).unwrap();
    harness.step(2_010_000_000).unwrap();
    assert_eq!(received(&harness).iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(), [(0, 1_000)]);
}

#[test]
fn mr_25_a_transmit_clock_ends_at_its_origin_on_a_stop_at_arm() {
    // RM-25 (M4): a `Stop` at or before a transmit clock's origin ends that clock at its origin, as the UHD Module's clock end does (`core.rs`).
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    harness.step(2_000_000_000).unwrap();
    let record = harness.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/tx/s0"))).unwrap();
    assert_eq!(record.ended_at, Some(record.origin));
    let rows = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.segments").unwrap()];
    let row = rows.as_array().unwrap().iter().find(|row| row["direction"] == "tx" && row["stream"] == 0).unwrap();
    assert_eq!(row["ended_at"]["ticks"], row["origin"]["ticks"], "MR-27: the layout row ends at the clock's origin");
}

#[test]
fn mr_25_a_receive_segment_cut_before_its_origin_ends_at_its_origin_with_no_row() {
    // RM-25 (M1-M3), RM-43: a segment cut at or before its origin ends at its origin, empty,
    // with or without a registered clock, and has no `segments` row (MR-27).
    // Cell 1: an orderly stop at the arm instant 0, before the 2 s origin (no block, so
    // no clock). Cell 2: an untimed Stop pushed at arm and stepped at 1 s, still before
    // the origin. Cell 3: an abort at the arm instant.
    let check = |harness: &Harness| {
        assert!(
            harness.clocks.sample_clock_records().iter().all(|record| record.stream() != Some(&rid("mock/rx/s0"))),
            "a segment cut before its origin registered no clock: {:?}",
            harness.clocks.sample_clock_records()
        );
        assert!(rx_rows(harness).is_empty(), "a segment cut before its origin has no row: {:?}", rx_rows(harness));
    };

    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    check(&harness);

    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(1_000_000_000).unwrap();
    check(&harness);

    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.mock.stop(StopMode::Abort).unwrap();
    check(&harness);
}

#[test]
fn mr_25_rx_stop_leaves_transmit_running_and_stop_records_an_unstarted_burst() {
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut harness = Harness::new("x3xx", &constraints, &[], &[], Some((BackPressure::DropOldest, 16)));
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(2_001_000_000).unwrap();
    harness.step(2_002_000_000).unwrap();
    while harness.link.as_ref().unwrap().receive().is_some() {}

    let now = 2_002_000_000;
    let now_tx = harness.clocks.convert(TimePoint::new(ROOT, now), domain).unwrap().floor();
    harness.actions.push(tx_action(domain, now_tx.ticks_in(domain).unwrap() + 4_000, 1_000, false, LatePolicy::SendAsapAndFlag));
    harness.step(now).unwrap();
    harness.step(now + 6_000_000).unwrap();
    let stats = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()];
    assert!(stats["tx_blocks"].as_u64().unwrap() > 0);
    let records = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()];
    let records: Vec<ezsdr_kernel::stream::BurstRecord> = serde_json::from_value(records.clone()).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].samples, 1_000);

    let mut unstarted = tx_harness("ideal");
    unstarted.arm_start(0).unwrap();
    let domain = tx_domain(&unstarted);
    unstarted.actions.push(tx_action(domain, 0, 2_000, false, LatePolicy::SendAsapAndFlag));
    unstarted.step(0).unwrap();
    unstarted.mock.stop(StopMode::Abort).unwrap();
    let rejected = &unstarted.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()];
    assert_eq!(rejected.as_array().unwrap().len(), 1);
    assert_eq!(rejected[0]["reason"], ezsdr_radio::RUN_ENDED);
    assert_eq!(unstarted.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap().len(), 0);
    assert_eq!(
        unstarted
            .events
            .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
            .iter()
            .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED)
            .count(),
        1
    );
}

#[test]
fn mr_26_cleanup_is_idempotent() {
    let mut harness = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 2)));
    harness.arm_start(0).unwrap();
    harness.mock.cleanup();
    harness.mock.cleanup();
    assert!(!harness.mock.step(TimePoint::new(ROOT, 100)).unwrap().progressed);
}

#[test]
fn mr_29_other_actions_are_command_rejected() {
    let mut harness = Harness::new("ideal", &[], &[], &[], None);
    harness.arm_start(0).unwrap();
    harness.actions.push(Action::SetTimer { target: tgt("mock"), at: ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(ROOT, 1)), token: 3 });
    harness.actions.push(Action::Command {
        target: tgt("mock"),
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_repeat").unwrap(),
        params: BTreeMap::new(),
        at: None,
    });
    // MR-18: an unnumbered key is no channel's, so the Provider's own guard refuses it when it reaches the Provider directly, as this harness does.
    harness.actions.push(update_action("radio.tx.antenna", Value::from("TX/RX"), UpdateClass::Cold, None));
    harness.step(1).unwrap();
    let rejected = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()];
    assert_eq!(rejected.as_array().unwrap().len(), 3);
    assert_eq!(rejected[0]["kind"], "set_timer");
    assert_eq!(rejected[1]["kind"], "command");
    assert_eq!(rejected[2]["kind"], "update_parameter");
    assert_eq!(rejected[2]["reason"], "MR-18: RM-21: only a channel's frequency, gain or antenna is staged");
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    let rejected_events: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected_events.len(), 3);
    assert!(rejected_events.iter().all(|event| event.source == node_src("mock") && event.time == TimePoint::new(ROOT, 1)));
    // MA-14: each refusal names the Action it answers, by the id it was dispatched with.
    let answered: Vec<_> = rejected_events.iter().map(|event| event.payload["action"].clone()).collect();
    assert_eq!(answered, [serde_json::json!(1), serde_json::json!(2), serde_json::json!(3)]);
}

#[test]
fn mr_10_events_carry_the_source_the_context_gave() {
    // KC-8: the Mock emits under the root its context names, which need not be its own
    // id; it formats no source of its own.
    SOURCE_ROOT.with(|root| root.set("given"));
    let mut harness = Harness::new("ideal", &[], &[], &[], None);
    SOURCE_ROOT.with(|root| root.set("mock"));
    harness.arm_start(0).unwrap();
    harness.actions.push(Action::Command {
        target: tgt("mock"),
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_repeat").unwrap(),
        params: BTreeMap::new(),
        at: None,
    });
    harness.step(1).unwrap();
    let events = harness.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let sources: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.source.clone()).collect();
    assert_eq!(sources, [node_src("given")]);
}

#[test]
fn mr_30_two_mocks_one_seed_identical_output() {
    let selector = [("block_len_jitter", Value::from(true)), ("rx_test_pattern", Value::from("ramp".to_owned()))];
    let mut left = Harness::new("ideal", &[], &selector, &[("sim.seed", serde_json::json!(7))], Some((BackPressure::DropOldest, 32)));
    let mut right = Harness::new("ideal", &[], &selector, &[("sim.seed", serde_json::json!(7))], Some((BackPressure::DropOldest, 32)));
    left.arm_start(0).unwrap();
    right.arm_start(0).unwrap();
    left.step(25_000_000).unwrap();
    right.step(25_000_000).unwrap();
    let a: Vec<_> = std::iter::from_fn(|| left.link.as_ref().unwrap().receive().map(|(b, _)| b)).map(|b| b.header().clone()).collect();
    let b: Vec<_> = std::iter::from_fn(|| right.link.as_ref().unwrap().receive().map(|(b, _)| b)).map(|b| b.header().clone()).collect();
    assert_eq!(a, b);
    assert_eq!(left.mock.instance().sections, right.mock.instance().sections);
    assert_eq!(
        left.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)),
        right.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
    );
}

#[test]
fn mr_37_the_overflow_travels_the_hot_path() {
    // A one-slot ring: the hot path counts every overflow but queues one body and
    // reports the other in EVENTS_DROPPED; the control path never drops, so a Mock that
    // still used it would deliver both (RS-33, RS-34, RS-35).
    RING_DEPTH.with(|depth| depth.set(1));
    let env = [(
        "sim.faults",
        serde_json::json!([
            { "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" },
            { "at_ns": gap_ns() + 10_000_000, "fault": "rx_sequence_error", "target": "radio" }
        ]),
    )];
    let mut harness = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 8)));
    RING_DEPTH.with(|depth| depth.set(4096));
    harness.arm_start(2_000_000_000).unwrap();
    for ms in 1..=(gap_ns() / 1_000_000 + 16) {
        harness.step(2_000_000_000 + ms * 1_000_000).unwrap();
    }
    let faults = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    assert_eq!(faults.as_array().unwrap().iter().filter(|fault| fault["applied"] == true).count(), 2, "{faults}");
    let counted = harness.events.counters().into_iter().find(|row| row.source == node_src("mock/rx/s0") && row.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).unwrap().count;
    assert_eq!(counted, 2);
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    let delivered: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].severity, ezsdr_kernel::event::Severity::Warning, "RM-10's severity");
    assert_eq!(delivered[0].source, node_src("mock/rx/s0"));
    assert_eq!(delivered[0].payload, serde_json::json!({ "cause": "overrun", "lost": gap_samples() }), "RM-11's object");
    assert_eq!(RxOverflowPayload::from_payload(&delivered[0].payload).unwrap(), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: gap_samples() as u64 });
    let dropped: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::EVENTS_DROPPED).collect();
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].payload, serde_json::json!({ "kind": ezsdr_radio::kinds::RX_OVERFLOW, "count": 1 }));
}

// ---------------------------------------------------------------- design 38: the timed floor

/// An `x3xx` Mock armed and started at `T0`, its instance-wide state alone.
const T0: i64 = 2_000_000_000;

#[test]
fn mr_20_x3xx_loss_cuts_transmit_at_its_instant() {
    let env = [("sim.faults", serde_json::json!([device_lost_at(5_000_000)]))];
    let mut harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[], &env, None);
    harness.arm_start(T0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_002_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.step(T0).unwrap();
    harness.step(T0 + 4_000_000).unwrap();
    let error = harness.step(T0 + 5_000_000).unwrap_err();
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    let records: Vec<ezsdr_kernel::stream::BurstRecord> = serde_json::from_value(harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].clone()).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!((records[0].samples, records[0].end), (3_000, BurstEnd::Stop));
}

// ---------------------------------------------------------------- note 47 stage 3: receive values on a stopped stream (RM-21, MR-18)

/// A started `ideal` Mock with receive channels 0 and 1 in stream 0, a link, and the channel model absent.
fn staging_harness() -> Harness {
    let mut harness = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], &[], Some((BackPressure::DropOldest, 256)));
    harness.arm_start(0).unwrap();
    harness.step(2_000_000).unwrap();
    harness
}

fn set_rx(name: &str, value: f64) -> Action {
    update_action(name, Value::num(value).unwrap(), UpdateClass::Cold, None)
}

fn rx_stop() -> Action {
    Action::Stop { target: Some(tgt("mock/rx/s0")) }
}

/// The `values` of each receive segment row of stream 0, as `(frequency_hz, gain_db)` of channel `channel`.
fn segment_values(harness: &Harness, channel: u32) -> Vec<(f64, f64)> {
    let rows = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.segments").unwrap()];
    rows.as_array()
        .unwrap()
        .iter()
        .filter(|row| row["direction"] == "rx" && row["stream"] == 0)
        .map(|row| {
            let values = &row["values"][format!("c{channel}")];
            (values["frequency_hz"].as_f64().unwrap(), values["gain_db"].as_f64().unwrap())
        })
        .collect()
}

fn refusals(harness: &Harness) -> Vec<ezsdr_kernel::event::Event> {
    harness.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect()
}

#[test]
fn mr_18_a_value_for_a_streaming_receive_stream_is_refused_and_not_used() {
    let mut harness = staging_harness();
    let first = segment_values(&harness, 0)[0];
    harness.actions.push(set_rx("radio.rx.c0.frequency_hz", 2.0e9));
    harness.step(2_000_000).unwrap();
    let refused = refusals(&harness);
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].payload["action"], 1, "the refusal names the Action by its id");
    assert_eq!(refused[0].payload["kind"], "update_parameter");
    let reason = refused[0].payload["reason"].as_str().unwrap();
    assert!(reason.starts_with("MR-18: RM-21:") && reason.contains("streaming") && reason.contains("stream 0"), "{reason}");
    assert_eq!(rejected_rows(&harness).len(), 1);
    // The refused value is not kept: after a Stop and a start the stream still has what it began with.
    harness.actions.push(rx_stop());
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(3_000_000).unwrap();
    harness.step(5_000_000).unwrap();
    assert_eq!(segment_values(&harness, 0), [first, first]);
}

#[test]
fn rm_21_a_module_s_value_the_description_does_not_take_is_refused_and_not_used() {
    // An Action pushed at the Provider has passed no control-path `coerce`, as a Module's has not (RS-17).
    let mut harness = staging_harness();
    let first = segment_values(&harness, 0)[0];
    harness.actions.push(rx_stop());
    harness.actions.push(set_rx("radio.rx.c0.gain_db", 1_000.0));
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(3_000_000).unwrap();
    harness.step(5_000_000).unwrap();
    let refused = refusals(&harness);
    assert_eq!(refused.len(), 1);
    assert_eq!((&refused[0].payload["action"], &refused[0].payload["kind"]), (&serde_json::json!(2), &serde_json::json!("update_parameter")));
    let reason = refused[0].payload["reason"].as_str().unwrap();
    assert!(reason.starts_with("MR-18: RM-21: radio.rx.c0.gain_db"), "{reason}");
    assert_eq!(segment_values(&harness, 0), [first, first]);
}

#[test]
fn mr_18_a_value_set_on_a_stopped_receive_stream_is_used_by_its_next_segment_and_by_no_earlier_one() {
    let mut harness = staging_harness();
    let first = segment_values(&harness, 0)[0];
    let first_c1 = segment_values(&harness, 1)[0];
    harness.actions.push(rx_stop());
    harness.actions.push(set_rx("radio.rx.c0.frequency_hz", 2.0e9));
    harness.actions.push(set_rx("radio.rx.c0.gain_db", 7.0));
    harness.actions.push(update_action("radio.rx.c0.antenna", Value::from("TX/RX"), UpdateClass::Cold, None));
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(3_000_000).unwrap();
    harness.step(5_000_000).unwrap();
    assert!(refusals(&harness).is_empty(), "a stopped stream stages a value");
    assert_eq!(segment_values(&harness, 0), [first, (2.0e9, 7.0)]);
    assert_eq!(segment_values(&harness, 1), [first_c1, first_c1], "another channel keeps its value");
    let rows = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.segments").unwrap()];
    assert_eq!(rows[1]["values"]["c0"]["antenna"], "TX/RX");
    assert_ne!(rows[0]["values"]["c0"]["antenna"], "TX/RX");
}

#[test]
fn mr_18_a_second_value_replaces_the_first_and_a_second_stop_leaves_the_staged_value() {
    let mut harness = staging_harness();
    let first = segment_values(&harness, 0)[0];
    harness.actions.push(rx_stop());
    harness.actions.push(set_rx("radio.rx.c0.frequency_hz", 2.0e9));
    harness.actions.push(set_rx("radio.rx.c0.frequency_hz", 3.0e9));
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(3_000_000).unwrap();
    harness.step(4_000_000).unwrap();
    // `Stop`, a value, `Stop`, `start_rx`: the second Stop does not clear the staged value.
    harness.actions.push(rx_stop());
    harness.actions.push(set_rx("radio.rx.c0.frequency_hz", 4.0e9));
    harness.actions.push(rx_stop());
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(5_000_000).unwrap();
    harness.step(6_000_000).unwrap();
    // `Stop`, `start_rx` with nothing staged: the previous values stay the configuration of record.
    harness.actions.push(rx_stop());
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(7_000_000).unwrap();
    harness.step(9_000_000).unwrap();
    assert!(refusals(&harness).is_empty());
    assert_eq!(segment_values(&harness, 0).iter().map(|(frequency, _)| *frequency).collect::<Vec<_>>(), [first.0, 3.0e9, 4.0e9, 4.0e9]);
}

#[test]
fn mr_18_a_value_after_a_booked_start_is_refused_even_before_its_instant() {
    let mut harness = staging_harness();
    let first = segment_values(&harness, 0)[0];
    harness.actions.push(rx_stop());
    harness.actions.push(start_rx("mock/rx/s0", Some(10_000_000)));
    harness.step(2_000_000).unwrap();
    // The start is booked and takes effect at 10 ms: the stream already counts as streaming, so the value is refused, not lost silently.
    harness.actions.push(set_rx("radio.rx.c0.frequency_hz", 2.0e9));
    harness.step(3_000_000).unwrap();
    assert_eq!(refusals(&harness).len(), 1);
    harness.step(12_000_000).unwrap();
    assert_eq!(segment_values(&harness, 0), [first, first]);
}

#[test]
fn mr_18_a_stop_after_a_booked_future_start_does_not_make_the_stream_stopped() {
    // The line replayed in the order the commands take effect: the start at 100 ms still begins its segment, so a value after the second
    // `Stop` is refused (an arrival-order flag would accept it while the start runs on the old value).
    let mut harness = staging_harness();
    let first = segment_values(&harness, 0)[0];
    harness.actions.push(rx_stop());
    harness.actions.push(start_rx("mock/rx/s0", Some(100_000_000)));
    harness.actions.push(rx_stop());
    harness.actions.push(set_rx("radio.rx.c0.frequency_hz", 2.0e9));
    harness.step(2_000_000).unwrap();
    assert_eq!(refusals(&harness).len(), 1, "the value is refused");
    harness.step(150_000_000).unwrap();
    assert_eq!(segment_values(&harness, 0), [first, first], "the start at 100 ms began with the old value");
    // A later `Stop` and a value are accepted.
    harness.actions.push(rx_stop());
    harness.actions.push(set_rx("radio.rx.c0.frequency_hz", 2.0e9));
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(160_000_000).unwrap();
    harness.step(170_000_000).unwrap();
    assert!(refusals(&harness).is_empty());
    assert_eq!(segment_values(&harness, 0).last().unwrap().0, 2.0e9);
}

#[test]
fn mr_21_a_start_of_a_streaming_stream_is_refused_with_its_id_and_changes_nothing() {
    // RM-21: the Run begins streaming, so a `start_rx` before any `Stop` is refused: `COMMAND_REJECTED` of kind `command` naming the Action, the
    // stream's clocks and values unchanged.
    let mut harness = staging_harness();
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(2_000_000).unwrap();
    let refused = refusals(&harness);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!((refused[0].payload["kind"].as_str(), &refused[0].payload["action"]), (Some("command"), &serde_json::json!(1)));
    let reason = refused[0].payload["reason"].as_str().unwrap();
    assert!(reason.starts_with("MR-29: RM-21:") && reason.contains("without radio.rx.samples") && reason.contains("Stop"), "{reason}");
    assert_eq!(harness.clocks.sample_clock_records().iter().filter(|record| record.stream() == Some(&rid("mock/rx/s0"))).count(), 1, "no second clock");
    assert_eq!(segment_values(&harness, 0).len(), 1);
}

#[test]
fn mr_21_a_start_booked_ahead_is_never_revised_to_an_earlier_origin() {
    // Stop, `start_rx` at 50 ms, then `start_rx` at 20 ms: the second is refused (the stream counts as streaming from the first's booking), so the
    // origin stays 50 ms and the stream delivers from it (an earlier start could not be told from a later one by the line, which keeps the first).
    let mut harness = staging_harness();
    let ms = |n: i64| n * 1_000_000;
    harness.actions.push(rx_stop());
    harness.actions.push(start_rx("mock/rx/s0", Some(ms(50))));
    harness.step(ms(2)).unwrap();
    harness.actions.push(start_rx("mock/rx/s0", Some(ms(20))));
    harness.step(ms(3)).unwrap();
    let refused = refusals(&harness);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!((refused[0].payload["kind"].as_str(), &refused[0].payload["action"]), (Some("command"), &serde_json::json!(3)));
    harness.step(ms(100)).unwrap();
    let origins: Vec<i64> = harness.clocks.sample_clock_records().iter().filter(|record| record.stream() == Some(&rid("mock/rx/s0"))).map(|record| record.origin.ticks_in(ROOT).unwrap()).collect();
    assert_eq!(origins, [0, ms(50)], "the first start's origin stands");
    assert!(received(&harness).iter().any(|header| header.first_sample_time.domain() != harness.clocks.sample_clock_records()[0].domain), "the stream delivers from the 50 ms start");
}

#[test]
fn mr_18_a_staged_value_with_an_instant_a_channel_in_no_stream_and_another_stream_s_state() {
    let mut harness = staging_harness();
    harness.actions.push(rx_stop());
    // An update that carries an instant is refused even on a stopped stream.
    harness.actions.push(update_action("radio.rx.c0.frequency_hz", Value::num(2.0e9).unwrap(), UpdateClass::Cold, Some(TimePoint::new(ROOT, 5_000_000))));
    // A channel in no stream (the harness puts only c0 and c1 in stream 0; c2 is in none).
    harness.actions.push(set_rx("radio.rx.c2.frequency_hz", 2.0e9));
    harness.step(2_000_000).unwrap();
    let refused = refusals(&harness);
    assert_eq!(refused.len(), 2);
    assert!(refused[0].payload["reason"].as_str().unwrap().contains("instant"), "{}", refused[0].payload["reason"]);
    assert!(refused[1].payload["reason"].as_str().unwrap().contains("in no stream"), "{}", refused[1].payload["reason"]);
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(3_000_000).unwrap();
    harness.step(5_000_000).unwrap();
    let first = segment_values(&harness, 0)[0];
    assert_eq!(segment_values(&harness, 0), [first, first], "neither refused value was used");
}

// ------------------------------------------------------------ note 47 stage 4, part (b) b2: transmit values (RM-21, MR-18)

const TX_FREQUENCY: &str = "radio.tx.c0.frequency_hz";

/// The root tick of sample `k` of transmit stream 0's clock.
fn tx_root(harness: &Harness, k: i64) -> i64 {
    match harness.clocks.convert(TimePoint::new(tx_domain(harness), k), ROOT).unwrap() {
        ezsdr_kernel::time::Converted::Exact { point } => point.ticks_in(ROOT).unwrap(),
        ezsdr_kernel::time::Converted::Inexact { .. } => panic!("the transmit clock is on the root lattice"),
    }
}

/// The root tick of a Stop's bound (RM-16): the first transmit sample at or after `at`, plus five.
fn stop_bound(harness: &Harness, at: i64) -> i64 {
    let domain = tx_domain(harness);
    let k = match harness.clocks.convert(TimePoint::new(ROOT, at), domain).unwrap() {
        ezsdr_kernel::time::Converted::Exact { point } => point.ticks_in(domain).unwrap(),
        ezsdr_kernel::time::Converted::Inexact { floor, .. } => floor.ticks_in(domain).unwrap() + 1,
    };
    tx_root(harness, k + 5)
}

fn tx_value(frequency: f64) -> Action {
    update_action(TX_FREQUENCY, Value::num(frequency).unwrap(), UpdateClass::Cold, None)
}

#[test]
fn mr_21_a_transmit_value_while_a_burst_is_booked_is_refused_with_its_id() {
    // RM-21, S2: a burst booked for the future keeps its stream busy to its end; the value is refused with its own Action id.
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_010_000, 4, false, LatePolicy::SendAsapAndFlag));
    harness.step(2_000_000_000).unwrap();
    harness.actions.push(tx_value(2.4e9));
    harness.step(2_000_000_001).unwrap();
    let refused = refusals(&harness);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!((refused[0].payload["kind"].as_str(), &refused[0].payload["action"]), (Some("update_parameter"), &serde_json::json!(2)));
    assert!(refused[0].payload["reason"].as_str().unwrap().starts_with("MR-18: RM-21:"), "{refused:?}");
}

#[test]
fn mr_16_a_transmit_value_at_the_exclusive_end_is_accepted() {
    // RM-21, S5: one root tick before a burst's exclusive end the value is refused; at the end it is accepted.
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_010_000, 4, false, LatePolicy::SendAsapAndFlag));
    harness.step(2_000_000_000).unwrap();
    let end = tx_root(&harness, 2_010_004);
    harness.actions.push(tx_value(2.4e9));
    harness.step(end - 1).unwrap();
    assert_eq!(refusals(&harness).len(), 1, "one tick before the end is refused");
    harness.actions.push(tx_value(2.5e9));
    harness.step(end).unwrap();
    assert!(refusals(&harness).is_empty(), "at the exclusive end the value is accepted");
}

#[test]
fn mr_25_a_transmit_value_after_a_stop_takes_effect_after_the_in_flight_window() {
    // RM-21, S3: a repeat keeps the stream busy; a `Stop` at `s` bounds it to the first sample at or after `s + tx_in_flight` (10 ms on x3xx), plus five (RM-16), and the value at that bound is taken.
    let mut harness = tx_harness("x3xx");
    harness.arm_start(2_000_000_000).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_010_000, 4, true, LatePolicy::SendAsapAndFlag));
    harness.step(2_000_000_000).unwrap();
    let stop = tx_root(&harness, 2_010_000) + 5_000_000;
    harness.step(stop - 1).unwrap();
    harness.actions.push(tx_value(2.4e9));
    harness.step(stop).unwrap();
    assert_eq!(refusals(&harness).len(), 1, "while the repeat plays the value is refused");
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(stop).unwrap();
    let bound = stop_bound(&harness, stop + 10_000_000);
    harness.actions.push(tx_value(2.5e9));
    harness.step(bound - 1).unwrap();
    assert_eq!(refusals(&harness).len(), 1, "one tick before the bound is refused");
    harness.actions.push(tx_value(2.6e9));
    harness.step(bound).unwrap();
    assert!(refusals(&harness).is_empty(), "at the bound the value is taken");
}

/// RM-15, RM-16 (Mock, ideal, window 0; N-M5): a Stop at sample c = 2_000_000 keeps a one-sample head at c − 1, which the Stop does not
/// cut. Its transmitted end is c + 3 and its front c + 18. A booking at c + 3 or c + 17 is refused at receipt for the overlap; c + 18 is admitted.
#[test]
fn mr_16_a_stop_keeps_an_uncut_short_head_s_front() {
    let c = 2_000_000;
    // The head ends at c + 3 padded; at 1 MS/s the gap is 15, so its front is c + 18.
    for (target, refused) in [(c + 3, true), (c + 17, true), (c + 18, false)] {
        let case = format!("booking at {target}");
        let mut harness = tx_harness("ideal");
        harness.arm_start(0).unwrap();
        let domain = tx_domain(&harness);
        harness.actions.push(tx_action(domain, c - 1, 1, false, LatePolicy::DropAndFlag));
        harness.step(0).unwrap();
        harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        harness.step(c * 1_000).unwrap();
        harness.actions.push(tx_action(domain, target, 2, false, LatePolicy::DropAndFlag));
        harness.step(c * 1_000).unwrap();
        let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let rejections: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
        assert_eq!(rejections.len(), usize::from(refused), "{case}: {events:?}");
        if refused {
            assert!(rejections[0].payload["reason"].as_str().unwrap().contains("overlaps an accepted booking"), "{case}: {events:?}");
        }
        assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{case}: on time");
    }
}

/// RM-15, RM-16 (Mock, window edge; N-P6): an untimed booking after a dropped window-edge short head is placed at the region's end,
/// 2_010_018, with no `TIME_ERROR` and no refusal (the late policy is not consulted). The head is one sample at 2_009_999, the Stop at
/// t0 = 2_000_000 cuts it, and its region reaches its own front.
#[test]
fn mr_25_an_untimed_booking_after_a_dropped_short_head_is_placed_at_its_front() {
    let t0 = 2_000_000_000;
    let mut harness = tx_harness("x3xx");
    harness.arm_start(t0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_009_999, 1, false, LatePolicy::DropAndFlag));
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(t0).unwrap();
    harness.actions.push_untimed(tx_action(domain, 2_010_004, 1, false, LatePolicy::SendAsapAndFlag));
    harness.step(t0).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "{events:?}");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{events:?}");
    harness.step(t0 + 12_006_001).unwrap();
    let placed = bursts(&harness).into_iter().find(|record| record.target == TimePoint::new(domain, 2_010_018)).unwrap_or_else(|| panic!("{:?}", bursts(&harness)));
    assert_eq!(placed.samples, 1);
}

#[test]
fn mr_16_a_short_head_front_follows_the_stream_s_rate() {
    // RM-15: a one-sample head is padded to four and fronts at 4 plus max(3, ceil(15 us x rate)) samples: 15 at 1 MS/s and 30 at 2 MS/s on
    // `x3xx`, and 45 for `ideal` at 3 MS/s, whose clock is 1000/3 root ticks a sample (a denominator of one would give 15).
    for (profile, rate, gap) in [("x3xx", 1e6, 15), ("x3xx", 2e6, 30), ("ideal", 3e6, 45)] {
        let (start, now) = if profile == "x3xx" { (2_000_000_000, (rate * 2.0 + rate * 0.02) as i64) } else { (0, (rate * 0.02) as i64) };
        for (offset, refused) in [(4 + gap - 1, true), (4 + gap, false)] {
            let case = format!("{profile} at {rate}, booking at head + {offset}");
            let mut harness = Harness::new(profile, &[("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(rate).unwrap()))], &[], &[], None);
            harness.arm_start(start).unwrap();
            let domain = tx_domain(&harness);
            harness.actions.push(tx_action(domain, now, 1, false, LatePolicy::DropAndFlag));
            harness.actions.push(tx_action(domain, now + offset, 1, false, LatePolicy::DropAndFlag));
            harness.step(start).unwrap();
            let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            let rejections = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count();
            assert_eq!(rejections, usize::from(refused), "{case}: {events:?}");
            assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{case}: on time");
        }
    }
}

#[test]
fn mr_06_a_transmit_rate_below_one_msps_is_rejected_on_x3xx() {
    // KL-40: a transmit stream on `x3xx` is rejected below 1 MS/s (never coerced to it); receive and `ideal` keep every rate.
    let tx = |profile: &str, rate: f64| {
        let radio = MockRadio::from_binding(&binding(profile)).unwrap();
        radio.coerce(&request(&[("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(rate).unwrap()))])).unwrap()
    };
    let low = tx("x3xx", 500_000.0);
    assert_eq!(low.rejected.len(), 1, "{:?}", low.rejected);
    assert_eq!(low.rejected[0].key, key("radio.tx.s0.sample_rate_hz"));
    assert!(low.rejected[0].reason.starts_with("RM-8: 500000 is outside"), "{}", low.rejected[0].reason);
    assert!(low.coercions.is_empty());
    let floor = tx("x3xx", 1_000_000.0);
    assert!(floor.rejected.is_empty() && floor.coercions.is_empty(), "{floor:?}");
    let radio = MockRadio::from_binding(&binding("x3xx")).unwrap();
    let rx = radio.coerce(&request(&[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(500_000.0).unwrap()))])).unwrap();
    assert!(rx.rejected.is_empty() && rx.coercions.is_empty(), "receive keeps 0.5 MS/s: {rx:?}");
    let ideal = tx("ideal", 500_000.0);
    assert!(ideal.rejected.is_empty(), "{:?}", ideal.rejected);
}

/// RM-37, MR-16 (#100): a switch whose boundary is the open repeat's next sample replaces the repeat there, with no rejection: the repeat sent nothing yet
/// (still held, or open at its first sample), or sent a block and the switch is received at the sample after it.
#[test]
fn mr_16_a_switch_at_the_open_repeat_s_next_sample_replaces_it() {
    // (the step before the receipt, the boundary and the samples the replaced repeat sent): 2 000 is the repeat's first sample, 4 000 the next after one block.
    for (step_ns, boundary, sent) in [(None, 2_000, 0), (Some(2_000_000), 2_000, 0), (Some(4_000_000), 4_000, 2_000)] {
        let mut harness = tx_harness("ideal");
        harness.arm_start(0).unwrap();
        let domain = tx_domain(&harness);
        harness.actions.push(tx_action(domain, 2_000, 2_000, true, LatePolicy::SendAsapAndFlag));
        harness.step(0).unwrap();
        if let Some(ns) = step_ns {
            harness.step(ns).unwrap();
        }
        harness.actions.push(switch_action(domain, boundary, 1_000));
        harness.step(boundary * 1_000).unwrap();
        harness.step(20_000_000).unwrap();
        harness.mock.stop(StopMode::Orderly).unwrap();
        let case = format!("boundary {boundary}");
        assert!(rejected_rows(&harness).is_empty(), "{case}: {:?}", rejected_rows(&harness));
        let records = bursts(&harness);
        // The replaced repeat's record only when it sent a block; the new repeat plays from the boundary to the Stop, whole wraps of 1 000 samples.
        let new = ((boundary, 20_000 - boundary as u64, 20 - boundary as u64 / 1_000), "the new repeat");
        let expected = if sent == 0 { vec![new] } else { vec![((2_000, sent, 1), "the replaced repeat"), new] };
        // A replaced repeat that sent a block closes by `BurstTracker::stop` (MR-15), as UHD's join records it.
        assert!(records.iter().all(|record| record.end == BurstEnd::Stop), "{case}: {records:?}");
        let got: Vec<_> = records.iter().map(|record| (record.target.ticks_in(domain).unwrap(), record.samples, record.wraps)).collect();
        assert_eq!(got, expected.iter().map(|(record, _)| *record).collect::<Vec<_>>(), "{case}: {records:?}");
        let rows = switch_rows(&harness);
        assert_eq!((rows.len(), rows[0]["boundary"].clone(), rows[0]["outcome"].clone()), (1, serde_json::json!(boundary), serde_json::json!("applied")), "{case}: {rows:?}");
    }
}

/// RM-40, RM-13 (Sol S2): a Replay repeat whose upload cannot end before the transmit clock does is refused with its id and reserves nothing. On a 1.4 GHz root a 200 MS/s sample
/// is 7 ticks, and 7 divides `i64::MAX`, so the last sample `k_max = i64::MAX / 7` is at exactly `i64::MAX`. At `i64::MAX - 7 ms` a two-sample repeat for `k_max` needs its upload
/// (about 14.1 M ticks) and the issue lead (7 M), which pass the clock's end: a floor that saturated would judge it on time and book it, and a transmit value at the same instant
/// would then find the stream busy.
#[test]
fn mr_16_a_replay_repeat_whose_earliest_start_does_not_fit_the_clock_is_refused_and_reserves_nothing() {
    let mut harness = Harness::new_with_options(
        "x3xx",
        &[("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(200_000_000.0).unwrap()))],
        &[("link_gbps", Value::List(vec![Scalar::from(10)])), ("tx_replay", Value::Scalar(Scalar::Bool(true)))],
        &[],
        None,
        ExecutionClass::Simulation,
        Rational::new(1_400_000_000, 1).unwrap(),
        0,
        "rx0",
    )
    .unwrap();
    harness.arm_start(2_800_000_000).unwrap();
    let domain = tx_domain(&harness);
    let now = i64::MAX - 7_000_000;
    harness.step(2_800_000_000).unwrap();
    harness.actions.push(tx_action(domain, i64::MAX / 7, 2, true, LatePolicy::DropAndFlag));
    harness.step(now).unwrap();
    let rejected = |harness: &mut Harness| -> Vec<serde_json::Value> {
        let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.payload.clone()).collect()
    };
    let refused = rejected(&mut harness);
    assert_eq!(refused.len(), 1, "the impossible upload is refused, not booked: {refused:?}");
    assert_eq!((refused[0]["kind"].as_str(), refused[0]["action"].as_u64()), (Some("tx_burst"), Some(1)), "{:?}", refused[0]);
    harness.actions.push(update_action("radio.tx.c0.frequency_hz", Value::num(2.4e9).unwrap(), UpdateClass::Cold, None));
    harness.step(now).unwrap();
    assert!(rejected(&mut harness).is_empty(), "the transmit value is not refused as busy");
}

/// RM-40 (Sol S2, Neon round 2): a refused booking leaves the device link free. On the 1.4 GHz / 200 MS/s lattice of the test above, two transmit streams of device 0 share the link:
/// at `i64::MAX - 24.5 M` ticks a 100 000-sample repeat on s0 for `k_max` needs 25 273 685 ticks (preparation, upload and lead) and is refused; a two-sample repeat on s1 needs
/// 23 920 725 ticks (21 120 725 + 2 800 000 preparation) and its floor sample is `k_max - 82 753`, which it is on time for only if s0 reserved no link time (a saturating floor books s0
/// and holds the link until its upload ends).
#[test]
fn mr_16_a_refused_replay_repeat_leaves_the_device_link_free_for_the_next_stream() {
    let mut harness = Harness::new_with_options(
        "x3xx",
        &[
            ("radio.tx.c0.stream", eq(Scalar::from(0))),
            ("radio.tx.c1.stream", eq(Scalar::from(1))),
            ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(200_000_000.0).unwrap())),
            ("radio.tx.s1.sample_rate_hz", eq(Scalar::try_from(200_000_000.0).unwrap())),
        ],
        &[("link_gbps", Value::List(vec![Scalar::from(10)])), ("tx_replay", Value::Scalar(Scalar::Bool(true)))],
        &[],
        None,
        ExecutionClass::Simulation,
        Rational::new(1_400_000_000, 1).unwrap(),
        0,
        "rx0",
    )
    .unwrap();
    harness.arm_start(2_800_000_000).unwrap();
    let domain0 = tx_domain(&harness);
    let domain1 = harness.clocks.sample_clock_records().iter().find(|record| record.stream() == Some(&rid("mock/tx/s1"))).unwrap().domain;
    harness.step(2_800_000_000).unwrap();
    let k_max = i64::MAX / 7;
    harness.actions.push(tx_action(domain0, k_max, 100_000, true, LatePolicy::DropAndFlag));
    let mut second = tx_action(domain1, k_max - 82_753, 2, true, LatePolicy::DropAndFlag);
    if let Action::TxBurst { target, .. } = &mut second {
        *target = tgt("mock/tx/s1");
    }
    harness.actions.push(second);
    harness.step(i64::MAX - 24_500_000).unwrap();
    let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.payload["action"].as_u64()).collect();
    assert_eq!(rejected, [Some(1)], "only the first booking is refused: {events:?}");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "the second booking is on time: {events:?}");
}

/// RM-16, RM-40 (Sol S3): a Replay Stop has no host close margin, so one whose exclusive cut is exactly the last sample whose instant fits is taken. At 1 MS/s on a 1 GHz root
/// (origin 0) `b = 9 223 372 036 854 775 000` is the last sample instant; a Stop at `b - W` (`W = 84.752 ms`) has its cut at `b` and fits, one a tick later does not, and the
/// host's five-sample margin would refuse the first.
#[test]
fn mr_25_a_replay_stop_whose_cut_is_the_last_sample_that_fits_is_taken() {
    let b = (i64::MAX / 1_000) * 1_000;
    for (now, refused) in [(b - 84_752_000, 0usize), (b - 84_752_000 + 1, 1)] {
        let mut harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[("tx_replay", Value::Scalar(Scalar::Bool(true)))], &[], None);
        harness.arm_start(2_000_000_000).unwrap();
        harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        harness.step(now).unwrap();
        let events = harness.events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let rejected = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count();
        assert_eq!(rejected, refused, "Stop at b - W + {}: {events:?}", now - (b - 84_752_000));
    }
}

// ---------------------------------------------------------------- note 55 A3: the record bound (RM-42, MR-23)

fn rows_n(n: i64) -> [(&'static str, Value); 1] {
    [("record_rows_per_kind", Value::Scalar(Scalar::from(n)))]
}

fn record_bound(harness: &Harness) -> serde_json::Value {
    harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.record_bound").unwrap()].clone()
}

fn limits(harness: &Harness) -> serde_json::Value {
    harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.limits").unwrap()].clone()
}

fn stats_of(harness: &Harness) -> serde_json::Value {
    harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()].clone()
}

/// An `ideal` Mock with transmit streams 0 and 1 and the first-N bound `n`, each stream sending the finite 1 000-sample bursts at the given samples.
fn two_stream_run(n: Option<i64>, s0: &[i64], s1: &[i64]) -> Harness {
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(1)))];
    let overrides: Vec<(&str, Value)> = n.map(rows_n).into_iter().flatten().collect();
    let mut harness = Harness::new("ideal", &constraints, &overrides, &[], None);
    harness.arm_start(0).unwrap();
    let domain_of = |harness: &Harness, stream: &str| harness.clocks.sample_clock_records().iter().rev().find(|record| record.stream() == Some(&rid(stream))).unwrap().domain;
    for (stream, targets) in [("mock/tx/s0", s0), ("mock/tx/s1", s1)] {
        let domain = domain_of(&harness, stream);
        for target in targets {
            let mut action = tx_action(domain, *target, 1_000, false, LatePolicy::DropAndFlag);
            if let Action::TxBurst { target: slot, .. } = &mut action {
                *slot = tgt(stream);
            }
            harness.actions.push(action);
        }
    }
    harness.step(0).unwrap();
    harness.step(20_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    harness
}

/// The row of the burst targeting tick 5 000 (stream 0's third) in a full Run's `bursts`.
fn full_third_of_s0(full: &Harness) -> serde_json::Value {
    let rows: Vec<_> = bursts(full).iter().map(|row| serde_json::to_value(row).unwrap()).collect();
    rows.iter().find(|row| row["target"]["ticks"] == 5_000).unwrap_or_else(|| panic!("no burst targeting 5000: {rows:?}")).clone()
}

#[test]
fn rm_42_n2_keeps_each_stream_s_first_two_bursts_and_counts_the_rest_exactly() {
    // RM-42, MR-23: three bursts on stream 0 and one on stream 1 at N = 2.
    let bounded = two_stream_run(Some(2), &[1_000, 3_000, 5_000], &[2_000]);
    let full = two_stream_run(None, &[1_000, 3_000, 5_000], &[2_000]);
    assert_eq!(bursts(&bounded).len(), 3, "s0's first two and s1's one");
    assert_eq!(bursts(&full).len(), 4);
    // Which rows survived: the full Run's rows with stream 0's third (its 5 000 target) taken out.
    let rows = |harness: &Harness| bursts(harness).iter().map(|row| serde_json::to_value(row).unwrap()).collect::<Vec<_>>();
    let third = full_third_of_s0(&full);
    let expected: Vec<_> = rows(&full).into_iter().filter(|row| *row != third).collect();
    assert_eq!(rows(&bounded), expected, "the kept rows are stream 0's first two and stream 1's one");
    assert_eq!(record_bound(&bounded), serde_json::json!({ "omitted": { "bursts": { "s0": 1 } } }));
    assert_eq!(record_bound(&full), serde_json::json!({ "omitted": {} }));
    assert_eq!(limits(&bounded)["record_rows_per_kind"], 2, "N is the `limits` section's (RM-42), not `record_bound`'s");
    assert_eq!(limits(&full)["record_rows_per_kind"], 1000);
    for name in ["tx_bursts", "tx_blocks"] {
        assert_eq!(stat(&bounded, name), stat(&full, name), "{name}: counted where the block is sent, not from the kept rows");
    }
    assert_eq!(stat(&bounded, "tx_bursts"), 4);
}

#[test]
fn rm_42_a_switch_row_past_n_still_counts_its_outcome() {
    // RM-42, RM-13: N = 1 and two switches; the second row is left out, both outcomes are counted as in the unbounded Run, the first row settles.
    let run = |n: i64| {
        let mut harness = Harness::new("ideal", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &rows_n(n), &[], None);
        let domain = playing_ideal(&mut harness);
        harness.actions.push(switch_action(domain, 5_000, 2_000));
        harness.step(5_000_000).unwrap();
        harness.actions.push(switch_action(domain, 7_000, 3_000));
        harness.step(7_000_000).unwrap();
        harness.step(20_000_000).unwrap();
        harness.mock.stop(StopMode::Orderly).unwrap();
        harness
    };
    let (full, bounded) = (run(1_000), run(1));
    assert_eq!(switch_rows(&full).len(), 2);
    let rows = switch_rows(&bounded);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["outcome"], switch_rows(&full)[0]["outcome"], "the kept row settles");
    assert_eq!(record_bound(&bounded)["omitted"]["switches"]["switch"], 1);
    let outcomes = |harness: &Harness| ["tx_switches_applied", "tx_switches_cancelled", "tx_switches_uncertain"].map(|name| stat(harness, name));
    assert_eq!(outcomes(&bounded), outcomes(&full));
    assert_eq!(stat(&bounded, "tx_switches_applied"), 2, "{:?}", stats_of(&bounded));
}

#[test]
fn rm_42_the_stop_counters_start_at_0_and_count_an_accepted_stop_per_direction() {
    // RM-42, MR-23, note 55 step A review m1: `tx_stops_applied` and `rx_stops_applied` are in `stats` from construction (at 0) and count each Stop the Mock accepted, as the UHD Module's do.
    let mut harness = Harness::new("ideal", &[("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], &[], Some((BackPressure::DropOldest, 256)));
    let zero = |harness: &Harness| (stat(harness, "tx_stops_applied"), stat(harness, "rx_stops_applied"));
    assert_eq!(zero(&harness), (serde_json::json!(0), serde_json::json!(0)));
    playing_ideal(&mut harness);
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(6_000_000).unwrap();
    assert_eq!(zero(&harness), (serde_json::json!(1), serde_json::json!(0)), "a transmit Stop");
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(7_000_000).unwrap();
    harness.step(30_000_000).unwrap();
    assert_eq!(zero(&harness), (serde_json::json!(1), serde_json::json!(1)), "a receive Stop that ended a running segment");
    // A second Stop finds the stream stopped: it ends nothing and counts nothing.
    harness.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    harness.step(40_000_000).unwrap();
    harness.step(50_000_000).unwrap();
    assert_eq!(stat(&harness, "rx_stops_applied"), serde_json::json!(1), "a Stop on a stopped stream is not counted");
    // A segment a later `start_rx` begins and the Provider's own stop cuts counts, as a UHD device stop does.
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(60_000_000).unwrap();
    harness.step(70_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    assert_eq!(stat(&harness, "rx_stops_applied"), serde_json::json!(2), "the Provider's own stop ends the restarted segment");
}

/// A linked `ideal` Mock with receive stream 0 running from tick 0.
fn rx_stop_harness(env: &[(&str, serde_json::Value)]) -> Harness {
    let mut harness = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], env, Some((BackPressure::DropOldest, 256)));
    harness.arm_start(0).unwrap();
    harness.step(1_000_000).unwrap();
    harness
}

#[test]
fn rm_42_rx_stops_applied_counts_every_segment_a_cut_ends_but_a_loss() {
    // RM-42, note 55 step A re-check M1: as the UHD Module's `rx_stops_applied`, every receive segment a cut ends counts once: a Stop Action's, the Provider's own stop's (UHD: 1 for
    // a Run that ends with `Provider::stop` and no Stop Action) and a segment that began in the step its Stop is dispatched in; a device loss's cut counts nothing.
    let mut run = rx_stop_harness(&[]);
    run.step(2_000_000).unwrap();
    run.mock.stop(StopMode::Orderly).unwrap();
    assert_eq!(stat(&run, "rx_stops_applied"), serde_json::json!(1), "the Provider's own stop");
    let mut same_step = rx_stop_harness(&[]);
    same_step.actions.push(rx_stop());
    same_step.step(5_000_000).unwrap();
    assert_eq!(stat(&same_step, "rx_stops_applied"), serde_json::json!(1), "a Stop Action");
    same_step.actions.push(start_rx("mock/rx/s0", Some(20_000_000)));
    same_step.step(10_000_000).unwrap();
    same_step.actions.push(rx_stop());
    same_step.step(25_000_000).unwrap();
    assert_eq!(stat(&same_step, "rx_stops_applied"), serde_json::json!(2), "a segment that began in the step its Stop was dispatched in");
    let loss = [("sim.faults", serde_json::json!([{ "at_ns": 3_000_000, "fault": "device_lost", "target": "radio" }]))];
    let mut lost = rx_stop_harness(&loss);
    assert_eq!(lost.step(4_000_000).unwrap_err().kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost, "the fault ends the Run");
    assert_eq!(stat(&lost, "rx_stops_applied"), serde_json::json!(0), "a loss is not a stop");
}

#[test]
fn rm_42_a_stop_before_the_receive_segment_s_origin_counts_as_a_stop_of_an_armed_stream() {
    // RM-42: the UHD Module's `try_end` counts a stop of an `Armed` stream (before its start time) as applied; the Mock's cut at the segment's origin (RM-25, the `None` branch of
    // `rx_settle`) counts it once too.
    let mut harness = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], &[], Some((BackPressure::DropOldest, 256)));
    harness.arm_start(10_000_000).unwrap();
    harness.step(1_000_000).unwrap();
    harness.actions.push(rx_stop());
    harness.step(2_000_000).unwrap();
    harness.step(20_000_000).unwrap();
    assert_eq!(stat(&harness, "rx_stops_applied"), serde_json::json!(1), "a Stop before the origin ends the segment at its origin");
}

#[test]
fn rm_42_tx_stops_applied_counts_only_a_stream_with_a_clock() {
    // RM-42, note 55 step A re-check M2: an RX-only Run's device-wide Stop applies to no transmit stream (UHD: no clock, no bound, no count).
    let mut harness = Harness::new("x3xx", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], &[], Some((BackPressure::DropOldest, 256)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_001_000_000).unwrap();
    harness.actions.push(Action::Stop { target: Some(tgt("mock")) });
    harness.step(2_002_000_000).unwrap();
    assert_eq!(stat(&harness, "tx_stops_applied"), serde_json::json!(0));
}

#[test]
fn rm_42_faults_and_receive_segments_are_bounded_per_kind() {
    // RM-42, MR-27: N = 1, two overflow faults (one kind) and a second receive segment of stream 0 (kind `rx:s0`): the second of each is counted, not listed.
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 500_000, "fault": "rx_overflow", "target": "radio" }, { "at_ns": 600_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &rows_n(1), &env, Some((BackPressure::DropOldest, 256)));
    harness.arm_start(0).unwrap();
    harness.step(1_000_000).unwrap();
    harness.actions.push(rx_stop());
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(3_000_000).unwrap();
    harness.step(4_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    let sections = &harness.mock.instance().sections;
    assert_eq!(sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()].as_array().unwrap().len(), 1);
    assert_eq!(sections[&Namespace::parse("ezsdr.radio.mock.segments").unwrap()].as_array().unwrap().len(), 1);
    assert_eq!(record_bound(&harness)["omitted"], serde_json::json!({ "faults": { "rx_overflow": 1 }, "segments": { "rx:s0": 1 } }));
}

#[test]
fn rm_42_a_loss_in_a_stop_s_tail_rolls_rows_and_counters_back_together() {
    // MR-20, RM-42: a Stop emits three 1 000-sample bursts at 2 004 000, 2 006 000 and 2 008 000; a loss at sample 2 006 500 cuts the second to 500 samples and removes the third.
    // At N = 1 only the first row is kept; the omitted ones roll back too, so the counters and `omitted` equal the unbounded Run's.
    let run = |n: Option<i64>| {
        let env = [("sim.faults", serde_json::json!([device_lost_at(6_500_000)]))];
        let overrides: Vec<(&str, Value)> = n.map(rows_n).into_iter().flatten().collect();
        let mut harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &overrides, &env, None);
        harness.arm_start(T0).unwrap();
        let domain = tx_domain(&harness);
        for target in [2_004_000, 2_006_000, 2_008_000] {
            harness.actions.push(tx_action(domain, target, 1_000, false, LatePolicy::DropAndFlag));
        }
        harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        harness.step(T0).unwrap();
        assert_eq!(harness.step(T0 + 6_500_000).unwrap_err().kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
        harness
    };
    let full = run(None);
    let bounded = run(Some(1));
    let samples = |harness: &Harness| bursts(harness).iter().map(|record| record.samples).collect::<Vec<_>>();
    assert_eq!(samples(&full), [1_000, 500], "the third is removed, the second cut");
    assert_eq!(samples(&bounded), [1_000], "the first row is kept");
    assert_eq!(record_bound(&bounded)["omitted"]["bursts"]["s0"], 1, "the cut second burst is left out; the removed third is not counted");
    for name in ["tx_bursts", "tx_blocks"] {
        assert_eq!(stat(&bounded, name), stat(&full, name), "{name}");
    }
    assert_eq!(stat(&full, "tx_bursts"), 2);
}

#[test]
fn rm_42_record_rows_per_kind_is_a_checked_selector_key() {
    for bad in [Value::Scalar(Scalar::from(0)), Value::Scalar(Scalar::from(100_001)), Value::Scalar(Scalar::from("many"))] {
        let mut b = binding("ideal");
        b.selector.insert(Ident::parse("record_rows_per_kind").unwrap(), bad);
        let error = MockRadio::from_binding(&b).err().expect("refused");
        assert!(error.message.starts_with("MR-2: selector `record_rows_per_kind` must be an Int in 1..=100000"), "{}", error.message);
    }
}

#[test]
fn rm_41_tx_booked_bytes_is_a_checked_selector_key() {
    for bad in [Value::Scalar(Scalar::from(0)), Value::Scalar(Scalar::from(-1)), Value::try_from(1.5).unwrap(), Value::Scalar(Scalar::from("1")), Value::Scalar(Scalar::from(true))] {
        let mut b = binding("ideal");
        b.selector.insert(Ident::parse("tx_booked_bytes").unwrap(), bad.clone());
        let error = MockRadio::from_binding(&b).err().expect("refused");
        assert_eq!(error.message, "MR-2: selector `tx_booked_bytes` must be an Int >= 1", "{bad:?}");
    }
    for good in [1_i64, 1 << 40] {
        let mut b = binding("ideal");
        b.selector.insert(Ident::parse("tx_booked_bytes").unwrap(), Value::Scalar(Scalar::from(good)));
        assert!(MockRadio::from_binding(&b).is_ok(), "{good}");
    }
}

/// L1, L2 (RM-42, owner decision 1): `limits` is the effective values, written from construction and never rewritten by the omitted counts; `record_bound` holds the outcome only.
#[test]
fn rm_41_limits_section_is_written_with_the_defaults_and_the_effective_values() {
    for profile in ["x3xx", "ideal"] {
        let radio = MockRadio::from_binding(&binding(profile)).expect("an unset binding");
        let section = |suffix: &str| radio.instance().sections[&Namespace::parse(&format!("ezsdr.radio.mock.{suffix}")).unwrap()].clone();
        assert_eq!(section("limits"), serde_json::json!({ "record_rows_per_kind": 1000, "tx_booked_bytes": 1_073_741_824_u64 }), "{profile}: the defaults, from construction");
        assert_eq!(section("record_bound"), serde_json::json!({ "omitted": {} }));
    }
    let overrides = [("record_rows_per_kind", Value::Scalar(Scalar::from(2))), ("tx_booked_bytes", Value::Scalar(Scalar::from(4096)))];
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(1)))];
    let mut harness = Harness::new("ideal", &constraints, &overrides, &[], None);
    let want = serde_json::json!({ "record_rows_per_kind": 2, "tx_booked_bytes": 4096 });
    assert_eq!(limits(&harness), want);
    harness.arm_start(0).unwrap();
    let domain = harness.clocks.sample_clock_records().iter().rev().find(|record| record.stream() == Some(&rid("mock/tx/s0"))).unwrap().domain;
    for target in [1_000, 3_000, 5_000] {
        harness.actions.push(tx_action(domain, target, 1_000, false, LatePolicy::DropAndFlag));
    }
    harness.step(0).unwrap();
    harness.step(20_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    assert_eq!(record_bound(&harness), serde_json::json!({ "omitted": { "bursts": { "s0": 1 } } }), "the omitted rewrite moved only `record_bound`");
    assert_eq!(limits(&harness), want, "and left `limits` alone");
}

/// D4a, Mock half (RM-41): `now_k` is the first sample at or after the receipt instant. A is a 1 000-sample generated burst at sample 20 000; a probe is received around A's sample 20 500
/// (one root tick before, at, and past it), and A's played part leaves the count: 8 * (1000 - now_k + 20 000) + 1 024 bytes.
#[test]
fn rm_41_the_receipt_sample_is_rounded_up_and_a_played_part_leaves_the_count() {
    let generated = |samples: usize| GeneratedWaveform::new(vec![0u8; 8 * samples]);
    // (receipt ticks from A's sample 500, bound, probe accepted)
    let cases = [(1, 5020, true), (1, 5016, false), (0, 5025, true), (0, 5024, false), (-1, 5025, true), (-1, 5024, false), (500, 1, true)];
    for (offset, bound, accepted) in cases {
        let overrides = [("tx_booked_bytes", Value::Scalar(Scalar::from(bound)))];
        let mut harness = Harness::new("ideal", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &overrides, &[], None);
        harness.arm_start(0).unwrap();
        let record = harness.clocks.sample_clock_records().iter().rev().find(|record| record.stream() == Some(&rid("mock/tx/s0"))).unwrap().clone();
        let (origin, ratio) = (record.origin.ticks_in(record.root).unwrap(), record.root_ticks_per_tick);
        assert_eq!(ratio.den(), 1, "a whole number of root ticks a sample");
        let tick = |sample: i64| origin + sample * ratio.num() as i64;
        let burst = |target: i64, samples: usize| {
            let wave = generated(samples);
            let mut action = tx_action(record.domain, target, samples, false, LatePolicy::DropAndFlag);
            if let Action::TxBurst { waveform, .. } = &mut action {
                *waveform = wave.reference();
            }
            (action, wave)
        };
        let (a, wave) = burst(20_000, 1_000);
        harness.step(0).unwrap();
        harness.actions.push_generated(a, Some(wave));
        harness.step(0).unwrap();
        let receipt = tick(20_500) + if offset == 500 { tick(500) - origin } else { offset };
        harness.step(receipt).unwrap();
        let (probe, wave) = burst(30_000, 10);
        harness.actions.push_generated(probe, Some(wave));
        harness.step(receipt).unwrap();
        let refused: Vec<_> = rejected_rows(&harness).into_iter().filter(|(_, reason, _)| reason.starts_with("RM-41:")).collect();
        assert_eq!(refused.is_empty(), accepted, "receipt offset {offset}, bound {bound}: {refused:?}");
    }
}

/// B1 note 13 (RM-41), Mock half: the Mock decides the late policy at receipt, before the record, so a generated burst it drops late never enters the ledger. The bound is one booking's charge:
/// the dropped burst leaves the stream empty, the next is accepted, and the one after it is refused.
#[test]
fn rm_41_a_burst_the_mock_drops_late_never_enters_the_ledger() {
    let overrides = [("tx_booked_bytes", Value::Scalar(Scalar::from(8 * 2 + 1024)))];
    let mut harness = Harness::new("ideal", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &overrides, &[], None);
    harness.arm_start(0).unwrap();
    let domain = tx_domain(&harness);
    let burst = |target: i64| {
        let wave = GeneratedWaveform::new(vec![0u8; 16]);
        let mut action = tx_action(domain, target, 2, false, LatePolicy::DropAndFlag);
        if let Action::TxBurst { waveform, .. } = &mut action {
            *waveform = wave.reference();
        }
        (action, wave)
    };
    harness.step(10_000_000).unwrap();
    for target in [10, 50_000, 60_000] {
        let (action, wave) = burst(target);
        harness.actions.push_generated(action, Some(wave));
    }
    harness.step(10_000_000).unwrap();
    let reasons: Vec<String> = rejected_rows(&harness).into_iter().map(|(_, reason, _)| reason).collect();
    assert_eq!(reasons.len(), 2, "{reasons:?}");
    assert!(reasons[0].contains("the late policy dropped"), "{reasons:?}");
    assert_eq!(
        reasons[1], "RM-41: the stream already holds 1040 bytes of generated bookings not yet played (each charged its cf32 bytes plus 1 KiB); the bound is 1040",
        "the first on-time burst was accepted, the second refused"
    );
}

fn x3xx_stop_with_bursts(targets: &[i64], at_ns: i64, harness: &mut Harness, domain: ClockDomainId) {
    for target in targets {
        harness.actions.push(tx_action(domain, *target, 1_000, false, LatePolicy::DropAndFlag));
    }
    harness.actions.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    harness.step(at_ns).unwrap();
}

#[test]
fn rm_42_a_stop_s_tail_records_are_held_only_until_device_time_passes_them() {
    // MR-20, RM-42: the records a Stop emitted ahead are held for a loss (`at_risk`) until device time passes their end, however long the Run goes on with no second Stop.
    let mut harness = tx_harness("x3xx");
    harness.arm_start(T0).unwrap();
    let domain = tx_domain(&harness);
    x3xx_stop_with_bursts(&[2_004_000, 2_006_000, 2_008_000], T0, &mut harness, domain);
    assert_eq!(harness.mock.retained().at_risk, 3, "all three end after the Stop");
    harness.step(T0 + 7_000_000).unwrap();
    assert_eq!(harness.mock.retained().at_risk, 1, "device time passed the first two");
    harness.step(T0 + 50_000_000).unwrap();
    assert_eq!(harness.mock.retained().at_risk, 0, "and the third, with no second Stop");
}

#[test]
fn rm_42_a_loss_holds_nothing_it_cut_or_closed() {
    // MR-20, RM-42: a loss is terminal, so what it cuts (ending at its cut) and what it closes are not held for a further one.
    let env = [("sim.faults", serde_json::json!([device_lost_at(6_500_000)]))];
    let mut harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[], &env, None);
    harness.arm_start(T0).unwrap();
    let domain = tx_domain(&harness);
    x3xx_stop_with_bursts(&[2_004_000, 2_006_000, 2_008_000], T0, &mut harness, domain);
    assert!(harness.mock.retained().at_risk > 0, "a Stop holds its tail");
    assert_eq!(harness.step(T0 + 6_500_000).unwrap_err().kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    assert_eq!(harness.mock.retained().at_risk, 0, "the cut burst and the removed one are gone");
    // A loss that closes an open repeat holds its record no more.
    let env = [("sim.faults", serde_json::json!([device_lost_at(5_000_000)]))];
    let mut harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &[], &env, None);
    harness.arm_start(T0).unwrap();
    let domain = tx_domain(&harness);
    harness.actions.push(tx_action(domain, 2_002_000, 2_000, true, LatePolicy::DropAndFlag));
    harness.step(T0).unwrap();
    assert_eq!(harness.step(T0 + 5_000_000).unwrap_err().kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    assert_eq!(bursts(&harness).len(), 1);
    assert_eq!(harness.mock.retained().at_risk, 0);
}

#[test]
fn rm_42_a_rejected_row_is_keyed_by_its_kind_and_the_rule_its_reason_starts_with() {
    // RM-42: two bursts a Stop cancels (`tx_burst`, "MR-25: ...") share a kind; N = 1 keeps one and counts the other under `tx_burst:MR-25`.
    let mut harness = Harness::new("x3xx", &[("radio.tx.c0.stream", eq(Scalar::from(0)))], &rows_n(1), &[], None);
    harness.arm_start(T0).unwrap();
    let domain = tx_domain(&harness);
    x3xx_stop_with_bursts(&[2_100_000, 2_200_000], T0, &mut harness, domain);
    assert_eq!(rejected_rows(&harness).len(), 1);
    assert_eq!(record_bound(&harness)["omitted"], serde_json::json!({ "rejected": { "tx_burst:MR-25": 1 } }));
}

// ---------------------------------------------------------------- #145 S3: the receive line is pruned at each step's end (RM-25, MR-25)

/// What the receive lines and the snapshot map hold: `(items, plan segments, snapshots)` (`retained()`).
fn rx_held(harness: &Harness) -> (usize, usize, usize) {
    let held = harness.mock.retained();
    (held.rx_items, held.rx_plan, held.snapshots)
}

fn assert_rx_small(harness: &Harness, context: &str) {
    let (items, plan, snapshots) = rx_held(harness);
    assert!(items <= 3 && plan <= 3 && snapshots <= 3, "{context}: items {items}, plan {plan}, snapshots {snapshots}");
}

fn rx_rows(harness: &Harness) -> Vec<serde_json::Value> {
    let rows = &harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.segments").unwrap()];
    rows.as_array().unwrap().iter().filter(|row| row["direction"] == "rx" && row["stream"] == 0).cloned().collect()
}

#[test]
fn mr_25_a_restarted_receive_line_stays_small() {
    // RM-25, #145: 10 000 restarts of a linked stream (a Stop, then `start_rx`, each with an idle step after) leave the line's items, its plan and the snapshots at a constant; the
    // `segments` rows are the first N (RM-42) and the others are counted.
    let mut harness = staging_harness();
    let cycles: i64 = 10_000;
    for i in 0..cycles {
        let t = 2_000_000 + i * 4_000_000;
        harness.actions.push(rx_stop());
        harness.actions.push(start_rx("mock/rx/s0", None));
        harness.step(t).unwrap();
        harness.step(t + 1_000_000).unwrap();
        harness.step(t + 2_000_000).unwrap();
        assert_rx_small(&harness, &format!("restart {i}"));
    }
    let omitted = record_bound(&harness)["omitted"]["segments"]["rx:s0"].as_i64().unwrap_or(0);
    let kept = rx_rows(&harness).len() as i64;
    assert_eq!(kept, 1000, "the rows are the first N");
    // The last kept row is its own segment's: an omitted segment's end never reaches it (the Stop of segment 999 was pushed at its cycle's first step).
    let last = &rx_rows(&harness)[999];
    let (cut, ended) = (2_000_000 + 999 * 4_000_000, last["ended_at"]["ticks"].as_i64().expect("the last kept row has ended"));
    assert!(ended >= cut && ended - cut < 1_000_000, "row 999 ends at its own cut {cut}: {last}");
    assert_eq!(kept + omitted, cycles + 1, "every segment is a row or counted");
}

#[test]
fn mr_25_cancelled_restarts_idle_stops_and_an_unlinked_stream_keep_the_line_small() {
    // RM-25, #145: a booked start a Stop cancels before its origin (e(start) <= e(stop) < origin, on a 1 MHz lattice), a Stop of a stopped stream, a stream with no channel and a stream
    // with no link all hold a constant.
    let rate = ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap()));
    let mut harness = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0))), rate], &[], &[], Some((BackPressure::DropOldest, 256)));
    harness.arm_start(0).unwrap();
    harness.step(1_000_000).unwrap();
    harness.actions.push(rx_stop());
    harness.step(2_000_000).unwrap();
    assert_eq!(rx_rows(&harness).len(), 1);
    for i in 0..500 {
        let t = 10_000_000 + i * 10_000_000;
        harness.actions.push(start_rx("mock/rx/s0", Some(t + 100)));
        harness.step(t).unwrap();
        harness.actions.push(rx_stop());
        harness.step(t + 500).unwrap();
        harness.actions.push(rx_stop());
        harness.step(t + 5_000).unwrap();
        harness.step(t + 9_000_000).unwrap();
        assert_rx_small(&harness, &format!("cancelled restart {i}"));
    }
    assert_eq!(rx_rows(&harness).len(), 1, "no cancelled restart began a segment");
    assert!(refusals(&harness).is_empty(), "every start was booked, none refused as streaming");
    // A stream no channel is assigned to (s1: c0 and c1 are on s0) books starts and Stops too.
    let mut channelless = staging_harness();
    for i in 0..500 {
        let t = 2_000_000 + i * 4_000_000;
        channelless.actions.push(Action::Stop { target: Some(tgt("mock/rx/s1")) });
        channelless.actions.push(start_rx("mock/rx/s1", None));
        channelless.step(t).unwrap();
        channelless.step(t + 1_000_000).unwrap();
        assert_rx_small(&channelless, &format!("channel-less restart {i}"));
    }
    assert!(refusals(&channelless).is_empty(), "the channel-less stream accepted its starts");
    let mut unlinked = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], &[], None);
    unlinked.arm_start(0).unwrap();
    unlinked.step(1_000_000).unwrap();
    for i in 0..500 {
        let t = 2_000_000 + i * 4_000_000;
        unlinked.actions.push(rx_stop());
        unlinked.actions.push(start_rx("mock/rx/s0", None));
        unlinked.step(t).unwrap();
        unlinked.step(t + 1_000_000).unwrap();
        unlinked.step(t + 2_000_000).unwrap();
        assert_rx_small(&unlinked, &format!("unlinked restart {i}"));
    }
}

#[test]
fn mr_25_each_restart_applies_one_stop_and_ends_at_its_cut() {
    // RM-25, RM-42, #145: a segment the line handed back is settled once: three restarts, each with idle steps after its Stop (the first hands the segment back, the later ones are when
    // a second settle would count and end it again), count one stop each and end each row at its cut, not at its origin.
    let mut harness = staging_harness();
    let mut cuts = Vec::new();
    for i in 0..3 {
        let t = 2_000_000 + i * 10_000_000;
        harness.actions.push(rx_stop());
        harness.step(t).unwrap();
        cuts.push(t);
        for idle in 1..=3 {
            harness.step(t + idle * 1_000_000).unwrap();
        }
        harness.actions.push(start_rx("mock/rx/s0", None));
        harness.step(t + 5_000_000).unwrap();
        harness.step(t + 6_000_000).unwrap();
    }
    harness.actions.push(rx_stop());
    harness.step(40_000_000).unwrap();
    for idle in 1..=3 {
        harness.step(40_000_000 + idle * 1_000_000).unwrap();
    }
    assert_eq!(stat(&harness, "rx_stops_applied"), serde_json::json!(4), "one stop per segment");
    let rows = rx_rows(&harness);
    assert_eq!(rows.len(), 4);
    for (row, cut) in rows.iter().zip(cuts.iter().copied().chain([40_000_000])) {
        let (origin, ended) = (row["origin"]["ticks"].as_i64().unwrap(), row["ended_at"]["ticks"].as_i64().unwrap());
        assert!(ended > origin && ended >= cut && ended - cut < 1_000_000, "the row ends at the first sample at or after its cut {cut}: {row}");
    }
}

#[test]
fn mr_25_a_handed_back_segment_changes_nothing_a_later_fault_or_start_reads() {
    // RM-25, #145: after the line hands a stopped segment back, an overflow fault in a later step and the next restart's begin and Stop read what an unpruned line gave them: the
    // fault finds no running stream (recorded, no stop counted), and the restart is one more segment and one more stop.
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 9_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], &env, Some((BackPressure::DropOldest, 256)));
    harness.arm_start(0).unwrap();
    harness.step(1_000_000).unwrap();
    harness.actions.push(rx_stop());
    for t in [3_000_000, 4_000_000, 5_000_000, 6_000_000] {
        harness.step(t).unwrap();
    }
    assert_eq!(stat(&harness, "rx_stops_applied"), serde_json::json!(1));
    harness.step(10_000_000).unwrap();
    assert_eq!(stat(&harness, "rx_stops_applied"), serde_json::json!(1), "a fault is not a stop");
    let faults = harness.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()].as_array().unwrap().clone();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!((faults[0]["fault"].as_str(), faults[0]["applied"].as_bool(), faults[0]["lost"].as_u64()), (Some("rx_overflow"), Some(false), Some(0)), "no stream was running to fault: {}", faults[0]);
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(11_000_000).unwrap();
    harness.step(12_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    assert_eq!(stat(&harness, "rx_stops_applied"), serde_json::json!(2));
    let rows = rx_rows(&harness);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["ended_at"]["ticks"].as_i64().unwrap() > row["origin"]["ticks"].as_i64().unwrap()), "{rows:?}");
}

#[test]
fn mr_34_a_restart_whose_lead_spans_a_step_keeps_its_snapshot() {
    // RM-25, MR-34, #145: a restart whose start item folds in a step that ends before the segment's origin (e < u < origin) still begins with the configuration staged for it.
    let mut harness = Harness::new(
        "ideal",
        &[("radio.rx.c1.stream", eq(Scalar::from(0))), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap()))],
        &[],
        &[],
        Some((BackPressure::DropOldest, 256)),
    );
    harness.arm_start(0).unwrap();
    harness.step(1_000_000).unwrap();
    harness.actions.push(rx_stop());
    harness.actions.push(set_rx("radio.rx.c0.frequency_hz", 2.0e9));
    harness.actions.push(start_rx("mock/rx/s0", Some(10_000_100)));
    harness.step(3_000_000).unwrap();
    harness.step(10_000_500).unwrap();
    assert_eq!(rx_rows(&harness).len(), 1, "the restart has not begun: the lead spans the step");
    assert!(rx_held(&harness).2 >= 1, "its snapshot is kept for it");
    harness.step(12_002_000).unwrap();
    let rows = rx_rows(&harness);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["values"]["c0"]["frequency_hz"].as_f64(), Some(2.0e9), "{}", rows[1]);
    assert_eq!(rx_held(&harness).2, 1, "and the plan names it until a later fold");
    // The channel model's frequency is read from the same snapshot in `tune`, in the step that begins the segment, so this retention is all there is to observe; the T0 test in
    // `mock_channel.rs` pins the channel model.
}

#[test]
fn mr_27_an_abort_before_the_first_sample_has_no_row() {
    // RM-43, MR-27: `Provider::stop(Abort)` after the origin and before the first sample cuts the segment at 0: it has no `segments` row on any Provider; `rx_stops_applied` counts it once.
    // No block was published, so no clock record.
    let mut harness = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], &[], Some((BackPressure::DropOldest, 256)));
    harness.arm_start(10_000_000).unwrap();
    harness.step(10_000_001).unwrap();
    assert!(rx_rows(&harness).is_empty(), "precondition: no block was accepted, so no row yet: {:?}", rx_rows(&harness));
    assert!(harness.clocks.sample_clock_records().iter().all(|record| record.stream() != Some(&rid("mock/rx/s0"))), "precondition: no block was published");
    harness.mock.stop(StopMode::Abort).unwrap();
    assert!(rx_rows(&harness).is_empty(), "a segment cut at sample 0 has no row");
    assert_eq!(stat(&harness, "rx_stops_applied"), serde_json::json!(1));
    assert!(harness.clocks.sample_clock_records().iter().all(|record| record.stream() != Some(&rid("mock/rx/s0"))), "no clock record");
    assert_eq!(record_bound(&harness)["omitted"], serde_json::json!({}));
}

#[test]
fn mr_27_a_provider_stop_at_exactly_the_origin_has_no_row() {
    // RM-43, MR-27: `Provider::stop` at exactly the origin cuts the segment at 0: it has no row, counted once.
    let mut harness = Harness::new("ideal", &[("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], &[], Some((BackPressure::DropOldest, 256)));
    harness.arm_start(10_000_000).unwrap();
    harness.step(10_000_000).unwrap();
    assert!(rx_rows(&harness).is_empty(), "precondition: the segment began and has no row yet");
    harness.mock.stop(StopMode::Orderly).unwrap();
    assert!(rx_rows(&harness).is_empty(), "a segment cut at the origin has no row");
    assert_eq!(stat(&harness, "rx_stops_applied"), serde_json::json!(1));
}

#[test]
fn mr_29_a_restart_before_t0_has_only_the_restart_s_row() {
    // RM-43, MR-27: the zero-sample first segment cut before T0 has no row; the restart's row states its own snapshot (2 GHz).
    let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    h.arm_start(10_000_000).unwrap();
    h.actions.push(rx_stop());
    h.step(8_000_000).unwrap();
    h.actions.push(set_rx("radio.rx.c0.frequency_hz", 2.0e9));
    h.actions.push(start_rx("mock/rx/s0", Some(9_000_000)));
    h.step(8_500_000).unwrap();
    h.step(14_000_000).unwrap();
    let rows = rx_rows(&h);
    let seen: Vec<_> = rows.iter().map(|row| (row["sequence"].as_u64(), row["origin"]["ticks"].as_i64(), row["ended_at"]["ticks"].as_i64(), row["values"]["c0"]["frequency_hz"].as_f64())).collect();
    assert_eq!(seen, [(Some(1), Some(10_000_000), None, Some(2.0e9))]);
}

#[test]
fn mr_27_a_running_segment_has_its_row_from_its_first_accepted_block() {
    // RM-43, MR-27: a receive segment's row appears at its first accepted block; before it, there is no row.
    let mut harness = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 256)));
    harness.arm_start(10_000_000).unwrap();
    harness.step(11_999_000).unwrap();
    assert!(rx_rows(&harness).is_empty(), "the first block ends at 11 999 001: {:?}", rx_rows(&harness));
    harness.step(11_999_001).unwrap();
    let rows = rx_rows(&harness);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["origin"]["ticks"].as_i64(), Some(10_000_000));
    assert!(rows[0]["ended_at"].is_null(), "{}", rows[0]);
    harness.mock.stop(StopMode::Orderly).unwrap();
    let rows = rx_rows(&harness);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["ended_at"]["ticks"].as_i64(), Some(12_000_000), "{}", rows[0]);
}

#[test]
fn mr_27_a_segment_whose_blocks_were_all_refused_has_its_row_at_its_cut() {
    // RM-43, MR-27: a segment whose blocks were all refused has no row until an orderly Stop cuts it above sample 0; an abort cuts it at 0 and writes no row.
    let preconditions = |harness: &Harness| {
        assert_eq!(stat(harness, "rx_blocks"), serde_json::json!(0));
        assert!(stat(harness, "rx_link_discarded_samples").as_u64().unwrap() > 0);
        assert!(rx_rows(harness).is_empty(), "no accepted block, so no row yet: {:?}", rx_rows(harness));
    };
    let mut harness = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 0)));
    harness.arm_start(2_000_000_000).unwrap();
    harness.step(2_005_000_000).unwrap();
    preconditions(&harness);
    harness.actions.push(rx_stop());
    harness.step(2_010_000_000).unwrap();
    let rows = rx_rows(&harness);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["ended_at"]["ticks"].as_i64(), Some(2_010_000_000), "{}", rows[0]);

    let mut abort = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::Block, 0)));
    abort.arm_start(2_000_000_000).unwrap();
    abort.step(2_005_000_000).unwrap();
    preconditions(&abort);
    abort.mock.stop(StopMode::Abort).unwrap();
    assert!(rx_rows(&abort).is_empty(), "an abort at sample 0 writes no row");
    let record = abort.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the refused first block registered the receive clock");
    assert_eq!(record.ended_at, Some(record.origin), "the clock ends at the origin");
}

#[test]
fn rm_42_a_segment_with_no_sample_takes_no_row_of_the_bound() {
    // RM-42, RM-43: the zero-sample first segment takes no row slot; the restart's row is kept and nothing is omitted at N = 1.
    let mut harness = Harness::new("ideal", &[], &rows_n(1), &[], Some((BackPressure::DropOldest, 64)));
    harness.arm_start(10_000_000).unwrap();
    harness.actions.push(rx_stop());
    harness.step(8_000_000).unwrap();
    harness.actions.push(start_rx("mock/rx/s0", None));
    harness.step(8_500_000).unwrap();
    harness.step(15_000_000).unwrap();
    harness.mock.stop(StopMode::Orderly).unwrap();
    let rows = rx_rows(&harness);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0]["sequence"].as_u64().is_some(), "the kept row is the restart's: {}", rows[0]);
    assert_eq!(record_bound(&harness)["omitted"], serde_json::json!({}));
}

// ---------------------------------------------------------------- RX-1 1c: bounded receive segments on MockRadio (RM-16, RM-25, MR-29)

/// Steps the harness only at the due wakeups of its ManualTimeAuthority up to `until` (MA-30's loop), so a missing wakeup stops the run instead of being skipped over.
fn run_to_due(harness: &mut Harness, until: i64) {
    while let Some(due) = harness.auth.next_due() {
        let tick = due.ticks_in(ROOT).unwrap();
        if tick > until {
            break;
        }
        harness.step(tick).unwrap();
    }
}

/// A `start_rx` with optional `radio.rx.samples` and `at`.
fn start_rx_samples(target: &str, at: Option<i64>, samples: Option<i64>) -> Action {
    let mut params = BTreeMap::new();
    if let Some(samples) = samples {
        params.insert(key(ezsdr_radio::RX_SAMPLES), Value::from(samples));
    }
    Action::Command {
        target: tgt(target),
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params,
        at: at.map(|tick| AbsoluteDeadline::new(TimePoint::new(ROOT, tick))),
    }
}

/// The `(origin, ended_at)` root ticks of each clock registered for `stream`, in registration order.
fn rclocks(harness: &Harness, stream: &str) -> Vec<(i64, Option<i64>)> {
    harness
        .clocks
        .sample_clock_records()
        .into_iter()
        .filter(|record| record.stream() == Some(&rid(stream)))
        .map(|record| (record.origin.ticks_in(ROOT).unwrap(), record.ended_at.map(|end| end.ticks_in(ROOT).unwrap())))
        .collect()
}

fn segment_values_at(harness: &Harness, origin: i64) -> serde_json::Value {
    rx_rows(harness)
        .into_iter()
        .find(|row| row["origin"]["ticks"].as_i64() == Some(origin))
        .map(|row| row["values"].clone())
        .unwrap_or_else(|| panic!("no receive row at origin {origin}: {:?}", rx_rows(harness)))
}

#[test]
fn rx1_mr_a_bounded_start_ends_at_its_bound() {
    // MR-29, RM-16, S17: a bounded start after a Stop (n = 1, 2, 4 999) delivers exactly n samples and ends its clock and `segments` row at instant(n), at the bound's wakeup; the
    // clock is still open one tick before it, `rx_stops_applied` counts the bound once, and a later start needs no Stop.
    for (profile, t0, stop_at, origin) in [("ideal", 0i64, 10_000_000i64, 10_000_000i64), ("x3xx", 2_000_000_000i64, 2_010_000_000i64, 2_025_000_000i64)] {
        for n in [1i64, 2, 4_999] {
            let mut h = Harness::new(profile, &[], &[], &[], Some((BackPressure::DropOldest, 64)));
            h.arm_start(t0).unwrap();
            run_to_due(&mut h, stop_at);
            h.actions.push(rx_stop());
            h.actions.push(start_rx_samples("mock/rx/s0", None, Some(n)));
            h.step(stop_at).unwrap();
            let refused = refusals(&h);
            assert!(refused.is_empty(), "{profile} n={n}: {refused:?}");
            assert_eq!(stat(&h, "rx_stops_applied"), serde_json::json!(1), "{profile} n={n}: the Stop's cut");
            let _ = received(&h);
            let bound = origin + n * 1_000;
            run_to_due(&mut h, bound - 1);
            let record = h
                .clocks
                .sample_clock_records()
                .into_iter()
                .find(|record| record.stream() == Some(&rid("mock/rx/s0")) && record.origin.ticks_in(ROOT).unwrap() == origin)
                .unwrap_or_else(|| panic!("{profile} n={n}: no clock at {origin}: {:?}", rclocks(&h, "mock/rx/s0")));
            assert_eq!(record.ended_at, None, "{profile} n={n}: the clock is open at instant(n)-1");
            run_to_due(&mut h, bound);
            assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(stop_at)), (origin, Some(bound))], "{profile} n={n}");
            let rows = rx_rows(&h);
            assert_eq!(rows.len(), 2, "{profile} n={n}: {rows:?}");
            assert_eq!((rows[1]["origin"]["ticks"].as_i64(), rows[1]["ended_at"]["ticks"].as_i64()), (Some(origin), Some(bound)), "{profile} n={n}: {rows:?}");
            let blocks = received(&h);
            assert_eq!(blocks.iter().map(|header| i64::from(header.len)).sum::<i64>(), n, "{profile} n={n}: the bound's samples");
            assert_eq!(
                blocks.last().map(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() + i64::from(header.len)),
                Some(n),
                "{profile} n={n}: the last block ends at n"
            );
            assert_eq!(stat(&h, "rx_stops_applied"), serde_json::json!(2), "{profile} n={n}: one stop for the bound");
            let receipt = bound + 6_000_000;
            let next_origin = if profile == "ideal" { receipt } else { receipt + 10_000_000 };
            h.actions.push(start_rx_samples("mock/rx/s0", None, None));
            h.step(receipt).unwrap();
            run_to_due(&mut h, next_origin + 2_000_000);
            assert!(refusals(&h).is_empty(), "{profile} n={n}: a start after the bound is accepted without a Stop");
            assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(stop_at)), (origin, Some(bound)), (next_origin, None)], "{profile} n={n}: the successor");
        }
    }
}

#[test]
fn rx1_mr_a_start_during_a_bounded_segment_queues_behind_it() {
    // MR-29, RM-21, RM-25, S5, S5b, S5b', S5c, M1, M3: a bounded segment does not make the stream streaming: a start during it is queued at its bound as floor, its origin follows RM-25, and
    // a Stop before the bound moves the origin toward the fixed floor; the successor's snapshot is the cold value set during the bounded segment.
    for (profile, t0) in [("ideal", 0i64), ("x3xx", 2_000_000_000i64)] {
        let x3xx = profile == "x3xx";
        let stop = t0 + 10_000_000;
        let a_origin = if x3xx { t0 + 25_000_000 } else { t0 + 10_000_000 };
        let a_end = a_origin + 100_000_000;
        // S5: Stop 10 ms, A (n = 100 000), B at 30 ms with at 40 ms -> B's e is A's bound, B's origin 140 ms (x3xx) / 110 ms (ideal).
        {
            let mut h = Harness::new(profile, &[], &[], &[], Some((BackPressure::DropOldest, 4096)));
            h.arm_start(t0).unwrap();
            run_to_due(&mut h, stop);
            h.actions.push(rx_stop());
            h.actions.push(start_rx_samples("mock/rx/s0", None, Some(100_000)));
            h.step(stop).unwrap();
            run_to_due(&mut h, t0 + 20_000_000);
            h.actions.push(start_rx_samples("mock/rx/s0", Some(t0 + 40_000_000), None));
            h.step(t0 + 30_000_000).unwrap();
            let b_origin = if x3xx { t0 + 140_000_000 } else { a_end };
            run_to_due(&mut h, b_origin + 2_000_000);
            assert!(refusals(&h).is_empty(), "{profile} S5");
            assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(stop)), (a_origin, Some(a_end)), (b_origin, None)], "{profile} S5");
        }
        // S5b' with a Stop at 50 ms: A is cut at 50 ms and loses its bound; B's fixed e is A's old bound, its origin recomputed (125 ms x3xx, 110 ms ideal).
        {
            let mut h = Harness::new(profile, &[], &[], &[], Some((BackPressure::DropOldest, 4096)));
            h.arm_start(t0).unwrap();
            run_to_due(&mut h, stop);
            h.actions.push(rx_stop());
            h.actions.push(start_rx_samples("mock/rx/s0", None, Some(100_000)));
            h.step(stop).unwrap();
            run_to_due(&mut h, t0 + 20_000_000);
            h.actions.push(start_rx_samples("mock/rx/s0", Some(t0 + 40_000_000), None));
            h.step(t0 + 30_000_000).unwrap();
            run_to_due(&mut h, t0 + 50_000_000);
            h.actions.push(rx_stop());
            h.step(t0 + 50_000_000).unwrap();
            let (b_origin, clocks) = if x3xx {
                (t0 + 125_000_000, vec![(t0, Some(stop)), (a_origin, Some(t0 + 50_000_000)), (t0 + 125_000_000, None)])
            } else {
                (a_end, vec![(t0, Some(stop)), (a_origin, Some(t0 + 50_000_000)), (a_end, None)])
            };
            run_to_due(&mut h, b_origin + 2_000_000);
            assert!(refusals(&h).is_empty(), "{profile} S5b' 50 ms");
            assert_eq!(rclocks(&h, "mock/rx/s0"), clocks, "{profile} S5b' 50 ms");
        }
        // S5b' with a Stop at 115 ms: x3xx cuts A at 115 ms and B starts at 130 ms; ideal has A ended at 110 ms and cuts B at 115 ms, its origin still 110 ms.
        {
            let mut h = Harness::new(profile, &[], &[], &[], Some((BackPressure::DropOldest, 4096)));
            h.arm_start(t0).unwrap();
            run_to_due(&mut h, stop);
            h.actions.push(rx_stop());
            h.actions.push(start_rx_samples("mock/rx/s0", None, Some(100_000)));
            h.step(stop).unwrap();
            run_to_due(&mut h, t0 + 20_000_000);
            h.actions.push(start_rx_samples("mock/rx/s0", Some(t0 + 40_000_000), None));
            h.step(t0 + 30_000_000).unwrap();
            run_to_due(&mut h, t0 + 115_000_000);
            h.actions.push(rx_stop());
            h.step(t0 + 115_000_000).unwrap();
            let (b_origin, clocks) = if x3xx {
                (t0 + 130_000_000, vec![(t0, Some(stop)), (a_origin, Some(t0 + 115_000_000)), (t0 + 130_000_000, None)])
            } else {
                (a_end, vec![(t0, Some(stop)), (a_origin, Some(a_end)), (a_end, Some(t0 + 115_000_000))])
            };
            run_to_due(&mut h, b_origin + 2_000_000);
            assert!(refusals(&h).is_empty(), "{profile} S5b' 115 ms");
            assert_eq!(rclocks(&h, "mock/rx/s0"), clocks, "{profile} S5b' 115 ms");
        }
        // S5b (Astra F2): A (n = 1 000 000), Stop at 200 ms clears the bound and cuts A; B booked at 300 ms starts at 310 ms (x3xx) / 300 ms (ideal); A's old bound cuts nothing; a
        // Stop at 1 200 ms cuts B.
        {
            let mut h = Harness::new(profile, &[], &[], &[], Some((BackPressure::DropOldest, 4096)));
            h.arm_start(t0).unwrap();
            run_to_due(&mut h, stop);
            h.actions.push(rx_stop());
            h.actions.push(start_rx_samples("mock/rx/s0", None, Some(1_000_000)));
            h.step(stop).unwrap();
            run_to_due(&mut h, t0 + 200_000_000);
            h.actions.push(rx_stop());
            h.step(t0 + 200_000_000).unwrap();
            run_to_due(&mut h, t0 + 300_000_000);
            h.actions.push(start_rx_samples("mock/rx/s0", None, None));
            h.step(t0 + 300_000_000).unwrap();
            let b_origin = if x3xx { t0 + 310_000_000 } else { t0 + 300_000_000 };
            run_to_due(&mut h, t0 + 1_050_000_000);
            assert!(refusals(&h).is_empty(), "{profile} S5b");
            assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(stop)), (a_origin, Some(t0 + 200_000_000)), (b_origin, None)], "{profile} S5b: A's old bound cut nothing");
            run_to_due(&mut h, t0 + 1_200_000_000);
            h.actions.push(rx_stop());
            h.step(t0 + 1_200_000_000).unwrap();
            assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(stop)), (a_origin, Some(t0 + 200_000_000)), (b_origin, Some(t0 + 1_200_000_000))], "{profile} S5b: the 1 200 ms Stop cuts B");
        }
        // S5c: a cold value during A is staged; A's row and blocks keep the old value, and B's snapshot takes the new value.
        {
            let mut h = Harness::new(profile, &[], &[], &[], Some((BackPressure::DropOldest, 4096)));
            h.arm_start(t0).unwrap();
            run_to_due(&mut h, stop);
            h.actions.push(rx_stop());
            h.actions.push(start_rx_samples("mock/rx/s0", None, Some(100_000)));
            h.step(stop).unwrap();
            run_to_due(&mut h, t0 + 40_000_000);
            let a_values = segment_values_at(&h, a_origin);
            let initial = a_values["c0"]["frequency_hz"].as_f64().unwrap();
            h.actions.push(set_rx("radio.rx.c0.frequency_hz", 2.0e9));
            h.step(t0 + 40_000_000).unwrap();
            assert!(refusals(&h).is_empty(), "{profile} S5c: a cold value during a bounded segment is staged");
            assert_eq!(segment_values_at(&h, a_origin), a_values, "{profile} S5c: A's row keeps its values");
            h.actions.push(start_rx_samples("mock/rx/s0", None, None));
            h.step(t0 + 45_000_000).unwrap();
            assert!(refusals(&h).is_empty(), "{profile} S5c: B is accepted behind A");
            let b_origin = if x3xx { t0 + 140_000_000 } else { a_end };
            run_to_due(&mut h, b_origin + 2_000_000);
            let a_values_after = segment_values_at(&h, a_origin);
            assert_eq!(a_values_after, a_values, "{profile} S5c: A's row is unchanged after B begins");
            assert_ne!(initial, 2.0e9);
            assert_eq!(segment_values_at(&h, b_origin)["c0"]["frequency_hz"].as_f64(), Some(2.0e9), "{profile} S5c: B's snapshot holds the new value");
            let records = h.clocks.sample_clock_records();
            let a_domain = records.iter().find(|record| record.stream() == Some(&rid("mock/rx/s0")) && record.origin.ticks_in(ROOT).unwrap() == a_origin).unwrap().domain;
            let b_domain = records.iter().find(|record| record.stream() == Some(&rid("mock/rx/s0")) && record.origin.ticks_in(ROOT).unwrap() == b_origin).unwrap().domain;
            let blocks = received(&h);
            let a_blocks: Vec<_> = blocks.iter().filter(|header| header.first_sample_time.domain() == a_domain).collect();
            assert_eq!(a_blocks.iter().map(|header| i64::from(header.len)).sum::<i64>(), 100_000, "{profile} S5c: A delivered its whole bounded segment");
            assert!(a_blocks.iter().all(|header| header.flags == BlockFlags::NONE && header.lost.is_none()), "{profile} S5c");
            let b_first = blocks.iter().find(|header| header.first_sample_time.domain() == b_domain).expect("B published its first block");
            assert_eq!((b_first.first_sample_time.ticks_in(b_domain).unwrap(), b_first.flags), (0, BlockFlags::NONE), "{profile} S5c");
        }
        // M1: an unbounded start after a bounded segment is accepted, its e floored at A's bound; the line then streams, so the next start is refused until a Stop.
        {
            let mut h = Harness::new(profile, &[], &[], &[], Some((BackPressure::DropOldest, 4096)));
            h.arm_start(t0).unwrap();
            run_to_due(&mut h, stop);
            h.actions.push(rx_stop());
            h.actions.push(start_rx_samples("mock/rx/s0", None, Some(100_000)));
            h.step(stop).unwrap();
            run_to_due(&mut h, t0 + 30_000_000);
            h.actions.push(start_rx_samples("mock/rx/s0", None, None));
            h.step(t0 + 30_000_000).unwrap();
            assert!(refusals(&h).is_empty(), "{profile} M1: C is accepted");
            let c_origin = if x3xx { t0 + 140_000_000 } else { a_end };
            run_to_due(&mut h, t0 + 35_000_000);
            h.step(t0 + 35_000_000).unwrap();
            let before = (rclocks(&h, "mock/rx/s0"), rx_held(&h));
            h.actions.push(start_rx_samples("mock/rx/s0", None, None));
            h.step(t0 + 35_000_000).unwrap();
            let refused = refusals(&h);
            assert_eq!(refused.len(), 1, "{profile} M1: a start behind the unbounded C is refused: {refused:?}");
            assert_eq!(refused[0].payload["action"], 4);
            assert_eq!(refused[0].payload["kind"], "command");
            let reason = refused[0].payload["reason"].as_str().unwrap();
            assert!(reason.starts_with("MR-29: RM-21:") && reason.contains("without radio.rx.samples"), "{profile} M1: {reason}");
            assert_eq!((rclocks(&h, "mock/rx/s0"), rx_held(&h)), before, "{profile} M1: the refusal leaves the line and clocks unchanged");
            run_to_due(&mut h, t0 + 150_000_000);
            assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(stop)), (a_origin, Some(a_end)), (c_origin, None)], "{profile} M1: C begins at its floored e");
            h.actions.push(rx_stop());
            h.step(t0 + 150_000_000).unwrap();
            assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(stop)), (a_origin, Some(a_end)), (c_origin, Some(t0 + 150_000_000))], "{profile} M1: the Stop cuts C");
            h.actions.push(start_rx_samples("mock/rx/s0", None, None));
            h.step(t0 + 160_000_000).unwrap();
            let d_origin = if x3xx { t0 + 170_000_000 } else { t0 + 160_000_000 };
            run_to_due(&mut h, d_origin + 2_000_000);
            assert_eq!(rejected_rows(&h).len(), 1, "{profile} M1: only the streaming start was refused");
            assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(stop)), (a_origin, Some(a_end)), (c_origin, Some(t0 + 150_000_000)), (d_origin, None)], "{profile} M1: D is accepted after the Stop");
        }
        // M3: while A runs, bounded B and bounded C are queued in turn; C's e is B's bound's instant and C begins after B.
        {
            let mut h = Harness::new(profile, &[], &[], &[], Some((BackPressure::DropOldest, 4096)));
            h.arm_start(t0).unwrap();
            run_to_due(&mut h, stop);
            h.actions.push(rx_stop());
            h.actions.push(start_rx_samples("mock/rx/s0", None, Some(100_000)));
            h.step(stop).unwrap();
            run_to_due(&mut h, t0 + 20_000_000);
            h.actions.push(start_rx_samples("mock/rx/s0", None, Some(2_000)));
            h.step(t0 + 20_000_000).unwrap();
            run_to_due(&mut h, t0 + 21_000_000);
            h.actions.push(start_rx_samples("mock/rx/s0", None, Some(3_000)));
            h.step(t0 + 21_000_000).unwrap();
            assert!(refusals(&h).is_empty(), "{profile} M3");
            let (b_origin, b_bound, c_origin, c_bound) =
                if x3xx { (t0 + 140_000_000, t0 + 142_000_000, t0 + 157_000_000, t0 + 160_000_000) } else { (a_end, a_end + 2_000_000, a_end + 2_000_000, a_end + 5_000_000) };
            run_to_due(&mut h, c_bound);
            assert_eq!(
                rclocks(&h, "mock/rx/s0"),
                [(t0, Some(stop)), (a_origin, Some(a_end)), (b_origin, Some(b_bound)), (c_origin, Some(c_bound))],
                "{profile} M3: B and C queue behind A and each other"
            );
        }
    }
}

#[test]
fn rx1_mr_start_rx_params_are_refused_by_rm_12() {
    // MR-29, RM-12, RM-21, RM-25: `start_rx` parses its params before `at` and the stream's state; a bad value, an unknown key (before the value), a bad `at` with a bad value and a
    // bound the line cannot represent are refused naming the Action, leaving the line, its clocks, its rows and its snapshots unchanged.
    let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 256)));
    h.arm_start(0).unwrap();
    run_to_due(&mut h, 2_000_000);
    h.step(2_000_000).unwrap();
    let before = (rclocks(&h, "mock/rx/s0"), rx_held(&h), rx_rows(&h));
    let samples = |value: Value| BTreeMap::from([(key(ezsdr_radio::RX_SAMPLES), value)]);
    let command = |params: BTreeMap<Key, Value>, at: Option<AbsoluteDeadline>| Action::Command {
        target: tgt("mock/rx/s0"),
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params,
        at,
    };
    let radio_now = key("radio.now");
    let bad_at = Some(AbsoluteDeadline::new(TimePoint::new(ClockDomainId::local(12_345), 0)));
    h.actions.push(command(samples(Value::from(0)), None));
    h.actions.push(command(samples(Value::from(true)), None));
    h.actions.push(command(BTreeMap::from([(radio_now.clone(), Value::from(1))]), None));
    h.actions.push(command(BTreeMap::from([(radio_now.clone(), Value::from(1)), (key(ezsdr_radio::RX_SAMPLES), Value::from(0))]), None));
    h.actions.push(command(samples(Value::from(0)), bad_at));
    h.actions.push(command(samples(Value::from(100_000)), None));
    h.step(2_000_000).unwrap();
    let refused = refusals(&h);
    assert_eq!(refused.len(), 6, "{refused:?}");
    let told: Vec<_> =
        refused.iter().map(|event| (event.payload["action"].as_u64().unwrap(), event.payload["kind"].as_str().unwrap().to_owned(), event.payload["reason"].as_str().unwrap().to_owned())).collect();
    let val = "MR-29: RM-12: start_rx radio.rx.samples must be an Int of at least 1".to_owned();
    let keyed = "MR-29: RM-12: start_rx takes no param radio.now".to_owned();
    assert_eq!(
        &told[..5],
        &[
            (1, "command".to_owned(), val.clone()),
            (2, "command".to_owned(), val.clone()),
            (3, "command".to_owned(), keyed.clone()),
            (4, "command".to_owned(), keyed.clone()),
            (5, "command".to_owned(), val.clone())
        ],
        "{told:?}"
    );
    assert_eq!((told[5].0, told[5].1.as_str()), (6, "command"), "{told:?}");
    assert!(told[5].2.starts_with("MR-29: RM-21:") && told[5].2.contains("without radio.rx.samples"), "{told:?}");
    assert_eq!(rejected_rows(&h).len(), 6, "{:?}", rejected_rows(&h));
    assert_eq!((rclocks(&h, "mock/rx/s0"), rx_held(&h), rx_rows(&h)), before, "the refusals leave the line, clocks, rows and snapshots unchanged");
    // X1: on a stopped stream, a bound the line cannot represent is RM-25's refusal, with no snapshot and the line unchanged.
    h.actions.push(rx_stop());
    h.step(3_000_000).unwrap();
    let stopped = (rclocks(&h, "mock/rx/s0"), rx_held(&h), rx_rows(&h));
    h.actions.push(command(samples(Value::from(i64::MAX)), None));
    h.step(3_000_000).unwrap();
    let refused = refusals(&h);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!((refused[0].payload["action"].as_u64(), refused[0].payload["kind"].as_str()), (Some(8), Some("command")), "{refused:?}");
    assert!(refused[0].payload["reason"].as_str().unwrap().starts_with("RM-25: "), "{:?}", refused[0].payload);
    assert_eq!(rejected_rows(&h).len(), 7);
    assert_eq!(rejected_rows(&h)[6].0, "command");
    assert!(rejected_rows(&h)[6].1.starts_with("RM-25: "), "{:?}", rejected_rows(&h));
    assert_eq!((rclocks(&h, "mock/rx/s0"), rx_held(&h), rx_rows(&h)), stopped, "X1 leaves the line, clocks, rows and snapshots unchanged");
    assert_eq!(h.mock.retained().snapshots, 0, "a refused start keeps no snapshot");
}

#[test]
fn rx1_mr_a_fault_inside_a_bounded_segment() {
    let gap = gap_samples();
    // G1 (RM-17, MR-21): an overrun at 1 ms of A (n = 50 000) skips past the bound (next > cut); the segment still ends at the bound, its clock there, and the tail reports n - k_f.
    {
        let env = [("sim.faults", serde_json::json!([{ "at_ns": 26_000_000, "fault": "rx_overflow", "target": "radio" }]))];
        let mut h = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
        let t0 = 2_000_000_000i64;
        h.arm_start(t0).unwrap();
        run_to_due(&mut h, t0 + 10_000_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(50_000)));
        h.step(t0 + 10_000_000).unwrap();
        let _ = received(&h);
        let origin = t0 + 25_000_000;
        let bound = origin + 50_000_000;
        run_to_due(&mut h, t0 + 200_000_000);
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(t0 + 10_000_000)), (origin, Some(bound))], "G1: the clock ends at the bound");
        let rows = rx_rows(&h);
        assert_eq!(rows.last().map(|row| row["ended_at"]["ticks"].as_i64()), Some(Some(bound)), "{rows:?}");
        assert_eq!(fault_rows(&h, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "G1: the fault injected its gap");
        let record = h.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0")) && record.origin.ticks_in(ROOT).unwrap() == origin).unwrap();
        assert_eq!(rx_tails(&h), [(TimePoint::new(record.domain, 1_000), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 49_000 })], "G1: tail lost = n - k_f");
        let blocks = received(&h);
        assert_eq!(blocks.iter().map(|header| i64::from(header.len)).sum::<i64>(), 1_000, "G1: no block after the bound");
        assert!(blocks.iter().all(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() + i64::from(header.len) <= 50_000), "{blocks:?}");
    }
    // G2 (RM-20, MR-20; single stream): a fault at exactly the bound's instant finds no running segment: one row, applied false, lost 0, no RX_OVERFLOW, and the bound still ends the clock.
    {
        let env = [("sim.faults", serde_json::json!([{ "at_ns": 25_002_000, "fault": "rx_overflow", "target": "radio" }]))];
        let mut h = Harness::new("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
        let t0 = 2_000_000_000i64;
        h.arm_start(t0).unwrap();
        run_to_due(&mut h, t0 + 10_000_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(2)));
        h.step(t0 + 10_000_000).unwrap();
        let _ = received(&h);
        let origin = t0 + 25_000_000;
        let bound = origin + 2_000;
        run_to_due(&mut h, bound + 1_000_000);
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(t0 + 10_000_000)), (origin, Some(bound))], "G2: the bound comes first");
        let faults = &h.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
        assert_eq!(faults.as_array().unwrap().len(), 1, "{faults}");
        assert_eq!(fault_rows(&h, "rx_overflow"), [(serde_json::json!(false), serde_json::json!(0))], "G2: the fault row is one, applied false, lost 0");
        assert!(!drain_ring(&h).iter().any(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW), "G2: no RX_OVERFLOW");
    }
    // G2 (s1 running): a layout where stream 0's bounded segment ends at the bound and stream 1 runs: the fault at that instant cuts s1.
    {
        let env = [("sim.faults", serde_json::json!([{ "at_ns": 25_002_000, "fault": "rx_overflow", "target": "radio" }]))];
        let mut h = Harness::new_with_options(
            "x3xx",
            &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(1)))],
            &[],
            &env,
            Some((BackPressure::DropOldest, 64)),
            ExecutionClass::Simulation,
            Rational::new(1_000_000_000, 1).unwrap(),
            1,
            "rx1",
        )
        .unwrap();
        let t0 = 2_000_000_000i64;
        h.arm_start(t0).unwrap();
        run_to_due(&mut h, t0 + 10_000_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(2)));
        h.step(t0 + 10_000_000).unwrap();
        let origin = t0 + 25_000_000;
        let bound = origin + 2_000;
        run_to_due(&mut h, bound + 200_000_000);
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(t0 + 10_000_000)), (origin, Some(bound))], "G2 s1: stream 0 ends at its bound");
        let overflows: Vec<Event> = drain_ring(&h).into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
        assert_eq!(overflows.len(), 1, "G2 s1: one RX_OVERFLOW: {overflows:?}");
        assert_eq!(overflows[0].source, ezsdr_kernel::event::EventSource::Node { node: rid("mock/rx/s1") }, "G2 s1: from stream 1");
        let payload = RxOverflowPayload::from_payload(&overflows[0].payload).unwrap();
        assert_eq!((payload.cause, payload.lost), (RxOverflowCause::Overrun, u64::try_from(gap).unwrap()), "{payload:?}");
        assert_eq!(fault_rows(&h, "rx_overflow"), [(serde_json::json!(true), serde_json::json!(gap))], "G2 s1: the fault cuts stream 1");
        assert_eq!(rclocks(&h, "mock/rx/s1").len(), 1, "G2 s1: stream 1 is still running");
        assert_eq!(rclocks(&h, "mock/rx/s1")[0].1, None, "G2 s1: its clock is open");
    }
    // G3 (RM-38, MR-19): the last block before the bound is discarded by a Full link; there is one LINK_BACKPRESSURE, no RX_OVERFLOW, no block after the bound, the clock ends at the
    // bound, and the next segment's first block carries no gap.
    {
        let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::Block, 1)));
        h.arm_start(0).unwrap();
        run_to_due(&mut h, 1_000_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(4_000)));
        h.step(1_000_000).unwrap();
        let _ = received(&h);
        let origin = 1_000_000i64;
        let bound = origin + 4_000_000;
        run_to_due(&mut h, 3_000_000);
        h.actions.push(start_rx_samples("mock/rx/s0", None, None));
        h.step(3_500_000).unwrap();
        run_to_due(&mut h, 5_500_000);
        assert_eq!(stat(&h, "rx_link_discarded_samples"), serde_json::json!(2_000), "G3: the discarded last block");
        let events = drain_ring(&h);
        assert!(overflows(&events).is_empty(), "G3: no RX_OVERFLOW for a discard");
        let record = h.clocks.sample_clock_records().into_iter().find(|record| record.stream() == Some(&rid("mock/rx/s0")) && record.origin.ticks_in(ROOT).unwrap() == origin).unwrap();
        assert_one_backpressure(&events, "mock/rx/s0", TimePoint::new(record.domain, 2_000));
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(0, Some(1_000_000)), (origin, Some(bound))], "G3: the bound ends A's clock");
        let a_blocks = received(&h);
        assert_eq!(
            a_blocks.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(),
            [(0, 2_000)],
            "G3: no block after the discarded one"
        );
        run_to_due(&mut h, 7_500_000);
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(0, Some(1_000_000)), (origin, Some(bound)), (bound, None)], "G3: B begins at A's bound");
        let b_blocks = received(&h);
        assert_eq!(b_blocks.len(), 1, "{b_blocks:?}");
        assert_eq!(
            (b_blocks[0].first_sample_time.ticks_in(b_blocks[0].first_sample_time.domain()).unwrap(), b_blocks[0].flags, b_blocks[0].lost),
            (0, BlockFlags::NONE, None),
            "G3: B's first block carries no gap from A's discard"
        );
    }
}

#[test]
fn rx1_mr_the_run_ends_inside_a_bounded_segment() {
    // RM-16, RM-25, RM-43, E1-E4: an orderly end cuts at its instant and an abort at the first undelivered sample (both before the bound); an abort after the bound leaves the clock
    // at instant(n) and adds no stop; a reserved-only B aborted before its origin has no clock and no row.
    // E1: an orderly end inside A cuts at the first sample at or after the end's instant (2 500), not at the bound (5 000).
    {
        let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
        h.arm_start(0).unwrap();
        run_to_due(&mut h, 1_000_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(5_000)));
        h.step(1_000_000).unwrap();
        let _ = received(&h);
        run_to_due(&mut h, 3_500_000);
        h.auth.advance_to(TimePoint::new(ROOT, 3_500_000)).unwrap();
        h.mock.stop(StopMode::Orderly).unwrap();
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(0, Some(1_000_000)), (1_000_000, Some(3_500_000))], "E1: the end's cut");
        let rows = rx_rows(&h);
        assert_eq!(rows.last().map(|row| row["ended_at"]["ticks"].as_i64()), Some(Some(3_500_000)), "E1: {rows:?}");
        assert_eq!(received(&h).iter().map(|header| i64::from(header.len)).sum::<i64>(), 2_500, "E1: 2 500 samples before the end");
    }
    // E2: an abort inside A cuts at the first sample not yet delivered (2 000; clock at 3 ms), not at the bound.
    {
        let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
        h.arm_start(0).unwrap();
        run_to_due(&mut h, 1_000_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(5_000)));
        h.step(1_000_000).unwrap();
        let _ = received(&h);
        run_to_due(&mut h, 3_500_000);
        h.auth.advance_to(TimePoint::new(ROOT, 3_500_000)).unwrap();
        h.mock.stop(StopMode::Abort).unwrap();
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(0, Some(1_000_000)), (1_000_000, Some(3_000_000))], "E2: the abort's cut");
        assert_eq!(received(&h).iter().map(|header| i64::from(header.len)).sum::<i64>(), 2_000, "E2: the delivered prefix only");
    }
    // E3: an abort after the bound's instant finds the segment already settled at the bound: the clock stays instant(n), and the abort adds no rx_stops_applied.
    {
        let mut h = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
        let t0 = 2_000_000_000i64;
        h.arm_start(t0).unwrap();
        run_to_due(&mut h, t0 + 10_000_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(100_000)));
        h.step(t0 + 10_000_000).unwrap();
        let origin = t0 + 25_000_000;
        let bound = origin + 100_000_000;
        run_to_due(&mut h, bound);
        assert_eq!(stat(&h, "rx_stops_applied"), serde_json::json!(2), "E3: the Stop's and the bound's");
        h.auth.advance_to(TimePoint::new(ROOT, bound + 5_000_000)).unwrap();
        h.mock.stop(StopMode::Abort).unwrap();
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(t0 + 10_000_000)), (origin, Some(bound))], "E3: the bound's clock");
        assert_eq!(stat(&h, "rx_stops_applied"), serde_json::json!(2), "E3: the abort adds no stop");
        let rows = rx_rows(&h);
        assert_eq!(rows.last().map(|row| row["ended_at"]["ticks"].as_i64()), Some(Some(bound)), "E3: {rows:?}");
    }
    // E4: B is booked behind A's bound and aborted after the bound, before B's origin (140 ms): B has no clock and no row.
    {
        let mut h = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
        let t0 = 2_000_000_000i64;
        h.arm_start(t0).unwrap();
        run_to_due(&mut h, t0 + 10_000_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(100_000)));
        h.step(t0 + 10_000_000).unwrap();
        run_to_due(&mut h, t0 + 30_000_000);
        h.actions.push(start_rx_samples("mock/rx/s0", None, None));
        h.step(t0 + 30_000_000).unwrap();
        let origin = t0 + 25_000_000;
        let bound = origin + 100_000_000;
        run_to_due(&mut h, bound);
        h.auth.advance_to(TimePoint::new(ROOT, bound + 5_000_000)).unwrap();
        h.mock.stop(StopMode::Abort).unwrap();
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(t0 + 10_000_000)), (origin, Some(bound))], "E4: B has no clock");
        let rows = rx_rows(&h);
        assert_eq!(rows.iter().map(|row| row["origin"]["ticks"].as_i64().unwrap()).collect::<Vec<_>>(), [t0, origin], "E4: B has no row: {rows:?}");
        assert_eq!(rx_held(&h).1, 0, "E4: B is not in the plan");
    }
    // E4 (bounded B): the same with B's bound (2 000) below A's undelivered index (100 000): A's index must not become B's cut.
    {
        let mut h = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
        let t0 = 2_000_000_000i64;
        h.arm_start(t0).unwrap();
        run_to_due(&mut h, t0 + 10_000_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(100_000)));
        h.step(t0 + 10_000_000).unwrap();
        run_to_due(&mut h, t0 + 30_000_000);
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(2_000)));
        h.step(t0 + 30_000_000).unwrap();
        let bound = t0 + 25_000_000 + 100_000_000;
        run_to_due(&mut h, bound);
        h.auth.advance_to(TimePoint::new(ROOT, bound + 5_000_000)).unwrap();
        h.mock.stop(StopMode::Abort).unwrap();
        assert_eq!(rx_held(&h).1, 0, "E4 bounded: B is not in the plan");
        assert_eq!(rx_rows(&h).len(), 2, "E4 bounded: B has no row");
    }
    // E4 (unbounded x3xx): a Stop, a start whose origin is past the Stop's cut, and an abort before that origin: the start never began, so the plan keeps nothing of it.
    {
        let mut h = Harness::new("x3xx", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
        let t0 = 2_000_000_000i64;
        h.arm_start(t0).unwrap();
        run_to_due(&mut h, t0 + 10_000_000);
        h.actions.push(rx_stop());
        h.step(t0 + 10_000_000).unwrap();
        h.actions.push(start_rx_samples("mock/rx/s0", None, None));
        h.step(t0 + 12_000_000).unwrap();
        h.auth.advance_to(TimePoint::new(ROOT, t0 + 15_000_000)).unwrap();
        h.mock.stop(StopMode::Abort).unwrap();
        assert_eq!(rx_held(&h).1, 0, "E4 unbounded: the unstarted start is not in the plan");
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(t0, Some(t0 + 10_000_000))], "E4 unbounded: no clock for the unstarted start");
    }
    // E5 (RM-16, MR-25): at one root tick per sample the last block is due at the bound's own instant, and `stop` delivers what is due by its instant before it stops (`advance(now)`): an abort there
    // finds the segment settled at the bound with every sample delivered, so the clock and the row end at the bound as after E3, never before samples the Mock published.
    {
        let mut h = Harness::new_with_options("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)), ExecutionClass::Simulation, Rational::new(1_000_000, 1).unwrap(), 0, "rx0").unwrap();
        h.arm_start(0).unwrap();
        run_to_due(&mut h, 1_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(5_000)));
        h.step(1_000).unwrap();
        let _ = received(&h);
        run_to_due(&mut h, 5_999);
        assert_eq!(received(&h).iter().map(|header| i64::from(header.len)).sum::<i64>(), 4_000, "E5: the last block is due at the bound's instant");
        h.auth.advance_to(TimePoint::new(ROOT, 6_000)).unwrap();
        h.mock.stop(StopMode::Abort).unwrap();
        assert_eq!(received(&h).iter().map(|header| i64::from(header.len)).sum::<i64>(), 1_000, "E5: what is due at the abort's instant is delivered first");
        assert_eq!(rclocks(&h, "mock/rx/s0")[1], (1_000, Some(6_000)), "E5: the clock ends at the bound with every sample delivered");
        let rows = rx_rows(&h);
        assert_eq!(rows.last().map(|row| row["ended_at"]["ticks"].as_i64()), Some(Some(6_000)), "E5: {rows:?}");
    }
}

#[test]
fn rx1_mr_two_streams_and_two_channels() {
    // RM-16, RM-29, C2: a bounded two-channel stream ends both channels at sample n. C3: stream 0's bound does not cut stream 1's clock; a device Stop cuts both streams.
    // C2: channels c0 and c1 in stream 0, bounded at 4 999.
    {
        let mut h = Harness::new("ideal", &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0)))], &[], &[], Some((BackPressure::DropOldest, 256)));
        h.arm_start(0).unwrap();
        run_to_due(&mut h, 1_000_000);
        h.actions.push(rx_stop());
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(4_999)));
        h.step(1_000_000).unwrap();
        let _ = received(&h);
        let origin = 1_000_000i64;
        let bound = origin + 4_999_000;
        run_to_due(&mut h, bound + 1_000_000);
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(0, Some(1_000_000)), (origin, Some(bound))], "C2");
        let blocks = received(&h);
        assert!(blocks.iter().all(|header| header.channels == 2), "C2: both channels in every block");
        assert_eq!(blocks.iter().map(|header| i64::from(header.len)).sum::<i64>(), 4_999, "C2: the bound's samples");
        let last = blocks.last().expect("a block");
        assert_eq!(last.first_sample_time.ticks_in(last.first_sample_time.domain()).unwrap() + i64::from(last.len), 4_999, "C2: both channels end at n");
    }
    // C3: stream 0 bounded at 2 000 (bound 3 ms), stream 1 unbounded: stream 0's bound ends only its clock; stream 1 runs on.
    let two_streams = || {
        let mut h = Harness::new_with_options(
            "ideal",
            &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(1)))],
            &[],
            &[],
            Some((BackPressure::DropOldest, 256)),
            ExecutionClass::Simulation,
            Rational::new(1_000_000_000, 1).unwrap(),
            1,
            "rx1",
        )
        .unwrap();
        h.arm_start(0).unwrap();
        h
    };
    {
        let mut h = two_streams();
        run_to_due(&mut h, 1_000_000);
        h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(2_000)));
        h.step(1_000_000).unwrap();
        run_to_due(&mut h, 4_000_000);
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(0, Some(1_000_000)), (1_000_000, Some(3_000_000))], "C3: s0's bound ends s0");
        assert_eq!(rclocks(&h, "mock/rx/s1"), [(0, None)], "C3: s0's bound does not cut s1's clock");
    }
    // C3: a device Stop while s0's bounded segment and s1 both run cuts both.
    {
        let mut h = two_streams();
        run_to_due(&mut h, 1_000_000);
        h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
        h.actions.push(start_rx_samples("mock/rx/s0", None, Some(5_000)));
        h.step(1_000_000).unwrap();
        run_to_due(&mut h, 2_000_000);
        h.actions.push(Action::Stop { target: Some(tgt("mock")) });
        h.step(2_000_000).unwrap();
        assert_eq!(rclocks(&h, "mock/rx/s0"), [(0, Some(1_000_000)), (1_000_000, Some(2_000_000))], "C3: the device Stop cuts s0");
        assert_eq!(rclocks(&h, "mock/rx/s1"), [(0, Some(2_000_000))], "C3: the device Stop cuts s1");
    }
}

#[test]
fn mr_29_a_start_rx_of_another_namespace_is_refused_and_starts_nothing() {
    // MR-29, RM-12: the command is `radio.start_rx`; `sink.start_rx` on the receive stream's node is an unserved Command.
    let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    h.arm_start(0).unwrap();
    h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    h.step(1_000_000).unwrap();
    let start =
        |ns: &str| Action::Command { target: tgt("mock/rx/s0"), ns: ezsdr_kernel::spec::Namespace::parse(ns).unwrap(), verb: Ident::parse("start_rx").unwrap(), params: BTreeMap::new(), at: None };
    h.actions.push(start("sink"));
    h.step(2_000_000).unwrap();
    let rows: Vec<_> = rejected_rows(&h).into_iter().map(|row| (row.0, row.1)).collect();
    assert_eq!(rows, [("command".to_owned(), "MR-29: Action `command` is not supported by MockRadio".to_owned())]);
    assert_eq!(h.clocks.sample_clock_records().len(), 1, "nothing started");
    let drained = h.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!(drained.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count(), 1);
    h.actions.push(start("radio"));
    h.step(3_000_000).unwrap();
    h.step(10_000_000).unwrap();
    assert_eq!(rejected_rows(&h).len(), 1);
    assert_eq!(h.clocks.sample_clock_records().len(), 2, "`radio.start_rx` starts");
}

/// MR-2, MA-33: a binding may state no version or a caret one, and a refusal says what was asked and what there is.
#[test]
fn mr_02_versions_are_requirements() {
    let mut b = binding("x3xx");
    b.module.version = None;
    b.profile.as_mut().unwrap().version = None;
    assert!(MockRadio::from_binding(&b).is_ok());
    let refused = |b: &Binding| MockRadio::from_binding(b).err().unwrap().message;
    b.profile.as_mut().unwrap().version = Some(ezsdr_kernel::module_api::VersionReq(Version::new(0, 2, 0)));
    assert_eq!(refused(&b), "MR-2: needs profile x3xx ^0.2.0; available: 0.1.0");
    b.profile = None;
    assert_eq!(refused(&b), "MR-2: the binding names no profile; this Module runs x3xx 0.1.0 and ideal 2.0.0");
    b.module.id = ModuleId::parse("other.mock").unwrap();
    assert_eq!(refused(&b), "MR-2: needs other.mock; this Module is ezsdr.radio.mock 2.0.0");
}

#[test]
fn rm_25_an_off_lattice_start_at_a_fractional_ratio_is_not_late() {
    // 19.5 MS/s is 2000/39 root ticks a sample: `at` between two lattice instants begins at the next one, which is on time.
    let mut h = Harness::new("ideal", &[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(19_500_000.0).unwrap()))], &[], &[], Some((BackPressure::DropOldest, 64)));
    h.arm_start(0).unwrap();
    h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    h.step(1_000_000).unwrap();
    h.actions.push(start_rx("mock/rx/s0", Some(12_000_001)));
    h.step(2_000_000).unwrap();
    h.step(14_000_000).unwrap();
    let origins: Vec<_> = h.clocks.sample_clock_records().into_iter().map(|record| record.origin.ticks_in(ROOT).unwrap()).collect();
    assert_eq!(origins.last(), Some(&12_002_000));
    let told =
        h.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::LATE_COMMAND).count();
    assert_eq!(told, 0);
}

#[test]
fn rm_25_an_untimed_start_is_never_late() {
    // RS-19: the Kernel gives an untimed start an instant of its own; the segment that begins later is not late.
    let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    h.arm_start(0).unwrap();
    h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    h.step(1_000_000).unwrap();
    h.actions.push_untimed(start_rx("mock/rx/s0", Some(1_000_000)));
    h.step(2_000_000).unwrap();
    h.step(4_000_000).unwrap();
    assert!(h.clocks.sample_clock_records().last().unwrap().origin.ticks_in(ROOT).unwrap() > 1_000_000, "it begins later than the instant the Kernel chose");
    let told =
        h.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::LATE_COMMAND).count();
    assert_eq!(told, 0);
}

#[test]
fn rm_25_a_segment_lost_at_its_origin_is_not_told() {
    // Two finite starts asked at 3 ms: the second begins behind the first, at 4 ms, where the device is lost. It never begins.
    for (loss_ns, told) in [(4_000_000, 0), (4_000_001, 1)] {
        let env = [("sim.faults", serde_json::json!([device_lost_at(loss_ns)]))];
        let mut h = Harness::new("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
        h.arm_start(0).unwrap();
        h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
        h.step(1_000_000).unwrap();
        for _ in 0..2 {
            let mut start = start_rx("mock/rx/s0", Some(3_000_000));
            let Action::Command { params, .. } = &mut start else { unreachable!() };
            params.insert(Key::parse(ezsdr_radio::RX_SAMPLES).unwrap(), Value::from(1_000));
            h.actions.push(start);
        }
        h.step(2_000_000).unwrap();
        assert!(h.step(6_000_000).is_err(), "the device is lost");
        let late = h
            .events
            .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
            .iter()
            .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::LATE_COMMAND)
            .count();
        assert_eq!(late, told, "lost at {loss_ns}");
    }
}

#[test]
fn rm_25_an_asked_instant_leaves_with_its_segment() {
    let mut h = Harness::new("ideal", &[], &[], &[], Some((BackPressure::DropOldest, 64)));
    h.arm_start(0).unwrap();
    h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    h.step(1_000_000).unwrap();
    h.actions.push(start_rx("mock/rx/s0", Some(1_000_000)));
    h.step(3_000_000).unwrap();
    assert_eq!(h.mock.retained().asked, 1);
    h.actions.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    h.step(5_000_000).unwrap();
    h.step(9_000_000).unwrap();
    assert_eq!(h.mock.retained().asked, 0);
}

#[test]
fn rm_25_an_unlinked_stream_keeps_no_asked_instant() {
    let mut h = Harness::new("ideal", &[], &[], &[], None);
    h.arm_start(0).unwrap();
    h.actions.push(start_rx("mock/rx/s0", Some(1_000_000)));
    h.step(2_000_000).unwrap();
    assert_eq!(h.mock.retained().asked, 0);
}

#[path = "mock_radio/start_results.rs"]
mod start_results;
