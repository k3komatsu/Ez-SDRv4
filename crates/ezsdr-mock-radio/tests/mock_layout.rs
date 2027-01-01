//! MockRadio's layout keys (design 33 D5; spec 09's MR-38…MR-41 with spec 07's
//! RM-27…RM-32): one stream node per logical channel, the
//! numbered configuration keys, D14's targets, per-channel cold changes, the move's
//! refusal and the SimulationChannel's.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ezsdr_kernel::binding::{AdmissionCheckRegistry, Binding, Violation};
use ezsdr_kernel::contract::DataContractId;
use ezsdr_kernel::event::{Action, ActionId, Event, EventCollector, EventSource, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, ModuleId, ResourceId, RunId};
use ezsdr_kernel::manifest::InputRef;
use ezsdr_kernel::module_api::Requested;
use ezsdr_kernel::module_api::{ActionReceiver, ActionSubmitter, AttachedPort, Endpoint, ExecutionClass, ModuleError, ModuleRef, Pacing, PrepareContext, ProfileRef, Provider, Role, Version};
use ezsdr_kernel::plan::Fragment;
use ezsdr_kernel::policy::{EventKindRegistry, Policy};
use ezsdr_kernel::spec::{Constraint, Ident, Key, Namespace, Scalar, Value};
use ezsdr_kernel::stream::{BackPressure, BlockFlags, BlockHeader, BlockRef, DataLink, DropCarry, LatePolicy, PublishOutcome};
use ezsdr_kernel::time::{AbsoluteDeadline, ClockDomain, ClockRegistry, Duration, EpochRef, ManualTimeAuthority, Rational, RelativeBudget, SampleClockRecord, TimePoint};

use ezsdr_mock_radio::MockRadio;
use ezsdr_radio::payloads::RxOverflowPayload;
use ezsdr_sim::channel::Medium;

#[path = "../../ezsdr-radio/tests/generator/mod.rs"]
mod generator;
#[path = "../../ezsdr-acceptance/src/layout.rs"]
mod layout_support;
#[path = "mock_layout/rx_replay.rs"]
mod rx_replay;

const ROOT: ClockDomainId = ClockDomainId::local(7);
const HOST: ClockDomainId = ClockDomainId::HOST_MONOTONIC;
/// A `x3xx` arm at instant 0 ends its synchronisation at 2 s (MR-9), so T0 is at least
/// that.
const T0: i64 = 2_000_000_000;

/// `d(16384)` and `d(8192)`, with `d(q) = q * fl32(1/32767)`: values on the sc16 grid, which the Mock's wire keeps exact (the grid step is written
/// out here, not taken from `ezsdr_hostmem`, so that a rule change turns the tests red).
const SCALE: f32 = f32::from_bits(0x3800_0100);
const HALF: f32 = 16384.0 * SCALE;
const QUARTER: f32 = 8192.0 * SCALE;

thread_local! {
    /// The policy and capacity of the links a layout harness attaches to its ports (the receive Replay tests set a `Block` link).
    static PRIMARY_LINK: std::cell::Cell<(BackPressure, usize)> = const { std::cell::Cell::new((BackPressure::DropOldest, 64)) };
}

fn module_ref() -> ModuleRef {
    ModuleRef { id: ModuleId::parse("ezsdr.radio.mock").unwrap(), version: Version::new(2, 0, 0) }
}

fn rid(name: &str) -> ResourceId {
    ResourceId::parse(name).unwrap()
}

/// RM-17's bound G + w at the tests' 1 MS/s on a 1 GHz root (140 000 + 4 996 samples), a literal pinned by `rm_17_the_restart_bound_is_the_gap_plus_the_receive_wait`.
fn gap_samples() -> i64 {
    144_996
}
fn key(name: &str) -> Key {
    Key::parse(name).unwrap()
}
fn eq(value: Scalar) -> Constraint {
    Constraint::Eq { value }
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
        Target::Resource { resource, path } if path.is_empty() => Some(rid(resource.as_str())),
        Target::Resource { resource, path } => Some(rid(&format!("{resource}/{path}"))),
        _ => None,
    }
}

fn node_src(path: &str) -> EventSource {
    EventSource::Node { node: rid(path) }
}

/// The all-zero waveforms the helpers below hand out, readable by hash: RM-13 refuses a burst whose bytes are not an input of the Run, in every mode.
static ZEROS: Mutex<BTreeMap<ContentHash, Arc<[u8]>>> = Mutex::new(BTreeMap::new());

/// Every `waveform()` registers its bytes process-wide in `ZEROS`, so an "absent bytes" test must use a hash no helper produces.
struct Inputs(BTreeMap<ContentHash, Arc<[u8]>>);

impl ezsdr_kernel::module_api::InputStore for Inputs {
    fn get(&self, hash: &ContentHash) -> Option<Arc<[u8]>> {
        self.0.get(hash).cloned().or_else(|| ZEROS.lock().unwrap().get(hash).cloned())
    }
}

fn waveform(samples: usize, channels: usize) -> InputRef {
    let bytes = vec![0; samples * channels * 8];
    let hash = ContentHash::of_bytes(&bytes);
    ZEROS.lock().unwrap().insert(hash.clone(), bytes.clone().into());
    InputRef { id: Ident::parse("waveform").unwrap(), kind: Namespace::parse("ezsdr.input").unwrap(), uri: format!("mem:{hash}"), hash, size_bytes: bytes.len() as u64, channels: None, contract: None }
}

fn waveform_values(samples: &[(f32, f32)]) -> (InputRef, Arc<[u8]>) {
    let mut bytes = Vec::with_capacity(samples.len() * 8);
    for (re, im) in samples {
        bytes.extend_from_slice(&re.to_le_bytes());
        bytes.extend_from_slice(&im.to_le_bytes());
    }
    let hash = ContentHash::of_bytes(&bytes);
    (
        InputRef {
            id: Ident::parse("waveform").unwrap(),
            kind: Namespace::parse("ezsdr.input").unwrap(),
            uri: format!("mem:{hash}"),
            hash,
            size_bytes: bytes.len() as u64,
            channels: None,
            contract: None,
        },
        bytes.into(),
    )
}

#[derive(Default)]
struct Queue {
    actions: Mutex<VecDeque<Action>>,
    given: AtomicU64,
}

impl Queue {
    fn push(&self, action: Action) {
        self.actions.lock().unwrap().push_back(action);
    }
}

impl ActionReceiver for Queue {
    fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
        self.actions.lock().unwrap().pop_front().map(|action| {
            let node = node_of(&action);
            let id = ActionId(self.given.fetch_add(1, Ordering::SeqCst) + 1);
            ezsdr_kernel::module_api::Dispatched::new(id, action, node)
        })
    }
}

struct Accepting;
impl ActionSubmitter for Accepting {
    fn submit(&self, _action: Action) -> Result<ActionId, Vec<Violation>> {
        Ok(ActionId(1))
    }
}

struct MemLink {
    policy: BackPressure,
    capacity: usize,
    queue: Mutex<VecDeque<BlockRef>>,
    drops: AtomicU64,
}

impl MemLink {
    fn new(policy: BackPressure, capacity: usize) -> Self {
        Self { policy, capacity, queue: Mutex::new(VecDeque::new()), drops: AtomicU64::new(0) }
    }
    fn drain(&self) -> Vec<BlockRef> {
        let mut queue = self.queue.lock().unwrap();
        queue.drain(..).collect()
    }
}

impl DataLink for MemLink {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        let mut queue = self.queue.lock().unwrap();
        if queue.len() < self.capacity {
            queue.push_back(block);
            return PublishOutcome::Accepted;
        }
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

/// The `rx` and `tx` selector values: element strings for `x3xx`, counts for `ideal`.
fn elements(list: &[&str]) -> Value {
    Value::List(list.iter().map(|element| Scalar::from(*element)).collect())
}
fn count(n: i64) -> Value {
    Value::from(n)
}

/// One layout instance to build (MR-38): its profile, selector, request and ports.
struct Layout<'a> {
    profile: &'a str,
    id: &'a str,
    rx: Value,
    tx: Value,
    selector: &'a [(&'a str, Value)],
    constraints: &'a [(&'a str, Constraint)],
    env: &'a [(&'a str, serde_json::Value)],
    /// The receive ports to attach a link to (MR-7).
    ports: &'a [&'a str],
}

struct Harness {
    mock: MockRadio,
    clocks: Arc<ClockRegistry>,
    auth: Arc<ManualTimeAuthority>,
    events: Arc<EventCollector>,
    actions: Arc<Queue>,
    links: BTreeMap<String, Arc<MemLink>>,
    effective: BTreeMap<Key, Value>,
}

fn harness(options: Layout<'_>) -> Result<Harness, ModuleError> {
    harness_links(options, &[])
}

/// As [`harness`], with further links attached (several of them to one port when the test
/// asks for it, MR-7 step 7).
fn harness_links(options: Layout<'_>, extra: &[(&str, BackPressure, usize)]) -> Result<Harness, ModuleError> {
    harness_links_with_inputs(options, extra, BTreeMap::new())
}

fn harness_links_with_inputs(options: Layout<'_>, extra: &[(&str, BackPressure, usize)], inputs: BTreeMap<ContentHash, Arc<[u8]>>) -> Result<Harness, ModuleError> {
    build_layout(options, extra, inputs, true)
}

/// RM-30: no channel is in a stream unless the request puts it there. `rx0` has the runs that
/// are not about the default receive on c0 (so also the ones that name no stream) put it there.
fn build_layout(options: Layout<'_>, extra: &[(&str, BackPressure, usize)], inputs: BTreeMap<ContentHash, Arc<[u8]>>, rx0: bool) -> Result<Harness, ModuleError> {
    let version = if options.profile == "x3xx" { Version::new(0, 1, 0) } else { Version::new(2, 0, 0) };
    let mut selector =
        BTreeMap::from([(Ident::parse("id").unwrap(), Value::from(options.id.to_owned())), (Ident::parse("rx").unwrap(), options.rx.clone()), (Ident::parse("tx").unwrap(), options.tx.clone())]);
    for (name, value) in options.selector {
        selector.insert(Ident::parse(name).unwrap(), value.clone());
    }
    let binding = Binding { module: module_ref().into(), selector, profile: Some(ProfileRef { name: options.profile.to_owned(), version }.into()), feed: None };
    let mock = MockRadio::from_binding(&binding)?;
    let streams: Vec<ResourceId> = mock.instance().tree.children.iter().map(|child| child.id.clone()).collect();
    let mut constraints = options.constraints.to_vec();
    if rx0 && mock.instance().tree.capabilities.contains_key(&key("radio.rx.c0.stream")) && !constraints.iter().any(|(name, _)| *name == "radio.rx.c0.stream") {
        constraints.push(("radio.rx.c0.stream", eq(Scalar::from(0))));
    }
    let mut mock = mock.with_medium(Medium::new());
    let clocks = Arc::new(ClockRegistry::new());
    clocks.register(ClockDomain::root(ROOT, Rational::new(1_000_000_000, 1).unwrap(), EpochRef::Arbitrary { set_by: "test".to_owned() })).unwrap();
    let auth = Arc::new(ManualTimeAuthority::new(clocks.clone(), ROOT, &[], Pacing::FreeRunning).unwrap());
    let actions = Arc::new(Queue::default());
    let mut registry = ezsdr_kernel::module_api::ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    let mut kinds = EventKindRegistry::new();
    ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();
    ezsdr_sim::register(&mut registry, &mut checks, &mut kinds).unwrap();
    let event_kinds = kinds.kinds();
    let sources: Vec<EventSource> = std::iter::once(rid(options.id)).chain(streams).map(|node| node_src(node.path())).collect();
    let pairs: Vec<_> = sources.into_iter().flat_map(|source| event_kinds.iter().cloned().map(move |kind| (source.clone(), kind))).collect();
    let events = Arc::new(EventCollector::new(&pairs, &event_kinds, 4096, &Policy::default()).decoding(&kinds));
    let links: BTreeMap<String, Arc<MemLink>> = options
        .ports
        .iter()
        .map(|port| {
            ((*port).to_owned(), {
                let (policy, capacity) = PRIMARY_LINK.with(std::cell::Cell::get);
                Arc::new(MemLink::new(policy, capacity))
            })
        })
        .collect();
    let mut attached: Vec<_> = links.iter().map(|(port, link)| AttachedPort::new(Ident::parse("radio").unwrap(), Ident::parse(port).unwrap(), Endpoint::StreamOut(link.clone()))).collect();
    attached.extend(
        extra.iter().map(|(port, policy, capacity)| AttachedPort::new(Ident::parse("radio").unwrap(), Ident::parse(port).unwrap(), Endpoint::StreamOut(Arc::new(MemLink::new(*policy, *capacity))))),
    );
    let environment = Arc::new(options.env.iter().map(|(name, value)| (Namespace::parse(name).unwrap(), value.clone())).collect());
    let ctx = {
        let mut ctx = PrepareContext::testing(node_src(options.id), auth.clone(), clocks.clone(), events.clone(), actions.clone(), Arc::new(Accepting));
        ctx.run = RunId::from_string("mock-layout".to_owned());
        ctx.class = ExecutionClass::Simulation;
        ctx.environment = environment;
        ctx.inputs = Arc::new(Inputs(inputs));
        ctx.links = attached;
        ctx.host_budget = RelativeBudget::new(Duration::new(HOST, 5_000_000_000)).unwrap();
        ctx
    };
    let requested = Requested { resource: rid(options.id), constraints: constraints.iter().map(|(name, constraint)| (key(name), constraint.clone())).collect() };
    let fragment = Fragment { id: Ident::parse("radio").unwrap(), instance: module_ref(), role: Role::Provider, content: serde_json::json!({ "selector": {}, "requested": requested }) };
    let prepared = mock.prepare(&fragment, ctx)?;
    Ok(Harness { mock, clocks, auth, events, actions, links, effective: prepared.effective })
}

fn built(options: Layout<'_>) -> Harness {
    match harness(options) {
        Ok(harness) => harness,
        Err(error) => panic!("prepare the layout Mock: {error}"),
    }
}

/// As [`built`], with no channel put in a stream: the layout's defaults themselves (RM-30).
fn built_defaults(options: Layout<'_>) -> Harness {
    build_layout(options, &[], BTreeMap::new(), false).unwrap_or_else(|error| panic!("prepare the layout Mock: {error}"))
}

fn built_with_inputs(options: Layout<'_>, inputs: BTreeMap<ContentHash, Arc<[u8]>>) -> Harness {
    match harness_links_with_inputs(options, &[], inputs) {
        Ok(harness) => harness,
        Err(error) => panic!("prepare the layout Mock: {error}"),
    }
}

impl Harness {
    fn arm_start(&mut self, start: i64) -> Result<(), ModuleError> {
        self.mock.arm()?;
        self.mock.start(Some(TimePoint::new(ROOT, start)))
    }

    fn step(&mut self, tick: i64) -> Result<(), ModuleError> {
        self.auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
        self.mock.step(TimePoint::new(ROOT, tick)).map(|_| ())
    }

    fn push(&self, action: Action) {
        self.actions.push(action);
    }

    fn events(&self) -> Vec<Event> {
        self.events.drain(TimePoint::new(HOST, 0))
    }

    /// Every block a port received, in arrival order.
    fn blocks(&self, port: &str) -> Vec<BlockRef> {
        self.links[port].drain()
    }

    /// Every block header a port received.
    fn headers(&self, port: &str) -> Vec<BlockHeader> {
        self.blocks(port).iter().map(|block| block.header().clone()).collect()
    }

    /// Every SampleClock registered for the stream at `path`.
    fn clocks_of(&self, path: &str) -> Vec<SampleClockRecord> {
        let stream = rid(path);
        self.clocks.sample_clock_records().into_iter().filter(|record| record.stream() == Some(&stream)).collect()
    }

    /// The rows of one Manifest section (MR-27).
    fn section(&self, suffix: &str) -> Vec<serde_json::Value> {
        self.mock.instance().sections[&Namespace::parse(&format!("ezsdr.radio.mock.{suffix}")).unwrap()].as_array().cloned().unwrap_or_default()
    }

    /// The reasons of every refused, dropped or cancelled Action, in order (MR-27).
    fn rejected(&self) -> Vec<String> {
        self.section("rejected").iter().map(|row| row["reason"].as_str().unwrap_or_default().to_owned()).collect()
    }
}

fn block_sample(block: &BlockRef, channel: usize, sample: usize) -> (f32, f32) {
    let bytes = block.host_bytes().unwrap();
    let index = (channel * block.header().len as usize + sample) * 8;
    (f32::from_le_bytes(bytes[index..index + 4].try_into().unwrap()), f32::from_le_bytes(bytes[index + 4..index + 8].try_into().unwrap()))
}

fn phase(rng: &mut ezsdr_sim::SimRng) -> f64 {
    2.0 * std::f64::consts::PI * ((rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64)
}

/// MR-34: the LO phase an untimed tune at root tick `origin` gives receive channel `channel`, seed 7.
fn tuned(channel: usize, origin: i64) -> f64 {
    let mut rng = ezsdr_sim::SimRng::new(7, &format!("mock/lo/retune/rx/{channel}"));
    rng.skip(origin as u64);
    phase(&mut rng)
}

fn rotated(amplitude: f64, phase: f64) -> (f32, f32) {
    ((amplitude * phase.cos()) as f32, (amplitude * phase.sin()) as f32)
}

fn stop(target: &str) -> Action {
    Action::Stop { target: Some(tgt(target)) }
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

fn burst(target: &str, domain: ClockDomainId, sample: i64, samples: usize) -> Action {
    Action::TxBurst {
        target: tgt(target),
        waveform: waveform(samples, 1).into(),
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(domain, sample)),
        requested_at: None,
        late_policy: LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    }
}

fn burst_with_waveform(target: &str, domain: ClockDomainId, sample: i64, waveform: InputRef) -> Action {
    Action::TxBurst {
        target: tgt(target),
        waveform: waveform.into(),
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(domain, sample)),
        requested_at: None,
        late_policy: LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    }
}

/// The mixed layout the owner uses: a UBX in slot A and a BasicRX in slot B, the BasicRX's
/// two front ends as two channels (design 33 §1).
fn mixed() -> Value {
    elements(&["0:A:ubx:0", "0:B:basic_rx:0", "0:B:basic_rx:1"])
}

/// The one receive stream a two-channel layout holds at its default membership.
fn two() -> Value {
    elements(&["0:A:ubx:0", "0:B:ubx:0"])
}

#[test]
fn mr_38_keys_is_an_unknown_selector_key() {
    for (name, value) in [("keys", Value::from("channel")), ("rx_replay", Value::Scalar(Scalar::Bool(true)))] {
        let mut binding = Binding {
            module: module_ref().into(),
            selector: layout_support::ideal_selector("mock", 1, 0),
            profile: Some(ProfileRef { name: "ideal".to_owned(), version: Version::new(2, 0, 0) }.into()),
            feed: None,
        };
        binding.selector.insert(Ident::parse(name).unwrap(), value);
        let why = MockRadio::from_binding(&binding).err().unwrap_or_else(|| panic!("the `{name}` selector is refused")).message;
        assert!(why.starts_with(&format!("MR-2: unsupported selector key `{name}`; the keys are ")), "{why}");
    }
}

#[test]
fn mr_38_the_tree_and_capabilities_are_the_layout_s() {
    let harness = built_defaults(Layout { profile: "x3xx", id: "mock", rx: mixed(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &[], env: &[], ports: &["rx0"] });
    let tree = &harness.mock.instance().tree;
    assert_eq!(tree.kind.as_str(), "radio.device");
    assert_eq!(tree.children.iter().map(|child| child.id.path()).collect::<Vec<_>>(), ["mock/rx/s0", "mock/rx/s1", "mock/rx/s2", "mock/tx/s0"]);
    assert_eq!(tree.children.iter().map(|child| child.kind.as_str()).collect::<Vec<_>>(), ["radio.rx_stream", "radio.rx_stream", "radio.rx_stream", "radio.tx_stream"]);
    assert_eq!(tree.ports.iter().map(|port| port.name.as_str()).collect::<Vec<_>>(), ["rx0", "rx0_sc16", "rx1", "rx1_sc16", "rx2", "rx2_sc16"]);
    let range = |lo: f64, hi: f64| ezsdr_kernel::spec::CapabilityValue::Range { min: Scalar::try_from(lo).unwrap(), max: Scalar::try_from(hi).unwrap() };
    let one = |value: Scalar| ezsdr_kernel::spec::CapabilityValue::One { value };
    // The UBX's channel 0 and the BasicRX's channels 1 and 2, each with its own values
    // (RM-29).
    assert_eq!(tree.capabilities[&key("radio.rx.c0.frequency_hz")], range(10_000_000.0, 6_000_000_000.0));
    assert_eq!(tree.capabilities[&key("radio.rx.c1.frequency_hz")], range(0.0, 100_000_000.0));
    assert_eq!(tree.capabilities[&key("radio.rx.c0.gain_db")], range(0.0, 31.5));
    assert_eq!(tree.capabilities[&key("radio.rx.c1.gain_db")], range(0.0, 0.0));
    assert_eq!(tree.capabilities[&key("radio.rx.c1.antenna")], ezsdr_kernel::spec::CapabilityValue::AnyOf { values: ["A", "B", "AB", "BA"].into_iter().map(Scalar::from).collect() });
    assert_eq!(tree.capabilities[&key("radio.rx.c0.antenna")], ezsdr_kernel::spec::CapabilityValue::AnyOf { values: ["RX2", "TX/RX"].into_iter().map(Scalar::from).collect() });
    assert_eq!(tree.capabilities[&key("radio.rx.c1.phase_behavior_on_retune")], one(Scalar::from("random")));
    assert_eq!(tree.capabilities[&key("radio.tx.c0.frequency_hz")], range(10_000_000.0, 6_000_000_000.0));
    assert_eq!(tree.capabilities[&key("radio.rx.c2.stream")], range(-1.0, 2.0));
    // Every stream's rate is the motherboard's grid, and the current keys are gone.
    let decimations: Vec<Scalar> = ezsdr_radio::x3xx::decimations().iter().map(|n| Scalar::try_from(200_000_000.0 / *n as f64).unwrap()).collect();
    for stream in ["radio.rx.s0.sample_rate_hz", "radio.rx.s1.sample_rate_hz", "radio.rx.s2.sample_rate_hz"] {
        assert_eq!(tree.capabilities[&key(stream)], ezsdr_kernel::spec::CapabilityValue::AnyOf { values: decimations.clone() }, "{stream}");
    }
    // Transmit starts at 1 MS/s (KL-40): the first 200 decimations.
    assert_eq!(tree.capabilities[&key("radio.tx.s0.sample_rate_hz")], ezsdr_kernel::spec::CapabilityValue::AnyOf { values: decimations[..200].to_vec() });
    assert!(
        !tree.capabilities.contains_key(&key("radio.rx.channels")) && !tree.capabilities.contains_key(&key("radio.rx.antenna")) && !tree.capabilities.contains_key(&key("radio.rx.sample_rate_hz"))
    );
    assert!(!tree.capabilities.contains_key(&key("radio.rx.coherent")));
    assert_eq!(tree.capabilities[&key("radio.tx.repeat_align_samples")], one(Scalar::from(1)));
    // RM-30's defaults: every channel in no stream, each
    // front end's own default frequency and antenna, and every stream at 1 Msps.
    let default = |name: &str| harness.effective[&key(name)].clone();
    assert_eq!(default("radio.rx.c0.stream"), Value::from(-1));
    assert_eq!(default("radio.rx.c1.stream"), Value::from(-1));
    assert_eq!(default("radio.rx.c2.stream"), Value::from(-1));
    assert_eq!(default("radio.tx.c0.stream"), Value::from(-1));
    assert_eq!(default("radio.rx.c0.frequency_hz"), Value::num(1_000_000_000.0).unwrap());
    assert_eq!(default("radio.rx.c1.frequency_hz"), Value::num(0.0).unwrap());
    assert_eq!(default("radio.rx.c0.antenna"), Value::from("RX2"));
    assert_eq!(default("radio.rx.c1.antenna"), Value::from("AB"));
    assert_eq!(default("radio.rx.s0.sample_rate_hz"), Value::num(1_000_000.0).unwrap());
    assert_eq!(default("radio.rx.s2.sample_rate_hz"), Value::num(1_000_000.0).unwrap());
    // The effective set is exactly RM-27's: four keys per channel and one per stream.
    let expected: BTreeSet<Key> = ["c0", "c1", "c2"]
        .iter()
        .flat_map(|n| ["frequency_hz", "gain_db", "antenna", "stream"].map(|leaf| key(&format!("radio.rx.{n}.{leaf}"))))
        .chain(["radio.rx.s0.sample_rate_hz", "radio.rx.s1.sample_rate_hz", "radio.rx.s2.sample_rate_hz"].map(key))
        .chain(["radio.tx.c0.frequency_hz", "radio.tx.c0.gain_db", "radio.tx.c0.antenna", "radio.tx.c0.stream"].map(key))
        .chain(["radio.tx.s0.sample_rate_hz"].map(key))
        .collect();
    assert_eq!(harness.effective.keys().cloned().collect::<BTreeSet<_>>(), expected);

    // `ideal` has no motherboard: its channels are `ideal` front ends and its counts are
    // the selector's (RM-28, RM-29).
    let ideal = built_defaults(Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(0), selector: &[], constraints: &[], env: &[], ports: &["rx0"] });
    let tree = &ideal.mock.instance().tree;
    assert_eq!(tree.children.iter().map(|child| child.id.path()).collect::<Vec<_>>(), ["mock/rx/s0", "mock/rx/s1"]);
    assert_eq!(tree.ports.iter().map(|port| port.name.as_str()).collect::<Vec<_>>(), ["rx0", "rx0_sc16", "rx1", "rx1_sc16"]);
    assert_eq!(tree.capabilities[&key("radio.rx.s1.sample_rate_hz")], range(1.0, 1_000_000_000.0));
    assert_eq!(tree.capabilities[&key("radio.rx.c0.phase_behavior_on_retune")], one(Scalar::from("deterministic")));
    assert_eq!(ideal.effective[&key("radio.rx.c1.stream")], Value::from(-1));
}

#[test]
fn mr_39_each_receive_stream_declares_and_runs_its_own_clock() {
    // Two receive channels, one stream each, at two rates: two SampleClocks with their own
    // ratios, and blocks at their own instants (RM-25, RM-29).
    let constraints = [
        ("radio.rx.c1.stream", eq(Scalar::from(1))),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(10_000_000.0).unwrap())),
        ("radio.rx.s1.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
    ];
    let mut harness = built(Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &[], ports: &["rx0", "rx1"] });
    harness.arm_start(T0).unwrap();
    // 10 Msps: 2 000 samples take 200 000 root ticks; 1 Msps: 2 000 000.
    harness.step(T0 + 199_901).unwrap();
    let fast = harness.headers("rx0");
    assert_eq!(fast.len(), 1);
    assert_eq!(fast[0].first_sample_time.ticks_in(fast[0].first_sample_time.domain()).unwrap(), 0);
    assert_eq!(fast[0].len, 2_000);
    assert!(harness.blocks("rx1").is_empty());
    harness.step(T0 + 1_999_001).unwrap();
    let slow = harness.headers("rx1");
    assert_eq!(slow.len(), 1);
    assert_eq!(slow[0].first_sample_time.ticks_in(slow[0].first_sample_time.domain()).unwrap(), 0);
    assert_ne!(fast[0].first_sample_time.domain(), slow[0].first_sample_time.domain());
    // Each stream declared its own clock and registered it with its own first block
    // (MR-7, RM-25): one clock each, on its own ratio and origin.
    let clocks: Vec<(String, i64, Rational)> =
        harness.clocks.sample_clock_records().into_iter().filter_map(|record| Some((record.stream()?.path().to_owned(), record.origin.ticks_in(ROOT).unwrap(), record.root_ticks_per_tick))).collect();
    assert_eq!(clocks, [("mock/rx/s0".to_owned(), T0, Rational::new(100, 1).unwrap()), ("mock/rx/s1".to_owned(), T0, Rational::new(1000, 1).unwrap()),]);
}

#[test]
fn mr_02_streams_of_two_devices_start_at_one_instant_aligned() {
    // MR-2, KL-16: the devices of one Mock share one clock exactly, so a stream on each device started at one instant begins at that instant and runs at the same sample positions.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let selector = [("devices", count(2)), ("rx_test_pattern", Value::from("ramp".to_owned()))];
    let mut harness = built(Layout {
        profile: "x3xx",
        id: "mock",
        rx: elements(&["0:A:ubx:0", "1:A:ubx:0"]),
        tx: elements(&["0:A:ubx:0"]),
        selector: &selector,
        constraints: &constraints,
        env: &[],
        ports: &["rx0", "rx1"],
    });
    assert_ne!(T0, 0);
    harness.arm_start(T0).unwrap();
    harness.step(T0 + 3_999_001).unwrap();
    let (first, second) = (harness.blocks("rx0"), harness.blocks("rx1"));
    assert_eq!((first.len(), second.len()), (2, 2), "two blocks on each port");
    let records = (harness.clocks_of("mock/rx/s0"), harness.clocks_of("mock/rx/s1"));
    assert_eq!((records.0.len(), records.1.len()), (1, 1));
    let (r0, r1) = (&records.0[0], &records.1[0]);
    assert_ne!(r0.domain, r1.domain);
    assert_eq!((r0.root_ticks_per_tick, r1.root_ticks_per_tick), (Rational::new(1000, 1).unwrap(), Rational::new(1000, 1).unwrap()));
    // A header's ticks are in its own stream clock: convert each through its record to the root.
    let on_root = |record: &SampleClockRecord, block: &BlockRef| {
        let header = block.header();
        assert_eq!(header.first_sample_time.domain(), record.domain);
        record.origin.ticks_in(ROOT).unwrap() + header.first_sample_time.ticks_in(record.domain).unwrap() * 1_000
    };
    // Each clock's origin is the requested instant and each first block is at its tick 0 (a clock one sample early with the headers one sample late would convert alike).
    let first_tick = |block: &BlockRef| block.header().first_sample_time.ticks_in(block.header().first_sample_time.domain()).unwrap();
    assert_eq!((r0.origin.ticks_in(ROOT).unwrap(), r1.origin.ticks_in(ROOT).unwrap()), (T0, T0), "both clocks start at the requested instant");
    assert_eq!((first_tick(&first[0]), first_tick(&second[0])), (0, 0));
    assert_eq!((on_root(r0, &first[0]), on_root(r1, &second[0])), (T0, T0), "both streams begin at the requested instant");
    // Each stream's second block follows its own first block.
    let (len0, len1) = (first[0].header().len, second[0].header().len);
    assert!(len0 != 0 && len1 != 0);
    assert_eq!((first_tick(&first[1]), first_tick(&second[1])), (i64::from(len0), i64::from(len1)));
    assert_eq!((on_root(r0, &first[1]), on_root(r1, &second[1])), (T0 + i64::from(len0) * 1_000, T0 + i64::from(len1) * 1_000), "each second block is one first-block length after the first");
    // The ramp's `re` is the stream tick on the device's lattice: the same nonzero value, D(2000) = 0x3d7a01f4 (numpy float32), at the same instant on both devices.
    assert_eq!((len0, len1), (2_000, 2_000), "the two streams run at one rate");
    assert_eq!((block_sample(&first[1], 0, 0).0.to_bits(), block_sample(&second[1], 0, 0).0.to_bits()), (0x3d7a_01f4, 0x3d7a_01f4));
}

#[test]
fn mr_13_a_stream_s_block_channels_follow_its_channel_set() {
    // A stream of channels {0, 2}: its block has two channels, the set's smallest first
    // (RM-3), and the ramp pattern's `im` is the block position, not the logical number
    // (MR-13).
    let constraints = [("radio.rx.c2.stream", eq(Scalar::from(0)))];
    let selector = [("rx_test_pattern", Value::from("ramp".to_owned()))];
    let mut harness = built(Layout { profile: "x3xx", id: "mock", rx: mixed(), tx: elements(&["0:A:ubx:0"]), selector: &selector, constraints: &constraints, env: &[], ports: &["rx0"] });
    harness.arm_start(T0).unwrap();
    harness.step(T0 + 1_999_001).unwrap();
    let block = harness.blocks("rx0").into_iter().next().unwrap();
    assert_eq!(block.header().channels, 2);
    let bytes = block.host_bytes().unwrap();
    let bits_at = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    assert_eq!(bits_at(0), 0);
    assert_eq!(bits_at(4), 0);
    // The second block channel is logical channel 2; its `im` is D(512) = 0x3c800100, the position 1 in the
    // block, not D(1024) = 0x3d000100; `re` at sample 1 is D(1) = 0x38000100.
    assert_eq!(bits_at(16_000), 0);
    assert_eq!(bits_at(16_004), 0x3c80_0100);
    assert_eq!(bits_at(16_008), 0x3800_0100);
}

#[test]
fn mr_09_each_transmit_stream_has_its_own_clock_and_line() {
    // Two transmit channels, one stream each (a UBX in slot A and a BasicTX in slot B): at
    // `arm` each stream registers its own SampleClock and books its own line (MR-9), a burst
    // is held on the stream its own node names, and a `Stop` of one stream cancels only its
    // bursts (MR-12, MR-16, MR-25).
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c1.stream", eq(Scalar::from(1))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.tx.s1.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
    ];
    let mut harness = built(Layout {
        profile: "x3xx",
        id: "mock",
        rx: elements(&["0:A:ubx:0"]),
        tx: elements(&["0:A:ubx:0", "0:B:basic_tx:0"]),
        selector: &[],
        constraints: &constraints,
        env: &[],
        ports: &["rx0"],
    });
    harness.arm_start(T0).unwrap();
    // 2 Msps: root ticks per sample 500 (a 1 GHz root and the 100 decimation); 1 Msps: 1 000.
    let clocks: Vec<(String, i64, Rational)> =
        harness.clocks.sample_clock_records().into_iter().filter_map(|record| Some((record.stream()?.path().to_owned(), record.origin.ticks_in(ROOT).unwrap(), record.root_ticks_per_tick))).collect();
    assert_eq!(clocks, [("mock/tx/s0".to_owned(), 0, Rational::new(500, 1).unwrap()), ("mock/tx/s1".to_owned(), 0, Rational::new(1000, 1).unwrap()),]);
    // Each stream books a line of its own channels: its `segments` row names them (MR-27).
    let rows: Vec<_> = harness.section("segments").into_iter().filter(|row| row["direction"] == "tx").map(|row| (row["stream"].as_u64().unwrap(), row["channels"].clone())).collect();
    assert_eq!(rows, [(0, serde_json::json!([0])), (1, serde_json::json!([1]))], "{rows:?}");
    let s0 = harness.clocks_of("mock/tx/s0");
    let s1 = harness.clocks_of("mock/tx/s1");
    assert_eq!((s0.len(), s1.len()), (1, 1));
    // A burst on each stream's own node is held and transmitted on that stream: two records,
    // each of the ten samples of its own waveform (MR-16, MR-23).
    harness.push(burst("mock/tx/s0", s0[0].domain, 6_000_000, 10));
    harness.push(burst("mock/tx/s1", s1[0].domain, 4_000_000, 10));
    // Received now, held for their own instants: 3 s on stream 0 and 4 s on stream 1.
    harness.step(T0 + 200_000_000).unwrap();
    assert_eq!(harness.rejected(), Vec::<String>::new());
    harness.step(T0 + 3_000_000_000).unwrap();
    assert_eq!(harness.rejected(), Vec::<String>::new());
    let records = harness.section("bursts");
    assert_eq!(records.len(), 2, "{records:?}");
    assert_eq!(records.iter().map(|row| row["samples"].as_i64().unwrap()).collect::<Vec<_>>(), [10, 10]);
    // A `Stop` of stream 1 cancels the burst held on it and nothing of stream 0's, whose
    // burst is transmitted (MR-25).
    harness.push(burst("mock/tx/s1", s1[0].domain, 5_500_000, 10));
    harness.push(stop("mock/tx/s1"));
    harness.push(burst("mock/tx/s0", s0[0].domain, 12_000_000, 10));
    harness.step(T0 + 3_100_000_000).unwrap();
    let reasons = harness.rejected();
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert!(reasons[0].starts_with("MR-25: cancelled by stop"), "{reasons:?}");
    harness.step(T0 + 4_100_000_000).unwrap();
    assert_eq!(harness.section("bursts").len(), 3);
}

#[test]
fn mr_16_two_transmit_streams_each_front_at_their_own_gap() {
    // RM-15: a one-sample head is padded to four and fronts at 4 plus the gap of its own stream's rate: stream 0 at 2 MS/s keeps 30 samples,
    // stream 1 at 1 MS/s keeps 15. A record armed with one stream's gap for both would refuse or accept the other's probe wrongly.
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c1.stream", eq(Scalar::from(1))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.tx.s1.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
    ];
    let mut harness = built(Layout {
        profile: "x3xx",
        id: "mock",
        rx: elements(&["0:A:ubx:0"]),
        tx: elements(&["0:A:ubx:0", "0:B:basic_tx:0"]),
        selector: &[],
        constraints: &constraints,
        env: &[],
        ports: &["rx0"],
    });
    harness.arm_start(T0).unwrap();
    let (s0, s1) = (harness.clocks_of("mock/tx/s0")[0].domain, harness.clocks_of("mock/tx/s1")[0].domain);
    let (a0, a1) = (6_000_000, 4_000_000);
    harness.push(burst("mock/tx/s0", s0, a0, 1));
    harness.push(burst("mock/tx/s1", s1, a1, 1));
    // One sample before each front: refused; at each front: accepted.
    harness.push(burst("mock/tx/s0", s0, a0 + 4 + 29, 1));
    harness.push(burst("mock/tx/s1", s1, a1 + 4 + 14, 1));
    harness.push(burst("mock/tx/s0", s0, a0 + 4 + 30, 1));
    harness.push(burst("mock/tx/s1", s1, a1 + 4 + 15, 1));
    harness.step(T0 + 200_000_000).unwrap();
    let reasons = harness.rejected();
    assert_eq!(reasons.len(), 2, "{reasons:?}");
    assert!(reasons.iter().all(|reason| reason.contains("overlaps an accepted booking")), "{reasons:?}");
    // Which probes played pins which were refused: each head and the probe at its own stream's front, not the other stream's.
    harness.step(T0 + 3_000_000_000).unwrap();
    let mut targets: Vec<i64> = harness.section("bursts").iter().map(|row| row["target"]["ticks"].as_i64().unwrap()).collect();
    targets.sort_unstable();
    let mut expected = vec![a0, a1, a0 + 4 + 30, a1 + 4 + 15];
    expected.sort_unstable();
    assert_eq!(targets, expected, "the refused probes are s0 + 33 and s1 + 18, not the other way round");
}

#[test]
fn mr_16_an_input_that_states_another_channel_count_is_refused() {
    // RM-13: transmit stream 0 holds c0 and c1, or c0 alone. The bytes are a whole number of samples either way, so only the stated count tells.
    for (held, stated) in [(2, 1), (1, 2)] {
        let mut constraints = vec![("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(if held == 2 { 0 } else { 1 })))];
        constraints.push(("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())));
        let mut harness = built(Layout {
            profile: "x3xx",
            id: "mock",
            rx: elements(&["0:A:ubx:0"]),
            tx: elements(&["0:A:ubx:0", "0:B:basic_tx:0"]),
            selector: &[],
            constraints: &constraints,
            env: &[],
            ports: &["rx0"],
        });
        harness.arm_start(T0).unwrap();
        let s0 = harness.clocks_of("mock/tx/s0")[0].domain;
        let wave = |channels: Option<u32>| InputRef { channels, ..waveform(8, held) };
        harness.push(burst_with_waveform("mock/tx/s0", s0, 4_000_000, wave(Some(stated))));
        harness.step(T0 + 200_000_000).unwrap();
        assert_eq!(harness.rejected(), [format!("RM-13: the input's channel count is {stated} and transmit stream s0's is {held}")]);
        // The same bytes that state the stream's count, or none, are held.
        harness.push(burst_with_waveform("mock/tx/s0", s0, 5_000_000, wave(Some(held as u32))));
        harness.push(burst_with_waveform("mock/tx/s0", s0, 6_000_000, wave(None)));
        harness.step(T0 + 300_000_000).unwrap();
        assert_eq!(harness.rejected().len(), 1, "{:?}", harness.rejected());
    }
}

#[test]
fn mr_16_an_input_of_another_contract_is_refused() {
    // RM-13: eight samples of cf32 layout, finite, so only the stated contract tells.
    for repeat in [false, true] {
        let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0)))];
        let mut harness = built(Layout { profile: "x3xx", id: "mock", rx: elements(&[]), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &[], ports: &[] });
        harness.arm_start(T0).unwrap();
        let s0 = harness.clocks_of("mock/tx/s0")[0].domain;
        let burst = |sample: i64, contract: Option<&str>| {
            let input = InputRef { contract: contract.map(|c| DataContractId::parse(c).unwrap()), ..waveform(8, 1) };
            let mut action = burst_with_waveform("mock/tx/s0", s0, sample, input);
            let Action::TxBurst { repeat: cyclic, .. } = &mut action else { unreachable!("a burst") };
            *cyclic = repeat;
            action
        };
        harness.push(burst(4_000_000, Some("ezsdr.stream.sc16")));
        harness.step(T0 + 200_000_000).unwrap();
        let reason = "RM-13: the input's contract is ezsdr.stream.sc16 and a transmit stream takes ezsdr.stream.cf32: convert it with waveform(samples(data, artifact))";
        assert_eq!(harness.rejected(), [reason], "repeat {repeat}");
        harness.push(burst(5_000_000, Some("ezsdr.stream.cf32")));
        harness.step(T0 + 300_000_000).unwrap();
        assert_eq!(harness.rejected().len(), 1, "cf32 is held: {:?}", harness.rejected());
    }
}

#[test]
fn mr_09_a_burst_after_a_stop_targets_the_arm_clock() {
    // RM-25 (S11): a burst booked after a `Stop` of its transmit stream is on the clock registered at `arm`; the `Stop` registers none.
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut harness = built(Layout { profile: "x3xx", id: "mock", rx: elements(&[]), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &[], ports: &[] });
    harness.arm_start(T0).unwrap();
    let s0 = harness.clocks_of("mock/tx/s0");
    assert_eq!(s0.len(), 1);
    harness.push(stop("mock/tx/s0"));
    harness.step(T0 + 100_000_000).unwrap();
    harness.push(burst("mock/tx/s0", s0[0].domain, 6_000_000, 10));
    harness.step(T0 + 200_000_000).unwrap();
    assert_eq!(harness.rejected(), Vec::<String>::new());
    assert_eq!(harness.clocks_of("mock/tx/s0").len(), 1);
    assert_eq!(harness.clocks_of("mock/tx/s0")[0].domain, s0[0].domain);
    harness.push(stop("mock/tx/s0"));
    harness.step(T0 + 300_000_000).unwrap();
    assert_eq!(harness.clocks_of("mock/tx/s0").len(), 1, "a second Stop registers no clock either");
}

#[test]
fn mr_12_d14_the_actions_of_a_layout_instance_name_a_stream() {
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut harness = built(Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(1), selector: &[], constraints: &constraints, env: &[], ports: &["rx0", "rx1"] });
    harness.arm_start(0).unwrap();
    let tx_domain = harness.clocks_of("mock/tx/s0")[0].domain;
    // D14: a burst names its transmit stream only (note 47 stage 2: no Run-time update names a stream).
    harness.push(burst("mock/tx/s0", tx_domain, 3_000, 100));
    harness.step(1).unwrap();
    assert_eq!(harness.rejected(), Vec::<String>::new());
    // The wrong destinations: the device for a burst, a receive stream for one, a stream
    // number the instance does not have, and the device for `start_rx`.
    harness.push(burst("mock", tx_domain, 3_100, 100));
    harness.push(burst("mock/rx/s0", tx_domain, 3_200, 100));
    harness.push(stop("mock/rx/s9"));
    harness.push(start_rx("mock", None));
    harness.step(2).unwrap();
    let reasons = harness.rejected();
    assert_eq!(reasons.len(), 4, "{reasons:?}");
    assert!(reasons[0].starts_with("MR-16:") && reasons[1].starts_with("MR-16:"));
    assert!(reasons[2].starts_with("MR-25: Stop target is not this device or its stream"));
    assert!(reasons[3].starts_with("MR-29: Action `command` is not supported"));
    // A `Stop` of one stream stops it alone: stream 1's clock ends and stream 0 keeps
    // publishing; `start_rx` on stream 1's node starts it again.
    let mut harness = built(Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(0), selector: &[], constraints: &constraints[..1], env: &[], ports: &["rx0", "rx1"] });
    harness.arm_start(0).unwrap();
    harness.push(stop("mock/rx/s1"));
    harness.step(2_500_000).unwrap();
    let first = harness.clocks_of("mock/rx/s1");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].ended_at.unwrap().ticks_in(ROOT).unwrap(), 2_500_000);
    assert_eq!(harness.clocks_of("mock/rx/s0").len(), 1);
    assert!(harness.clocks_of("mock/rx/s0")[0].ended_at.is_none());
    harness.blocks("rx0");
    harness.blocks("rx1");
    harness.step(9_000_000).unwrap();
    assert!(!harness.blocks("rx0").is_empty());
    assert!(harness.blocks("rx1").is_empty());
    harness.push(start_rx("mock/rx/s1", Some(10_000_000)));
    harness.step(10_000_000).unwrap();
    harness.step(19_000_000).unwrap();
    let restarted = harness.clocks_of("mock/rx/s1");
    assert_eq!(restarted.len(), 2);
    assert_eq!(restarted[1].origin.ticks_in(ROOT).unwrap(), 10_000_000);
    assert!(!harness.blocks("rx1").is_empty());
}

#[test]
fn mr_7_each_receive_port_takes_its_own_links() {
    // MR-7 step 7: the one-Block-link rule is each port's own, not the instance's. Two
    // ports with one `Block` link each are admitted; two `Block` links on one port are
    // refused (the refusal is the stream's, RM-38).
    let links = [("rx0", BackPressure::Block, 1), ("rx1", BackPressure::Block, 1)];
    let ok = harness_links(
        Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &[("radio.rx.c1.stream", eq(Scalar::from(1)))], env: &[], ports: &[] },
        &links,
    );
    assert!(ok.is_ok(), "{:?}", ok.err().map(|error| error.message));
    let refused = [("rx0", BackPressure::Block, 1), ("rx0", BackPressure::Block, 1), ("rx0", BackPressure::DropOldest, 1)];
    let why = harness_links(
        Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &[("radio.rx.c1.stream", eq(Scalar::from(1)))], env: &[], ports: &[] },
        &refused,
    )
    .err()
    .expect("a Block link beside another on one port")
    .message;
    assert_eq!(why, "RM-38: a Block link must be its receive stream's only link");
    // A link on a port whose stream holds no channel is kept, and the stream begins no
    // segment: the same as the current keys' `rx.channels = 0` with a link (RM-21, MR-7).
    let mut idle = built(Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(0), selector: &[], constraints: &[], env: &[], ports: &["rx0", "rx1"] });
    idle.arm_start(0).unwrap();
    idle.step(9_000_000).unwrap();
    assert!(!idle.blocks("rx0").is_empty());
    assert!(idle.blocks("rx1").is_empty());
    assert_eq!(idle.clocks_of("mock/rx/s1").len(), 0);
}

#[test]
fn mr_31_a_layout_instance_joins_simulation_channel() {
    let env = [("sim.channel", serde_json::json!({ "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] }))];
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let (waveform, bytes) = waveform_values(&vec![(0.5, 0.0); 100]);
    let mut harness = built_with_inputs(
        Layout { profile: "ideal", id: "mock", rx: count(1), tx: count(1), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(0).unwrap();
    assert_eq!(harness.mock.instance().fidelity.rf, ezsdr_kernel::module_api::RfFidelity::ImpairmentModel);
    let tx = harness.clocks_of("mock/tx/s0")[0].domain;
    harness.push(burst_with_waveform("mock/tx/s0", tx, 1_000, waveform));
    harness.step(0).unwrap();
    harness.step(10_000_000).unwrap();
    let heard: usize = harness.blocks("rx0").iter().map(|block| (0..block.header().len as usize).filter(|&sample| block_sample(block, 0, sample) != (0.0, 0.0)).count()).sum();
    assert_eq!(heard, 100);
}

#[test]
fn mr_31_a_coupling_names_logical_channels_across_devices() {
    // CH-1, MR-31: a coupling names a logical channel, never a device. With `devices: 2`, transmit c0 (device 0) into receive c1 (device 1) is heard on c1 and not on c0.
    let constraints = [
        ("radio.rx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.c1.stream", eq(Scalar::from(1))),
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.rx.s1.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
    ];
    let env = [("sim.channel", serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":1,"gain_db":0.0,"delay_ns":0}]}))];
    let (waveform, bytes) = waveform_values(&vec![(0.5, 0.0); 100]);
    let devices = [("devices", count(2))];
    let mut harness = built_with_inputs(
        Layout {
            profile: "x3xx",
            id: "mock",
            rx: elements(&["0:A:ubx:0", "1:A:ubx:0"]),
            tx: elements(&["0:A:ubx:0", "1:A:ubx:0"]),
            selector: &devices,
            constraints: &constraints,
            env: &env,
            ports: &["rx0", "rx1"],
        },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(T0).unwrap();
    harness.step(T0 + 2_100_001).unwrap();
    let origin = T0 + 20_000_000;
    let tx = harness.clocks_of("mock/tx/s0").last().unwrap().domain;
    harness.push(burst_with_waveform("mock/tx/s0", tx, origin / 500, waveform));
    harness.step(T0 + 10_000_000).unwrap();
    harness.step(origin + 10_000_000).unwrap();
    let heard = |blocks: &[BlockRef]| blocks.iter().map(|block| (0..block.header().len as usize).filter(|&sample| block_sample(block, 0, sample) != (0.0, 0.0)).count()).sum::<usize>();
    let (on_c0, on_c1) = (harness.blocks("rx0"), harness.blocks("rx1"));
    assert!(!on_c0.is_empty() && !on_c1.is_empty(), "both receive streams delivered blocks");
    assert_eq!((heard(&on_c0), heard(&on_c1)), (0, 100), "the transmission reaches receive c1 only");
}

#[test]
fn mr_19_a_refusal_on_rx1_names_its_own_stream_node() {
    // RM-38, MR-28: the event's source is the stream node of the port whose link is full, and the
    // other stream keeps its gapless blocks.
    let mut harness = harness_links(
        Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &[("radio.rx.c1.stream", eq(Scalar::from(1)))], env: &[], ports: &["rx0"] },
        &[("rx1", BackPressure::Block, 1)],
    )
    .unwrap_or_else(|error| panic!("prepare: {error}"));
    harness.arm_start(T0).unwrap();
    harness.step(T0 + 1_999_001).unwrap();
    // Both streams' block 0 were accepted; rx1's one-slot link is now full and its next block discarded.
    harness.step(T0 + 3_999_001).unwrap();
    let events = harness.events();
    let links: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).collect();
    assert_eq!(links.len(), 1, "one event, from the port whose link is full");
    assert_eq!(links[0].source, node_src("mock/rx/s1"));
    assert_eq!(links[0].time, TimePoint::new(harness.clocks_of("mock/rx/s1")[0].domain, 2_000));
    assert!(events.iter().all(|event| event.source != node_src("mock/rx/s0")), "no event names rx0's node");
    let fast = harness.headers("rx0");
    assert_eq!(fast.iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len)).collect::<Vec<_>>(), [(0, 2_000), (2_000, 2_000)]);
    assert!(fast.iter().all(|header| header.flags == BlockFlags::NONE && header.lost.is_none()), "rx0's blocks stay gapless: {fast:?}");
}

#[test]
fn mr_21_a_fault_cuts_the_lowest_running_receive_stream() {
    // Two receive streams both running: the instance's fault cuts the lowest-numbered one
    // (D5), and the other stream's blocks stay contiguous.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = built(Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0", "rx1"] });
    harness.arm_start(T0).unwrap();
    harness.step(T0 + (1_000 + gap_samples() + 1_999) * 1_000 + 1).unwrap();
    let faults = harness.section("faults");
    assert_eq!(faults.len(), 1);
    assert_eq!((faults[0]["applied"].clone(), faults[0]["lost"].clone()), (serde_json::json!(true), serde_json::json!(gap_samples())));
    let fast = harness.headers("rx0");
    let restarted = fast.iter().find(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() == 1_000 + gap_samples()).expect("the restarted block");
    assert!(restarted.flags.contains(BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED));
    let overflows: Vec<_> = harness
        .events()
        .into_iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW)
        .map(|event| (event.source.clone(), RxOverflowPayload::from_payload(&event.payload).unwrap().lost))
        .collect();
    assert_eq!(overflows, [(node_src("mock/rx/s0"), gap_samples() as u64)]);
    let slow = harness.headers("rx1");
    assert!(!slow.is_empty(), "the unaffected stream delivered blocks");
    assert!(slow.iter().all(|header| !header.flags.contains(BlockFlags::GAP_BEFORE)));
    // The lowest stream is not running there: the fault cuts the one that is.
    let mut alone =
        built(Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &[("radio.rx.c1.stream", eq(Scalar::from(1)))], env: &env, ports: &["rx1"] });
    // A sequence error cuts the same stream: `block_len` samples lost, the next block
    // carrying `SEQ_DISCONTINUITY` and not `RESTARTED` (MR-22).
    let sequence = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_sequence_error", "target": "radio" }]))];
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let mut lost = built(Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &sequence, ports: &["rx0", "rx1"] });
    lost.arm_start(T0).unwrap();
    lost.step(T0 + 5_000_000).unwrap();
    let faults = lost.section("faults");
    assert_eq!((faults[0]["applied"].clone(), faults[0]["lost"].clone()), (serde_json::json!(true), serde_json::json!(2_000)));
    let fast = lost.headers("rx0");
    // The loss is `k_f`'s sample 1 000 through 2 999: the next block begins at 3 000.
    let after = fast.iter().find(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() == 3_000).expect("the block after the loss");
    assert!(after.flags.contains(BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY));
    assert!(!after.flags.contains(BlockFlags::RESTARTED));
    let slow = lost.headers("rx1");
    assert!(!slow.is_empty(), "the unaffected stream delivered blocks");
    assert!(slow.iter().all(|header| !header.flags.contains(BlockFlags::SEQ_DISCONTINUITY | BlockFlags::GAP_BEFORE)));
    alone.arm_start(T0).unwrap();
    alone.step(T0 + (1_000 + gap_samples() + 1_999) * 1_000 + 1).unwrap();
    let faults = alone.section("faults");
    assert_eq!((faults[0]["applied"].clone(), faults[0]["lost"].clone()), (serde_json::json!(true), serde_json::json!(gap_samples())));
    let slow = alone.headers("rx1");
    let restarted = slow.iter().find(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() == 1_000 + gap_samples()).expect("the restarted block");
    assert!(restarted.flags.contains(BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED));
    // The overflow travels on the handle of the stream the fault cut (MR-37, MR-28).
    let overflows: Vec<_> = alone.events().into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).map(|event| event.source.clone()).collect();
    assert_eq!(overflows, [node_src("mock/rx/s1")]);
}

/// T19 (OVR A2): a stream of two channels loses the same G + w as one of one: the receive wait has no channel parameter. The real second channel's packet wait (up to one more packet
/// interval, Fable M1) is not modelled and stays INFERRED (KL-15).
#[test]
fn mr_21_a_two_channel_stream_loses_the_same_bound() {
    let constraints = [("radio.rx.c2.stream", eq(Scalar::from(0)))];
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = built(Layout { profile: "x3xx", id: "mock", rx: mixed(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] });
    harness.arm_start(T0).unwrap();
    harness.step(T0 + (1_000 + gap_samples() + 1_999) * 1_000 + 1).unwrap();
    let faults = harness.section("faults");
    assert_eq!((faults[0]["applied"].clone(), faults[0]["lost"].clone()), (serde_json::json!(true), serde_json::json!(144_996)));
    let headers = harness.headers("rx0");
    let restarted = headers.iter().find(|header| header.flags.contains(BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED)).expect("the restarted block");
    assert_eq!((restarted.channels, restarted.first_sample_time.ticks_in(restarted.first_sample_time.domain()).unwrap(), restarted.lost), (2, 145_996, Some(144_996)));
}

#[test]
fn mr_21_a_cut_at_the_faults_instant_comes_before_the_fault() {
    // RM-25: a `Stop` Action received at `f` cuts stream 0 at `f` before the overrun at `f`, so the overrun lands on stream 1, which still records.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = built(Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0", "rx1"] });
    harness.arm_start(T0).unwrap();
    harness.step(T0 + 999_999).unwrap();
    harness.push(stop("mock/rx/s0"));
    harness.step(T0 + 1_000_000).unwrap();
    harness.step(T0 + (1_000 + gap_samples() + 1_999) * 1_000 + 1).unwrap();
    let faults = harness.section("faults");
    assert_eq!((faults[0]["applied"].clone(), faults[0]["lost"].clone()), (serde_json::json!(true), serde_json::json!(gap_samples())));
    let sources: Vec<_> = harness.events().into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).map(|event| event.source.clone()).collect();
    assert_eq!(sources, [node_src("mock/rx/s1")], "the overrun is stream 1's");
    assert!(harness.headers("rx0").iter().all(|header| !header.flags.contains(BlockFlags::GAP_BEFORE)), "stream 0 was cut, not overrun");
}

#[test]
fn mr_21_a_stop_in_a_later_round_does_not_revise_the_processed_fault() {
    // RM-25's limit: the round at `f` processes the overrun (stream 0 is the lowest running), and a second round at the same `f` brings stream 0's `Stop`: the overrun stays stream 0's.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = built(Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0", "rx1"] });
    harness.arm_start(T0).unwrap();
    harness.step(T0 + 1_000_000).unwrap();
    harness.push(stop("mock/rx/s0"));
    harness.step(T0 + 1_000_000).unwrap();
    harness.step(T0 + (1_000 + gap_samples() + 1_999) * 1_000 + 1).unwrap();
    let faults = harness.section("faults");
    assert_eq!((faults[0]["applied"].clone(), faults[0]["lost"].clone()), (serde_json::json!(true), serde_json::json!(gap_samples())));
    let sources: Vec<_> = harness.events().into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).map(|event| event.source.clone()).collect();
    // Stream 0 is cut at `f`, the sample its overrun began at, so it reports no loss; stream 1, which a revised fault would have hit, is untouched.
    assert!(sources.is_empty(), "no stream reports a loss");
    assert!(harness.headers("rx1").iter().all(|header| !header.flags.contains(BlockFlags::GAP_BEFORE)), "the overrun is not stream 1's");
}

#[test]
fn mr_21_a_fault_cuts_the_lowest_running_receive_stream_across_two_devices() {
    // MR-21 with `devices: 2` and one receive stream on each device, device 1 holding the lower-numbered stream (c0): the fault cuts the lowest running stream, not the lowest device, and the
    // other stream keeps delivering contiguous samples across it.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let devices = [("devices", count(2))];
    let mut harness = built(Layout {
        profile: "x3xx",
        id: "mock",
        rx: elements(&["1:A:ubx:0", "0:A:ubx:0"]),
        tx: elements(&["0:A:ubx:0"]),
        selector: &devices,
        constraints: &constraints,
        env: &env,
        ports: &["rx0", "rx1"],
    });
    harness.arm_start(T0).unwrap();
    // The link keeps 64 blocks, so the ports are drained in 20 ms stages.
    let end = T0 + (1_000 + gap_samples() + 1_999) * 1_000 + 1;
    let (mut cut, mut kept, mut at) = (Vec::new(), Vec::new(), T0);
    while at < end {
        at = (at + 20_000_000).min(end);
        harness.step(at).unwrap();
        cut.extend(harness.headers("rx0"));
        kept.extend(harness.headers("rx1"));
    }
    let faults = harness.section("faults");
    assert_eq!((faults[0]["applied"].clone(), faults[0]["lost"].clone()), (serde_json::json!(true), serde_json::json!(gap_samples())));
    assert!(cut.iter().any(|header| header.flags.contains(BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED)), "stream 0 (device 1) restarted");
    let overflows: Vec<_> = harness.events().into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).map(|event| event.source.clone()).collect();
    assert_eq!(overflows, [node_src("mock/rx/s0")]);
    // Stream 1 (device 0) is one run of blocks from sample 0 to past the fault's restart, no gap.
    let tick = |header: &BlockHeader| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap();
    assert_eq!(tick(&kept[0]), 0);
    assert!(kept.windows(2).all(|pair| tick(&pair[1]) == tick(&pair[0]) + i64::from(pair[0].len)), "contiguous sample indices: {kept:?}");
    assert!(kept.iter().all(|header| !header.flags.contains(BlockFlags::GAP_BEFORE)), "{kept:?}");
    let last = kept.last().unwrap();
    assert!(tick(last) + i64::from(last.len) > 1_000 + gap_samples(), "stream 1 delivered past the restart: {kept:?}");
}

#[test]
fn mr_28_a_layout_instance_s_events_name_their_stream_node() {
    // A late or refused burst's TIME_ERROR names the transmit stream that received it, and
    // a receive overflow names the receive stream (MR-28).
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut harness = built(Layout { profile: "ideal", id: "mock", rx: count(1), tx: count(1), selector: &[], constraints: &constraints, env: &[], ports: &["rx0"] });
    harness.arm_start(0).unwrap();
    let tx_domain = harness.clocks_of("mock/tx/s0")[0].domain;
    // `drop_and_flag` with no lead on a target already past: one TIME_ERROR on the transmit
    // stream's node.
    harness.push(Action::TxBurst {
        target: tgt("mock/tx/s0"),
        waveform: waveform(100, 1).into(),
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(tx_domain, 0)),
        requested_at: None,
        late_policy: LatePolicy::DropAndFlag,
        metadata: BTreeMap::new(),
    });
    harness.step(10).unwrap();
    let errors: Vec<EventSource> = harness.events().into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).map(|event| event.source.clone()).collect();
    assert_eq!(errors, [node_src("mock/tx/s0")]);
}

#[test]
fn mr_30_two_layout_mocks_one_seed_identical_output() {
    let selector = [("block_len_jitter", Value::from(true)), ("rx_test_pattern", Value::from("ramp".to_owned()))];
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let env = [("sim.seed", serde_json::json!(7))];
    let build = || built(Layout { profile: "x3xx", id: "mock", rx: mixed(), tx: elements(&["0:A:ubx:0"]), selector: &selector, constraints: &constraints, env: &env, ports: &["rx0", "rx1"] });
    let (mut left, mut right) = (build(), build());
    left.arm_start(T0).unwrap();
    right.arm_start(T0).unwrap();
    left.step(T0 + 25_000_000).unwrap();
    right.step(T0 + 25_000_000).unwrap();
    let headers = |harness: &Harness, port: &str| harness.blocks(port).iter().map(|block| block.header().clone()).collect::<Vec<_>>();
    let (left_rx0, right_rx0) = (headers(&left, "rx0"), headers(&right, "rx0"));
    let (left_rx1, right_rx1) = (headers(&left, "rx1"), headers(&right, "rx1"));
    assert!(!left_rx0.is_empty() && !left_rx1.is_empty());
    assert_eq!(left_rx0, right_rx0);
    assert_eq!(left_rx1, right_rx1);
    assert_eq!(left.mock.instance().sections, right.mock.instance().sections);
    assert_eq!(left.events(), right.events());
    // A jittered layout stream draws from its own generator stream, so its lengths differ
    // from the nominal 2 000, and two streams do not draw one sequence (MR-12).
    assert!(left_rx0.iter().any(|header| header.len != 2_000), "{:?}", left_rx0.iter().map(|header| header.len).collect::<Vec<_>>());
    let prefix = |headers: &[BlockHeader]| headers.iter().take(4).map(|header| header.len).collect::<Vec<_>>();
    assert_ne!(prefix(&left_rx0), prefix(&left_rx1));
}

#[test]
fn mr_25_a_device_stop_stops_every_layout_stream() {
    // MR-29, D14: a `Stop` of `<device>` is every stream's. Both receive streams are cut at
    // its instant and both transmit streams lose their held bursts (RM-16, MR-25).
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1))), ("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(1)))];
    let mut harness = built(Layout {
        profile: "x3xx",
        id: "mock",
        rx: elements(&["0:A:ubx:0", "0:B:basic_rx:0"]),
        tx: elements(&["0:A:ubx:0", "0:B:basic_tx:0"]),
        selector: &[],
        constraints: &constraints,
        env: &[],
        ports: &["rx0", "rx1"],
    });
    harness.arm_start(T0).unwrap();
    let now = T0 + 10_000_000;
    harness.push(burst("mock/tx/s0", harness.clocks_of("mock/tx/s0")[0].domain, 3_000_000, 10));
    harness.push(burst("mock/tx/s1", harness.clocks_of("mock/tx/s1")[0].domain, 3_000_000, 10));
    harness.push(stop("mock"));
    harness.step(now).unwrap();
    let reasons = harness.rejected();
    assert_eq!(reasons.len(), 2, "{reasons:?}");
    assert!(reasons.iter().all(|reason| reason.starts_with("MR-25: cancelled by stop")), "{reasons:?}");
    for path in ["mock/rx/s0", "mock/rx/s1"] {
        let clocks = harness.clocks_of(path);
        assert_eq!(clocks.len(), 1, "{path}");
        assert_eq!(clocks[0].ended_at.map(|at| at.ticks_in(ROOT).unwrap()), Some(now), "{path}");
    }
    // Nothing is published after the stop.
    harness.blocks("rx0");
    harness.blocks("rx1");
    harness.step(now + 100_000_000).unwrap();
    assert!(harness.blocks("rx0").is_empty() && harness.blocks("rx1").is_empty());
}

#[test]
fn mr_20_a_lost_device_stops_every_layout_stream() {
    // MR-20: a device loss stops every stream of the instance: both receive streams end at
    // the loss's instant and both transmit streams lose their held bursts.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1))), ("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(1)))];
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "device_lost", "target": "radio" }]))];
    let mut harness = built(Layout {
        profile: "x3xx",
        id: "mock",
        rx: elements(&["0:A:ubx:0", "0:B:basic_rx:0"]),
        tx: elements(&["0:A:ubx:0", "0:B:basic_tx:0"]),
        selector: &[],
        constraints: &constraints,
        env: &env,
        ports: &["rx0", "rx1"],
    });
    harness.arm_start(T0).unwrap();
    harness.push(burst("mock/tx/s0", harness.clocks_of("mock/tx/s0")[0].domain, 3_000_000, 10));
    harness.push(burst("mock/tx/s1", harness.clocks_of("mock/tx/s1")[0].domain, 3_000_000, 10));
    harness.step(T0).unwrap();
    let lost = T0 + 1_000_000;
    let error = harness.step(lost).expect_err("the device is lost");
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    let reasons = harness.rejected();
    assert_eq!(reasons.len(), 2, "{reasons:?}");
    assert!(reasons.iter().all(|reason| reason.starts_with("MR-20: device lost")), "{reasons:?}");
    for path in ["mock/rx/s0", "mock/rx/s1"] {
        let clocks = harness.clocks_of(path);
        assert_eq!(clocks.len(), 1, "{path}");
        assert_eq!(clocks[0].ended_at.map(|at| at.ticks_in(ROOT).unwrap()), Some(lost), "{path}");
    }
}

#[test]
fn mr_16_each_transmit_stream_is_judged_by_its_own_channel_count() {
    // MR-16, MR-13, RM-3: a burst is judged against its own stream's set, so one waveform is
    // another length on another stream, and a size that is no whole sample on one is one on
    // the other.
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c1.stream", eq(Scalar::from(0))),
        ("radio.tx.c2.stream", eq(Scalar::from(1))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.tx.s1.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
    ];
    let mut harness = built(Layout { profile: "ideal", id: "mock", rx: count(1), tx: count(3), selector: &[], constraints: &constraints, env: &[], ports: &["rx0"] });
    harness.arm_start(0).unwrap();
    let (s0, s1) = (harness.clocks_of("mock/tx/s0")[0].domain, harness.clocks_of("mock/tx/s1")[0].domain);
    // Stream 0 holds channels 0 and 1, stream 1 channel 2 (RM-30). 400 bytes is 25 samples
    // on the two-channel stream and 50 on the one-channel one; 24 bytes is 3 and no whole
    // sample.
    harness.push(burst("mock/tx/s0", s0, 3_000, 50));
    harness.push(burst("mock/tx/s1", s1, 6_000, 50));
    harness.push(burst("mock/tx/s0", s0, 9_000, 3));
    harness.push(burst("mock/tx/s1", s1, 9_000, 3));
    harness.step(0).unwrap();
    harness.step(10_000_000).unwrap();
    let reasons = harness.rejected();
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert!(reasons[0].starts_with("MR-16: target, clock, waveform size"), "{reasons:?}");
    let samples: Vec<i64> = harness.section("bursts").iter().map(|row| row["samples"].as_i64().unwrap()).collect();
    assert_eq!(samples, [25, 50, 3]);
}

#[test]
fn mr_32_a_layout_transmit_path_delay_silences_samples_before_the_antenna() {
    let constraints = [
        ("radio.rx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
    ];
    let env = [("sim.channel", serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0}]}))];
    let (waveform, bytes) = waveform_values(&vec![(HALF, 0.0); 100]);
    let mut harness = built_with_inputs(
        Layout { profile: "x3xx", id: "mock", rx: elements(&["0:A:ubx:0"]), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(T0).unwrap();
    harness.step(T0 + 2_100_001).unwrap();
    let now = T0 + 10_000_000;
    // The burst starts 10 ms ahead on the transmit clock the Session asked for: sample T0 + 20 ms at 2 Msps.
    let origin = T0 + 20_000_000;
    let tx = harness.clocks_of("mock/tx/s0").last().unwrap().domain;
    harness.push(burst_with_waveform("mock/tx/s0", tx, origin / 500, waveform));
    harness.step(now).unwrap();
    harness.step(origin + 1_000_001).unwrap();
    assert_eq!(harness.section("bursts")[0]["target"]["ticks"], origin / 500);
    let rx = harness.clocks_of("mock/rx/s0").into_iter().next().unwrap();
    let first = match harness.clocks.convert(TimePoint::new(ROOT, origin), rx.domain).unwrap() {
        ezsdr_kernel::time::Converted::Exact { point } => point.ticks_in(rx.domain).unwrap(),
        ezsdr_kernel::time::Converted::Inexact { .. } => panic!("the RX clock shares the TX segment's lattice"),
    };
    let block = harness
        .blocks("rx0")
        .into_iter()
        .find(|block| block.header().first_sample_time.domain() == rx.domain && block.header().first_sample_time.ticks_in(rx.domain).unwrap() == first)
        .expect("the RX stream publishes at the aligned TX origin");
    assert_eq!(
        match harness.clocks.convert(block.header().first_sample_time, ROOT).unwrap() {
            ezsdr_kernel::time::Converted::Exact { point } => point.ticks_in(ROOT).unwrap(),
            ezsdr_kernel::time::Converted::Inexact { .. } => panic!("the RX sample is on the TX origin"),
        },
        origin
    );
    for sample in 0..45 {
        assert_eq!(block_sample(&block, 0, sample), (0.0, 0.0), "sample {sample} precedes the antenna arrival");
    }
    let (re, im) = block_sample(&block, 0, 45);
    // The LO phase is random (x3xx), so no exact code is independent of the draw; the receive quantization moves each component by at most half a step,
    // h = 0.5 / 32767 = 1.53e-5, so the magnitude by at most sqrt(2) h = 2.16e-5 (2.2e-5 with float slack).
    assert!((f64::from(re).hypot(f64::from(im)) - f64::from(HALF)).abs() < 2.2e-5, "sample 45 is TX sample 0 at the antenna: {re}+{im}i");
}

#[test]
fn mr_33_layout_gain_and_frequency_timelines_are_per_logical_channel() {
    // The gains and frequencies are asked at the start, one pair per logical channel.
    let mut constraints = vec![("radio.rx.c1.stream", eq(Scalar::from(1))), ("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(1)))];
    for (name, value) in [
        ("radio.tx.c0.gain_db", 6.0),
        ("radio.rx.c0.gain_db", -6.0),
        ("radio.tx.c0.frequency_hz", 100.0),
        ("radio.rx.c0.frequency_hz", 100.0),
        ("radio.tx.c1.gain_db", 0.0),
        ("radio.rx.c1.gain_db", 6.0),
        ("radio.tx.c1.frequency_hz", 200.0),
        ("radio.rx.c1.frequency_hz", 200.0),
    ] {
        constraints.push((name, eq(Scalar::try_from(value).unwrap())));
    }
    let env = [(
        "sim.channel",
        serde_json::json!({"couplings":[
            {"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0},
            {"tx":"radio","tx_channel":1,"rx":"radio","rx_channel":1,"gain_db":0.0,"delay_ns":0}
        ]}),
    )];
    let (waveform, bytes) = waveform_values(&vec![(0.5, 0.0); 100]);
    let mut harness = built_with_inputs(
        Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(2), selector: &[], constraints: &constraints, env: &env, ports: &["rx0", "rx1"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(0).unwrap();
    let (tx0, tx1) = (harness.clocks_of("mock/tx/s0")[0].domain, harness.clocks_of("mock/tx/s1")[0].domain);
    harness.push(burst_with_waveform("mock/tx/s0", tx0, 0, waveform.clone()));
    harness.push(burst_with_waveform("mock/tx/s1", tx1, 0, waveform));
    harness.step(0).unwrap();
    harness.step(2_000_001).unwrap();
    let rx0 = harness.blocks("rx0").into_iter().next().unwrap();
    let rx1 = harness.blocks("rx1").into_iter().next().unwrap();
    let (r0, i0) = block_sample(&rx0, 0, 0);
    let (r1, i1) = block_sample(&rx1, 0, 0);
    // The sent 0.5 is code 16384 (HALF); channel 0's gains cancel, so its code stays 16384 = 0x3f000100; channel 1's receive gain +6 dB gives
    // 16384 * 10^(6/20) * fl32(1/32767) cast to f32, times 32767 and rounded to even: code 32690 = 0x3f7f65ff (numpy float32).
    assert_eq!((r0.to_bits(), i0.to_bits()), (0x3f00_0100, 0), "{r0}+{i0}i");
    assert_eq!((r1.to_bits(), i1.to_bits()), (0x3f7f_65ff, 0), "{r1}+{i1}i");
    assert!(harness.rejected().is_empty());
}

#[test]
fn mr_34_ideal_layout_channels_are_deterministic_and_reproduce_with_the_seed() {
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let env = [("sim.seed", serde_json::json!(42)), ("sim.channel", serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0}]}))];
    let (waveform, bytes) = waveform_values(&vec![(QUARTER, 0.0); 100]);
    let build = || {
        built_with_inputs(
            Layout { profile: "ideal", id: "mock", rx: count(1), tx: count(1), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] },
            BTreeMap::from([(waveform.hash.clone(), bytes.clone())]),
        )
    };
    let run = |mut harness: Harness| {
        harness.arm_start(0).unwrap();
        let domain = harness.clocks_of("mock/tx/s0")[0].domain;
        harness.push(burst_with_waveform("mock/tx/s0", domain, 0, waveform.clone()));
        harness.step(0).unwrap();
        harness.step(1_999_001).unwrap();
        let block = harness.blocks("rx0").into_iter().next().unwrap();
        (block.header().clone(), block.host_bytes().unwrap().to_vec(), harness.mock.instance().sections.clone(), harness.events())
    };
    let left = run(build());
    let right = run(build());
    assert_eq!(left, right);
    assert_eq!((f32::from_le_bytes(left.1[0..4].try_into().unwrap()), f32::from_le_bytes(left.1[4..8].try_into().unwrap())), (QUARTER, 0.0));
}

/// The sample index of `clock` at root instant `tick`.
fn sample_of(clock: &SampleClockRecord, tick: i64) -> i64 {
    let ratio = clock.root_ticks_per_tick;
    i64::try_from(i128::from(tick - clock.origin.ticks_in(ROOT).unwrap()) * i128::from(ratio.den()) / i128::from(ratio.num())).unwrap()
}

/// The channel-0 sample a block of `clock` carries at root instant `tick`.
fn heard(blocks: &[BlockRef], clock: &SampleClockRecord, tick: i64) -> (f32, f32) {
    heard_channel(blocks, clock, tick, 0)
}

/// The sample of block channel `channel` a block of `clock` carries at root instant `tick`.
fn heard_channel(blocks: &[BlockRef], clock: &SampleClockRecord, tick: i64, channel: usize) -> (f32, f32) {
    let index = sample_of(clock, tick);
    let block = blocks
        .iter()
        .find(|block| {
            let header = block.header();
            header.first_sample_time.domain() == clock.domain && {
                let first = header.first_sample_time.ticks_in(clock.domain).unwrap();
                (first..first + header.len as i64).contains(&index)
            }
        })
        .expect("a block holds the instant");
    let first = block.header().first_sample_time.ticks_in(clock.domain).unwrap();
    block_sample(block, channel, (index - first) as usize)
}

/// One receive-side sc16 quantization (RM-2) is off by at most half a step per component, `0.5 / 32767 = 1.53e-5`; 1.6e-5 holds with float slack
/// (the waveforms are on the grid, so the transmit side adds nothing, and before S5 the Mock adds nothing at all).
const NEAR_BOUND: f32 = 1.6e-5;

#[track_caller]
fn assert_near(actual: (f32, f32), expected: (f32, f32)) {
    assert!((actual.0 - expected.0).abs() < NEAR_BOUND && (actual.1 - expected.1).abs() < NEAR_BOUND, "{actual:?} != {expected:?}");
}

#[test]
fn mr_34_a_layout_deterministic_channel_keeps_its_phase_and_coherence_through_entry() {
    // An `ideal` channel is deterministic: an entry takes no untimed phase and stays coherent.
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let env = [("sim.seed", serde_json::json!(7)), ("sim.channel", serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0}]}))];
    let (waveform, bytes) = waveform_values(&vec![(QUARTER, 0.0); 100_000]);
    let mut harness = built_with_inputs(
        Layout { profile: "ideal", id: "mock", rx: count(1), tx: count(1), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(0).unwrap();
    let tx = harness.clocks_of("mock/tx/s0")[0].domain;
    harness.push(burst_with_waveform("mock/tx/s0", tx, 0, waveform));
    harness.step(0).unwrap();
    harness.step(2_000_001).unwrap();
    let first = harness.clocks_of("mock/rx/s0")[0].clone();
    harness.step(5_000_000).unwrap();
    harness.push(stop("mock/rx/s0"));
    harness.step(6_000_001).unwrap();
    harness.push(start_rx("mock/rx/s0", Some(8_000_000)));
    harness.step(7_000_000).unwrap();
    harness.step(8_000_001).unwrap();
    harness.step(30_000_000).unwrap();
    assert_eq!(harness.rejected(), Vec::<String>::new(), "the Stop and `start_rx` are accepted");
    assert_eq!(harness.clocks_of("mock/rx/s0").len(), 2, "the entry is a new receive clock");
    let entered = harness.clocks_of("mock/rx/s0").last().unwrap().clone();
    let origin = entered.origin.ticks_in(ROOT).unwrap();
    let blocks = harness.blocks("rx0");
    assert_eq!(heard(&blocks, &first, 100_000), (QUARTER, 0.0));
    assert_eq!(heard(&blocks, &entered, origin + 100_000), (QUARTER, 0.0));
    let segments = harness.section("segments");
    let row = segments.iter().find(|row| row["direction"] == "rx" && row["stream"] == 0 && row["origin"]["ticks"] == origin).unwrap();
    let coherence = row["coherence"].as_array().unwrap();
    assert_eq!(coherence.first().unwrap()["basis"], "deterministic");
    assert_eq!(coherence.first().unwrap()["valid"], true);
}

#[test]
fn mr_34_a_layout_unlinked_receive_stream_takes_no_untimed_tune() {
    // Receive stream 1 has no link and holds channel 1. Its enable takes no untimed tune and leaves
    // nothing; the enable of stream 0 after it retunes channel 0 untimed.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let env = [("sim.seed", serde_json::json!(7)), ("sim.channel", serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0}]}))];
    let (waveform, bytes) = waveform_values(&vec![(HALF, 0.0); 150_000]);
    let mut harness = built_with_inputs(
        Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(T0).unwrap();
    let tx = harness.clocks_of("mock/tx/s0")[0].domain;
    harness.push(burst_with_waveform("mock/tx/s0", tx, 2_000_000, waveform));
    harness.step(0).unwrap();
    harness.step(T0 + 2_100_001).unwrap();
    let mut lo = ezsdr_sim::SimRng::new(7, "mock/lo");
    let (_, _, tx_phase) = (phase(&mut lo), phase(&mut lo), phase(&mut lo));
    harness.push(start_rx("mock/rx/s1", Some(T0 + 3_000_000)));
    harness.step(T0 + 3_000_000).unwrap();
    // The Stop and the restart are booked in one step and the next step passes the restart's origin (after the stop's start lead), so the line still holds the stopped segment when the restart is tuned (a step's end
    // prune, #145, would hand it back): the untimed tune takes the channels of the restart's segment, not those the earlier one held.
    harness.push(stop("mock/rx/s0"));
    harness.push(start_rx("mock/rx/s0", Some(T0 + 8_000_000)));
    harness.step(T0 + 6_000_000).unwrap();
    harness.step(T0 + 100_000_000).unwrap();
    assert_eq!(harness.clocks_of("mock/rx/s0").len(), 2);
    let restarted = harness.clocks_of("mock/rx/s0").last().unwrap().clone();
    let origin = restarted.origin.ticks_in(ROOT).unwrap();
    harness.step(T0 + 106_000_000).unwrap();
    let blocks = harness.blocks("rx0");
    assert_near(heard(&blocks, &restarted, origin + 100_000), rotated(f64::from(HALF), tx_phase - tuned(0, origin)));
    assert_eq!(harness.rejected(), Vec::<String>::new());
    // The `start_rx` on the stream with no link was accepted and carries out nothing: no clock, no segment row (D14).
    assert!(harness.clocks_of("mock/rx/s1").is_empty(), "{:?}", harness.clocks_of("mock/rx/s1"));
    assert!(!harness.section("segments").iter().any(|row| row["direction"] == "rx" && row["stream"] == 1), "{:?}", harness.section("segments"));
}

#[test]
fn mr_25_a_stream_stop_leaves_another_transmit_stream_radiating() {
    // MR-25, D14: transmit streams share one channel plan; a `Stop` of `<device>/tx/s0` cuts that stream's segments and
    // withdraws only its own later ones, so stream 1's held burst, starting after the cut, is heard.
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(1)))];
    let env = [("sim.channel", serde_json::json!({"couplings":[{"tx":"radio","tx_channel":1,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0}]}))];
    let (waveform, bytes) = waveform_values(&vec![(HALF, 0.0); 10_000]);
    let mut harness = built_with_inputs(
        Layout { profile: "ideal", id: "mock", rx: count(1), tx: count(2), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(0).unwrap();
    let s1 = harness.clocks_of("mock/tx/s1")[0].domain;
    harness.push(burst_with_waveform("mock/tx/s1", s1, 5_000, waveform));
    harness.step(0).unwrap();
    harness.step(1_000_000).unwrap();
    harness.push(stop("mock/tx/s0"));
    harness.step(2_000_000).unwrap();
    harness.step(20_000_000).unwrap();
    let rx = harness.clocks_of("mock/rx/s0")[0].clone();
    let blocks = harness.blocks("rx0");
    assert_eq!(heard(&blocks, &rx, 6_000_000), (HALF, 0.0));
}

#[test]
fn mr_27_a_segment_row_holds_its_channel_order_and_its_end() {
    // MR-27: a segment's `channels` are in block order and its `ended_at` is the instant a `Stop` cut it.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(0)))];
    let mut harness = built(Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(1), selector: &[], constraints: &constraints, env: &[], ports: &["rx0"] });
    harness.arm_start(0).unwrap();
    harness.step(1_000_000).unwrap();
    harness.push(stop("mock/rx/s0"));
    harness.step(5_000_000).unwrap();
    harness.step(10_000_000).unwrap();
    let rows: Vec<_> = harness.section("segments").into_iter().filter(|row| row["direction"] == "rx" && row["stream"] == 0).collect();
    assert_eq!(rows[0]["channels"], serde_json::json!([0, 1]), "{rows:?}");
    assert_eq!(rows[0]["ended_at"]["ticks"].as_i64(), Some(5_000_000), "{rows:?}");
}

#[test]
fn mr_34_a_restart_redraws_each_random_channel_from_its_own_stream() {
    // MR-34: the untimed tune at a `start_rx` origin redraws every channel whose phase is not deterministic (CBX is
    // random), each from its own stream at the origin.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let env = [
        ("sim.seed", serde_json::json!(7)),
        (
            "sim.channel",
            serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0},{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":1,"gain_db":0.0,"delay_ns":0}]}),
        ),
    ];
    let (waveform, bytes) = waveform_values(&vec![(HALF, 0.0); 150_000]);
    let mut harness = built_with_inputs(
        Layout { profile: "x3xx", id: "mock", rx: elements(&["0:A:cbx:0", "0:B:cbx:0"]), tx: elements(&["0:A:cbx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(T0).unwrap();
    let tx = harness.clocks_of("mock/tx/s0")[0].domain;
    harness.push(burst_with_waveform("mock/tx/s0", tx, 2_000_000, waveform));
    harness.step(0).unwrap();
    harness.step(T0 + 2_100_001).unwrap();
    let mut lo = ezsdr_sim::SimRng::new(7, "mock/lo");
    let (_, _, tx_phase) = (phase(&mut lo), phase(&mut lo), phase(&mut lo));
    harness.push(stop("mock/rx/s0"));
    harness.step(T0 + 6_000_000).unwrap();
    harness.push(start_rx("mock/rx/s0", Some(T0 + 8_000_000)));
    harness.step(T0 + 7_000_000).unwrap();
    harness.step(T0 + 100_000_000).unwrap();
    let restarted = harness.clocks_of("mock/rx/s0").last().unwrap().clone();
    let origin = restarted.origin.ticks_in(ROOT).unwrap();
    harness.step(T0 + 106_000_000).unwrap();
    let blocks = harness.blocks("rx0");
    assert_near(heard_channel(&blocks, &restarted, origin + 100_000, 0), rotated(f64::from(HALF), tx_phase - tuned(0, origin)));
    assert_near(heard_channel(&blocks, &restarted, origin + 100_000, 1), rotated(f64::from(HALF), tx_phase - tuned(1, origin)));
}

#[test]
fn mr_34_two_streams_restarted_at_one_origin_draw_by_channel() {
    // MR-34: when two receive streams restart at one origin each channel takes its own stream's phase there.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let env = [
        ("sim.seed", serde_json::json!(7)),
        (
            "sim.channel",
            serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0},{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":1,"gain_db":0.0,"delay_ns":0}]}),
        ),
    ];
    let (waveform, bytes) = waveform_values(&vec![(HALF, 0.0); 150_000]);
    let mut harness = built_with_inputs(
        Layout { profile: "x3xx", id: "mock", rx: elements(&["0:A:cbx:0", "0:B:cbx:0"]), tx: elements(&["0:A:cbx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0", "rx1"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(T0).unwrap();
    let tx = harness.clocks_of("mock/tx/s0")[0].domain;
    harness.push(burst_with_waveform("mock/tx/s0", tx, 2_000_000, waveform));
    harness.step(0).unwrap();
    harness.step(T0 + 2_100_001).unwrap();
    let mut lo = ezsdr_sim::SimRng::new(7, "mock/lo");
    let (_, _, tx_phase) = (phase(&mut lo), phase(&mut lo), phase(&mut lo));
    harness.push(stop("mock/rx/s0"));
    harness.push(stop("mock/rx/s1"));
    harness.step(T0 + 6_000_000).unwrap();
    harness.push(start_rx("mock/rx/s0", Some(T0 + 80_000_000)));
    harness.push(start_rx("mock/rx/s1", Some(T0 + 80_000_000)));
    harness.step(T0 + 7_000_000).unwrap();
    harness.step(T0 + 100_000_000).unwrap();
    let (r0, r1) = (harness.clocks_of("mock/rx/s0").last().unwrap().clone(), harness.clocks_of("mock/rx/s1").last().unwrap().clone());
    assert_eq!(r0.origin, r1.origin, "one origin for both restarts");
    let origin = r0.origin.ticks_in(ROOT).unwrap();
    harness.step(T0 + 106_000_000).unwrap();
    let (b0, b1) = (harness.blocks("rx0"), harness.blocks("rx1"));
    assert_near(heard(&b0, &r0, origin + 100_000), rotated(f64::from(HALF), tx_phase - tuned(0, origin)));
    assert_near(heard(&b1, &r1, origin + 100_000), rotated(f64::from(HALF), tx_phase - tuned(1, origin)));
}

// ---------------------------------------------------------------- note 47 stage 3: receive values on a stopped stream

fn num(value: f64) -> Constraint {
    eq(Scalar::try_from(value).unwrap())
}

fn set_value(key: &str, value: f64) -> Action {
    Action::UpdateParameter { target: tgt("mock"), key: crate::key(key), value: Value::num(value).unwrap(), class: ezsdr_kernel::module_api::UpdateClass::Cold, at: None }
}

#[test]
fn mr_18_a_value_set_on_a_stopped_receive_stream_is_heard_by_its_next_segment_only() {
    // S1 on the channel model (CH-4: a receiver hears only its own frequency): the transmitter radiates at 2 GHz from the Run's start; the
    // receive channel is tuned to 1 GHz, hears nothing, is stopped, retuned to 2 GHz by a staged value and started: the old segment's samples are
    // silent, the new one's are the radiated pattern, and the old segment's `values` row keeps 1 GHz (MR-33, MR-18).
    let constraints = [
        ("radio.rx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.c1.stream", eq(Scalar::from(0))),
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c0.frequency_hz", num(2.0e9)),
        ("radio.rx.c0.frequency_hz", num(1.0e9)),
        ("radio.rx.c1.frequency_hz", num(1.0e9)),
    ];
    let env = [(
        "sim.channel",
        serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0},{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":1,"gain_db":0.0,"delay_ns":0}]}),
    )];
    let (waveform, bytes) = waveform_values(&vec![(HALF, QUARTER); 1_000]);
    let mut harness = built_with_inputs(
        Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(1), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(0).unwrap();
    let tx = harness.clocks_of("mock/tx/s0")[0].domain;
    let mut repeating = burst_with_waveform("mock/tx/s0", tx, 0, waveform);
    if let Action::TxBurst { repeat, .. } = &mut repeating {
        *repeat = true;
    }
    harness.push(repeating);
    harness.step(0).unwrap();
    harness.step(3_000_000).unwrap();
    harness.push(stop("mock/rx/s0"));
    harness.push(set_value("radio.rx.c0.frequency_hz", 2.0e9));
    harness.push(start_rx("mock/rx/s0", None));
    harness.step(4_000_000).unwrap();
    harness.step(8_000_000).unwrap();
    assert_eq!(harness.rejected(), Vec::<String>::new());
    let clocks = harness.clocks_of("mock/rx/s0");
    assert_eq!(clocks.len(), 2);
    let blocks = harness.blocks("rx0");
    let origin = |clock: &SampleClockRecord| clock.origin.ticks_in(ROOT).unwrap();
    assert_eq!(heard(&blocks, &clocks[0], origin(&clocks[0]) + 1_000_000), (0.0, 0.0), "the old segment is tuned to 1 GHz");
    let second = origin(&clocks[1]);
    assert_eq!(heard_channel(&blocks, &clocks[1], second + 100_000, 0), (HALF, QUARTER), "the new segment is tuned to 2 GHz from its first sample");
    assert_eq!(heard_channel(&blocks, &clocks[1], second + 100_000, 1), (0.0, 0.0), "another channel keeps its value");
    let rows: Vec<_> = harness.section("segments").into_iter().filter(|row| row["direction"] == "rx").collect();
    assert_eq!((rows[0]["values"]["c0"]["frequency_hz"].as_f64(), rows[1]["values"]["c0"]["frequency_hz"].as_f64()), (Some(1.0e9), Some(2.0e9)));
    assert_eq!(rows[1]["values"]["c1"]["frequency_hz"].as_f64(), Some(1.0e9));
}

#[test]
fn rm_45_a_mock_segment_s_clock_has_its_own_frequency() {
    let constraints = [
        ("radio.rx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.c1.stream", eq(Scalar::from(0))),
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.c0.frequency_hz", num(1.0e9)),
        ("radio.rx.c1.frequency_hz", num(1.5e9)),
    ];
    let mut harness = built(Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(1), selector: &[], constraints: &constraints, env: &[], ports: &["rx0"] });
    harness.arm_start(0).unwrap();
    harness.step(3_000_000).unwrap();
    harness.push(stop("mock/rx/s0"));
    harness.push(set_value("radio.rx.c0.frequency_hz", 2.0e9));
    harness.push(start_rx("mock/rx/s0", None));
    harness.step(4_000_000).unwrap();
    harness.step(8_000_000).unwrap();
    let of = |path: &str| harness.clocks_of(path).iter().map(ezsdr_radio::rx_clock_frequencies).collect::<Vec<_>>();
    assert_eq!(of("mock/rx/s0"), [Some(vec![1.0e9, 1.5e9]), Some(vec![2.0e9, 1.5e9])]);
    assert_eq!(of("mock/tx/s0"), [None]);
}

#[test]
fn mr_18_a_refused_value_is_not_heard_by_the_next_segment() {
    // S2 on the channel model: the value sent while the stream streams is refused, so after a Stop and a start the segment still hears nothing.
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.frequency_hz", num(2.0e9)), ("radio.rx.c0.frequency_hz", num(1.0e9))];
    let env = [("sim.channel", serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0}]}))];
    let (waveform, bytes) = waveform_values(&vec![(HALF, QUARTER); 1_000]);
    let mut harness = built_with_inputs(
        Layout { profile: "ideal", id: "mock", rx: count(1), tx: count(1), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(0).unwrap();
    let tx = harness.clocks_of("mock/tx/s0")[0].domain;
    let mut repeating = burst_with_waveform("mock/tx/s0", tx, 0, waveform);
    if let Action::TxBurst { repeat, .. } = &mut repeating {
        *repeat = true;
    }
    harness.push(repeating);
    harness.step(0).unwrap();
    harness.push(set_value("radio.rx.c0.frequency_hz", 2.0e9));
    harness.step(3_000_000).unwrap();
    assert_eq!(harness.rejected().len(), 1);
    harness.push(stop("mock/rx/s0"));
    harness.push(start_rx("mock/rx/s0", None));
    harness.step(4_000_000).unwrap();
    harness.step(8_000_000).unwrap();
    let clocks = harness.clocks_of("mock/rx/s0");
    let blocks = harness.blocks("rx0");
    let second = clocks[1].origin.ticks_in(ROOT).unwrap();
    assert_eq!(heard(&blocks, &clocks[1], second + 100_000), (0.0, 0.0), "the refused value was not kept");
}

#[test]
fn mr_34_a_start_draws_one_phase_per_random_channel_whatever_the_values_and_a_cancelled_start_draws_nothing() {
    // Q4: each segment a `start_rx` begins takes a fresh phase per `random` channel, whether the values changed or not
    // (starts A: unchanged, B: changed); a start cancelled by a `Stop` before its origin changes nothing.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let env = [
        ("sim.seed", serde_json::json!(7)),
        (
            "sim.channel",
            serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0},{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":1,"gain_db":0.0,"delay_ns":0}]}),
        ),
    ];
    let (waveform, bytes) = waveform_values(&vec![(HALF, 0.0); 400_000]);
    let mut harness = built_with_inputs(
        Layout { profile: "x3xx", id: "mock", rx: elements(&["0:A:cbx:0", "0:B:cbx:0"]), tx: elements(&["0:A:cbx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(T0).unwrap();
    let tx = harness.clocks_of("mock/tx/s0")[0].domain;
    harness.push(burst_with_waveform("mock/tx/s0", tx, 2_000_000, waveform));
    harness.step(0).unwrap();
    harness.step(T0 + 2_100_001).unwrap();
    let mut lo = ezsdr_sim::SimRng::new(7, "mock/lo");
    let (_, _, tx_phase) = (phase(&mut lo), phase(&mut lo), phase(&mut lo));
    // A: same values.
    harness.push(stop("mock/rx/s0"));
    harness.step(T0 + 6_000_000).unwrap();
    harness.push(start_rx("mock/rx/s0", None));
    harness.step(T0 + 7_000_000).unwrap();
    harness.step(T0 + 40_000_000).unwrap();
    // B: a changed value.
    harness.push(stop("mock/rx/s0"));
    harness.push(set_value("radio.rx.c0.gain_db", 3.0));
    harness.step(T0 + 50_000_000).unwrap();
    harness.push(start_rx("mock/rx/s0", None));
    harness.step(T0 + 51_000_000).unwrap();
    harness.step(T0 + 90_000_000).unwrap();
    // D: a start booked ahead, cut by a `Stop` before its origin (a start booked ahead is streaming, so nothing can be sent before then,
    // RM-21), so D has no sample; then E. (The harness keeps the last 64 blocks, so each segment is short.)
    harness.push(stop("mock/rx/s0"));
    harness.step(T0 + 100_000_000).unwrap();
    harness.push(start_rx("mock/rx/s0", Some(T0 + 104_000_000)));
    harness.step(T0 + 101_000_000).unwrap();
    harness.push(stop("mock/rx/s0"));
    harness.step(T0 + 110_000_000).unwrap();
    harness.push(start_rx("mock/rx/s0", None));
    harness.step(T0 + 111_000_000).unwrap();
    harness.step(T0 + 150_000_000).unwrap();
    let clocks = harness.clocks_of("mock/rx/s0");
    assert_eq!(clocks.len(), 4, "connect, A, B and E (D never began)");
    let blocks = harness.blocks("rx0");
    for (segment, clock) in clocks.iter().enumerate().skip(1) {
        let origin = clock.origin.ticks_in(ROOT).unwrap();
        // The staged gain stays the configuration of record for every later start (RM-21).
        let amplitude = if segment >= 2 { 10f64.powf(3.0 / 20.0) } else { 1.0 };
        let c0 = heard_channel(&blocks, clock, origin + 100_000, 0);
        let c1 = heard_channel(&blocks, clock, origin + 100_000, 1);
        assert_near(c0, rotated(f64::from(HALF) * amplitude, tx_phase - tuned(0, origin)));
        assert_near(c1, rotated(f64::from(HALF), tx_phase - tuned(1, origin)));
    }
}

#[test]
fn mr_18_a_peer_stream_is_undisturbed_by_a_stopped_stream_s_value() {
    // S5: `Stop` of stream 0 makes its channel's value acceptable and leaves stream 1 streaming, whose channel's value is refused; stream 1's
    // blocks are those of a control run without the stop and the values (RM-21: another stream's state does not matter).
    let run = |disturbed: bool| {
        let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
        let mut harness = built(Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(1), selector: &[], constraints: &constraints, env: &[], ports: &["rx0", "rx1"] });
        harness.arm_start(0).unwrap();
        harness.step(1_000_000).unwrap();
        if disturbed {
            harness.push(stop("mock/rx/s0"));
            harness.push(set_value("radio.rx.c0.frequency_hz", 2.0e9));
            harness.push(set_value("radio.rx.c1.frequency_hz", 2.0e9));
            harness.push(start_rx("mock/rx/s0", None));
        }
        harness.step(5_000_000).unwrap();
        harness.step(9_000_000).unwrap();
        let rejected = harness.rejected();
        let headers: Vec<_> =
            harness.headers("rx1").iter().map(|header| (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len, header.flags, header.lost)).collect();
        (rejected, headers, harness.clocks_of("mock/rx/s1").len(), harness.clocks_of("mock/rx/s0").len())
    };
    let (control_rejected, control_headers, control_s1, control_s0) = run(false);
    let (rejected, headers, s1, s0) = run(true);
    assert!(control_rejected.is_empty());
    assert_eq!(rejected.len(), 1, "only stream 1's channel is refused: {rejected:?}");
    assert!(rejected[0].contains("stream 1"), "{rejected:?}");
    assert_eq!((headers, s1), (control_headers, control_s1), "stream 1 is undisturbed");
    assert_eq!((control_s0, s0), (1, 2), "stream 0 restarted");
}

// ---- #74 S2: the two receive views of a stream, `rx<k>` (cf32) and `rx<k>_sc16` (sc16) (RM-2, RM-38, MR-7, MR-13) ----

/// `D(q)` as the tests state it, bit for bit.
fn d(q: i16) -> f32 {
    f32::from(q) * SCALE
}

/// One sc16 sample's codes `(I, Q)`, read from the planar bytes with `i16::from_le_bytes` (not through `ezsdr_hostmem`).
fn code_sample(block: &BlockRef, channel: usize, sample: usize) -> (i16, i16) {
    let bytes = block.host_bytes().unwrap();
    let at = (channel * block.header().len as usize + sample) * 4;
    (i16::from_le_bytes([bytes[at], bytes[at + 1]]), i16::from_le_bytes([bytes[at + 2], bytes[at + 3]]))
}

/// The channel-`channel` sc16 codes a block of `clock` carries at root instant `tick`.
fn heard_code(blocks: &[BlockRef], clock: &SampleClockRecord, tick: i64, channel: usize) -> (i16, i16) {
    let index = sample_of(clock, tick);
    let block = blocks
        .iter()
        .find(|block| {
            let header = block.header();
            header.first_sample_time.domain() == clock.domain
                && (header.first_sample_time.ticks_in(clock.domain).unwrap()..).contains(&index)
                && index < header.first_sample_time.ticks_in(clock.domain).unwrap() + header.len as i64
        })
        .expect("a block holds the instant");
    code_sample(block, channel, (index - block.header().first_sample_time.ticks_in(clock.domain).unwrap()) as usize)
}

impl Harness {
    /// One of the Mock's stats (MR-27); 0 when it was never counted.
    fn stat(&self, name: &str) -> u64 {
        self.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()][name].as_u64().unwrap_or(0)
    }
}

/// A one-stream layout of two channels on the `ideal` profile, with the `ramp` pattern, linked on `ports`.
fn two_channel_ramp(ports: &[&'static str], jitter: bool) -> Harness {
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(0)))];
    let selector = [("rx_test_pattern", Value::from("ramp".to_owned())), ("block_len_jitter", Value::from(jitter))];
    let mut harness = built(Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(1), selector: &selector, constraints: &constraints, env: &[], ports });
    harness.arm_start(0).unwrap();
    harness.step(10_000_000).unwrap();
    harness
}

/// The ramp's code of a sample at stream tick `tick` and block position `channel` (MR-13): `re` the tick as a wrapping `i16`, `im` 512 per position.
fn ramp_codes(tick: i64, channel: usize) -> (i16, i16) {
    ((tick.rem_euclid(65_536) as u16) as i16, (512 * channel) as i16)
}

#[test]
fn n74_s2_both_views_deliver_the_same_samples_on_the_mock() {
    // RM-2: both views of one stream, one block per view with the same time, length, validity, flags and loss; the sc16 view carries the code, the cf32 view D of it.
    let harness = two_channel_ramp(&["rx0", "rx0_sc16"], false);
    let (cf32, sc16) = (harness.blocks("rx0"), harness.blocks("rx0_sc16"));
    assert_eq!(cf32.len(), sc16.len(), "one block per view");
    assert!(cf32.len() >= 4, "{} blocks", cf32.len());
    assert_eq!(harness.stat("rx_blocks"), cf32.len() as u64, "a stat per stream block, not per view");
    for (wide, narrow) in cf32.iter().zip(&sc16) {
        let (hw, hn) = (wide.header(), narrow.header());
        assert_eq!((hw.first_sample_time, hw.len, hw.channels, hw.direction, hw.valid, hw.flags, hw.lost), (hn.first_sample_time, hn.len, hn.channels, hn.direction, hn.valid, hn.flags, hn.lost));
        assert_eq!((hw.contract.as_str(), hn.contract.as_str()), ("ezsdr.stream.cf32", "ezsdr.stream.sc16"));
        let (len, channels) = (hw.len as usize, hw.channels as usize);
        assert_eq!(channels, 2);
        assert!(wide.host_bytes().unwrap().len() >= len * channels * 8 && narrow.host_bytes().unwrap().len() >= len * channels * 4, "each view's bytes hold its samples");
        let first = hw.first_sample_time.ticks_in(hw.first_sample_time.domain()).unwrap();
        for channel in 0..channels {
            for sample in 0..len {
                let code = ramp_codes(first + sample as i64, channel);
                assert_eq!(code_sample(narrow, channel, sample), code, "sc16 channel {channel} sample {sample}");
                let (re, im) = block_sample(wide, channel, sample);
                assert_eq!((re.to_bits(), im.to_bits()), (d(code.0).to_bits(), d(code.1).to_bits()), "cf32 channel {channel} sample {sample}");
            }
        }
    }
}

#[test]
fn n74_s2_an_sc16_block_longer_than_the_nominal_one_keeps_its_codes() {
    // MR-12, MR-13: a jittered block may be up to twice the nominal length; the sc16 pool slot holds 2 x block_len x channels x 4 B, so a block longer than the nominal one
    // fits only if its bytes per sample are 4 (a producer that built it as 8 B per sample fails SC-10a at `new_host`).
    let harness = two_channel_ramp(&["rx0_sc16"], true);
    let sc16 = harness.blocks("rx0_sc16");
    assert!(sc16.iter().any(|block| block.header().len > ezsdr_mock_radio::BLOCK_LEN), "{:?}", sc16.iter().map(|block| block.header().len).collect::<Vec<_>>());
    assert!(sc16.len() >= 4);
    for block in &sc16 {
        let header = block.header();
        let first = header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap();
        for channel in 0..2 {
            for sample in 0..header.len as usize {
                assert_eq!(code_sample(block, channel, sample), ramp_codes(first + sample as i64, channel), "channel {channel} sample {sample} of a block of {}", header.len);
            }
        }
    }
}

#[test]
fn n74_s2_a_view_linked_alone_delivers_and_the_other_publishes_nothing() {
    // RM-2, MR-7: a stream is linked when either view has a link. Only `rx0`: cf32 blocks; only `rx0_sc16`: the same count of sc16 blocks, one clock registered, `rx_blocks`
    // the same; neither: no block, no clock registered, no `rx_blocks`.
    let both = two_channel_ramp(&["rx0", "rx0_sc16"], false);
    let expected = both.blocks("rx0").len();
    assert!(expected >= 4);
    let only32 = two_channel_ramp(&["rx0"], false);
    assert_eq!((only32.blocks("rx0").len(), only32.stat("rx_blocks"), only32.clocks_of("mock/rx/s0").len()), (expected, expected as u64, 1));
    let only16 = two_channel_ramp(&["rx0_sc16"], false);
    let blocks = only16.blocks("rx0_sc16");
    assert_eq!((blocks.len(), only16.stat("rx_blocks"), only16.clocks_of("mock/rx/s0").len()), (expected, expected as u64, 1));
    assert!(blocks.iter().all(|block| block.header().contract.as_str() == "ezsdr.stream.sc16"));
    let neither = two_channel_ramp(&[], false);
    assert_eq!((neither.stat("rx_blocks"), neither.clocks_of("mock/rx/s0").len()), (0, 0));
    assert!(neither.section("segments").iter().all(|row| row["direction"] != "rx"), "an unlinked stream begins no segment: {:?}", neither.section("segments"));
}

#[test]
fn n74_s2_linking_the_sc16_view_leaves_the_cf32_bytes_unchanged() {
    // RM-2: a consumer of the sc16 view changes nothing the cf32 view carries: the same Run with and without the second link gives the same headers and cf32 bytes.
    let alone = two_channel_ramp(&["rx0"], false);
    let both = two_channel_ramp(&["rx0", "rx0_sc16"], false);
    let (a, b) = (alone.blocks("rx0"), both.blocks("rx0"));
    assert!(a.len() >= 4);
    assert_eq!(a.len(), b.len());
    for (left, right) in a.iter().zip(&b) {
        assert_eq!(left.header(), right.header());
        let len = left.header().len as usize * 2 * 8;
        assert_eq!(left.host_bytes().unwrap()[..len], right.host_bytes().unwrap()[..len]);
    }
    assert_eq!((alone.stat("rx_blocks"), alone.stat("rx_samples")), (both.stat("rx_blocks"), both.stat("rx_samples")));
}

#[test]
fn n74_s2_a_block_link_must_be_its_streams_only_link_across_views() {
    // RM-38 across both views: a `Block` link is admitted when it is the stream's only link, on either view; a `Block` link beside any other link of the same stream is refused
    // with the stream's reason, at the point the per-port refusal was (after the port checks); two streams with one `Block` each are admitted.
    let reason = "RM-38: a Block link must be its receive stream's only link";
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let layout = || Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &[], ports: &[] };
    use BackPressure::{Block, DropNewest, DropOldest};
    #[allow(clippy::type_complexity)]
    let cases: [(&str, Vec<(&str, BackPressure, usize)>, Option<&str>); 11] = [
        ("a Block on rx0 and a drop link on rx0_sc16", vec![("rx0", Block, 1), ("rx0_sc16", DropOldest, 1)], Some(reason)),
        ("a drop link on rx0 and a Block on rx0_sc16", vec![("rx0", DropOldest, 1), ("rx0_sc16", Block, 1)], Some(reason)),
        ("a Block and a drop link on rx0_sc16", vec![("rx0_sc16", Block, 1), ("rx0_sc16", DropOldest, 1)], Some(reason)),
        ("a Block on each view of one stream", vec![("rx0", Block, 1), ("rx0_sc16", Block, 1)], Some(reason)),
        ("a Block on rx0_sc16 alone", vec![("rx0_sc16", Block, 1)], None),
        ("a Block on rx0 alone", vec![("rx0", Block, 1)], None),
        ("a Block on rx0 and one on stream 1's sc16 view", vec![("rx0", Block, 1), ("rx1_sc16", Block, 1)], None),
        ("drop links on both views", vec![("rx0", DropOldest, 1), ("rx0_sc16", DropOldest, 1)], None),
        ("three drop links over both views", vec![("rx0", DropNewest, 1), ("rx0_sc16", DropOldest, 1), ("rx0_sc16", DropNewest, 1)], None),
        ("the port check comes first", vec![("rx0", Block, 1), ("rx0_sc16", DropOldest, 1), ("tx", DropOldest, 1)], Some("MR-7: only this fragment's rx port may be attached")),
        ("a port that is no view of a stream", vec![("rx0_sc17", DropOldest, 1)], Some("MR-7: only this fragment's rx port may be attached")),
    ];
    for (name, links, expected) in cases {
        let result = harness_links(layout(), &links);
        match (result, expected) {
            (Ok(_), None) => {}
            (Err(error), Some(text)) => assert_eq!(error.message, text, "{name}"),
            (Ok(_), Some(text)) => panic!("{name}: admitted, expected `{text}`"),
            (Err(error), None) => panic!("{name}: refused with `{}`", error.message),
        }
    }
}

#[test]
fn n74_s2_a_stalled_view_does_not_touch_the_other() {
    // RM-2, SC-20b: a drop-class link that is never drained on the sc16 view drops its own blocks and nothing else: the cf32 view equals the run without the sc16 link (headers, bytes), no gap flag, no `lost`, no event.
    // The stalled link is the harness' `MemLink` of capacity 64; a run long enough to overflow it has more than 64 blocks.
    let run = |ports: &[&'static str]| {
        let constraints = [("radio.rx.c1.stream", eq(Scalar::from(0)))];
        let selector = [("rx_test_pattern", Value::from("ramp".to_owned()))];
        let mut harness = built(Layout { profile: "ideal", id: "mock", rx: count(2), tx: count(1), selector: &selector, constraints: &constraints, env: &[], ports });
        harness.arm_start(0).unwrap();
        // The cf32 link also has capacity 64 and drops its oldest: drain it as the run goes so that only the sc16 link overflows.
        let mut cf32 = Vec::new();
        for tick in (1..=200).map(|n| n * 1_000_000) {
            harness.step(tick).unwrap();
            if ports.contains(&"rx0") {
                cf32.extend(harness.blocks("rx0"));
            }
        }
        (harness, cf32)
    };
    let (alone, reference) = run(&["rx0"]);
    let (stalled, cf32) = run(&["rx0", "rx0_sc16"]);
    assert!(reference.len() > 64, "the run is long enough to overflow a 64-block link: {}", reference.len());
    assert_eq!(cf32.len(), reference.len());
    for (left, right) in cf32.iter().zip(&reference) {
        assert_eq!(left.header(), right.header());
        assert_eq!(left.header().lost, None);
        assert!(left.header().flags == BlockFlags::NONE);
        let len = left.header().len as usize * 2 * 8;
        assert_eq!(left.host_bytes().unwrap()[..len], right.host_bytes().unwrap()[..len]);
    }
    assert_eq!(stalled.links["rx0_sc16"].drops(), reference.len() as u64 - 64, "only the stalled link dropped, one per block beyond its capacity");
    assert_eq!(stalled.links["rx0"].drops(), 0);
    let overflow = |harness: &Harness| harness.events().iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW || event.kind.as_str() == "ezsdr.LINK_BACKPRESSURE").count();
    assert_eq!((overflow(&alone), overflow(&stalled)), (0, 0));
    assert_eq!(stalled.stat("rx_blocks"), alone.stat("rx_blocks"));
}

#[test]
fn n74_s2_a_layout_stream_k_is_rx_k_and_rx_k_sc16() {
    // RM-29, RM-2: stream k's views are `rx<k>` and `rx<k>_sc16`; a two-channel stream's sc16 block is planar (channel 1's imaginary code is the position's 512 at byte
    // (len + i) x 4 + 2, channel 0's is 0), and a stream that holds no channel publishes nothing and registers no clock whichever view is linked.
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c2.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let selector = [("rx_test_pattern", Value::from("ramp".to_owned()))];
    let mut harness =
        built(Layout { profile: "x3xx", id: "mock", rx: mixed(), tx: elements(&["0:A:ubx:0"]), selector: &selector, constraints: &constraints, env: &[], ports: &["rx0_sc16", "rx1", "rx2_sc16"] });
    harness.arm_start(T0).unwrap();
    harness.step(T0 + 4_000_001).unwrap();
    let (s0, s1, s2) = (harness.blocks("rx0_sc16"), harness.blocks("rx1"), harness.blocks("rx2_sc16"));
    assert!(s0.len() >= 2 && s1.len() >= 2, "{} {}", s0.len(), s1.len());
    assert!(s2.is_empty(), "stream 2 holds no channel");
    let (r0, r1) = (harness.clocks_of("mock/rx/s0"), harness.clocks_of("mock/rx/s1"));
    assert_eq!((r0.len(), r1.len(), harness.clocks_of("mock/rx/s2").len()), (1, 1, 0));
    assert_ne!(r0[0].domain, r1[0].domain);
    for block in &s0 {
        let header = block.header();
        assert_eq!((header.contract.as_str(), header.channels, header.first_sample_time.domain()), ("ezsdr.stream.sc16", 2, r0[0].domain));
        let len = header.len as usize;
        assert!(block.host_bytes().unwrap().len() >= len * 2 * 4);
        let first = header.first_sample_time.ticks_in(r0[0].domain).unwrap();
        for sample in 0..len {
            assert_eq!(code_sample(block, 0, sample), ramp_codes(first + sample as i64, 0));
            assert_eq!(code_sample(block, 1, sample), ramp_codes(first + sample as i64, 1));
            let at = (len + sample) * 4 + 2;
            assert_eq!(i16::from_le_bytes([block.host_bytes().unwrap()[at], block.host_bytes().unwrap()[at + 1]]), 512);
        }
    }
    for block in &s1 {
        let header = block.header();
        assert_eq!((header.contract.as_str(), header.channels, header.first_sample_time.domain()), ("ezsdr.stream.cf32", 1, r1[0].domain));
    }
}

#[test]
fn n74_s2_a_stream_linked_by_its_sc16_view_alone_restarts_with_its_segment() {
    // MR-34, RM-21: a stream whose only link is on `rx<k>_sc16` runs, stops and restarts like a cf32-linked one: it takes the restart's untimed tune (the restarted segment's phase
    // is that of its channel's stream at the origin, as the cf32-linked and the unlinked-neighbour case in `mr_34_a_layout_unlinked_receive_stream_takes_no_untimed_tune`), registers a new clock
    // and its blocks carry the restarted segment's values.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let env = [("sim.seed", serde_json::json!(7)), ("sim.channel", serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0}]}))];
    let (waveform, bytes) = waveform_values(&vec![(HALF, 0.0); 150_000]);
    let mut harness = built_with_inputs(
        Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0_sc16"] },
        BTreeMap::from([(waveform.hash.clone(), bytes)]),
    );
    harness.arm_start(T0).unwrap();
    let tx = harness.clocks_of("mock/tx/s0")[0].domain;
    harness.push(burst_with_waveform("mock/tx/s0", tx, 2_000_000, waveform));
    harness.step(0).unwrap();
    harness.step(T0 + 2_100_001).unwrap();
    let mut lo = ezsdr_sim::SimRng::new(7, "mock/lo");
    let (_, _, tx_phase) = (phase(&mut lo), phase(&mut lo), phase(&mut lo));
    harness.push(start_rx("mock/rx/s1", Some(T0 + 3_000_000)));
    harness.step(T0 + 3_000_000).unwrap();
    harness.push(stop("mock/rx/s0"));
    harness.step(T0 + 6_000_000).unwrap();
    assert_eq!(harness.clocks_of("mock/rx/s0")[0].ended_at.map(|at| at.ticks_in(ROOT).unwrap()), Some(T0 + 6_000_000), "the Stop ends the sc16-only stream's first clock at its cut");
    harness.push(start_rx("mock/rx/s0", Some(T0 + 8_000_000)));
    harness.step(T0 + 7_000_000).unwrap();
    harness.step(T0 + 8_000_001).unwrap();
    harness.step(T0 + 100_000_000).unwrap();
    assert_eq!(harness.clocks_of("mock/rx/s0").len(), 2, "the restart registers a new clock");
    let restarted = harness.clocks_of("mock/rx/s0").last().unwrap().clone();
    let origin = restarted.origin.ticks_in(ROOT).unwrap();
    harness.step(T0 + 106_000_000).unwrap();
    let blocks = harness.blocks("rx0_sc16");
    assert!(blocks.len() > 10, "{}", blocks.len());
    assert!(blocks.iter().all(|block| block.header().contract.as_str() == "ezsdr.stream.sc16"));
    let code = heard_code(&blocks, &restarted, origin + 100_000, 0);
    assert_near((d(code.0), d(code.1)), rotated(f64::from(HALF), tx_phase - tuned(0, origin)));
    assert_eq!(harness.rejected(), Vec::<String>::new());
    assert!(harness.clocks_of("mock/rx/s1").is_empty());
}

#[test]
fn n74_s2_an_overrun_is_the_same_gap_on_both_views_and_one_event() {
    // RM-2, RM-17, MR-21: a reported overrun restarts the stream once: both views' blocks carry the same `GAP_BEFORE | RESTARTED` and the same `lost`, the loss makes one `RX_OVERFLOW`
    // (not one per view), and `rx_blocks` counts the stream's blocks once.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let env = [("sim.faults", serde_json::json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]))];
    let mut harness = built(Layout { profile: "x3xx", id: "mock", rx: two(), tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &constraints, env: &env, ports: &["rx0", "rx0_sc16"] });
    harness.arm_start(T0).unwrap();
    harness.step(T0 + (1_000 + gap_samples() + 1_999) * 1_000 + 1).unwrap();
    let (cf32, sc16) = (harness.headers("rx0"), harness.headers("rx0_sc16"));
    assert!(cf32.len() >= 2, "{} blocks", cf32.len());
    assert_eq!(cf32.len(), sc16.len());
    for (wide, narrow) in cf32.iter().zip(&sc16) {
        assert_eq!((wide.first_sample_time, wide.len, wide.flags, wide.lost), (narrow.first_sample_time, narrow.len, narrow.flags, narrow.lost));
    }
    let restarted = sc16.iter().find(|header| header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() == 1_000 + gap_samples()).expect("the restarted block on the sc16 view");
    assert!(restarted.flags.contains(BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED));
    assert_eq!(restarted.lost, Some(gap_samples() as u64));
    let overflows: Vec<_> =
        harness.events().into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).map(|event| RxOverflowPayload::from_payload(&event.payload).unwrap().lost).collect();
    assert_eq!(overflows, [gap_samples() as u64], "one event for the stream");
    assert_eq!(harness.stat("rx_blocks"), cf32.len() as u64);
}

#[test]
fn n74_s2_a_full_block_link_discards_alike_on_either_view() {
    // RM-38, MR-19: a `Block` link of capacity 1 that is never drained answers `Full` from its second block on, on whichever view it sits: the Mock reads on and discards, counts the
    // discarded samples, raises one `LINK_BACKPRESSURE` and counts one accepted block; the two views behave the same.
    let run = |port: &str| {
        let mut harness =
            harness_links(Layout { profile: "ideal", id: "mock", rx: count(1), tx: count(1), selector: &[], constraints: &[], env: &[], ports: &[] }, &[(port, BackPressure::Block, 1)]).unwrap();
        harness.arm_start(0).unwrap();
        harness.step(10_000_000).unwrap();
        let events: Vec<String> = harness.events().into_iter().filter(|event| event.kind.as_str() == "ezsdr.LINK_BACKPRESSURE").map(|event| format!("{:?}", event.source)).collect();
        (harness.stat("rx_blocks"), harness.stat("rx_link_discarded_samples"), events)
    };
    let (cf32, sc16) = (run("rx0"), run("rx0_sc16"));
    assert_eq!(cf32.0, 1, "only the first block was accepted");
    assert!(cf32.1 >= 4_000, "the later blocks were discarded: {}", cf32.1);
    assert_eq!(cf32.2.len(), 1, "one event per segment");
    assert_eq!(sc16, cf32, "the sc16 view discards as the cf32 view does");
}

#[test]
fn mr_18_a_setting_addressed_to_a_stream_is_refused() {
    // RM-21: a channel's setting is the radio's; sent to either stream it is refused with the radio's address and nothing is staged.
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut harness = built_with_inputs(Layout { profile: "ideal", id: "mock", rx: count(1), tx: count(1), selector: &[], constraints: &constraints, env: &[], ports: &["rx0"] }, BTreeMap::new());
    harness.arm_start(0).unwrap();
    harness.push(stop("mock/rx/s0"));
    harness.step(1_000_000).unwrap();
    for (node, key) in [("mock/rx/s0", "radio.rx.c0.gain_db"), ("mock/tx/s0", "radio.rx.c0.gain_db"), ("mock/rx/s0", "radio.tx.c0.gain_db")] {
        let mut update = set_value(key, 3.0);
        if let Action::UpdateParameter { target, .. } = &mut update {
            *target = tgt(node);
        }
        harness.push(update);
    }
    harness.step(2_000_000).unwrap();
    let why = "MR-18: RM-21: a channel's setting is addressed to the radio, not to a stream: address it to resource `radio` with no stream path";
    assert_eq!(harness.rejected(), [why, why, why]);
    harness.push(set_value("radio.rx.c0.gain_db", 3.0));
    harness.step(3_000_000).unwrap();
    assert_eq!(harness.rejected().len(), 3, "the radio's own address is taken");
    // With an instant as well, the instant is refused first: the radio's address would not take it either.
    let mut timed = set_value("radio.rx.c0.gain_db", 3.0);
    if let Action::UpdateParameter { target, at, .. } = &mut timed {
        *target = tgt("mock/rx/s0");
        *at = Some(AbsoluteDeadline::new(TimePoint::new(ROOT, 10_000_000)));
    }
    harness.push(timed);
    harness.step(4_000_000).unwrap();
    assert_eq!(harness.rejected()[3], "MR-18: RM-21: a staged value takes effect at the next start, never at an instant");
}

#[test]
fn mr_34_an_earlier_restart_of_either_stream_changes_no_later_sample() {
    // MR-34: a tune's phase is that of its channel and instant, so restarts in between change nothing heard after the last one.
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let env = [
        ("sim.seed", serde_json::json!(7)),
        ("sim.channel", serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0}],"noise_dbfs_at_0db_gain":{"radio":-30.0}})),
    ];
    let heard = |extra: Option<&str>| {
        let (waveform, bytes) = waveform_values(&vec![(HALF, 0.0); 150_000]);
        let mut harness = built_with_inputs(
            Layout {
                profile: "x3xx",
                id: "mock",
                rx: elements(&["0:A:cbx:0", "0:B:cbx:0"]),
                tx: elements(&["0:A:cbx:0"]),
                selector: &[],
                constraints: &constraints,
                env: &env,
                ports: &["rx0", "rx1"],
            },
            BTreeMap::from([(waveform.hash.clone(), bytes)]),
        );
        harness.arm_start(T0).unwrap();
        let tx = harness.clocks_of("mock/tx/s0")[0].domain;
        harness.push(burst_with_waveform("mock/tx/s0", tx, 2_000_000, waveform));
        harness.step(0).unwrap();
        harness.step(T0 + 2_100_001).unwrap();
        if let Some(stream) = extra {
            harness.push(stop(stream));
            harness.step(T0 + 6_000_000).unwrap();
            harness.push(start_rx(stream, Some(T0 + 20_000_000)));
            harness.step(T0 + 30_000_000).unwrap();
        }
        harness.push(stop("mock/rx/s0"));
        harness.step(T0 + 40_000_000).unwrap();
        harness.push(start_rx("mock/rx/s0", Some(T0 + 80_000_000)));
        harness.step(T0 + 41_000_000).unwrap();
        harness.step(T0 + 106_000_000).unwrap();
        let last = harness.clocks_of("mock/rx/s0").last().unwrap().clone();
        let origin = last.origin.ticks_in(ROOT).unwrap();
        let blocks = harness.blocks("rx0");
        [100_000, 100_005, 110_000].map(|offset| heard_channel(&blocks, &last, origin + offset, 0))
    };
    let plain = heard(None);
    assert_eq!(heard(Some("mock/rx/s1")), plain, "a restart of the other stream");
    assert_eq!(heard(Some("mock/rx/s0")), plain, "a restart of the same stream");
}

/// The samples a layout loopback hears from the bursts at T0 + 10, 30, 50 and 70 ms, one transmit value change (or none) before each, and one sample with nothing on the air.
fn loop_bursts(profile: &str, noise: bool, changes: [&[(&str, f64)]; 4]) -> ([(f32, f32); 4], (f32, f32)) {
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.frequency_hz", num(2.0e9)), ("radio.rx.c0.frequency_hz", num(2.0e9))];
    let noise = if noise { serde_json::json!({"radio": -30.0}) } else { serde_json::json!({}) };
    let env = [
        ("sim.seed", serde_json::json!(7)),
        ("sim.channel", serde_json::json!({"couplings":[{"tx":"radio","tx_channel":0,"rx":"radio","rx_channel":0,"gain_db":0.0,"delay_ns":0}],"noise_dbfs_at_0db_gain":noise})),
    ];
    let (waveform, bytes) = waveform_values(&vec![(HALF, 0.0); 2_000]);
    let (rx, tx) = if profile == "x3xx" { (elements(&["0:A:cbx:0", "0:B:cbx:0"]), elements(&["0:A:cbx:0"])) } else { (count(2), count(1)) };
    let mut harness = built_with_inputs(Layout { profile, id: "mock", rx, tx, selector: &[], constraints: &constraints, env: &env, ports: &["rx0"] }, BTreeMap::from([(waveform.hash.clone(), bytes)]));
    harness.arm_start(T0).unwrap();
    let clock = harness.clocks_of("mock/tx/s0")[0].clone();
    let mut heard_at = [(0.0, 0.0); 4];
    let mut quiet = (0.0, 0.0);
    for (burst, change) in changes.iter().enumerate() {
        let begin = T0 + 10_000_000 + 20_000_000 * burst as i64;
        for (key, value) in change.iter() {
            harness.push(set_value(key, *value));
        }
        harness.push(burst_with_waveform("mock/tx/s0", clock.domain, sample_of(&clock, begin), waveform.clone()));
        // Sent 8 ms ahead, past the start lead, so the burst begins at its instant.
        harness.step(begin - 8_000_000).unwrap();
        let rx_clock = harness.clocks_of("mock/rx/s0")[0].clone();
        if burst == 3 {
            quiet = heard(&harness.blocks("rx0"), &rx_clock, begin - 11_000_000);
        }
        harness.step(begin + 5_000_000).unwrap();
        // 1.5 ms after the booked instant: inside the burst on either profile's path delay.
        heard_at[burst] = heard(&harness.blocks("rx0"), &rx_clock, begin + 1_500_000);
    }
    assert_eq!(harness.rejected(), Vec::<String>::new());
    (heard_at, quiet)
}

#[test]
fn mr_34_a_burst_after_a_transmit_value_change_takes_a_new_phase() {
    // MR-34, UR-26: the USRP tunes its transmitter untimed at a burst whose values are of another generation, whatever changed. Retune and back, then a gain alone, then nothing.
    let changes: [&[(&str, f64)]; 4] = [&[], &[("radio.tx.c0.frequency_hz", 2.1e9), ("radio.tx.c0.frequency_hz", 2.0e9)], &[("radio.tx.c0.gain_db", 6.0)], &[]];
    let (heard_at, _) = loop_bursts("x3xx", false, changes);
    let mut lo = ezsdr_sim::SimRng::new(7, "mock/lo");
    let (rx_phase, _, drawn) = (phase(&mut lo), phase(&mut lo), phase(&mut lo));
    let tuned_tx = |burst: i64| {
        let mut rng = ezsdr_sim::SimRng::new(7, "mock/lo/retune/tx/0");
        rng.skip((T0 + 10_000_000 + 20_000_000 * burst) as u64);
        phase(&mut rng)
    };
    let half = f64::from(HALF);
    let up = half * 10f64.powf(6.0 / 20.0);
    for (burst, (amplitude, tx_phase)) in [(half, drawn), (half, tuned_tx(1)), (up, tuned_tx(2)), (up, tuned_tx(2))].into_iter().enumerate() {
        assert_near(heard_at[burst], rotated(amplitude, tx_phase - rx_phase));
    }
    // The receiver's noise and phase are not the transmitter's to move.
    let quiet = |changes| loop_bursts("x3xx", true, changes).1;
    let still = quiet([&[], &[], &[], &[]]);
    assert_ne!(still, (0.0, 0.0));
    assert_eq!(quiet(changes), still);
}

#[test]
fn mr_34_a_deterministic_transmit_channel_keeps_its_phase_after_a_value_change() {
    let (heard_at, _) = loop_bursts("ideal", false, [&[], &[("radio.tx.c0.frequency_hz", 2.1e9), ("radio.tx.c0.frequency_hz", 2.0e9)], &[], &[]]);
    assert_eq!(heard_at, [(HALF, 0.0); 4]);
}
