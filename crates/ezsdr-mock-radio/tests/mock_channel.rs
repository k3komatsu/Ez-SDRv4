//! MockRadio on the SimulationChannel (spec 09 as amended in Phase 3, MR-25, MR-31…MR-36).

use ezsdr_kernel::spec::Scalar;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ezsdr_kernel::binding::{AdmissionCheckRegistry, Binding, Violation};
use ezsdr_kernel::event::{Action, ActionId, Event, EventCollector, EventSource, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, ModuleId, ResourceId, RunId};
use ezsdr_kernel::manifest::InputRef;
use ezsdr_kernel::module_api::{
    ActionReceiver, ActionSubmitter, AttachedPort, Endpoint, ModuleError, ModuleRef, Pacing, PrepareContext, ProfileRef, Provider, Requested, RfFidelity, Role, UpdateClass, Version,
};
use ezsdr_kernel::plan::{Fragment, PrepareReport};
use ezsdr_kernel::policy::{EventKindRegistry, Policy};
use ezsdr_kernel::spec::{Constraint, Ident, Key, Namespace, Value};
use ezsdr_kernel::stream::{BackPressure, BlockRef, BurstEnd, BurstRecord, DataLink, DropCarry, LatePolicy, PublishOutcome};
use ezsdr_kernel::time::{AbsoluteDeadline, ClockDomain, ClockRegistry, Duration, EpochRef, ManualTimeAuthority, Rational, RelativeBudget, TimePoint};
use ezsdr_mock_radio::MockRadio;
use ezsdr_sim::SimRng;
use ezsdr_sim::channel::Medium;
use serde_json::json;

#[path = "../../ezsdr-acceptance/src/layout.rs"]
mod layout_support;

/// The O1 spec oracle (design note 49 §5.4.11): one source shared with the UHD and acceptance tests; it names no Provider type.
#[path = "../../ezsdr-acceptance/tests/oracle/mod.rs"]
mod oracle;

#[path = "mock_channel/o1.rs"]
mod o1;

#[path = "mock_channel/s4a.rs"]
mod s4a;

#[path = "mock_channel/replay.rs"]
mod replay;

#[path = "mock_channel/segments.rs"]
mod segments;

#[path = "mock_channel/radios.rs"]
mod radios;

#[path = "mock_channel/front_end.rs"]
mod front_end;

#[path = "mock_channel/s2.rs"]
mod s2;

const ROOT: ClockDomainId = ClockDomainId::local(7);

fn rid(name: &str) -> ResourceId {
    ResourceId::parse(name).unwrap()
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
fn key(name: &str) -> Key {
    Key::parse(name).unwrap()
}
fn eq(value: Scalar) -> Constraint {
    Constraint::Eq { value }
}

fn module_ref() -> ModuleRef {
    ModuleRef { id: ModuleId::parse("ezsdr.radio.mock").unwrap(), version: Version::new(2, 0, 0) }
}

/// The queued Actions; the second field marks the next one taken as untimed (RS-19), and the third counts the ids it gives, for the O1 tests.
#[derive(Default)]
struct Queue(Mutex<VecDeque<(Action, Option<ezsdr_kernel::module_api::GeneratedWaveform>)>>, std::sync::atomic::AtomicBool, AtomicU64);
impl ActionReceiver for Queue {
    fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
        self.0.lock().unwrap().pop_front().map(|(action, waveform)| {
            let node = node_of(&action);
            let id = ActionId(self.2.fetch_add(1, Ordering::SeqCst) + 1);
            let dispatched =
                if self.1.swap(false, Ordering::SeqCst) { ezsdr_kernel::module_api::Dispatched::new_untimed(id, action, node) } else { ezsdr_kernel::module_api::Dispatched::new(id, action, node) };
            match waveform {
                Some(waveform) => dispatched.with_waveform(waveform),
                None => dispatched,
            }
        })
    }
}

struct Accepting;
impl ActionSubmitter for Accepting {
    fn submit(&self, _action: Action) -> Result<ActionId, Vec<Violation>> {
        Ok(ActionId(1))
    }
}

#[derive(Default)]
struct Sink {
    queue: Mutex<VecDeque<BlockRef>>,
    drops: AtomicU64,
    /// Some(n): a link that applies back-pressure, `Full` (keeping nothing) once n blocks are queued.
    limit: Mutex<Option<usize>>,
}
impl DataLink for Sink {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        let mut queue = self.queue.lock().unwrap();
        if self.limit.lock().unwrap().is_some_and(|limit| queue.len() >= limit) {
            return PublishOutcome::Full;
        }
        queue.push_back(block);
        PublishOutcome::Accepted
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
        // A set limit models a consumer that has stopped taking blocks: the producer sees a
        // `Block` link (RM-38, SC-20a); with no limit this double is drop-class.
        if self.limit.lock().unwrap().is_some() { BackPressure::Block } else { BackPressure::DropOldest }
    }
}

/// One Run's shared time, clocks, inputs and medium.
struct World {
    clocks: Arc<ClockRegistry>,
    auth: Arc<ManualTimeAuthority>,
    medium: Arc<Medium>,
    inputs: Arc<Mutex<BTreeMap<ContentHash, Arc<[u8]>>>>,
    environment: Arc<BTreeMap<Namespace, serde_json::Value>>,
}

impl World {
    fn new(environment: serde_json::Value) -> World {
        World::with_root(environment, 1_000_000_000)
    }

    fn with_root(environment: serde_json::Value, root_hz: u64) -> World {
        let clocks = Arc::new(ClockRegistry::new());
        clocks.register(ClockDomain::root(ROOT, Rational::new(root_hz, 1).unwrap(), EpochRef::Arbitrary { set_by: "test".to_owned() })).unwrap();
        let auth = Arc::new(ManualTimeAuthority::new(clocks.clone(), ROOT, &[], Pacing::FreeRunning).unwrap());
        let environment = environment.as_object().unwrap().iter().map(|(name, value)| (Namespace::parse(name).unwrap(), value.clone())).collect();
        World { clocks, auth, medium: Medium::new(), inputs: Arc::new(Mutex::new(BTreeMap::new())), environment: Arc::new(environment) }
    }

    /// Stores `samples` (one channel, interleaved) as an input and returns its reference.
    fn waveform(&self, samples: &[(f32, f32)]) -> InputRef {
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| re.to_le_bytes().into_iter().chain(im.to_le_bytes())).collect();
        let reference = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), Namespace::parse("ezsdr.input").unwrap(), "mem:test", &bytes);
        self.inputs.lock().unwrap().insert(reference.hash.clone(), bytes.into());
        reference
    }
}

struct Radio {
    mock: MockRadio,
    id: String,
    report: PrepareReport,
    events: Arc<EventCollector>,
    actions: Arc<Queue>,
    link: Arc<Sink>,
    /// The link on `rx0_sc16`, when the Run asked for the sc16 view (RM-2).
    link16: Option<Arc<Sink>>,
    /// The link on `rx1`, when the Run asked for the second receive stream (#144's tests; nothing reads it).
    _link1: Option<Arc<Sink>>,
}

struct Options<'a> {
    profile: &'a str,
    fragment: &'a str,
    id: &'a str,
    constraints: &'a [(&'a str, Constraint)],
    selector: &'a [(&'a str, Value)],
    medium: bool,
    /// Also attach a link to `rx0_sc16`.
    sc16: bool,
    /// Also attach a link to `rx1`.
    rx1: bool,
    /// Attach no receive link at all (#144's tests).
    unlinked: bool,
    /// Stage implementations `sim.radios` may name besides the built-in ones (MR-44).
    stages: Vec<ezsdr_sim::stage::StageImpl>,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Options {
            profile: "ideal",
            fragment: "radio",
            id: "mock",
            constraints: &[("radio.tx.c0.stream", Constraint::Eq { value: Scalar::Int(0) })],
            selector: &[],
            medium: true,
            sc16: false,
            rx1: false,
            unlinked: false,
            stages: Vec::new(),
        }
    }
}

fn prepare(world: &World, options: Options<'_>) -> Result<Radio, ModuleError> {
    let (mut selector, version) = if options.profile == "x3xx" {
        (layout_support::mock_x3xx_selector(options.id, &["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]), Version::new(0, 1, 0))
    } else {
        (layout_support::ideal_selector(options.id, 2, 2), Version::new(2, 0, 0))
    };
    for (name, value) in options.selector {
        selector.insert(Ident::parse(name).unwrap(), value.clone());
    }
    let binding = Binding { module: module_ref().into(), selector, profile: Some(ProfileRef { name: options.profile.to_owned(), version }.into()), feed: None };
    let mut mock = MockRadio::from_binding(&binding).unwrap().with_stages(options.stages);
    if options.medium {
        mock = mock.with_medium(world.medium.clone());
    }
    let mut registry = ezsdr_kernel::module_api::ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    let mut kinds = EventKindRegistry::new();
    ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();
    ezsdr_sim::register(&mut registry, &mut checks, &mut kinds).unwrap();
    let event_kinds = kinds.kinds();
    let id = options.id.to_owned();
    let pairs: Vec<_> = [rid(&id), rid(&format!("{id}/rx/s0")), rid(&format!("{id}/rx/s1")), rid(&format!("{id}/tx/s0")), rid(&format!("{id}/tx/s1"))]
        .into_iter()
        .map(|node| EventSource::Node { node })
        .flat_map(|source| event_kinds.iter().cloned().map(move |kind| (source.clone(), kind)))
        .collect();
    let events = Arc::new(EventCollector::new(&pairs, &event_kinds, 4096, &Policy::default()).decoding(&kinds));
    let actions = Arc::new(Queue::default());
    let link = Arc::new(Sink::default());
    let link16 = options.sc16.then(|| Arc::new(Sink::default()));
    // #144: a transmit-only radio (`rx: 0`) has no receive port to link and no receive channel to request.
    let no_rx = options.selector.iter().any(|(name, value)| *name == "rx" && *value == Value::from(0_i64));
    let link1 = (options.rx1 && !options.unlinked).then(|| Arc::new(Sink::default()));
    let ctx = {
        let mut ctx = PrepareContext::testing(EventSource::Node { node: rid(&id) }, world.auth.clone(), world.clocks.clone(), events.clone(), actions.clone(), Arc::new(Accepting));
        ctx.run = RunId::from_string("mock-channel".to_owned());
        ctx.environment = world.environment.clone();
        ctx.inputs = world.inputs.clone();
        ctx.links =
            if no_rx || options.unlinked { Vec::new() } else { vec![AttachedPort::new(Ident::parse(options.fragment).unwrap(), Ident::parse("rx0").unwrap(), Endpoint::StreamOut(link.clone()))] };
        if let Some(link16) = &link16 {
            ctx.links.push(AttachedPort::new(Ident::parse(options.fragment).unwrap(), Ident::parse("rx0_sc16").unwrap(), Endpoint::StreamOut(link16.clone())));
        }
        if let Some(link1) = &link1 {
            ctx.links.push(AttachedPort::new(Ident::parse(options.fragment).unwrap(), Ident::parse("rx1").unwrap(), Endpoint::StreamOut(link1.clone())));
        }
        ctx.host_budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 5_000_000_000)).unwrap();
        ctx
    };
    // RM-30: no channel is in a stream unless a request puts it there; these runs receive on c0.
    let mut constraints: Vec<_> = options.constraints.iter().map(|(name, constraint)| (key(name), constraint.clone())).collect();
    if !no_rx && !constraints.iter().any(|(name, _)| name.as_str() == "radio.rx.c0.stream") {
        constraints.push((key("radio.rx.c0.stream"), Constraint::Eq { value: Scalar::Int(0) }));
    }
    let requested = Requested { resource: rid(&id), constraints: constraints.into_iter().collect() };
    let fragment = Fragment { id: Ident::parse(options.fragment).unwrap(), instance: module_ref(), role: Role::Provider, content: json!({ "selector": {}, "requested": requested }) };
    let report = mock.prepare(&fragment, ctx)?;
    Ok(Radio { mock, id, report, events, actions, link, link16, _link1: link1 })
}

impl Radio {
    fn push(&self, action: Action) {
        self.actions.0.lock().unwrap().push_back((action, None));
    }

    /// A burst the Kernel dispatches with the bytes of its generated waveform (MA-14, RS-44b).
    fn push_generated(&self, action: Action, waveform: ezsdr_kernel::module_api::GeneratedWaveform) {
        self.actions.0.lock().unwrap().push_back((action, Some(waveform)));
    }

    fn tx_domain(&self, world: &World) -> ClockDomainId {
        world.clocks.sample_clock_records().iter().rev().find(|record| record.stream() == Some(&rid(&format!("{}/tx/s0", self.id)))).unwrap().domain
    }

    /// Every received sample of channel `channel`, by sample index, in arrival order.
    fn received(&self, channel: usize) -> Vec<(i64, f32, f32)> {
        self.received_all().into_iter().nth(channel).unwrap_or_default()
    }

    /// Every received sample of every channel, drained from the link in one pass.
    fn received_all(&self) -> Vec<Vec<(i64, f32, f32)>> {
        let mut out: Vec<Vec<(i64, f32, f32)>> = Vec::new();
        while let Some((block, _)) = self.link.receive() {
            let header = block.header().clone();
            let bytes = block.host_bytes().unwrap();
            let len = header.len as usize;
            let channels = header.channels as usize;
            assert_eq!(bytes.len(), channels * len * 8);
            out.resize_with(out.len().max(channels), Vec::new);
            for (channel, samples) in out.iter_mut().enumerate().take(channels) {
                for index in 0..len {
                    let (re, im) = ezsdr_hostmem::read_cf32(bytes, len, channel, index);
                    samples.push((header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap() + index as i64, re, im));
                }
            }
        }
        out
    }

    /// Every received sample of the sc16 view's channel `channel` as its `(tick, I, Q)` codes, drained from its link in one pass; the bytes are read here, not through `ezsdr_hostmem`.
    fn received16(&self, channel: usize) -> Vec<(i64, i16, i16)> {
        let link = self.link16.as_ref().expect("the Run attached an sc16 link");
        let mut out = Vec::new();
        while let Some((block, _)) = link.receive() {
            let header = block.header().clone();
            assert_eq!(header.contract.as_str(), "ezsdr.stream.sc16");
            let bytes = block.host_bytes().unwrap();
            let len = header.len as usize;
            assert!(bytes.len() >= len * header.channels as usize * 4, "the block's bytes hold its samples");
            let first = header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap();
            for index in 0..len {
                let at = (channel * len + index) * 4;
                out.push((first + index as i64, i16::from_le_bytes([bytes[at], bytes[at + 1]]), i16::from_le_bytes([bytes[at + 2], bytes[at + 3]])));
            }
        }
        out
    }

    fn section(&self, name: &str) -> serde_json::Value {
        // MR-27: every section name carries this instance's own id, so two Mocks in one
        // Run do not overwrite each other's records.
        self.mock.instance().sections[&Namespace::parse(&format!("ezsdr.radio.mock.{name}")).unwrap()].clone()
    }

    fn drain_events(&self) -> Vec<Event> {
        self.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
    }
}

fn burst(radio: &Radio, world: &World, waveform: InputRef, at: i64, repeat: bool) -> Action {
    Action::TxBurst {
        target: tgt(&format!("{}/tx/s0", radio.id)),
        waveform: waveform.into(),
        repeat,
        at: AbsoluteDeadline::new(TimePoint::new(radio.tx_domain(world), at)),
        requested_at: None,
        late_policy: LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    }
}

fn step(world: &World, radios: &mut [&mut Radio], tick: i64) {
    world.auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
    for radio in radios.iter_mut() {
        radio.mock.step(TimePoint::new(ROOT, tick)).unwrap();
    }
}

/// One round that may fail: the Mock's own answer to `step`.
fn try_step(world: &World, radio: &mut Radio, tick: i64) -> Result<ezsdr_kernel::module_api::StepOutcome, ModuleError> {
    world.auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
    radio.mock.step(TimePoint::new(ROOT, tick))
}

fn loopback(noise: Option<f64>) -> serde_json::Value {
    let mut channel = json!({ "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] });
    if let Some(noise) = noise {
        channel["noise_dbfs_at_0db_gain"] = json!({ "radio": noise });
    }
    json!({ "sim.channel": channel })
}

/// The sc16 grid's step, `fl32(1/32767)`, written out here (not taken from `ezsdr_hostmem`) so that a rule change turns the tests red.
const SCALE: f32 = f32::from_bits(0x3800_0100);

/// The grid value of the sc16 code `q`, exact in `f32`: a sample on the grid passes the Mock's sc16 quantization unchanged.
fn d(q: i16) -> f32 {
    f32::from(q) * SCALE
}

/// A receive-side sc16 quantization (RM-2) moves each component by at most half a step, `h = 0.5 / 32767 = 1.53e-5`, so a magnitude by at most
/// `sqrt(2) h = 2.16e-5`; 2.2e-5 holds with float slack. The transmit side is on the grid and adds nothing, and before S5 the Mock adds nothing.
const RX_MAGNITUDE_BOUND: f32 = 2.2e-5;
/// What the wire carries for an f64 value after the gain (MR-35): cast to f32, `rne(fl32(x * 32767))` clamped to the `i16` range, then `d`. The rule as the spec states it,
/// written out here; the tests with fixed values pin it to numpy float32 literals.
fn wire(x: f64) -> f32 {
    d((x as f32 * 32_767.0).round_ties_even().clamp(-32_768.0, 32_767.0) as i16)
}
const HALF: f32 = 16384.0 * SCALE; // d(16384)
const QUARTER: f32 = 8192.0 * SCALE; // d(8192)

/// The ramp `(n + 1) / 4096, -(n + 1) / 8192` rounded to the sc16 grid: codes `8 (n + 1)` and `-4 (n + 1)`, exact (up to `len` 4 095).
fn ramp(len: usize) -> Vec<(f32, f32)> {
    (0..len).map(|n| (d(8 * (n as i16 + 1)), d(-4 * (n as i16 + 1)))).collect()
}

/// Two started `ideal` Mocks, `a` (device `dev_a`) and `b` (device `dev_b`), at the given
/// sample rates, each with one transmit channel.
fn two(environment: serde_json::Value, a_rate: f64, b_rate: f64) -> (World, Radio, Radio) {
    let world = World::new(environment);
    let a_constraints =
        [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(a_rate).unwrap())), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(a_rate).unwrap()))];
    let b_constraints =
        [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(b_rate).unwrap())), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(b_rate).unwrap()))];
    let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &a_constraints, ..Options::default() }).unwrap();
    let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", constraints: &b_constraints, ..Options::default() }).unwrap();
    for radio in [&mut a, &mut b] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    (world, a, b)
}

fn a_into_b() -> serde_json::Value {
    json!({ "sim.seed": 5, "sim.channel": { "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 }] } })
}

fn ordered(world: &World, a: &mut Radio, b: &mut Radio, tick: i64, a_first: bool) {
    if a_first { step(world, &mut [a, b], tick) } else { step(world, &mut [b, a], tick) }
}

/// Steps the radios at every due wakeup up to and including `until`, as MA-30's loop does.
fn run_to(world: &World, radios: &mut [&mut Radio], until: i64) {
    while let Some(due) = world.auth.next_due() {
        if due.ticks_in(ROOT).unwrap() > until {
            break;
        }
        step(world, radios, due.ticks_in(ROOT).unwrap());
    }
}

fn records(radio: &Radio) -> Vec<BurstRecord> {
    serde_json::from_value(radio.section("bursts")).unwrap()
}

#[test]
fn mr_31_channel_mode_needs_a_medium_a_zero_pattern_and_valid_channels() {
    let world = World::new(loopback(None));
    let refusal = |result: Result<Radio, ModuleError>| result.err().expect("prepare must be refused").message;
    assert!(refusal(prepare(&world, Options { medium: false, ..Options::default() })).starts_with("MR-31: the environment declares sim.channel"));
    let ramp_pattern = [("rx_test_pattern", Value::from("ramp".to_owned()))];
    assert!(refusal(prepare(&world, Options { selector: &ramp_pattern, ..Options::default() })).starts_with("MR-31: a channel-coupled Mock takes no receive test pattern"));

    let wide = World::new(json!({ "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 2, "rx": "radio", "rx_channel": 0, "gain_db": 0 }] } }));
    assert!(refusal(prepare(&wide, Options { profile: "x3xx", ..Options::default() })).contains("names a channel beyond this profile's 2"));
    let deep = World::new(json!({ "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 2, "gain_db": 0 }] } }));
    assert!(refusal(prepare(&deep, Options { profile: "x3xx", ..Options::default() })).contains("names a channel beyond this profile's 2"));

    let first = prepare(&world, Options::default()).unwrap();
    assert_eq!(first.mock.instance().fidelity.rf, RfFidelity::ImpairmentModel);
    assert!(refusal(prepare(&world, Options { id: "other", ..Options::default() })).starts_with("MR-31: CH-6: radio has already joined"));
    let malformed = World::new(json!({ "sim.channel": [] }));
    assert!(refusal(prepare(&malformed, Options::default())).starts_with("MR-7: CH-1: "));

    let ghost = World::new(json!({ "sim.channel": { "couplings": [{ "tx": "ghost", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0 }] } }));
    let mut lonely = prepare(&ghost, Options::default()).unwrap();
    assert!(lonely.mock.arm().unwrap_err().message.starts_with("MR-31: the channel names ghost, which did not join its medium"));

    let plain = World::new(json!({}));
    let unchanneled = prepare(&plain, Options { medium: false, ..Options::default() }).unwrap();
    assert_eq!(unchanneled.mock.instance().fidelity.rf, RfFidelity::None);
}

#[test]
fn mr_31_a_self_coupled_refusal_names_the_failing_clauses_maximum() {
    // MR-31: unequal counts on a self-coupling; a tx-only violation names tx's maximum, an rx-only one rx's.
    let refusal = |selector: &[(&str, Value)], coupling: serde_json::Value| {
        let world = World::new(json!({ "sim.channel": { "couplings": [coupling] } }));
        prepare(&world, Options { profile: "ideal", selector, ..Options::default() }).err().expect("prepare must be refused").message
    };
    let tx_only = [("rx", Value::from(2_i64)), ("tx", Value::from(1_i64))];
    let message = refusal(&tx_only, json!({ "tx": "radio", "tx_channel": 1, "rx": "radio", "rx_channel": 0, "gain_db": 0 }));
    assert!(message.contains("names a channel beyond this profile's 1"), "{message}");
    let rx_only = [("rx", Value::from(1_i64)), ("tx", Value::from(2_i64))];
    let message = refusal(&rx_only, json!({ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 1, "gain_db": 0 }));
    assert!(message.contains("names a channel beyond this profile's 1"), "{message}");
}

#[test]
fn mr_32_a_loopback_receives_what_it_transmits() {
    let world = World::new(json!({ "sim.channel": { "couplings": [
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 },
        { "tx": "radio", "tx_channel": 1, "rx": "radio", "rx_channel": 0, "gain_db": 20.0 }
    ] } }));
    // Transmit channel 1 is in its own stream s1, which has a grid from `arm` but no burst: the burst on s0 lacks channel 1, and channel 1 must stay silent.
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c1.stream", eq(Scalar::from(1))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ("radio.tx.s1.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
    ];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let samples = ramp(3_000);
    let waveform = world.waveform(&samples);
    radio.push(burst(&radio, &world, waveform, 1_000, false));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 6_000_001);
    let received = radio.received(0);
    assert_eq!(received.len(), 6_000);
    for (k, re, im) in received {
        let expected = if (1_000..4_000).contains(&k) { samples[(k - 1_000) as usize] } else { (0.0, 0.0) };
        assert_eq!((re, im), expected, "sample {k}");
    }
    let stats = radio.section("stats");
    assert_eq!((stats["rx_clipped"].as_u64(), stats["tx_clipped"].as_u64()), (Some(0), Some(0)));
}

/// MR-32, UR-21: a generated repeat keeps wrapping after its `Dispatched` and its `GeneratedWaveform` were dropped: the Provider holds its own copy of the bytes, and the samples the receiver hears are the
/// pattern's, wrap after wrap.
#[test]
fn mr_32_a_generated_repeat_keeps_wrapping_after_its_dispatched_was_dropped() {
    let world = World::new(loopback(None));
    let mut radio = prepare(&world, Options::default()).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let samples = ramp(2_000);
    {
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| re.to_le_bytes().into_iter().chain(im.to_le_bytes())).collect();
        let waveform = ezsdr_kernel::module_api::GeneratedWaveform::new(bytes);
        let mut action = burst(&radio, &world, world.waveform(&samples), 1_000, true);
        if let Action::TxBurst { waveform: reference, .. } = &mut action {
            *reference = waveform.reference();
        }
        radio.push_generated(action, waveform);
        step(&world, &mut [&mut radio], 0);
    }
    // Everything the test held is gone; the repeat plays on: 5 000 samples from sample 1 000 are two and a half wraps of the pattern.
    step(&world, &mut [&mut radio], 6_000_001);
    let received = radio.received(0);
    assert_eq!(received.len(), 6_000);
    for (k, re, im) in received {
        let expected = if k >= 1_000 { samples[((k - 1_000) % 2_000) as usize] } else { (0.0, 0.0) };
        assert_eq!((re, im), expected, "sample {k}");
    }
    radio.mock.stop(ezsdr_kernel::module_api::StopMode::Orderly).unwrap();
    let records: Vec<BurstRecord> = serde_json::from_value(radio.section("bursts")).unwrap();
    assert_eq!(records.len(), 1, "{records:?}");
    assert!(records[0].wraps >= 2, "{:?}", records[0]);
    assert_eq!(records[0].waveform_len, Some(2_000));
}

#[test]
fn mr_32_waveform_refusals() {
    let world = World::new(loopback(None));
    let mut radio = prepare(&world, Options::default()).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let absent = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), Namespace::parse("ezsdr.input").unwrap(), "mem:none", &[0u8; 80]);
    let mut short = world.waveform(&ramp(10));
    short.size_bytes = 72;
    let not_finite = world.waveform(&[(f32::NAN, 0.0), (0.5, 0.5)]);
    for (waveform, at) in [(absent, 100), (short, 200), (not_finite, 300)] {
        radio.push(burst(&radio, &world, waveform, at, false));
    }
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    let rejected = radio.section("rejected");
    let reasons: Vec<&str> = rejected.as_array().unwrap().iter().map(|row| row["reason"].as_str().unwrap()).collect();
    assert_eq!(reasons, ["RM-13: the burst's waveform has no bytes", "RM-13: the waveform's bytes do not have its size_bytes", "RM-13: a waveform sample is not finite",]);
    assert_eq!(radio.drain_events().iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count(), 3);
    assert!(radio.received(0).iter().all(|(_, re, im)| (*re, *im) == (0.0, 0.0)));
}

#[test]
fn mr_32_a_the_waveform_refusals_hold_their_place_in_handle_tx_burst() {
    // MR-16 as VB-7 amended: the three MR-32 waveform refusals precede MR-17's decision.
    // A refusal moved after `decide` would answer a late burst with a TIME_ERROR.
    // `mr_32_waveform_refusals` cannot see it, because its three bursts are on time.
    // `ideal` has no lead, so a target in the past is late and MR-17 would drop it.
    // RM-13's waveform refusals hold in every mode; here the burst is in channel mode, where the bytes are also decoded.
    {
        let world = World::new(loopback(None));
        let mut radio = prepare(&world, Options::default()).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        step(&world, &mut [&mut radio], 0);
        let absent = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), Namespace::parse("ezsdr.input").unwrap(), "mem:none", &[0u8; 80]);
        let mut late = burst(&radio, &world, absent, 1, false);
        if let Action::TxBurst { late_policy, .. } = &mut late {
            *late_policy = LatePolicy::DropAndFlag;
        }
        radio.push(late);
        step(&world, &mut [&mut radio], 1_500);
        assert!(
            radio.drain_events().iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR),
            "the MR-32 refusal precedes MR-17's decision, so a late burst with absent bytes is not a TIME_ERROR"
        );
        assert_eq!(radio.section("rejected")[0]["reason"], "RM-13: the burst's waveform has no bytes");
    }
    // The order of MR-32's refusal and the repeat limits is observable only on a Replay radio, whose limits are tighter than a burst's (8c-1c).
}

#[test]
fn mr_17_a_a_target_whose_instant_has_passed_is_late_in_channel_mode_too() {
    // MR-17 as VB-5 amended: the rounded-up instant reaches `LatePolicy::decide` in every
    // mode. `mr_17_a_target_whose_instant_has_passed_is_late_even_on_the_floor_sample`
    // runs with `medium: false`, so a floor used only in channel mode would pass it.
    let world = World::new(loopback(None));
    let mut radio = prepare(&world, Options::default()).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    step(&world, &mut [&mut radio], 0);
    let waveform = world.waveform(&ramp(10));
    let mut late = burst(&radio, &world, waveform, 1, false);
    if let Action::TxBurst { late_policy, .. } = &mut late {
        *late_policy = LatePolicy::DropAndFlag;
    }
    radio.push(late);
    step(&world, &mut [&mut radio], 1_500);
    let events = radio.drain_events();
    let time_errors: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
    assert_eq!(time_errors.len(), 1, "sample 1 is at 1 000 ns, before the round at 1 500 ns");
    assert_eq!(time_errors[0].payload["outcome"], "drop");
    assert_eq!(time_errors[0].payload["late_by_ns"], 1_000, "measured from the first transmit sample at or after the round");
    assert_eq!(time_errors[0].time, TimePoint::new(radio.tx_domain(&world), 1), "the event's time is the round's instant in the transmit clock, floored");
    assert_eq!(radio.section("rejected")[0]["reason"], "MR-17: the late policy dropped the burst");
}

#[test]
fn mr_25_a_stopped_burst_transmits_every_sample_before_the_stop() {
    for environment in [loopback(None), json!({})] {
        let channelled = environment.get("sim.channel").is_some();
        let world = World::new(environment);
        let mut radio = prepare(&world, Options { medium: channelled, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        let samples = ramp(1_000);
        let waveform = world.waveform(&samples);
        radio.push(burst(&radio, &world, waveform, 0, true));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 2_000_001);
        let held = world.waveform(&[(0.75, 0.75)]);
        radio.push(burst(&radio, &world, held, 4_000, true));
        step(&world, &mut [&mut radio], 2_000_001);
        radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        step(&world, &mut [&mut radio], 2_500_500);
        step(&world, &mut [&mut radio], 6_000_001);
        let records: Vec<BurstRecord> = serde_json::from_value(radio.section("bursts")).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].end, BurstEnd::Stop);
        assert_eq!(records[0].samples, 2_501, "the samples before the stop instant 2 500 500 are 0 … 2 500");
        let rejected = radio.section("rejected");
        assert_eq!(rejected.as_array().unwrap().len(), 1, "the held burst starts inside the open repeat: refused at receipt");
        assert!(rejected[0]["reason"].as_str().unwrap().contains("overlaps an accepted booking"));
        if channelled {
            for (k, re, im) in radio.received(0) {
                let expected = if k <= 2_500 { samples[(k % 1_000) as usize] } else { (0.0, 0.0) };
                assert_eq!((re, im), expected, "sample {k}");
            }
        }
    }
}

#[test]
fn mr_25_stop_hands_a_future_repeat_through_the_in_flight_window() {
    let t0 = 2_000_000_000;
    let world = World::new(loopback(None));
    let mut radio = prepare(&world, Options { profile: "x3xx", ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
    let samples = vec![(HALF, 0.0); 2_000];
    let waveform = world.waveform(&samples);
    radio.push(burst(&radio, &world, waveform, 2_004_000, true));
    radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    step(&world, &mut [&mut radio], t0);
    let records: Vec<BurstRecord> = serde_json::from_value(radio.section("bursts")).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!((records[0].samples, records[0].end), (6_000, BurstEnd::Stop));

    step(&world, &mut [&mut radio], t0 + 12_001_000);
    let received = radio.received(0);
    let sample = |k: i64| {
        received
            .iter()
            .find(|(at, _, _)| *at == k)
            .map(|(_, re, im)| (*re, *im))
            .unwrap_or_else(|| panic!("no loopback sample {k}; range={:?}..{:?}; bursts={:?}", received.first(), received.last(), radio.section("bursts")))
    };
    let first = sample(4_045);
    let last = sample(10_044);
    assert!((f32::hypot(first.0, first.1) - HALF).abs() < RX_MAGNITUDE_BOUND, "the future burst radiates: {first:?}");
    assert!((f32::hypot(last.0, last.1) - HALF).abs() < RX_MAGNITUDE_BOUND, "the last sample through Stop's handed frontier radiates: {last:?}");
    assert_eq!(sample(10_045), (0.0, 0.0), "radiation ends at the delayed cut");
}

#[test]
fn mr_25_stop_does_not_radiate_unhanded_window_edge_payload() {
    // The Stop cuts at t = 2_000_000 (H = t + W = 2_010_000, stop = H + 5). A (2_009_999) starts before H, so it may have been handed:
    // the region reaches its own front, 2_009_999 + 4 + 15 = 2_010_018 (RM-16). B at 2_010_020 is past the bound and is cancelled.
    let t0 = 2_000_000_000;
    let world = World::new(loopback(None));
    let mut radio = prepare(&world, Options { profile: "x3xx", ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
    let domain = radio.tx_domain(&world);
    radio.push(burst(&radio, &world, world.waveform(&[(0.0, HALF)]), 2_010_020, false));
    radio.push(burst(&radio, &world, world.waveform(&[(HALF, 0.0)]), 2_009_999, false));
    radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    step(&world, &mut [&mut radio], t0);

    let initial_records = records(&radio);
    assert_eq!(initial_records.len(), 1, "only the one-sample A was handed over: {initial_records:?}");
    assert_eq!((initial_records[0].target, initial_records[0].samples), (TimePoint::new(domain, 2_009_999), 1));
    let rejected = radio.section("rejected");
    assert_eq!(rejected.as_array().unwrap().len(), 1, "the booking after the Stop's cut was cancelled");
    assert!(rejected[0]["reason"].as_str().unwrap().contains("cancelled by stop"), "{rejected:?}");

    // C at H+1 starts inside A's window: refused at receipt, not late (RM-15). Its policy is DropAndFlag: a SendAsap one
    // meeting only the Stop's region is moved past it (F36), which is tested in mock_radio.rs.
    let mut c = burst(&radio, &world, world.waveform(&[(0.0, HALF)]), 2_010_001, false);
    if let Action::TxBurst { late_policy, .. } = &mut c {
        *late_policy = LatePolicy::DropAndFlag;
    }
    radio.push(c);
    step(&world, &mut [&mut radio], t0);
    let rejected = radio.section("rejected");
    assert_eq!(rejected.as_array().unwrap().len(), 2);
    assert!(rejected[1]["reason"].as_str().unwrap().contains("overlaps an accepted booking"), "{rejected:?}");
    assert!(radio.drain_events().iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "a refused C is not late");

    // D at 2_010_018 is the first sample after A's region: on time.
    radio.push(burst(&radio, &world, world.waveform(&[(0.0, HALF)]), 2_010_018, false));
    step(&world, &mut [&mut radio], t0);
    assert!(radio.drain_events().iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "D at 2_010_018 is on time");

    step(&world, &mut [&mut radio], t0 + 12_006_001);
    let final_records = records(&radio);
    assert_eq!(final_records.len(), 2, "only A and on-time D have records: {final_records:?}");
    assert_eq!((final_records[1].target, final_records[1].samples), (TimePoint::new(domain, 2_010_018), 1));
    let received = radio.received(0);
    let sample = |k: i64| received.iter().find(|(at, _, _)| *at == k).map(|(_, re, im)| (*re, *im)).unwrap_or((0.0, 0.0));
    let handed = sample(10_044);
    assert!((f32::hypot(handed.0, handed.1) - HALF).abs() < RX_MAGNITUDE_BOUND, "A's payload through its exclusive end is radiated: {handed:?}");
    assert_eq!(sample(10_045), (0.0, 0.0), "the safe restart gap is not payload handed at Stop");
    assert_eq!(sample(10_046), (0.0, 0.0), "refused C radiated nothing");
    let d_sample = sample(10_063);
    assert!((f32::hypot(d_sample.0, d_sample.1) - HALF).abs() < RX_MAGNITUDE_BOUND, "on-time D at 2_010_018 radiates: {d_sample:?}");
    assert_eq!(sample(10_064), (0.0, 0.0), "radiation ends after D");
    assert_eq!(sample(10_065), (0.0, 0.0), "B, cancelled by the Stop, radiated nothing");
}

/// RM-16 (Mock, window edge): a booking inside a dropped short head's region, `[stop, 2_010_018)`, follows its late policy. DropAndFlag
/// refuses it at receipt; SendAsapAndFlag moves it to the region's end, 2_010_018, with `TIME_ERROR { send_asap }`. Each policy runs on its
/// own world. Untimed placement after the region is in mock_radio.rs.
#[test]
fn mr_25_a_booking_in_a_dropped_head_s_region_follows_its_late_policy() {
    let t0 = 2_000_000_000;
    for policy in [LatePolicy::DropAndFlag, LatePolicy::SendAsapAndFlag] {
        let case = format!("{policy:?}");
        let world = World::new(loopback(None));
        let mut radio = prepare(&world, Options { profile: "x3xx", ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
        let domain = radio.tx_domain(&world);
        radio.push(burst(&radio, &world, world.waveform(&[(0.0, HALF)]), 2_009_999, false));
        radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        step(&world, &mut [&mut radio], t0);
        assert_eq!(records(&radio).len(), 1, "{case}: only A was handed over");

        let mut d = burst(&radio, &world, world.waveform(&[(0.0, HALF)]), 2_010_004, false);
        if let Action::TxBurst { late_policy, .. } = &mut d {
            *late_policy = policy;
        }
        radio.push(d);
        step(&world, &mut [&mut radio], t0);
        let events = radio.drain_events();
        let errors: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
        let refused = radio.section("rejected").as_array().unwrap().iter().any(|row| row["reason"].as_str().unwrap().contains("overlaps an accepted booking"));
        step(&world, &mut [&mut radio], t0 + 12_006_001);
        let records = records(&radio);
        match policy {
            LatePolicy::DropAndFlag => {
                assert!(refused, "{case}: {events:?}");
                assert!(errors.is_empty(), "{case}: a refused booking is not late: {errors:?}");
                assert_eq!(records.len(), 1, "{case}: {records:?}");
            }
            _ => {
                assert!(!refused, "{case}: {events:?}");
                assert_eq!(errors.len(), 1, "{case}: {events:?}");
                assert_eq!(errors[0].payload["outcome"], "send_asap", "{case}");
                assert_eq!(records.len(), 2, "{case}: {records:?}");
                assert_eq!((records[1].target, records[1].samples), (TimePoint::new(domain, 2_010_018), 1), "{case}");
            }
        }
    }
}

#[test]
fn mr_25_a_first_send_that_does_not_fit_the_window_is_not_handed_over() {
    // UR-22 (S3): a first send of 32 samples must fit the window; 31 samples of a 40-sample burst do not, 32 do.
    let t0 = 2_000_000_000;
    for (start, handed) in [(2_009_969, false), (2_009_968, true)] {
        let world = World::new(loopback(None));
        let mut radio = prepare(&world, Options { profile: "x3xx", ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
        radio.push(burst(&radio, &world, world.waveform(&[(HALF, 0.0); 40]), start, false));
        radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        step(&world, &mut [&mut radio], t0);
        assert_eq!(!records(&radio).is_empty(), handed, "start {start}: {:?}", records(&radio));
    }
}

#[test]
fn mr_25_a_repeat_first_send_is_judged_at_32_samples() {
    // UR-22 (S3): a repeat's first send tiles its waveform to 32 samples, so a repeat of two needs 32 samples of window space.
    let t0 = 2_000_000_000;
    for (start, handed) in [(2_009_969, false), (2_009_968, true)] {
        let world = World::new(loopback(None));
        let mut radio = prepare(&world, Options { profile: "x3xx", ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
        radio.push(burst(&radio, &world, world.waveform(&[(HALF, 0.0); 2]), start, true));
        radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        step(&world, &mut [&mut radio], t0);
        assert_eq!(!records(&radio).is_empty(), handed, "start {start}: {:?}", records(&radio));
    }
}

#[test]
fn mr_17_a_one_sample_burst_uses_the_safe_sample() {
    // A one-sample burst holds its own sample and the next eighteen (RM-15, padded to four, then fifteen at 1 MS/s): a booking at 4003 or 4018 is refused at receipt, 4019 is the first free sample.
    let t0 = 2_000_000_000;
    for (target, refused) in [(2_004_003, true), (2_004_018, true), (2_004_019, false)] {
        let case = format!("B at sample {target}");
        let world = World::new(loopback(None));
        let mut radio = prepare(&world, Options { profile: "x3xx", ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
        let domain = radio.tx_domain(&world);
        let a = world.waveform(&[(HALF, 0.0)]);
        let b = world.waveform(&[(0.0, HALF)]);
        radio.push(burst(&radio, &world, a, 2_004_000, false));
        radio.push(burst(&radio, &world, b, target, false));
        step(&world, &mut [&mut radio], t0);

        let rejected = radio.mock.instance().sections.get(&Namespace::parse("ezsdr.radio.mock.rejected").unwrap()).map_or(0, |rows| rows.as_array().unwrap().len());
        assert_eq!(rejected, usize::from(refused), "{case}");
        if refused {
            assert!(radio.section("rejected")[0]["reason"].as_str().unwrap().contains("overlaps an accepted booking"), "{case}");
        }
        let errors: Vec<_> = radio.drain_events().into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
        assert!(errors.is_empty(), "{case}: {errors:?}");

        step(&world, &mut [&mut radio], t0 + 6_100_001);
        let records = records(&radio);
        assert_eq!(records.len(), if refused { 1 } else { 2 }, "{case}: {records:?}");
        assert_eq!(records[0].target, TimePoint::new(domain, 2_004_000));
        assert_eq!(records[0].samples, 1);
        if !refused {
            assert_eq!(records[1].target, TimePoint::new(domain, target), "{case}: actual B start");
            assert_eq!(records[1].samples, 1);
        }
        let received = radio.received(0);
        let sample = |k: i64| received.iter().find(|(at, _, _)| *at == k).map(|(_, re, im)| (*re, *im)).unwrap_or((0.0, 0.0));
        assert!((f32::hypot(sample(4_045).0, sample(4_045).1) - HALF).abs() < RX_MAGNITUDE_BOUND, "{case}: A's sample; records={records:?}");
        let b_sample = sample(target - 2_004_000 + 4_045);
        if refused {
            assert_eq!(b_sample, (0.0, 0.0), "{case}: refused B radiated");
        } else {
            assert!((f32::hypot(b_sample.0, b_sample.1) - HALF).abs() < RX_MAGNITUDE_BOUND, "{case}: B's actual loopback start {b_sample:?}");
        }
    }
}

#[test]
fn mr_25_repeated_stop_preserves_handed_samples() {
    let t0 = 2_000_000_000;
    for (running, second_delay) in [(false, 0), (false, 1_000_000), (true, 0), (true, 1_000_000)] {
        let case = format!("running={running}, second Stop +{second_delay} ns");
        let world = World::new(loopback(None));
        let mut radio = prepare(&world, Options { profile: "x3xx", ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
        let start = if running { 2_002_000 } else { 2_004_000 };
        let handover = if running { 2_014_000 } else { 2_010_000 };
        let waveform = world.waveform(&vec![(HALF, 0.0); 2_000]);
        radio.push(burst(&radio, &world, waveform, start, true));
        step(&world, &mut [&mut radio], t0);
        let first_stop_at = if running { t0 + 4_000_000 } else { t0 };
        if running {
            step(&world, &mut [&mut radio], first_stop_at);
        }
        radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        step(&world, &mut [&mut radio], first_stop_at);
        radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        step(&world, &mut [&mut radio], first_stop_at + second_delay);

        let records = records(&radio);
        assert_eq!(records.len(), 1, "{case}: {records:?}");
        assert_eq!((records[0].samples, records[0].end), ((handover - start) as u64, BurstEnd::Stop), "{case}");
        step(&world, &mut [&mut radio], t0 + 20_001_000);
        let received = radio.received(0);
        let sample = |k: i64| received.iter().find(|(at, _, _)| *at == k).map(|(_, re, im)| (*re, *im)).unwrap_or((0.0, 0.0));
        for k in [start - 2_000_000 + 45, handover - 1 - 2_000_000 + 45] {
            let got = sample(k);
            assert!(
                (f32::hypot(got.0, got.1) - HALF).abs() < RX_MAGNITUDE_BOUND,
                "{case}: handed sample {k} was recalled: {got:?}; records={records:?}; tail={:?}",
                received.iter().filter(|(at, _, _)| *at >= 14_035).collect::<Vec<_>>()
            );
        }
        assert_eq!(sample(handover - 2_000_000 + 45), (0.0, 0.0), "{case}: radiation continued past the first Stop's handed front");
    }
}

#[test]
fn mr_33_gain_scales_the_samples() {
    let world = World::new(loopback(None));
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.gain_db", eq(Scalar::try_from(-6.0).unwrap())), ("radio.rx.c0.gain_db", eq(Scalar::try_from(12.0).unwrap()))];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let waveform = world.waveform(&[(0.5, 0.25)]);
    radio.push(burst(&radio, &world, waveform, 0, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 6_000_001);
    // The gains asked at the start scale every sample: -6 dB on transmit, +12 dB on receive. The sent pair is the codes (16384, 8192); the +6 dB net gives codes
    // 32690 = 0x3f7f65ff and 16345 = 0x3eff65ff (numpy float32: the transmit side is exact on the grid, the receive value is rounded once, after the gain).
    // `received` drains the link: read it once.
    let received = radio.received(0);
    assert_eq!(received.len(), 6_000);
    for (k, re, im) in received {
        assert_eq!((re.to_bits(), im.to_bits()), (0x3f7f_65ff, 0x3eff_65ff), "sample {k}: ({re}, {im})");
    }
}

#[test]
fn mr_33_a_receiver_hears_only_its_own_frequency() {
    // CH-4's gate is the overlap of the two bands: at 1 MS/s a 1 GHz difference leaves none.
    for (tx, rx, heard) in [(2.0e9, 2.0e9, true), (2.0e9, 1.0e9, false)] {
        let world = World::new(loopback(None));
        let constraints =
            [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(tx).unwrap())), ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(rx).unwrap()))];
        let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        let waveform = world.waveform(&[(HALF, QUARTER)]);
        radio.push(burst(&radio, &world, waveform, 0, true));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 6_000_001);
        for (k, re, im) in radio.received(0) {
            assert_eq!((re, im), if heard { (HALF, QUARTER) } else { (0.0, 0.0) }, "tx {tx} rx {rx} sample {k}");
        }
    }
}

#[test]
fn mr_34_a_restart_at_t0_takes_the_snapshot_in_its_row_and_in_the_channel_model() {
    // RM-25, MR-27, MR-33, RM-43: a `Stop`, a value change and a `start_rx` handled in one step at T0 cut the Run's first segment with no sample (no row) and restart the stream at its origin:
    // the restart begins its own segment, and both its row and the channel it hears on state the restart's snapshot (2 GHz), not the Run's (1 GHz).
    let world = World::new(loopback(None));
    let constraints =
        [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(2.0e9).unwrap())), ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1.0e9).unwrap()))];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    radio.push(burst(&radio, &world, world.waveform(&[(HALF, QUARTER)]), 0, true));
    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    radio.push(Action::UpdateParameter { target: tgt("mock"), key: key("radio.rx.c0.frequency_hz"), value: Value::num(2.0e9).unwrap(), class: UpdateClass::Cold, at: None });
    radio.push(Action::Command { target: tgt("mock/rx/s0"), ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params: BTreeMap::new(), at: None });
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 6_000_001);
    let rows = radio.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.segments").unwrap()].as_array().unwrap().iter().filter(|row| row["direction"] == "rx").cloned().collect::<Vec<_>>();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0]["sequence"].as_u64().is_some(), "the restart's row names its command: {}", rows[0]);
    assert_eq!(rows[0]["values"]["c0"]["frequency_hz"].as_f64(), Some(2.0e9), "{}", rows[0]);
    let stats = &radio.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()];
    assert_eq!(stats["rx_stops_applied"], serde_json::json!(1), "{stats}");
    let received = radio.received(0);
    assert!(!received.is_empty());
    for (k, re, im) in received {
        assert_eq!((re, im), (HALF, QUARTER), "sample {k}: the receiver is tuned to the transmitter's 2 GHz");
    }
}

/// The root tick of sample `k` of the transmit clock `domain`.
fn tx_root(world: &World, domain: ClockDomainId, k: i64) -> i64 {
    match world.clocks.convert(TimePoint::new(domain, k), ROOT).unwrap() {
        ezsdr_kernel::time::Converted::Exact { point } => point.ticks_in(ROOT).unwrap(),
        ezsdr_kernel::time::Converted::Inexact { .. } => panic!("the transmit clock is on the root lattice"),
    }
}

#[test]
fn mr_33_a_transmit_value_takes_effect_at_the_next_burst_s_start() {
    // RM-21, MR-33, S1: burst A radiates at f1; after A's exclusive end the value becomes f2; burst B radiates at f2.
    // Receive channel 0 is tuned to f1 and channel 1 to f2, so each burst is heard on the channel of its frequency.
    let world = World::new(json!({ "sim.channel": { "couplings": [
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 },
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 1, "gain_db": 0.0 }
    ] } }));
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(2.0e9).unwrap())),
        ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(2.0e9).unwrap())),
        ("radio.rx.c1.stream", eq(Scalar::from(0))),
        ("radio.rx.c1.frequency_hz", eq(Scalar::try_from(1.0e9).unwrap())),
    ];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let domain = radio.tx_domain(&world);
    let (a, b) = (ramp(40), ramp(40));
    radio.push(burst(&radio, &world, world.waveform(&a), 0, false));
    step(&world, &mut [&mut radio], 0);
    let end_a = tx_root(&world, domain, 40);
    run_to(&world, &mut [&mut radio], end_a - 1);
    radio.push(Action::UpdateParameter { target: tgt("mock"), key: key("radio.tx.c0.frequency_hz"), value: Value::num(1.0e9).unwrap(), class: UpdateClass::Cold, at: None });
    step(&world, &mut [&mut radio], end_a);
    radio.push(burst(&radio, &world, world.waveform(&b), 1000, false));
    step(&world, &mut [&mut radio], end_a);
    run_to(&world, &mut [&mut radio], tx_root(&world, domain, 1040) + 6_000_000);
    let mut channels = radio.received_all().into_iter();
    let (heard_f1, heard_f2) = (channels.next().unwrap(), channels.next().unwrap());
    assert!(!heard_f1.is_empty() && !heard_f2.is_empty());
    for (k, re, im) in heard_f1 {
        let expected = if (0..40).contains(&k) { a[k as usize] } else { (0.0, 0.0) };
        assert_eq!((re, im), expected, "channel at f1, sample {k}");
    }
    for (k, re, im) in heard_f2 {
        let expected = if (1000..1040).contains(&k) { b[(k - 1000) as usize] } else { (0.0, 0.0) };
        assert_eq!((re, im), expected, "channel at f2, sample {k}");
    }
}

#[test]
fn mr_33_a_transmit_value_takes_effect_at_a_fractional_burst_start() {
    // RM-21, MR-33, S1: at 3 MS/s on the 1 GHz root, sample 1999 falls at root tick 666333⅓. The value staged for an empty stream
    // is in force at that exact instant, so a receiver tuned to f2 hears the burst's first sample and one tuned to f1 does not.
    let world = World::new(json!({ "sim.channel": { "couplings": [
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 },
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 1, "gain_db": 0.0 }
    ] } }));
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(3.0e6).unwrap())),
        ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(1.0e9).unwrap())),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(3.0e6).unwrap())),
        ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1.0e9).unwrap())),
        ("radio.rx.c1.stream", eq(Scalar::from(0))),
        ("radio.rx.c1.frequency_hz", eq(Scalar::try_from(2.0e9).unwrap())),
    ];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let burst_samples = ramp(10);
    radio.push(Action::UpdateParameter { target: tgt("mock"), key: key("radio.tx.c0.frequency_hz"), value: Value::num(2.0e9).unwrap(), class: UpdateClass::Cold, at: None });
    radio.push(burst(&radio, &world, world.waveform(&burst_samples), 1999, false));
    step(&world, &mut [&mut radio], 0);
    run_to(&world, &mut [&mut radio], 7_000_000);
    let mut channels = radio.received_all().into_iter();
    let (heard_f1, heard_f2) = (channels.next().unwrap(), channels.next().unwrap());
    assert!(!heard_f2.is_empty());
    for (k, re, im) in heard_f1 {
        assert_eq!((re, im), (0.0, 0.0), "channel at f1, sample {k}");
    }
    for (k, re, im) in heard_f2 {
        let expected = if (1999..2009).contains(&k) { burst_samples[(k - 1999) as usize] } else { (0.0, 0.0) };
        assert_eq!((re, im), expected, "channel at f2, sample {k}");
    }
}

/// The draws of MR-34 for a two-channel `x3xx` device: the receive and transmit phases.
struct Phases {
    rx: Vec<f64>,
    tx: Vec<f64>,
}

fn phases(seed: u64, device: &str) -> Phases {
    let mut rng = SimRng::new(seed, &format!("{device}/lo"));
    let mut draw = || 2.0 * std::f64::consts::PI * ((rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64);
    let mut pair = || vec![draw(), draw()];
    Phases { rx: pair(), tx: pair() }
}

#[test]
fn mr_34_the_deterministic_profile_keeps_every_phase_zero() {
    let environment = json!({ "sim.seed": 1, "sim.channel": { "couplings": [
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 1, "gain_db": 0.0 }
    ] } });
    let world = World::new(environment);
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0)))];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let waveform = world.waveform(&[(HALF, 0.0)]);
    radio.push(burst(&radio, &world, waveform, 0, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    assert!(radio.received(1).iter().all(|(_, re, im)| (*re, *im) == (HALF, 0.0)));
}

#[test]
fn mr_32_the_transmit_path_delay_shifts_a_loopback() {
    let t0 = 2_000_000_000;
    let world = World::new(json!({ "sim.seed": 3, "sim.channel": { "couplings": [
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }
    ] } }));
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.gain_db", eq(Scalar::try_from(6.0).unwrap()))];
    let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
    step(&world, &mut [&mut radio], t0);
    let samples = ramp(1_000);
    let waveform = world.waveform(&samples);
    radio.push(burst(&radio, &world, waveform, 2_002_000, false));
    step(&world, &mut [&mut radio], t0);
    step(&world, &mut [&mut radio], t0 + 4_000_001);
    let Phases { rx, tx, .. } = phases(3, "mock");
    let (sin, cos) = (tx[0] - rx[0]).sin_cos();
    for (k, re, im) in radio.received(0) {
        let n = k - 2_045;
        let (want_re, want_im) = if (0..1_000).contains(&n) {
            let (wr, wi) = samples[n as usize];
            // the transmit gain asked at the start scales every sample, which reaches the antenna 45 samples after its stamp
            let gain = 10f64.powf(6.0 / 20.0);
            (gain * (f64::from(wr) * cos - f64::from(wi) * sin), gain * (f64::from(wr) * sin + f64::from(wi) * cos))
        } else {
            (0.0, 0.0)
        };
        // The transmit value is on the grid (so it is the sent sample), the receive value is rounded once after the gain and the rotation.
        assert_eq!((re.to_bits(), im.to_bits()), (wire(want_re).to_bits(), wire(want_im).to_bits()), "sample {k}");
    }
}

#[test]
fn mr_36_clipping_at_full_scale_is_counted() {
    let world = World::new(loopback(None));
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.gain_db", eq(Scalar::try_from(20.0).unwrap()))];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let waveform = world.waveform(&[(2.0, -3.0), (0.05, 0.05), (0.05, 1.5), (0.02, 0.05)]);
    radio.push(burst(&radio, &world, waveform, 0, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    let received = radio.received(0);
    assert_eq!(received.len(), 2_000);
    for (k, re, im) in &received {
        // The transmit side sends codes (32767, -32768), (1638, 1638), (1638, 32767), (655, 1638) (numpy float32); the receive gain of 20 dB is asked at the start:
        // every sample is scaled by 10 and then quantized, saturating at 32767 and -32768 (the latter is reachable: D(-32768) = 0xbf800100).
        let expected = match k % 4 {
            0 => (d(32_767), d(-32_768)),
            1 => (d(16_380), d(16_380)),
            2 => (d(16_380), d(32_767)),
            _ => (d(6_550), d(16_380)),
        };
        assert_eq!((re.to_bits(), im.to_bits()), (expected.0.to_bits(), expected.1.to_bits()), "sample {k}: ({re}, {im})");
    }
    let stats = radio.section("stats");
    assert_eq!(stats["tx_clipped"], 2, "two waveform samples have a saturated component (2.0 and -3.0, 1.5), one of them only its imaginary part");
    assert_eq!(stats["rx_clipped"], 1_000, "two samples in four have a saturated component after the gain, one of them only its imaginary part");
}

#[test]
fn ch_09_the_receive_output_does_not_depend_on_the_stepping_order() {
    let run = |a_first: bool| {
        let world = World::new(json!({ "sim.seed": 5, "sim.channel": {
            "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 }],
            "noise_dbfs_at_0db_gain": { "b": -60.0 }
        } }));
        let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", ..Options::default() }).unwrap();
        let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", ..Options::default() }).unwrap();
        for radio in [&mut a, &mut b] {
            radio.mock.arm().unwrap();
            radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        }
        let samples = vec![(HALF, QUARTER); 2_000];
        let waveform = world.waveform(&samples);
        let order = |world: &World, a: &mut Radio, b: &mut Radio, tick: i64| {
            if a_first { step(world, &mut [a, b], tick) } else { step(world, &mut [b, a], tick) }
        };
        order(&world, &mut a, &mut b, 0);
        a.push(burst(&a, &world, waveform, 1_999, false));
        order(&world, &mut a, &mut b, 1_999_000);
        order(&world, &mut a, &mut b, 1_999_001);
        a.push(Action::Stop { target: Some(tgt("dev_a/tx/s0")) });
        order(&world, &mut a, &mut b, 2_000_500);
        order(&world, &mut a, &mut b, 6_000_001);
        (b.received(0), samples)
    };
    let (first, samples) = run(true);
    let (second, _) = run(false);
    assert_eq!(first, second);
    let at = |k: i64| first.iter().find(|(index, _, _)| *index == k).map(|(_, re, im)| (*re, *im)).unwrap();
    let near = |(re, im): (f32, f32), (want_re, want_im): (f32, f32)| (re - want_re).abs() < 0.01 && (im - want_im).abs() < 0.01;
    assert!(near(at(1_999), samples[0]));
    assert!(near(at(2_000), samples[1]));
    assert!(near(at(2_001), (0.0, 0.0)));
}

#[test]
fn mr_17_a_target_whose_instant_has_passed_is_late_even_on_the_floor_sample() {
    let world = World::new(json!({}));
    let mut radio = prepare(&world, Options { medium: false, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    step(&world, &mut [&mut radio], 0);
    let waveform = world.waveform(&ramp(10));
    let mut late = burst(&radio, &world, waveform, 1, false);
    if let Action::TxBurst { late_policy, .. } = &mut late {
        *late_policy = LatePolicy::DropAndFlag;
    }
    radio.push(late);
    step(&world, &mut [&mut radio], 1_500);
    let events = radio.drain_events();
    let time_errors: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
    assert_eq!(time_errors.len(), 1, "sample 1 is at 1 000 ns, before the round at 1 500 ns");
    assert_eq!(time_errors[0].payload["outcome"], "drop");
    assert_eq!(time_errors[0].payload["late_by_ns"], 1_000, "measured from the first transmit sample at or after the round");
    assert_eq!(time_errors[0].time, TimePoint::new(radio.tx_domain(&world), 1), "the event's time is the round's instant in the transmit clock, floored");
    assert_eq!(radio.section("rejected")[0]["reason"], "MR-17: the late policy dropped the burst");
}

#[test]
fn mr_25_a_stop_before_the_burst_with_a_new_value_cancels_it_and_keeps_the_value_of_record() {
    // S10 (R4, RM-21): a value taken on an empty stream, then a burst booked after it; a Stop before the burst's start cancels
    // it. The value stays the value of record: a later burst radiates at that frequency, and the cancelled one radiates nothing.
    let world = World::new(json!({ "sim.channel": { "couplings": [
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 },
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 1, "gain_db": 0.0 }
    ] } }));
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(2.0e9).unwrap())),
        ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(2.0e9).unwrap())),
        ("radio.rx.c1.stream", eq(Scalar::from(0))),
        ("radio.rx.c1.frequency_hz", eq(Scalar::try_from(2.4e9).unwrap())),
    ];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let domain = radio.tx_domain(&world);
    let (cancelled, later) = (ramp(40), ramp(40));
    radio.push(Action::UpdateParameter { target: tgt("mock"), key: key("radio.tx.c0.frequency_hz"), value: Value::num(2.4e9).unwrap(), class: UpdateClass::Cold, at: None });
    step(&world, &mut [&mut radio], 0);
    radio.push(burst(&radio, &world, world.waveform(&cancelled), 1000, false));
    step(&world, &mut [&mut radio], 0);
    let before_start = tx_root(&world, domain, 1000) - 1;
    run_to(&world, &mut [&mut radio], before_start);
    radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    step(&world, &mut [&mut radio], before_start);
    radio.push(burst(&radio, &world, world.waveform(&later), 20_000, false));
    step(&world, &mut [&mut radio], before_start);
    run_to(&world, &mut [&mut radio], tx_root(&world, domain, 20_040) + 6_000_000);
    let mut channels = radio.received_all().into_iter();
    let (heard_connect, heard_value) = (channels.next().unwrap(), channels.next().unwrap());
    assert!(heard_connect.iter().all(|(_, re, im)| (*re, *im) == (0.0, 0.0)), "nothing radiates at the connect frequency");
    for (k, re, im) in heard_value {
        let expected = if (20_000..20_040).contains(&k) { later[(k - 20_000) as usize] } else { (0.0, 0.0) };
        assert_eq!((re, im), expected, "the cancelled burst is not sent, and the later one uses the value of record, sample {k}");
    }
    let rejected = radio.section("rejected");
    assert!(rejected.as_array().unwrap().iter().any(|row| row["reason"].as_str().unwrap().contains("cancelled by stop")), "{rejected}");
}

#[test]
fn mr_25_a_stop_at_a_held_burst_s_start_silences_the_transmitter() {
    enum End {
        StopBefore,
        StopInTheRound,
    }
    for end in [End::StopBefore, End::StopInTheRound] {
        let world = World::new(loopback(None));
        let mut radio = prepare(&world, Options::default()).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        let first = world.waveform(&ramp(1_000));
        let second = world.waveform(&[(0.0, HALF)]);
        radio.push(burst(&radio, &world, first, 0, true));
        radio.push(burst(&radio, &world, second, 4_000, true));
        step(&world, &mut [&mut radio], 0);
        let (tick, reason) = match end {
            End::StopBefore => {
                run_to(&world, &mut [&mut radio], 3_999_499);
                radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
                (3_999_500, "overlaps an accepted booking")
            }
            End::StopInTheRound => {
                run_to(&world, &mut [&mut radio], 3_999_999);
                radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
                (4_000_000, "overlaps an accepted booking")
            }
        };
        step(&world, &mut [&mut radio], tick);
        run_to(&world, &mut [&mut radio], 9_000_001);
        step(&world, &mut [&mut radio], 9_000_001);
        let heard: Vec<_> = radio.received(0).into_iter().filter(|(_, re, im)| (*re, *im) != (0.0, 0.0)).map(|(k, _, _)| k).collect();
        assert_eq!(heard.len(), 4_000, "the first burst's 4 000 samples and nothing after the held start");
        assert_eq!(heard.last(), Some(&3_999));
        let records = records(&radio);
        assert_eq!(records.len(), 1);
        assert_eq!((records[0].samples, records[0].end), (4_000, BurstEnd::Stop), "the repeat is cut by the Stop at the held burst's start");
        let rejected = radio.section("rejected");
        assert_eq!(rejected.as_array().unwrap().len(), 1, "the held burst starts inside the open repeat: refused at receipt");
        assert!(rejected[0]["reason"].as_str().unwrap().contains(reason));
    }

    let (world, mut a, mut b) = two(a_into_b(), 1_000_000.0, 1_000_000.0);
    let first = world.waveform(&[(HALF, 0.0)]);
    let second = world.waveform(&[(0.0, HALF)]);
    a.push(burst(&a, &world, first, 0, true));
    a.push(burst(&a, &world, second, 3_000, true));
    step(&world, &mut [&mut a, &mut b], 0);
    run_to(&world, &mut [&mut a, &mut b], 2_999_499);
    world.auth.advance_to(TimePoint::new(ROOT, 2_999_500)).unwrap();
    a.mock.stop(ezsdr_kernel::module_api::StopMode::Orderly).unwrap();
    run_to(&world, &mut [&mut a, &mut b], 8_000_001);
    step(&world, &mut [&mut a, &mut b], 8_000_001);
    let late: Vec<_> = b.received(0).into_iter().filter(|(k, re, im)| *k >= 3_000 && (*re, *im) != (0.0, 0.0)).collect();
    assert!(late.is_empty(), "Provider::stop before a held start leaves the transmitter silent, not {} samples", late.len());
}

#[test]
fn ch_09_a_faulted_round_does_not_depend_on_the_stepping_order() {
    // CH-9, MR-20: a `device_lost` in the round in which the receiver publishes its
    // first block must not change what that block holds, whichever radio the loop
    // steps first — the loss cuts the transmitter at the round's instant, never into
    // the samples before it.
    let run = |a_first: bool| {
        let world = World::new(json!({ "sim.seed": 5,
            "sim.channel": { "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 }] },
            "sim.faults": [{ "at_ns": 1_999_001, "fault": "device_lost", "target": "a" }] }));
        let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", ..Options::default() }).unwrap();
        let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", ..Options::default() }).unwrap();
        for radio in [&mut a, &mut b] {
            radio.mock.arm().unwrap();
            radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        }
        let samples = vec![(HALF, QUARTER); 2_000];
        let waveform = world.waveform(&samples);
        // MR-20: the step that applies the loss fails (KC-30); MA-30's round goes on
        // over the other radios, and the harness does the same.
        let mut lost = false;
        let mut lossy = |world: &World, a: &mut Radio, b: &mut Radio, tick: i64| {
            world.auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
            for radio in if a_first { [a, b] } else { [b, a] } {
                if let Err(error) = radio.mock.step(TimePoint::new(ROOT, tick)) {
                    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost, "{}", error.message);
                    lost = true;
                }
            }
        };
        ordered(&world, &mut a, &mut b, 0, a_first);
        a.push(burst(&a, &world, waveform, 1_999, false));
        ordered(&world, &mut a, &mut b, 1_999_000, a_first);
        while let Some(due) = world.auth.next_due() {
            if due.ticks_in(ROOT).unwrap() > 1_999_001 {
                break;
            }
            lossy(&world, &mut a, &mut b, due.ticks_in(ROOT).unwrap());
        }
        assert!(lost, "a lost device was stepped in the faulted round");
        (b.received(0), samples)
    };
    let (first, samples) = run(true);
    let (second, _) = run(false);
    assert_eq!(first, second, "CH-9: the faulted round's received samples do not depend on the stepping order");
    let at = |k: i64| first.iter().find(|(index, _, _)| *index == k).map(|(_, re, im)| (*re, *im)).unwrap();
    let near = |(re, im): (f32, f32), (want_re, want_im): (f32, f32)| (re - want_re).abs() < 0.01 && (im - want_im).abs() < 0.01;
    assert!(near(at(1_998), (0.0, 0.0)), "the burst's first sample is at 1 999: {:?}", at(1_998));
    assert!(near(at(1_999), samples[0]), "the block published in the faulted round still hears the burst: {:?}", at(1_999));
}

#[test]
fn ch_09_a_burst_starting_between_rounds_survives_a_stop_in_either_order() {
    let run = |a_first: bool| {
        let (world, mut a, mut b) = two(a_into_b(), 3_000_000.0, 3_000_000.0);
        let first = world.waveform(&ramp(999));
        let second = world.waveform(&[(0.0, HALF)]);
        a.push(burst(&a, &world, first, 0, false));
        a.push(burst(&a, &world, second, 1_999, true));
        ordered(&world, &mut a, &mut b, 0, a_first);
        while let Some(due) = world.auth.next_due() {
            if due.ticks_in(ROOT).unwrap() >= 666_334 {
                break;
            }
            ordered(&world, &mut a, &mut b, due.ticks_in(ROOT).unwrap(), a_first);
        }
        a.push(Action::Stop { target: Some(tgt("dev_a/tx/s0")) });
        ordered(&world, &mut a, &mut b, 666_334, a_first);
        while let Some(due) = world.auth.next_due() {
            if due.ticks_in(ROOT).unwrap() > 2_000_001 {
                break;
            }
            ordered(&world, &mut a, &mut b, due.ticks_in(ROOT).unwrap(), a_first);
        }
        ordered(&world, &mut a, &mut b, 2_000_001, a_first);
        (b.received(0), records(&a))
    };
    let (first, records_a_first) = run(true);
    let (second, records_b_first) = run(false);
    assert_eq!(first, second, "CH-9: the receiver's samples do not depend on the stepping order");
    assert_eq!(records_a_first, records_b_first);
    let at = |k: i64| first.iter().find(|(index, _, _)| *index == k).map(|(_, re, im)| (*re, *im)).unwrap();
    assert_eq!(at(1_999), (0.0, HALF), "sample 1 999 (666 333⅓ ns) is before the stop's round and belongs to the second burst");
    assert_eq!(at(2_000), (0.0, 0.0));
    assert_eq!(records_a_first.len(), 2);
    assert_eq!((records_a_first[0].samples, records_a_first[0].end), (999, BurstEnd::Eob));
    assert_eq!((records_a_first[1].samples, records_a_first[1].end), (1, BurstEnd::Stop), "the second burst transmitted its one sample before the stop");
}

#[test]
fn mr_32_a_two_channel_waveform_is_channel_interleaved() {
    let world = World::new(json!({ "sim.channel": { "couplings": [
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 },
        { "tx": "radio", "tx_channel": 1, "rx": "radio", "rx_channel": 1, "gain_db": 0.0 }
    ] } }));
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0)))];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let interleaved: Vec<(f32, f32)> = (0..2_000).flat_map(|n| [(d(8 * (n + 1)), 0.0), (0.0, d(8 * (n + 1)))]).collect();
    let waveform = world.waveform(&interleaved);
    radio.push(Action::TxBurst {
        target: tgt("mock/tx/s0"),
        waveform: waveform.into(),
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(radio.tx_domain(&world), 0)),
        requested_at: None,
        late_policy: LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    });
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    let blocks: Vec<_> = std::iter::from_fn(|| radio.link.receive().map(|(b, _)| b)).collect();
    assert_eq!(blocks.len(), 1);
    let block = &blocks[0];
    for index in 0..2_000usize {
        let expected = d(8 * (index as i16 + 1));
        assert_eq!(ezsdr_hostmem::read_cf32(block.host_bytes().unwrap(), 2_000, 0, index), (expected, 0.0), "channel 0 sample {index}");
        assert_eq!(ezsdr_hostmem::read_cf32(block.host_bytes().unwrap(), 2_000, 1, index), (0.0, expected), "channel 1 sample {index}");
    }
}

#[test]
fn mr_25_a_stop_on_a_sample_instant_does_not_transmit_that_sample() {
    let world = World::new(loopback(None));
    let mut radio = prepare(&world, Options::default()).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let waveform = world.waveform(&[(HALF, QUARTER)]);
    radio.push(burst(&radio, &world, waveform, 0, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    step(&world, &mut [&mut radio], 2_500_000);
    step(&world, &mut [&mut radio], 4_000_001);
    assert_eq!(records(&radio)[0].samples, 2_500, "sample 2 500 is at the stop instant 2 500 000 and is not transmitted");
    let last_heard = radio.received(0).into_iter().filter(|(_, re, im)| (*re, *im) != (0.0, 0.0)).map(|(k, _, _)| k).max();
    assert_eq!(last_heard, Some(2_499));
}

#[test]
fn mr_31_the_medium_takes_the_run_s_seed() {
    let sigma = (10f64.powf(-20.0 / 10.0) / 2.0).sqrt();
    for seed in [7u64, 8] {
        let world = World::new(json!({ "sim.seed": seed, "sim.channel": { "couplings": [], "noise_dbfs_at_0db_gain": { "radio": -20.0 } } }));
        let mut radio = prepare(&world, Options::default()).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 2_000_001);
        let received = radio.received(0);
        let (g1, g2) = ezsdr_sim::channel::gaussian_pair(&mut SimRng::new(seed, "sim.channel/radio/0"));
        let (k, re, im) = received[0];
        assert_eq!(k, 0);
        assert_eq!((re.to_bits(), im.to_bits()), (wire(sigma * g1).to_bits(), wire(sigma * g2).to_bits()), "seed {seed}: ({re}, {im})");
    }
}

#[test]
fn mr_35_the_receive_gain_scales_the_noise_with_the_signal() {
    // MR-35: the receive gain scales "the field, noise included". A receive gain that
    // scaled only the signal would leave the noise at its input-referred power, so a
    // 0 dB test cannot tell the two apart — the noise is the only thing here.
    let sigma = (10f64.powf(-20.0 / 10.0) / 2.0).sqrt();
    let seed = 7u64;
    for gain_db in [0.0f64, 20.0] {
        let world = World::new(json!({ "sim.seed": seed, "sim.channel": { "couplings": [], "noise_dbfs_at_0db_gain": { "radio": -20.0 } } }));
        let constraints = [("radio.rx.c0.gain_db", eq(Scalar::try_from(gain_db).unwrap()))];
        let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 2_000_001);
        let (g1, g2) = ezsdr_sim::channel::gaussian_pair(&mut SimRng::new(seed, "sim.channel/radio/0"));
        let up = 10f64.powf(gain_db / 20.0);
        let (k, re, im) = radio.received(0)[0];
        assert_eq!(k, 0);
        assert_eq!(
            (re.to_bits(), im.to_bits()),
            (wire(up * sigma * g1).to_bits(), wire(up * sigma * g2).to_bits()),
            "the receive gain must scale the noise: ({re}, {im}) vs ({}, {})",
            up * sigma * g1,
            up * sigma * g2
        );
        assert!(gain_db == 0.0 || wire(up * sigma * g1).to_bits() != wire(sigma * g1).to_bits(), "a +20 dB gain must move the noise, or this proves nothing");
    }
}

#[test]
fn mr_16_a_burst_at_or_before_the_open_burst_s_next_sample_is_refused() {
    let refused = "MR-16: burst overlaps an accepted booking";
    let started = |environment: serde_json::Value, medium: bool, waveform: &[(f32, f32)]| {
        let world = World::new(environment);
        let mut radio = prepare(&world, Options { medium, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        let first = world.waveform(waveform);
        radio.push(burst(&radio, &world, first, 1_000, true));
        step(&world, &mut [&mut radio], 0);
        (world, radio)
    };
    let summary = |radio: &Radio| records(radio).iter().map(|record| (record.samples, record.end)).collect::<Vec<_>>();
    let samples = ramp(1_000);

    // at the start of a burst the round at sample 1 000 opened, which has transmitted nothing;
    // with and without a channel (Z11)
    for (environment, medium) in [(loopback(None), true), (json!({}), false)] {
        let (world, mut radio) = started(environment, medium, &samples);
        step(&world, &mut [&mut radio], 1_000_000);
        let second = world.waveform(&[(0.0, HALF)]);
        radio.push(burst(&radio, &world, second, 1_000, true));
        step(&world, &mut [&mut radio], 1_000_000);
        radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        step(&world, &mut [&mut radio], 3_000_500);
        step(&world, &mut [&mut radio], 6_000_001);
        assert_eq!(radio.section("rejected")[0]["reason"], refused);
        assert_eq!(summary(&radio), vec![(2_001, BurstEnd::Stop)]);
        if medium {
            for (k, re, im) in radio.received(0) {
                let want = if (1_000..=3_000).contains(&k) { samples[((k - 1_000) % 1_000) as usize] } else { (0.0, 0.0) };
                assert_eq!((re, im), want, "sample {k}");
            }
        }
    }

    // at the next sample of a burst whose block ending there has been emitted without END_OF_BURST:
    // a one-sample waveform repeats in one-sample blocks, so the round at 1 000 001 ns emits
    // [1 000, 1 001) and the open burst's next sample is 1 001; a burst one sample later is admitted
    let (world, mut radio) = started(loopback(None), true, &[(HALF, 0.0)]);
    run_to(&world, &mut [&mut radio], 1_000_001);
    let second = world.waveform(&[(0.0, HALF)]);
    let third = world.waveform(&[(QUARTER, QUARTER)]);
    radio.push(burst(&radio, &world, second, 1_001, true));
    radio.push(burst(&radio, &world, third, 1_002, true));
    step(&world, &mut [&mut radio], 1_000_001);
    run_to(&world, &mut [&mut radio], 1_500_000);
    radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    step(&world, &mut [&mut radio], 1_500_500);
    run_to(&world, &mut [&mut radio], 3_000_001);
    // Both bookings start inside the open repeat's span, which holds every sample until its Stop (RM-15): both are refused at receipt.
    assert_eq!(radio.section("rejected").as_array().unwrap().len(), 2);
    assert!(radio.section("rejected").as_array().unwrap().iter().all(|row| row["reason"] == refused));
    assert_eq!(summary(&radio), vec![(501, BurstEnd::Stop)]);
    for (k, re, im) in radio.received(0) {
        let want = match k {
            1_000..=1_500 => (HALF, 0.0),
            _ => (0.0, 0.0),
        };
        assert_eq!((re, im), want, "sample {k}");
    }

    // a late burst for sample 500, judged where MR-17's SendAsap moves it (no lead on `ideal`):
    // onto the open burst's start in the round at 1 000 000 ns, refused with TIME_ERROR { refused };
    // in the round at 1 000 500 ns, refused at receipt too: the open repeat holds its span until its Stop
    let (world, mut radio) = started(loopback(None), true, &samples);
    step(&world, &mut [&mut radio], 1_000_000);
    radio.drain_events();
    let second = world.waveform(&[(0.0, HALF)]);
    radio.push(burst(&radio, &world, second, 500, true));
    step(&world, &mut [&mut radio], 1_000_000);
    let events = radio.drain_events();
    assert_eq!(radio.section("rejected")[0]["reason"], refused);
    assert_eq!(events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR && event.payload["outcome"] == "refused").count(), 1);
    assert_eq!(events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count(), 1);

    let (world, mut radio) = started(loopback(None), true, &samples);
    step(&world, &mut [&mut radio], 1_000_000);
    let second = world.waveform(&[(0.0, HALF)]);
    radio.push(burst(&radio, &world, second, 500, true));
    step(&world, &mut [&mut radio], 1_000_500);
    radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    step(&world, &mut [&mut radio], 3_000_500);
    step(&world, &mut [&mut radio], 6_000_001);
    assert_eq!(radio.section("rejected").as_array().unwrap().len(), 1);
    assert_eq!(radio.section("rejected")[0]["reason"], refused);
    assert_eq!(summary(&radio), vec![(2_001, BurstEnd::Stop)]);
    for (k, re, im) in radio.received(0) {
        let want = match k {
            1_000..=3_000 => samples[((k - 1_000) % 1_000) as usize],
            _ => (0.0, 0.0),
        };
        assert_eq!((re, im), want, "sample {k}");
    }
}

#[test]
fn mr_15_a_transmit_block_is_emitted_only_after_its_last_sample() {
    // a round at the instant of sample 999, the last of the first block, is stepped twice, and an
    // Action arrives for its second pass: sample 999 has not been transmitted in either pass;
    // with a loopback channel and without one (Z11)
    let first_pass = |environment: serde_json::Value, medium: bool, waveform: &[(f32, f32)], repeat: bool| {
        let world = World::new(environment);
        let mut radio = prepare(&world, Options { medium, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        let first = world.waveform(waveform);
        radio.push(burst(&radio, &world, first, 0, repeat));
        step(&world, &mut [&mut radio], 0);
        run_to(&world, &mut [&mut radio], 999_000);
        step(&world, &mut [&mut radio], 999_000);
        (world, radio)
    };
    let summary = |radio: &Radio| records(radio).iter().map(|record| (record.samples, record.end)).collect::<Vec<_>>();
    let samples = ramp(1_000);

    for (environment, medium) in [(loopback(None), true), (json!({}), false)] {
        // a stop: the burst transmits samples 0 … 998, is recorded with 999 and radiates 999
        let (world, mut radio) = first_pass(environment.clone(), medium, &samples, true);
        radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        step(&world, &mut [&mut radio], 999_000);
        run_to(&world, &mut [&mut radio], 3_000_001);
        step(&world, &mut [&mut radio], 3_000_001);
        assert_eq!(summary(&radio), vec![(999, BurstEnd::Stop)]);
        if medium {
            for (k, re, im) in radio.received(0) {
                let want = if k < 999 { samples[k as usize] } else { (0.0, 0.0) };
                assert_eq!((re, im), want, "sample {k}");
            }
        }

        // a burst at sample 999, inside a finite burst that has not ended (its span runs to 1 001): it is refused at
        // receipt, so the first burst keeps sample 999 and no two records hold one sample
        let (world, mut radio) = first_pass(environment, medium, &samples, false);
        let second = world.waveform(&[(0.0, HALF)]);
        radio.push(burst(&radio, &world, second, 999, true));
        step(&world, &mut [&mut radio], 999_000);
        run_to(&world, &mut [&mut radio], 1_500_000);
        radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
        step(&world, &mut [&mut radio], 1_500_500);
        run_to(&world, &mut [&mut radio], 3_000_001);
        step(&world, &mut [&mut radio], 3_000_001);
        assert_eq!(radio.section("rejected").as_array().unwrap().len(), 1);
        assert!(radio.section("rejected")[0]["reason"].as_str().unwrap().contains("overlaps an accepted booking"));
        assert_eq!(summary(&radio), vec![(1_000, BurstEnd::Eob)]);
        if medium {
            for (k, re, im) in radio.received(0) {
                let want = match k {
                    0..=999 => samples[k as usize],
                    _ => (0.0, 0.0),
                };
                assert_eq!((re, im), want, "sample {k}");
            }
        }
    }
}

#[test]
fn mr_25_a_stop_transmits_every_held_burst_before_it() {
    // the Mocks are stepped at 0, 1 ms and the stop only, so three held bursts start before the stop's round
    let run = |a_first: bool| {
        let (world, mut a, mut b) = two(a_into_b(), 1_000_000.0, 1_000_000.0);
        let first = world.waveform(&ramp(1_000));
        let second = world.waveform(&[(0.0, HALF)]);
        let third = world.waveform(&ramp(100));
        let fourth = world.waveform(&[(QUARTER, QUARTER)]);
        a.push(burst(&a, &world, first, 0, false));
        a.push(burst(&a, &world, second, 1_500, false));
        a.push(burst(&a, &world, third, 2_500, false));
        a.push(burst(&a, &world, fourth, 3_000, true));
        ordered(&world, &mut a, &mut b, 0, a_first);
        ordered(&world, &mut a, &mut b, 1_000_000, a_first);
        a.push(Action::Stop { target: Some(tgt("dev_a/tx/s0")) });
        ordered(&world, &mut a, &mut b, 3_200_500, a_first);
        ordered(&world, &mut a, &mut b, 8_000_001, a_first);
        let summary: Vec<_> = records(&a).iter().map(|record| (record.samples, record.end)).collect();
        (b.received(0), summary, a.section("rejected"))
    };
    let (received, summary, rejected) = run(true);
    assert_eq!((received.clone(), summary.clone(), rejected.clone()), run(false));
    assert_eq!(summary, vec![(1_000, BurstEnd::Eob), (1, BurstEnd::Eob), (100, BurstEnd::Eob), (201, BurstEnd::Stop)]);
    assert_eq!(rejected, json!([]));
    let (first, third) = (ramp(1_000), ramp(100));
    for (k, re, im) in received {
        let want = match k {
            0..=999 => first[k as usize],
            1_500 => (0.0, HALF),
            2_500..=2_599 => third[(k - 2_500) as usize],
            3_000..=3_200 => (QUARTER, QUARTER),
            _ => (0.0, 0.0),
        };
        assert_eq!((re, im), want, "sample {k}");
    }
}

/// A coupling pair per channel on the ideal Mock and one two-channel stream, both transmit channels at +20 log10(4) dB (amplitude 4) and a 0 dB receive.
fn two_channel_radio(world: &World) -> Radio {
    let gain = Scalar::try_from(20.0 * 4f64.log10()).unwrap();
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c1.stream", eq(Scalar::from(0))),
        ("radio.rx.c1.stream", eq(Scalar::from(0))),
        ("radio.tx.c0.gain_db", eq(gain.clone())),
        ("radio.tx.c1.gain_db", eq(gain)),
    ];
    let mut radio = prepare(world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    radio
}

fn two_channel_world() -> World {
    World::new(json!({ "sim.channel": { "couplings": [
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 },
        { "tx": "radio", "tx_channel": 1, "rx": "radio", "rx_channel": 1, "gain_db": 0.0 }
    ] } }))
}

/// Two samples of a two-channel waveform: channel 0 silent, channel 1's imaginary part `D(100) + 0.4 LSB`, off the grid (MR-32).
fn off_grid_channel_one() -> Vec<(f32, f32)> {
    let off = d(100) + 0.4 * SCALE;
    vec![(0.0, 0.0), (0.0, off), (0.0, 0.0), (0.0, off)]
}

fn burst_on(radio: &Radio, world: &World, waveform: InputRef, at: i64, switch: bool) -> Action {
    let mut action = burst(radio, world, waveform, at, true);
    if let (true, Action::TxBurst { metadata, .. }) = (switch, &mut action) {
        metadata.insert(key("radio.repeat_operation"), ezsdr_kernel::spec::Value::Scalar(Scalar::from("switch")));
    }
    action
}

#[test]
fn n74_s5_the_transmit_value_is_quantized_before_the_channel_on_a_second_channel_s_imaginary_part() {
    // MR-32: each component is Q(x) before the transmit gain. Channel 1's imaginary part is D(100) + 0.4 LSB, the transmit amplitude is 4: Q first gives code 100,
    // times 4 is D(400); a bypass of Q gives 401.6, code 402 (numpy float32). Receive Q alone (unity gain) would hide it, and a check on channel 0 or the real part would too.
    let world = two_channel_world();
    let mut radio = two_channel_radio(&world);
    let waveform = world.waveform(&off_grid_channel_one());
    radio.push(burst_on(&radio, &world, waveform, 0, false));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 4_000_001);
    let all = radio.received_all();
    assert!(all.len() >= 2 && all[1].len() >= 4_000);
    for (k, re, im) in &all[1][..4_000] {
        assert_eq!((re.to_bits(), im.to_bits()), (0, d(400).to_bits()), "channel 1 sample {k}");
    }
    assert!(all[0][..4_000].iter().all(|(_, re, im)| (*re, *im) == (0.0, 0.0)));
    assert_eq!(radio.section("stats")["tx_clipped"], 0);
}

#[test]
fn n74_s5_a_repeat_switch_s_replacement_waveform_is_quantized_too() {
    // The replacement waveform of a repeat switch takes the same decode: the old repeat is silent, the new one's channel 1 imaginary part is D(100) + 0.4 LSB at amplitude 4.
    let world = two_channel_world();
    let mut radio = two_channel_radio(&world);
    let silent = world.waveform(&[(0.0, 0.0); 4]);
    let replacement = world.waveform(&off_grid_channel_one());
    radio.push(burst_on(&radio, &world, silent, 0, false));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 500_000);
    radio.push(burst_on(&radio, &world, replacement, 2_000, true));
    step(&world, &mut [&mut radio], 500_000);
    step(&world, &mut [&mut radio], 6_000_001);
    let ch1 = radio.received_all().remove(1);
    let heard: Vec<_> = ch1.iter().filter(|(_, _, im)| *im != 0.0).collect();
    assert!(heard.len() > 2_000, "the replacement is heard after the boundary: {}", heard.len());
    assert!(heard.iter().all(|(_, re, im)| (re.to_bits(), im.to_bits()) == (0, d(400).to_bits())), "every heard sample is code 400, never 402");
    assert!(ch1.iter().take(1_000).all(|(_, _, im)| *im == 0.0), "the old repeat is silent");
    assert_eq!(radio.section("stats")["tx_clipped"], 0);
}

#[test]
fn n74_s5_the_receive_value_is_quantized_after_the_gain() {
    // MR-35: the code is rounded once, from the f32 of the value after the gain. Sent code 3 (D(3)), receive gain 20 log10(1.6) dB: 4.8 rounds to code 5 (D(5) = 0x39200140);
    // Q before the gain would leave 4.8 off the grid, and no Q would too. Both components carry it (the imaginary path has its own `Q`). The 0 dB control gives D(3).
    for (gain_db, code) in [(20.0 * 1.6f64.log10(), 5i16), (0.0, 3)] {
        let world = World::new(loopback(None));
        let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.gain_db", eq(Scalar::try_from(gain_db).unwrap()))];
        let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        let waveform = world.waveform(&[(d(3), d(3))]);
        radio.push(burst(&radio, &world, waveform, 0, true));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 2_000_001);
        let received = radio.received(0);
        assert!(received.len() >= 2_000);
        for (k, re, im) in received {
            assert_eq!((re.to_bits(), im.to_bits()), (d(code).to_bits(), d(code).to_bits()), "gain {gain_db} sample {k}");
        }
    }
    assert_eq!(d(5).to_bits(), 0x3920_0140);
}

#[test]
fn n74_s5_minus_32768_is_reachable_and_not_saturated() {
    // MR-36: D(-32768) = 0xbf800100 is a code, not a saturation; -1.5 saturates to it.
    let world = World::new(loopback(None));
    let mut radio = prepare(&world, Options::default()).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let waveform = world.waveform(&[(-1.5, 0.0), (d(-32_768), 0.0)]);
    radio.push(burst(&radio, &world, waveform, 0, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    let capture = radio.received(0);
    assert!(capture.len() >= 2, "the capture holds the repeat's samples, not nothing: {}", capture.len());
    for (k, re, im) in capture {
        assert_eq!((re.to_bits(), im.to_bits()), (0xbf80_0100, 0), "sample {k}");
    }
    assert_eq!(radio.section("stats")["tx_clipped"], 1, "only -1.5 saturates");
    assert_eq!(radio.section("stats")["rx_clipped"], 0, "D(-32768) is a code on receive");
}

#[test]
fn n74_s5_a_finite_component_beyond_the_range_is_saturated_not_refused() {
    // RM-13 adds no refusal: f32::MAX and 1e30 book and saturate; a NaN or an infinity next to a saturating sample is still refused, and counts nothing.
    let world = World::new(loopback(None));
    let mut radio = prepare(&world, Options::default()).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let huge = world.waveform(&[(f32::MAX, -f32::MAX), (1e30, 0.0)]);
    radio.push(burst(&radio, &world, huge, 0, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    assert_eq!(radio.section("stats")["tx_clipped"], 2);
    assert!(radio.section("rejected").as_array().unwrap().is_empty());
    let capture = radio.received(0);
    assert!(capture.len() >= 2, "the capture holds both samples of the repeat, not nothing: {}", capture.len());
    for (k, re, im) in capture {
        let expected = if k % 2 == 0 { (d(32_767), d(-32_768)) } else { (d(32_767), 0.0) };
        assert_eq!((re.to_bits(), im.to_bits()), (expected.0.to_bits(), expected.1.to_bits()), "sample {k}");
    }
}

#[test]
fn n74_s5_a_refused_waveform_counts_no_saturation() {
    let world = World::new(loopback(None));
    let mut radio = prepare(&world, Options::default()).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    for (at, waveform) in [(100, world.waveform(&[(2.0, 0.0), (f32::NAN, 0.5)])), (200, world.waveform(&[(2.0, 0.0), (f32::INFINITY, 0.5)]))] {
        radio.push(burst(&radio, &world, waveform, at, false));
    }
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    let rejected = radio.section("rejected");
    let reasons: Vec<&str> = rejected.as_array().unwrap().iter().map(|row| row["reason"].as_str().unwrap()).collect();
    assert_eq!(reasons, ["RM-13: a waveform sample is not finite", "RM-13: a waveform sample is not finite"]);
    assert_eq!(radio.section("stats")["tx_clipped"], 0);
}

#[test]
fn n74_s5_tx_clipped_counts_held_bursts_without_a_medium() {
    // MR-36: every held burst counts its saturated samples after admission, with or without `sim.channel`: (2.0, 0.0) is one.
    let world = World::new(json!({}));
    let mut radio = prepare(&world, Options { medium: false, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let waveform = world.waveform(&[(2.0, 0.0), (0.25, -0.25)]);
    radio.push(burst(&radio, &world, waveform.clone(), 0, false));
    // An identical second burst overlaps the first (RM-15) and is refused: it is not held, so it adds nothing.
    radio.push(burst(&radio, &world, waveform, 0, false));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    assert_eq!(radio.section("rejected").as_array().unwrap().len(), 1, "the second burst is refused");
    assert_eq!(radio.section("stats")["tx_clipped"], 1);
    assert_eq!(radio.section("stats")["rx_clipped"], 0);
}

#[test]
fn n74_s5_a_sub_lsb_field_is_quantized_only_after_the_receive_gain() {
    // M4: the medium delivers 0.4 LSB (tx code 1, coupling 20 log10(0.4) dB), the receive amplitude is 4: 1.6 LSB is code 2. Q before the gain gives 0, no Q after it gives an off-grid value.
    let coupling = 20.0 * 0.4f64.log10();
    let world = World::new(json!({ "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": coupling }] } }));
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.gain_db", eq(Scalar::try_from(20.0 * 4f64.log10()).unwrap()))];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let waveform = world.waveform(&[(d(1), 0.0)]);
    radio.push(burst(&radio, &world, waveform, 0, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    let received = radio.received(0);
    assert!(received.len() >= 2_000);
    for (k, re, im) in received {
        assert_eq!((re.to_bits(), im.to_bits()), (d(2).to_bits(), 0), "sample {k}");
    }
}

#[test]
fn n74_s5_the_receive_product_at_a_binary32_tie_rounds_after_the_f32_cast() {
    // C3: code 1372 at +6 dB is 2737.49995 LSB in f64, which rounds to 2737; its f32 cast times 32767 is the f32 tie 2737.5, which rounds to even, 2738 (numpy float32, searched
    // over the codes). Rounding the f64 product would give 2737.
    let world = World::new(loopback(None));
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.gain_db", eq(Scalar::try_from(6.0).unwrap()))];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    let waveform = world.waveform(&[(d(1_372), 0.0)]);
    radio.push(burst(&radio, &world, waveform, 0, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_000_001);
    let received = radio.received(0);
    assert!(received.len() >= 2_000);
    for (k, re, im) in received {
        assert_eq!((re.to_bits(), im.to_bits()), (d(2_738).to_bits(), 0), "sample {k}");
    }
}

#[test]
fn n74_s2_the_sc16_view_of_a_loopback_is_the_code_the_cf32_view_rounds_from() {
    // RM-2: with both views linked, the sc16 view carries each received code and the cf32 view is D of it, bit for bit. Sent code 3 with receive gain 20 log10(1.6) is 4.8 -> code 5;
    // code 1372 at +6 dB is the f32 tie of S5's C3 -> code 2738 (rounding the f64 product would give 2737); a sub-LSB field (D(1) through a 0.4 coupling, 0.4 LSB) at receive gain
    // 20 log10(4) is 1.6 LSB -> code 2, quantized only after the gain; code 20000 at +6.02 dB saturates to 32767 and `rx_clipped` counts each saturated sample once, whatever the number of linked views.
    let four = 20.0 * 4f64.log10();
    for (name, wave, coupling_db, gain_db, code, saturated) in [
        ("rounds half up from 4.8", vec![(d(3), d(3))], 0.0, 20.0 * 1.6f64.log10(), (5i16, 5i16), false),
        ("the f32 tie of S5 C3", vec![(d(1_372), d(1_372))], 0.0, 6.0, (2_738, 2_738), false),
        ("a sub-LSB field is quantized after the receive gain", vec![(d(1), 0.0)], 20.0 * 0.4f64.log10(), four, (2, 0), false),
        ("saturates", vec![(d(20_000), d(20_000))], 0.0, 20.0 * 2f64.log10(), (32_767, 32_767), true),
    ] {
        let world = World::new(json!({ "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": coupling_db }] } }));
        let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.gain_db", eq(Scalar::try_from(gain_db).unwrap()))];
        let mut radio = prepare(&world, Options { constraints: &constraints, sc16: true, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        let waveform = world.waveform(&wave);
        radio.push(burst(&radio, &world, waveform, 0, true));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 2_000_001);
        let (cf32, sc16) = (radio.received(0), radio.received16(0));
        assert_eq!(cf32.len(), sc16.len(), "{name}: one block per view, equal lengths");
        assert!(sc16.len() >= 2_000, "{name}: {}", sc16.len());
        for ((tick, re, im), (tick16, i, q)) in cf32.iter().zip(&sc16) {
            assert_eq!(tick, tick16, "{name}: the views' sample ticks");
            assert_eq!((*i, *q), code, "{name}: sc16 sample {tick}");
            assert_eq!((re.to_bits(), im.to_bits()), (d(code.0).to_bits(), d(code.1).to_bits()), "{name}: cf32 sample {tick}");
        }
        let clipped = radio.section("stats")["rx_clipped"].as_u64().unwrap_or(0);
        assert_eq!(clipped, if saturated { sc16.len() as u64 } else { 0 }, "{name}: rx_clipped is once per saturated sample, not per view");
    }
}

/// S2-0 bench (plan 36): wall nanoseconds per received sample of an `x3xx` self loopback, receive 1 MS/s, transmit 1 or 10 MS/s, without a front end and with the
/// `Probe` front end calling `hear` twice. Each line is `S2BENCH name=... ns_per=...`.
#[test]
#[ignore]
fn s2_bench_field_cost() {
    use std::hint::black_box;
    use std::time::Instant;
    const T0: i64 = 2_000_000_000;
    const LEAD_NS: i64 = 10_000_000;
    const BLOCK_NS: i64 = 2_000_000; // 2 000 samples at 1 MS/s
    const WARMUP_BLOCKS: i64 = 5;
    const BLOCKS: i64 = 10;
    const REPS: usize = 7;
    let mut lines = Vec::new();
    for (tx_hz, label, offset_hz) in [(1_000_000.0, "tx1m", 0.0), (1_000_000.0, "tx1m_off", 100_000.0), (10_000_000.0, "tx10m", 0.0)] {
        for front_end in [false, true] {
            let environment = if front_end { front_end::self_loop(&format!("s2bench-{label}"), json!({ "hears": [0, 0] })) } else { loopback(None) };
            let world = World::new(environment);
            let constraints = [
                ("radio.tx.c0.stream", eq(Scalar::from(0))),
                ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(tx_hz).unwrap())),
                ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
                ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0 + offset_hz).unwrap())),
                ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
            ];
            let stages = if front_end { front_end::fe_stages() } else { Vec::new() };
            let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, stages, ..Options::default() }).unwrap();
            radio.mock.arm().unwrap();
            radio.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
            step(&world, &mut [&mut radio], T0);
            let waveform = world.waveform(&ramp(1_000));
            let at = ((T0 + LEAD_NS) as i128 * tx_hz as i128 / 1_000_000_000) as i64;
            radio.push(burst(&radio, &world, waveform, at, true));
            step(&world, &mut [&mut radio], T0);
            assert_eq!(radio.section("rejected"), json!([]), "the benchmark burst is admitted");
            // Warm up past the lead and the first samples.
            step(&world, &mut [&mut radio], T0 + LEAD_NS + WARMUP_BLOCKS * BLOCK_NS);
            let warmed = radio.received(0);
            assert!(warmed.len() >= (WARMUP_BLOCKS * 2_000) as usize && warmed.iter().any(|(_, re, im)| *re != 0.0 || *im != 0.0), "the warm-up emits the loopback's signal");
            let mut times = Vec::with_capacity(REPS);
            for rep in 0..REPS {
                let until = T0 + LEAD_NS + (WARMUP_BLOCKS + (rep as i64 + 1) * BLOCKS) * BLOCK_NS;
                world.auth.advance_to(TimePoint::new(ROOT, until)).unwrap();
                let started = Instant::now();
                let outcome = radio.mock.step(TimePoint::new(ROOT, until));
                let elapsed = started.elapsed();
                black_box(outcome.unwrap());
                let got = radio.received(0);
                assert_eq!(got.len(), (BLOCKS * 2_000) as usize, "one repetition's received samples");
                times.push(elapsed.as_secs_f64() * 1e9 / got.len() as f64);
            }
            times.sort_by(f64::total_cmp);
            let name = format!("field_x3xx_rx1m_{label}_{}", if front_end { "probe_hear2" } else { "plain" });
            lines.push(format!("S2BENCH name={name} ns_per={:.3}", times[times.len() / 2]));
        }
    }
    eprintln!("\n{}", lines.join("\n"));
}

/// Noise at both receive channels of one Mock and no coupling.
fn noise_only(extra: serde_json::Value) -> serde_json::Value {
    let mut environment = json!({ "sim.seed": 7, "sim.channel": { "couplings": [], "noise_dbfs_at_0db_gain": { "radio": -20.0 } } });
    environment.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    environment
}

#[test]
fn mr_31_lost_samples_change_no_other_sample_s_noise() {
    let heard = |environment: serde_json::Value| {
        let world = World::new(environment);
        let mut radio = prepare(&world, Options::default()).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        for tick in 0..=10 {
            step(&world, &mut [&mut radio], tick * 2_000_000);
        }
        radio.received(0).into_iter().map(|(k, re, im)| (k, (re.to_bits(), im.to_bits()))).collect::<BTreeMap<_, _>>()
    };
    let plain = heard(noise_only(json!({})));
    let faulted = heard(noise_only(json!({ "sim.faults": [{ "at_ns": 3_000_000, "fault": "rx_sequence_error", "target": "radio" }] })));
    let last = *faulted.keys().next_back().unwrap();
    assert!(last > 5_000 && faulted.len() < last as usize + 1, "the fault left a gap inside the stream: {} samples up to {last}", faulted.len());
    assert!(faulted.iter().all(|(k, value)| plain.get(k) == Some(value)), "a later sample's noise changed with the lost samples");
}

#[test]
fn mr_31_noise_does_not_repeat_across_a_stop_and_a_start() {
    let world = World::new(noise_only(json!({})));
    let mut radio = prepare(&world, Options::default()).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 4_000_000);
    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    step(&world, &mut [&mut radio], 6_000_000);
    let first = radio.received(0);
    radio.push(Action::Command { target: tgt("mock/rx/s0"), ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params: BTreeMap::new(), at: None });
    for tick in 4..=20 {
        step(&world, &mut [&mut radio], tick * 2_000_000);
    }
    let second = radio.received(0);
    assert!(first.len() > 1_000 && second.len() > 1_000, "{} {}", first.len(), second.len());
    let values: Vec<(u32, u32)> = first.iter().chain(&second).map(|(_, re, im)| (re.to_bits(), im.to_bits())).filter(|value| *value != (0, 0)).collect();
    let distinct: std::collections::BTreeSet<_> = values.iter().collect();
    // -20 dBFS on an sc16 grid: two equal pairs by chance are about one in 10^6 pairs of samples.
    assert!(values.len() - distinct.len() < 20, "{} of {} values repeat", values.len() - distinct.len(), values.len());
}

#[test]
fn ch_05_a_sample_rate_above_the_root_rate_is_refused() {
    // CH-5: the noise is indexed by whole root ticks, so no sample is shorter than one.
    let world = World::with_root(noise_only(json!({})), 1_000_000);
    let constraints = [("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap()))];
    let error = prepare(&world, Options { constraints: &constraints, ..Options::default() }).err().expect("refused");
    assert_eq!(error.message, "MR-7: rate 2000000 is above the root rate 1000000 Hz");
}
